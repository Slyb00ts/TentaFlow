// =============================================================================
// File: bus/replication/set_change.rs - leaving one replica set for the next
// =============================================================================
//
// A partition grows by one copy at a time (`SetChange`), and a new set may act
// only after the old one can no longer do so. Without that a split right
// after the change lets two sets run at once: the new one acknowledges a
// write, the cut-off part of the old one elects its own leader at a higher
// epoch, and the write is gone once the two meet.
//
// So a change is decided by the OLD set, before anything is published:
//
//   1. The leader closes its writes and makes sure that enough copies hold its
//      whole log (`election::copies_every_majority_meets` of the new set), so
//      any later majority of the new set hears one of them.
//   2. It asks the copies of the old set to leave it. A copy that agrees
//      (`manager::set_change`) stores the change durably and from then on, also
//      after a restart, neither votes nor stands on the old set at any epoch,
//      and acknowledges nothing to a leader below the epoch of the change. A
//      leader of the old set above that epoch was elected by copies that can
//      never agree any more: it proves that the change will not be decided, so
//      the copy may follow it.
//   3. With `agreements_needed` agreements, its own last, the leader publishes
//      the new row. Every election quorum and every acknowledgement quorum of
//      the old set then contains a copy that left it, so the old set is over;
//      no node has to receive the new row for that.
//   4. A leader that began step 2 never writes under the old row again. If it
//      dies, or the count falls short, any copy that agreed finishes the same
//      change, or the old set elects a leader that the change can no longer
//      overtake: an epoch is given to one of the two by each copy, never both.

use serde::{Deserialize, Serialize};

use super::assignment::PartitionAssignment;
use super::election;

/// One change of a partition's replica set, as the copies of the old set
/// agree to it. Two nodes talk about the same change only when every field is
/// equal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetChange {
    /// The epoch of the row that placed the set to leave.
    pub base_epoch: u32,
    /// The set to leave.
    pub base_replicas: Vec<String>,
    /// Where the leader's log ended once its writes were closed: no copy whose
    /// log says more may agree, since it knows of writes this change does not.
    pub log_epoch: u32,
    pub log_end: u64,
    /// The row the change publishes once it is decided: one more copy, led by
    /// the node that asked, at an epoch of its own slot.
    pub row: PartitionAssignment,
}

impl SetChange {
    /// The epoch the new set starts at.
    pub fn epoch(&self) -> u32 {
        self.row.leader_epoch
    }

    /// How many copies of the old set must agree.
    pub fn agreements_needed(&self) -> usize {
        election::agreements_to_leave(self.base_replicas.len())
    }

    /// Whether this is a change the argument above covers: exactly one copy
    /// more, led by a member of the old set at a later epoch of its own slot.
    pub fn is_one_step(&self) -> bool {
        let (old, new) = (&self.base_replicas, &self.row.replicas);
        let leader = &self.row.leader_node_id;
        let distinct = |set: &[String]| {
            set.iter()
                .enumerate()
                .all(|(i, node)| !set[..i].contains(node))
        };
        new.len() == old.len() + 1
            && distinct(old)
            && distinct(new)
            && old.iter().all(|node| new.contains(node))
            && old.contains(leader)
            && self.epoch() > self.base_epoch
            && self
                .row
                .epoch_slot(leader)
                .is_some_and(|slot| election::epoch_for(self.epoch() - 1, slot) == self.epoch())
    }

    /// The record a copy keeps beside its log (`Partition::store_set_change`).
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(self, &mut bytes).map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        ciborium::de::from_reader(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(old: &[&str], new: &[&str], leader: &str, epoch: u32) -> SetChange {
        let set = |nodes: &[&str]| nodes.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        SetChange {
            base_epoch: 1,
            base_replicas: set(old),
            log_epoch: 1,
            log_end: 7,
            row: PartitionAssignment {
                instance_id: "tentabus-00000001".to_string(),
                org_id: "org".to_string(),
                topic: "orders".to_string(),
                partition: 0,
                leader_node_id: leader.to_string(),
                replicas: set(new),
                isr: set(old),
                leader_epoch: epoch,
                updated_at_ms: 5,
                topic_generation: 3,
                epoch_slots: new
                    .iter()
                    .enumerate()
                    .map(|(slot, node)| (node.to_string(), slot as u32))
                    .collect(),
            },
        }
    }

    #[test]
    fn only_one_more_copy_led_by_an_old_one_in_its_own_slot_is_a_step() {
        let own = election::epoch_for(1, 0);
        assert!(change(&["A", "B"], &["A", "B", "C"], "A", own).is_one_step());
        assert!(change(&["A"], &["A", "B"], "A", own).is_one_step());
        for (case, refused) in [
            (
                "two copies",
                change(&["A", "B"], &["A", "B", "C", "D"], "A", own),
            ),
            ("none added", change(&["A", "B"], &["A", "B"], "A", own)),
            ("one left", change(&["A", "B"], &["A", "C", "D"], "A", own)),
            ("twice one", change(&["A", "B"], &["A", "B", "B"], "A", own)),
            (
                "led by new",
                change(&["A", "B"], &["C", "A", "B"], "C", own),
            ),
            (
                "other slot",
                change(&["A", "B"], &["A", "B", "C"], "B", own),
            ),
            ("old epoch", change(&["A", "B"], &["A", "B", "C"], "A", 1)),
        ] {
            assert!(!refused.is_one_step(), "{case}");
        }
    }

    #[test]
    fn a_stored_change_reads_back_as_the_same_one() {
        let change = change(
            &["A", "B"],
            &["A", "B", "C"],
            "A",
            election::epoch_for(1, 0),
        );
        assert_eq!(SetChange::decode(&change.encode().unwrap()), Ok(change));
        assert!(SetChange::decode(b"not a record").is_err());
    }
}
