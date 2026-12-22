// =============================================================================
// File: bus/replication/commit_forward.rs - the commit of a manual read, and
//       its forwarding to the leaders of the partitions
// =============================================================================
//
// A REST read made with `ReadCommit::Manual` (`consume_forward.rs`) commits
// nothing. The caller reads, processes, and then commits the NEXT offset of
// every partition it processed (`BusService::commit_offsets`). The group's
// committed offset is the only position: every read starts from it, so a
// commit that never arrives, or a reply that is lost, leaves the records to be
// read again (at-least-once; duplicates are possible, also after a failover
// that loses the last, not yet replicated, commits).
//
// A commit is IDEMPOTENT. An offset at or below the group's committed one
// changes nothing and is not an error; one past what a consumer can read (the
// partition's high watermark) is refused: retryably (`PartitionUnavailable`,
// 503) while it lies inside the log but is not yet readable, with
// `InvalidArgument` (400) past the log's end; a paused group is refused. The reply
// names the offsets the group stands at afterwards, so a client sees when a
// commit changed nothing. Because of that a caller may retry any commit that
// ended in `NotLeader` or `ForwardOutcomeUnknown` with the same offsets.
//
// Commits are leader-only, like reads. The offsets are grouped by the leader of
// their partition: this node commits its own, and every other leader gets one
// `CommitForward` (same pooled connections, same `bus_features` gating as the
// other forwarded requests, the ORIGINAL actor authorized again on the leader,
// never forwarded onward). A leader that does not advertise
// `BUS_FEATURE_COMMIT_FORWARD` is never asked: the commit answers `NotLeader`
// (retryable, nothing committed there), which is also what a manual read does
// toward such a leader, so a cluster in the middle of an upgrade answers 503
// until every node has the new build.
//
// When the partitions of a topic have several leaders, the legs run one after
// the other and a failing leg ends the call with its error; the legs that
// already ran stay committed, and repeating the same commit is safe.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::auth::actor::ActorKind;
use crate::bus::groups::CommitMode;
use crate::bus::replication::forward::{
    error_from_wire, error_to_wire, route, ForwardUnavailable, Route, CODE_FORWARD_REFUSED,
};
use crate::bus::replication::frames::{
    CommitForward, CommitForwardReply, ForwardError, ForwardOffset,
};
use crate::bus::{
    BusCallContext, BusService, BusServiceError, ConsumerConfig, ReplicationCoordinator,
    TopicPartition,
};

/// At most this many `(partition, offset)` pairs in one commit.
pub const MAX_COMMIT_OFFSETS: usize = 1024;

/// How long a commit waits for the leader's answer: dialing, authorization,
/// open and the fsynced write.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(10);

/// A refusal made by the forwarding layer (`CODE_FORWARD_REFUSED`).
pub(crate) fn refusal(reason: &str) -> CommitForwardReply {
    CommitForwardReply {
        committed: None,
        error: Some(ForwardError {
            code: CODE_FORWARD_REFUSED.to_string(),
            message: format!("forward refused: {reason}"),
            texts: vec![reason.to_string()],
            ..ForwardError::default()
        }),
    }
}

/// What a commit applied and, when it stopped early, why. Legs are applied
/// one leader at a time, so `committed` can be non-empty next to an `error`.
#[derive(Debug)]
pub struct CommitOutcome {
    pub committed: Vec<(u32, u64)>,
    pub error: Option<BusServiceError>,
}

/// The partitions one node leads out of those a commit names.
struct CommitLeg {
    leader: Option<String>,
    epoch: u32,
    offsets: Vec<(u32, u64)>,
}

impl BusService {
    /// Commits `offsets` (`(partition, next offset to read)`) for `group` on
    /// `topic`, on whichever node leads each partition, and returns the
    /// offset the group stands at afterwards on every partition named,
    /// ordered by partition. See the module doc for what is tolerated and
    /// what is refused. Blocking, like `consume_once_with`.
    pub fn commit_offsets(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
        offsets: &[(u32, u64)],
    ) -> Result<Vec<(u32, u64)>, BusServiceError> {
        let outcome = self.commit_offsets_progress(ctx, group, topic, offsets);
        match outcome.error {
            None => Ok(outcome.committed),
            Some(e) => Err(e),
        }
    }

    /// `commit_offsets` that also reports what was applied before a failure.
    /// A topic whose partitions have several leaders is committed one leader
    /// at a time, so a failing leg (503, 504, a refusal) leaves the legs
    /// before it applied: `committed` then names those partitions and
    /// `error` the failure. Repeating the same commit is safe either way.
    /// The audit row of a user caller carries the partitions actually
    /// committed.
    pub fn commit_offsets_progress(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
        offsets: &[(u32, u64)],
    ) -> CommitOutcome {
        let mut committed: BTreeMap<u32, u64> = BTreeMap::new();
        let error = self
            .commit_legs_in_turn(ctx, group, topic, offsets, &mut committed)
            .err();
        // A general key's call is recorded by the REST layer's key audit.
        if ctx.actor_kind == ActorKind::User && !committed.is_empty() {
            self.audit_windowed(
                ctx,
                "bus.consume.commit",
                Some(topic),
                Some(&format!(
                    "group={group} partitions={} complete={}",
                    committed.len(),
                    error.is_none()
                )),
            );
        }
        CommitOutcome {
            committed: committed.into_iter().collect(),
            error,
        }
    }

    fn commit_legs_in_turn(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
        offsets: &[(u32, u64)],
        committed: &mut BTreeMap<u32, u64>,
    ) -> Result<(), BusServiceError> {
        if offsets.is_empty() || offsets.len() > MAX_COMMIT_OFFSETS {
            return Err(BusServiceError::InvalidArgument(format!(
                "a commit names 1..={MAX_COMMIT_OFFSETS} partitions"
            )));
        }
        let mut distinct: Vec<u32> = offsets.iter().map(|(p, _)| *p).collect();
        distinct.sort_unstable();
        if distinct.windows(2).any(|w| w[0] == w[1]) {
            return Err(BusServiceError::InvalidArgument(
                "a partition is named more than once in a commit".to_string(),
            ));
        }
        // The refusals a read makes first, so a caller who may not read the
        // topic learns nothing about it and no leader is asked for it.
        if let Err(e) = self.check_consume_access(ctx, topic, group) {
            if matches!(e, BusServiceError::PermissionDenied { .. }) {
                self.audit_windowed(
                    ctx,
                    "bus.consume.denied",
                    Some(topic),
                    Some(&format!("group={group} action=commit")),
                );
            }
            return Err(e);
        }
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        // Before any leader is looked for: the leader's refusal of this node's
        // environment would read as `NotLeader`, which a client retries.
        self.check_environment(&cfg)?;
        if let Some((bad, _)) = offsets.iter().find(|(p, _)| *p >= cfg.partitions) {
            return Err(BusServiceError::InvalidArgument(format!(
                "partition {bad} is out of range for topic {topic}"
            )));
        }
        let legs = self.commit_legs(ctx, topic, offsets)?;
        for leg in legs {
            let done = match leg.leader.clone() {
                None => self.commit_here(ctx, group, topic, &leg.offsets)?,
                Some(leader) => {
                    let coordinator =
                        self.replication()
                            .ok_or_else(|| BusServiceError::NotLeader {
                                leader_node_id: Some(leader.clone()),
                                leader_epoch: leg.epoch,
                            })?;
                    self.forward_commit_leg(&coordinator, ctx, group, topic, &cfg, leg, &leader)?
                }
            };
            committed.extend(done);
        }
        Ok(())
    }

    /// Groups `offsets` by the node that leads their partition, this node's
    /// own first. A partition with no known leader refuses the whole commit
    /// (`NotLeader`, retryable) before anything is written.
    fn commit_legs(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        offsets: &[(u32, u64)],
    ) -> Result<Vec<CommitLeg>, BusServiceError> {
        let Some(coordinator) = self.replication() else {
            return Ok(vec![CommitLeg {
                leader: None,
                epoch: 0,
                offsets: offsets.to_vec(),
            }]);
        };
        let local_node = coordinator.local_node_id();
        let mut here: Vec<(u32, u64)> = Vec::new();
        let mut remote: Vec<CommitLeg> = Vec::new();
        for &(partition, offset) in offsets {
            match route(&coordinator, &local_node, &ctx.org_id, topic, partition) {
                Route::Here => here.push((partition, offset)),
                Route::Remote { leader, epoch } => {
                    match remote
                        .iter_mut()
                        .find(|leg| leg.leader.as_deref() == Some(&leader))
                    {
                        Some(leg) => leg.offsets.push((partition, offset)),
                        None => remote.push(CommitLeg {
                            leader: Some(leader),
                            epoch,
                            offsets: vec![(partition, offset)],
                        }),
                    }
                }
                Route::Unknown => {
                    return Err(BusServiceError::NotLeader {
                        leader_node_id: None,
                        leader_epoch: 0,
                    })
                }
            }
        }
        let mut legs = Vec::with_capacity(remote.len() + 1);
        if !here.is_empty() {
            legs.push(CommitLeg {
                leader: None,
                epoch: 0,
                offsets: here,
            });
        }
        legs.extend(remote);
        Ok(legs)
    }

    /// The commit of the partitions this node leads: opens a consumer on
    /// exactly those (leadership is required of them alone) and commits.
    fn commit_here(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
        offsets: &[(u32, u64)],
    ) -> Result<Vec<(u32, u64)>, BusServiceError> {
        let partitions: Vec<u32> = offsets.iter().map(|(p, _)| *p).collect();
        let handle = self.open_consumer_scoped(
            ctx,
            group,
            &[topic.to_string()],
            ConsumerConfig {
                commit_mode: CommitMode::Explicit,
            },
            Some(&partitions),
        )?;
        let wanted: Vec<(TopicPartition, u64)> = offsets
            .iter()
            .map(|&(partition, offset)| {
                (
                    TopicPartition {
                        topic: topic.to_string(),
                        partition,
                    },
                    offset,
                )
            })
            .collect();
        Ok(handle
            .commit_idempotent(&wanted)?
            .into_iter()
            .map(|(tp, offset)| (tp.partition, offset))
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    fn forward_commit_leg(
        &self,
        coordinator: &Arc<dyn ReplicationCoordinator>,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
        cfg: &crate::bus::topics::TopicConfig,
        leg: CommitLeg,
        leader: &str,
    ) -> Result<Vec<(u32, u64)>, BusServiceError> {
        let fallback = BusServiceError::NotLeader {
            leader_node_id: Some(leader.to_string()),
            leader_epoch: leg.epoch,
        };
        let request = CommitForward {
            instance_id: ctx.instance_id.as_str().to_string(),
            environment: self.cached_environment(),
            org_id: ctx.org_id.clone(),
            topic: topic.to_string(),
            group: group.to_string(),
            actor: ctx.actor.clone(),
            actor_kind: ctx.actor_kind.as_str().to_string(),
            correlation_id: ctx.correlation_id.clone(),
            origin: ctx.origin.clone(),
            topic_generation: cfg.generation,
            partitions: cfg.partitions,
            offsets: leg
                .offsets
                .iter()
                .map(|&(partition, offset)| ForwardOffset { partition, offset })
                .collect(),
        };
        let still_led_by_target = || coordinator.node_reachable(leader);
        let reply =
            match coordinator.forward_commit(leader, request, COMMIT_TIMEOUT, &still_led_by_target)
            {
                Ok(reply) => reply,
                Err(ForwardUnavailable::OutcomeUnknown { node, reason }) => {
                    tracing::warn!(
                        leader = %node, topic, %reason,
                        "bus commit: a forwarded commit got no answer; its outcome is unknown"
                    );
                    return Err(BusServiceError::ForwardOutcomeUnknown {
                        leader_node_id: leader.to_string(),
                    });
                }
                Err(e) => {
                    tracing::debug!(
                        leader, topic, error = %e,
                        "bus commit: forwarding unavailable, answering NotLeader"
                    );
                    return Err(fallback);
                }
            };
        match (reply.committed, reply.error) {
            (Some(done), None) => Ok(done.into_iter().map(|o| (o.partition, o.offset)).collect()),
            (_, Some(error)) if error.code == CODE_FORWARD_REFUSED => {
                tracing::warn!(
                    leader, topic, reason = ?error.texts.first(),
                    "bus commit: the leader refused a forwarded commit, answering NotLeader"
                );
                Err(fallback)
            }
            (_, Some(error)) => Err(error_from_wire(error)),
            (None, None) => {
                tracing::warn!(
                    leader,
                    topic,
                    "bus commit: the leader's reply carries neither offsets nor an error"
                );
                Err(fallback)
            }
        }
    }

    /// The leader's half of `forward_commit_leg`: authorizes the original
    /// actor and commits on this node's own partitions, never forwarding.
    pub(in crate::bus) fn run_forwarded_commit(
        &self,
        from: &str,
        request: CommitForward,
    ) -> CommitForwardReply {
        match self.forwarded_commit(from, request) {
            Ok(done) => CommitForwardReply {
                committed: Some(
                    done.into_iter()
                        .map(|(partition, offset)| ForwardOffset { partition, offset })
                        .collect(),
                ),
                error: None,
            },
            Err(e) => CommitForwardReply {
                committed: None,
                error: Some(error_to_wire(&e)),
            },
        }
    }

    fn forwarded_commit(
        &self,
        from: &str,
        request: CommitForward,
    ) -> Result<Vec<(u32, u64)>, BusServiceError> {
        if request.offsets.is_empty() || request.offsets.len() > MAX_COMMIT_OFFSETS {
            return Err(BusServiceError::InvalidArgument(format!(
                "a commit names 1..={MAX_COMMIT_OFFSETS} partitions"
            )));
        }
        let mut distinct: Vec<u32> = request.offsets.iter().map(|o| o.partition).collect();
        distinct.sort_unstable();
        if distinct.windows(2).any(|w| w[0] == w[1]) {
            return Err(BusServiceError::InvalidArgument(
                "a partition is named more than once in a commit".to_string(),
            ));
        }
        let ctx = self.authorize_forwarded_read(
            from,
            &request.instance_id,
            request.org_id,
            request.actor,
            &request.actor_kind,
            request.correlation_id,
            request.origin,
            &request.topic,
            &request.group,
        )?;
        self.forwarded_topic_config(
            &ctx.org_id,
            &request.topic,
            request.topic_generation,
            request.partitions,
        )?;
        let offsets: Vec<(u32, u64)> = request
            .offsets
            .iter()
            .map(|o| (o.partition, o.offset))
            .collect();
        self.commit_here(&ctx, &request.group, &request.topic, &offsets)
    }
}
