// The ledger of a simulation: every node keeps its own copy of the
// partition's row, and an operation reaches the others late, out of order and
// through whoever has it. What a copy admits is the materializer's rule
// (`assignment::claim_admitted` under the later-HLC gate,
// `core_materializer::apply_core_operation`).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::sync::watch;

use super::network::Process;
use super::{roll, World};
use crate::bus::replication::assignment::{claim_admitted, PartitionAssignment};
use crate::bus::replication::manager::{AssignmentStore, LedgerAdmission};
use crate::bus::replication::seam;
use crate::bus::ReplError;
use crate::sync::ledger::{HybridLogicalTimestamp, OperationId};

struct Op {
    row: PartitionAssignment,
    hlc: HybridLogicalTimestamp,
    origin: usize,
    /// The nodes that have it, on disk.
    has: BTreeSet<usize>,
    /// The nodes whose acknowledgement reached the origin.
    acknowledged: BTreeSet<usize>,
}

/// One node's copy; on disk, so it outlives the process.
struct Copy {
    row: Option<(PartitionAssignment, HybridLogicalTimestamp)>,
    /// The row it had when it was wiped.
    wiped: Option<PartitionAssignment>,
    /// The latest clock seen.
    clock: (i64, u32),
    /// How far this node's wall clock is off.
    skew_ms: i64,
    /// `assignment::subscribe_rows_applied` of this node.
    applied: watch::Sender<u64>,
}

pub(super) struct Ledger {
    ops: Mutex<Vec<Op>>,
    copies: Mutex<Vec<Copy>>,
    /// The nodes nothing is brought to for now.
    held: Mutex<BTreeSet<usize>>,
    /// Operations still on their way to some node.
    undelivered: AtomicUsize,
}

fn op_id(index: usize) -> OperationId {
    let mut hash = [0u8; 32];
    hash[..8].copy_from_slice(&(index as u64).to_le_bytes());
    OperationId::from_hash(hash)
}

impl Ledger {
    pub(super) fn new(nodes: usize) -> Self {
        Self {
            ops: Mutex::new(Vec::new()),
            copies: Mutex::new(
                (0..nodes)
                    .map(|_| Copy {
                        row: None,
                        wiped: None,
                        clock: (0, 0),
                        skew_ms: roll(400) as i64 - 200,
                        applied: watch::channel(0).0,
                    })
                    .collect(),
            ),
            held: Mutex::default(),
            undelivered: AtomicUsize::new(0),
        }
    }

    /// Brings nothing to `nodes` until the next call.
    pub(super) fn hold(&self, nodes: &[usize]) {
        *self.held.lock() = nodes.iter().copied().collect();
    }

    pub(super) fn set_skew(&self, node: usize, ms: i64) {
        self.copies.lock()[node].skew_ms = ms;
    }

    /// The node changes its environment: what it held of the ledger is gone,
    /// and with it every operation it had not passed on to anyone. Back in the
    /// old environment, it is sent the rest again.
    pub(super) fn wipe(&self, world: &Arc<World>, node: usize) {
        {
            let mut copies = self.copies.lock();
            let copy = &mut copies[node];
            copy.wiped = copy.row.take().map(|(row, _)| row);
            copy.clock = (0, 0);
        }
        let mut again = Vec::new();
        for (index, op) in self.ops.lock().iter_mut().enumerate() {
            if op.has.remove(&node) && !op.has.is_empty() {
                again.push(index);
            }
        }
        for index in again {
            self.undelivered.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(deliver(Arc::clone(world), index, node));
        }
    }

    /// Who wrote the first row without `name`.
    pub(super) fn left_out_by(&self, name: &str) -> Option<usize> {
        let ops = self.ops.lock();
        let without = |op: &&Op| op.row.replicas.iter().all(|node| node != name);
        ops.iter().find(without).map(|op| op.origin)
    }

    /// The latest row any node has, or had when it left.
    pub(super) fn latest(&self) -> Option<PartitionAssignment> {
        let copies = self.copies.lock();
        let rows = copies.iter().flat_map(|copy| {
            let held = copy.row.as_ref().map(|(row, _)| row);
            held.into_iter().chain(&copy.wiped)
        });
        rows.max_by_key(|row| row.leader_epoch).cloned()
    }

    pub(super) fn applied(&self, node: usize) -> watch::Receiver<u64> {
        self.copies.lock()[node].applied.subscribe()
    }

    pub(super) fn row(&self, node: usize) -> Option<PartitionAssignment> {
        self.copies.lock()[node]
            .row
            .as_ref()
            .map(|(row, _)| row.clone())
    }

    pub(super) fn all_delivered(&self) -> bool {
        self.undelivered.load(Ordering::SeqCst) == 0
    }

    fn mint(&self, world: &Arc<World>, origin: usize, row: PartitionAssignment) -> usize {
        let hlc = {
            let mut copies = self.copies.lock();
            let copy = &mut copies[origin];
            let wall = seam::now_ms() + copy.skew_ms;
            copy.clock = if wall > copy.clock.0 {
                (wall, 0)
            } else {
                (copy.clock.0, copy.clock.1 + 1)
            };
            HybridLogicalTimestamp {
                wall_time_ms: copy.clock.0,
                logical: copy.clock.1,
                node_id: world.names[origin].clone(),
            }
        };
        let index = {
            let mut ops = self.ops.lock();
            ops.push(Op {
                row,
                hlc,
                origin,
                has: BTreeSet::from([origin]),
                acknowledged: BTreeSet::new(),
            });
            ops.len() - 1
        };
        // The author applies its own row as it mints it, without waking its
        // own poll (`SqliteLedgerAssignmentStore::propose`).
        self.apply(origin, index, false);
        for to in (0..world.names.len()).filter(|to| *to != origin) {
            self.undelivered.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(deliver(Arc::clone(world), index, to));
        }
        index
    }

    fn apply(&self, node: usize, index: usize, wake: bool) -> bool {
        let (mut row, hlc) = {
            let ops = self.ops.lock();
            (ops[index].row.clone(), ops[index].hlc.clone())
        };
        let mut copies = self.copies.lock();
        let copy = &mut copies[node];
        copy.clock = copy.clock.max((hlc.wall_time_ms, hlc.logical));
        if let Some((stored, stored_hlc)) = &copy.row {
            if hlc <= *stored_hlc
                || !claim_admitted(
                    Some((stored.leader_epoch, &stored.leader_node_id)),
                    (row.leader_epoch, &row.leader_node_id),
                )
            {
                return false;
            }
            if row.epoch_slots.is_empty() {
                row.epoch_slots = stored.epoch_slots.clone();
            }
        }
        copy.row = Some((row, hlc));
        if wake {
            copy.applied.send_modify(|count| *count += 1);
        }
        true
    }
}

/// Carries one operation to one node, from any node that has it, and its
/// acknowledgement back to the author.
async fn deliver(world: Arc<World>, index: usize, to: usize) {
    loop {
        let pause = if roll(8) == 0 { roll(3_000) } else { roll(60) };
        tokio::time::sleep(Duration::from_millis(1 + pause)).await;
        let sources = world.ledger.ops.lock()[index].has.clone();
        if sources.is_empty() {
            // Gone with its author: `Ledger::wipe`.
            world.ledger.undelivered.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let reached = !world.ledger.held.lock().contains(&to)
            && sources.iter().any(|from| world.net.connected(*from, to));
        if reached && world.step(to, "the ledger") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let admitted = world.ledger.apply(to, index, true);
    let origin = {
        let mut ops = world.ledger.ops.lock();
        ops[index].has.insert(to);
        ops[index].origin
    };
    world.ledger.undelivered.fetch_sub(1, Ordering::SeqCst);
    if !admitted {
        world.note(format!("{} refuses ledger row #{index}", world.names[to]));
    }
    loop {
        tokio::time::sleep(Duration::from_millis(1 + roll(20))).await;
        if world.net.connected(to, origin) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    world.ledger.ops.lock()[index].acknowledged.insert(to);
}

/// The ledger as one process sees it.
pub(super) struct LedgerView {
    pub world: std::sync::Weak<World>,
    pub process: Process,
}

impl LedgerView {
    fn world(&self) -> Result<Arc<World>, ReplError> {
        self.world
            .upgrade()
            .ok_or_else(|| ReplError::Internal("the simulation is over".to_string()))
    }
}

impl LedgerAdmission for LedgerView {
    fn admitted_by(&self, op: OperationId) -> Vec<String> {
        let Ok(world) = self.world() else {
            return Vec::new();
        };
        let ops = world.ledger.ops.lock();
        let Some(index) = (0..ops.len()).rev().find(|index| op_id(*index) == op) else {
            return Vec::new();
        };
        ops[index]
            .acknowledged
            .iter()
            .map(|node| world.names[*node].clone())
            .collect()
    }
}

impl AssignmentStore for LedgerView {
    fn get(
        &self,
        _instance_id: &str,
        _org: &str,
        _topic: &str,
        _partition: u32,
    ) -> Result<Option<PartitionAssignment>, ReplError> {
        Ok(self.world()?.ledger.row(self.process.node))
    }

    fn list_for_topic(
        &self,
        instance_id: &str,
        _org: &str,
        _topic: &str,
    ) -> Result<Vec<PartitionAssignment>, ReplError> {
        self.list_for_instance(instance_id)
    }

    fn list_for_node(
        &self,
        instance_id: &str,
        node_id: &str,
    ) -> Result<Vec<PartitionAssignment>, ReplError> {
        let mut rows = self.list_for_instance(instance_id)?;
        rows.retain(|row| row.replicas.iter().any(|node| node == node_id));
        Ok(rows)
    }

    fn preferred_leader_counts(
        &self,
        _instance_id: &str,
    ) -> Result<std::collections::HashMap<String, u32>, ReplError> {
        Ok(Default::default())
    }

    fn list_for_instance(&self, _instance_id: &str) -> Result<Vec<PartitionAssignment>, ReplError> {
        Ok(self
            .world()?
            .ledger
            .row(self.process.node)
            .into_iter()
            .collect())
    }

    fn propose(&self, assignment: PartitionAssignment) -> Result<OperationId, ReplError> {
        let world = self.world()?;
        if !world.net.runs(self.process) || !world.step(self.process.node, "the ledger") {
            return Err(ReplError::Internal("the machine is down".to_string()));
        }
        let shown = super::shown(&assignment);
        let index = world.ledger.mint(&world, self.process.node, assignment);
        world.note(format!(
            "{} proposes #{index} {shown}",
            world.names[self.process.node]
        ));
        Ok(op_id(index))
    }
}
