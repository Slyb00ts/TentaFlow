//! `leader_balance`: the planning and the moves of leaders on a `BusService`
//! whose coordinator is scripted, so each failure can be put exactly where a
//! scenario needs it. The in-process cluster tests are in
//! `tests/bus_replication_three_node.rs`.

use std::collections::{HashMap, HashSet};

use parking_lot::Mutex;

use super::super::leader_balance::{LeaderBalanceError, MoveStatus, RequestedMove, RunContext};
use super::super::replication::assignment::PartitionAssignment;
use super::*;

pub(super) const ORG: &str = "org-1";

pub(super) fn row(
    topic: &str,
    partition: u32,
    leader: &str,
    replicas: &[&str],
) -> PartitionAssignment {
    PartitionAssignment {
        instance_id: "tentabus-00000001".to_string(),
        org_id: ORG.to_string(),
        topic: topic.to_string(),
        partition,
        leader_node_id: leader.to_string(),
        replicas: replicas.iter().map(|s| s.to_string()).collect(),
        isr: replicas.iter().map(|s| s.to_string()).collect(),
        leader_epoch: 1,
        updated_at_ms: 0,
        topic_generation: 1,
        epoch_slots: Default::default(),
    }
}

/// A coordinator holding the assignments itself: a transfer rewrites its row
/// the way the ledger would, and the ones named in `failing` are refused.
pub(super) struct ScriptedCoordinator {
    local: String,
    pub(super) rows: Mutex<Vec<PartitionAssignment>>,
    pub(super) forwarding: Mutex<HashMap<String, NodeForwarding>>,
    /// `(topic, partition)` whose real transfer fails (after the precheck).
    pub(super) failing: Mutex<HashSet<(String, u32)>>,
    /// `(topic, partition)` the dry run refuses as a paused group.
    refusing: Mutex<HashSet<(String, u32)>>,
    /// `(topic, partition)` the dry run refuses as a target that is behind.
    pub(super) behind: Mutex<HashSet<(String, u32)>>,
    /// Nodes the dry run refuses as a target that is behind, for any partition.
    pub(super) behind_nodes: Mutex<HashSet<String>>,
    /// `(topic, partition)` whose first real transfer gets no answer; the
    /// flag says whether the move was made all the same.
    unknown: Mutex<HashMap<(String, u32), bool>>,
    /// Every transfer made, as `topic/partition->target`, in order.
    pub(super) transfers: Mutex<Vec<String>>,
    /// Every replica order rewritten in place (a reassignment), as
    /// `topic/partition->replicas`, in order.
    pub(super) reassigned: Mutex<Vec<String>>,
    /// When set, every reorder is refused quietly, as for a row that is not
    /// the one planned from.
    pub(super) reorders_refused: std::sync::atomic::AtomicBool,
    /// The live state of the partitions this node leads, as the snapshot
    /// reports it: `(topic, partition)` to the in-sync set. A partition with
    /// no entry is not in the snapshot.
    pub(super) live: Mutex<HashMap<(String, u32), Vec<String>>>,
    /// How many records the preferred node is behind, per partition (0 when
    /// not listed): `replica_record_gap`.
    pub(super) gaps: Mutex<HashMap<(String, u32), u64>>,
    /// Who led each partition when the coordinator was made: a transfer back
    /// to it is a rollback, which `failing` and `unknown` do not touch.
    first_leader: HashMap<(String, u32), String>,
    /// Runs before every checked transfer, with no lock held: a stand-in for
    /// someone else moving a partition in the meantime.
    pub(super) before_transfer:
        Mutex<Option<Box<dyn FnMut(&ScriptedCoordinator, &str, u32) + Send>>>,
}

impl ScriptedCoordinator {
    fn new(local: &str, rows: Vec<PartitionAssignment>) -> Arc<Self> {
        let first_leader = rows
            .iter()
            .map(|r| ((r.topic.clone(), r.partition), r.leader_node_id.clone()))
            .collect();
        Arc::new(Self {
            first_leader,
            gaps: Mutex::new(HashMap::new()),
            before_transfer: Mutex::new(None),
            local: local.to_string(),
            rows: Mutex::new(rows),
            forwarding: Mutex::new(HashMap::new()),
            failing: Mutex::new(HashSet::new()),
            refusing: Mutex::new(HashSet::new()),
            behind: Mutex::new(HashSet::new()),
            behind_nodes: Mutex::new(HashSet::new()),
            unknown: Mutex::new(HashMap::new()),
            transfers: Mutex::new(Vec::new()),
            reassigned: Mutex::new(Vec::new()),
            reorders_refused: std::sync::atomic::AtomicBool::new(false),
            live: Mutex::new(HashMap::new()),
        })
    }

    pub(super) fn leaders_of(&self, topic: &str) -> Vec<String> {
        let mut rows: Vec<_> = self
            .rows
            .lock()
            .iter()
            .filter(|r| r.topic == topic)
            .cloned()
            .collect();
        rows.sort_by_key(|r| r.partition);
        rows.into_iter().map(|r| r.leader_node_id).collect()
    }

    fn move_row(
        &self,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: Result<&str, &[String]>,
        forward: bool,
    ) -> Result<u32, ReplError> {
        if self
            .failing
            .lock()
            .contains(&(topic.to_string(), partition))
            && forward
        {
            return Err(ReplError::TransferTargetBehind {
                topic: topic.to_string(),
                partition,
                node_id: target.to_string(),
            });
        }
        let silent = if forward {
            self.unknown.lock().remove(&(topic.to_string(), partition))
        } else {
            None
        };
        if silent == Some(false) {
            return Err(ReplError::TransferOutcomeUnknown {
                topic: topic.to_string(),
                partition,
            });
        }
        let mut rows = self.rows.lock();
        let row = rows
            .iter_mut()
            .find(|r| r.topic == topic && r.partition == partition)
            .ok_or_else(|| ReplError::NoAssignment {
                topic: topic.to_string(),
                partition,
            })?;
        row.leader_node_id = target.to_string();
        match replicas {
            Ok(first) => {
                row.replicas.retain(|n| n != first);
                row.replicas.insert(0, first.to_string());
            }
            Err(exact) => row.replicas = exact.to_vec(),
        }
        row.leader_epoch += 1;
        self.transfers
            .lock()
            .push(format!("{topic}/{partition}->{target}"));
        if silent == Some(true) {
            return Err(ReplError::TransferOutcomeUnknown {
                topic: topic.to_string(),
                partition,
            });
        }
        Ok(row.leader_epoch)
    }
}

impl ReplicationCoordinator for ScriptedCoordinator {
    fn role(&self, _: &str, _: &str, _: u32) -> PartitionRole {
        PartitionRole::Unavailable {
            reason: UnavailableReason::NoAssignment,
        }
    }
    fn preflight(&self, _: &str, _: &str, _: u32, _: topics::Acks) -> Result<u32, ReplError> {
        Ok(1)
    }
    fn await_acks_rule(
        &self,
        _: &str,
        _: &str,
        _: u32,
        _: u64,
        _: topics::WriteRule,
        _: WriteTerm,
        _: Duration,
    ) -> Result<AckOutcome, ReplError> {
        Ok(AckOutcome {
            acked_nodes: 1,
            required: 1,
            hw: 0,
        })
    }
    fn note_offset_commit(&self, _: &str, _: &str, _: &str, _: u32, _: u64, _: u32) {}
    fn note_dlq_handled(&self, _: &str, _: &str, _: u32, _: u64) {}
    fn evict_node_from_replica_sets(&self, _: &str, _: &'static str) -> Result<u32, ReplError> {
        Ok(0)
    }
    fn transfer_leader(
        &self,
        _org: &str,
        topic: &str,
        partition: u32,
        target: &str,
    ) -> Result<u32, ReplError> {
        // A move to a node that is not the preferred one makes it preferred.
        self.move_row(topic, partition, target, Ok(target), true)
    }
    fn transfer_leader_restoring(
        &self,
        _org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: &[String],
    ) -> Result<u32, ReplError> {
        self.move_row(topic, partition, target, Err(replicas), false)
    }
    fn transfer_leader_expecting(
        &self,
        _org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: &[String],
        expected: &ExpectedLeader,
    ) -> Result<u32, ReplError> {
        if let Some(hook) = self.before_transfer.lock().as_mut() {
            hook(self, topic, partition);
        }
        let key = (topic.to_string(), partition);
        {
            let rows = self.rows.lock();
            let row = rows
                .iter()
                .find(|r| r.topic == topic && r.partition == partition)
                .ok_or_else(|| ReplError::NoAssignment {
                    topic: topic.to_string(),
                    partition,
                })?;
            if row.leader_node_id != expected.node_id || row.leader_epoch != expected.epoch {
                return Err(ReplError::NotPartitionLeader {
                    topic: topic.to_string(),
                    partition,
                    leader: row.leader_node_id.clone(),
                    leader_epoch: row.leader_epoch,
                });
            }
        }
        let forward = self.first_leader.get(&key).map(String::as_str) != Some(target);
        if replicas.is_empty() {
            self.move_row(topic, partition, target, Ok(target), forward)
        } else {
            self.move_row(topic, partition, target, Err(replicas), forward)
        }
    }
    fn replica_record_gap(&self, _: &str, topic: &str, partition: u32, _: &str) -> Option<u64> {
        let led_here = self.rows.lock().iter().any(|r| {
            r.topic == topic && r.partition == partition && r.leader_node_id == self.local
        });
        led_here.then(|| {
            self.gaps
                .lock()
                .get(&(topic.to_string(), partition))
                .copied()
                .unwrap_or(0)
        })
    }
    fn check_transfer(
        &self,
        _org: &str,
        topic: &str,
        partition: u32,
        target: &str,
    ) -> Result<(), ReplError> {
        if self.behind.lock().contains(&(topic.to_string(), partition))
            || self.behind_nodes.lock().contains(target)
        {
            return Err(ReplError::TransferTargetBehind {
                topic: topic.to_string(),
                partition,
                node_id: target.to_string(),
            });
        }
        if self
            .refusing
            .lock()
            .contains(&(topic.to_string(), partition))
        {
            return Err(ReplError::TransferBlocked {
                topic: topic.to_string(),
                reason: "consumer_group_paused".to_string(),
            });
        }
        Ok(())
    }
    fn add_replicas(
        &self,
        _: &str,
        _: &str,
        _: u32,
        _: u32,
        _: &[String],
    ) -> Result<u32, ReplError> {
        Ok(0)
    }
    fn reassign(&self, _: &str, _: &str, _: Option<u32>, _: &[String]) -> Result<u32, ReplError> {
        Ok(0)
    }
    fn reorder_replicas(
        &self,
        _: &str,
        topic: &str,
        partition: u32,
        expected_epoch: u32,
        order: &[String],
    ) -> Result<Option<u32>, ReplError> {
        if self
            .failing
            .lock()
            .contains(&(topic.to_string(), partition))
        {
            return Err(ReplError::Internal("scripted failure".into()));
        }
        if self
            .reorders_refused
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(None);
        }
        let mut rows = self.rows.lock();
        let Some(r) = rows
            .iter_mut()
            .find(|r| r.topic == topic && r.partition == partition)
        else {
            return Ok(None);
        };
        let mut held = r.replicas.clone();
        let mut wanted = order.to_vec();
        held.sort();
        wanted.sort();
        if r.leader_epoch != expected_epoch || held != wanted || r.replicas == order {
            return Ok(None);
        }
        r.replicas = order.to_vec();
        r.leader_epoch += 1;
        self.reassigned
            .lock()
            .push(format!("{}/{}->{}", topic, partition, order.join(",")));
        Ok(Some(r.leader_epoch))
    }
    fn snapshot(&self, _: &str, _: Option<&str>) -> ReplicationSnapshot {
        let live = self.live.lock();
        let partitions = self
            .rows
            .lock()
            .iter()
            .filter(|r| r.leader_node_id == self.local)
            .filter_map(|r| {
                let isr = live.get(&(r.topic.clone(), r.partition))?;
                Some(PartitionReplicaInfo {
                    topic: r.topic.clone(),
                    partition: r.partition,
                    leader_node_id: Some(r.leader_node_id.clone()),
                    leader_epoch: r.leader_epoch,
                    replicas: r.replicas.clone(),
                    isr: isr.clone(),
                    lagging: Vec::new(),
                    high_watermark: 0,
                    log_end_offset: 0,
                    unavailable_reason: None,
                })
            })
            .collect();
        ReplicationSnapshot {
            nodes: Vec::new(),
            partitions,
            failovers: Vec::new(),
        }
    }
    fn local_node_id(&self) -> String {
        self.local.clone()
    }
    fn node_forwarding(&self, nodes: &[String], _: Duration) -> Vec<NodeForwarding> {
        let known = self.forwarding.lock();
        nodes
            .iter()
            .map(|n| known.get(n).copied().unwrap_or(NodeForwarding::Capable))
            .collect()
    }
    fn instance_assignments(&self) -> Result<Vec<PartitionAssignment>, ReplError> {
        let mut rows = self.rows.lock().clone();
        rows.sort_by(|a, b| (&a.topic, a.partition).cmp(&(&b.topic, b.partition)));
        Ok(rows)
    }
}

pub(super) fn service_with(
    local: &str,
    rows: Vec<PartitionAssignment>,
) -> (tempfile::TempDir, BusService, Arc<ScriptedCoordinator>) {
    let (dir, svc) = test_service();
    let coordinator = ScriptedCoordinator::new(local, rows);
    svc.set_replication(Arc::clone(&coordinator) as Arc<dyn ReplicationCoordinator>);
    (dir, svc, coordinator)
}

pub(super) fn audit_details(svc: &BusService, action: &str) -> Vec<String> {
    let conn = svc.db.read().expect("db read");
    let mut stmt = conn
        .prepare("SELECT COALESCE(details, '') FROM audit_log WHERE action = ?1 ORDER BY rowid")
        .expect("prepare");
    stmt.query_map([action], |r| r.get::<_, String>(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect()
}

fn four_topics_on(node: &str, other: &str) -> Vec<PartitionAssignment> {
    ["a", "b", "c", "d"]
        .iter()
        .map(|t| row(t, 0, node, &[node, other]))
        .collect()
}

fn manual() -> RunContext<'static> {
    RunContext {
        actor: Some("admin"),
        reason: "manual",
    }
}

#[test]
fn a_whole_topic_move_that_fails_midway_hands_every_partition_back_and_audits_it() {
    let mut rows = vec![
        row("orders", 0, "n1", &["n1", "n2"]),
        row("orders", 1, "n1", &["n1", "n2"]),
        row("__dlq.orders", 0, "n1", &["n1", "n2"]),
    ];
    rows.push(row("other", 0, "n1", &["n1", "n2"]));
    let (_dir, svc, coordinator) = service_with("n1", rows);
    coordinator.failing.lock().insert(("orders".to_string(), 1));

    let failure = svc
        .move_topic_leadership(manual(), ORG, "orders", "n2")
        .expect_err("the last partition cannot be moved");
    assert_eq!(failure.status, MoveStatus::FailedRolledBack);
    assert!(matches!(
        failure.cause,
        ReplError::TransferTargetBehind { .. }
    ));

    for topic in ["orders", "__dlq.orders", "other"] {
        assert!(
            coordinator.leaders_of(topic).iter().all(|l| l == "n1"),
            "{topic} must be back on its node"
        );
    }
    for r in coordinator.rows.lock().iter() {
        assert_eq!(r.replicas[0], "n1", "{} keeps n1 as preferred", r.topic);
    }
    let transfers = audit_details(&svc, "bus.leader.transfer");
    assert_eq!(
        transfers.len(),
        4,
        "two moves and their two rollbacks: {transfers:?}"
    );
    assert_eq!(
        transfers
            .iter()
            .filter(|d| d.contains("reason=rollback"))
            .count(),
        2
    );
    assert_eq!(
        transfers
            .iter()
            .filter(|d| d.contains("reason=manual"))
            .count(),
        2
    );
}

#[test]
fn an_apply_of_a_plan_that_no_longer_holds_is_refused_and_moves_nothing() {
    let (_dir, svc, coordinator) = service_with("n1", four_topics_on("n1", "n2"));
    let plan = svc
        .leader_balance_plan(Some(ORG), None, &|_, _| true)
        .expect("plan");
    let requested: Vec<RequestedMove> = plan
        .moves
        .iter()
        .map(|m| RequestedMove {
            topic: m.topic.clone(),
            partitions: m.partitions.clone(),
            from_node_id: m.from.clone(),
            to_node_id: m.to.clone(),
        })
        .collect();
    // Somebody moves a topic in between.
    svc.move_topic_leadership(manual(), ORG, "a", "n2")
        .expect("manual move");
    let before = coordinator.transfers.lock().len();

    let err = svc
        .leader_balance_apply(ORG, manual(), &requested, &|_, _| true)
        .expect_err("stale plan");
    assert!(matches!(err, LeaderBalanceError::PlanChanged), "{err:?}");
    assert_eq!(coordinator.transfers.lock().len(), before);
}

#[test]
fn an_apply_without_the_admin_right_on_a_topic_is_refused_before_anything_moves() {
    let (_dir, svc, coordinator) = service_with("n1", four_topics_on("n1", "n2"));
    let requested = vec![RequestedMove {
        topic: "a".to_string(),
        partitions: vec![0],
        from_node_id: "n1".to_string(),
        to_node_id: "n2".to_string(),
    }];
    let err = svc
        .leader_balance_apply(ORG, manual(), &requested, &|_, topic| topic != "a")
        .expect_err("no right");
    assert!(
        matches!(&err, LeaderBalanceError::PermissionDenied(t) if t == "a"),
        "{err:?}"
    );
    assert!(coordinator.transfers.lock().is_empty());
}
