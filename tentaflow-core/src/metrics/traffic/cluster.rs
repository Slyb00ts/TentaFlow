// ===== File: metrics/traffic/cluster.rs - one question to every node of an instance, one merged answer =====
//
// PLAN-TB05-STATYSTYKI-DZIENNIK sections 3.5 and 3.18. A console node asks the
// nodes of the instance for their statistics and puts the answers together:
//
//   * traffic rows and series, merged with `TrafficResult::merge`; the console
//     cuts the range once (`TrafficQuery::cut`: the rows, where the buckets end
//     and how wide they are) and every node and the database follow that cut,
//     whatever their clock and retention, so the buckets line up;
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
// counted once even while rows are being shipped. Bounds hold for the database
// they were made for only (`HistoryBounds::target`): a node whose marks belong
// to another database than the one read (it has not switched yet, or its file
// is from before the marks named one) has none of its rows read there and is
// asked for its whole file instead. When the database cannot be
// asked, every node's file is asked instead and the answer says so
// (`HistorySource::SharedUnavailable`, or `SharedSlow` when it answers but not
// in time): the GUI shows that the data is from the nodes.
//
// A read of node files is cut by what the files keep (`TrafficSettings::
// file_retention`: while the history goes to PostgreSQL a file keeps its
// minutes for the buffer only), the database by what it keeps. A round that
// reads both (a node whose marks belong to another database) and finds the
// files would need hours where the database gave minutes is asked again on
// hours, so no part of it is read from rows that are gone.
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

use tokio_util::sync::CancellationToken;

use super::query::{
    cut, Cut, HistoryBounds, Retention, TrafficQuery, TrafficResult, TrafficSource,
};
use super::settings::{StatsStorage, TrafficSettings};
use super::status::ShipState;
use crate::bus::bridge::status::BridgeSnapshot;

/// Version of `PeerRequest` / `PeerReply`. 3: the bounds name the database
/// they belong to (`HistoryBounds::target`) and the answer how much of the
/// range it covers. 4: the query carries the whole cut of the console
/// (`TrafficQuery::cut`: rows, end of the buckets, bucket width) instead of
/// the rows alone. 5: the rows are those of file layout 4 (a flow bound to
/// the topics of the definition that ran, `flow_binding`), so a build that
/// still names a flow by its definition as it is now (version 4 had both)
/// neither gets them nor answers.
pub const WIRE_VERSION: u32 = 5;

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
    /// The settings that decide where a range is answered from.
    fn settings(&self) -> TrafficSettings;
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

/// The answer of this node to a request, as a struct. The traffic is of the
/// org the request is for, whatever its query says.
pub fn build_reply(local: &dyn LocalStats, request: &PeerRequest) -> PeerReply {
    let (traffic, bounds, traffic_error) = match &request.traffic {
        None => (None, None, None),
        Some(t) => match local.traffic(
            &TrafficQuery {
                org_id: request.org_id.clone(),
                ..t.query.clone()
            },
            t.unshipped,
        ) {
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
    /// It refused a question of another version than its own, which it named
    /// (`request_version`; a build from before TB-08 names none and is
    /// `Refused`).
    RefusedVersion(u32),
}

impl PeerFailure {
    pub fn code(&self) -> &'static str {
        match self {
            PeerFailure::Unsupported => "unsupported",
            PeerFailure::Unreachable(_) => "unreachable",
            PeerFailure::NoAnswer(_) => "no_answer",
            PeerFailure::Refused(_) | PeerFailure::RefusedVersion(_) => "refused",
        }
    }

    /// The version of the question the node speaks, when it said it.
    pub fn version(&self) -> Option<u32> {
        match self {
            PeerFailure::RefusedVersion(version) => Some(*version),
            _ => None,
        }
    }
}

/// Sends the CBOR of a `PeerRequest` to one node and returns the CBOR of its
/// `PeerReply`. Blocking; `timeout` is the whole round trip, and a link stops
/// waiting soon after `cancel` is cancelled (nobody reads the answer then).
pub trait PeerLink: Send + Sync {
    fn ask(
        &self,
        node: &str,
        request: &[u8],
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, PeerFailure>;
}

/// A node to ask. `unavailable` is a reason known without asking (the node's
/// build lacks the question, or it did not answer a probe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerTarget {
    pub node_id: String,
    pub unavailable: Option<String>,
}

/// What the shared history gave.
#[derive(Debug, Clone)]
pub struct HistoryRead {
    pub result: TrafficResult,
    /// The nodes whose bounds belong to another database than the one read:
    /// none of their rows are in `result`.
    pub foreign: Vec<String>,
    /// Which database was read (`PgTarget::identity`); stays on the server.
    pub database: String,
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
    /// their bound, and none of a node whose bounds were made for another
    /// database ([`bounds_for`]; `PgHistory::query`). `Err` is a stable code.
    async fn query(
        &self,
        query: &TrafficQuery,
        retention: Retention,
        now_ms: i64,
        bounds: &BTreeMap<String, HistoryBounds>,
    ) -> Result<HistoryRead, String>;
}

/// The bounds to read the database `identity` with: a node whose marks were
/// made for another database (or for one nobody recorded) gets a bound before
/// every row, and is named. A node that shipped nothing keeps its bounds (the
/// rows of the database older than its file).
pub fn bounds_for(
    identity: &str,
    bounds: &BTreeMap<String, HistoryBounds>,
) -> (BTreeMap<String, HistoryBounds>, Vec<String>) {
    let mut kept = BTreeMap::new();
    let mut foreign = Vec::new();
    for (node, bound) in bounds {
        if bound.target.as_deref().is_some_and(|t| t != identity) {
            foreign.push(node.clone());
            kept.insert(
                node.clone(),
                HistoryBounds {
                    minute_ms: Some(i64::MIN),
                    hour_ms: Some(i64::MIN),
                    target: None,
                },
            );
        } else {
            kept.insert(node.clone(), bound.clone());
        }
    }
    (kept, foreign)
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
    /// Cancelled when nobody waits for the answer any more: the questions
    /// still under way stop waiting for their nodes.
    pub cancel: CancellationToken,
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
    /// The version of the question ([`WIRE_VERSION`]) the node speaks, when it
    /// refused the console's for being of another (`refused`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
}

impl NodeMissing {
    pub fn new(node_id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            reason: reason.into(),
            version: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClusterAnswer {
    pub traffic: Option<TrafficResult>,
    /// How the range was cut, for a second question that has to add up with
    /// this one (`TrafficQuery::cut`); `None` without a traffic question.
    pub cut: Option<Cut>,
    /// Why there is no `traffic` although it was asked for, or why this node's
    /// own part is missing from it.
    pub traffic_error: Option<String>,
    pub history: HistorySource,
    /// The nodes whose marks belong to another database than the one read:
    /// their rows came from their whole files (`whole_files`). Sorted.
    pub foreign: Vec<String>,
    /// The database `history` was read from when it is `Shared`; for the
    /// caller to tell two readings apart, not for the client.
    pub database: Option<String>,
    pub nodes_answered: Vec<String>,
    pub nodes_missing: Vec<NodeMissing>,
    /// Summed over the nodes that answered, in the order of the request.
    pub rates: Vec<TopicRate>,
    /// The newest snapshot of every `(bridge, node)`.
    pub bridges: Vec<BridgeSnapshot>,
    pub ship: Vec<(String, ShipState)>,
}

/// Why a peer gave no reply: the code of [`NodeMissing::reason`] and the
/// version it named when it refused the question ([`NodeMissing::version`]).
type Missed = (String, Option<u32>);

struct Round {
    /// `None` when the caller did not want this node's own part.
    local: Option<PeerReply>,
    peers: Vec<(String, Result<PeerReply, Missed>)>,
}

/// How often a wait for the peers looks whether it was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(25);

/// Asks every peer at once and answers the local part (when given) meanwhile.
/// Blocking. A
/// peer that has not answered by `timeout` plus a short grace is given up on
/// whatever its link does; on `cancel` the wait ends at once (the links are
/// told too) and the peers that did not answer are `cancelled`.
fn ask_all(
    local: Option<&dyn LocalStats>,
    link: &Arc<dyn PeerLink>,
    peers: &[PeerTarget],
    request: &PeerRequest,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Round {
    let mut encoded = Vec::new();
    let encodable = ciborium::ser::into_writer(request, &mut encoded).is_ok();
    let cut = request.traffic.as_ref().and_then(|t| t.query.cut);
    let (tx, rx) = mpsc::channel();
    let mut asked = 0usize;
    let mut outcome: Vec<Option<Result<PeerReply, Missed>>> = vec![None; peers.len()];
    let missed = |reason: &str| (reason.to_string(), None);
    for (index, peer) in peers.iter().enumerate() {
        if let Some(reason) = &peer.unavailable {
            outcome[index] = Some(Err(missed(reason)));
            continue;
        }
        if !encodable {
            outcome[index] = Some(Err(missed("unreachable")));
            continue;
        }
        if cancel.is_cancelled() {
            outcome[index] = Some(Err(missed("cancelled")));
            continue;
        }
        let (link, tx, node, bytes, cancel) = (
            Arc::clone(link),
            tx.clone(),
            peer.node_id.clone(),
            encoded.clone(),
            cancel.clone(),
        );
        asked += 1;
        std::thread::spawn(move || {
            let answer = link
                .ask(&node, &bytes, timeout, &cancel)
                .map_err(|failure| (failure.code().to_string(), failure.version()))
                .and_then(|reply| {
                    ciborium::de::from_reader::<PeerReply, _>(reply.as_slice())
                        .map_err(|_| ("bad_reply".to_string(), None))
                })
                .and_then(|reply| {
                    if reply.v == WIRE_VERSION && answers_as_asked(&reply, cut) {
                        Ok(reply)
                    } else {
                        Err(("bad_reply".to_string(), None))
                    }
                });
            let _ = tx.send((index, answer));
        });
    }
    drop(tx);
    let local_reply = local
        .filter(|_| !cancel.is_cancelled())
        .map(|local| build_reply(local, request));
    let give_up_at = Instant::now() + timeout + Duration::from_millis(500);
    let mut received = 0usize;
    while received < asked && !cancel.is_cancelled() {
        let left = give_up_at.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left.min(CANCEL_POLL)) {
            Ok((index, answer)) => {
                outcome[index] = Some(answer);
                received += 1;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let unanswered = if cancel.is_cancelled() {
        "cancelled"
    } else {
        "no_answer"
    };
    Round {
        local: local_reply,
        peers: peers
            .iter()
            .zip(outcome)
            .map(|(peer, answer)| {
                (
                    peer.node_id.clone(),
                    answer.unwrap_or_else(|| Err(missed(unanswered))),
                )
            })
            .collect(),
    }
}

/// Whether a reply's traffic is cut as the console cut the range for every
/// node: the same rows and the same buckets. One cut another way would not add
/// up with the rest.
fn answers_as_asked(reply: &PeerReply, cut: Option<Cut>) -> bool {
    match (&reply.traffic, cut) {
        (Some(traffic), Some(cut)) => {
            traffic.source == cut.source && traffic.bucket_ms == cut.bucket_ms
        }
        _ => true,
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
    let round = ask_all(
        None,
        link,
        peers,
        &request,
        timeout,
        &CancellationToken::new(),
    );
    let mut snapshots = Vec::new();
    let mut missing = Vec::new();
    for (node_id, outcome) in round.peers {
        match outcome {
            Ok(reply) => snapshots.extend(reply.bridges),
            Err((reason, version)) => missing.push(NodeMissing {
                node_id,
                reason,
                version,
            }),
        }
    }
    (snapshots, missing)
}

/// Replaces the unshipped part of the `foreign` nodes' replies with their whole
/// files: the database read holds none of their rows. A node that does not
/// give it is missing from the answer.
#[allow(clippy::too_many_arguments)]
async fn whole_files(
    local: &Arc<dyn LocalStats>,
    link: &Arc<dyn PeerLink>,
    peers: &[PeerTarget],
    query: &TrafficQuery,
    timeout: Duration,
    cancel: &CancellationToken,
    foreign: &[String],
    round: &mut Round,
) {
    let request = PeerRequest {
        v: WIRE_VERSION,
        org_id: query.org_id.clone(),
        traffic: Some(PeerTraffic {
            query: query.clone(),
            unshipped: false,
        }),
        rate_topics: Vec::new(),
        bridges: false,
        ship: false,
    };
    let own = round
        .local
        .as_ref()
        .is_some_and(|reply| foreign.contains(&reply.node_id))
        .then(|| Arc::clone(local));
    let asked: Vec<PeerTarget> = peers
        .iter()
        .filter(|p| foreign.contains(&p.node_id))
        .cloned()
        .collect();
    let (link, cancel) = (Arc::clone(link), cancel.clone());
    let Ok(again) = tokio::task::spawn_blocking(move || {
        ask_all(own.as_deref(), &link, &asked, &request, timeout, &cancel)
    })
    .await
    else {
        // Nobody was asked again: what the first round gave of these nodes is
        // not their whole traffic.
        for (node, held) in round.peers.iter_mut() {
            if foreign.contains(node) {
                *held = Err(("no_answer".to_string(), None));
            }
        }
        if let Some(reply) = round
            .local
            .as_mut()
            .filter(|reply| foreign.contains(&reply.node_id))
        {
            reply.traffic = None;
            reply.traffic_error = Some("local_failed".to_string());
        }
        return;
    };
    let refill = |reply: &mut PeerReply, fresh: PeerReply| {
        reply.traffic = fresh.traffic;
        reply.traffic_error = fresh.traffic_error;
        reply.bounds = None;
    };
    if let (Some(reply), Some(fresh)) = (round.local.as_mut(), again.local) {
        refill(reply, fresh);
    }
    for (node, outcome) in again.peers {
        if let Some((_, held)) = round.peers.iter_mut().find(|(n, _)| *n == node) {
            match outcome {
                Ok(fresh) => {
                    if let Ok(reply) = held {
                        refill(reply, fresh);
                    }
                }
                Err(reason) => *held = Err(reason),
            }
        }
    }
}

/// Adds one part to the answer; `false` (and nothing added) for a part cut
/// another way than the rest.
fn add_traffic(into: &mut Option<TrafficResult>, result: TrafficResult) -> bool {
    match into {
        Some(total) => total.merge(result).is_ok(),
        None => {
            *into = Some(result);
            true
        }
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
    let settings = local.settings();
    let timeout = query.peer_timeout.unwrap_or(PEER_TIMEOUT);
    let cancel = query.cancel.clone();
    // One cut for every node and the database: the one the caller gives (a
    // second question that has to add up with a first), or this node's cut of
    // the range for the rows the round reads. A node keeping its rows for
    // another time, or with a clock a little ahead, would otherwise cut the
    // range another way.
    let given = query.traffic.as_ref().and_then(|q| q.cut);
    let cut_with = |retention: Retention, source: Option<TrafficSource>| {
        query.traffic.as_ref().map(|q| {
            let mut q = q.clone();
            q.cut = Some(given.unwrap_or_else(|| cut(&q, retention, now_ms, source)));
            q
        })
    };
    // What the files alone answer from.
    let files_query = cut_with(settings.file_retention(), None);
    let shared = (settings.storage == StatsStorage::Postgres && query.traffic.is_some())
        .then_some(history)
        .flatten();

    let request = |traffic: Option<TrafficQuery>, unshipped: bool| PeerRequest {
        v: WIRE_VERSION,
        org_id: query.org_id.clone(),
        traffic: traffic.map(|query| PeerTraffic { query, unshipped }),
        rate_topics: query.rate_topics.clone(),
        bridges: query.bridges,
        ship: query.ship,
    };
    let round_of = |request: PeerRequest| {
        let (local, link, peers, cancel) = (
            Arc::clone(&local),
            Arc::clone(&link),
            peers.clone(),
            cancel.clone(),
        );
        async move {
            tokio::task::spawn_blocking(move || {
                ask_all(
                    Some(local.as_ref()),
                    &link,
                    &peers,
                    &request,
                    timeout,
                    &cancel,
                )
            })
            .await
            .ok()
        }
    };

    let mut source = HistorySource::Nodes;
    let mut foreign = Vec::new();
    let mut database = None;
    let mut base: Option<TrafficResult> = None;
    let mut used = files_query.clone();
    let known_down = shared.as_ref().and_then(|history| history.unavailable());
    let round = if let Some(code) = known_down {
        source = HistorySource::fallback(&code);
        round_of(request(files_query.clone(), false)).await
    } else if let Some(history) = shared {
        let mut tq = cut_with(settings.retention(), None).expect("shared implies a traffic query");
        loop {
            // The nodes first: the bounds they report are what the database
            // is then asked up to.
            let round = round_of(request(Some(tq.clone()), true)).await;
            let bounds: BTreeMap<String, HistoryBounds> = round
                .iter()
                .flat_map(|round| {
                    let local = round
                        .local
                        .iter()
                        .map(|reply| (reply.node_id.clone(), reply.bounds.clone()));
                    let peers = round.peers.iter().filter_map(|(node, outcome)| {
                        outcome
                            .as_ref()
                            .ok()
                            .map(|reply| (node.clone(), reply.bounds.clone()))
                    });
                    local.chain(peers)
                })
                .filter_map(|(node, bounds)| bounds.map(|bounds| (node, bounds)))
                .collect();
            match history
                .query(&tq, settings.retention(), now_ms, &bounds)
                .await
            {
                Ok(read) => {
                    let files_cut = files_query.as_ref().and_then(|q| q.cut);
                    let shared_cut = tq.cut.expect("the shared query is cut");
                    if !read.foreign.is_empty()
                        && given.is_none()
                        && shared_cut.source == TrafficSource::Minutes
                        && files_cut.is_some_and(|c| c.source == TrafficSource::Hours)
                    {
                        // The whole files of these nodes no longer have the
                        // minutes of the range: all of it again on hours.
                        tq = cut_with(settings.retention(), Some(TrafficSource::Hours))
                            .expect("shared implies a traffic query");
                        continue;
                    }
                    source = HistorySource::Shared;
                    foreign = read.foreign.clone();
                    foreign.sort();
                    database = Some(read.database.clone());
                    base = Some(read.result);
                    used = Some(tq.clone());
                    break match round {
                        Some(mut round) if !read.foreign.is_empty() => {
                            whole_files(
                                &local,
                                &link,
                                &peers,
                                &tq,
                                timeout,
                                &cancel,
                                &read.foreign,
                                &mut round,
                            )
                            .await;
                            Some(round)
                        }
                        other => other,
                    };
                }
                Err(code) => {
                    tracing::warn!(
                        code,
                        "traffic statistics: the shared history did not answer, asking the node files"
                    );
                    source = HistorySource::fallback(&code);
                    break round_of(request(files_query.clone(), false)).await;
                }
            }
        }
    } else {
        round_of(request(files_query.clone(), false)).await
    };
    let used_cut = used.as_ref().and_then(|q| q.cut);
    let Some(round) = round else {
        return ClusterAnswer {
            traffic: None,
            cut: used_cut,
            traffic_error: Some("local_failed".to_string()),
            history: source,
            foreign,
            database,
            nodes_answered: Vec::new(),
            nodes_missing: peers
                .iter()
                .map(|p| NodeMissing::new(p.node_id.clone(), "no_answer"))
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
            Err((reason, version)) => missing.push(NodeMissing {
                node_id: node,
                reason,
                version,
            }),
        }
    }
    for (node, reply) in replies {
        if let Some(result) = reply.traffic {
            if !add_traffic(&mut traffic, result) {
                // Checked when the reply came; a part of the round cut another
                // way is the node's own then.
                missing.push(NodeMissing::new(node, "bad_reply"));
                continue;
            }
        } else if let Some(code) = reply.traffic_error {
            traffic_error.get_or_insert(code);
        }
        answered.insert(node.clone());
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
        cut: used_cut,
        traffic_error,
        history: source,
        foreign,
        database,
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

/// The nodes and the database of these tests are also the ones of the
/// questions of the console (`dispatch::bus_stats`).
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::metrics::traffic::query::{plan, Collector, SeriesKey, Totals, TrafficSource};
    use crate::metrics::traffic::recorder::{TrafficKind, TrafficRecorder};
    use crate::metrics::traffic::settings::TrafficSettings;
    use crate::metrics::traffic::store::{ShipRow, ShipTable, StatsStore};
    use parking_lot::Mutex;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    pub(crate) const ORG: &str = "org";
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;

    /// A node in a test: its own statistics file, its own clock, rates and
    /// bridges.
    pub(crate) struct Node {
        id: String,
        pub(crate) store: StatsStore,
        /// What the node's clock says when it answers.
        at: AtomicI64,
        rates: Vec<(String, u64)>,
        bridges: Vec<BridgeSnapshot>,
        _dir: tempfile::TempDir,
    }

    impl Node {
        fn new(id: &str, topic_calls: u64, rate: u64) -> Self {
            let node = Self::empty(id, rate);
            node.dump(100 * MINUTE, topic_calls);
            node
        }

        pub(crate) fn empty(id: &str, rate: u64) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = StatsStore::new(dir.path().join("traffic-stats.db"), id.to_string());
            Self {
                id: id.into(),
                store,
                // Far enough past the minutes of most tests that none is "in
                // progress".
                at: AtomicI64::new(10_000 * MINUTE),
                rates: vec![("orders".into(), rate)],
                bridges: Vec::new(),
                _dir: dir,
            }
        }

        /// `calls` publish calls on `orders` in the minute `minute`.
        pub(crate) fn dump(&self, minute: i64, calls: u64) {
            let recorder = TrafficRecorder::standalone();
            let cell = recorder.cell(TrafficKind::Publish, "inst", ORG, "orders");
            for _ in 0..calls {
                cell.record_size(100);
                cell.record_call(1, 100, Some(50), false);
            }
            drop(cell);
            self.store.dump(&recorder.drain(), minute).unwrap();
        }

        pub(crate) fn set_clock(&self, at: i64) {
            self.at.store(at, Ordering::SeqCst);
        }
    }

    impl LocalStats for Node {
        fn node_id(&self) -> String {
            self.id.clone()
        }
        fn settings(&self) -> TrafficSettings {
            self.store.settings()
        }
        fn traffic(
            &self,
            query: &TrafficQuery,
            unshipped: bool,
        ) -> Result<(TrafficResult, Option<HistoryBounds>), String> {
            let at = self.at.load(Ordering::SeqCst);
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
            _cancel: &CancellationToken,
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
                cut: None,
            }),
            rate_topics: vec!["orders".into()],
            bridges: true,
            ship: false,
            peer_timeout: Some(Duration::from_millis(300)),
            cancel: CancellationToken::new(),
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
            [NodeMissing::new("node-b", "no_answer")]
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

    /// What the shippers of the test put into "the database": the minute and
    /// the hour rows they shipped, read as `PgHistory::query` reads them.
    pub(crate) struct Database {
        identity: String,
        minutes: Mutex<Vec<ShipRow>>,
        hours: Mutex<Vec<ShipRow>>,
        away: Mutex<bool>,
    }

    impl Database {
        pub(crate) fn named(identity: &str) -> Self {
            Self {
                identity: identity.to_string(),
                minutes: Mutex::new(Vec::new()),
                hours: Mutex::new(Vec::new()),
                away: Mutex::new(false),
            }
        }
    }

    #[async_trait]
    impl History for Database {
        async fn query(
            &self,
            query: &TrafficQuery,
            retention: Retention,
            now_ms: i64,
            bounds: &BTreeMap<String, HistoryBounds>,
        ) -> Result<HistoryRead, String> {
            if *self.away.lock() {
                return Err("network".to_string());
            }
            let (bounds, foreign) = bounds_for(&self.identity, bounds);
            let plan = plan(query, retention, now_ms);
            let rows = match plan.source {
                TrafficSource::Minutes => self.minutes.lock().clone(),
                TrafficSource::Hours => self.hours.lock().clone(),
            };
            let mut collector = Collector::new(query, plan.width);
            let mut nodes = BTreeSet::new();
            for row in rows {
                let bound = bounds.get(&row.node_id).and_then(|b| match plan.source {
                    TrafficSource::Minutes => b.minute_ms,
                    TrafficSource::Hours => b.hour_ms,
                });
                let kind = TrafficKind::parse(&row.kind).unwrap();
                if bound.is_some_and(|mark| row.bucket_ms > mark)
                    || row.bucket_ms < plan.from
                    || row.bucket_ms >= plan.to
                    || row.org_id != query.org_id
                    || !query
                        .filter
                        .matches(kind, &row.instance_id, &row.subject, &row.node_id)
                {
                    continue;
                }
                let totals = Totals {
                    calls: row.calls as u64,
                    records: row.records as u64,
                    errors: row.errors as u64,
                    bytes: row.bytes as u64,
                    ..Totals::default()
                };
                let (sum, point) = collector.slots(kind, &row.subject, &row.node_id, row.bucket_ms);
                sum.add_totals(&totals);
                if let Some(point) = point {
                    point.add_totals(&totals);
                }
                nodes.insert(row.node_id.clone());
            }
            let mut result = collector.finish(query.from_ms, query.to_ms, plan.source, "");
            result.nodes = nodes.into_iter().collect();
            result.covered_from_ms = plan.covered_from;
            Ok(HistoryRead {
                result,
                foreign,
                database: self.identity.clone(),
            })
        }
    }

    /// Ships the rows of `table` before `before` from the node's file into the
    /// database, as the shipper would.
    pub(crate) fn ship(node: &Node, database: &Database, table: ShipTable, before: i64) {
        node.store.bind_ship_target(&database.identity).unwrap();
        while let Some(batch) = node.store.next_ship_batch(table, before, 1).unwrap() {
            match table {
                ShipTable::Minute => database.minutes.lock().extend(batch.rows.clone()),
                ShipTable::Hour => database.hours.lock().extend(batch.rows.clone()),
            }
            node.store.mark_shipped(table, batch.through_ms).unwrap();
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
        node.store.bind_ship_target(&database.identity).unwrap();
        for m in 0..minutes {
            node.dump(from + m * MINUTE, 1);
        }
        node.store.seal(from + (minutes - 1) * MINUTE).unwrap();
        ship(node, database, ShipTable::Minute, shipped_before);
    }

    /// The algorithm of the shared history: with part of each node's rows in the
    /// database and part only in its file, the answer counts every row once, and
    /// with the database away the files alone answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_database_and_the_unshipped_rows_count_every_row_once() {
        let (a, b, mesh) = two_nodes();
        let database = Arc::new(Database::named("db-1"));
        // Nodes start with 3 and 4 calls at minute 100; six more minutes each,
        // of which node A has shipped half and node B all but one.
        write_and_ship(&a, &database, 101 * MINUTE, 6, 104 * MINUTE);
        write_and_ship(&b, &database, 101 * MINUTE, 6, 106 * MINUTE);
        // The minutes of the test are asked at minute 10 000: a week of minutes
        // keeps them where the question looks.
        for node in [&a, &b] {
            postgres(node, 168);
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

    fn calls_of(answer: &ClusterAnswer) -> u64 {
        answer
            .traffic
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .map(|r| r.totals.calls)
            .sum()
    }

    pub(crate) fn postgres(node: &Node, minute_retention_hours: u32) {
        node.store.set_settings(TrafficSettings {
            storage: StatsStorage::Postgres,
            minute_retention_hours,
            ..TrafficSettings::default()
        });
    }

    /// The console reads database B while a node still ships to A (it has not
    /// switched yet), or ships with marks of no recorded database (a file from
    /// S2p): the node's rows are not cut off at marks B knows nothing of; its
    /// whole file answers for it, and every row is counted once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_node_whose_marks_belong_to_another_database_answers_from_its_whole_file() {
        let (a, b, mesh) = two_nodes();
        let read = Arc::new(Database::named("db-b"));
        let other = Database::named("db-a");
        write_and_ship(&a, &read, 101 * MINUTE, 6, 104 * MINUTE);
        write_and_ship(&b, &other, 101 * MINUTE, 6, 106 * MINUTE);
        // Asked at minute 10 000, as above.
        for node in [&a, &b] {
            postgres(node, 168);
        }
        let mut question = query();
        let traffic = question.traffic.as_mut().unwrap();
        traffic.from_ms = 100 * MINUTE;
        traffic.to_ms = 110 * MINUTE;
        let ask = || {
            run(
                a.clone(),
                mesh.clone(),
                peers(),
                Some(read.clone()),
                question.clone(),
                10_000 * MINUTE,
            )
        };
        let answer = ask().await;
        assert_eq!(answer.history, HistorySource::Shared);
        assert!(answer.nodes_missing.is_empty());
        assert_eq!(calls_of(&answer), 3 + 4 + 2 * 6);

        // The marks of node B lose the name of their database (a file shipped
        // before the marks named it).
        {
            let file = rusqlite::Connection::open(b.store.path()).unwrap();
            file.execute(
                "DELETE FROM traffic_stats_meta WHERE key = 'ship_target'",
                [],
            )
            .unwrap();
        }
        let answer = ask().await;
        assert_eq!(calls_of(&answer), 3 + 4 + 2 * 6);
    }

    /// Nodes keeping their minutes for different times answer a range from the
    /// rows the console chose: a node that would pick its hours (and the
    /// minutes of the hour not folded yet, shipped or not) does not add the
    /// minutes the database gives again; a reply of other rows is refused.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_node_answers_from_the_rows_the_console_chose() {
        let (a, b, mesh) = two_nodes();
        let database = Arc::new(Database::named("db-1"));
        let now = 10_000 * MINUTE;
        let start = now - 10 * 60 * MINUTE;
        write_and_ship(&a, &database, start, 6, start + 3 * MINUTE);
        write_and_ship(&b, &database, start, 6, start + 5 * MINUTE);
        postgres(&a, 48);
        postgres(&b, 6);
        let mut question = query();
        let traffic = question.traffic.as_mut().unwrap();
        traffic.from_ms = now - 12 * 60 * MINUTE;
        traffic.to_ms = now;
        let answer = run(
            a.clone(),
            mesh.clone(),
            peers(),
            Some(database.clone()),
            question.clone(),
            now,
        )
        .await;
        assert_eq!(answer.history, HistorySource::Shared);
        assert_eq!(
            answer.traffic.as_ref().unwrap().source,
            TrafficSource::Minutes
        );
        assert_eq!(calls_of(&answer), 2 * 6);

        // A reply cut another way does not join the answer.
        let chosen = answer.cut.expect("a traffic question is cut");
        let mut request = PeerRequest {
            v: WIRE_VERSION,
            org_id: ORG.into(),
            traffic: Some(PeerTraffic {
                query: question.traffic.clone().unwrap(),
                unshipped: false,
            }),
            rate_topics: Vec::new(),
            bridges: false,
            ship: false,
        };
        request.traffic.as_mut().unwrap().query.cut = Some(chosen);
        let mut reply = build_reply(b.as_ref(), &request);
        assert!(answers_as_asked(&reply, Some(chosen)));
        reply.traffic.as_mut().unwrap().source = TrafficSource::Hours;
        assert!(!answers_as_asked(&reply, Some(chosen)));
        reply.traffic.as_mut().unwrap().source = TrafficSource::Minutes;
        reply.traffic.as_mut().unwrap().bucket_ms = 2 * chosen.bucket_ms;
        assert!(!answers_as_asked(&reply, Some(chosen)));
    }

    /// A build of version 4 still names a flow by its definition as it is
    /// now: its question gets no rows of this layout (and its answer is not
    /// taken, `run`).
    #[test]
    fn a_request_of_the_version_before_the_bound_flows_is_refused() {
        let node = Node::new("node-b", 4, 7);
        let request = |v: u32| {
            let mut out = Vec::new();
            ciborium::ser::into_writer(
                &PeerRequest {
                    v,
                    org_id: ORG.into(),
                    traffic: Some(PeerTraffic {
                        query: query().traffic.unwrap(),
                        unshipped: false,
                    }),
                    rate_topics: Vec::new(),
                    bridges: false,
                    ship: false,
                },
                &mut out,
            )
            .unwrap();
            out
        };
        assert_eq!(answer(&node, &request(4)), Err("request_version"));
        assert!(answer(&node, &request(WIRE_VERSION)).is_ok());
    }

    /// A peer answers with the traffic of the organisation the request is
    /// for, whatever organisation the query inside it names.
    #[test]
    fn a_peer_answers_with_the_traffic_of_the_org_the_request_is_for() {
        let node = Node::new("node-b", 4, 7);
        let reply_for = |org: &str, query_org: &str| {
            let mut traffic = query().traffic.unwrap();
            traffic.org_id = query_org.into();
            let request = PeerRequest {
                v: WIRE_VERSION,
                org_id: org.into(),
                traffic: Some(PeerTraffic {
                    query: traffic,
                    unshipped: false,
                }),
                rate_topics: Vec::new(),
                bridges: false,
                ship: false,
            };
            build_reply(&node, &request)
                .traffic
                .unwrap()
                .rows
                .iter()
                .map(|r| r.totals.calls)
                .sum::<u64>()
        };
        assert_eq!(reply_for(ORG, ORG), 4);
        assert_eq!(reply_for("another-org", ORG), 0);
        assert_eq!(reply_for(ORG, "another-org"), 4);
    }

    fn orders_series() -> SeriesKey {
        SeriesKey {
            kind: TrafficKind::Publish,
            subject: vec!["orders".into()],
        }
    }

    fn points_of(answer: &ClusterAnswer) -> Vec<(i64, u64)> {
        answer
            .traffic
            .as_ref()
            .unwrap()
            .series
            .iter()
            .map(|p| (p.t_ms, p.totals.calls))
            .collect()
    }

    /// The console asks at 12:00:59 for 06:01 to 12:00:59, while the clock of
    /// node B already says 12:01:01. Alone, B would cut the range into buckets
    /// of two minutes; with the cut of the console it answers on the
    /// console's minutes, and every point of the series is the sum of that
    /// minute on both nodes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nodes_on_other_clocks_answer_on_the_buckets_of_the_console() {
        let day = 20_000 * 24 * HOUR;
        let console_now = day + 12 * HOUR + 59_000;
        let a = Arc::new(Node::empty("node-a", 0));
        let b = Arc::new(Node::empty("node-b", 0));
        for (minute, on_a, on_b) in [(57, 1, 10), (58, 2, 20), (59, 3, 30)] {
            a.dump(day + 11 * HOUR + minute * MINUTE, on_a);
            b.dump(day + 11 * HOUR + minute * MINUTE, on_b);
        }
        a.set_clock(console_now);
        b.set_clock(day + 12 * HOUR + MINUTE + 1_000);
        let mesh = Arc::new(Mesh {
            nodes: HashMap::from([("node-b".to_string(), b.clone())]),
            down: Mutex::new(BTreeSet::new()),
        });
        let mut question = query();
        let traffic = question.traffic.as_mut().unwrap();
        traffic.from_ms = day + 6 * HOUR + MINUTE;
        traffic.to_ms = console_now;
        traffic.series_keys = vec![orders_series()];
        let answer = run(a, mesh, peers(), None, question, console_now).await;
        assert!(
            answer.nodes_missing.is_empty(),
            "{:?}",
            answer.nodes_missing
        );
        assert_eq!(answer.nodes_answered, ["node-a", "node-b"]);
        assert_eq!(answer.traffic.as_ref().unwrap().bucket_ms, MINUTE);
        let at = |minute: i64| day + 11 * HOUR + minute * MINUTE;
        assert_eq!(
            points_of(&answer),
            [(at(57), 11), (at(58), 22), (at(59), 33)]
        );
    }

    /// The series of a ranking are a second question, asked a moment later.
    /// At 12:00:59 the range 06:01 to 12:00:59 is cut into minutes up to
    /// 12:01; two seconds on, the same range cut afresh would take the minute
    /// of 12:01 in and go to buckets of two minutes. Given the cut of the
    /// first answer, the second reads the minutes of the first.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_second_question_on_the_cut_of_the_first_reads_its_buckets() {
        let day = 20_000 * 24 * HOUR;
        let first_at = day + 12 * HOUR + 59_000;
        let second_at = day + 12 * HOUR + MINUTE + 1_000;
        let a = Arc::new(Node::empty("node-a", 0));
        for (minute, calls) in [(57, 1), (58, 2), (59, 3)] {
            a.dump(day + 11 * HOUR + minute * MINUTE, calls);
        }
        let mesh = Arc::new(Mesh {
            nodes: HashMap::new(),
            down: Mutex::new(BTreeSet::new()),
        });
        let ask = |at: i64, cut: Option<Cut>| {
            a.set_clock(at);
            let mut question = query();
            let traffic = question.traffic.as_mut().unwrap();
            traffic.from_ms = day + 6 * HOUR + MINUTE;
            traffic.to_ms = first_at;
            traffic.series_keys = vec![orders_series()];
            traffic.cut = cut;
            run(a.clone(), mesh.clone(), Vec::new(), None, question, at)
        };
        let first = ask(first_at, None).await;
        let cut = first.cut.expect("a traffic question is cut");
        assert_eq!(
            (cut.source, cut.end_ms, cut.bucket_ms),
            (TrafficSource::Minutes, day + 12 * HOUR + MINUTE, MINUTE)
        );
        let afresh = ask(second_at, None).await;
        assert_eq!(afresh.traffic.as_ref().unwrap().bucket_ms, 2 * MINUTE);

        let second = ask(second_at, Some(cut)).await;
        assert_eq!(second.cut, Some(cut));
        assert_eq!(second.traffic.as_ref().unwrap().bucket_ms, MINUTE);
        let at = |minute: i64| day + 11 * HOUR + minute * MINUTE;
        assert_eq!(points_of(&second), [(at(57), 1), (at(58), 2), (at(59), 3)]);
        assert_eq!(points_of(&first), points_of(&second));
    }

    /// The database keeps its minutes for a week, the node files keep theirs
    /// for the buffer of two days. Three days on, with the database away, an
    /// hour of three days ago is read from the files: from their hours, since
    /// their maintenance has deleted the minutes of it, not as an empty range
    /// of minutes the answer claims to cover.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_round_of_the_files_alone_reads_what_the_files_still_keep() {
        let now = 20_000 * 24 * HOUR + 12 * HOUR + 30 * MINUTE;
        let hour = now / HOUR * HOUR - 72 * HOUR;
        let (a, b, mesh) = two_nodes();
        let database = Arc::new(Database::named("db-1"));
        for (node, calls) in [(&a, 3), (&b, 4)] {
            postgres(node, 168);
            node.dump(hour + 5 * MINUTE, calls);
            node.dump(hour + 6 * MINUTE, calls);
            let kept = node.store.maintain(now).unwrap();
            assert!(kept.hours_rolled > 0 && kept.minute_rows_deleted > 0);
            node.set_clock(now);
        }
        *database.away.lock() = true;
        let mut question = query();
        let traffic = question.traffic.as_mut().unwrap();
        traffic.from_ms = hour;
        traffic.to_ms = hour + HOUR;
        let answer = run(a, mesh, peers(), Some(database), question, now).await;
        assert_eq!(answer.history, HistorySource::SharedUnavailable);
        assert!(
            answer.nodes_missing.is_empty(),
            "{:?}",
            answer.nodes_missing
        );
        let traffic = answer.traffic.as_ref().unwrap();
        assert_eq!(traffic.source, TrafficSource::Hours);
        assert_eq!(traffic.covered_from_ms, None);
        assert_eq!(calls_of(&answer), 2 * (3 + 4));
    }

    /// As above with the database up, but node B ships to another database:
    /// the database gives A's rows, B's whole file the rest. The minutes the
    /// database still has are gone from B's file, so the whole round is read
    /// on hours, and every call of the hour is counted once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_round_of_the_database_and_whole_files_is_read_on_hours_when_the_files_lost_the_minutes(
    ) {
        let now = 20_000 * 24 * HOUR + 12 * HOUR + 30 * MINUTE;
        let hour = now / HOUR * HOUR - 72 * HOUR;
        let (a, b, mesh) = two_nodes();
        let read = Arc::new(Database::named("db-b"));
        let other = Database::named("db-a");
        for (node, database, calls) in [(&a, &*read, 3), (&b, &other, 4)] {
            postgres(node, 168);
            node.store.bind_ship_target(&database.identity).unwrap();
            node.dump(hour + 5 * MINUTE, calls);
            node.dump(hour + 6 * MINUTE, calls);
            node.store.seal(hour + 6 * MINUTE).unwrap();
            ship(node, database, ShipTable::Minute, hour + HOUR);
            node.store.maintain(hour + HOUR + MINUTE).unwrap();
            ship(node, database, ShipTable::Hour, hour + HOUR);
            // Three days of the node: the minutes of the hour leave its file.
            assert!(node.store.maintain(now).unwrap().minute_rows_deleted > 0);
            node.set_clock(now);
        }
        let mut question = query();
        let traffic = question.traffic.as_mut().unwrap();
        traffic.from_ms = hour;
        traffic.to_ms = hour + HOUR;
        let answer = run(a, mesh, peers(), Some(read), question, now).await;
        assert_eq!(answer.history, HistorySource::Shared);
        assert!(
            answer.nodes_missing.is_empty(),
            "{:?}",
            answer.nodes_missing
        );
        let traffic = answer.traffic.as_ref().unwrap();
        assert_eq!(traffic.source, TrafficSource::Hours);
        assert_eq!(traffic.covered_from_ms, None);
        assert_eq!(calls_of(&answer), 2 * (3 + 4));
    }

    /// One answer on hours made of an hour the database has, the minutes of
    /// the current hour the database has (but not as an hour) and the minutes
    /// not sent yet: exact sums and points, again after the file folds the
    /// current hour and after that hour is sent too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sent_hours_sent_minutes_and_the_unsent_tail_add_up_once_in_hours() {
        let h1 = 20_000 * 24 * HOUR + 10 * HOUR;
        let h0 = h1 - HOUR;
        let node = Arc::new(Node::empty("node-a", 0));
        let database = Arc::new(Database::named("db-1"));
        postgres(&node, 168);
        node.store.bind_ship_target("db-1").unwrap();
        for (minute, calls) in [(10, 1), (20, 2), (30, 3)] {
            node.dump(h0 + minute * MINUTE, calls);
        }
        node.store.seal(h0 + 30 * MINUTE).unwrap();
        // The hour is over: folded, and sent with its minutes.
        assert!(node.store.maintain(h1 + MINUTE).unwrap().hours_rolled > 0);
        ship(&node, &database, ShipTable::Minute, h1);
        ship(&node, &database, ShipTable::Hour, h1);
        // Five minutes of the current hour sent, three more not yet.
        for minute in 0..8 {
            node.dump(h1 + minute * MINUTE, 1);
        }
        node.store.seal(h1 + 7 * MINUTE).unwrap();
        ship(&node, &database, ShipTable::Minute, h1 + 5 * MINUTE);
        assert_eq!(database.hours.lock().len(), 1);
        assert_eq!(database.minutes.lock().len(), 3 + 5);

        let mesh = Arc::new(Mesh {
            nodes: HashMap::new(),
            down: Mutex::new(BTreeSet::new()),
        });
        let ask = |now: i64| {
            node.set_clock(now);
            let mut question = query();
            let traffic = question.traffic.as_mut().unwrap();
            traffic.from_ms = now - 72 * HOUR;
            traffic.to_ms = now;
            traffic.series_keys = vec![orders_series()];
            run(
                node.clone(),
                mesh.clone(),
                Vec::new(),
                Some(database.clone()),
                question,
                now,
            )
        };
        let check = |answer: &ClusterAnswer| {
            assert_eq!(answer.history, HistorySource::Shared);
            let traffic = answer.traffic.as_ref().unwrap();
            assert_eq!(
                (traffic.source, traffic.bucket_ms),
                (TrafficSource::Hours, HOUR)
            );
            assert_eq!(calls_of(answer), (1 + 2 + 3) + 8);
            assert_eq!(points_of(answer), [(h0, 6), (h1, 8)]);
        };
        check(&ask(h1 + 30 * MINUTE).await);

        // The file folds the current hour, which the database has as minutes
        // only.
        let later = h1 + HOUR + 10 * MINUTE;
        assert!(node.store.maintain(later).unwrap().hours_rolled > 0);
        check(&ask(later).await);

        // And the shipper sends that hour and the rest of its minutes.
        ship(&node, &database, ShipTable::Minute, later);
        ship(&node, &database, ShipTable::Hour, h1 + HOUR);
        assert_eq!(database.hours.lock().len(), 2);
        check(&ask(later).await);
    }

    /// A node that answers only when its time is up, and counts how its waits
    /// ended.
    #[derive(Default)]
    struct Slow {
        asked: AtomicUsize,
        cancelled: AtomicUsize,
    }

    impl PeerLink for Slow {
        fn ask(
            &self,
            _node: &str,
            _request: &[u8],
            timeout: Duration,
            cancel: &CancellationToken,
        ) -> Result<Vec<u8>, PeerFailure> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let until = Instant::now() + timeout;
            while Instant::now() < until {
                if cancel.is_cancelled() {
                    self.cancelled.fetch_add(1, Ordering::SeqCst);
                    return Err(PeerFailure::NoAnswer("cancelled".into()));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(PeerFailure::NoAnswer("no reply in time".into()))
        }
    }

    /// Nobody waits for the answer any more: the question returns at once,
    /// and the link of the node still being asked is told to stop waiting.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancelled_question_stops_waiting_for_its_nodes() {
        let a = Arc::new(Node::new("node-a", 3, 5));
        let slow = Arc::new(Slow::default());
        let mut question = query();
        question.peer_timeout = Some(Duration::from_secs(20));
        let cancel = question.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        });
        let started = Instant::now();
        let answer = run(a, slow.clone(), peers(), None, question, 101 * MINUTE).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(answer.nodes_missing.len(), 1);
        assert_eq!(answer.nodes_missing[0].node_id, "node-b");
        let deadline = Instant::now() + Duration::from_secs(5);
        while slow.cancelled.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(slow.asked.load(Ordering::SeqCst), 1);
        assert_eq!(slow.cancelled.load(Ordering::SeqCst), 1);
    }
}
