// =============================================================================
// File: bus/replication/stats_forward.rs - the statistics of a node, asked for
//       over the mesh (TB-05 S3)
// =============================================================================
//
// A console node that shows the statistics of an instance asks every node of it
// (`metrics::traffic::cluster`). The question travels as one `StatsQuery` frame
// on a fresh stream, the answer as one `StatsQueryReply`, over the same pooled
// connections and the same `bus_features` gating as the other forwarded
// requests (`BUS_FEATURE_STATS_QUERY`). The frame carries the CBOR of the
// statistics' own request and reply, which this layer does not read.
//
// The question only reads: nothing of it is written, replicated or audited as a
// change, and a node that gets it never forwards it further. Who may ask is the
// console's own permission check; the mesh itself only lets trusted nodes open a
// stream. A node without the bit is not asked (it is named in `nodes_missing`
// with the reason `unsupported`, the same way an old build is for any other
// forwarded request), and a node that is not a member of the instance is left
// out altogether.
//
// A node that refuses a question of another version than its own
// (`cluster::answer`: `request_version`) names its version in the refusal
// (TB-08 #11), so the console can say which node needs an update. It travels
// in `ForwardError::numbers`, a field every build that has this frame already
// reads with `#[serde(default)]` (TB-04, before the statistics frame came):
// an older console ignores it and says "refused" as before, and the refusal
// of an older node has no number, which a newer console reads the same way.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::bus::bridge::status::BridgeSnapshot;
use crate::bus::replication::forward::{ForwardUnavailable, CODE_FORWARD_REFUSED};
use crate::bus::replication::frames::{
    ForwardError, StatsQueryForward, StatsQueryReply, BUS_FEATURE_STATS_QUERY,
};
use crate::bus::{BusService, NodeForwarding, ReplicationCoordinator};
use crate::metrics::traffic::cluster::{
    self, LocalStats, NodeMissing, PeerFailure, PeerLink, PeerTarget,
};
use crate::metrics::traffic::query::HistoryBounds;
use crate::metrics::traffic::status::ShipState;
use crate::metrics::traffic::{
    service as traffic_service, TrafficQuery, TrafficResult, TrafficSettings,
};
use tokio_util::sync::CancellationToken;

/// A refusal made by the forwarding layer (`CODE_FORWARD_REFUSED`).
pub(crate) fn refusal(reason: &str) -> StatsQueryReply {
    StatsQueryReply {
        reply: None,
        error: Some(ForwardError {
            code: CODE_FORWARD_REFUSED.to_string(),
            message: format!("forward refused: {reason}"),
            texts: vec![reason.to_string()],
            ..ForwardError::default()
        }),
    }
}

/// The reason of a refusal of a question of another version, which names the
/// version of this node in `numbers`.
const REQUEST_VERSION: &str = "request_version";

/// [`refusal`] of the statistics' own answer: one of a question of another
/// version names the version this node speaks ([`cluster::WIRE_VERSION`]).
fn stats_refusal(reason: &str) -> StatsQueryReply {
    let mut reply = refusal(reason);
    if reason == REQUEST_VERSION {
        if let Some(error) = reply.error.as_mut() {
            error.numbers = vec![u64::from(cluster::WIRE_VERSION)];
        }
    }
    reply
}

/// What a refusal of a peer says: the version the peer speaks when it refused
/// the question for being of another, the reason it gave otherwise.
fn refused(error: Option<ForwardError>) -> PeerFailure {
    let Some(error) = error else {
        return PeerFailure::Refused("refused".to_string());
    };
    let reason = error.texts.into_iter().next();
    match error.numbers.first().map(|n| u32::try_from(*n)) {
        Some(Ok(version)) if reason.as_deref() == Some(REQUEST_VERSION) => {
            PeerFailure::RefusedVersion(version)
        }
        _ => PeerFailure::Refused(reason.unwrap_or_else(|| "refused".to_string())),
    }
}

/// How long a node that has not been heard from is given to say what it accepts
/// when the peers of a query are chosen.
const PROBE_WITHIN: Duration = Duration::from_secs(1);

/// How long the bridge status waits for a node's live snapshots.
const STATUS_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the answers of the other nodes about their bridges are reused: the
/// status is read by several requests of one screen, again and again.
const STATUS_FRESH: Duration = Duration::from_secs(2);

/// The live snapshots of the bridges of the other nodes, and the nodes that did
/// not give theirs.
#[derive(Debug, Clone, Default)]
pub struct PeerBridges {
    pub snapshots: Vec<BridgeSnapshot>,
    pub missing: Vec<NodeMissing>,
}

/// Per org; the inner lock makes one reader ask the nodes while the others wait
/// for its answer.
pub(crate) type PeerBridgeCache =
    parking_lot::Mutex<HashMap<String, Arc<parking_lot::Mutex<Option<(Instant, PeerBridges)>>>>>;

/// This node's statistics, as the cluster query sees them: the file and the
/// recorder of the process, the rates of the instance, the bridges its
/// supervisor runs.
pub struct ProcessStats {
    instance_id: String,
    node_id: String,
}

impl ProcessStats {
    pub fn new(instance_id: &str, node_id: &str) -> Self {
        Self {
            instance_id: instance_id.to_string(),
            node_id: node_id.to_string(),
        }
    }
}

impl LocalStats for ProcessStats {
    fn node_id(&self) -> String {
        self.node_id.clone()
    }

    fn settings(&self) -> TrafficSettings {
        traffic_service::store()
            .map(|store| store.settings())
            .unwrap_or_default()
    }

    fn traffic(
        &self,
        query: &TrafficQuery,
        unshipped: bool,
    ) -> Result<(TrafficResult, Option<HistoryBounds>), String> {
        let store = traffic_service::store().ok_or_else(|| "stats_not_running".to_string())?;
        // A question is about the instance it was sent for, whatever its filter
        // says: the console checked the caller's right on that instance only.
        let mut query = query.clone();
        query.filter.instance_id = Some(self.instance_id.clone());
        let result = if unshipped {
            store
                .query_unshipped(&query)
                .map(|(result, bounds)| (result, Some(bounds)))
        } else {
            store.query(&query).map(|result| (result, None))
        };
        result.map_err(|e| {
            tracing::warn!(error = %e, "traffic statistics: the node file could not be read");
            "query_failed".to_string()
        })
    }

    fn publish_rates(&self, org_id: &str, topic: &str) -> (u64, u64) {
        crate::metrics::traffic::recorder().publish_rates(
            &self.instance_id,
            org_id,
            topic,
            crate::bus::now_ms(),
        )
    }

    fn bridges(&self, org_id: &str) -> Vec<BridgeSnapshot> {
        crate::bus::bridge::supervisor::local_snapshots(&self.instance_id)
            .into_iter()
            .filter(|(org, _)| org == org_id)
            .map(|(_, snapshot)| snapshot)
            .collect()
    }

    fn ship_state(&self) -> ShipState {
        traffic_service::ship_state()
    }
}

/// Reaches the nodes of an instance through the replication coordinator.
struct MeshLink {
    coordinator: Arc<dyn ReplicationCoordinator>,
    instance_id: String,
    environment: tentaflow_protocol::environment::NodeEnvironment,
}

impl PeerLink for MeshLink {
    fn ask(
        &self,
        node: &str,
        request: &[u8],
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, PeerFailure> {
        let frame = StatsQueryForward {
            instance_id: self.instance_id.clone(),
            environment: self.environment.clone(),
            request: serde_bytes::ByteBuf::from(request.to_vec()),
        };
        // Polled while the answer is awaited: a question nobody waits for any
        // more stops there instead of holding its thread up to `timeout`.
        let still_valid = || !cancel.is_cancelled() && self.coordinator.node_reachable(node);
        match self
            .coordinator
            .forward_stats_query(node, frame, timeout, &still_valid)
        {
            Ok(StatsQueryReply {
                reply: Some(reply), ..
            }) => Ok(reply.into_vec()),
            Ok(StatsQueryReply { error, .. }) => Err(refused(error)),
            Err(ForwardUnavailable::Unsupported | ForwardUnavailable::PeerCannotForward(_)) => {
                Err(PeerFailure::Unsupported)
            }
            Err(ForwardUnavailable::NotSent { reason, .. }) => {
                Err(PeerFailure::Unreachable(reason))
            }
            Err(ForwardUnavailable::OutcomeUnknown { reason, .. }) => {
                Err(PeerFailure::NoAnswer(reason))
            }
        }
    }
}

/// The link of a node with no mesh: it has no peers to ask.
struct NoMesh;

impl PeerLink for NoMesh {
    fn ask(
        &self,
        _node: &str,
        _request: &[u8],
        _timeout: Duration,
        _cancel: &CancellationToken,
    ) -> Result<Vec<u8>, PeerFailure> {
        Err(PeerFailure::Unsupported)
    }
}

impl BusService {
    /// The peer's half of a statistics query: answers from this node's own data.
    pub(in crate::bus) fn run_forwarded_stats_query(
        &self,
        from: &str,
        request: StatsQueryForward,
    ) -> StatsQueryReply {
        if request.instance_id != self.instance_id() {
            return refusal("unknown_instance");
        }
        let node_id = self
            .replication()
            .map(|c| c.local_node_id())
            .unwrap_or_default();
        let local = ProcessStats::new(self.instance_id(), &node_id);
        match cluster::answer(&local, &request.request) {
            Ok(reply) => StatsQueryReply {
                reply: Some(serde_bytes::ByteBuf::from(reply)),
                error: None,
            },
            Err(reason) => {
                tracing::debug!(
                    asked_by = from,
                    reason,
                    "traffic statistics: a peer's question was refused"
                );
                stats_refusal(reason)
            }
        }
    }

    /// What the other nodes of the instance say about their bridges now, asked
    /// of each node instead of read from `__bus.bridge-status` (a topic with
    /// replication factor 1, gone with the node that leads it). The nodes that
    /// did not answer are named; the caller keeps what the topic last held for
    /// them. Answers are reused for [`STATUS_FRESH`]. Blocking.
    pub fn peer_bridge_snapshots(&self, db: &crate::db::DbPool, org_id: &str) -> PeerBridges {
        let Some(link) = self.stats_link() else {
            return PeerBridges::default();
        };
        let slot = self
            .stats_peer_bridges
            .lock()
            .entry(org_id.to_string())
            .or_default()
            .clone();
        let mut held = slot.lock();
        if let Some((at, read)) = held.as_ref() {
            if at.elapsed() < STATUS_FRESH {
                return read.clone();
            }
        }
        let Ok(peers) = self.peers_supporting(db, org_id, BUS_FEATURE_STATS_QUERY) else {
            // Not an empty cluster: nobody knows which nodes were left out, so
            // the status is not the whole picture. Not kept for the next read.
            return PeerBridges {
                snapshots: Vec::new(),
                missing: vec![NodeMissing::new("", "membership_unknown")],
            };
        };
        let read = if peers.is_empty() {
            PeerBridges::default()
        } else {
            let (mut snapshots, missing) =
                cluster::bridges_blocking(&link, &peers, org_id, STATUS_TIMEOUT);
            snapshots.retain(|s| peers.iter().any(|p| p.node_id == s.node_id));
            for node in &missing {
                tracing::debug!(node = %node.node_id, reason = %node.reason, "bridge status: a node gave no live snapshot");
            }
            PeerBridges { snapshots, missing }
        };
        *held = Some((Instant::now(), read.clone()));
        read
    }

    /// Asks the nodes of this instance for their statistics and merges the
    /// answers (`metrics::traffic::cluster::run`): the one entry point of the
    /// console's statistics query. `Err` when the membership of the instance
    /// cannot be read.
    pub async fn stats_cluster_query(
        self: &Arc<Self>,
        db: crate::db::DbPool,
        query: cluster::ClusterQuery,
    ) -> Result<cluster::ClusterAnswer, &'static str> {
        let svc = Arc::clone(self);
        let org_id = query.org_id.clone();
        let peers = tokio::task::spawn_blocking(move || {
            svc.peers_supporting(&db, &org_id, BUS_FEATURE_STATS_QUERY)
        })
        .await
        .map_err(|_| "membership_unknown")??;
        let link: Arc<dyn PeerLink> = self.stats_link().unwrap_or_else(|| Arc::new(NoMesh));
        Ok(cluster::run(
            self.stats_local(),
            link,
            peers,
            traffic_service::history(),
            query,
            crate::bus::now_ms(),
        )
        .await)
    }

    /// Whether `node_id` is a member of this instance whose build advertises
    /// `feature` (a `BUS_FEATURE_*` bit). Blocking (it may probe). `false` on a
    /// node with no mesh, and for a node that did not answer the probe.
    pub fn node_supports(&self, node_id: &str, feature: u32) -> bool {
        let Some(coordinator) = self.replication() else {
            return false;
        };
        matches!(
            coordinator
                .node_feature_support(&[node_id.to_string()], PROBE_WITHIN, feature)
                .first(),
            Some(NodeForwarding::Capable)
        )
    }

    /// This node's statistics for a cluster query.
    pub fn stats_local(&self) -> Arc<dyn LocalStats> {
        let node_id = self
            .replication()
            .map(|c| c.local_node_id())
            .unwrap_or_default();
        Arc::new(ProcessStats::new(self.instance_id(), &node_id))
    }

    /// The way to the other nodes; `None` on a node with no mesh.
    pub fn stats_link(&self) -> Option<Arc<dyn PeerLink>> {
        let coordinator = self.replication()?;
        Some(Arc::new(MeshLink {
            coordinator,
            instance_id: self.instance_id().to_string(),
            environment: self.cached_environment(),
        }))
    }

    /// The other nodes of this instance, ready to be asked: trusted nodes,
    /// nodes of the replication snapshot and nodes named by an assignment, less
    /// this one and those that are no member. A node whose build lacks
    /// `feature` (a `BUS_FEATURE_*` bit: the statistics question, the journal
    /// browser), or that did not answer a probe, is listed with the reason.
    /// Blocking (it probes). `Err` when the membership cannot be read, which a
    /// caller reports as "nodes unknown" rather than as an empty cluster.
    pub fn peers_supporting(
        &self,
        db: &crate::db::DbPool,
        org_id: &str,
        feature: u32,
    ) -> Result<Vec<PeerTarget>, &'static str> {
        let Some(coordinator) = self.replication() else {
            return Ok(Vec::new());
        };
        let mut nodes: BTreeMap<String, ()> = BTreeMap::new();
        for node in crate::db::repository::list_trusted_nodes(db).map_err(|e| {
            tracing::warn!(error = %e, "traffic statistics: the trusted nodes cannot be listed");
            "membership_unknown"
        })? {
            nodes.insert(node.node_id, ());
        }
        for node in coordinator.snapshot(org_id, None).nodes {
            nodes.insert(node.node_id, ());
        }
        for assignment in coordinator.instance_assignments().map_err(|e| {
            tracing::warn!(error = %e, "traffic statistics: the instance assignments cannot be read");
            "membership_unknown"
        })? {
            for id in assignment
                .replicas
                .into_iter()
                .chain([assignment.leader_node_id])
            {
                nodes.insert(id, ());
            }
        }
        let local = coordinator.local_node_id();
        nodes.remove("");
        nodes.remove(&local);
        let ids: Vec<String> = nodes.into_keys().collect();
        let answers = coordinator.node_feature_support(&ids, PROBE_WITHIN, feature);
        Ok(ids
            .into_iter()
            .zip(answers)
            .filter_map(|(node_id, answer)| {
                let unavailable = match answer {
                    NodeForwarding::NotAMember => return None,
                    NodeForwarding::Capable => None,
                    NodeForwarding::Lacking => Some("unsupported".to_string()),
                    NodeForwarding::Unknown => Some("no_answer".to_string()),
                };
                Some(PeerTarget {
                    node_id,
                    unavailable,
                })
            })
            .collect())
    }
}
