// ===== File: metrics/traffic/cluster.rs - one question to every node of an instance, one merged answer =====
//
// PLAN-TB05-STATYSTYKI-DZIENNIK sections 3.5 and 3.18. A console node asks the
// nodes of the instance for their statistics and puts the answers together:
//
//   * traffic rows and series, merged with `TrafficResult::merge`; every node
//     gets the same `resolution_ms`, so the buckets line up;
//   * the publish rate of the topics asked for, added up (the rate is kept on
//     the node that leads a topic, so only the sum is the topic's rate);
//   * the live snapshots of the bridges each node runs (a node knows its own
//     bridges exactly; the `__bus.bridge-status` topic has replication factor 1
//     and goes away with the node that leads it);
//   * the state of each node's shipper.
//
// A node that cannot be asked, or does not answer within the limit, is named in
// `nodes_missing` with a reason; the answer is what the others gave. A node that
// is not a member of the instance is not "missing" - the caller leaves it out of
// `peers`.
//
// With `stats.storage = postgres` the nodes are asked first for what they have
// not shipped yet (`PeerTraffic::unshipped`), the minute in progress and how far
// the database has their rows (`HistoryBounds`, read together with those rows);
// then the database (`History`) is asked up to those bounds, so a bucket is
// counted once even while rows are being shipped. When the database cannot be
// asked, every node's file is asked instead and the answer says so
// (`HistorySource::SharedUnavailable`, or `SharedSlow` when it answers but not
// in time): the GUI shows that the data is from the nodes.
//
// The transport is `PeerLink` (the replication layer's `StatsQuery` frame in
// production, an in-memory map in a test); the node's own data is `LocalStats`.
// Both are traits so a test can run two nodes with two separate stores in one
// process.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::query::{plan, HistoryBounds, TrafficQuery, TrafficResult};
use super::settings::StatsStorage;
use super::status::ShipState;
use crate::bus::bridge::status::BridgeSnapshot;

/// Version of `PeerRequest` / `PeerReply`.
pub const WIRE_VERSION: u32 = 2;

/// How long one node gets to answer.
pub const PEER_TIMEOUT: Duration = Duration::from_secs(3);

/// At most this many topics in one request for rates.
pub const MAX_RATE_TOPICS: usize = 512;

// ---- what travels between the nodes ---------------------------------------

/// The traffic part of a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerTraffic {
    pub query: TrafficQuery,
    /// Only what this node's shipper has not moved to the shared database yet,
    /// plus the minute in progress (`StatsStore::query_unshipped`).
    #[serde(default)]
    pub unshipped: bool,
}

/// What a console asks of one node. The instance is the one the frame names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRequest {
    pub v: u32,
    pub org_id: String,
    #[serde(default)]
    pub traffic: Option<PeerTraffic>,
    /// Topics to report the publish rate of.
    #[serde(default)]
    pub rate_topics: Vec<String>,
    /// Report the live snapshots of the bridges this node runs.
    #[serde(default)]
    pub bridges: bool,
    /// Report the state of this node's shipper.
    #[serde(default)]
    pub ship: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TopicRate {
    pub topic: String,
    pub records_per_s: u64,
    pub bytes_per_s: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerReply {
    pub v: u32,
    pub node_id: String,
    #[serde(default)]
    pub traffic: Option<TrafficResult>,
    /// With `unshipped`: up to where the database holds this node's rows.
    #[serde(default)]
    pub bounds: Option<HistoryBounds>,
    /// A stable code when the traffic could not be answered
    /// (`stats_not_running`, `query_invalid`, ...).
    #[serde(default)]
    pub traffic_error: Option<String>,
    #[serde(default)]
    pub rates: Vec<TopicRate>,
    #[serde(default)]
    pub bridges: Vec<BridgeSnapshot>,
    #[serde(default)]
    pub ship: Option<ShipState>,
}

// ---- the node's own side ---------------------------------------------------

/// What one node knows about itself.
pub trait LocalStats: Send + Sync {
    fn node_id(&self) -> String;
    /// `(storage, minute retention in hours)`: the settings that decide where a
    /// range is answered from.
    fn settings(&self) -> (StatsStorage, u32);
    /// The node's statistics, with the history bounds when `unshipped`; `Err`
    /// carries a stable code.
    fn traffic(
        &self,
        query: &TrafficQuery,
        unshipped: bool,
    ) -> Result<(TrafficResult, Option<HistoryBounds>), String>;
    /// `(records per second, bytes per second)` this node's leader side saw
    /// published to `topic`.
    fn publish_rates(&self, org_id: &str, topic: &str) -> (u64, u64);
    fn bridges(&self, org_id: &str) -> Vec<BridgeSnapshot>;
    fn ship_state(&self) -> ShipState;
}

/// The answer of this node to a request, as a struct.
pub fn build_reply(local: &dyn LocalStats, request: &PeerRequest) -> PeerReply {
    let (traffic, bounds, traffic_error) = match &request.traffic {
        None => (None, None, None),
        Some(t) => match local.traffic(&t.query, t.unshipped) {
            Ok((result, bounds)) => (Some(result), bounds, None),
            Err(code) => (None, None, Some(code)),
        },
    };
    let rates = request
        .rate_topics
        .iter()
        .take(MAX_RATE_TOPICS)
        .map(|topic| {
            let (records_per_s, bytes_per_s) = local.publish_rates(&request.org_id, topic);
            TopicRate {
                topic: topic.clone(),
                records_per_s,
                bytes_per_s,
            }
        })
        .collect();
    PeerReply {
        v: WIRE_VERSION,
        node_id: local.node_id(),
        traffic,
        bounds,
        traffic_error,
        rates,
        bridges: if request.bridges {
            local.bridges(&request.org_id)
        } else {
            Vec::new()
        },
        ship: request.ship.then(|| local.ship_state()),
    }
}

/// Answers the CBOR of a `PeerRequest` with the CBOR of a `PeerReply`; the
/// peer's half of the exchange. `Err` is a stable reason for a refusal.
pub fn answer(local: &dyn LocalStats, request: &[u8]) -> Result<Vec<u8>, &'static str> {
    let request: PeerRequest =
        ciborium::de::from_reader(request).map_err(|_| "request_undecodable")?;
    if request.v != WIRE_VERSION {
        return Err("request_version");
    }
    let reply = build_reply(local, &request);
    let mut out = Vec::new();
    ciborium::ser::into_writer(&reply, &mut out).map_err(|_| "reply_unencodable")?;
    Ok(out)
}

// ---- the mesh ------------------------------------------------------------

/// Why a node could not be asked or did not answer. The code is what the
/// console shows next to the node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerFailure {
    /// The node's build does not take the question.
    Unsupported,
    /// The question did not reach it.
    Unreachable(String),
    /// It was asked and did not answer in time.
    NoAnswer(String),
    /// It answered with a refusal.
    Refused(String),
}

impl PeerFailure {
    pub fn code(&self) -> &'static str {
        match self {
            PeerFailure::Unsupported => "unsupported",
            PeerFailure::Unreachable(_) => "unreachable",
            PeerFailure::NoAnswer(_) => "no_answer",
            PeerFailure::Refused(_) => "refused",
        }
    }
}

/// Sends the CBOR of a `PeerRequest` to one node and returns the CBOR of its
/// `PeerReply`. Blocking; `timeout` is the whole round trip.
pub trait PeerLink: Send + Sync {
    fn ask(&self, node: &str, request: &[u8], timeout: Duration) -> Result<Vec<u8>, PeerFailure>;
}

/// A node to ask. `unavailable` is a reason known without asking (the node's
/// build lacks the question, or it did not answer a probe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerTarget {
    pub node_id: String,
    pub unavailable: Option<String>,
}

/// The shared PostgreSQL history, as far as the query needs it.
#[async_trait]
pub trait History: Send + Sync {
    /// `Some(code)` while the database is known not to answer, so it is not
    /// waited for.
    fn unavailable(&self) -> Option<String> {
        None
    }

    /// The rows of the whole cluster, those of the nodes in `bounds` only up to
    /// their bound (`PgHistory::query`). `Err` is a stable code.
    async fn query(
        &self,
        query: &TrafficQuery,
        minute_retention_hours: u32,
        now_ms: i64,
        bounds: &BTreeMap<String, HistoryBounds>,
    ) -> Result<TrafficResult, String>;
}

// ---- the question and the answer ------------------------------------------

#[derive(Debug, Clone)]
pub struct ClusterQuery {
    pub org_id: String,
    pub traffic: Option<TrafficQuery>,
    pub rate_topics: Vec<String>,
    pub bridges: bool,
    pub ship: bool,
    /// How long a node gets; `None` is [`PEER_TIMEOUT`].
    pub peer_timeout: Option<Duration>,
}

/// Where the history in the answer came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistorySource {
    /// The files of the nodes (`stats.storage = sqlite`).
    Nodes,
    /// The shared database, plus what the nodes have not shipped yet.
    Shared,
    /// `stats.storage = postgres`, but the database did not answer: the files of
    /// the nodes were used, which hold only what each node still has.
    SharedUnavailable,
    /// The database answers but did not finish the question in time: the files
    /// of the nodes were used.
    SharedSlow,
}

impl HistorySource {
    fn fallback(code: &str) -> Self {
        if code == "history_slow" {
            HistorySource::SharedSlow
        } else {
            HistorySource::SharedUnavailable
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeMissing {
    pub node_id: String,
    /// `unsupported`, `unreachable`, `no_answer`, `refused`, `bad_reply`, or the
    /// reason a caller gave in `PeerTarget::unavailable`.
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ClusterAnswer {
    pub traffic: Option<TrafficResult>,
    /// Why there is no `traffic` although it was asked for, or why this node's
    /// own part is missing from it.
    pub traffic_error: Option<String>,
    pub history: HistorySource,
    pub nodes_answered: Vec<String>,
    pub nodes_missing: Vec<NodeMissing>,
    /// Summed over the nodes that answered, in the order of the request.
    pub rates: Vec<TopicRate>,
    /// The newest snapshot of every `(bridge, node)`.
    pub bridges: Vec<BridgeSnapshot>,
    pub ship: Vec<(String, ShipState)>,
}

struct Round {
    /// `None` when the caller did not want this node's own part.
    local: Option<PeerReply>,
    peers: Vec<(String, Result<PeerReply, String>)>,
}

/// Asks every peer at once and answers the local part (when given) meanwhile.
/// Blocking. A
/// peer that has not answered by `timeout` plus a short grace is given up on
/// whatever its link does.
fn ask_all(
    local: Option<&dyn LocalStats>,
    link: &Arc<dyn PeerLink>,
    peers: &[PeerTarget],
    request: &PeerRequest,
    timeout: Duration,
) -> Round {
    let mut encoded = Vec::new();
    let encodable = ciborium::ser::into_writer(request, &mut encoded).is_ok();
    let (tx, rx) = mpsc::channel();
    let mut asked = 0usize;
    let mut outcome: Vec<Option<Result<PeerReply, String>>> = vec![None; peers.len()];
    for (index, peer) in peers.iter().enumerate() {
        if let Some(reason) = &peer.unavailable {
            outcome[index] = Some(Err(reason.clone()));
            continue;
        }
        if !encodable {
            outcome[index] = Some(Err("unreachable".to_string()));
            continue;
        }
        let (link, tx, node, bytes) = (
            Arc::clone(link),
            tx.clone(),
            peer.node_id.clone(),
            encoded.clone(),
        );
        asked += 1;
        std::thread::spawn(move || {
            let answer = link
                .ask(&node, &bytes, timeout)
                .map_err(|failure| failure.code().to_string())
                .and_then(|reply| {
                    ciborium::de::from_reader::<PeerReply, _>(reply.as_slice())
                        .map_err(|_| "bad_reply".to_string())
                })
                .and_then(|reply| {
                    if reply.v == WIRE_VERSION {
                        Ok(reply)
                    } else {
                        Err("bad_reply".to_string())
                    }
                });
            let _ = tx.send((index, answer));
        });
    }
    drop(tx);
    let local_reply = local.map(|local| build_reply(local, request));
    let give_up_at = Instant::now() + timeout + Duration::from_millis(500);
    let mut received = 0usize;
    while received < asked {
        let left = give_up_at.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((index, answer)) => {
                outcome[index] = Some(answer);
                received += 1;
            }
            Err(_) => break,
        }
    }
    Round {
        local: local_reply,
        peers: peers
            .iter()
            .zip(outcome)
            .map(|(peer, answer)| {
                (
                    peer.node_id.clone(),
                    answer.unwrap_or_else(|| Err("no_answer".to_string())),
                )
            })
            .collect(),
    }
}

/// The live bridge snapshots of the nodes, with the nodes that did not give
/// theirs. Blocking: for a caller that is on a blocking thread already (the
/// bridge status of the console), which asks no traffic and no rates.
pub fn bridges_blocking(
    link: &Arc<dyn PeerLink>,
    peers: &[PeerTarget],
    org_id: &str,
    timeout: Duration,
) -> (Vec<BridgeSnapshot>, Vec<NodeMissing>) {
    let request = PeerRequest {
        v: WIRE_VERSION,
        org_id: org_id.to_string(),
        traffic: None,
        rate_topics: Vec::new(),
        bridges: true,
        ship: false,
    };
    let round = ask_all(None, link, peers, &request, timeout);
    let mut snapshots = Vec::new();
    let mut missing = Vec::new();
    for (node_id, outcome) in round.peers {
        match outcome {
            Ok(reply) => snapshots.extend(reply.bridges),
            Err(reason) => missing.push(NodeMissing { node_id, reason }),
        }
    }
    (snapshots, missing)
}

fn add_traffic(into: &mut Option<TrafficResult>, result: TrafficResult) {
    match into {
        Some(total) => total.merge(result),
        None => *into = Some(result),
    }
}

/// Asks the nodes, merges their answers.
///
/// `peers` are the other nodes of the instance (the caller's own node is
/// `local`). The question is asked of all of them at once, so the whole call
/// takes about `peer_timeout`, however many nodes are away.
pub async fn run(
    local: Arc<dyn LocalStats>,
    link: Arc<dyn PeerLink>,
    peers: Vec<PeerTarget>,
    history: Option<Arc<dyn History>>,
    query: ClusterQuery,
    now_ms: i64,
) -> ClusterAnswer {
    let (storage, retention_hours) = local.settings();
    let timeout = query.peer_timeout.unwrap_or(PEER_TIMEOUT);
    // One bucket width for every node: what this node's plan gives, which the
    // others take as the narrowest they may use.
    let mut traffic_query = query.traffic.clone();
    if let Some(q) = traffic_query.as_mut() {
        q.resolution_ms = Some(plan(q, retention_hours, now_ms).width);
    }
    let shared = (storage == StatsStorage::Postgres && traffic_query.is_some())
        .then_some(history)
        .flatten();

    let request = |unshipped: bool| PeerRequest {
        v: WIRE_VERSION,
        org_id: query.org_id.clone(),
        traffic: traffic_query
            .clone()
            .map(|query| PeerTraffic { query, unshipped }),
        rate_topics: query.rate_topics.clone(),
        bridges: query.bridges,
        ship: query.ship,
    };
    let round_of = |request: PeerRequest| {
        let (local, link, peers) = (Arc::clone(&local), Arc::clone(&link), peers.clone());
        async move {
            tokio::task::spawn_blocking(move || {
                ask_all(Some(local.as_ref()), &link, &peers, &request, timeout)
            })
            .await
            .ok()
        }
    };

    let mut source = HistorySource::Nodes;
    let mut base: Option<TrafficResult> = None;
    let known_down = shared.as_ref().and_then(|history| history.unavailable());
    let round = if let Some(code) = known_down {
        source = HistorySource::fallback(&code);
        round_of(request(false)).await
    } else if let Some(history) = shared {
        let tq = traffic_query
            .clone()
            .expect("shared implies a traffic query");
        // The nodes first: the bounds they report are what the database is then
        // asked up to.
        let round = round_of(request(true)).await;
        let bounds: BTreeMap<String, HistoryBounds> = round
            .iter()
            .flat_map(|round| {
                let local = round
                    .local
                    .iter()
                    .map(|reply| (reply.node_id.clone(), reply.bounds));
                let peers = round.peers.iter().filter_map(|(node, outcome)| {
                    outcome
                        .as_ref()
                        .ok()
                        .map(|reply| (node.clone(), reply.bounds))
                });
                local.chain(peers)
            })
            .filter_map(|(node, bounds)| bounds.map(|bounds| (node, bounds)))
            .collect();
        match history.query(&tq, retention_hours, now_ms, &bounds).await {
            Ok(result) => {
                source = HistorySource::Shared;
                base = Some(result);
                round
            }
            Err(code) => {
                tracing::warn!(
                    code,
                    "traffic statistics: the shared history did not answer, asking the node files"
                );
                source = HistorySource::fallback(&code);
                round_of(request(false)).await
            }
        }
    } else {
        round_of(request(false)).await
    };
    let Some(round) = round else {
        return ClusterAnswer {
            traffic: None,
            traffic_error: Some("local_failed".to_string()),
            history: source,
            nodes_answered: Vec::new(),
            nodes_missing: peers
                .iter()
                .map(|p| NodeMissing {
                    node_id: p.node_id.clone(),
                    reason: "no_answer".to_string(),
                })
                .collect(),
            rates: Vec::new(),
            bridges: Vec::new(),
            ship: Vec::new(),
        };
    };

    let mut traffic = base;
    let mut traffic_error = None;
    let mut answered = BTreeSet::new();
    let mut missing = Vec::new();
    let mut rates: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut bridges: BTreeMap<(String, String), BridgeSnapshot> = BTreeMap::new();
    let mut ship = Vec::new();

    let mut replies: Vec<(String, PeerReply)> = round
        .local
        .into_iter()
        .map(|reply| (reply.node_id.clone(), reply))
        .collect();
    for (node, outcome) in round.peers {
        match outcome {
            Ok(mut reply) => {
                reply.node_id = node.clone();
                replies.push((node, reply));
            }
            Err(reason) => missing.push(NodeMissing {
                node_id: node,
                reason,
            }),
        }
    }
    for (node, reply) in replies {
        answered.insert(node.clone());
        if let Some(result) = reply.traffic {
            add_traffic(&mut traffic, result);
        } else if let Some(code) = reply.traffic_error {
            traffic_error.get_or_insert(code);
        }
        for rate in reply.rates {
            let sum = rates.entry(rate.topic).or_default();
            sum.0 += rate.records_per_s;
            sum.1 += rate.bytes_per_s;
        }
        for snapshot in reply.bridges {
            let key = (snapshot.bridge_id.clone(), snapshot.node_id.clone());
            if bridges
                .get(&key)
                .is_none_or(|held| held.ts_ms <= snapshot.ts_ms)
            {
                bridges.insert(key, snapshot);
            }
        }
        if let Some(state) = reply.ship {
            ship.push((node, state));
        }
    }
    missing.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    ship.sort_by(|a, b| a.0.cmp(&b.0));
    ClusterAnswer {
        traffic: if query.traffic.is_some() {
            traffic
        } else {
            None
        },
        traffic_error,
        history: source,
        nodes_answered: answered.into_iter().collect(),
        nodes_missing: missing,
        rates: query
            .rate_topics
            .iter()
            .take(MAX_RATE_TOPICS)
            .map(|topic| {
                let (records_per_s, bytes_per_s) = rates.get(topic).copied().unwrap_or((0, 0));
                TopicRate {
                    topic: topic.clone(),
                    records_per_s,
                    bytes_per_s,
                }
            })
            .collect(),
        bridges: bridges.into_values().collect(),
        ship,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::traffic::query::TrafficSource;
    use crate::metrics::traffic::recorder::{StatsKey, TrafficKind, TrafficRecorder};
    use crate::metrics::traffic::settings::TrafficSettings;
    use crate::metrics::traffic::store::{ShipRow, ShipTable, StatsStore};
    use parking_lot::Mutex;
    use std::collections::HashMap;

    const ORG: &str = "org";
    const MINUTE: i64 = 60_000;

    /// A node in a test: its own statistics file, its own rates and bridges.
    struct Node {
        id: String,
        store: StatsStore,
        rates: Vec<(String, u64)>,
        bridges: Vec<BridgeSnapshot>,
        _dir: tempfile::TempDir,
    }

    impl Node {
        fn new(id: &str, topic_calls: u64, rate: u64) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = StatsStore::new(dir.path().join("traffic-stats.db"), id.to_string());
            let recorder = TrafficRecorder::standalone();
            let cell = recorder.cell(TrafficKind::Publish, "inst", ORG, "orders");
            for _ in 0..topic_calls {
                cell.record_size(100);
                cell.record_call(1, 100, Some(50), false);
            }
            store.dump(&recorder.drain(), 100 * MINUTE).unwrap();
            Self {
                id: id.into(),
                store,
                rates: vec![("orders".into(), rate)],
                bridges: Vec::new(),
                _dir: dir,
            }
        }
    }

    impl LocalStats for Node {
        fn node_id(&self) -> String {
            self.id.clone()
        }
        fn settings(&self) -> (StatsStorage, u32) {
            let s: TrafficSettings = self.store.settings();
            (s.storage, s.minute_retention_hours)
        }
        fn traffic(
            &self,
            query: &TrafficQuery,
            unshipped: bool,
        ) -> Result<(TrafficResult, Option<HistoryBounds>), String> {
            // Far enough past the minutes of the test that none is "in progress".
            let at = 10_000 * MINUTE;
            let result = if unshipped {
                self.store
                    .query_unshipped_at(query, at, &[])
                    .map(|(result, bounds)| (result, Some(bounds)))
            } else {
                self.store
                    .query_at(query, at, &[])
                    .map(|result| (result, None))
            };
            result.map_err(|_| "query_failed".to_string())
        }
        fn publish_rates(&self, _org_id: &str, topic: &str) -> (u64, u64) {
            self.rates
                .iter()
                .find(|(t, _)| t == topic)
                .map_or((0, 0), |(_, r)| (*r, *r * 10))
        }
        fn bridges(&self, _org_id: &str) -> Vec<BridgeSnapshot> {
            self.bridges.clone()
        }
        fn ship_state(&self) -> ShipState {
            ShipState::default()
        }
    }

    /// Reaches the nodes of the test directly; a node in `down` never answers
    /// within the limit.
    struct Mesh {
        nodes: HashMap<String, Arc<Node>>,
        down: Mutex<BTreeSet<String>>,
    }

    impl PeerLink for Mesh {
        fn ask(
            &self,
            node: &str,
            request: &[u8],
            timeout: Duration,
        ) -> Result<Vec<u8>, PeerFailure> {
            if self.down.lock().contains(node) {
                std::thread::sleep(timeout);
                return Err(PeerFailure::NoAnswer("no reply in time".into()));
            }
            let peer = self.nodes.get(node).ok_or(PeerFailure::Unsupported)?;
            answer(peer.as_ref(), request).map_err(|e| PeerFailure::Refused(e.to_string()))
        }
    }

    fn query() -> ClusterQuery {
        ClusterQuery {
            org_id: ORG.into(),
            traffic: Some(TrafficQuery {
                org_id: ORG.into(),
                filter: Default::default(),
                from_ms: 99 * MINUTE,
                to_ms: 101 * MINUTE,
                resolution_ms: None,
                per_node: false,
                series_keys: Vec::new(),
            }),
            rate_topics: vec!["orders".into()],
            bridges: true,
            ship: false,
            peer_timeout: Some(Duration::from_millis(300)),
        }
    }

    fn two_nodes() -> (Arc<Node>, Arc<Node>, Arc<Mesh>) {
        let a = Arc::new(Node::new("node-a", 3, 5));
        let mut b = Node::new("node-b", 4, 7);
        b.bridges.push(snapshot("bridge-1", "node-b"));
        let b = Arc::new(b);
        let mesh = Arc::new(Mesh {
            nodes: HashMap::from([("node-b".to_string(), b.clone())]),
            down: Mutex::new(BTreeSet::new()),
        });
        (a, b, mesh)
    }

    fn snapshot(bridge: &str, node: &str) -> BridgeSnapshot {
        serde_json::from_value(serde_json::json!({
            "v": 1, "bridge_id": bridge, "node_id": node, "ts_ms": 10, "generation": 1,
            "state": "running", "since_ms": 5, "routes": []
        }))
        .unwrap()
    }

    fn peers() -> Vec<PeerTarget> {
        vec![PeerTarget {
            node_id: "node-b".into(),
            unavailable: None,
        }]
    }

    /// A query on A returns B's rows and B's bridge, the rate of the topic is
    /// the sum of the nodes', and with B cut off the answer comes within the
    /// limit with B named as missing and A's own rows intact.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_query_on_one_node_covers_the_other_and_names_a_node_that_is_gone() {
        let (a, _b, mesh) = two_nodes();
        let answer = run(
            a.clone(),
            mesh.clone(),
            peers(),
            None,
            query(),
            101 * MINUTE,
        )
        .await;
        assert_eq!(answer.history, HistorySource::Nodes);
        assert_eq!(answer.nodes_answered, ["node-a", "node-b"]);
        assert!(answer.nodes_missing.is_empty());
        let total: u64 = answer
            .traffic
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .map(|r| r.totals.calls)
            .sum();
        assert_eq!(total, 7);
        assert_eq!(
            (answer.rates[0].records_per_s, answer.rates[0].bytes_per_s),
            (12, 120)
        );
        assert_eq!(answer.bridges.len(), 1);
        assert_eq!(answer.bridges[0].node_id, "node-b");

        mesh.down.lock().insert("node-b".into());
        let started = Instant::now();
        let answer = run(a, mesh, peers(), None, query(), 101 * MINUTE).await;
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(answer.nodes_answered, ["node-a"]);
        assert_eq!(
            answer.nodes_missing,
            [NodeMissing {
                node_id: "node-b".into(),
                reason: "no_answer".into()
            }]
        );
        let total: u64 = answer
            .traffic
            .unwrap()
            .rows
            .iter()
            .map(|r| r.totals.calls)
            .sum();
        assert_eq!(total, 3);
        assert_eq!(answer.rates[0].records_per_s, 5);
        assert!(answer.bridges.is_empty());
    }

    /// What the shippers of the test put into "the database": the rows, kept by
    /// bucket and node, answered as the real one would be asked.
    #[derive(Default)]
    struct Database {
        rows: Mutex<Vec<ShipRow>>,
        away: Mutex<bool>,
    }

    #[async_trait]
    impl History for Database {
        async fn query(
            &self,
            query: &TrafficQuery,
            minute_retention_hours: u32,
            now_ms: i64,
            bounds: &BTreeMap<String, HistoryBounds>,
        ) -> Result<TrafficResult, String> {
            if *self.away.lock() {
                return Err("network".to_string());
            }
            let plan = plan(query, minute_retention_hours, now_ms);
            let dir = tempfile::tempdir().unwrap();
            let mut per_node: BTreeMap<String, Vec<ShipRow>> = BTreeMap::new();
            for row in self.rows.lock().iter() {
                let bound = bounds.get(&row.node_id).and_then(|b| match plan.source {
                    TrafficSource::Minutes => b.minute_ms,
                    TrafficSource::Hours => b.hour_ms,
                });
                if bound.is_none_or(|mark| row.bucket_ms <= mark) {
                    per_node
                        .entry(row.node_id.clone())
                        .or_default()
                        .push(row.clone());
                }
            }
            let mut total: Option<TrafficResult> = None;
            for (node, rows) in per_node {
                let file = StatsStore::new(dir.path().join(format!("{node}.db")), node.clone());
                for row in rows {
                    let key = StatsKey {
                        kind: TrafficKind::parse(&row.kind).unwrap(),
                        org_id: row.org_id.clone(),
                        instance_id: row.instance_id.clone(),
                        subject: row.subject.clone(),
                    };
                    let recorder = TrafficRecorder::standalone();
                    let cell = recorder.cell(key.kind, &key.instance_id, &key.org_id, "x");
                    cell.record_call(row.records as u64, row.bytes as u64, None, false);
                    let mut sample = recorder.drain().remove(0).1;
                    sample.calls = row.calls as u64;
                    file.dump(&[(key, sample)], row.bucket_ms).unwrap();
                }
                if plan.source == TrafficSource::Hours {
                    file.maintain(now_ms).unwrap();
                }
                let result = file.query_at(query, now_ms, &[]).unwrap();
                match &mut total {
                    Some(total) => total.merge(result),
                    None => total = Some(result),
                }
            }
            total.ok_or_else(|| "empty".to_string())
        }
    }

    /// Writes `minutes` one-call minutes from `from` into the node's file, seals
    /// them and ships those before `shipped_before` as the shipper would.
    fn write_and_ship(
        node: &Node,
        database: &Database,
        from: i64,
        minutes: i64,
        shipped_before: i64,
    ) {
        let recorder = TrafficRecorder::standalone();
        for m in 0..minutes {
            let cell = recorder.cell(TrafficKind::Publish, "inst", ORG, "orders");
            cell.record_call(1, 100, Some(50), false);
            drop(cell);
            node.store
                .dump(&recorder.drain(), from + m * MINUTE)
                .unwrap();
        }
        node.store.seal(from + (minutes - 1) * MINUTE).unwrap();
        while let Some(batch) = node
            .store
            .next_ship_batch(ShipTable::Minute, shipped_before, 1)
            .unwrap()
        {
            database.rows.lock().extend(batch.rows.clone());
            node.store
                .mark_shipped(ShipTable::Minute, batch.through_ms)
                .unwrap();
        }
    }

    /// The algorithm of the shared history: with part of each node's rows in the
    /// database and part only in its file, the answer counts every row once, and
    /// with the database away the files alone answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_database_and_the_unshipped_rows_count_every_row_once() {
        let (a, b, mesh) = two_nodes();
        let database = Arc::new(Database::default());
        // Nodes start with 3 and 4 calls at minute 100; six more minutes each,
        // of which node A has shipped half and node B all but one.
        write_and_ship(&a, &database, 101 * MINUTE, 6, 104 * MINUTE);
        write_and_ship(&b, &database, 101 * MINUTE, 6, 106 * MINUTE);
        for node in [&a, &b] {
            node.store.set_settings(TrafficSettings {
                storage: StatsStorage::Postgres,
                ..TrafficSettings::default()
            });
        }
        let mut question = query();
        let traffic = question.traffic.as_mut().unwrap();
        traffic.from_ms = 100 * MINUTE;
        traffic.to_ms = 110 * MINUTE;
        let calls = |answer: &ClusterAnswer| -> u64 {
            answer
                .traffic
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .map(|r| r.totals.calls)
                .sum()
        };
        let ask = || {
            run(
                a.clone(),
                mesh.clone(),
                peers(),
                Some(database.clone()),
                question.clone(),
                10_000 * MINUTE,
            )
        };
        let answer = ask().await;
        assert_eq!(answer.history, HistorySource::Shared);
        assert_eq!(calls(&answer), 3 + 4 + 2 * 6);

        *database.away.lock() = true;
        let answer = ask().await;
        assert_eq!(answer.history, HistorySource::SharedUnavailable);
        assert_eq!(calls(&answer), 3 + 4 + 2 * 6);
    }
}
