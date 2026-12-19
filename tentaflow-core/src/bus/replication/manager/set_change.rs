// =============================================================================
// File: bus/replication/manager/set_change.rs - changing a partition's
// replica set (the protocol and why it is safe: ../set_change.rs)
// =============================================================================

use futures::future::BoxFuture;

use super::*;
use crate::bus::replication::frames::{ReplSetChange, ReplSetChangeReply};

// The steps that await each other return boxed futures, so that the future of
// a whole change stays small and is checked for `Send` once per step.

/// How long one copy has to agree: a round trip, an fsync of the partition
/// meta and one of the record.
const AGREE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the copies of the old set have to say whether they could agree.
/// The partition's writes wait meanwhile.
const READY_TIMEOUT: Duration = Duration::from_secs(1);

/// What this copy agreed to about leaving a replica set.
#[derive(Clone)]
pub(super) enum Agreed {
    Change {
        change: SetChange,
        /// The record is on disk, which is what makes the agreement count.
        /// This node keeps to it before that too: the write may have landed
        /// although it reported an error.
        durable: bool,
        /// When it was agreed, or last tried to finish.
        since: Instant,
    },
    /// There is a record and it cannot be read. This copy had recognized
    /// `epoch` when it found that out, which no agreement of its own exceeds:
    /// it takes part again with a row at or above it.
    Unreadable { epoch: u32, since: Instant },
}

impl Agreed {
    /// The epoch the next set starts at: everything below it is over here.
    pub(super) fn epoch(&self) -> u32 {
        match self {
            Agreed::Change { change, .. } => change.epoch(),
            Agreed::Unreadable { epoch, .. } => *epoch,
        }
    }

    /// The promise an agreement is (`PartitionEntry::{promised_epoch,
    /// promised_to}`).
    pub(super) fn promise(&self) -> (u32, Option<String>) {
        match self {
            Agreed::Change { change, .. } => {
                (change.epoch(), Some(change.row.leader_node_id.clone()))
            }
            Agreed::Unreadable { epoch, .. } => (*epoch, None),
        }
    }

    fn since(&self) -> Instant {
        match self {
            Agreed::Change { since, .. } | Agreed::Unreadable { since, .. } => *since,
        }
    }

    fn restart_clock(&mut self) {
        match self {
            Agreed::Change { since, .. } | Agreed::Unreadable { since, .. } => {
                *since = Instant::now()
            }
        }
    }

    fn is(&self, other: &SetChange) -> bool {
        matches!(self, Agreed::Change { change, .. } if change == other)
    }

    /// Whether this agreement means the copy never agrees to `other`, not even
    /// once it has taken this one back: another change, stored here, of the
    /// same epoch or a later one. The partition recognized that epoch before
    /// the record was written and an agreement needs one it has not recognized
    /// yet (`FollowerRunnerFactory::fence_for_change`), so each epoch is given
    /// to one change at most, and taking it back does not free it.
    ///
    /// Not while the record is still to be stored: until then the fence may
    /// not be on disk. Nor for one that cannot be read, which may be of
    /// `other` itself.
    fn rules_out(&self, other: &SetChange) -> bool {
        matches!(
            self,
            Agreed::Change { change, durable: true, .. }
                if change != other && change.epoch() >= other.epoch()
        )
    }
}

impl PartitionEntry {
    /// The epoch this copy left its replica set for, while the row of that
    /// epoch (or a later one) has not arrived. Until it does the copy stands
    /// for nothing, leads nothing, and follows no leader below that epoch.
    pub(super) fn left_below(&self) -> Option<u32> {
        self.agreed
            .as_ref()
            .map(Agreed::epoch)
            .filter(|epoch| *epoch > self.assignment.leader_epoch)
    }

    /// The replica set this copy stands on.
    pub(super) fn set_ref(&self) -> ReplicaSetRef {
        ReplicaSetRef {
            epoch: self.assignment.leader_epoch,
            replicas: self.assignment.replicas.clone(),
        }
    }

    /// Whether `candidate`, standing on the set `stands_on`, gets no vote
    /// here: this copy agreed to leave that set, or already holds the row of
    /// a later set. The first covers a row that never arrives, the second
    /// the time after it did.
    ///
    /// A candidate that does not say what it stands on predates set changes.
    /// It cannot have agreed to one, so it may still stand on the set left.
    pub(super) fn withholds_vote(
        &self,
        candidate: &str,
        stands_on: Option<&ReplicaSetRef>,
    ) -> bool {
        let Some(set) = stands_on else {
            return match &self.agreed {
                None => false,
                Some(Agreed::Change { change, .. }) => {
                    change.base_replicas.iter().any(|node| node == candidate)
                }
                Some(Agreed::Unreadable { .. }) => true,
            };
        };
        self.left_below().is_some_and(|epoch| set.epoch < epoch)
            || (set.epoch < self.assignment.leader_epoch
                && !same_members(&set.replicas, &self.assignment.replicas))
    }
}

/// What this node answers to a change (`ReplicationManager::agree_to`).
pub(super) enum Answer {
    /// Agreed, durably.
    Agreed,
    /// This node runs a row that is not older than the one of the change.
    Placed(PartitionAssignment),
    Refused {
        why: String,
        /// It never will agree: it gave the epoch of the change away, durably.
        for_good: bool,
    },
}

/// What `ReplicationManager::reserve` decided.
enum Reservation {
    Refused(String),
    /// Agreed to exactly this change before, durably.
    Agreed,
    /// Agreed before, the record still to be stored.
    StoreAgain(PartitionAssignment),
    /// This node holds a row that is not older than the change's.
    Placed(PartitionAssignment),
    /// The epoch, or a later one, went to a candidate or to another change, or
    /// this node is past the row the change starts from.
    GivenAway(PartitionAssignment),
    /// The epoch is the change's now; `displaced` is what the entry held.
    Made {
        row: PartitionAssignment,
        displaced: Option<Agreed>,
    },
}

fn refused(why: impl Into<String>) -> Answer {
    Answer::Refused {
        why: why.into(),
        for_good: false,
    }
}

/// What the copies of the old set answered (`ReplicationManager::ask_to_agree`).
#[derive(Default)]
struct Answers {
    agreed: usize,
    never: usize,
    placed: Option<PartitionAssignment>,
}

pub(super) fn key_of(row: &PartitionAssignment) -> PartitionKey {
    (row.org_id.clone(), row.topic.clone(), row.partition)
}

/// Marks a partition in `ReplicationManager::changing_set` while it lives.
pub(super) struct ChangingSet<'a> {
    changing: &'a dashmap::DashSet<PartitionKey>,
    key: PartitionKey,
}

impl Drop for ChangingSet<'_> {
    fn drop(&mut self) {
        self.changing.remove(&self.key);
    }
}

impl ReplicationManager {
    /// Runs the partition this node leads by `assignment` on the copies `next`
    /// names, one more or one fewer than now, and returns the epoch of the new
    /// row. The caller holds `reconfiguring`. Every refusal up to the first
    /// request leaves everything as it was; after it `carry_out_change` says
    /// what came of it.
    pub(super) fn change_copies(
        &self,
        key: &PartitionKey,
        assignment: PartitionAssignment,
        next: Vec<String>,
    ) -> Result<u32, ReplError> {
        let (topic, partition) = (key.1.as_str(), key.2);
        let not_leading = || ReplError::NotPartitionLeader {
            topic: topic.to_string(),
            partition,
            leader: String::new(),
            leader_epoch: assignment.leader_epoch,
        };
        let handle = self
            .registry
            .get(key)
            .filter(|entry| {
                entry.role == LocalRole::Leader
                    && entry.assignment.leader_epoch == assignment.leader_epoch
                    && same_members(&entry.assignment.replicas, &assignment.replicas)
            })
            .and_then(|entry| entry.leader.clone())
            .ok_or_else(|| ReplError::NoAssignment {
                topic: topic.to_string(),
                partition,
            })?;
        let needed = SetChange::holders_needed(&assignment.replicas, &next);
        let not_ready = |ready: usize| ReplError::ReplicaAddCopiesNotReady {
            topic: topic.to_string(),
            partition,
            ready: ready as u32,
            needed: needed as u32,
        };
        // Told by the in-sync set alone, so that a change that cannot go
        // through does not hold the writes back to find that out.
        let in_sync = handle.isr();
        let present = next
            .iter()
            .filter(|node| **node == self.local_node_id || in_sync.contains(node))
            .count();
        if present < needed {
            return Err(not_ready(present));
        }
        // New writes wait in `preflight` and the handle lets no append land
        // past this point, so the log end read below is final: every write
        // acknowledged so far, or later on the old set, lies below it.
        let _hold = self.transfer_holds.hold(key);
        if !handle.close_writes_for_transfer() {
            // The leader is not taking writes yet (a term still being
            // claimed) or is being replaced: they could open while the
            // copies are counted. Refused as retryable, like a write that
            // finds no leader at work.
            return Err(not_leading());
        }
        let mut reopen = ReopenWritesUnlessProposed {
            handle: &handle,
            armed: true,
        };
        let log = (handle.log_epoch(), handle.log_end_offset());
        // A joining copy starts empty and votes at once: enough old copies
        // must hold the leader's whole log that every majority of the next set
        // meets one of them, and a candidate that lacks a record such a copy
        // holds is outranked by it. A leaving copy takes what it holds along:
        // a majority of those that stay must have all of it.
        let catch_up_until = Instant::now() + TRANSFER_CATCH_UP_MAX;
        let holding = loop {
            let mut holding = self.copies_holding(&assignment, &handle, log.1);
            holding.retain(|node| next.contains(node));
            if holding.len() >= needed {
                break holding;
            }
            if Instant::now() >= catch_up_until {
                return Err(not_ready(holding.len()));
            }
            seam::sleep(TRANSFER_CATCH_UP_POLL);
        };
        let change = SetChange {
            base_epoch: assignment.leader_epoch,
            base_replicas: assignment.replicas.clone(),
            log_epoch: log.0,
            log_end: log.1,
            row: self.next_placement(key, assignment.clone(), next, &holding)?,
        };
        let epoch = change.epoch();
        let ready = self.copies_ready_to_agree(&change)?;
        let Some(_changing) = self.begin_set_change(key) else {
            return Err(not_leading());
        };
        // The waits above held no lock: the handle must still lead, unrivalled,
        // the row everything was judged by.
        if !self.still_leads(key, &change, &handle) {
            return Err(not_leading());
        }
        // From the first request on a copy may have left the old set, so this
        // leader never takes another write under it: either the new row runs
        // below, or it gives the partition up.
        reopen.armed = false;
        let manager = self.me.upgrade().ok_or_else(not_leading)?;
        self.wait_for(manager.carry_out_change(change, ready, Arc::clone(&handle)))??;
        Ok(epoch)
    }

    /// The copies of `assignment` that hold the log of its leader `handle` up
    /// to `log_end`, this node first among them by right.
    pub(super) fn copies_holding(
        &self,
        assignment: &PartitionAssignment,
        handle: &Arc<dyn LeaderHandle>,
        log_end: u64,
    ) -> Vec<String> {
        let live_isr = handle.isr();
        assignment
            .replicas
            .iter()
            .filter(|node| {
                **node == self.local_node_id
                    || (live_isr.contains(node)
                        && handle
                            .replica_progress(node)
                            .is_some_and(|p| p.leo >= log_end))
            })
            .cloned()
            .collect()
    }

    /// The other copies of the old set that could agree to `change` right now:
    /// they answer, know this leader's row, promised nobody a later epoch and
    /// hold no record the change does not know. Refuses the change when they
    /// are too few, or when one of the old copies runs a build that cannot
    /// agree to anything: it would go on serving the old set. Nothing is asked
    /// of anyone yet.
    pub(super) fn copies_ready_to_agree(
        &self,
        change: &SetChange,
    ) -> Result<Vec<String>, ReplError> {
        let manager = self
            .me
            .upgrade()
            .ok_or_else(|| ReplError::Internal("replication is stopping".to_string()))?;
        let key = key_of(&change.row);
        let others: Vec<String> = change
            .base_replicas
            .iter()
            .filter(|node| **node != self.local_node_id)
            .cloned()
            .collect();
        let replies = self.wait_for(futures::future::join_all(others.into_iter().map(|peer| {
            let (manager, key) = (Arc::clone(&manager), key.clone());
            Box::pin(async move {
                let query = manager.query_leo(&key, &peer, None, None);
                let reply = tokio::time::timeout(READY_TIMEOUT, query).await;
                (peer, reply.ok().flatten())
            }) as BoxFuture<'static, (String, Option<ReplLeoReply>)>
        })))?;
        let mut ready = Vec::new();
        for (peer, reply) in replies {
            let features = match &reply {
                Some(reply) if reply.instance_unhosted => continue,
                Some(reply) => Some(reply.bus_features),
                // Silent: judged by what it last said, if it ever did.
                None => self.peer_features.get(&peer).map(|f| *f),
            };
            if features.is_some_and(|f| f & frames::BUS_FEATURE_SET_CHANGE == 0) {
                return Err(ReplError::ReplicaAddNodeOutdated {
                    topic: key.1,
                    partition: key.2,
                    node_id: peer,
                });
            }
            let can_agree = reply.is_some_and(|reply| {
                reply.log_known
                    && reply.leader_epoch == change.base_epoch
                    && reply.promised_epoch.is_none_or(|p| p <= change.base_epoch)
                    && !reply.ineligible
                    && (reply.log_epoch.unwrap_or(u32::MAX), reply.leo)
                        <= (change.log_epoch, change.log_end)
            });
            if can_agree {
                ready.push(peer);
            }
        }
        // This leader is one of them.
        let needed = change.agreements_needed();
        if ready.len() + 1 < needed {
            return Err(ReplError::ReplicaAddCopiesNotReady {
                topic: key.1,
                partition: key.2,
                ready: ready.len() as u32 + 1,
                needed: needed as u32,
            });
        }
        Ok(ready)
    }

    /// Marks `key` as being changed until the guard drops; `None` when it
    /// already is.
    pub(super) fn begin_set_change(&self, key: &PartitionKey) -> Option<ChangingSet<'_>> {
        self.changing_set.insert(key.clone()).then(|| ChangingSet {
            changing: &self.changing_set,
            key: key.clone(),
        })
    }

    /// Whether `handle` still leads the row `change` starts from, with nothing
    /// said against it and no record added since the change was made out.
    pub(super) fn still_leads(
        &self,
        key: &PartitionKey,
        change: &SetChange,
        handle: &Arc<dyn LeaderHandle>,
    ) -> bool {
        self.registry.get(key).is_some_and(|entry| {
            entry.role == LocalRole::Leader
                && entry.assignment.leader_epoch == change.base_epoch
                && entry.promised_epoch < change.epoch()
                && same_members(&entry.assignment.replicas, &change.base_replicas)
                && entry
                    .leader
                    .as_ref()
                    .is_some_and(|serving| Arc::ptr_eq(serving, handle))
        }) && handle.observed_stale_epoch().is_none()
            && handle.holds_quorum_lease()
            && (handle.log_epoch(), handle.log_end_offset()) == (change.log_epoch, change.log_end)
    }

    /// Runs `work` on the manager's runtime and waits for it on this thread,
    /// which is a blocking one: `block_on` would panic on a worker.
    pub(super) fn wait_for<T: Send + 'static>(
        &self,
        work: impl std::future::Future<Output = T> + Send + 'static,
    ) -> Result<T, ReplError> {
        let runtime = self
            .runtime
            .as_ref()
            .ok_or_else(|| ReplError::Internal("replication runs outside a runtime".to_string()))?;
        let (done, outcome) = std::sync::mpsc::sync_channel(1);
        runtime.spawn(async move {
            let _ = done.send(work.await);
        });
        seam::recv(&outcome)
            .ok_or_else(|| ReplError::Internal("the replication task ended early".to_string()))
    }

    /// What this copy agreed to before it restarted, for the incarnation of
    /// the topic `assignment` places.
    pub(super) fn load_agreed<'a>(
        &'a self,
        assignment: &'a PartitionAssignment,
    ) -> BoxFuture<'a, Option<Agreed>> {
        Box::pin(async move {
            let factory = Arc::clone(&self.follower_factory);
            let row = assignment.clone();
            let loaded = seam::spawn_blocking(move || {
                let problem = match factory.load_set_change(&row) {
                    Ok(None) => return Ok(None),
                    Ok(Some(record)) if record.is_empty() => return Ok(None),
                    Ok(Some(record)) => match SetChange::decode(&record) {
                        Ok(change) => return Ok(Some(change)),
                        Err(e) => e,
                    },
                    Err(e) => e.to_string(),
                };
                // The fence came before the record, so whatever the record says,
                // the partition has recognized its epoch.
                Err((
                    problem,
                    factory
                        .fence_to_epoch(&row, row.leader_epoch)
                        .unwrap_or(u32::MAX),
                ))
            })
            .await
            .unwrap_or_else(|e| Err((format!("the read did not finish: {e}"), u32::MAX)));
            match loaded {
                Ok(change) => change
                    .filter(|change| change.row.topic_generation == assignment.topic_generation)
                    .map(|change| Agreed::Change {
                        change,
                        durable: true,
                        since: Instant::now(),
                    }),
                Err((problem, epoch)) => {
                    tracing::error!(
                        org_id = %assignment.org_id, topic = %assignment.topic,
                        partition = assignment.partition, epoch, error = %problem,
                        "replication: the record of a replica-set change this copy agreed to cannot \
                         be read (file 'set-change' in the partition directory); the copy neither \
                         votes nor leads below that epoch"
                    );
                    Some(Agreed::Unreadable {
                        epoch,
                        since: Instant::now(),
                    })
                }
            }
        })
    }

    /// Answers one inbound `SetChange`.
    ///
    /// `pub(crate)`: `replication::router` calls it for a frame it has matched
    /// to this manager's instance.
    pub(crate) async fn accept_set_change(
        &self,
        remote_node_id: &str,
        request: ReplSetChange,
        mut send: BusSend,
    ) {
        let change = &request.change;
        let member = |node: &str| change.base_replicas.iter().any(|held| held == node);
        let answer = if request.instance_id != self.instance_id
            || change.row.instance_id != self.instance_id
            || self.shutdown.is_cancelled()
        {
            refused("this node does not serve the instance")
        } else if request.environment != self.local_env {
            refused("this node is of another environment")
        } else if !member(remote_node_id) || !member(&self.local_node_id) || !change.is_one_step() {
            refused("not a change this node may agree to")
        } else {
            self.wait_out_own_election(&key_of(&change.row)).await;
            self.agree_to(change, None).await
        };
        let reply = match answer {
            Answer::Agreed => ReplSetChangeReply {
                agreed: true,
                ..Default::default()
            },
            Answer::Placed(row) => ReplSetChangeReply {
                placed: Some(row),
                ..Default::default()
            },
            Answer::Refused { why, for_good } => {
                tracing::info!(
                    org_id = %change.row.org_id, topic = %change.row.topic,
                    partition = change.row.partition, asked_by = %remote_node_id,
                    epoch = change.epoch(), for_good, reason = %why,
                    "replication: did not agree to a change of the replica set"
                );
                ReplSetChangeReply {
                    refused: Some(why),
                    never: for_good,
                    ..Default::default()
                }
            }
        };
        let _ = frames::write_frame(&mut send, &ReplFrame::SetChangeReply(reply)).await;
        let _ = send.shutdown().await;
    }

    /// A candidacy of this node is over within a moment, and a copy that stands
    /// again on every lease tick would otherwise answer each request with
    /// "standing for election".
    async fn wait_out_own_election(&self, key: &PartitionKey) {
        let until = Instant::now() + self.leo_query_timeout * 2;
        while self.elections.contains(key) && Instant::now() < until {
            tokio::time::sleep(TRANSFER_CATCH_UP_POLL).await;
        }
    }

    /// Runs `work` against the local partition on the blocking pool.
    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn FollowerRunnerFactory) -> Result<T, ReplError> + Send + 'static,
    ) -> Result<T, ReplError> {
        let factory = Arc::clone(&self.follower_factory);
        seam::spawn_blocking(move || work(factory.as_ref()))
            .await
            .map_err(|e| ReplError::Internal(format!("the partition task failed: {e}")))?
    }

    /// This node's agreement to `change`. `leading` is the handle of the leader
    /// that proposes it, for its own agreement; everyone else passes `None`.
    ///
    /// The epoch of the change is reserved under the registry guard, the same
    /// one a vote reserves its epoch under (`promise_term`), and only if this
    /// node has given away neither that epoch nor a later one. So at every
    /// copy an epoch goes to a candidate of the old set or to the change,
    /// never to both. Then, in this order: the partition recognizes the epoch
    /// (no write of an earlier term lands after that), the log is read, and
    /// the record is stored.
    pub(super) fn agree_to<'a>(
        &'a self,
        change: &'a SetChange,
        leading: Option<&'a Arc<dyn LeaderHandle>>,
    ) -> BoxFuture<'a, Answer> {
        Box::pin(async move {
            let key = key_of(&change.row);
            let epoch = change.epoch();
            match self.reserve(&key, change, leading) {
                Reservation::Refused(why) => refused(why),
                Reservation::Agreed => Answer::Agreed,
                Reservation::Placed(row) => self.placed_at(epoch, row),
                Reservation::GivenAway(row) => Answer::Refused {
                    why: "this node gave that epoch or a later one away".to_string(),
                    // Made durable, so the node that asked need not wait for this
                    // copy any more.
                    for_good: self
                        .blocking(move |factory| factory.fence_to_epoch(&row, epoch))
                        .await
                        .is_ok(),
                },
                Reservation::StoreAgain(row) => self.store_agreement(&key, row, change).await,
                Reservation::Made { row, displaced } => {
                    let target = row.clone();
                    let refusal = match self
                        .blocking(move |factory| factory.fence_for_change(&target, epoch))
                        .await
                    {
                        Ok(Some(log))
                            if (log.epoch, log.leo) <= (change.log_epoch, change.log_end) =>
                        {
                            return self.store_agreement(&key, row, change).await;
                        }
                        // Recognized now and not agreed, so it never will be.
                        Ok(Some(log)) => Answer::Refused {
                            why: format!(
                            "its log ends at {} in epoch {}, past {} in epoch {} the change knows",
                            log.leo, log.epoch, change.log_end, change.log_epoch
                        ),
                            for_good: true,
                        },
                        Ok(None) => Answer::Refused {
                            why: "its partition recognized that epoch or a later one before"
                                .to_string(),
                            for_good: true,
                        },
                        Err(e) => refused(format!("the epoch could not be recorded: {e}")),
                    };
                    if let Some(mut entry) = self.registry.get_mut(&key) {
                        if entry.agreed.as_ref().is_some_and(|held| held.is(change)) {
                            entry.agreed = displaced;
                        }
                    }
                    refusal
                }
            }
        })
    }

    /// The part of `agree_to` decided under the registry guard.
    fn reserve(
        &self,
        key: &PartitionKey,
        change: &SetChange,
        leading: Option<&Arc<dyn LeaderHandle>>,
    ) -> Reservation {
        let no = |why: &str| Reservation::Refused(why.to_string());
        let Some(mut entry) = self.registry.get_mut(key) else {
            // The copy this change took out may be the one that published its
            // row, and the only one whose ledger has it.
            return match self.published_row(change) {
                Some(row) => Reservation::Placed(row),
                None => no("this node holds no copy of the partition"),
            };
        };
        let row = entry.assignment.clone();
        if row.topic_generation != change.row.topic_generation {
            return no("the topic was created again");
        }
        if entry.assignment.leader_epoch >= change.epoch() {
            return Reservation::Placed(row);
        }
        match &entry.agreed {
            Some(held) if held.is(change) => {
                return match held {
                    Agreed::Change { durable: true, .. } => Reservation::Agreed,
                    _ => Reservation::StoreAgain(row),
                }
            }
            // Two requests for one epoch, the second a retry after the leader
            // stopped in the middle of the first. Each copy that agreed to one
            // answers for the other that it never will, or neither could be
            // decided and neither taken back.
            Some(held) if held.rules_out(change) => return Reservation::GivenAway(row),
            _ if entry.left_below().is_some() => return no("this node agreed to another change"),
            _ => {}
        }
        // Past the row the change starts from, which this copy never goes back
        // to: copies that agreed must not wait for it. Not while it leads or
        // hears a leader, whose writes the fence would stop for nothing; that
        // leader meets those copies itself and is replaced above the epoch
        // they agreed to.
        let led = entry.role == LocalRole::Leader
            || entry.follower.as_ref().is_some_and(|f| !f.lease_expired());
        if entry.assignment.leader_epoch > change.base_epoch
            && !led
            && !self.elections.contains(key)
        {
            if entry.promised_epoch < change.epoch() {
                entry.promised_epoch = change.epoch();
                entry.promised_to = None;
            }
            return Reservation::GivenAway(row);
        }
        if entry.assignment.leader_epoch != change.base_epoch
            || !same_members(&row.replicas, &change.base_replicas)
        {
            return Reservation::Refused(format!(
                "this node's row is of epoch {}, not {}",
                entry.assignment.leader_epoch, change.base_epoch
            ));
        }
        let in_place = match leading {
            Some(handle) => {
                entry.role == LocalRole::Leader
                    && entry
                        .leader
                        .as_ref()
                        .is_some_and(|serving| Arc::ptr_eq(serving, handle))
            }
            None => entry.role == LocalRole::Follower && !self.elections.contains(key),
        };
        if !in_place {
            return no("this node leads the partition or stands for it");
        }
        if entry.promised_epoch >= change.epoch() {
            return Reservation::GivenAway(row);
        }
        entry.promised_epoch = change.epoch();
        entry.promised_to = Some(change.row.leader_node_id.clone());
        let displaced = entry.agreed.replace(Agreed::Change {
            change: change.clone(),
            durable: false,
            since: Instant::now(),
        });
        Reservation::Made { row, displaced }
    }

    /// The last step of an agreement. It counts only once the record is on
    /// disk; after a failure this copy keeps to it all the same and stores it
    /// again when the change is finished (`finish_set_change`).
    async fn store_agreement(
        &self,
        key: &PartitionKey,
        row: PartitionAssignment,
        change: &SetChange,
    ) -> Answer {
        let record = match change.encode() {
            Ok(record) => record,
            Err(e) => return refused(format!("the change could not be encoded: {e}")),
        };
        if let Err(e) = self
            .blocking(move |factory| factory.store_set_change(&row, &record))
            .await
        {
            tracing::warn!(
                org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                "replication: the agreement to a change of the replica set could not be stored"
            );
            return refused(format!("the agreement could not be stored: {e}"));
        }
        // The stream of the old set's leader ends here; its records are refused
        // since the fence.
        let runner = self.registry.get_mut(key).and_then(|mut entry| {
            match &mut entry.agreed {
                Some(Agreed::Change {
                    change: held,
                    durable,
                    ..
                }) if held == change => *durable = true,
                _ => return None,
            }
            entry.left_below()?;
            entry.unfollowed_since = Instant::now();
            entry.follower.take()
        });
        if let Some(runner) = runner {
            runner.stop();
        }
        tracing::info!(
            org_id = %key.0, topic = %key.1, partition = key.2,
            epoch = change.epoch(), base_epoch = change.base_epoch,
            replicas = ?change.row.replicas,
            "replication: agreed to leave the replica set for the next one"
        );
        Answer::Agreed
    }

    /// The row to report for a question settled at `epoch` or later: the
    /// ledger's, which carries every node's epoch slot, or the claim this node
    /// follows ahead of it.
    fn placed_at(&self, epoch: u32, held: PartitionAssignment) -> Answer {
        match self.row_to_pass_on(epoch, held) {
            Some(row) => Answer::Placed(row),
            None => refused("this node holds a later row and knows no leader of it"),
        }
    }

    /// `placed_at`'s row. `None` from a node that stepped down, whose claim
    /// names no leader (`step_down_stale`), and that has no row stored.
    fn row_to_pass_on(&self, epoch: u32, held: PartitionAssignment) -> Option<PartitionAssignment> {
        self.assignments
            .get(&self.instance_id, &held.org_id, &held.topic, held.partition)
            .ok()
            .flatten()
            .filter(|row| {
                row.topic_generation == held.topic_generation && row.leader_epoch >= epoch
            })
            .or_else(|| (!held.leader_node_id.is_empty()).then_some(held))
    }

    /// The row a candidate on `stands_on`, which gets no vote here, is shown
    /// when this node runs a later one (`ReplLeoReply::placed`). Of the same
    /// nodes or not: a copy that agreed to leave them for the next set may wait
    /// for the candidate to agree too, which takes the row it left.
    pub(super) fn later_row(
        &self,
        key: &PartitionKey,
        stands_on: &ReplicaSetRef,
    ) -> Option<PartitionAssignment> {
        let held = self.registry.get(key)?.assignment.clone();
        let later = stands_on.epoch < held.leader_epoch;
        later.then(|| self.row_to_pass_on(stands_on.epoch + 1, held))?
    }

    /// Takes over `row`, which a peer showed this node when it stood on `held`,
    /// a row that is over. On a task of its own: the row may name this node
    /// leader, and winning its term waits for the election that asked.
    pub(super) fn take_over_row(&self, held: &PartitionAssignment, row: PartitionAssignment) {
        let of_this_partition = row.instance_id == held.instance_id
            && key_of(&row) == key_of(held)
            && row.topic_generation == held.topic_generation;
        let Some(manager) = self.me.upgrade().filter(|_| of_this_partition) else {
            return;
        };
        tracing::info!(
            org_id = %row.org_id, topic = %row.topic, partition = row.partition,
            epoch = row.leader_epoch, held = held.leader_epoch, replicas = ?row.replicas,
            "replication: taking over a later placement from a peer"
        );
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            seam::fair_select! {
                _ = shutdown.cancelled() => {}
                _ = manager.apply_assignment(row) => {}
            }
        });
    }

    /// Asks `peers` to agree to `change` until `enough` of them have, one
    /// reports a row that settles the question, or all have answered.
    fn ask_to_agree<'a>(
        &'a self,
        change: &'a SetChange,
        peers: &'a [String],
        enough: usize,
    ) -> BoxFuture<'a, Answers> {
        Box::pin(async move {
            let mut answers = Answers::default();
            if enough == 0 {
                return answers;
            }
            let mut asked: FuturesUnordered<_> = peers
                .iter()
                .map(|peer| self.ask_one_to_agree(peer, change))
                .collect();
            while let Some(reply) = asked.next().await {
                let Some(reply) = reply else {
                    continue;
                };
                if let Some(row) = reply.placed {
                    if key_of(&row) == key_of(&change.row)
                        && row.topic_generation == change.row.topic_generation
                        && row.leader_epoch >= change.epoch()
                    {
                        answers.placed = Some(row);
                        break;
                    }
                } else if reply.agreed {
                    answers.agreed += 1;
                    if answers.agreed >= enough {
                        break;
                    }
                } else if reply.never {
                    answers.never += 1;
                }
            }
            answers
        })
    }

    fn ask_one_to_agree<'a>(
        &'a self,
        peer: &'a str,
        change: &'a SetChange,
    ) -> BoxFuture<'a, Option<ReplSetChangeReply>> {
        Box::pin(async move {
            let request = ReplFrame::SetChange(ReplSetChange {
                instance_id: self.instance_id.clone(),
                environment: self.local_env,
                change: change.clone(),
            });
            let exchange = async {
                let (mut recv, mut send) = self.transport.open_query_stream(peer).await.ok()?;
                frames::write_frame(&mut send, &request).await.ok()?;
                match frames::read_frame(&mut recv).await.ok()? {
                    ReplFrame::SetChangeReply(reply) => Some(reply),
                    _ => None,
                }
            };
            tokio::time::timeout(AGREE_TIMEOUT, exchange)
                .await
                .ok()
                .flatten()
        })
    }

    /// The ledger's row of the partition, if `change` was published or a later
    /// one was.
    fn published_row(&self, change: &SetChange) -> Option<PartitionAssignment> {
        let row = &change.row;
        self.assignments
            .get(&self.instance_id, &row.org_id, &row.topic, row.partition)
            .ok()
            .flatten()
            .filter(|stored| {
                stored.topic_generation == row.topic_generation
                    && stored.leader_epoch >= change.epoch()
            })
    }

    /// Publishes the row of a decided change and takes it over here. Every
    /// node that finishes the change publishes the same row, so it does not
    /// matter how many do.
    fn publish_change<'a>(&'a self, change: &'a SetChange) -> BoxFuture<'a, Result<(), ReplError>> {
        Box::pin(async move {
            let row = match self.published_row(change) {
                Some(row) => row,
                None => {
                    self.assignments.propose(change.row.clone())?;
                    self.published_row(change)
                        .unwrap_or_else(|| change.row.clone())
                }
            };
            self.apply_assignment(row).await;
            super::super::assignment::notify_rows_applied();
            Ok(())
        })
    }

    /// The leader's part from the first request on, after `change_copies` made
    /// sure the change is safe and closed the writes of `handle`. `Ok` only
    /// once the change is decided and the new set's row runs here on another
    /// handle; after anything else this leader has given up the old row, since
    /// the copies may still decide the change without it, and a normal
    /// election or `finish_set_change` settles which set goes on.
    pub(super) async fn carry_out_change(
        self: Arc<Self>,
        change: SetChange,
        peers: Vec<String>,
        handle: Arc<dyn LeaderHandle>,
    ) -> Result<(), ReplError> {
        let key = key_of(&change.row);
        let from_peers = change.agreements_needed() - 1;
        let answers = self.ask_to_agree(&change, &peers, from_peers).await;
        if let Some(row) = answers.placed {
            self.take_over_settled(row).await;
        } else if answers.agreed >= from_peers {
            // Last of all: until this node agrees too the count is short, and
            // a failure up to here leaves it free to stand on the old set.
            match self.agree_to(&change, Some(&handle)).await {
                Answer::Agreed => {
                    if let Err(e) = self.publish_change(&change).await {
                        tracing::warn!(
                            org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                            "replication: the row of a decided replica-set change could not be \
                             published; it is tried again"
                        );
                    }
                }
                Answer::Placed(row) => self.take_over_settled(row).await,
                Answer::Refused { why, .. } => {
                    tracing::warn!(
                        org_id = %key.0, topic = %key.1, partition = key.2, reason = %why,
                        "replication: this leader could not agree to its own replica-set change"
                    );
                }
            }
        }
        let runs = self.registry.get(&key).is_some_and(|entry| {
            entry.assignment.leader_epoch >= change.epoch()
                && change.is_in(&entry.assignment.replicas)
                && (entry.role != LocalRole::Leader
                    || entry
                        .leader
                        .as_ref()
                        .is_some_and(|serving| !Arc::ptr_eq(serving, &handle)))
        });
        if runs {
            return Ok(());
        }
        tracing::warn!(
            org_id = %key.0, topic = %key.1, partition = key.2,
            agreed = answers.agreed, needed = from_peers,
            "replication: a change of the replica set did not complete; this node stops leading \
             and the copies settle it"
        );
        // Its log is the one every acknowledged write is in: nobody led since.
        self.follower_factory.note_led(&PartitionAssignment {
            leader_epoch: change.base_epoch,
            ..change.row.clone()
        });
        self.abdicate(&key, |entry| {
            entry
                .leader
                .as_ref()
                .is_some_and(|serving| Arc::ptr_eq(serving, &handle))
        });
        Err(ReplError::ReplicaAddUnconfirmed {
            topic: key.1,
            partition: key.2,
        })
    }

    /// Starts finishing every change this copy agreed to whose row has not
    /// arrived within a leader lease: the leader that proposed it stopped in
    /// the middle, or the row cannot get here. Called on the lease tick.
    pub(super) fn finish_set_changes(self: &Arc<Self>) {
        let lease = self.follower_factory.leader_lease();
        let due: Vec<PartitionKey> = self
            .registry
            .iter_mut()
            .filter_map(|mut entry| {
                entry.left_below()?;
                let agreed = entry.agreed.as_mut()?;
                if agreed.since().elapsed() < lease {
                    return None;
                }
                agreed.restart_clock();
                Some(entry.key().clone())
            })
            .collect();
        for key in due {
            let manager = Arc::clone(self);
            let shutdown = self.shutdown.clone();
            tokio::spawn(async move {
                seam::fair_select! {
                    _ = shutdown.cancelled() => {}
                    _ = manager.finish_set_change(&key) => {}
                }
            });
        }
    }

    /// One attempt to settle the change this copy agreed to: with the row a
    /// peer already runs; by publishing the row once enough copies of the old
    /// set have agreed; or by taking the agreement back once so many of them
    /// never will that it cannot be decided any more.
    async fn finish_set_change(&self, key: &PartitionKey) {
        let Some((agreed, row)) = self
            .registry
            .get(key)
            .filter(|entry| entry.left_below().is_some())
            .and_then(|entry| Some((entry.agreed.clone()?, entry.assignment.clone())))
        else {
            return;
        };
        let change = match agreed {
            Agreed::Change { change, .. } => change,
            Agreed::Unreadable { .. } => {
                // Read again: an I/O error may pass. A row that arrived
                // meanwhile settled it.
                let loaded = self.load_agreed(&row).await;
                if let Some(mut entry) = self.registry.get_mut(key) {
                    if matches!(entry.agreed, Some(Agreed::Unreadable { .. })) {
                        entry.agreed = loaded;
                    }
                }
                return;
            }
        };
        match self.agree_to(&change, None).await {
            Answer::Agreed => {}
            Answer::Placed(row) => return self.take_over_settled(row).await,
            Answer::Refused { .. } => return,
        }
        let others: Vec<String> = change
            .base_replicas
            .iter()
            .filter(|node| **node != self.local_node_id)
            .cloned()
            .collect();
        let needed = change.agreements_needed();
        // All of them are asked, also past the count: one that holds the row
        // knows more than the count says.
        let answers = self.ask_to_agree(&change, &others, others.len()).await;
        if let Some(row) = answers.placed {
            return self.take_over_settled(row).await;
        }
        if answers.agreed + 1 >= needed {
            tracing::warn!(
                org_id = %key.0, topic = %key.1, partition = key.2, epoch = change.epoch(),
                replicas = ?change.row.replicas,
                "replication: finishing a change of the replica set its leader left undone"
            );
            if let Err(e) = self.publish_change(&change).await {
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                    "replication: the row of the replica-set change could not be published"
                );
            }
            return;
        }
        if change.base_replicas.len() - answers.never < needed {
            // Enough copies gave the epoch away for good: the change is never
            // decided, and the old set goes on with all of its copies.
            if let Err(e) = self
                .blocking(move |factory| factory.store_set_change(&row, &[]))
                .await
            {
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                    "replication: the agreement to an abandoned change could not be taken back"
                );
                return;
            }
            if let Some(mut entry) = self.registry.get_mut(key) {
                if entry.agreed.as_ref().is_some_and(|held| held.is(&change)) {
                    entry.agreed = None;
                }
            }
            tracing::warn!(
                org_id = %key.0, topic = %key.1, partition = key.2, epoch = change.epoch(),
                "replication: a change of the replica set was abandoned; the copies of the old \
                 set go on"
            );
            return;
        }
        tracing::warn!(
            org_id = %key.0, topic = %key.1, partition = key.2, epoch = change.epoch(),
            agreed = answers.agreed + 1, needed, asked = ?others,
            "replication: a change of the replica set waits for more copies of the old set; this \
             copy serves neither set until then"
        );
    }
}
