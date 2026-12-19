// =============================================================================
// File: bus/replication/manager/stopped_log.rs - what a disk error leaves to do
// on a partition this node leads
// =============================================================================
//
// After an error that leaves it open what is on the disk, a partition takes
// nothing more until it is opened again (`Partition::has_stopped`), which a
// restart of the node does. A follower then only falls out of the in-sync set.
// A leader would go on leading: its heartbeats reach everyone, so nobody
// stands, and it refuses every write while the other copies are well.
//
// So it gives the partition up. To the others that is what its crash would be:
// its log takes no part in elections any more (`local_log_position`), and they
// elect by what they hold.
//
// The partition is not opened again here. The system may keep in memory what a
// failed write did not get to the disk, and a log read back from there would
// count as durable without being so.
//
// An error that stops nothing may still cost a leader the claim of its term,
// which it makes once, as it starts. Until it has one, a record of an earlier
// term stays hidden and no follower is in sync, also when no write comes to do
// the same: a set with fewer copies than a write needs takes none. So the claim
// is made again.

use super::*;

impl ReplicationManager {
    /// Meant for the same periodic tick as `check_leases`.
    pub fn check_leader_logs(&self) {
        self.give_up_stopped_logs();
        self.claim_missed_terms();
    }

    fn claim_missed_terms(&self) {
        let missed = |entry: &PartitionEntry| {
            let leader = entry.leader.as_ref()?;
            let claimed = leader.log_epoch() >= entry.assignment.leader_epoch;
            (!claimed && !leader.log_stopped()).then(|| Arc::clone(leader))
        };
        // Collected first: a claim is not made under the registry guard.
        let due: Vec<_> = self.registry.iter().filter_map(|e| missed(&e)).collect();
        for leader in due {
            leader.claim_term();
        }
    }

    /// Steps down where the others can lead and take writes at once: a majority
    /// of the set is in sync without this node. Anywhere else the partition
    /// would lose its reads as well, and gain nothing.
    fn give_up_stopped_logs(&self) {
        let due: Vec<(PartitionKey, u64)> = self
            .registry
            .iter()
            .filter_map(|entry| {
                let leader = entry.leader.as_ref().filter(|l| l.log_stopped())?;
                let others = leader
                    .isr()
                    .iter()
                    .filter(|node| **node != self.local_node_id)
                    .count();
                let copies = entry.assignment.replicas.len();
                (copies >= 3
                    && others >= election::availability_quorum(copies)
                    && !self.changing_set.contains(entry.key()))
                .then(|| (entry.key().clone(), entry.leadership))
            })
            .collect();
        for (key, leadership) in due {
            if let Some(epoch) = self.abdicate(&key, |entry| entry.leadership == leadership) {
                tracing::error!(
                    org_id = %key.0, topic = %key.1, partition = key.2, epoch,
                    "replication: stepped down - a disk error stopped the log of this \
                     partition; its copy here takes part in nothing until the node restarts"
                );
            }
        }
    }
}
