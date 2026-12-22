// =============================================================================
// File: bus/replication/manager/leaving.rs - a node takes its copies out of
// their replica sets before it changes its environment
// =============================================================================
//
// From the switch on, the node and the copies it leaves behind do not exchange
// a frame. So it leaves before the switch, while it is an ordinary member of
// every set: it hands the partitions it leads to a copy in sync, and asks the
// leader of each one it follows to take its copy out. The leader does that the
// way every change of a set is done, with the agreement of the old set
// (`../set_change.rs`). Where that cannot be had the copy stays in the set: the
// partition then runs with one copy missing, and no write depends on a set
// nobody agreed to.
//
// Nor does it go with a row the copies it leaves still wait for. Any copy that
// agreed to a change may be the one that publishes its row, this one too, and
// the ledger brings nothing from here to them after the switch.

use super::*;
use crate::bus::replication::frames::RemoveCopy;
use crate::bus::KeptCopy;
use futures::future::BoxFuture;

/// How often the partitions that still count this node are gone over.
const LEAVE_RETRY: Duration = Duration::from_millis(250);

/// How long nothing may move before the rest of the copies are left where they
/// are: longer than a leader that was just handed a partition needs to take it
/// over, or one that was lost needs to be replaced.
const LEAVE_PATIENCE: Duration = Duration::from_secs(8);

/// How long a leader may take to take one copy out: the wait for the copies
/// that stay to catch up, their answers, and the agreement.
const REMOVE_COPY_TIMEOUT: Duration = Duration::from_secs(8);

/// The least time the copies this node leaves get to have the rows it knows in
/// their ledgers: longer than one waits before it writes a row there itself
/// (`own_ledger.rs`).
const ROWS_KNOWN_PATIENCE: Duration = Duration::from_secs(6);

/// For how many partitions at once they are asked about that.
const ROWS_ASKED_AT_ONCE: usize = 64;

/// What one look at a partition this node is leaving came to.
enum Step {
    /// The set goes on without this node, or the partition is gone.
    Left,
    /// One step further: handed over, or taken out and the row on its way.
    Moved(String),
    /// Nothing changed, and why.
    Waits(String),
}

impl ReplicationManager {
    /// Takes this node's copies out of every set that has another one, for at
    /// most `budget`, and sees that the copies it leaves know of it. Blocking.
    /// An error means that a set is still being changed and needs this node for
    /// it, because it agreed to the change or because it alone has the row: it
    /// must not go away now.
    pub(super) fn leave_all(&self, budget: Duration) -> Result<Departure, ReplError> {
        let deadline = Instant::now() + budget;
        let mut leaving = seam::lock(&self.leaving);
        leaving.extend(
            self.registry
                .iter()
                .filter(|entry| {
                    let replicas = &entry.assignment.replicas;
                    replicas.len() > 1 && replicas.contains(&self.local_node_id)
                })
                .map(|entry| entry.key().clone()),
        );
        let mut staying: BTreeMap<PartitionKey, String> = leaving
            .iter()
            .map(|key| (key.clone(), "there was no time left".to_string()))
            .collect();
        let all = staying.len();
        let mut moved_at = Instant::now();
        loop {
            staying.retain(|key, why| {
                if Instant::now() >= deadline {
                    return true;
                }
                let (stays, moved) = match self.leave_step(key, deadline) {
                    Step::Left => (None, true),
                    Step::Moved(reason) => (Some(reason), true),
                    Step::Waits(reason) => (Some(reason), false),
                };
                if moved {
                    moved_at = Instant::now();
                }
                match stays {
                    Some(reason) => *why = reason,
                    None => return false,
                }
                true
            });
            if staying.is_empty()
                || Instant::now() >= deadline
                || moved_at.elapsed() >= LEAVE_PATIENCE
            {
                break;
            }
            seam::sleep(LEAVE_RETRY);
        }
        let until = deadline.max(Instant::now() + ROWS_KNOWN_PATIENCE);
        let mut rows = leaving.clone();
        rows.extend(self.out_by_its_agreement()?);
        if let Some((_, topic, partition)) = self.needed_for(rows, until)? {
            return Err(ReplError::ReplicaAddUnconfirmed { topic, partition });
        }
        leaving.clear();
        let left = (all - staying.len()) as u32;
        let kept: Vec<KeptCopy> = staying
            .into_iter()
            .map(|((org_id, topic, partition), reason)| KeptCopy {
                org_id,
                topic,
                partition,
                reason,
            })
            .collect();
        for copy in &kept {
            tracing::warn!(
                org_id = %copy.org_id, topic = %copy.topic, partition = copy.partition,
                reason = %copy.reason,
                "replication: this node's copy stays in the replica set it was to leave"
            );
        }
        Ok(Departure { left, kept })
    }

    /// The partitions this node is out of by a change it agreed to itself, and
    /// whose row is still the newest it knows. It may have published that row
    /// and stopped before anyone else had it, and the registry knows nothing of
    /// a partition this node holds no copy of, so a restart would let it go
    /// without asking. A later row is one the copies of the new set made: they
    /// go by the change, and this node may have left them long ago.
    fn out_by_its_agreement(&self) -> Result<Vec<PartitionKey>, ReplError> {
        let mut rows = self.assignments.list_for_instance(&self.instance_id)?;
        rows.retain(|row| {
            !row.replicas.contains(&self.local_node_id)
                && match self.follower_factory.load_set_change(row) {
                    Ok(None) => false,
                    Ok(Some(record)) if record.is_empty() => false,
                    Ok(Some(record)) => SetChange::decode(&record).map_or(true, |change| {
                        change.row.topic_generation == row.topic_generation
                            && change.epoch() == row.leader_epoch
                    }),
                    // It agreed to something, and may have been the one.
                    Err(_) => true,
                }
        });
        Ok(rows.iter().map(key_of).collect())
    }

    /// Whether this copy agreed to a change of its set whose row has not
    /// arrived.
    fn agreed_to_leave(&self, key: &PartitionKey) -> bool {
        self.registry
            .get(key)
            .is_some_and(|entry| entry.left_below().is_some())
    }

    /// Waits until no change of the sets of `keys` needs this node: none it
    /// agreed to is open, and the copies it leaves know the newest row it has.
    /// Returns a partition that still needs it at `until`.
    fn needed_for(
        &self,
        mut keys: BTreeSet<PartitionKey>,
        until: Instant,
    ) -> Result<Option<PartitionKey>, ReplError> {
        let manager = self
            .me
            .upgrade()
            .ok_or_else(|| ReplError::Internal("replication is stopping".to_string()))?;
        loop {
            let ask = |key: PartitionKey| -> Option<BoxFuture<'static, Option<PartitionKey>>> {
                let row = self.current_row(&key)?;
                let manager = Arc::clone(&manager);
                Some(Box::pin(async move {
                    let known = manager.copies_know(&key, &row).await;
                    (!known || manager.agreed_to_leave(&key)).then_some(key)
                }))
            };
            let asked: Vec<_> = keys.into_iter().filter_map(ask).collect();
            let answers = futures::stream::iter(asked).buffered(ROWS_ASKED_AT_ONCE);
            keys = self
                .wait_for(answers.collect::<Vec<_>>())?
                .into_iter()
                .flatten()
                .collect();
            if keys.is_empty() || Instant::now() >= until {
                return Ok(keys.pop_first());
            }
            seam::sleep(LEAVE_RETRY);
        }
    }

    /// Whether the other copies of `row` can do without this node telling them
    /// of it. Taken out of the set, this node hears from a majority of them
    /// that their own ledgers hold the row or a later one: whichever of them go
    /// on, one knows it, and still does after they all restarted. A copy that
    /// only runs it does not count: what it has in memory may be all there is
    /// once this node's ledger is gone. Still in the set, it goes although they
    /// are down, and waits only for a copy that answers from an earlier row.
    pub(super) async fn copies_know(&self, key: &PartitionKey, row: &PartitionAssignment) -> bool {
        let others: Vec<&String> = row
            .replicas
            .iter()
            .filter(|node| **node != self.local_node_id)
            .collect();
        if others.is_empty() {
            return true;
        }
        let enough = election::min_isr_required(others.len());
        let mut asked: FuturesUnordered<_> = others
            .iter()
            .map(|peer| self.send_probe(key, peer))
            .collect();
        let (mut know, mut behind) = (0, false);
        while let Some(reply) = asked.next().await {
            let in_ledger = |reply: ReplLeoReply| reply.ledger_epoch.unwrap_or(reply.leader_epoch);
            // Epoch 0: the node serves no copy of the partition.
            match reply.map_or(0, in_ledger) {
                0 => {}
                epoch if epoch < row.leader_epoch => behind = true,
                _ => know += 1,
            }
            if know >= enough {
                return true;
            }
        }
        !behind && row.replicas.contains(&self.local_node_id)
    }

    fn leave_step(&self, key: &PartitionKey, deadline: Instant) -> Step {
        let Some(row) = self
            .current_row(key)
            .filter(|row| row.replicas.contains(&self.local_node_id))
        else {
            return Step::Left;
        };
        if self.agreed_to_leave(key) {
            return Step::Waits("its copies are still settling a change of their set".to_string());
        }
        if row.replicas.len() == 1 {
            return Step::Waits("no other node holds a copy".to_string());
        }
        if row.leader_node_id == self.local_node_id {
            let in_sync = self
                .registry
                .get(key)
                .and_then(|entry| entry.leader.as_ref().map(|handle| handle.isr()))
                .unwrap_or_default();
            let Some(target) = row
                .replicas
                .iter()
                .find(|node| **node != self.local_node_id && in_sync.contains(node))
            else {
                return Step::Waits("this node leads it and no other copy is in sync".to_string());
            };
            return match self.transfer_leader_here(
                key,
                target,
                false,
                &[],
                PreferredLeader::Keep,
                None,
                Some(deadline),
            ) {
                Ok(_) => Step::Moved(format!(
                    "handed over to node '{target}', which had not taken this copy out yet"
                )),
                Err(e) => Step::Waits(format!("it could not be handed over: {e}")),
            };
        }
        if row.leader_node_id.is_empty() {
            return Step::Waits("it has no leader now".to_string());
        }
        match self.ask_to_be_taken_out(key, &row.leader_node_id, deadline) {
            Ok(()) => Step::Moved("the row without this copy had not arrived".to_string()),
            Err(reason) => Step::Waits(reason),
        }
    }

    /// Asks `leader` to take this node's copy of `key` out of the set.
    fn ask_to_be_taken_out(
        &self,
        key: &PartitionKey,
        leader: &str,
        deadline: Instant,
    ) -> Result<(), String> {
        let request = ReplFrame::RemoveCopy(RemoveCopy {
            instance_id: self.instance_id.clone(),
            environment: self.local_env,
            org_id: key.0.clone(),
            topic: key.1.clone(),
            partition: key.2,
        });
        let within = REMOVE_COPY_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
        let reachable = || self.peer_reachable(leader);
        let reply = self
            .forward_request(
                leader,
                frames::BUS_FEATURE_SET_CHANGE,
                request,
                within,
                &reachable,
                |frame| match frame {
                    ReplFrame::TransferForwardReply(reply) => Ok(reply),
                    other => Err(crate::bus::replication::leader::frame_kind_name(&other)),
                },
            )
            .map_err(|e| match e {
                ForwardUnavailable::PeerCannotForward(node) => format!(
                    "node '{node}' leads it and runs a version that cannot take a copy out; \
                     upgrade it first"
                ),
                other => format!("its leader, node '{leader}', did not answer: {other}"),
            })?;
        match reply.error {
            None => Ok(()),
            Some(error) => Err(error.message),
        }
    }

    /// Answers one inbound `RemoveCopy`: `remote_node_id` is leaving and asks
    /// the leader of a partition to go on without its copy. It names no other
    /// node, so a peer can take out only itself.
    ///
    /// `pub(crate)`: `replication::router` calls it for a frame it has matched
    /// to this manager's instance.
    pub(crate) async fn accept_remove_copy(
        &self,
        remote_node_id: &str,
        request: RemoveCopy,
        mut send: BusSend,
    ) {
        let reply = self.answer_remove_copy(remote_node_id, request).await;
        let _ = frames::write_frame(&mut send, &ReplFrame::TransferForwardReply(reply)).await;
        let _ = send.shutdown().await;
    }

    async fn answer_remove_copy(
        &self,
        remote_node_id: &str,
        request: RemoveCopy,
    ) -> TransferForwardReply {
        if request.instance_id != self.instance_id || self.shutdown.is_cancelled() {
            return transfer_refusal("unknown_instance");
        }
        if request.environment != self.local_env {
            return transfer_refusal("environment_mismatch");
        }
        let Some(me) = self.me.upgrade() else {
            return transfer_refusal("unknown_instance");
        };
        let key: PartitionKey = (request.org_id, request.topic, request.partition);
        let node_id = remote_node_id.to_string();
        let asked = (key.clone(), node_id.clone());
        match seam::spawn_blocking(move || me.remove_copy(&asked.0, &asked.1)).await {
            Ok(Ok(epoch)) => TransferForwardReply {
                leader_epoch: Some(epoch),
                error: None,
            },
            Ok(Err(e)) => {
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2, node_id = %node_id,
                    error = %e,
                    "replication: a node that is leaving could not be taken out of the replica \
                     set; its copy stays"
                );
                TransferForwardReply {
                    leader_epoch: None,
                    error: Some(repl_error_to_wire(&e)),
                }
            }
            Err(e) => {
                tracing::error!(
                    node_id = %node_id, error = %e,
                    "replication: taking a copy out of a replica set failed"
                );
                transfer_refusal("handler_failed")
            }
        }
    }

    /// Runs the partition this node leads without the copy of `node_id`.
    /// Returns the epoch of the row without it.
    fn remove_copy(&self, key: &PartitionKey, node_id: &str) -> Result<u32, ReplError> {
        let _serial = seam::lock(&self.reconfiguring);
        let assignment = self
            .current_row(key)
            .ok_or_else(|| ReplError::NoAssignment {
                topic: key.1.clone(),
                partition: key.2,
            })?;
        // Asked again: the answer to the first request was lost.
        if !assignment.replicas.iter().any(|held| held == node_id) {
            return Ok(assignment.leader_epoch);
        }
        if assignment.leader_node_id != self.local_node_id || node_id == self.local_node_id {
            return Err(ReplError::NotPartitionLeader {
                topic: key.1.clone(),
                partition: key.2,
                leader: assignment.leader_node_id.clone(),
                leader_epoch: assignment.leader_epoch,
            });
        }
        let mut next = assignment.replicas.clone();
        next.retain(|held| held != node_id);
        let copies = next.len();
        let epoch = self.change_copies(key, assignment, next)?;
        self.isr_shrink_total.fetch_add(1, Ordering::Relaxed);
        self.audit
            .copy_removed(&key.0, &key.1, key.2, node_id, epoch, copies);
        Ok(epoch)
    }
}
