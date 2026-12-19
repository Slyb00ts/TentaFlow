// The replication protocol under a seeded simulation: three to five nodes, each
// the real manager, leader, follower and log engine on its own directory, on
// one thread and a virtual clock. The network, the ledger's delivery, crashes
// between two durable steps and what the administrator asks for are drawn from
// the seed, so a seed that finds something finds it again.
//
// What must hold, whatever the seed:
// - a write acknowledged to its producer is in the log of every later leader,
//   at its offset;
// - no two acknowledged records share an offset;
// - once every node is back and the network is healed, a leader is elected
//   within a bounded time, takes a write, and every copy agrees with it.
//
// `TENTAFLOW_SIM_SEEDS` (how many) and `TENTAFLOW_SIM_FIRST` (from which seed)
// drive `the_long_run`; one seed is replayed with the count set to 1, with the
// nodes' logs if `TENTAFLOW_SIM_LOG` is set.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::future::LocalBoxFuture;
use parking_lot::Mutex;
use tentaflow_bus::disk::SimulatedDisk;
use tentaflow_bus::{BatchBuilder, BatchView, Partition, RecordInput};

use self::ledger::Ledger;
use self::network::{Network, Process};
use self::node::Node;
use super::{LocalRole, PartitionKey};
use crate::bus::dlq::DiscardStore;
use crate::bus::groups::GroupOffsetStore;
use crate::bus::producer::ProducerSeqStore;
use crate::bus::replication::assignment::PartitionAssignment;
use crate::bus::replication::follower::FollowerStores;
use crate::bus::replication::seam::{self, simulated::Machine, Instant};
use crate::bus::topics::{AckGuarantee, Acks, WriteRule};
use crate::bus::ReplicationCoordinator;

mod ledger;
mod network;
mod node;
mod scenarios;

const INSTANCE: &str = "tentabus-00000001";
const ORG: &str = "org-1";
const TOPIC: &str = "orders";

/// A healthy cluster must take a write again within this much virtual time. A
/// restarted node waits out `RESTART_STAND_GRACE` (60 s), up to twice, before
/// it stands unanswered.
const RECOVERY_LIMIT: Duration = Duration::from_secs(240);
/// And every copy must agree with the leader within this much more.
const CATCH_UP_LIMIT: Duration = Duration::from_secs(60);

fn roll(limit: u64) -> u64 {
    seam::simulated::current()
        .expect("only within a simulation")
        .roll(limit)
}

fn chance(percent: u64) -> bool {
    roll(100) < percent
}

/// One of `choices`, in milliseconds.
fn pick(choices: &[u64]) -> Duration {
    Duration::from_millis(choices[roll(choices.len() as u64) as usize])
}

fn one_of(nodes: &[usize]) -> usize {
    nodes[roll(nodes.len() as u64) as usize]
}

fn key() -> PartitionKey {
    (ORG.to_string(), TOPIC.to_string(), 0)
}

/// A row as the trace shows it.
fn shown(row: &PartitionAssignment) -> String {
    // A leader reports its in-sync set in no particular order.
    let mut isr = row.isr.clone();
    isr.sort();
    format!(
        "epoch {} leader {} set {} isr {}",
        row.leader_epoch,
        row.leader_node_id,
        row.replicas.concat(),
        isr.concat()
    )
}

struct Acknowledged {
    value: u64,
    epoch: u32,
}

#[derive(Default)]
struct History {
    last_value: u64,
    /// By offset: what a producer was told is safe.
    acknowledged: BTreeMap<u64, Acknowledged>,
    /// The first broken invariant.
    broken: Option<String>,
}

/// The records of one node's log, kept up to date with it.
#[derive(Default)]
struct LogCopy {
    life: u64,
    truncations: u64,
    /// By offset.
    values: Vec<u64>,
}

impl LogCopy {
    fn refresh(&mut self, node: &Node) {
        let partition = &node.partition;
        if (self.life, self.truncations) != (node.process.life, partition.truncation_count()) {
            self.life = node.process.life;
            self.truncations = partition.truncation_count();
            self.values.clear();
        }
        self.values
            .extend(read_log(partition, self.values.len() as u64));
    }
}

fn read_log(partition: &Partition, from: u64) -> Vec<u64> {
    let reader = partition.open_reader();
    let mut values = Vec::new();
    loop {
        let at = from + values.len() as u64;
        let batches = reader
            .fetch_raw_to_end_of_log(at, 1 << 20)
            .expect("reading the log");
        if batches.is_empty() {
            return values;
        }
        for batch in batches {
            let view = BatchView::parse(batch.bytes).expect("a whole batch");
            for record in view.records() {
                let payload = record.expect("a whole record").payload;
                values.push(u64::from_le_bytes(
                    payload[..8].try_into().expect("8 bytes"),
                ));
            }
        }
    }
}

struct World {
    names: Vec<String>,
    net: Arc<Network>,
    ledger: Ledger,
    rule: WriteRule,
    batches_per_segment: u32,
    stores: FollowerStores,
    root: PathBuf,
    nodes: Mutex<Vec<Option<Arc<Node>>>>,
    /// Where each node's last process left its files.
    dirs: Mutex<Vec<Option<PathBuf>>>,
    lives: AtomicU64,
    history: Mutex<History>,
    logs: Mutex<Vec<LogCopy>>,
    /// Role and row of each node as last put in the trace.
    seen: Mutex<Vec<String>>,
    trace: Mutex<Vec<String>>,
    /// Blocking operations (publishes, admin requests) under way.
    busy: AtomicU64,
    /// An admin request runs on the node.
    admin: Mutex<BTreeSet<usize>>,
    /// The nodes that left every set and changed their environment. The
    /// others must do without them.
    gone: Mutex<BTreeSet<usize>>,
    /// Copies taken out of the set.
    removed: AtomicU64,
    /// Former leaders that stopped while their log was being cut back.
    cut_short: AtomicU64,
    /// Logs that a disk error stopped.
    logs_stopped: AtomicU64,
    /// Every disk of the run: a stopped one stays stopped to the end.
    disks: Mutex<Vec<Arc<SimulatedDisk>>>,
}

impl World {
    fn note(&self, what: String) {
        let at = seam::simulated::current()
            .map(|machine| machine.elapsed())
            .unwrap_or_default();
        self.trace
            .lock()
            .push(format!("[{:>8.3}] {what}", at.as_secs_f64()));
    }

    fn broke(&self, what: String) {
        self.note(format!("BROKEN: {what}"));
        self.history.lock().broken.get_or_insert(what);
    }

    fn node_named(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|known| known == name)
    }

    fn node(&self, node: usize) -> Option<Arc<Node>> {
        self.nodes.lock()[node].clone()
    }

    fn place(&self, node: usize, running: Arc<Node>) {
        self.nodes.lock()[node] = Some(running);
    }

    /// Takes one durable step on the node's disk, outside its partition.
    fn step(&self, node: usize, what: &str) -> bool {
        self.node(node)
            .is_some_and(|node| node.disk.step(std::path::Path::new(what)).is_ok())
    }

    fn running(&self) -> Vec<Arc<Node>> {
        self.nodes
            .lock()
            .iter()
            .flatten()
            .filter(|node| self.net.runs(node.process))
            .cloned()
            .collect()
    }

    /// The nodes that lead by their own account, with the epoch they lead at.
    fn leaders(&self) -> Vec<(Arc<Node>, u32)> {
        self.running()
            .into_iter()
            .filter_map(|node| {
                let epoch = node
                    .manager
                    .registry
                    .get(&key())
                    .filter(|entry| entry.role == LocalRole::Leader && entry.leader.is_some())
                    .map(|entry| entry.assignment.leader_epoch)?;
                Some((node, epoch))
            })
            .collect()
    }

    /// The leader a client that knows the latest row would find.
    fn newest_leader(&self) -> Option<Arc<Node>> {
        self.leaders()
            .into_iter()
            .max_by_key(|(_, epoch)| *epoch)
            .map(|(node, _)| node)
    }

    async fn start(self: &Arc<Self>, node: usize) {
        self.gone.lock().remove(&node);
        let life = self.lives.fetch_add(1, Ordering::SeqCst) + 1;
        let process = Process { node, life };
        let last = self.dirs.lock()[node].take();
        let (_, dir) = node::start(self, process, last).await;
        self.dirs.lock()[node] = Some(dir);
        self.note(format!("{} starts", self.names[node]));
    }

    /// Ends the node's process where its disk stands.
    fn crash(&self, node: usize, noticed: bool) {
        let Some(running) = self.nodes.lock()[node].take() else {
            return;
        };
        let at = running
            .disk
            .stopped_at()
            .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()));
        running.disk.stop();
        self.logs_stopped
            .fetch_add(u64::from(running.partition.has_stopped()), Ordering::SeqCst);
        running.manager.shutdown();
        self.net.stopped(running.process, noticed);
        self.note(format!(
            "{} crashes{}{}",
            self.names[node],
            at.map(|file| format!(" before writing {file}"))
                .unwrap_or_default(),
            if noticed { "" } else { ", silently" },
        ));
    }

    /// Ends the processes whose disks have stopped under them.
    fn bury(&self) {
        let stopped: Vec<usize> = self
            .nodes
            .lock()
            .iter()
            .flatten()
            .filter(|node| node.disk.is_stopped())
            .map(|node| node.process.node)
            .collect();
        for node in stopped {
            self.crash(node, chance(50));
        }
    }

    /// Puts every change of a node's role or row in the trace.
    fn observe(&self) {
        for node in self.running() {
            let at = node.process.node;
            let now = node
                .manager
                .registry
                .get(&key())
                .map(|entry| {
                    format!(
                        "{:?}{}, {}",
                        entry.role,
                        if entry.leader.is_some() || entry.follower.is_some() {
                            ""
                        } else {
                            " (idle)"
                        },
                        shown(&entry.assignment)
                    )
                })
                .unwrap_or_else(|| "holds nothing".to_string());
            let changed = {
                let mut seen = self.seen.lock();
                let changed = seen[at] != now;
                seen[at].clone_from(&now);
                changed
            };
            if changed {
                let partition = &node.partition;
                self.note(format!(
                    "{}: {now}; log end {} epoch {} committed {} fence {}",
                    self.names[at],
                    partition.log_end_offset(),
                    partition.log_epoch(),
                    partition.committed_offset(),
                    partition.leader_epoch(),
                ));
            }
        }
    }

    /// Every acknowledged write must be in the log of every leader of its
    /// epoch or a later one.
    fn check_leaders(&self) {
        for (node, epoch) in self.leaders() {
            // Its own log knows a later epoch: a node back from a restart that
            // has not heard what became of its term. It takes no write and no
            // copy accepts it.
            if node.partition.leader_epoch() > epoch {
                continue;
            }
            let at = node.process.node;
            let mut logs = self.logs.lock();
            let log = &mut logs[at];
            log.refresh(&node);
            let lost = {
                let history = self.history.lock();
                if history.broken.is_some() {
                    return;
                }
                history
                    .acknowledged
                    .iter()
                    .filter(|(_, write)| write.epoch <= epoch)
                    .find(|(offset, write)| log.values.get(**offset as usize) != Some(&write.value))
                    .map(|(offset, write)| (*offset, write.value, write.epoch))
            };
            if let Some((offset, value, acked_at)) = lost {
                self.broke(format!(
                    "{} leads at epoch {epoch} without write {value}, acknowledged at offset \
                     {offset} in epoch {acked_at}; it holds {:?} there",
                    self.names[at],
                    log.values.get(offset as usize)
                ));
            }
        }
    }

    fn acknowledge(&self, by: &str, epoch: u32, base: u64, values: &[u64]) {
        let mut history = self.history.lock();
        for (offset, value) in (base..).zip(values) {
            let write = Acknowledged {
                value: *value,
                epoch,
            };
            if let Some(other) = history.acknowledged.insert(offset, write) {
                let what = format!(
                    "{by} acknowledged write {value} at offset {offset} in epoch {epoch}, where \
                     write {} was acknowledged in epoch {}",
                    other.value, other.epoch
                );
                history.broken.get_or_insert(what);
            }
        }
    }

    fn broken(&self) -> Option<String> {
        self.history.lock().broken.clone()
    }
}

/// Counts an operation as under way until it ends.
struct Busy(Arc<World>);

impl Busy {
    fn new(world: &Arc<World>) -> Self {
        world.busy.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(world))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One publish on `node`, the way `BusService::publish` goes about it: admitted
/// by the coordinator, appended under the admitted term, then held until
/// enough copies have it. `true` when the producer was told it is safe.
fn publish(
    world: &Arc<World>,
    node: Arc<Node>,
    patience: Duration,
) -> tokio::task::JoinHandle<bool> {
    let busy = Busy::new(world);
    let world = Arc::clone(world);
    seam::spawn_blocking(move || {
        let _busy = busy;
        let name = world.names[node.process.node].clone();
        let manager = &node.manager;
        let term = match manager.preflight_rule(ORG, TOPIC, 0, world.rule) {
            Ok(term) => term,
            Err(_) => return false,
        };
        let values: Vec<u64> = {
            let mut history = world.history.lock();
            let count = 1 + roll(3);
            (0..count)
                .map(|_| {
                    history.last_value += 1;
                    history.last_value
                })
                .collect()
        };
        let mut batch = BatchBuilder::new(0, 0);
        for value in &values {
            let payload = Bytes::copy_from_slice(&value.to_le_bytes());
            batch
                .push(RecordInput::new(payload, seam::now_ms()))
                .expect("a small record");
        }
        let batch = batch.build().expect("a small batch");
        let Ok(appended) = node.partition.append_batch_as_leader(batch, term.epoch) else {
            return false;
        };
        let next = appended.base_offset + values.len() as u64;
        let outcome = match manager.await_acks_rule(ORG, TOPIC, 0, next, world.rule, term, patience)
        {
            Ok(outcome) if outcome.acked_nodes >= outcome.required => outcome,
            _ => return false,
        };
        // A process that died meanwhile told nobody.
        if !world.net.runs(node.process) {
            return false;
        }
        world.note(format!(
            "{name} acknowledges {values:?} at {} in epoch {}, on {} of {} copies",
            appended.base_offset, term.epoch, outcome.acked_nodes, outcome.required
        ));
        world.acknowledge(&name, term.epoch, appended.base_offset, &values);
        true
    })
}

/// Asks the leader `node` to add a copy on `joining`.
fn add_copy(world: &Arc<World>, node: Arc<Node>, joining: usize) -> tokio::task::JoinHandle<bool> {
    let at = node.process.node;
    if !world.admin.lock().insert(at) {
        return tokio::spawn(async { false });
    }
    let busy = Busy::new(world);
    let world = Arc::clone(world);
    seam::spawn_blocking(move || {
        let _busy = busy;
        let name = world.names[at].clone();
        let added = node.manager.current_row(&key()).is_some_and(|row| {
            let mut set = row.replicas.clone();
            if set.contains(&world.names[joining]) {
                return false;
            }
            set.push(world.names[joining].clone());
            world.note(format!(
                "{name} is asked to add a copy on {} to {} at epoch {}",
                world.names[joining],
                row.replicas.concat(),
                row.leader_epoch
            ));
            let outcome = node
                .manager
                .add_replicas(ORG, TOPIC, 0, row.leader_epoch, &set);
            world.note(match &outcome {
                Ok(_) => format!("{name} added {}", world.names[joining]),
                Err(e) => format!("{name} did not add {}: {e}", world.names[joining]),
            });
            outcome.is_ok()
        });
        world.admin.lock().remove(&at);
        added
    })
}

/// Has `node` leave the set, as it does before it changes its environment.
/// `Some(left)` when it may go now, `None` when it has to stay for a change it
/// agreed to.
fn leave(
    world: &Arc<World>,
    node: Arc<Node>,
    budget: Duration,
) -> tokio::task::JoinHandle<Option<bool>> {
    let busy = Busy::new(world);
    let world = Arc::clone(world);
    seam::spawn_blocking(move || {
        let _busy = busy;
        let name = world.names[node.process.node].clone();
        world.note(format!("{name} is to change its environment"));
        match node.manager.leave_replica_sets(budget) {
            Ok(departure) => {
                let left = departure.left > 0;
                let kept = departure.kept.first().map(|copy| copy.reason.clone());
                world.removed.fetch_add(u64::from(left), Ordering::SeqCst);
                world.note(match kept {
                    Some(reason) => format!("{name} goes, its copy stays in the set: {reason}"),
                    None => format!("{name} goes, taken out of the set: {left}"),
                });
                Some(left)
            }
            Err(e) => {
                world.note(format!("{name} may not go now: {e}"));
                None
            }
        }
    })
}

/// Asks the leader `node` to hand the partition to `target`.
fn transfer(world: &Arc<World>, node: Arc<Node>, target: String) {
    let at = node.process.node;
    if !world.admin.lock().insert(at) {
        return;
    }
    let busy = Busy::new(world);
    let world = Arc::clone(world);
    seam::spawn_blocking(move || {
        let _busy = busy;
        let name = world.names[at].clone();
        world.note(format!("{name} is asked to hand over to {target}"));
        let outcome = node.manager.transfer_leader(ORG, TOPIC, 0, &target);
        world.note(match outcome {
            Ok(epoch) => format!("{name} handed over to {target} at epoch {epoch}"),
            Err(e) => format!("{name} did not hand over to {target}: {e}"),
        });
        world.admin.lock().remove(&at);
    });
}

/// Has the leader `node` of `epoch` put its copies in `order`.
fn reorder(world: &Arc<World>, node: Arc<Node>, epoch: u32, order: Vec<String>) {
    let at = node.process.node;
    if !world.admin.lock().insert(at) {
        return;
    }
    let busy = Busy::new(world);
    let world = Arc::clone(world);
    seam::spawn_blocking(move || {
        let _busy = busy;
        let outcome = node.manager.reorder_replicas(ORG, TOPIC, 0, epoch, &order);
        if let Ok(Some(epoch)) = outcome {
            world.note(format!(
                "{} puts its copies in the order {} at epoch {epoch}",
                world.names[at],
                order.concat()
            ));
        }
        world.admin.lock().remove(&at);
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Publish,
    CutOneWay,
    CutBothWays,
    Isolate,
    Split,
    Heal,
    HealAll,
    Crash,
    CrashSoon,
    Start,
    AddCopy,
    /// A change of the set cut short and asked for again: `ask_twice`.
    AskTwice,
    /// The leader goes right after the set grew: `grow_and_lose_the_leader`.
    GrowAndLose,
    /// A node changes its environment: `a_node_leaves`.
    Leave,
    /// A copy stops while its log is being cut back: `cut_a_log_short`.
    CutShort,
    Transfer,
    Reorder,
    Slow,
    /// Every node that runs stops at once and comes back: `all_restart`.
    RestartAll,
    /// An error that passes: it may stop the log of a copy for good.
    DiskError,
}

const EVENTS: [(Event, u64); 20] = [
    (Event::Publish, 30),
    (Event::CutOneWay, 4),
    (Event::CutBothWays, 6),
    (Event::Isolate, 5),
    (Event::Split, 4),
    (Event::Heal, 10),
    (Event::HealAll, 6),
    (Event::Crash, 4),
    (Event::CrashSoon, 5),
    (Event::Start, 12),
    (Event::AddCopy, 10),
    (Event::AskTwice, 3),
    (Event::GrowAndLose, 3),
    (Event::Leave, 4),
    (Event::CutShort, 3),
    (Event::Transfer, 5),
    (Event::Reorder, 3),
    (Event::Slow, 4),
    (Event::RestartAll, 2),
    (Event::DiskError, 4),
];

/// What one seed does more and less of: every seed leans its own way, so some
/// hardly cut a link and others hardly do anything else.
struct Leaning {
    weights: Vec<(Event, u64)>,
    steps: u64,
    /// The chance that something goes wrong around a write just acknowledged
    /// or a change of the set just asked for, in percent.
    spite: u64,
}

impl Leaning {
    fn roll() -> Self {
        Self {
            weights: EVENTS
                .iter()
                .map(|(event, weight)| {
                    let lean = [0, 1, 2, 2, 4, 8][roll(6) as usize];
                    let least = u64::from(matches!(
                        event,
                        Event::Publish | Event::Start | Event::HealAll
                    ));
                    (*event, (weight * lean / 2).max(least))
                })
                .collect(),
            steps: 30 + roll(90),
            spite: [0, 10, 30, 60][roll(4) as usize],
        }
    }

    fn event(&self) -> Event {
        let total = self.weights.iter().map(|(_, weight)| weight).sum();
        let mut at = roll(total);
        for (event, weight) in &self.weights {
            if at < *weight {
                return *event;
            }
            at -= weight;
        }
        Event::Publish
    }
}

fn pause() -> Duration {
    Duration::from_millis(match roll(10) {
        0..=4 => roll(50),
        5..=7 => roll(1_000),
        8 => roll(4_000),
        _ => roll(15_000),
    })
}

struct Run {
    world: Arc<World>,
    leaning: Leaning,
}

/// What happens in a directed run, in order, on the nodes a, b and c with a
/// copy each. `None` when something it waits for did not come about.
type Scenario = for<'a> fn(&'a Run) -> LocalBoxFuture<'a, Option<()>>;

impl Run {
    fn any_node(&self) -> usize {
        roll(self.world.names.len() as u64) as usize
    }

    fn any_link(&self) -> (usize, usize) {
        let a = self.any_node();
        let b = (a + 1 + roll(self.world.names.len() as u64 - 1) as usize) % self.world.names.len();
        (a, b)
    }

    fn isolate(&self, node: usize) {
        self.world
            .note(format!("{} is cut off", self.world.names[node]));
        for peer in (0..self.world.names.len()).filter(|peer| *peer != node) {
            self.world.net.cut(node, peer);
            self.world.net.cut(peer, node);
        }
    }

    fn reconnect(&self, node: usize) {
        self.world
            .note(format!("{} is reachable again", self.world.names[node]));
        for peer in (0..self.world.names.len()).filter(|peer| *peer != node) {
            self.world.net.heal(node, peer);
            self.world.net.heal(peer, node);
        }
    }

    /// Stops the node's disk a few durable steps from now.
    fn crash_soon(&self, node: usize) {
        if let Some(running) = self.world.node(node) {
            self.crash_after(&running, roll([3, 8, 30][roll(3) as usize]));
        }
    }

    fn crash_after(&self, node: &Node, steps: u64) {
        node.disk.stop_after(steps);
        self.world.note(format!(
            "{} will crash after {steps} more writes",
            self.world.names[node.process.node]
        ));
    }

    /// Something goes wrong at `node` or at random, right when it matters.
    fn spite(&self, node: usize) {
        if !chance(self.leaning.spite) {
            return;
        }
        let victim = if chance(50) { node } else { self.any_node() };
        match roll(4) {
            0 => self.isolate(victim),
            1 => self.world.crash(victim, chance(50)),
            2 => self.crash_soon(victim),
            _ => {
                let (a, b) = self.any_link();
                self.cut(a, b);
            }
        }
    }

    fn cut(&self, a: usize, b: usize) {
        let names = &self.world.names;
        self.world.note(format!("{}-{} is cut", names[a], names[b]));
        self.world.net.cut(a, b);
        self.world.net.cut(b, a);
    }

    fn split(&self, side: &[bool]) {
        let names = &self.world.names;
        let shown: String = (0..names.len())
            .filter(|node| side[*node])
            .map(|node| names[node].as_str())
            .collect();
        self.world
            .note(format!("the network splits: {{{shown}}} and the rest"));
        for a in 0..names.len() {
            for b in (0..names.len()).filter(|b| side[a] != side[*b]) {
                self.world.net.cut(a, b);
            }
        }
    }

    /// One of the nodes that take themselves for the leader, with the row it
    /// goes by.
    fn any_leader(&self) -> Option<(Arc<Node>, PartitionAssignment)> {
        let mut leaders = self.world.leaders();
        if leaders.is_empty() {
            return None;
        }
        let (leader, _) = leaders.swap_remove(roll(leaders.len() as u64) as usize);
        let row = leader.manager.current_row(&key())?;
        Some((leader, row))
    }

    /// The leader whose set can grow, with the other copies and the nodes that
    /// hold none.
    fn to_grow(&self) -> Option<(Arc<Node>, Vec<usize>, Vec<usize>)> {
        let names = &self.world.names;
        let leader = self.world.newest_leader()?;
        let row = leader.manager.current_row(&key())?;
        let (copies, outside): (Vec<usize>, Vec<usize>) =
            (0..names.len()).partition(|node| row.replicas.contains(&names[*node]));
        let others = copies
            .into_iter()
            .filter(|node| *node != leader.process.node)
            .collect();
        (!outside.is_empty()).then_some((leader, others, outside))
    }

    /// Lets `time` pass or `done` come true; `false` once an invariant is
    /// broken.
    async fn pass(&self, time: Duration, done: impl Fn() -> bool) -> bool {
        let until = Instant::now() + time;
        while Instant::now() < until && !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if !self.look() {
                return false;
            }
        }
        true
    }

    /// A leader stops within a few durable steps of being asked for a copy,
    /// comes back and is asked again, and may stop again. One copy hears only
    /// the first request and another only the second, so the two may agree to
    /// different changes of the same epoch.
    async fn ask_twice(&self) {
        let world = &self.world;
        let Some((leader, others, outside)) = self.to_grow() else {
            return;
        };
        let at = leader.process.node;
        drop(leader);
        let hears_first = (!others.is_empty()).then(|| one_of(&others));
        let hears_second = others.into_iter().find(|node| Some(*node) != hears_first);
        if let Some(node) = hears_second {
            self.isolate(node);
        }
        if !self.ask_for_a_copy(at, &outside).await {
            return;
        }
        if let Some(node) = hears_first {
            self.isolate(node);
        }
        if let Some(node) = hears_second {
            self.reconnect(node);
        }
        if world.node(at).is_none() {
            world.start(at).await;
        }
        if self.ask_for_a_copy(at, &outside).await && chance(50) {
            world.note("the network heals".to_string());
            world.net.heal_all();
        }
    }

    /// Asks `at`, once it leads, for a copy until it adds one or stops within
    /// a few durable steps of being asked. `false` once an invariant is
    /// broken.
    async fn ask_for_a_copy(&self, at: usize, outside: &[usize]) -> bool {
        let world = &self.world;
        let leads = || world.leaders().iter().any(|(n, _)| n.process.node == at);
        if !self.pass(Duration::from_secs(10), leads).await {
            return false;
        }
        for _ in 0..4 {
            let Some(leader) = world.node(at).filter(|_| leads()) else {
                break;
            };
            if chance(80) {
                self.crash_after(&leader, roll(3));
            }
            let request = add_copy(world, Arc::clone(&leader), one_of(outside));
            let settled = || request.is_finished() || world.node(at).is_none();
            if !self.pass(Duration::from_secs(10), settled).await {
                return false;
            }
            if world.node(at).is_none() || (settled() && request.await.unwrap_or(false)) {
                break;
            }
            // Not in sync yet, or the request before is still under way.
            leader.disk.keep_running();
            if !self.pass(Duration::from_secs(1), || false).await {
                return false;
            }
        }
        true
    }

    /// The set grows, and the leader is gone as soon as a write is safe on the
    /// new copy. An old copy that stopped hearing the leader in time knows
    /// neither the write nor that the new copy counts.
    async fn grow_and_lose_the_leader(&self) {
        let world = &self.world;
        let Some((leader, others, outside)) = self.to_grow() else {
            return;
        };
        let at = leader.process.node;
        let request = add_copy(world, Arc::clone(&leader), one_of(&outside));
        if !matches!(
            tokio::time::timeout(Duration::from_secs(10), request).await,
            Ok(Ok(true))
        ) {
            return;
        }
        if !others.is_empty() {
            self.cut(at, one_of(&others));
        }
        for _ in 0..1 + roll(3) {
            if !self.pass(pick(&[100, 1_000, 3_000]), || false).await {
                return;
            }
            let write = publish(world, Arc::clone(&leader), Duration::from_secs(3));
            if write.await.unwrap_or(false) {
                break;
            }
        }
        if chance(50) {
            self.isolate(at);
        } else {
            world.crash(at, chance(50));
        }
    }

    /// A copy leaves the set for another environment, often right after a
    /// write that only it and the leader have. The leader may stop in the
    /// middle of taking it out, and the copies finish that without it. Once the
    /// copy has left, the leader may go too, or all that stay stop together: they
    /// must hold everything between them.
    async fn a_node_leaves(&self) {
        let world = &self.world;
        let names = &world.names;
        let Some(leader) = world.newest_leader() else {
            return;
        };
        let at = leader.process.node;
        let Some(row) = leader.manager.current_row(&key()) else {
            return;
        };
        let others: Vec<usize> = (0..names.len())
            .filter(|node| *node != at && row.replicas.contains(&names[*node]))
            .collect();
        if others.is_empty() {
            return;
        }
        let leaving = if chance(80) { one_of(&others) } else { at };
        let behind = others.into_iter().find(|node| *node != leaving);
        if let Some(behind) = behind.filter(|_| chance(60)) {
            self.cut(at, behind);
            let write = publish(world, leader, Duration::from_secs(3));
            if !self
                .pass(Duration::from_secs(3), || write.is_finished())
                .await
            {
                return;
            }
        }
        let Some(node) = world.node(leaving) else {
            return;
        };
        // The copies may hear of the new set from each other long before the
        // ledger brings it, or only from each other.
        if chance(30) {
            let late: Vec<usize> = (0..names.len()).filter(|node| *node != leaving).collect();
            world.ledger.hold(&late);
        }
        self.it_goes(at, node).await;
        world.ledger.hold(&[]);
    }

    async fn it_goes(&self, at: usize, node: Arc<Node>) {
        let world = &self.world;
        let process = node.process;
        let leaving = process.node;
        if let Some(leader) = world.node(at).filter(|_| leaving != at && chance(40)) {
            self.crash_after(&leader, roll(3));
        }
        let request = leave(world, node, pick(&[2_000, 20_000]));
        if chance(50) {
            tokio::time::sleep(Duration::from_millis(roll(300))).await;
            self.spite(at);
        }
        let settled = || request.is_finished() || !world.net.runs(process);
        if !self.pass(Duration::from_secs(40), settled).await || !world.net.runs(process) {
            return;
        }
        let Some(left) = request.await.unwrap_or(None) else {
            return;
        };
        // Its connections to the old environment end a moment later. It may
        // come back: `World::start`.
        if !self.pass(pick(&[0, 100, 2_000]), || false).await || !world.net.runs(process) {
            return;
        }
        world.crash(leaving, chance(50));
        if left {
            world.gone.lock().insert(leaving);
            if chance(50) {
                world.ledger.wipe(world, leaving);
            }
        }
        if chance(25) {
            return self.all_restart().await;
        }
        if leaving != at && chance(50) {
            if chance(50) {
                self.isolate(at);
            } else {
                world.crash(at, chance(50));
            }
        }
    }

    /// All that run stop in one moment, as when a room loses its power, and come
    /// back with what is on their disks.
    async fn all_restart(&self) {
        let world = &self.world;
        let running: Vec<usize> = world.running().iter().map(|n| n.process.node).collect();
        for node in &running {
            world.crash(*node, chance(50));
        }
        if !self.pass(pick(&[100, 3_000, 15_000]), || false).await {
            return;
        }
        for node in running {
            world.start(node).await;
        }
    }

    /// Two leaders in turn are cut off with writes nobody else has, and the
    /// first leads again: it has nothing of the epoch of the second, whose log
    /// is cut back across the start of that epoch and stops in the middle.
    async fn cut_a_log_short(&self) {
        let world = &self.world;
        let Some(first) = world.newest_leader() else {
            return;
        };
        let at = first.process.node;
        let copies = |leader: &Node| leader.manager.current_row(&key()).map(|row| row.replicas);
        if copies(&first).is_none_or(|set| set.len() < 3) {
            return;
        }
        self.isolate(at);
        self.write_alone(first).await;
        let Some(second) = self.a_leader_other_than(at).await else {
            return;
        };
        let behind = second.process.node;
        self.isolate(behind);
        self.write_alone(second).await;
        self.reconnect(at);
        self.isolate(behind);
        if self.a_leader_other_than(behind).await.is_none() {
            return;
        }
        let Some(former) = world.node(behind) else {
            return;
        };
        self.crash_after(&former, roll(8));
        self.reconnect(behind);
        let down = || world.node(behind).is_none();
        if !self.pass(Duration::from_secs(20), down).await {
            return;
        }
        if world.node(behind).is_some() {
            former.disk.keep_running();
            return;
        }
        let file = former.disk.stopped_at();
        let file = file.and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()));
        if file.is_some_and(|name| name.ends_with(".log") || name.contains("epochs")) {
            world.cut_short.fetch_add(1, Ordering::SeqCst);
        }
        world.start(behind).await;
    }

    /// A few writes on a leader that reaches nobody.
    async fn write_alone(&self, leader: Arc<Node>) {
        for _ in 0..1 + roll(4) {
            let write = publish(&self.world, Arc::clone(&leader), Duration::from_millis(200));
            let _ = write.await;
        }
    }

    /// Waits for a leader of a later epoch than any now on a node other than
    /// `node`.
    async fn a_leader_other_than(&self, node: usize) -> Option<Arc<Node>> {
        let world = &self.world;
        let others = || {
            world
                .newest_leader()
                .filter(|leader| leader.process.node != node)
        };
        self.pass(Duration::from_secs(40), || others().is_some())
            .await
            .then(others)
            .flatten()
    }

    async fn happen(&self, event: Event) {
        let world = &self.world;
        let names = &world.names;
        match event {
            Event::Publish => {
                let leaders = world.leaders();
                if leaders.is_empty() {
                    return;
                }
                let (leader, _) = leaders[roll(leaders.len() as u64) as usize].clone();
                let at = leader.process.node;
                let write = publish(world, leader, pick(&[500, 2_000, 5_000]));
                if chance(70) {
                    // A producer that waits; what comes next comes right after
                    // its answer.
                    let _ = tokio::time::timeout(pick(&[50, 300, 1_500]), write).await;
                    self.spite(at);
                }
            }
            Event::CutOneWay => {
                let (a, b) = self.any_link();
                world.note(format!("{} -> {} is cut", names[a], names[b]));
                world.net.cut(a, b);
            }
            Event::CutBothWays => {
                let (a, b) = self.any_link();
                self.cut(a, b);
            }
            Event::Isolate => self.isolate(self.any_node()),
            Event::Split => {
                let side: Vec<bool> = names.iter().map(|_| chance(50)).collect();
                self.split(&side);
            }
            Event::Heal => self.reconnect(self.any_node()),
            Event::HealAll => {
                world.note("the network heals".to_string());
                world.net.heal_all();
            }
            Event::Crash => world.crash(self.any_node(), chance(50)),
            Event::CrashSoon => self.crash_soon(self.any_node()),
            Event::Start => {
                // Rarely, one that changed its environment changes it back.
                let back = chance(25);
                let down: Vec<usize> = (0..names.len())
                    .filter(|node| world.node(*node).is_none())
                    .filter(|node| back || !world.gone.lock().contains(node))
                    .collect();
                if !down.is_empty() {
                    world.start(down[roll(down.len() as u64) as usize]).await;
                }
            }
            Event::AddCopy => {
                let Some((leader, _, outside)) = self.to_grow() else {
                    return;
                };
                let at = leader.process.node;
                let request = add_copy(world, leader, one_of(&outside));
                if chance(50) {
                    tokio::time::sleep(Duration::from_millis(roll(100))).await;
                    self.spite(at);
                } else if chance(50) {
                    let _ = request.await;
                }
            }
            Event::AskTwice => self.ask_twice().await,
            Event::GrowAndLose => self.grow_and_lose_the_leader().await,
            Event::Leave => self.a_node_leaves().await,
            Event::CutShort => self.cut_a_log_short().await,
            Event::Transfer => {
                let Some((leader, row)) = self.any_leader() else {
                    return;
                };
                let target = row.replicas[roll(row.replicas.len() as u64) as usize].clone();
                let at = leader.process.node;
                if target != names[at] {
                    // The two of them alone: the rest may elect a leader of
                    // their own while the handover is under way.
                    if chance(self.leaning.spite) {
                        let side: Vec<bool> = (0..names.len())
                            .map(|node| node == at || names[node] == target)
                            .collect();
                        self.split(&side);
                    }
                    transfer(world, leader, target);
                    if chance(50) {
                        tokio::time::sleep(Duration::from_millis(roll(100))).await;
                        self.spite(at);
                    }
                }
            }
            Event::Reorder => {
                let Some((leader, row)) = self.any_leader() else {
                    return;
                };
                let at = leader.process.node;
                if chance(self.leaning.spite) {
                    self.isolate(at);
                }
                let mut order = row.replicas.clone();
                order.rotate_left(1);
                reorder(world, leader, row.leader_epoch, order);
            }
            Event::Slow => {
                let (a, b) = self.any_link();
                let limit = [network::FAST, 200, 2_000][roll(3) as usize];
                world.note(format!(
                    "{} -> {} takes up to {limit} ms",
                    names[a], names[b]
                ));
                world.net.set_latency(a, b, limit);
            }
            Event::RestartAll => self.all_restart().await,
            Event::DiskError => {
                let Some(node) = world.node(self.any_node()) else {
                    return;
                };
                let (before, failing) = (roll(8), 1 + roll(3));
                node.disk.fail_after(before, failing);
                world.note(format!(
                    "{} fails {failing} disk operations after {before} more",
                    names[node.process.node]
                ));
            }
        }
    }

    /// One look at the cluster; `false` once an invariant is broken.
    fn look(&self) -> bool {
        self.world.bury();
        self.world.observe();
        self.world.check_leaders();
        self.world.broken().is_none()
    }

    async fn chaos(&self) -> bool {
        for _ in 0..self.leaning.steps {
            let until = Instant::now() + pause();
            // Looked at on the way, not only at the end: a leader that comes
            // and goes within one pause must hold every write too.
            while Instant::now() < until {
                let left = until.saturating_duration_since(Instant::now());
                tokio::time::sleep(left.min(Duration::from_millis(250))).await;
                if !self.look() {
                    return false;
                }
            }
            self.happen(self.leaning.event()).await;
            if !self.look() {
                return false;
            }
        }
        true
    }

    /// Every node comes back and the network heals: a leader must take a write
    /// in bounded time, and then every copy must agree with it. A node that
    /// left stays away until that write, for as long as no set names it: the
    /// others must do without it. A node whose log a disk error stopped is
    /// restarted, which is what the administrator is told to do.
    async fn recover(&self) -> bool {
        let world = &self.world;
        world.note("every node comes back and the network heals".to_string());
        world.net.heal_all();
        world.ledger.hold(&[]);
        for node in 0..world.names.len() {
            if let Some(running) = world.node(node) {
                running.disk.keep_running();
                if running.partition.has_stopped() {
                    world.crash(node, true);
                }
            }
        }
        self.look();
        let give_up = Instant::now() + RECOVERY_LIMIT;
        let leader = loop {
            // Again each time: a change begun before may finish only now, and
            // name a node that has left since.
            let newest = world.ledger.latest();
            for node in 0..world.names.len() {
                let named = newest
                    .as_ref()
                    .is_none_or(|row| row.replicas.contains(&world.names[node]));
                if world.node(node).is_none() && (named || !world.gone.lock().contains(&node)) {
                    world.start(node).await;
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            if !self.look() {
                return false;
            }
            if Instant::now() >= give_up {
                world.broke(format!(
                    "no leader took a write within {RECOVERY_LIMIT:?} of a healthy cluster"
                ));
                return false;
            }
            if let Some(leader) = world.newest_leader() {
                // Fewer copies than a write needs: they are added, as an
                // administrator would.
                let set = leader.manager.current_row(&key()).map(|row| row.replicas);
                let set = set.unwrap_or_default();
                if set.len() < world.rule.configured_rf as usize / 2 + 1 {
                    let joining = (0..world.names.len())
                        .filter(|node| !set.contains(&world.names[*node]))
                        .min_by_key(|node| world.node(*node).is_none())
                        .expect("fewer copies than nodes");
                    if world.node(joining).is_none() {
                        world.start(joining).await;
                    }
                    let _ = add_copy(world, leader, joining).await;
                    continue;
                }
                let write = publish(world, Arc::clone(&leader), Duration::from_secs(3));
                if write.await.unwrap_or(false) {
                    break leader;
                }
            }
        };
        world.note(format!(
            "{} takes writes again",
            world.names[leader.process.node]
        ));
        for node in 0..world.names.len() {
            if world.node(node).is_none() {
                world.start(node).await;
            }
        }
        let give_up = Instant::now() + CATCH_UP_LIMIT;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if !self.look() {
                return false;
            }
            let Some(difference) = self.difference() else {
                return true;
            };
            if Instant::now() >= give_up {
                world.broke(difference);
                return false;
            }
        }
    }

    /// Where the copies of the current set do not agree yet.
    fn difference(&self) -> Option<String> {
        let world = &self.world;
        let Some(leader) = world.newest_leader() else {
            return Some("the leader is gone again".to_string());
        };
        if world.busy.load(Ordering::SeqCst) != 0 || !world.ledger.all_delivered() {
            return Some("operations are still under way".to_string());
        }
        let row = leader.manager.current_row(&key())?;
        let expected = read_log(&leader.partition, 0);
        row.replicas.iter().find_map(|name| {
            let node = world.node(world.node_named(name)?)?;
            let held = read_log(&node.partition, 0);
            (held != expected).then(|| {
                format!(
                    "the log of {name} ({} records) differs from that of its leader {} ({})",
                    held.len(),
                    world.names[leader.process.node],
                    expected.len()
                )
            })
        })
    }
}

/// What one seed came to.
struct Outcome {
    disks: Vec<Arc<SimulatedDisk>>,
    trace: Vec<String>,
    broken: Option<String>,
    acknowledged: usize,
    /// Epochs a write was acknowledged in.
    epochs: usize,
    /// The set had gained a copy by the end.
    grew: bool,
    /// Copies taken out of the set on the way.
    removed: u64,
    /// Logs whose cut was stopped halfway.
    cut_short: u64,
    logs_stopped: u64,
    /// The scenario came to its end.
    played: bool,
}

async fn run(
    seed: u64,
    stores: FollowerStores,
    root: PathBuf,
    scenario: Option<Scenario>,
) -> Outcome {
    let _simulation = Machine::install(seed);
    let (nodes, copies) = match scenario {
        Some(_) => (3, 3),
        None => {
            let nodes = 3 + roll(3) as usize;
            (nodes, 1 + roll(nodes as u64) as usize)
        }
    };
    let mut names: Vec<String> = ["a", "b", "c", "d", "e"][..nodes]
        .iter()
        .map(|name| name.to_string())
        .collect();
    // The first leader is not always the one that wins every tie. A scenario
    // names its nodes.
    if scenario.is_none() {
        for at in (1..nodes).rev() {
            names.swap(at, roll(at as u64 + 1) as usize);
        }
    }
    let configured_rf = copies as u32 + roll(2) as u32 * roll((nodes - copies) as u64 + 1) as u32;
    let world = Arc::new(World {
        net: Network::new(nodes),
        ledger: Ledger::new(nodes),
        rule: WriteRule {
            acks: Acks::Quorum,
            guarantee: AckGuarantee::Majority,
            configured_rf,
        },
        batches_per_segment: 2 + roll(12) as u32,
        stores,
        root,
        nodes: Mutex::new((0..nodes).map(|_| None).collect()),
        dirs: Mutex::new(vec![None; nodes]),
        lives: AtomicU64::new(0),
        history: Mutex::default(),
        logs: Mutex::new((0..nodes).map(|_| LogCopy::default()).collect()),
        seen: Mutex::new(vec![String::new(); nodes]),
        trace: Mutex::default(),
        busy: AtomicU64::new(0),
        admin: Mutex::default(),
        gone: Mutex::default(),
        removed: AtomicU64::new(0),
        cut_short: AtomicU64::new(0),
        logs_stopped: AtomicU64::new(0),
        disks: Mutex::default(),
        names,
    });
    let leaning = Leaning::roll();
    world.note(format!(
        "{nodes} nodes, {copies} copies on {}, configured for {configured_rf}, {} steps, \
         leaning {:?}, spite {}",
        world.names[..copies].concat(),
        leaning.steps,
        leaning.weights,
        leaning.spite
    ));
    for node in 0..nodes {
        world.start(node).await;
    }
    // The topic is created the way `BusService::propose_assignment` does it.
    let set: Vec<String> = world.names[..copies].to_vec();
    let creator = world.node(0).expect("just started");
    let row = PartitionAssignment {
        instance_id: INSTANCE.to_string(),
        org_id: ORG.to_string(),
        topic: TOPIC.to_string(),
        partition: 0,
        leader_node_id: set[0].clone(),
        isr: set.clone(),
        replicas: set,
        leader_epoch: 1,
        updated_at_ms: seam::now_ms(),
        topic_generation: 0,
        epoch_slots: Default::default(),
    };
    creator
        .manager
        .assignments
        .propose(row)
        .expect("creating the topic");
    drop(creator);

    let run = Run { world, leaning };
    let mut played = false;
    let whole = match scenario {
        Some(scenario) => {
            played = scenario(&run).await.is_some();
            run.world.broken().is_none()
        }
        None => run.chaos().await,
    };
    let _ = whole && run.recover().await;
    let world = &run.world;
    world.observe();
    if let Some(panic) = seam::simulated::current().and_then(|machine| machine.panicked()) {
        world.broke(format!("a task panicked: {panic}"));
    }
    for node in 0..nodes {
        if let Some(node) = world.node(node) {
            node.manager.shutdown();
        }
    }
    let disks = world.disks.lock().clone();
    for disk in &disks {
        disk.stop();
    }
    let trace = world.trace.lock().clone();
    let grew = world
        .ledger
        .row(0)
        .is_some_and(|row| row.replicas.len() > copies);
    let history = world.history.lock();
    let epochs: BTreeSet<_> = history
        .acknowledged
        .values()
        .map(|write| write.epoch)
        .collect();
    let outcome = Outcome {
        disks,
        trace,
        broken: history.broken.clone(),
        acknowledged: history.acknowledged.len(),
        epochs: epochs.len(),
        grew,
        removed: world.removed.load(Ordering::SeqCst),
        cut_short: world.cut_short.load(Ordering::SeqCst),
        logs_stopped: world.logs_stopped.load(Ordering::SeqCst),
        played,
    };
    drop(history);
    outcome
}

/// Where the nodes keep their files: memory where there is any for that.
fn scratch() -> PathBuf {
    let memory = PathBuf::from("/dev/shm");
    if memory.is_dir() {
        memory
    } else {
        std::env::temp_dir()
    }
}

/// The stores of consumer groups and producers, which nothing here uses: one
/// set serves every seed.
fn open_stores(dir: &std::path::Path) -> FollowerStores {
    let db = fjall::Database::builder(dir)
        .open()
        .expect("a fjall database");
    FollowerStores {
        offsets: Arc::new(GroupOffsetStore::open(&db).expect("offsets")),
        discarded: Arc::new(DiscardStore::open(&db).expect("discards")),
        producer_seq: Arc::new(ProducerSeqStore::open(&db).expect("producers")),
        groups: None,
    }
}

fn run_seed(seed: u64, stores: &FollowerStores, scenario: Option<Scenario>) -> Outcome {
    let root = tempfile::Builder::new()
        .prefix("tentabus-sim-")
        .tempdir_in(scratch())
        .expect("a directory for the run");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a runtime");
    let root_dir = root.path().to_path_buf();
    let outcome = runtime.block_on(run(seed, stores.clone(), root_dir, scenario));
    drop(runtime);
    for disk in &outcome.disks {
        disk.remove();
    }
    outcome
}

/// A seed takes a fraction of a second; one that blocks a thread of its own for
/// real stops the virtual clock and never ends. Names it, past the harness,
/// which shows nothing of a test that does not end.
fn abort_on_a_hang(
    running: &Mutex<BTreeMap<u64, std::time::Instant>>,
    all_done: std::sync::mpsc::Receiver<()>,
) {
    use std::io::Write;
    use std::sync::mpsc::RecvTimeoutError;
    const LIMIT: Duration = Duration::from_secs(120);
    while all_done.recv_timeout(Duration::from_secs(1)) == Err(RecvTimeoutError::Timeout) {
        let hung = running
            .lock()
            .iter()
            .find(|(_, since)| since.elapsed() > LIMIT)
            .map(|(seed, _)| *seed);
        if let Some(seed) = hung {
            let _ = writeln!(std::io::stderr(), "seed {seed} hangs");
            std::process::abort();
        }
    }
}

/// Runs `count` seeds from `first` on, several at a time, and fails on the
/// broken ones with their traces.
fn run_seeds(first: u64, count: u64) {
    const SHOWN: usize = 3;
    let store_dir = tempfile::tempdir_in(scratch()).expect("a directory for the stores");
    let stores = open_stores(store_dir.path());
    let next = AtomicU64::new(first);
    let started = std::time::Instant::now();
    let failed: Mutex<Vec<(u64, Outcome)>> = Mutex::default();
    let (acknowledged, epochs, grown) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let (removed, cut_short) = (AtomicU64::new(0), AtomicU64::new(0));
    let logs_stopped = AtomicU64::new(0);
    let threads = std::thread::available_parallelism().map_or(2, |cores| cores.get().min(8));
    let running: Mutex<BTreeMap<u64, std::time::Instant>> = Mutex::default();
    std::thread::scope(|watch| {
        let (at_work, all_done) = std::sync::mpsc::channel::<()>();
        let running = &running;
        watch.spawn(move || abort_on_a_hang(running, all_done));
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let seed = next.fetch_add(1, Ordering::SeqCst);
                    if seed >= first + count {
                        return;
                    }
                    running.lock().insert(seed, std::time::Instant::now());
                    let outcome = run_seed(seed, &stores, None);
                    running.lock().remove(&seed);
                    acknowledged.fetch_add(outcome.acknowledged as u64, Ordering::SeqCst);
                    epochs.fetch_add(outcome.epochs as u64, Ordering::SeqCst);
                    grown.fetch_add(u64::from(outcome.grew), Ordering::SeqCst);
                    removed.fetch_add(outcome.removed, Ordering::SeqCst);
                    cut_short.fetch_add(outcome.cut_short, Ordering::SeqCst);
                    logs_stopped.fetch_add(outcome.logs_stopped, Ordering::SeqCst);
                    if let Some(what) = &outcome.broken {
                        eprintln!("seed {seed}: {what}");
                        failed.lock().push((seed, outcome));
                    }
                    let done = seed - first + 1;
                    if done % 5_000 == 0 {
                        eprintln!(
                            "{done} seeds in {:?}, {} broken",
                            started.elapsed(),
                            failed.lock().len()
                        );
                    }
                });
            }
        });
        drop(at_work);
    });
    eprintln!(
        "{count} seeds from {first} in {:?}: {} writes acknowledged over {} epochs, {} sets grown, \
         {} copies removed, {} cuts stopped halfway, {} logs stopped by the disk",
        started.elapsed(),
        acknowledged.load(Ordering::SeqCst),
        epochs.load(Ordering::SeqCst),
        grown.load(Ordering::SeqCst),
        removed.load(Ordering::SeqCst),
        cut_short.load(Ordering::SeqCst),
        logs_stopped.load(Ordering::SeqCst),
    );
    let mut failed = failed.into_inner();
    failed.sort_by_key(|(seed, _)| *seed);
    for (seed, outcome) in failed.iter().take(SHOWN) {
        eprintln!("\n===== seed {seed} =====\n{}", outcome.trace.join("\n"));
    }
    assert!(
        failed.is_empty(),
        "{} of {count} seeds broke an invariant: {:?}",
        failed.len(),
        failed.iter().map(|(seed, _)| *seed).collect::<Vec<_>>()
    );
}

/// Enough seeds to notice when a replica set grows on its leader's word alone
/// or loses a copy on that of the copy, when an election ignores a longer log
/// outside the in-sync set, when a copy does not rule out a second request for
/// the epoch of the first, or when a log is cut after its epoch table.
#[test]
fn no_seed_loses_an_acknowledged_write_or_leaves_a_healthy_cluster_stuck() {
    run_seeds(1, 1_500);
}

/// What makes a failing seed worth printing.
#[test]
fn a_seed_always_runs_the_same_way() {
    let store_dir = tempfile::tempdir_in(scratch()).expect("a directory for the stores");
    let stores = open_stores(store_dir.path());
    for seed in 1..=10 {
        let [first, again] = [(); 2].map(|()| run_seed(seed, &stores, None));
        let parted = first
            .trace
            .iter()
            .zip(&again.trace)
            .position(|(a, b)| a != b);
        assert!(
            parted.is_none() && first.trace.len() == again.trace.len(),
            "seed {seed} parted at line {parted:?}:\n{}\n-----\n{}",
            first.trace.join("\n"),
            again.trace.join("\n")
        );
    }
}

/// `TENTAFLOW_SIM_LOG=1` prints what the nodes log as well: for one seed.
#[test]
#[ignore = "runs for as long as TENTAFLOW_SIM_SEEDS asks"]
fn the_long_run() {
    if std::env::var_os("TENTAFLOW_SIM_LOG").is_some() {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(std::io::stderr)
            .without_time()
            .try_init();
    }
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    run_seeds(
        number("TENTAFLOW_SIM_FIRST", 1_000),
        number("TENTAFLOW_SIM_SEEDS", 10_000),
    );
}
