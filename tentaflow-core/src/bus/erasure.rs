// =============================================================================
// File: bus/erasure.rs - removing the data of deleted topics on this node
// =============================================================================
// A topic is deleted by its row: on the node that deletes it, and on every other
// one when the replicated delete is applied there. The transaction that removes
// the row leaves a mark of the removed incarnation (`bus_topic_erasures`), and
// what is here of that incarnation goes after it, without a restart: replication
// and readers are ended, the log directory, the consumer groups, the offsets and
// the duplicate keys are removed, and the statistics rows with them. A node that
// was off finds the mark when the delete reaches it, a node that stopped half way
// finds it at its next start.
//
// Nothing is judged by the name alone. A mark says "up to this incarnation", the
// log directory carries the incarnation it belongs to, and the topic row says
// which one has the name now (`fate`): a topic created again keeps its data, and
// a mark that is late or repeated finds nothing of its own and is dropped.
//
// Who runs it: the erasure worker (`services::org::erasure::spawn`), poked by
// `wake` and otherwise looking every few seconds. The node a topic is deleted on
// does the local part within the request (`clear_deleted_topic`), by the same
// rules: its name is free as soon as the rows are gone.
// =============================================================================

use tokio::sync::Notify;

use super::{
    audit_details, holds_a_topic_log, read_topic_incarnation, topics, BusCallContext, BusService,
    BusServiceError, LocalTopicPurge,
};
use crate::db::repository::erasures::{self, TopicErasure};
use crate::db::repository::DeletedTopic;
use crate::db::DbPool;
use crate::metrics::traffic;
use crate::metrics::traffic::store::TopicRows;

static WAKE: Notify = Notify::const_new();

/// There may be something to erase: the worker looks now, not at its next tick.
pub fn wake() {
    WAKE.notify_one();
}

/// Waits for [`wake`]. One waiter (the worker) at a time.
pub(crate) async fn woken() {
    WAKE.notified().await;
}

/// How long to leave something that failed `attempts` times alone: 5 s, doubled
/// with every failure, up to an hour.
pub(crate) fn pause_ms(attempts: u32) -> i64 {
    (5_000_i64 << attempts.min(10)).min(3_600_000)
}

/// What became of the name whose incarnations up to a mark were deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Nothing has the name now: everything here under it is the deleted topic's.
    Gone,
    /// A later incarnation has it; only what is older goes.
    ReplacedBy(u64),
    /// The marked incarnation itself is in force (its delete lost to a later
    /// write of the same incarnation): nothing goes.
    InForce,
}

/// `deleted` is the mark, `row` the incarnation of the topic row, `local` the one
/// the log directory belongs to.
fn fate(deleted: u64, row: Option<u64>, local: u64) -> Fate {
    match row {
        Some(row) if row > deleted => Fate::ReplacedBy(row),
        Some(_) => Fate::InForce,
        // The log is of an incarnation whose row this node does not hold (yet).
        None if local > deleted => Fate::ReplacedBy(local),
        None => Fate::Gone,
    }
}

/// The instant an incarnation was made (`repository::bus_topic_generation_at`).
fn made_at_ms(generation: u64) -> i64 {
    (generation >> 16) as i64
}

/// What is left to do for one mark once this node's own part is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TopicRemains {
    pub mark: TopicErasure,
    /// When the topic that has the name now was made; `None`: this node knows of
    /// none (`TopicRows::before_ms`).
    pub before_ms: Option<i64>,
}

/// The statistics of the deleted topic that still go, asked right before they do:
/// the topic may have been made again since its log was cleared, and what is
/// counted for the new one stays. `None`: the deleted incarnation is back.
pub(crate) fn statistics_left<'a>(
    db: &DbPool,
    instance_id: &'a str,
    remains: &'a TopicRemains,
) -> anyhow::Result<Option<TopicRows<'a>>> {
    let mark = &remains.mark;
    let row = crate::db::repository::bus_topic_get(db, instance_id, &mark.org_id, &mark.topic)?
        .map(|row| row.generation);
    let before_ms = match fate(mark.generation, row, 0) {
        Fate::InForce => return Ok(None),
        Fate::ReplacedBy(generation) => Some(made_at_ms(generation)),
        Fate::Gone => remains.before_ms,
    };
    Ok(Some(TopicRows {
        instance_id,
        org_id: &mark.org_id,
        topic: &mark.topic,
        before_ms,
        deleted_at_ms: mark.deleted_at_ms,
    }))
}

/// What the removal of a deleted incarnation found on this node.
#[derive(Debug, Default)]
struct Cleared {
    /// There was a log directory.
    log: bool,
    bytes: u64,
    offset_keys: usize,
    producer_seq_keys: usize,
    discarded_keys: usize,
    groups: usize,
}

impl Cleared {
    fn anything(&self) -> bool {
        self.log || self.keys() + self.groups > 0
    }

    fn keys(&self) -> usize {
        self.offset_keys + self.producer_seq_keys + self.discarded_keys
    }
}

impl BusService {
    /// The local part of a topic this node has just deleted, with the audit entry
    /// of the delete. The delete itself has happened: what could not be removed
    /// now is removed by the worker, from the mark the delete left, and so are the
    /// statistics.
    pub(super) fn clear_deleted_topic(&self, ctx: &BusCallContext, deleted: &DeletedTopic) {
        let mark = TopicErasure {
            org_id: ctx.org_id.clone(),
            topic: deleted.name.clone(),
            generation: deleted.generation,
            deleted_at_ms: deleted.deleted_at_ms,
            announce_json: None,
            local_done: false,
            attempts: 0,
        };
        let cleared = match self.erase_local_log(&mark) {
            Ok((_, cleared)) => cleared,
            Err(e) => {
                tracing::warn!(
                    org_id = %ctx.org_id, topic = %deleted.name, error = %e,
                    "delete_topic: the data of the topic is not all removed yet, will retry"
                );
                Cleared::default()
            }
        };
        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            "bus.topic.delete",
            Some(&deleted.name),
            Some(&audit_details(
                &ctx.org_id,
                Some(&format!(
                    "offset_keys_purged={} producer_seq_keys_purged={} discarded_keys_purged={} groups_purged={} assignments_deleted={} acl_entries_removed={} field_policies_removed={}",
                    cleared.offset_keys,
                    cleared.producer_seq_keys,
                    cleared.discarded_keys,
                    cleared.groups,
                    deleted.assignments,
                    deleted.rules.acl_entries,
                    deleted.rules.field_policies.len(),
                )),
            )),
            None,
            None,
        );
    }

    /// Removes what this node keeps of every deleted topic whose turn it is, and
    /// returns the marks whose rows in the shared history of the statistics are
    /// still to go ([`finish_topic`] ends them). One topic
    /// that fails does not hold up the others. Blocking.
    pub(crate) fn erase_deleted_topics(&self, now_ms: i64) -> Vec<TopicRemains> {
        let marks = match erasures::topic_erasures_due(&self.db, &self.instance_id, now_ms) {
            Ok(marks) => marks,
            Err(e) => {
                tracing::warn!(instance = %self.instance_id, error = %e, "bus erasure: the deleted topics cannot be read");
                return Vec::new();
            }
        };
        marks
            .into_iter()
            .filter_map(|mark| match self.erase_deleted_topic(&mark, now_ms) {
                Ok(remains) => remains,
                Err(e) => {
                    topic_failed(&self.db, &self.instance_id, &mark, &e.to_string(), now_ms);
                    None
                }
            })
            .collect()
    }

    /// The local part of one mark. `None`: nothing of it is left to do.
    fn erase_deleted_topic(
        &self,
        mark: &TopicErasure,
        now_ms: i64,
    ) -> Result<Option<TopicRemains>, BusServiceError> {
        let (org_id, topic) = (mark.org_id.as_str(), mark.topic.as_str());
        if let Some(removed) = &mark.announce_json {
            let row = serde_json::from_str(removed).map_err(anyhow::Error::from)?;
            crate::db::repository::announce_bus_topic_delete(&self.db, &row)?;
        }
        // A name no topic can have was never a directory here.
        if topics::validate_org_id(org_id).is_err()
            || (topics::validate_user_topic_name(topic).is_err()
                && topics::validate_internal_topic_name(topic).is_err())
        {
            finish_topic(&self.db, &self.instance_id, mark)?;
            return Ok(None);
        }
        let fate = if mark.local_done {
            self.fate_of(mark)?
        } else {
            let (fate, cleared) = self.erase_local_log(mark)?;
            // The node that deleted the topic removed its data with the row; here
            // only a node that had something left says so.
            if cleared.anything() {
                self.audit_removed(
                    mark,
                    &format!(
                        "log_bytes={} keys_purged={} groups_purged={}",
                        cleared.bytes,
                        cleared.keys(),
                        cleared.groups
                    ),
                );
            }
            fate
        };
        let before_ms = match fate {
            Fate::InForce => {
                finish_topic(&self.db, &self.instance_id, mark)?;
                return Ok(None);
            }
            Fate::ReplacedBy(generation) => Some(made_at_ms(generation)),
            Fate::Gone => None,
        };
        let remains = TopicRemains {
            mark: mark.clone(),
            before_ms,
        };
        if !mark.local_done {
            #[cfg(test)]
            test_hooks::reach("topic_log_erased", org_id, topic);
            if let Some(store) = traffic::service::store() {
                if let Some(rows) = statistics_left(&self.db, &self.instance_id, &remains)? {
                    store.erase_topic(traffic::recorder(), &rows, now_ms)?;
                }
            }
            let held = erasures::topic_erasure_local_done(
                &self.db,
                &self.instance_id,
                org_id,
                topic,
                mark.generation,
            )?;
            // Deleted again meanwhile: the raised mark starts over.
            if !held {
                return Ok(None);
            }
        }
        Ok(Some(remains))
    }

    fn fate_of(&self, mark: &TopicErasure) -> Result<Fate, BusServiceError> {
        let row = crate::db::repository::bus_topic_get(
            &self.db,
            &self.instance_id,
            &mark.org_id,
            &mark.topic,
        )?
        .map(|row| row.generation);
        let local = read_topic_incarnation(&self.bus_dir, &mark.org_id, &mark.topic)?;
        Ok(fate(mark.generation, row, local))
    }

    /// Ends what runs on the deleted incarnations of the topic and removes their
    /// data, unless the name is in force again.
    fn erase_local_log(&self, mark: &TopicErasure) -> Result<(Fate, Cleared), BusServiceError> {
        let (org_id, topic) = (mark.org_id.as_str(), mark.topic.as_str());
        if self.fate_of(mark)? == Fate::InForce {
            return Ok((Fate::InForce, Cleared::default()));
        }
        // Before the incarnation lock: ending a replica waits for its writer,
        // which may be waiting for that lock to open a partition.
        if let Some(coordinator) = self.replication() {
            coordinator.forget_topic(org_id, topic, mark.generation);
        }
        let dir = topics::topic_dir(&self.bus_dir, org_id, topic);
        let incarnation = self.topic_incarnation_lock.lock();
        // Asked again under the lock every open of a topic takes: a topic
        // created since is opened after this, on an empty directory.
        let fate = self.fate_of(mark)?;
        if fate != Fate::Gone {
            drop(incarnation);
            return Ok((self.drop_log_older_than(mark, fate)?, Cleared::default()));
        }
        let log = dir.exists();
        let measure = || {
            if log {
                self.topic_log_bytes(org_id, topic)
            } else {
                0
            }
        };
        let bytes = measure();
        let LocalTopicPurge {
            offset_keys_purged,
            producer_seq_keys_purged,
            discarded_keys_purged,
            groups_purged,
            log_removed,
        } = self.purge_local_topic_state(org_id, topic)?;
        if let Err(e) = log_removed {
            // What did go no longer counts against the organization's quota; the
            // next attempt measures only what it finds.
            self.sub_org_stored_bytes(org_id, bytes.saturating_sub(measure()));
            return Err(BusServiceError::PartitionUnavailable {
                reason: format!("the log of the deleted topic '{topic}' could not be removed: {e}"),
            });
        }
        self.sub_org_stored_bytes(org_id, bytes);
        Ok((
            Fate::Gone,
            Cleared {
                log,
                bytes,
                offset_keys: offset_keys_purged,
                producer_seq_keys: producer_seq_keys_purged,
                discarded_keys: discarded_keys_purged,
                groups: groups_purged,
            },
        ))
    }

    /// The name is in use again: the log of the deleted topic goes now rather
    /// than at the first use of the new one, which may never come on this node.
    fn drop_log_older_than(
        &self,
        mark: &TopicErasure,
        fate: Fate,
    ) -> Result<Fate, BusServiceError> {
        let (org_id, topic) = (mark.org_id.as_str(), mark.topic.as_str());
        let Fate::ReplacedBy(current) = fate else {
            return Ok(fate);
        };
        let dir = topics::topic_dir(&self.bus_dir, org_id, topic);
        let local = read_topic_incarnation(&self.bus_dir, org_id, topic)?;
        // A directory that cannot be read is tried again, not taken for empty:
        // a mark called done is never looked at again.
        if local < current
            && holds_a_topic_log(&dir).map_err(|e| BusServiceError::PartitionUnavailable {
                reason: format!("the directory of the deleted topic '{topic}' cannot be read: {e}"),
            })?
        {
            self.ensure_topic_incarnation(org_id, topic, current)?;
            self.audit_removed(mark, &format!("created_again={current}"));
        }
        Ok(fate)
    }

    fn audit_removed(&self, mark: &TopicErasure, what: &str) {
        let _ = crate::db::repository::log_audit(
            &self.db,
            None,
            None,
            "bus.topic.data_removed",
            Some(&mark.topic),
            Some(&audit_details(
                &mark.org_id,
                Some(&format!("generation={} {what}", mark.generation)),
            )),
            None,
            None,
        );
    }
}

/// Nothing of the deleted topic is left.
pub(crate) fn finish_topic(
    db: &DbPool,
    instance_id: &str,
    mark: &TopicErasure,
) -> anyhow::Result<()> {
    erasures::topic_erasure_done(db, instance_id, &mark.org_id, &mark.topic, mark.generation)
}

/// Puts the next attempt off.
pub(crate) fn topic_failed(
    db: &DbPool,
    instance_id: &str,
    mark: &TopicErasure,
    error: &str,
    now_ms: i64,
) {
    tracing::warn!(
        instance = %instance_id, org_id = %mark.org_id, topic = %mark.topic, error,
        "bus erasure: the data of a deleted topic is not all removed yet, will retry"
    );
    if let Err(e) = erasures::topic_erasure_failed(
        db,
        instance_id,
        mark,
        error,
        now_ms + pause_ms(mark.attempts),
    ) {
        tracing::warn!(error = %e, "bus erasure: the failure could not be recorded");
    }
}

/// Where a test steps in at the moment between two steps that another request or
/// a crash would have to hit by chance.
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::collections::HashMap;

    type Hook = Box<dyn FnOnce() + Send>;
    type Place = (&'static str, String, String);

    static HOOKS: parking_lot::Mutex<Option<HashMap<Place, Hook>>> = parking_lot::Mutex::new(None);

    /// Runs `hook` once, the next time `place` is reached for `name` of `org_id`.
    pub(crate) fn at(
        place: &'static str,
        org_id: &str,
        name: &str,
        hook: impl FnOnce() + Send + 'static,
    ) {
        HOOKS.lock().get_or_insert_default().insert(
            (place, org_id.to_string(), name.to_string()),
            Box::new(hook),
        );
    }

    pub(crate) fn reach(place: &'static str, org_id: &str, name: &str) {
        let hook = HOOKS
            .lock()
            .as_mut()
            .and_then(|hooks| hooks.remove(&(place, org_id.to_string(), name.to_string())));
        if let Some(hook) = hook {
            hook();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mark is about incarnations, never about the name: whatever has the name
    /// now and is newer, or is the marked one brought back, is not touched.
    #[test]
    fn a_mark_reaches_only_the_incarnations_up_to_its_own() {
        assert_eq!(fate(7, None, 7), Fate::Gone);
        assert_eq!(fate(7, None, 3), Fate::Gone);
        assert_eq!(
            fate(7, None, 0),
            Fate::Gone,
            "no marker, no log, or an old build's"
        );
        assert_eq!(fate(7, Some(9), 7), Fate::ReplacedBy(9));
        assert_eq!(fate(7, Some(9), 9), Fate::ReplacedBy(9));
        assert_eq!(fate(7, Some(7), 7), Fate::InForce);
        assert_eq!(fate(7, Some(5), 5), Fate::InForce);
        assert_eq!(
            fate(7, None, 9),
            Fate::ReplacedBy(9),
            "the log of a later incarnation stays although its row is not here"
        );
    }

    #[test]
    fn the_pauses_grow_to_an_hour() {
        let pauses: Vec<i64> = (0..12).map(pause_ms).collect();
        assert_eq!(&pauses[..3], &[5_000, 10_000, 20_000]);
        assert!(pauses.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(pauses[11], 3_600_000);
    }
}
