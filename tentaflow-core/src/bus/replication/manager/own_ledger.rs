// =============================================================================
// File: bus/replication/manager/own_ledger.rs - a node keeps the row it goes by
// in its own ledger
// =============================================================================
//
// A row reaches a copy in two ways: through the ledger, and from another copy,
// in the `Hello` of a leader or in the answer of a copy that holds a later one
// (`take_over_row`, `set_change.rs`). The second may be the only one that
// arrives. What the author of a row wrote goes with its ledger when it changes
// its environment before the ledger delivered it, and a row whose clock is
// behind that of the row stored here is refused for good.
//
// A copy that had such a row in memory alone would go by the old one after a
// restart. Once all copies of the new set did, none could lead: the old set
// needs copies that left it. So a row this node goes by and its ledger still
// does not hold is written there by this node.
//
// - Once for an epoch, and only over an earlier epoch of the same incarnation
//   of the topic: a write is never answered by another, and nothing later is
//   overwritten.
// - Nothing is written where the ledger holds no row: the topic was deleted.
// - The operation goes the way of every other one. A delete that arrives first
//   still wins: the materializer judges it by the incarnation, the epoch and
//   the deleted organizations, here and on every other node.

use super::*;

/// How long the ledger gets to bring a row this node learned from another copy.
/// After an election every copy learns it that way first, and the ledger follows
/// within moments.
pub(super) const ROW_ARRIVES_WITHIN: Duration = Duration::from_secs(2);

/// What a `PartitionEntry` knows of its row in this node's ledger.
#[derive(Default)]
pub(super) struct RowInLedger {
    /// The latest epoch whose row was found there, or written there by this
    /// node.
    settled: u32,
    /// The epoch this node goes by ahead of that, and since when.
    ahead: Option<(u32, Instant)>,
}

impl PartitionEntry {
    /// The row to look for in the ledger now. The same one is due again only
    /// after another `ROW_ARRIVES_WITHIN`, unless it is settled before.
    fn row_to_look_for(&mut self) -> Option<PartitionAssignment> {
        let row = &self.assignment;
        // Without a leader: this node only knows that its term is over
        // (`step_down_stale`).
        if row.leader_epoch <= self.in_ledger.settled || row.leader_node_id.is_empty() {
            self.in_ledger.ahead = None;
            return None;
        }
        match self.in_ledger.ahead {
            Some((epoch, since)) if epoch == row.leader_epoch => {
                if since.elapsed() < ROW_ARRIVES_WITHIN {
                    return None;
                }
                self.in_ledger.ahead = None;
                Some(row.clone())
            }
            _ => {
                self.in_ledger.ahead = Some((row.leader_epoch, Instant::now()));
                None
            }
        }
    }
}

impl ReplicationManager {
    /// Writes to this node's ledger the rows it has gone by for a while that
    /// the ledger did not bring. Called on the lease tick.
    pub(super) fn record_rows_taken_over(self: &Arc<Self>) {
        let due: Vec<PartitionAssignment> = self
            .registry
            .iter_mut()
            .filter_map(|mut entry| entry.row_to_look_for())
            .collect();
        if due.is_empty() {
            return;
        }
        let manager = Arc::clone(self);
        seam::spawn_blocking(move || {
            for row in due {
                manager.record_in_ledger(&row);
            }
        });
    }

    /// Takes over `row`, which settles a change of the set this copy agreed to
    /// and which it has from another copy, maybe the one that leaves. Written
    /// down before it is gone by when the ledger takes it; when the write
    /// fails, the row is gone by anyway and the write is tried again on the
    /// lease tick (`record_rows_taken_over`). Until it lands, this copy does not
    /// count as one that has the row: a leaving copy waits only for copies
    /// whose database holds it.
    pub(super) async fn take_over_settled(&self, row: PartitionAssignment) {
        self.record_in_ledger(&row);
        self.apply_assignment(row).await;
    }

    /// Writes `row` to this node's ledger if that still holds an earlier one.
    pub(super) fn record_in_ledger(&self, row: &PartitionAssignment) {
        let outcome = match self.epoch_in_ledger(row) {
            Ok(Some(epoch)) if epoch < row.leader_epoch => self.write_to_ledger(row).map(|()| true),
            Ok(Some(_)) => Ok(false),
            Ok(None) => return,
            Err(e) => Err(e),
        };
        match outcome {
            Ok(written) => {
                if let Some(mut entry) = self.registry.get_mut(&key_of(row)) {
                    if entry.assignment.topic_generation == row.topic_generation {
                        entry.in_ledger.settled = entry.in_ledger.settled.max(row.leader_epoch);
                    }
                }
                if written {
                    tracing::info!(
                        org_id = %row.org_id, topic = %row.topic, partition = row.partition,
                        epoch = row.leader_epoch, replicas = ?row.replicas,
                        "replication: recorded a placement learned from another copy, which the \
                         ledger did not bring"
                    );
                }
            }
            Err(e) => tracing::warn!(
                org_id = %row.org_id, topic = %row.topic, partition = row.partition,
                epoch = row.leader_epoch, error = %e,
                "replication: a placement learned from another copy could not be recorded; it is \
                 tried again"
            ),
        }
    }

    /// The operation counts as made also when its row could not be stored here
    /// (`SqliteLedgerAssignmentStore::propose`), and what this node finds after a
    /// restart is the row.
    fn write_to_ledger(&self, row: &PartitionAssignment) -> Result<(), ReplError> {
        self.assignments.propose(row.clone())?;
        match self.epoch_in_ledger(row)? {
            Some(epoch) if epoch < row.leader_epoch => Err(ReplError::Internal(format!(
                "the row stored here is still of epoch {epoch}"
            ))),
            // Stored, or the topic was deleted meanwhile.
            _ => Ok(()),
        }
    }

    /// The epoch of the row this node's ledger holds for the partition and the
    /// incarnation of `row`.
    pub(super) fn epoch_in_ledger(
        &self,
        row: &PartitionAssignment,
    ) -> Result<Option<u32>, ReplError> {
        let stored =
            self.assignments
                .get(&self.instance_id, &row.org_id, &row.topic, row.partition)?;
        Ok(stored
            .filter(|stored| stored.topic_generation == row.topic_generation)
            .map(|stored| stored.leader_epoch))
    }
}
