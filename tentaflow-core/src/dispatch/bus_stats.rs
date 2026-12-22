// ===== File: dispatch/bus_stats.rs - statistics of a TentaBus instance: overview, cluster query, live stream =====
//
// TB-05 S4. Three ways in, one set of rules for what a caller sees (the
// settings of the statistics are read and saved here too):
//
//   * `StatsSnapshotRequest` - the overview of this node (polled);
//   * `StatsQueryRequest` - traffic statistics of the whole cluster over a
//     range (`BusService::stats_cluster_query`);
//   * `StatsSubscribeRequest` - a stream of both, built once per interval for
//     everybody watching an (organization, instance) and filtered per watcher.
//
// Who sees what. `bus.read` on the instance opens all three; the nodes that are
// asked over the mesh check no permission, so this module does. A row is shown
// only when the caller may Consume the topic it is about:
//
//   publish, consume, fetch   the topic of the subject (a `tf-*` group is never
//                             shown, as in the group list)
//   flow, step                every `bus_consume`/`bus_publish` node of the
//                             definition that ran (the binding, the third
//                             part of the subject) names a topic of this
//                             instance the caller may read; one with none, or
//                             counted before runs were bound, only for an org
//                             admin who may read every topic. Rows of one flow
//                             (or step) counted under several definitions are
//                             shown as one, of the definitions the caller may
//                             see
//   bridge_out, bridge_in     the topic the route had when the traffic was
//                             counted (the third part of the subject); a row
//                             without it only for an org admin who may read
//                             every topic
//   `__other`, deleted topics only for an org admin who may read every topic
//
// Totals and series are made of the visible rows only.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures::StreamExt;
use tentaflow_protocol::bus::{
    BusGroupStatsWire, BusPayload, BusStatsAnswerWire, BusStatsLiveWire, BusStatsPgBridgeWire,
    BusStatsScopeWire, BusStatsSettingsWire, BusStatsShipNodeWire, BusStatsSnapshotWire,
    BusTopicStatsWire, StatsAlarmWire, StatsNodeWire, StatsPointWire, StatsRowWire,
    StatsSeriesKeyWire,
};
use tentaflow_protocol::environment::NodeEnvironment;
use tentaflow_protocol::{BusEnvelope, MessageBody, ProtocolError, ProtocolErrorCode};
use tokio::sync::{watch, Notify};
use tokio_util::sync::CancellationToken;

use super::{
    bus_ctx, db_err, gate_admin, gate_bridge, gate_read, group_lag_total, is_hidden_group,
    is_org_admin, map_bus_error, node_labels, run_blocking, Gate, KeyGroupNames, TopicAccessCache,
};
use crate::bus::bridge::journal::{JournalSettings, PgSettings};
use crate::bus::bridge::model::{BridgeConfig, BridgeKind};
use crate::bus::bridge::{store as bridge_store, supervisor};
use crate::bus::{self, dlq, topics};
use crate::db::repository::bus_bridges::DbBusBridge;
use crate::db::{repository, DbPool};
use crate::dispatch::subscription::{
    push_chunk_lossy, push_end, LossyPush, StreamEndGuard, StreamHandlerMeta, Subscription,
};
use crate::dispatch::{HandlerContext, SessionAuthKind};
use crate::metrics::traffic::cluster::{ClusterAnswer, ClusterQuery, HistorySource, NodeMissing};
use crate::metrics::traffic::hist::{Histogram, Scale};
use crate::metrics::traffic::query::{SeriesKey, Totals, TrafficPoint, TrafficRow, MAX_POINTS};
use crate::metrics::traffic::recorder::OTHER_SUBJECT;
use crate::metrics::traffic::settings::SettingsError;
use crate::metrics::traffic::{
    service, PgBridgeRef, ShipAlarm, StatsStorage, TrafficFilter, TrafficKind, TrafficQuery,
    TrafficSettings,
};
use crate::services::environment::get_node_environment;

/// DLQ figures of one source topic for `StatsSnapshot`: records waiting
/// (discarded ones excluded - M1-R2 review N-5, coordinator decision 2), how
/// many of them arrived since `since_ms`, and when the newest arrived. All
/// zero/`None` when `__dlq.<source_topic>` does not exist yet (the source
/// topic has never needed its DLQ) - a normal outcome, not an error - and
/// when this session cannot read the DLQ.
#[derive(Debug, Default, Clone, Copy)]
struct DlqStats {
    depth: u64,
    arrived_since: u64,
    last_at_ms: Option<i64>,
}

/// "N w ostatniej godzinie" window of `BusTopicStatsWire::dlq_last_hour`.
const DLQ_RECENT_WINDOW_MS: i64 = 60 * 60 * 1000;

const MIN_INTERVAL_MS: u32 = 1_000;
const MAX_INTERVAL_MS: u32 = 10_000;
const DEFAULT_INTERVAL_MS: u32 = 2_000;
const MIN_WINDOW_MS: i64 = 60_000;
const MAX_WINDOW_MS: i64 = 24 * 3_600_000;
const DEFAULT_WINDOW_MS: i64 = 15 * 60_000;
const MAX_RANGE_MS: i64 = 400 * 24 * 3_600_000;
const MAX_SCOPE_NODES: usize = 64;
const MAX_SERIES: usize = 16;
/// How many series a question without `series_of` gets.
const TOP_SERIES: usize = 5;
const MAX_SUBJECT_PARTS: usize = 4;
const MAX_TEXT: usize = 512;

fn invalid_query(what: &str) -> ProtocolError {
    ProtocolError::bad_request(format!("bus.stats_invalid_query: {what}"))
}

// ---------------------------------------------------------------------------
// What the instance holds, and what one caller may see of it
// ---------------------------------------------------------------------------

struct FlowInfo {
    name: String,
    /// Node id → label, for the step rows.
    steps: HashMap<String, String>,
    /// The binding of the definition as it is now (`stats_binding`); `None`
    /// when it cannot be read. The name and the labels are of this definition,
    /// so only a caller who may see its runs reads them (`Access::names`).
    binding: Option<String>,
}

struct BridgeInfo {
    name: String,
}

/// The names and topics the rows refer to; the same for every caller.
struct Catalog {
    instance_id: String,
    /// Topics of the instance, the bridges' own left out.
    topics: Vec<String>,
    flows: HashMap<String, FlowInfo>,
    bridges: HashMap<String, BridgeInfo>,
}

/// The name and the step labels of a flow as it is now: what its rows are
/// called, never who may see them (that is the binding the rows carry).
fn flow_info(flow: &crate::db::models::DbFlow) -> FlowInfo {
    let mut info = FlowInfo {
        name: flow.name.clone(),
        steps: HashMap::new(),
        binding: None,
    };
    let Ok(definition) =
        serde_json::from_str::<crate::flow_engine::types::FlowDefinition>(&flow.flow_json)
    else {
        return info;
    };
    info.binding = Some(definition.stats_binding());
    for node in definition.nodes {
        let label = node
            .label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .unwrap_or(&node.node_type)
            .to_string();
        info.steps.insert(node.id, label);
    }
    info
}

/// The most flows whose names and topics one read looks up.
const MAX_FLOWS: i64 = 2_000;

impl Catalog {
    /// Blocking.
    fn load(db: &DbPool, instance_id: &str, org_id: &str) -> Result<Self, ProtocolError> {
        let topics = topics::list_topics(db, instance_id, org_id)
            .map_err(map_bus_error)?
            .into_iter()
            .map(|t| t.name)
            .filter(|name| !name.starts_with(topics::BRIDGE_TOPIC_PREFIX))
            .collect();
        let flows = repository::list_flows(db, 0, MAX_FLOWS)
            .map_err(|e| db_err("list_flows", e))?
            .iter()
            .map(|flow| (flow.id.clone(), flow_info(flow)))
            .collect();
        let bridges = crate::bus::bridge::store::list(db, instance_id, org_id)
            .map_err(|e| db_err("bus_bridge_list", e.into()))?
            .iter()
            .map(|row| {
                let name = row.name.clone();
                (row.bridge_id.clone(), BridgeInfo { name })
            })
            .collect();
        Ok(Self {
            instance_id: instance_id.to_string(),
            topics,
            flows,
            bridges,
        })
    }
}

/// What one caller may see.
struct Access {
    readable: HashSet<String>,
    existing: HashSet<String>,
    all_visible: bool,
    org_admin: bool,
    topics_visible: u32,
    topics_total: u32,
}

impl Access {
    /// Blocking.
    fn of(
        svc: &bus::BusService,
        bctx: &bus::BusCallContext,
        org_admin: bool,
        catalog: &Catalog,
    ) -> Self {
        let mut cache = TopicAccessCache::default();
        let readable: HashSet<String> = catalog
            .topics
            .iter()
            .filter(|t| cache.get(svc, bctx, t).0)
            .cloned()
            .collect();
        let existing: HashSet<String> = catalog.topics.iter().cloned().collect();
        // Counted as the topic list counts them: no technical topics.
        let user_topics = |name: &&String| {
            !name.starts_with(dlq::DLQ_TOPIC_PREFIX) && !name.starts_with(topics::RESERVED_PREFIX)
        };
        Self {
            all_visible: readable.len() == existing.len(),
            topics_visible: readable.iter().filter(user_topics).count() as u32,
            topics_total: existing.iter().filter(user_topics).count() as u32,
            readable,
            existing,
            org_admin,
        }
    }

    /// Whether what has no topic of its own to check is shown.
    fn sees_everything(&self) -> bool {
        self.all_visible && self.org_admin
    }

    fn topic(&self, name: &str) -> bool {
        self.readable.contains(name) || (!self.existing.contains(name) && self.sees_everything())
    }

    /// Flows belong to the organization, not to an instance: a measurement of
    /// one is shown only when every bus node of the definition that ran (its
    /// `binding`, `metrics::traffic::flow_binding`) names a topic of THIS
    /// instance the caller may read - whatever the flow reads now, and whether
    /// or not it still exists. One with no bus node, or without a binding (a
    /// row counted before runs were bound, a flow whose topics did not fit),
    /// only to a caller who sees everything; how many topics of this instance
    /// the caller reads says nothing about other instances.
    fn flow(&self, catalog: &Catalog, binding: Option<&str>) -> bool {
        match binding.and_then(crate::metrics::traffic::binding_refs) {
            Some(refs) if !refs.is_empty() => refs.iter().all(|(instance, topic)| {
                *instance == catalog.instance_id && self.readable.contains(topic)
            }),
            _ => self.sees_everything(),
        }
    }

    /// Whether the name and the step labels of `flow` are shown. They are
    /// the ones of the definition as it is now, and every row of the flow id
    /// is listed under them, whichever definition counted it: a caller who
    /// may see the runs of an older definition but not the ones of the
    /// current one would learn what the flow became. Such a caller gets the
    /// ids alone.
    fn names(&self, catalog: &Catalog, flow: &FlowInfo) -> bool {
        self.flow(catalog, flow.binding.as_deref())
    }

    fn row(&self, catalog: &Catalog, kind: TrafficKind, subject: &[String]) -> bool {
        let Some(first) = subject.first() else {
            return false;
        };
        if first == OTHER_SUBJECT {
            return self.sees_everything();
        }
        match kind {
            TrafficKind::Publish => self.topic(first),
            TrafficKind::Consume | TrafficKind::Fetch => {
                !subject.get(1).is_some_and(|group| is_hidden_group(group)) && self.topic(first)
            }
            TrafficKind::Flow | TrafficKind::Step => {
                self.flow(catalog, subject.get(2).map(String::as_str))
            }
            // (bridge, route, topic): the topic the route had when the traffic
            // was counted, not the one it has now. A row counted before the
            // topic was part of the key cannot tell which it was.
            TrafficKind::BridgeOut | TrafficKind::BridgeIn => match subject.get(2) {
                Some(topic) => self.topic(topic),
                None => self.sees_everything(),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// The overview
// ---------------------------------------------------------------------------

/// Figures of the overview read once and shared by everybody who asks in one
/// round. A value is computed by the first caller allowed to see it; every
/// later one asks only for topics they may read too.
#[derive(Default)]
struct OverviewCache {
    bytes: HashMap<String, u64>,
    dlq: HashMap<String, DlqStats>,
    groups: HashMap<(String, String), BusGroupStatsWire>,
}

/// The inputs of the overview that do not depend on the caller.
struct Overview {
    topics: Vec<topics::TopicConfig>,
    groups: Vec<repository::DbBusGroup>,
    keys: KeyGroupNames,
    /// Publish rates of the cluster; `None`: those of this node.
    rates: Option<HashMap<String, (u64, u64)>>,
}

impl Overview {
    /// Blocking.
    fn load(
        svc: &bus::BusService,
        db: &DbPool,
        org_id: &str,
        rates: Option<HashMap<String, (u64, u64)>>,
    ) -> Result<Self, ProtocolError> {
        let mut topics =
            topics::list_topics(db, svc.instance_id(), org_id).map_err(map_bus_error)?;
        // The topics of the bridges are the broker's own, not a figure of the
        // overview.
        topics.retain(|t| !t.name.starts_with(topics::BRIDGE_TOPIC_PREFIX));
        let groups = repository::bus_group_list(svc.local_db(), org_id)
            .map_err(|e| db_err("bus_group_list", e))?;
        Ok(Self {
            topics,
            groups,
            keys: KeyGroupNames::load(db)?,
            rates,
        })
    }

    /// The overview as `access` may see it. Blocking.
    fn snapshot(
        &self,
        svc: &bus::BusService,
        bctx: &bus::BusCallContext,
        access: &Access,
        cache: &mut OverviewCache,
    ) -> BusStatsSnapshotWire {
        let org_id = &bctx.org_id;
        let visible: Vec<&topics::TopicConfig> = self
            .topics
            .iter()
            .filter(|t| access.readable.contains(&t.name))
            .collect();
        // Groups as the group list shows them: hidden `tf-*` ones and those of
        // topics the caller may not read are dropped, so every figure derived
        // from them agrees with that list.
        let groups: Vec<&repository::DbBusGroup> = self
            .groups
            .iter()
            .filter(|g| !is_hidden_group(&g.group_id) && access.readable.contains(&g.topic))
            .collect();
        let mut lag_by_topic: HashMap<&str, u64> = HashMap::new();
        let mut groups_wire = Vec::with_capacity(groups.len());
        for row in &groups {
            let wire = cache
                .groups
                .entry((row.group_id.clone(), row.topic.clone()))
                .or_insert_with(|| {
                    // Read without a consumer session (`BusService::group_lag`):
                    // opening a consumer would overwrite the group's
                    // `commit_mode`. A group this node cannot measure keeps
                    // `None` and stays out of the per-topic sum.
                    let lag_total = group_lag_total(svc, bctx, &row.group_id, &row.topic);
                    let (key_name, key_gone) = self.keys.of(&row.group_id);
                    // The trend is derived from the same lag, so it is shown
                    // only with it.
                    let trend = if lag_total.is_some() {
                        svc.lag_trend(org_id, &row.group_id, &row.topic)
                    } else {
                        bus::lag_history::LagTrend::default()
                    };
                    BusGroupStatsWire {
                        group: row.group_id.clone(),
                        topic: row.topic.clone(),
                        lag_total,
                        paused: row.paused,
                        lag_rising_since_ms: trend.rising_since_ms,
                        consume_rate_per_min: trend.consume_rate_per_min,
                        key_name,
                        key_gone,
                    }
                })
                .clone();
            // Nothing reads for a key that is gone: what waits for its group
            // waits for nobody, so it is no topic's backlog.
            if let (Some(lag), false) = (wire.lag_total, wire.key_gone) {
                *lag_by_topic.entry(row.topic.as_str()).or_insert(0) += lag;
            }
            groups_wire.push(wire);
        }

        let dlq_since_ms = bus::now_ms() - DLQ_RECENT_WINDOW_MS;
        // The DLQs that exist, from the list already in hand.
        let existing: HashSet<&str> = self.topics.iter().map(|t| t.name.as_str()).collect();
        let mut topics_wire = Vec::with_capacity(visible.len());
        let mut total_lag = 0u64;
        let mut total_dlq_depth = 0u64;
        let mut total_bytes_on_disk = 0u64;
        // DLQ topics are listed as their own rows too: their bytes are real
        // disk usage. A DLQ topic has no DLQ of its own, so its `dlq_depth` is
        // 0 and it never feeds `total_dlq_depth`.
        for cfg in &visible {
            let (msgs_in_per_sec, bytes_in_per_sec) = match &self.rates {
                Some(rates) => rates.get(&cfg.name).copied().unwrap_or((0, 0)),
                None => svc.topic_rates(org_id, &cfg.name),
            };
            let bytes_on_disk = *cache.bytes.entry(cfg.name.clone()).or_insert_with(|| {
                svc.topic_partition_stats(bctx, &cfg.name)
                    .map(|parts| parts.iter().map(|s| s.size_bytes).sum())
                    .unwrap_or(0)
            });
            let lag = lag_by_topic.get(cfg.name.as_str()).copied().unwrap_or(0);
            let dlq = if cfg.name.starts_with(dlq::DLQ_TOPIC_PREFIX)
                || !existing.contains(dlq::dlq_topic_name(&cfg.name).as_str())
            {
                DlqStats::default()
            } else {
                *cache.dlq.entry(cfg.name.clone()).or_insert_with(|| {
                    match svc.dlq_recency(bctx, &dlq::dlq_topic_name(&cfg.name), dlq_since_ms) {
                        Ok(r) => DlqStats {
                            depth: r.waiting,
                            arrived_since: r.arrived_since,
                            last_at_ms: r.last_arrival_ms,
                        },
                        Err(_) => DlqStats::default(),
                    }
                })
            };
            total_lag += lag;
            total_dlq_depth += dlq.depth;
            total_bytes_on_disk += bytes_on_disk;
            topics_wire.push(BusTopicStatsWire {
                topic: cfg.name.clone(),
                msgs_in_per_sec: msgs_in_per_sec.min(u32::MAX as u64) as u32,
                bytes_in_per_sec,
                total_bytes_on_disk: bytes_on_disk,
                total_lag: lag,
                dlq_depth: dlq.depth,
                dlq_last_hour: dlq.arrived_since,
                dlq_last_at_ms: dlq.last_at_ms,
            });
        }

        BusStatsSnapshotWire {
            topic_count: visible.len() as u32,
            dlq_topic_count: visible
                .iter()
                .filter(|t| t.name.starts_with(dlq::DLQ_TOPIC_PREFIX))
                .count() as u32,
            partition_count_total: visible.iter().map(|t| t.partitions).sum(),
            group_count: groups.len() as u32,
            paused_group_count: groups.iter().filter(|g| g.paused).count() as u32,
            total_msgs_in_per_sec: topics_wire
                .iter()
                .fold(0u32, |acc, t| acc.saturating_add(t.msgs_in_per_sec)),
            total_bytes_in_per_sec: topics_wire.iter().map(|t| t.bytes_in_per_sec).sum(),
            total_bytes_on_disk,
            total_lag,
            total_dlq_depth,
            topics: topics_wire,
            groups: groups_wire,
        }
    }
}

pub(super) async fn stats_snapshot_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    let bctx = bus_ctx(&g);
    let org_admin = is_org_admin(ctx);
    let db = ctx.state.db.clone();
    let snapshot = run_blocking(move || {
        let catalog = Catalog::load(&db, g.svc.instance_id(), &g.org_id)?;
        let overview = Overview::load(&g.svc, &db, &g.org_id, None)?;
        let access = Access::of(&g.svc, &bctx, org_admin, &catalog);
        Ok(overview.snapshot(&g.svc, &bctx, &access, &mut OverviewCache::default()))
    })
    .await?;
    Ok(BusPayload::StatsSnapshotResponse { snapshot })
}

// ---------------------------------------------------------------------------
// The question
// ---------------------------------------------------------------------------

/// A validated scope.
#[derive(Debug, Clone)]
struct Scope {
    filter: TrafficFilter,
    per_node: bool,
    series: bool,
    series_of: Vec<SeriesKey>,
}

fn parse_kind(kind: &str) -> Result<TrafficKind, ProtocolError> {
    TrafficKind::parse(kind).ok_or_else(|| invalid_query("unknown kind"))
}

fn short(parts: &[String]) -> bool {
    parts.len() <= MAX_SUBJECT_PARTS && parts.iter().all(|p| p.len() <= MAX_TEXT)
}

fn parse_scope(wire: &BusStatsScopeWire, instance_id: &str) -> Result<Scope, ProtocolError> {
    if wire.nodes.len() > MAX_SCOPE_NODES || wire.nodes.iter().any(|n| n.len() > MAX_TEXT) {
        return Err(invalid_query("too many nodes"));
    }
    if wire.kinds.len() > 16 || !short(&wire.subject_prefix) {
        return Err(invalid_query("filter too long"));
    }
    if wire.series_of.len() > MAX_SERIES || !wire.series_of.iter().all(|k| short(&k.subject)) {
        return Err(invalid_query("too many series"));
    }
    let kinds = wire
        .kinds
        .iter()
        .map(|k| parse_kind(k))
        .collect::<Result<Vec<_>, _>>()?;
    let series_of = wire
        .series_of
        .iter()
        .map(|StatsSeriesKeyWire { kind, subject }| {
            Ok(SeriesKey {
                kind: parse_kind(kind)?,
                subject: subject.clone(),
            })
        })
        .collect::<Result<Vec<_>, ProtocolError>>()?;
    Ok(Scope {
        filter: TrafficFilter {
            kinds,
            subject: (!wire.subject_prefix.is_empty()).then(|| wire.subject_prefix.clone()),
            instance_id: Some(instance_id.to_string()),
            nodes: wire.nodes.clone(),
        },
        per_node: wire.group_by_node,
        series: wire.series,
        series_of,
    })
}

impl Scope {
    fn query(&self, org_id: &str, from_ms: i64, to_ms: i64) -> TrafficQuery {
        TrafficQuery {
            org_id: org_id.to_string(),
            filter: self.filter.clone(),
            from_ms,
            to_ms,
            resolution_ms: None,
            per_node: self.per_node,
            series_keys: if self.series {
                self.series_of.clone()
            } else {
                Vec::new()
            },
            cut: None,
        }
    }

    /// The series are chosen from the rows of a first answer.
    fn wants_top_series(&self) -> bool {
        self.series && self.series_of.is_empty()
    }
}

/// The keys of the rows with the most calls, the nodes added up.
fn top_series(rows: &[TrafficRow]) -> Vec<SeriesKey> {
    let mut calls: BTreeMap<(TrafficKind, &[String]), u64> = BTreeMap::new();
    for row in rows {
        *calls.entry((row.kind, &row.subject)).or_default() += row.totals.calls;
    }
    let mut keys: Vec<_> = calls.into_iter().collect();
    keys.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    keys.truncate(TOP_SERIES);
    keys.into_iter()
        .map(|((kind, subject), _)| SeriesKey {
            kind,
            subject: subject.to_vec(),
        })
        .collect()
}

/// The subject a row is shown under: a flow or a step by its first two
/// parts, without the binding of the definition that ran.
fn shown_subject(kind: TrafficKind, subject: &[String]) -> Vec<String> {
    match kind {
        TrafficKind::Flow | TrafficKind::Step if subject.len() > 2 => subject[..2].to_vec(),
        _ => subject.to_vec(),
    }
}

/// The rows of `answer` the caller may see, each under [`shown_subject`]: the
/// rows of one flow (or step) counted under several definitions add up to one,
/// of the definitions the caller may see.
fn visible_rows(answer: &ClusterAnswer, catalog: &Catalog, access: &Access) -> Vec<TrafficRow> {
    let mut rows: BTreeMap<(TrafficKind, Vec<String>, Option<String>), Totals> = BTreeMap::new();
    for row in answer
        .traffic
        .iter()
        .flat_map(|t| &t.rows)
        .filter(|row| access.row(catalog, row.kind, &row.subject))
    {
        let key = (
            row.kind,
            shown_subject(row.kind, &row.subject),
            row.node_id.clone(),
        );
        match rows.get_mut(&key) {
            Some(totals) => totals.merge(&row.totals),
            None => {
                rows.insert(key, row.totals.clone());
            }
        }
    }
    rows.into_iter()
        .map(|((kind, subject, node_id), totals)| TrafficRow {
            kind,
            subject,
            node_id,
            totals,
        })
        .collect()
}

/// The series points of `answer` the caller may see, as [`visible_rows`].
fn visible_points(answer: &ClusterAnswer, catalog: &Catalog, access: &Access) -> Vec<TrafficPoint> {
    type Key = (i64, TrafficKind, Vec<String>, Option<String>);
    let mut points: BTreeMap<Key, Totals> = BTreeMap::new();
    for point in answer
        .traffic
        .iter()
        .flat_map(|t| &t.series)
        .filter(|point| access.row(catalog, point.kind, &point.subject))
    {
        let key = (
            point.t_ms,
            point.kind,
            shown_subject(point.kind, &point.subject),
            point.node_id.clone(),
        );
        match points.get_mut(&key) {
            Some(totals) => totals.merge(&point.totals),
            None => {
                points.insert(key, point.totals.clone());
            }
        }
    }
    points
        .into_iter()
        .map(|((t_ms, kind, subject, node_id), totals)| TrafficPoint {
            t_ms,
            kind,
            subject,
            node_id,
            totals,
        })
        .collect()
}

async fn cluster_answer(
    g: &Gate,
    db: &DbPool,
    query: TrafficQuery,
    cancel: CancellationToken,
) -> Result<ClusterAnswer, &'static str> {
    g.svc
        .stats_cluster_query(
            db.clone(),
            ClusterQuery {
                org_id: g.org_id.clone(),
                traffic: Some(query),
                rate_topics: Vec::new(),
                bridges: false,
                ship: true,
                peer_timeout: None,
                cancel,
            },
        )
        .await
}

/// A rounded mean or a percentile, only when something was measured.
fn measured(count: u64, value: impl FnOnce() -> u64) -> Option<u64> {
    (count > 0).then(value)
}

/// Percentile `q` of `hist`, never above `max`, the largest value measured.
/// The scale gives the middle of the bucket the percentile falls into, and that
/// middle can lie above every value in the bucket: payloads of 142 B fall into
/// [128, 256), whose middle is 192 B, so without the cap the screen and the CSV
/// showed a size p50 of 0.2 KB next to a maximum of 0.1 KB.
fn percentile_within<S: Scale>(hist: &Histogram<S>, q: f64, max: u64) -> u64 {
    hist.percentile(q).min(max)
}

/// The mean message size of a row: counted bytes over counted records, the
/// plain quotient. Bytes and records cover every publish the caller passed,
/// refused ones included (PLAN-TB05 §4.1), while the size histogram (`sized`
/// entries) and `size_max` hold only what was taken. So the mean is not capped
/// at the maximum: a topic with a 4096 B limit that took 1024 B and 3072 B and
/// refused 8192 B has a mean of 4096 B (12288 B over 3 records) next to a
/// maximum of 3072 B, and capping it showed 3072 B, which is neither the mean
/// of all attempts nor the mean of the accepted ones (2048 B). The screen and
/// the CSV say which figure covers what. A row without records (a flow step,
/// one size per run) divides by its sizes.
fn mean_size(totals: &Totals, sized: u64) -> u64 {
    let count = if totals.records > 0 {
        totals.records
    } else {
        sized
    };
    (totals.bytes + count / 2).checked_div(count).unwrap_or(0)
}

fn row_wire(catalog: &Catalog, access: &Access, row: &TrafficRow) -> StatsRowWire {
    let totals: &Totals = &row.totals;
    let (sizes, durations) = (totals.size_hist(), totals.dur_hist());
    let (sized, timed) = (sizes.total(), durations.total());
    let mean = |sum: u64, count: u64| (sum + count / 2).checked_div(count).unwrap_or(0);
    let first = row.subject.first().map(String::as_str).unwrap_or_default();
    let second = row.subject.get(1);
    let (label, detail) = match row.kind {
        TrafficKind::Flow | TrafficKind::Step => {
            let flow = catalog
                .flows
                .get(first)
                .filter(|flow| access.names(catalog, flow));
            let step = (row.kind == TrafficKind::Step)
                .then(|| flow.zip(second).and_then(|(f, id)| f.steps.get(id)))
                .flatten();
            (flow.map(|f| f.name.clone()), step.cloned())
        }
        // The detail is the topic the traffic was counted on.
        TrafficKind::BridgeOut | TrafficKind::BridgeIn => (
            catalog.bridges.get(first).map(|b| b.name.clone()),
            row.subject.get(2).cloned(),
        ),
        _ => (None, None),
    };
    StatsRowWire {
        kind: row.kind.as_str().to_string(),
        subject: row.subject.clone(),
        label,
        detail,
        node_id: row.node_id.clone(),
        calls: totals.calls,
        records: totals.records,
        errors: totals.errors,
        bytes: totals.bytes,
        size_avg: measured(sized, || mean_size(totals, sized)),
        size_max: measured(sized, || totals.size_max),
        size_p50: measured(sized, || percentile_within(&sizes, 0.5, totals.size_max)),
        size_p95: measured(sized, || percentile_within(&sizes, 0.95, totals.size_max)),
        dur_avg_us: measured(timed, || mean(totals.dur_sum_us, timed)),
        dur_p50_us: measured(timed, || {
            percentile_within(&durations, 0.5, totals.dur_max_us)
        }),
        dur_p95_us: measured(timed, || {
            percentile_within(&durations, 0.95, totals.dur_max_us)
        }),
        dur_p99_us: measured(timed, || {
            percentile_within(&durations, 0.99, totals.dur_max_us)
        }),
        dur_max_us: measured(timed, || totals.dur_max_us),
    }
}

fn history_code(source: HistorySource) -> &'static str {
    match source {
        HistorySource::Nodes => "nodes",
        HistorySource::Shared => "shared",
        HistorySource::SharedUnavailable => "shared_unavailable",
        HistorySource::SharedSlow => "shared_slow",
    }
}

fn node_wire(
    node_id: &str,
    labels: &HashMap<String, String>,
    reason: Option<String>,
) -> StatsNodeWire {
    StatsNodeWire {
        node_id: node_id.to_string(),
        node_label: labels.get(node_id).cloned().unwrap_or_default(),
        reason,
        peer_version: None,
        required_version: None,
    }
}

/// The nodes an answer says nothing about, of those the scope asks for.
fn missing_wire(
    missing: &[NodeMissing],
    asked: &[String],
    labels: &HashMap<String, String>,
) -> Vec<StatsNodeWire> {
    missing
        .iter()
        .filter(|m| asked.is_empty() || asked.contains(&m.node_id))
        .map(|m| {
            let mut wire = node_wire(&m.node_id, labels, Some(m.reason.clone()));
            // A node that refused the question for its version says which
            // one it speaks: the GUI names the node to update.
            if let Some(version) = m.version {
                wire.peer_version = Some(version);
                wire.required_version = Some(crate::metrics::traffic::cluster::WIRE_VERSION);
            }
            wire
        })
        .collect()
}

fn labels_of(ctx: &HandlerContext, answer: &ClusterAnswer) -> HashMap<String, String> {
    let ids: Vec<String> = answer
        .nodes_answered
        .iter()
        .chain(answer.nodes_missing.iter().map(|m| &m.node_id))
        .cloned()
        .collect();
    node_labels(&ctx.state, &ids)
}

fn alarm_wire(node: &str, labels: &HashMap<String, String>, alarm: &ShipAlarm) -> StatsAlarmWire {
    StatsAlarmWire {
        node_id: node.to_string(),
        node_label: labels.get(node).cloned().unwrap_or_default(),
        source: serde_json::to_value(alarm.source)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
        code: alarm.code.clone(),
        class: alarm.class.clone(),
        detail: alarm.detail.clone(),
        since_ms: alarm.since_ms,
        failures: alarm.failures,
    }
}

/// The answer of the cluster as `access` may see it. `series_from` carries the
/// series when they took a second question.
#[allow(clippy::too_many_arguments)]
fn answer_wire(
    scope: &Scope,
    catalog: &Catalog,
    access: &Access,
    answer: &ClusterAnswer,
    series_from: &ClusterAnswer,
    labels: &HashMap<String, String>,
    (from_ms, to_ms): (i64, i64),
) -> BusStatsAnswerWire {
    let rows = visible_rows(answer, catalog, access)
        .iter()
        .map(|row| row_wire(catalog, access, row))
        .collect();
    let series: Vec<StatsPointWire> = visible_points(series_from, catalog, access)
        .into_iter()
        // A live range ends in the minute being counted, so it may straddle one
        // bucket more than a chart draws.
        .take((MAX_POINTS as usize + 1) * MAX_SERIES * scope_nodes(answer))
        .map(|point| {
            let durations = point.totals.dur_hist();
            StatsPointWire {
                at_ms: point.t_ms,
                kind: point.kind.as_str().to_string(),
                subject: point.subject.clone(),
                node_id: point.node_id.clone(),
                calls: point.totals.calls,
                records: point.totals.records,
                errors: point.totals.errors,
                bytes: point.totals.bytes,
                dur_p95_us: measured(durations.total(), || {
                    percentile_within(&durations, 0.95, point.totals.dur_max_us)
                }),
            }
        })
        .collect();
    let alarms = if access.org_admin {
        answer
            .ship
            .iter()
            .flat_map(|(node, state)| state.alarms.iter().map(move |alarm| (node, alarm)))
            .map(|(node, alarm)| alarm_wire(node, labels, alarm))
            .collect()
    } else {
        Vec::new()
    };
    BusStatsAnswerWire {
        from_ms,
        to_ms,
        resolution_ms: series_from.traffic.as_ref().map_or(0, |t| t.bucket_ms),
        rows,
        series,
        history: history_code(answer.history).to_string(),
        nodes_answered: answer
            .nodes_answered
            .iter()
            .map(|id| node_wire(id, labels, None))
            .collect(),
        nodes_missing: missing_wire(&answer.nodes_missing, &scope.filter.nodes, labels),
        alarms,
        topics_visible: access.topics_visible,
        topics_total: access.topics_total,
        error: answer.traffic_error.clone(),
        // The figures and the chart are read as one: the later start of the two.
        covered_from_ms: [answer, series_from]
            .iter()
            .filter_map(|a| a.traffic.as_ref().and_then(|t| t.covered_from_ms))
            .max(),
        series_error: None,
    }
}

/// How many series one key can have: one, or one per node that answered.
fn scope_nodes(answer: &ClusterAnswer) -> usize {
    answer.nodes_answered.len().max(1)
}

/// The answer when the membership of the instance cannot be read.
fn unknown_membership(access: &Access, (from_ms, to_ms): (i64, i64)) -> BusStatsAnswerWire {
    BusStatsAnswerWire {
        from_ms,
        to_ms,
        history: "nodes".to_string(),
        nodes_missing: vec![node_wire(
            "",
            &HashMap::new(),
            Some("membership_unknown".to_string()),
        )],
        topics_visible: access.topics_visible,
        topics_total: access.topics_total,
        error: Some("membership_unknown".to_string()),
        ..Default::default()
    }
}

/// Adds `more` to the nodes an answer misses, each node once.
fn add_missing(missing: &mut Vec<NodeMissing>, more: Vec<NodeMissing>) {
    for node in more {
        if !missing.iter().any(|m| m.node_id == node.node_id) {
            missing.push(node);
        }
    }
}

/// Folds the second question of a query (the series of the top rows) into the
/// answer of the first: a node that did not answer it is missing from the
/// whole answer, not listed as answered, and a second question that could not
/// be asked at all makes the answer incomplete. The series' answer, when
/// there is one.
fn second_round(
    first: &mut ClusterAnswer,
    second: Result<ClusterAnswer, &'static str>,
) -> Option<ClusterAnswer> {
    match second {
        Ok(second) => {
            add_missing(&mut first.nodes_missing, second.nodes_missing.clone());
            if first.traffic_error.is_none() {
                first.traffic_error = second.traffic_error.clone();
            }
            let missing: HashSet<&str> = first
                .nodes_missing
                .iter()
                .map(|m| m.node_id.as_str())
                .collect();
            first
                .nodes_answered
                .retain(|node| !missing.contains(node.as_str()));
            Some(second)
        }
        Err(reason) => {
            add_missing(&mut first.nodes_missing, vec![NodeMissing::new("", reason)]);
            first
                .traffic_error
                .get_or_insert_with(|| reason.to_string());
            None
        }
    }
}

/// A ranking and the series of its top rows.
struct Ranked {
    answer: ClusterAnswer,
    /// The answer of the series question, when there was one.
    series: Option<ClusterAnswer>,
    /// Why the series asked for are left out (`BusStatsAnswerWire::series_error`).
    series_error: Option<&'static str>,
}

/// Whether the series were read from what the ranking was read from: the
/// files of the nodes both times (whether the database was away or slow, or
/// not configured), or the same database with the same nodes from their whole
/// files. A database that went away between the two questions leaves the
/// files, which may no longer keep the buckets of the ranking's cut; one that
/// came back, another database, or a node whose marks now belong to another
/// database, reads other rows.
fn same_reading(ranking: &ClusterAnswer, series: &ClusterAnswer) -> bool {
    let files = |answer: &ClusterAnswer| answer.history != HistorySource::Shared;
    if files(ranking) && files(series) {
        return true;
    }
    ranking.history == series.history
        && ranking.database == series.database
        && ranking.foreign == series.foreign
}

/// Asks `ask` for the ranking, then for the series of the top rows the caller
/// may see, on the ranking's cut. When the series were not read from what the
/// ranking was (`same_reading`), both are asked once more, the ranking cut
/// by what is there now; when they still differ, the series are left out and
/// said to be unavailable, and the ranking stands alone. `None` when the
/// membership of the instance cannot be read.
async fn ranked<F, Fut>(
    ask: F,
    query: TrafficQuery,
    scope: &Scope,
    catalog: &Catalog,
    access: &Access,
) -> Option<Ranked>
where
    F: Fn(TrafficQuery) -> Fut,
    Fut: std::future::Future<Output = Result<ClusterAnswer, &'static str>>,
{
    let mut again = true;
    loop {
        let mut answer = ask(query.clone()).await.ok()?;
        let picked = if scope.wants_top_series() {
            top_series(&visible_rows(&answer, catalog, access))
        } else {
            Vec::new()
        };
        let Some(series_query) = series_question(query.clone(), &answer, picked) else {
            return Some(Ranked {
                answer,
                series: None,
                series_error: None,
            });
        };
        let second = ask(series_query).await;
        if second
            .as_ref()
            .is_ok_and(|series| !same_reading(&answer, series))
        {
            if std::mem::take(&mut again) {
                continue;
            }
            return Some(Ranked {
                answer,
                series: None,
                series_error: Some("series_unavailable"),
            });
        }
        let series = second_round(&mut answer, second);
        return Some(Ranked {
            answer,
            series,
            series_error: None,
        });
    }
}

/// What the caller may see now. Blocking work, off the async thread.
async fn caller_view(
    ctx: &HandlerContext,
    g: &Gate,
) -> Result<(Arc<Catalog>, Arc<Access>), ProtocolError> {
    let db = ctx.state.db.clone();
    let org_admin = is_org_admin(ctx);
    let (g, bctx) = (g.clone(), bus_ctx(g));
    run_blocking(move || {
        let catalog = Catalog::load(&db, g.svc.instance_id(), &g.org_id)?;
        let access = Access::of(&g.svc, &bctx, org_admin, &catalog);
        Ok((Arc::new(catalog), Arc::new(access)))
    })
    .await
}

/// The question of the series `picked` from the rows of `ranked`: cut as the
/// rows were (the same rows, buckets and end, whatever the clock says by
/// now), so the series add up with the rows. `None` when nothing was picked.
fn series_question(
    mut query: TrafficQuery,
    ranked: &ClusterAnswer,
    picked: Vec<SeriesKey>,
) -> Option<TrafficQuery> {
    if picked.is_empty() {
        return None;
    }
    query.series_keys = picked;
    query.cut = ranked.cut;
    Some(query)
}

pub(super) async fn stats_query_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    scope: BusStatsScopeWire,
    from_ms: i64,
    to_ms: i64,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_read(ctx, instance_id)?;
    if from_ms < 0 || to_ms <= from_ms || to_ms - from_ms > MAX_RANGE_MS {
        return Err(invalid_query("range"));
    }
    let scope = parse_scope(&scope, g.svc.instance_id())?;
    let (catalog, access) = caller_view(ctx, &g).await?;
    let query = scope.query(&g.org_id, from_ms, to_ms);
    let (gate, db) = (&g, &ctx.state.db);
    let ask = move |query| cluster_answer(gate, db, query, CancellationToken::new());
    let Some(ranked) = ranked(ask, query, &scope, &catalog, &access).await else {
        return Ok(BusPayload::StatsQueryResponse {
            answer: unknown_membership(&access, (from_ms, to_ms)),
        });
    };
    let labels = labels_of(ctx, &ranked.answer);
    Ok(BusPayload::StatsQueryResponse {
        answer: ranked_wire(
            &scope,
            &catalog,
            &access,
            &ranked,
            &labels,
            (from_ms, to_ms),
        ),
    })
}

/// [`answer_wire`] of a ranking and its series.
fn ranked_wire(
    scope: &Scope,
    catalog: &Catalog,
    access: &Access,
    ranked: &Ranked,
    labels: &HashMap<String, String>,
    range: (i64, i64),
) -> BusStatsAnswerWire {
    let mut wire = answer_wire(
        scope,
        catalog,
        access,
        &ranked.answer,
        ranked.series.as_ref().unwrap_or(&ranked.answer),
        labels,
        range,
    );
    wire.series_error = ranked.series_error.map(str::to_string);
    wire
}

/// The SQL of the shared statistics history for a database the node does not
/// manage, next to the one of the message journal (`bus_log.rs`).
pub(super) async fn stats_external_script_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    schema: &str,
    role: &str,
) -> Result<BusPayload, ProtocolError> {
    let _g = gate_bridge(ctx, instance_id)?;
    let schema = match schema.trim() {
        "" => "tentabus",
        schema => schema,
    };
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let script =
            crate::metrics::traffic::pg::external_script(schema, role.trim(), bus::now_ms())
                .map_err(|e| ProtocolError::bad_request(format!("bus.bridge_invalid: {e}")))?;
        Ok(BusPayload::StatsExternalScriptResponse { script })
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (schema, role);
        Err(ProtocolError::bad_request("bus.stats_unsupported_platform"))
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// What a save asks for.
pub(super) struct SettingsChange {
    pub enabled: bool,
    pub storage: String,
    pub pg_bridge_id: Option<String>,
    pub minute_retention_hours: u32,
    pub hour_retention_days: u32,
}

/// The settings hold for every organization and the shared database receives
/// the rows of all of them, so changing them is the platform's business.
fn is_platform_admin(ctx: &HandlerContext) -> bool {
    SessionAuthKind::Admin.session_satisfies(&ctx.session)
}

/// Why `row` cannot carry the shared history, as an alarm code of the shipper.
fn pg_problem(row: &DbBusBridge, env: NodeEnvironment) -> Option<String> {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        crate::metrics::traffic::ship::pg_journal(row, env)
            .err()
            .map(|e| e.code)
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (row, env);
        Some("pg_bridge_unusable".to_string())
    }
}

/// The configuration and the PostgreSQL settings of a journal bridge on
/// PostgreSQL; `None` for every other bridge.
fn pg_journal_of(row: &DbBusBridge) -> Option<(BridgeConfig, PgSettings)> {
    let config = BridgeConfig::from_row(row).ok()?;
    if config.kind != BridgeKind::MessageLog {
        return None;
    }
    let journal = JournalSettings::parse(&config.endpoint, &config.auth).ok()?;
    Some((config, journal.postgres?))
}

fn pg_bridge_wire(row: &DbBusBridge, env: NodeEnvironment) -> BusStatsPgBridgeWire {
    let mut wire = BusStatsPgBridgeWire {
        bridge_id: row.bridge_id.clone(),
        name: row.name.clone(),
        environment: row.environment.clone(),
        enabled: row.enabled,
        problem: pg_problem(row, env),
        ..Default::default()
    };
    if let Some((config, pg)) = pg_journal_of(row) {
        wire.address = supervisor::parse_hosts(&config.endpoint)
            .ok()
            .and_then(|hosts| hosts.first().map(|(host, port)| format!("{host}:{port}")))
            .unwrap_or_default();
        wire.database = pg.database;
        wire.schema = pg.schema;
    }
    wire
}

fn bridge_row(db: &DbPool, chosen: &PgBridgeRef) -> Result<Option<DbBusBridge>, ProtocolError> {
    bridge_store::get(db, &chosen.instance_id, &chosen.org_id, &chosen.bridge_id)
        .map_err(|e| db_err("bus.stats_settings", e.into()))
}

/// What is wrong with taking the shared history's connection from `chosen`, as
/// a stable code.
fn check_pg_bridge(db: &DbPool, chosen: Option<&PgBridgeRef>) -> Result<(), ProtocolError> {
    let refused = |code: &str| {
        Err(ProtocolError::bad_request(format!(
            "bus.stats_invalid_settings: {code}"
        )))
    };
    let Some(chosen) = chosen else {
        return refused("pg_bridge_not_set");
    };
    let Some(row) = bridge_row(db, chosen)? else {
        return refused("pg_bridge_missing");
    };
    match pg_problem(&row, get_node_environment(db)) {
        Some(code) => refused(&code),
        None => Ok(()),
    }
}

/// The stored settings with what the database and this node's file say. The
/// state of the nodes is filled in by the caller.
fn settings_view(db: &DbPool, g: &Gate) -> Result<BusStatsSettingsWire, ProtocolError> {
    let stored = TrafficSettings::load(db);
    let env = get_node_environment(db);
    let instance = g.svc.instance_id();
    let pg_bridge = match &stored.pg_bridge {
        None => None,
        Some(chosen) if chosen.instance_id != instance || chosen.org_id != g.org_id => {
            Some(BusStatsPgBridgeWire {
                elsewhere: true,
                ..Default::default()
            })
        }
        Some(chosen) => Some(match bridge_row(db, chosen)? {
            Some(row) => pg_bridge_wire(&row, env),
            None => BusStatsPgBridgeWire {
                bridge_id: chosen.bridge_id.clone(),
                problem: Some("pg_bridge_missing".to_string()),
                ..Default::default()
            },
        }),
    };
    let candidates = bridge_store::list(db, instance, &g.org_id)
        .map_err(|e| db_err("bus.stats_settings", e.into()))?
        .iter()
        .filter(|row| pg_journal_of(row).is_some())
        .map(|row| pg_bridge_wire(row, env))
        .collect();
    let usage = service::store()
        .map(|store| store.usage())
        .transpose()
        .map_err(|e| db_err("bus.stats_settings", e))?
        .unwrap_or_default();
    Ok(BusStatsSettingsWire {
        enabled: TrafficSettings::load_enabled(db).unwrap_or(true),
        storage: stored.storage.as_str().to_string(),
        minute_retention_hours: stored.minute_retention_hours,
        hour_retention_days: stored.hour_retention_days,
        pg_bridge,
        candidates,
        minute_rows: usage.minute_rows,
        hour_rows: usage.hour_rows,
        file_bytes: usage.file_bytes,
        environment: env.as_str().to_string(),
        ..Default::default()
    })
}

/// [`settings_view`] with how far every node got with PostgreSQL.
async fn settings_answer(
    ctx: &HandlerContext,
    g: Gate,
) -> Result<BusStatsSettingsWire, ProtocolError> {
    let (db, view_g) = (ctx.state.db.clone(), g.clone());
    let mut view = run_blocking(move || settings_view(&db, &view_g)).await?;
    view.can_edit = is_platform_admin(ctx);
    if view.storage != StatsStorage::Postgres.as_str() {
        return Ok(view);
    }
    let asked = ClusterQuery {
        org_id: g.org_id.clone(),
        traffic: None,
        rate_topics: Vec::new(),
        bridges: false,
        ship: true,
        peer_timeout: None,
        cancel: CancellationToken::new(),
    };
    let Ok(answer) = g.svc.stats_cluster_query(ctx.state.db.clone(), asked).await else {
        view.nodes_missing = vec![node_wire(
            "",
            &HashMap::new(),
            Some("membership_unknown".to_string()),
        )];
        return Ok(view);
    };
    let labels = labels_of(ctx, &answer);
    view.nodes = answer
        .ship
        .iter()
        .map(|(node, state)| BusStatsShipNodeWire {
            node_id: node.clone(),
            node_label: labels.get(node).cloned().unwrap_or_default(),
            active: state.active,
            shipped_through_ms: state.shipped_through_minute_ms,
            backlog_rows: state.backlog_minute_rows + state.backlog_hour_rows,
            rows_lost: state.rows_lost_total,
            alarms: state
                .alarms
                .iter()
                .map(|alarm| alarm_wire(node, &labels, alarm))
                .collect(),
        })
        .collect();
    view.nodes_missing = missing_wire(&answer.nodes_missing, &[], &labels);
    Ok(view)
}

pub(super) async fn stats_settings_get_v1(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    let settings = settings_answer(ctx, g).await?;
    Ok(BusPayload::StatsSettingsGetResponse { settings })
}

pub(super) async fn stats_settings_set_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    change: SettingsChange,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_admin(ctx, instance_id)?;
    if !is_platform_admin(ctx) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "platform Admin role required: these settings hold for every organization",
        ));
    }
    let storage = StatsStorage::parse(&change.storage).ok_or_else(|| {
        ProtocolError::bad_request("bus.stats_invalid_settings: storage".to_string())
    })?;
    let (db, save_g) = (ctx.state.db.clone(), g.clone());
    let actor = g.user_id.clone();
    let node_id = ctx.state.local_node_id.clone();
    run_blocking(move || {
        let mut settings = TrafficSettings::load(&db);
        settings.storage = storage;
        settings.minute_retention_hours = change.minute_retention_hours;
        settings.hour_retention_days = change.hour_retention_days;
        let chosen = change.pg_bridge_id.is_some();
        if let Some(bridge_id) = change.pg_bridge_id {
            settings.pg_bridge = Some(PgBridgeRef {
                instance_id: save_g.svc.instance_id().to_string(),
                org_id: save_g.org_id.clone(),
                bridge_id,
            });
        }
        // Checked when it is chosen, and again when the history is switched to
        // it: a kept choice may have gone since.
        if chosen || storage == StatsStorage::Postgres {
            check_pg_bridge(&db, settings.pg_bridge.as_ref())?;
        }
        let switch = if change.enabled { "on" } else { "off" };
        let bridge = settings
            .pg_bridge
            .as_ref()
            .map_or("none", |chosen| chosen.bridge_id.as_str());
        let details = format!(
            "enabled={switch} storage={} minute_retention_hours={} hour_retention_days={} \
             pg_bridge={bridge}",
            settings.storage.as_str(),
            settings.minute_retention_hours,
            settings.hour_retention_days,
        );
        // The audit entry commits with the change: a change that cannot be
        // recorded is not made.
        settings
            .save(&db, change.enabled, |tx| {
                repository::log_audit_tx(
                    tx,
                    Some(&actor),
                    None,
                    "bus.stats.settings_update",
                    Some("stats"),
                    Some(&details),
                    None,
                    Some(&node_id),
                )
            })
            .map_err(|e| match e {
                SettingsError::MinuteRetention => {
                    ProtocolError::bad_request("bus.stats_invalid_settings: minute_retention")
                }
                SettingsError::HourRetention => {
                    ProtocolError::bad_request("bus.stats_invalid_settings: hour_retention")
                }
                SettingsError::PgBridgeMissing => {
                    ProtocolError::bad_request("bus.stats_invalid_settings: pg_bridge_not_set")
                }
                SettingsError::Store(e) => db_err("bus.stats_settings", e),
            })?;
        Ok(())
    })
    .await?;
    let settings = settings_answer(ctx, g).await.map_err(|e| {
        ProtocolError::new(
            e.code,
            format!("bus.stats_settings_saved_unread: {}", e.message),
        )
    })?;
    Ok(BusPayload::StatsSettingsSetResponse { settings })
}

// ---------------------------------------------------------------------------
// The stream
// ---------------------------------------------------------------------------

/// What one watcher asks of the hub.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Wanted {
    interval_ms: u32,
    overview: bool,
    live: Option<BusStatsLiveWire>,
}

/// The overview as the hub last made it: everything its watchers need of it,
/// not yet filtered.
struct OverviewFrame {
    at_ms: i64,
    catalog: Arc<Catalog>,
    overview: Arc<Overview>,
    cache: Arc<parking_lot::Mutex<OverviewCache>>,
    /// Nodes that gave no publish rates.
    rates_missing: Vec<NodeMissing>,
    labels: HashMap<String, String>,
}

/// The last answer of one live question, not yet filtered.
struct LiveFrame {
    at_ms: i64,
    catalog: Arc<Catalog>,
    scope: Scope,
    range: (i64, i64),
    /// `None` when the membership of the instance cannot be read.
    answer: Option<ClusterAnswer>,
    labels: HashMap<String, String>,
    /// The series the question was asked for: those its watchers picked from
    /// the answer before.
    asked: Vec<SeriesKey>,
    /// The answer of a second question, of the series one watcher picked
    /// from `answer` when they were not asked ([`with_own_series`]).
    series: Option<ClusterAnswer>,
}

/// What a hub has to give: the newest overview and the newest answer of every
/// live question, each made on its own schedule.
#[derive(Default, Clone)]
struct Published {
    overview: Option<Arc<OverviewFrame>>,
    live: HashMap<BusStatsLiveWire, Arc<LiveFrame>>,
}

/// The most different live questions (window and scope) one hub answers in a
/// round: each is a question to every node of the instance, so they are not
/// left to the number of open screens. A watcher asking one more is refused.
const MAX_LIVE_QUESTIONS: usize = 8;
/// How many of the live questions of a round are asked at the same time.
const LIVE_CONCURRENCY: usize = 4;

fn too_many_live() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::RateLimited,
        format!(
            "bus.stats_too_many_live: at most {MAX_LIVE_QUESTIONS} different live questions are watched at a time"
        ),
    )
}

fn instance_gone() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::NotAvailable,
        "bus.stats_instance_gone: the instance is no longer running on this node",
    )
}

fn membership_revoked() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::PolicyDenied,
        "bus.stats_membership_revoked: the caller is no longer a member of the organization",
    )
}

#[derive(Default)]
struct Watchers {
    next_id: u64,
    wanted: HashMap<u64, Wanted>,
    /// The series each watcher of a live question picked from the last round.
    series: HashMap<u64, (BusStatsLiveWire, Vec<SeriesKey>)>,
}

impl Watchers {
    /// Whether one more watcher wanting `wanted` fits: a live question nobody
    /// asks yet is one more question of every round.
    fn admits(&self, wanted: &Wanted) -> bool {
        let Some(question) = &wanted.live else {
            return true;
        };
        let mut distinct: HashSet<&BusStatsLiveWire> = self
            .wanted
            .values()
            .filter_map(|w| w.live.as_ref())
            .collect();
        distinct.insert(question);
        distinct.len() <= MAX_LIVE_QUESTIONS
    }
}

/// The one producer of an (organization, instance) while somebody watches it.
struct Hub {
    watchers: parking_lot::Mutex<Watchers>,
    published: watch::Sender<Published>,
    changed: Notify,
    /// Cancelled when the last watcher leaves: what is being made stops there.
    deserted: CancellationToken,
    /// Cancelled when the hub ends on its own (the instance stopped): the
    /// stream of every watcher ends with it.
    ended: CancellationToken,
}

impl Hub {
    fn new() -> Self {
        Self {
            watchers: Default::default(),
            published: watch::Sender::new(Published::default()),
            changed: Notify::new(),
            deserted: CancellationToken::new(),
            ended: CancellationToken::new(),
        }
    }

    /// Ends the hub for every watcher; a later watcher starts a new one.
    fn end(self: &Arc<Self>, key: &HubKey) {
        let mut registry = hubs().lock();
        if registry
            .get(key)
            .is_some_and(|held| Arc::ptr_eq(held, self))
        {
            registry.remove(key);
        }
        drop(registry);
        self.ended.cancel();
    }
}

type HubKey = (String, String);

fn hubs() -> &'static parking_lot::Mutex<HashMap<HubKey, Arc<Hub>>> {
    static HUBS: OnceLock<parking_lot::Mutex<HashMap<HubKey, Arc<Hub>>>> = OnceLock::new();
    HUBS.get_or_init(Default::default)
}

/// A watcher's place in a hub; gone when dropped.
struct Seat {
    key: HubKey,
    hub: Arc<Hub>,
    id: u64,
}

impl Drop for Seat {
    fn drop(&mut self) {
        // Under the registry lock, so nobody joins a hub that is closing.
        let mut registry = hubs().lock();
        let empty = {
            let mut watchers = self.hub.watchers.lock();
            watchers.wanted.remove(&self.id);
            watchers.series.remove(&self.id);
            watchers.wanted.is_empty()
        };
        if empty {
            if registry
                .get(&self.key)
                .is_some_and(|held| Arc::ptr_eq(held, &self.hub))
            {
                registry.remove(&self.key);
            }
            self.hub.deserted.cancel();
        }
        drop(registry);
        self.hub.changed.notify_one();
    }
}

/// Takes a place in the hub of `g`'s organization and instance, starting it
/// when this is the first watcher.
fn join(
    db: &DbPool,
    ctx: &HandlerContext,
    g: &Gate,
    wanted: Wanted,
) -> Result<Seat, ProtocolError> {
    let key = (g.org_id.clone(), g.svc.instance_id().to_string());
    let mut registry = hubs().lock();
    if let Some(hub) = registry.get(&key) {
        if !hub.watchers.lock().admits(&wanted) {
            return Err(too_many_live());
        }
    }
    let mut started = None;
    let hub = registry
        .entry(key.clone())
        .or_insert_with(|| {
            let hub = Arc::new(Hub::new());
            started = Some(hub.clone());
            hub
        })
        .clone();
    let id = {
        let mut watchers = hub.watchers.lock();
        watchers.next_id += 1;
        let id = watchers.next_id;
        watchers.wanted.insert(id, wanted);
        id
    };
    drop(registry);
    match started {
        Some(hub) => {
            let source = Arc::new(LiveSource {
                key: key.clone(),
                ctx: ctx.clone(),
                db: db.clone(),
                g: parking_lot::Mutex::new(g.clone()),
                catalog: Default::default(),
            });
            tokio::spawn(run_hub(hub, key.clone(), source));
        }
        None => hub.changed.notify_one(),
    }
    Ok(Seat { key, hub, id })
}

/// How many watchers the hub of an (organization, instance) has; 0 with no hub.
#[cfg(test)]
pub(super) fn watchers_of(org_id: &str, instance_id: &str) -> usize {
    hubs()
        .lock()
        .get(&(org_id.to_string(), instance_id.to_string()))
        .map_or(0, |hub| hub.watchers.lock().wanted.len())
}

/// What the watchers want: each part at the shortest interval of the watchers
/// that want it.
struct Demand {
    overview: Option<Duration>,
    /// Every distinct live question, with its interval and the series its
    /// watchers picked.
    live: HashMap<BusStatsLiveWire, (Duration, Vec<SeriesKey>)>,
}

impl Hub {
    /// `None` when nobody watches.
    fn demand(&self) -> Option<Demand> {
        let watchers = self.watchers.lock();
        if watchers.wanted.is_empty() {
            return None;
        }
        let every = |w: &Wanted| Duration::from_millis(u64::from(w.interval_ms));
        let mut live: HashMap<BusStatsLiveWire, (Duration, Vec<SeriesKey>)> = HashMap::new();
        for (id, wanted) in &watchers.wanted {
            let Some(question) = &wanted.live else {
                continue;
            };
            let (interval, keys) = live
                .entry(question.clone())
                .or_insert_with(|| (every(wanted), Vec::new()));
            *interval = (*interval).min(every(wanted));
            if let Some((asked, picked)) = watchers.series.get(id) {
                if asked == question {
                    for key in picked {
                        if !keys.contains(key) {
                            keys.push(key.clone());
                        }
                    }
                }
            }
        }
        Some(Demand {
            overview: watchers
                .wanted
                .values()
                .filter(|w| w.overview)
                .map(every)
                .min(),
            live,
        })
    }
}

/// The rates of the topics, added over the cluster.
async fn cluster_rates(
    g: &Gate,
    db: &DbPool,
    topics: &[String],
    cancel: &CancellationToken,
) -> (Option<HashMap<String, (u64, u64)>>, Vec<NodeMissing>) {
    use crate::metrics::traffic::cluster::MAX_RATE_TOPICS;
    let mut rates = HashMap::new();
    let mut missing = Vec::new();
    for chunk in topics.chunks(MAX_RATE_TOPICS) {
        let answer = g
            .svc
            .stats_cluster_query(
                db.clone(),
                ClusterQuery {
                    org_id: g.org_id.clone(),
                    traffic: None,
                    rate_topics: chunk.to_vec(),
                    bridges: false,
                    ship: false,
                    peer_timeout: None,
                    cancel: cancel.clone(),
                },
            )
            .await;
        let Ok(answer) = answer else {
            return (None, vec![NodeMissing::new("", "membership_unknown")]);
        };
        for rate in answer.rates {
            rates.insert(rate.topic, (rate.records_per_s, rate.bytes_per_s));
        }
        // A node that gave the rates of one chunk and not of another is missing
        // from the whole overview.
        add_missing(&mut missing, answer.nodes_missing);
    }
    (Some(rates), missing)
}

/// Where a hub takes what it publishes from: the instance, its database and
/// its nodes in production, a stand-in in a test.
#[async_trait::async_trait]
trait HubSource: Send + Sync {
    fn org_id(&self) -> String;
    fn instance_id(&self) -> String;
    /// Whether the instance runs on this node now (it may have been restarted
    /// since the hub began).
    fn running(&self) -> bool;
    async fn catalog(&self) -> Result<Arc<Catalog>, ProtocolError>;
    /// The inputs of the overview with the publish rates of the cluster, and
    /// the nodes that gave none.
    async fn overview(
        &self,
        cancel: CancellationToken,
    ) -> Result<(Overview, Vec<NodeMissing>), ProtocolError>;
    /// The answer of the cluster to `query`; `None` when the membership of
    /// the instance cannot be read.
    async fn live(&self, query: TrafficQuery, cancel: CancellationToken) -> Option<ClusterAnswer>;
    fn labels(&self, node_ids: &[String]) -> HashMap<String, String>;
}

/// The source of a hub in production. `g` and `ctx` are the first watcher's:
/// they only name the organization and the instance here, what a watcher may
/// see is decided in its own task.
struct LiveSource {
    key: HubKey,
    ctx: HandlerContext,
    db: DbPool,
    g: parking_lot::Mutex<Gate>,
    /// Read at most once per [`MIN_GAP`] for every part of the hub.
    catalog: tokio::sync::Mutex<Option<(tokio::time::Instant, Arc<Catalog>)>>,
}

impl LiveSource {
    fn gate(&self) -> Gate {
        self.g.lock().clone()
    }
}

#[async_trait::async_trait]
impl HubSource for LiveSource {
    fn org_id(&self) -> String {
        self.key.0.clone()
    }

    fn instance_id(&self) -> String {
        self.key.1.clone()
    }

    fn running(&self) -> bool {
        let mut g = self.g.lock();
        match running(&self.key, &g.instance) {
            Some(svc) => {
                g.svc = svc;
                true
            }
            None => false,
        }
    }

    async fn catalog(&self) -> Result<Arc<Catalog>, ProtocolError> {
        let mut held = self.catalog.lock().await;
        if let Some((at, catalog)) = held.as_ref() {
            if at.elapsed() < MIN_GAP {
                return Ok(catalog.clone());
            }
        }
        let (db, g) = (self.db.clone(), self.gate());
        let catalog = Arc::new(
            run_blocking(move || Catalog::load(&db, g.svc.instance_id(), &g.org_id)).await?,
        );
        *held = Some((tokio::time::Instant::now(), catalog.clone()));
        Ok(catalog)
    }

    async fn overview(
        &self,
        cancel: CancellationToken,
    ) -> Result<(Overview, Vec<NodeMissing>), ProtocolError> {
        let (db, g) = (self.db.clone(), self.gate());
        let (load_db, load_g) = (db.clone(), g.clone());
        let mut overview =
            run_blocking(move || Overview::load(&load_g.svc, &load_db, &load_g.org_id, None))
                .await?;
        let topics: Vec<String> = overview.topics.iter().map(|t| t.name.clone()).collect();
        let (rates, missing) = cluster_rates(&g, &db, &topics, &cancel).await;
        overview.rates = rates;
        Ok((overview, missing))
    }

    async fn live(&self, query: TrafficQuery, cancel: CancellationToken) -> Option<ClusterAnswer> {
        cluster_answer(&self.gate(), &self.db, query, cancel)
            .await
            .ok()
    }

    fn labels(&self, node_ids: &[String]) -> HashMap<String, String> {
        node_labels(&self.ctx.state, node_ids)
    }
}

/// One thing a hub makes on its own schedule.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Part {
    Overview,
    Live(BusStatsLiveWire),
}

/// What one making of a part gave.
enum Made {
    Overview(Arc<OverviewFrame>),
    Live(Arc<LiveFrame>),
}

/// The schedule of one part.
struct Slot {
    interval: Duration,
    /// When a watcher first wanted it: a part never made is due from then, so
    /// it goes before a part made already that is due again later.
    wanted_since: tokio::time::Instant,
    /// When it was last started.
    started: Option<tokio::time::Instant>,
    /// The making under way: its number and what cancels it.
    running: Option<(u64, CancellationToken)>,
}

impl Slot {
    /// When it is to be made next; `None` while it is being made.
    fn due(&self) -> Option<tokio::time::Instant> {
        if self.running.is_some() {
            return None;
        }
        Some(
            self.started
                .map_or(self.wanted_since, |at| at + self.interval),
        )
    }
}

/// Makes `part` once; `None` when it failed or was cancelled. A cancel stops
/// it at once: the questions under way are told through the same token.
async fn make(
    source: Arc<dyn HubSource>,
    part: Part,
    picked: Vec<SeriesKey>,
    cancel: CancellationToken,
) -> Option<Made> {
    let token = cancel.clone();
    let work = async move {
        let catalog = match source.catalog().await {
            Ok(catalog) => catalog,
            Err(e) => {
                tracing::warn!(error = %e.message, "bus statistics stream: the catalog could not be read");
                return None;
            }
        };
        let at_ms = bus::now_ms();
        match part {
            Part::Overview => {
                let (overview, rates_missing) = match source.overview(token).await {
                    Ok(read) => read,
                    Err(e) => {
                        tracing::warn!(error = %e.message, "bus statistics stream: the overview could not be read");
                        return None;
                    }
                };
                let ids: Vec<String> = rates_missing
                    .iter()
                    .map(|m| m.node_id.clone())
                    .filter(|id| !id.is_empty())
                    .collect();
                Some(Made::Overview(Arc::new(OverviewFrame {
                    at_ms,
                    catalog,
                    overview: Arc::new(overview),
                    cache: Default::default(),
                    labels: source.labels(&ids),
                    rates_missing,
                })))
            }
            Part::Live(question) => {
                // Validated when the watcher joined.
                let scope = parse_scope(&question.scope, &source.instance_id()).ok()?;
                let range = (at_ms - question.window_ms, at_ms);
                let mut query = scope.query(&source.org_id(), range.0, range.1);
                if scope.wants_top_series() {
                    query.series_keys = picked;
                }
                let asked = query.series_keys.clone();
                let answer = source.live(query, token).await;
                let mut ids: HashSet<String> = HashSet::new();
                if let Some(answer) = &answer {
                    ids.extend(answer.nodes_answered.iter().cloned());
                    ids.extend(answer.nodes_missing.iter().map(|m| m.node_id.clone()));
                }
                let ids: Vec<String> = ids.into_iter().filter(|id| !id.is_empty()).collect();
                Some(Made::Live(Arc::new(LiveFrame {
                    at_ms,
                    catalog,
                    scope,
                    range,
                    answer,
                    labels: source.labels(&ids),
                    asked,
                    series: None,
                })))
            }
        }
    };
    tokio::select! {
        made = work => made,
        _ = cancel.cancelled() => None,
    }
}

/// The shortest time between two makings of one part.
const MIN_GAP: Duration = Duration::from_millis(MIN_INTERVAL_MS as u64);

/// How long the hub waits for its instance to come back (a restart) before it
/// ends the stream of every watcher.
#[cfg(not(test))]
const INSTANCE_GRACE: Duration = Duration::from_secs(30);
#[cfg(test)]
const INSTANCE_GRACE: Duration = Duration::from_secs(2);

/// The running engine of `id`, for the hub of `key`.
fn running(key: &HubKey, id: &bus::instance::BusInstanceId) -> Option<Arc<bus::BusService>> {
    #[cfg(test)]
    if pretend_gone().lock().contains(key) {
        return None;
    }
    #[cfg(not(test))]
    let _ = key;
    bus::instance(id)
}

/// Hubs a test says have lost their instance, while the engine stays for the
/// other tests.
#[cfg(test)]
pub(super) fn pretend_gone() -> &'static parking_lot::Mutex<HashSet<(String, String)>> {
    static GONE: OnceLock<parking_lot::Mutex<HashSet<HubKey>>> = OnceLock::new();
    GONE.get_or_init(Default::default)
}

/// Makes what the watchers want until the last of them leaves, or until the
/// instance has been gone for [`INSTANCE_GRACE`]. Each part - the overview,
/// every distinct live question - is made at the shortest interval of the
/// watchers that want it and published as soon as it is made: the overview
/// never waits for a live question, one slow question never holds up another,
/// and a part nobody wants any more is cancelled where it stands. The live
/// questions due are started earliest deadline first, at most
/// [`LIVE_CONCURRENCY`] at a time.
async fn run_hub(hub: Arc<Hub>, key: HubKey, source: Arc<dyn HubSource>) {
    use futures::stream::FuturesUnordered;
    let mut slots: HashMap<Part, Slot> = HashMap::new();
    let mut making = FuturesUnordered::new();
    let mut made_count = 0u64;
    let mut gone_since: Option<tokio::time::Instant> = None;
    let stop_all = |slots: &HashMap<Part, Slot>| {
        for (_, cancel) in slots.values().filter_map(|slot| slot.running.as_ref()) {
            cancel.cancel();
        }
    };
    loop {
        let Some(demand) = hub.demand() else {
            stop_all(&slots);
            return;
        };
        let now = tokio::time::Instant::now();
        if source.running() {
            gone_since = None;
        } else {
            if now - *gone_since.get_or_insert(now) >= INSTANCE_GRACE {
                stop_all(&slots);
                hub.end(&key);
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(MIN_GAP) => {}
                _ = hub.deserted.cancelled() => {
                    stop_all(&slots);
                    return;
                }
            }
            continue;
        }
        let mut wanted: HashMap<Part, (Duration, Vec<SeriesKey>)> = demand
            .live
            .into_iter()
            .map(|(question, wanted)| (Part::Live(question), wanted))
            .collect();
        if let Some(interval) = demand.overview {
            wanted.insert(Part::Overview, (interval, Vec::new()));
        }
        // A part nobody wants any more stops where it stands, and what it
        // published goes with it.
        slots.retain(|part, slot| {
            let keep = wanted.contains_key(part);
            if let (false, Some((_, cancel))) = (keep, &slot.running) {
                cancel.cancel();
            }
            keep
        });
        hub.published.send_if_modified(|published| {
            let before = (published.overview.is_some(), published.live.len());
            if !wanted.contains_key(&Part::Overview) {
                published.overview = None;
            }
            published
                .live
                .retain(|question, _| wanted.contains_key(&Part::Live(question.clone())));
            before != (published.overview.is_some(), published.live.len())
        });
        for (part, (interval, _)) in &wanted {
            slots
                .entry(part.clone())
                .or_insert(Slot {
                    interval: *interval,
                    wanted_since: now,
                    started: None,
                    running: None,
                })
                .interval = *interval;
        }

        let mut free = LIVE_CONCURRENCY.saturating_sub(
            slots
                .iter()
                .filter(|(part, slot)| matches!(part, Part::Live(_)) && slot.running.is_some())
                .count(),
        );
        let mut due: Vec<(tokio::time::Instant, Part)> = slots
            .iter()
            .filter_map(|(part, slot)| slot.due().map(|at| (at, part.clone())))
            .filter(|(at, _)| *at <= now)
            .collect();
        due.sort_by_key(|(at, _)| *at);
        for (_, part) in due {
            if matches!(part, Part::Live(_)) {
                if free == 0 {
                    continue;
                }
                free -= 1;
            }
            made_count += 1;
            let cancel = hub.deserted.child_token();
            let slot = slots.get_mut(&part).expect("a slot of every part due");
            slot.started = Some(now);
            slot.running = Some((made_count, cancel.clone()));
            let picked = wanted
                .get(&part)
                .map(|(_, picked)| picked.clone())
                .unwrap_or_default();
            let number = made_count;
            let made = make(Arc::clone(&source), part.clone(), picked, cancel);
            making.push(async move { (part, number, made.await) });
        }

        let wake = slots
            .values()
            .filter_map(Slot::due)
            .min()
            .unwrap_or_else(|| now + Duration::from_secs(3_600));
        tokio::select! {
            Some((part, number, made)) = making.next(), if !making.is_empty() => {
                // A part cancelled meanwhile, or asked again since, keeps what
                // it has now.
                let current = slots
                    .get_mut(&part)
                    .filter(|slot| slot.running.as_ref().is_some_and(|(n, _)| *n == number));
                if let Some(slot) = current {
                    slot.running = None;
                    if let Some(made) = made {
                        hub.published.send_modify(|published| match (made, &part) {
                            (Made::Overview(frame), _) => published.overview = Some(frame),
                            (Made::Live(frame), Part::Live(question)) => {
                                published.live.insert(question.clone(), frame);
                            }
                            (Made::Live(_), Part::Overview) => {}
                        });
                    }
                }
            }
            _ = tokio::time::sleep_until(wake) => {}
            _ = hub.changed.notified() => {}
            _ = hub.deserted.cancelled() => {
                stop_all(&slots);
                return;
            }
        }
    }
}

/// The event of what a hub published for one watcher, and the series it picks
/// for the next answer of its live question. Blocking.
fn event_for(
    g: &Gate,
    org_admin: bool,
    overview: Option<&OverviewFrame>,
    live: Option<&LiveFrame>,
    seq: u64,
) -> (BusPayload, Vec<SeriesKey>) {
    let bctx = bus_ctx(g);
    let access_of = |catalog: &Catalog| Access::of(&g.svc, &bctx, org_admin, catalog);
    let live_access = live.map(|frame| access_of(&frame.catalog));
    let snapshot = overview.map(|frame| {
        let own;
        let access = match live.zip(live_access.as_ref()) {
            Some((made, access)) if Arc::ptr_eq(&made.catalog, &frame.catalog) => access,
            _ => {
                own = access_of(&frame.catalog);
                &own
            }
        };
        frame
            .overview
            .snapshot(&g.svc, &bctx, access, &mut frame.cache.lock())
    });
    let mut nodes_missing = overview
        .map(|frame| missing_wire(&frame.rates_missing, &[], &frame.labels))
        .unwrap_or_default();
    let mut picked = Vec::new();
    let live_wire = live
        .zip(live_access.as_ref())
        .map(|(frame, access)| match &frame.answer {
            None => unknown_membership(access, frame.range),
            Some(answer) => {
                if frame.scope.wants_top_series() {
                    picked = top_series(&visible_rows(answer, &frame.catalog, access));
                }
                let mut wire = answer_wire(
                    &frame.scope,
                    &frame.catalog,
                    access,
                    answer,
                    frame.series.as_ref().unwrap_or(answer),
                    &frame.labels,
                    frame.range,
                );
                // The answer has the series every watcher picked; each gets
                // its own.
                if frame.scope.wants_top_series() {
                    wire.series.retain(|point| {
                        picked.iter().any(|key| {
                            key.kind.as_str() == point.kind && key.subject == point.subject
                        })
                    });
                }
                wire
            }
        });
    if let Some(live) = &live_wire {
        for node in &live.nodes_missing {
            if !nodes_missing.iter().any(|n| n.node_id == node.node_id) {
                nodes_missing.push(node.clone());
            }
        }
    }
    let at_ms = live
        .map(|frame| frame.at_ms)
        .or(overview.map(|frame| frame.at_ms))
        .unwrap_or_else(bus::now_ms);
    let event = BusPayload::StatsEvent {
        seq,
        at_ms,
        snapshot,
        live: live_wire,
        nodes_missing,
        snapshot_at_ms: overview.map(|frame| frame.at_ms),
    };
    (event, picked)
}

/// `frame` with the series of the top rows the watcher of `ctx` may see, when
/// the hub did not ask for them: the hub asks a live question for the series
/// its watchers picked from the answer before, which a watcher that just came
/// has none of, so without them its charts stay empty for a round or two. They
/// are asked here, on the cut of `frame`'s rows, so they add up with them.
/// `frame` itself when it has them, when nothing is picked, when the second
/// question fails or was not read from what the rows were (`same_reading`):
/// the next round brings them.
async fn with_own_series(
    ctx: &HandlerContext,
    instance_id: &str,
    frame: Arc<LiveFrame>,
    cancel: CancellationToken,
) -> Result<Arc<LiveFrame>, ProtocolError> {
    if frame.answer.is_none() || !frame.scope.wants_top_series() {
        return Ok(frame);
    }
    let (pick_ctx, pick_id, pick_frame) = (ctx.clone(), instance_id.to_string(), frame.clone());
    let (g, picked) = run_blocking(move || {
        let g = gate_read(&pick_ctx, &pick_id)?;
        let access = Access::of(
            &g.svc,
            &bus_ctx(&g),
            org_admin_now(&pick_ctx)?,
            &pick_frame.catalog,
        );
        let picked = pick_frame
            .answer
            .as_ref()
            .map(|answer| top_series(&visible_rows(answer, &pick_frame.catalog, &access)))
            .unwrap_or_default();
        Ok((g, picked))
    })
    .await?;
    let Some(answer) = frame.answer.as_ref() else {
        return Ok(frame);
    };
    if picked.iter().all(|key| frame.asked.contains(key)) {
        return Ok(frame);
    }
    let query = frame.scope.query(&g.org_id, frame.range.0, frame.range.1);
    let Some(series_query) = series_question(query, answer, picked) else {
        return Ok(frame);
    };
    let Ok(series) = cluster_answer(&g, &ctx.state.db, series_query, cancel).await else {
        return Ok(frame);
    };
    if !same_reading(answer, &series) {
        return Ok(frame);
    }
    let mut answer = answer.clone();
    let series = second_round(&mut answer, Ok(series));
    Ok(Arc::new(LiveFrame {
        at_ms: frame.at_ms,
        catalog: frame.catalog.clone(),
        scope: frame.scope.clone(),
        range: frame.range,
        answer: Some(answer),
        labels: frame.labels.clone(),
        asked: frame.asked.clone(),
        series,
    }))
}

/// An event that comes this much early still counts as a whole interval of a
/// watcher (rounds drift by a few milliseconds each).
const PACE_SLACK_MS: i64 = 250;

/// Whether a watcher of `interval_ms` that last got an event at `last_at_ms`
/// gets one at `at_ms`: each part of the hub runs at the shortest interval its
/// watchers ask for, each watcher gets events at its own.
fn due(last_at_ms: Option<i64>, at_ms: i64, interval_ms: u32) -> bool {
    last_at_ms.is_none_or(|last| at_ms - last >= i64::from(interval_ms) - PACE_SLACK_MS)
}

/// Whether the caller holds the org Admin role NOW: a stream outlives the
/// request that opened it, so the role is read again, not taken from the
/// connection's snapshot. `Err` when the caller is no member any more.
/// Blocking.
fn org_admin_now(ctx: &HandlerContext) -> Result<bool, ProtocolError> {
    let org = ctx.org_context.as_ref().ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
    })?;
    use crate::services::rbac::OrgContextError;
    match crate::services::rbac::resolve_org_context(&ctx.state.db, &org.user_id, Some(&org.org_id))
    {
        Ok(fresh) => Ok(fresh.has("org.admin")),
        Err(OrgContextError::Db(e)) => Err(db_err("org_membership", anyhow::anyhow!(e))),
        Err(_) => Err(membership_revoked()),
    }
}

/// Sends one watcher its events until the connection goes, the stream is
/// cancelled, the instance stops or the caller loses the right to read it. An
/// event goes out when a part the watcher wants was made again, at most once
/// per its interval: the newest overview whenever it wants one (its screen
/// drops an event without it, so nothing goes out before the first), and a
/// live answer only once, so the screen of the answer never takes an old one
/// for a new one.
async fn serve(
    ctx: HandlerContext,
    instance_id: String,
    wanted: Wanted,
    sub: Arc<Subscription>,
) -> Result<(), ProtocolError> {
    let check_ctx = ctx.clone();
    let check_id = instance_id.clone();
    let g = run_blocking(move || gate_read(&check_ctx, &check_id)).await?;
    let seat = join(&ctx.state.db, &ctx, &g, wanted.clone())?;
    let mut published = seat.hub.published.subscribe();
    // What the hub made before this watcher came is sent at once.
    published.mark_changed();
    let mut seq = 0u64;
    // `at_ms` of the parts this watcher got last, and when it got an event.
    let (mut sent_overview, mut sent_live) = (None::<i64>, None::<i64>);
    let mut last_event_ms = None;
    // Whether this watcher picked series of its live question already: its
    // first answer gets them at once (`with_own_series`).
    let mut picked_once = false;
    let mut wake: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            // The writer drops the receiver when the client goes away.
            _ = sub.tx.closed() => return Ok(()),
            // A cancel ends the stream even when its notice did not fit into a
            // full channel.
            _ = sub.cancelled.cancelled() => return Ok(()),
            _ = seat.hub.ended.cancelled() => return Err(instance_gone()),
            changed = published.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            _ = tokio::time::sleep_until(
                wake.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3_600))
            ), if wake.is_some() => {}
        }
        wake = None;
        let (overview, live) = {
            let held = published.borrow_and_update();
            (
                held.overview.clone().filter(|_| wanted.overview),
                wanted
                    .live
                    .as_ref()
                    .and_then(|question| held.live.get(question).cloned()),
            )
        };
        let new_overview = overview
            .as_ref()
            .is_some_and(|frame| sent_overview != Some(frame.at_ms));
        let new_live = live
            .as_ref()
            .is_some_and(|frame| sent_live != Some(frame.at_ms));
        if !(new_overview || new_live) || (wanted.overview && overview.is_none()) {
            continue;
        }
        let now_ms = bus::now_ms();
        if !due(last_event_ms, now_ms, wanted.interval_ms) {
            // Sent when the interval is up, with what is newest then.
            let since = now_ms - last_event_ms.unwrap_or(now_ms);
            let left = i64::from(wanted.interval_ms) - PACE_SLACK_MS - since;
            wake = Some(
                tokio::time::Instant::now()
                    + Duration::from_millis(u64::try_from(left).unwrap_or(0)),
            );
            continue;
        }
        last_event_ms = Some(now_ms);
        if let Some(frame) = &overview {
            sent_overview = Some(frame.at_ms);
        }
        let live = live.filter(|_| new_live);
        if let Some(frame) = &live {
            sent_live = Some(frame.at_ms);
        }
        let live = match live {
            Some(frame) if !picked_once => {
                picked_once = true;
                let cancel = sub.cancelled.child_token();
                Some(with_own_series(&ctx, &instance_id, frame, cancel).await?)
            }
            other => other,
        };
        let with_live = live.is_some();
        seq += 1;
        let (event_ctx, event_id) = (ctx.clone(), instance_id.clone());
        let (event, picked) = run_blocking(move || {
            // Asked again every time: a right or a role taken away ends the
            // stream or what it shows.
            let g = gate_read(&event_ctx, &event_id)?;
            let org_admin = org_admin_now(&event_ctx)?;
            Ok(event_for(
                &g,
                org_admin,
                overview.as_deref(),
                live.as_deref(),
                seq,
            ))
        })
        .await?;
        if let (Some(question), true) = (&wanted.live, with_live) {
            seat.hub
                .watchers
                .lock()
                .series
                .insert(seat.id, (question.clone(), picked));
        }
        let body = MessageBody::BusBody(BusEnvelope {
            instance_id: instance_id.clone(),
            payload: event,
        });
        // A slow reader loses an event, never delays the others.
        if let LossyPush::Closed = push_chunk_lossy(&sub, body) {
            return Ok(());
        }
    }
}

fn parse_subscribe(body: MessageBody) -> Result<(String, Wanted), ProtocolError> {
    let MessageBody::BusBody(BusEnvelope {
        instance_id,
        payload:
            BusPayload::StatsSubscribeRequest {
                interval_ms,
                overview,
                live,
            },
    }) = body
    else {
        return Err(ProtocolError::bad_request(
            "expected BusStatsSubscribeRequest",
        ));
    };
    let interval_ms = match interval_ms {
        0 => DEFAULT_INTERVAL_MS,
        ms => ms.clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS),
    };
    let live = live
        .map(|mut question| {
            parse_scope(&question.scope, &instance_id)?;
            question.window_ms = match question.window_ms {
                0 => DEFAULT_WINDOW_MS,
                ms => ms.clamp(MIN_WINDOW_MS, MAX_WINDOW_MS),
            };
            Ok::<_, ProtocolError>(question)
        })
        .transpose()?;
    Ok((
        instance_id,
        Wanted {
            interval_ms,
            overview,
            live,
        },
    ))
}

pub(super) fn bus_stats_subscribe_handler(
    body: MessageBody,
    ctx: HandlerContext,
    sub: Arc<Subscription>,
) {
    let (instance_id, wanted) = match parse_subscribe(body) {
        Ok(parsed) => parsed,
        Err(e) => {
            let _ = push_end(&sub, Some(MessageBody::Error(e)));
            return;
        }
    };
    if ctx.org_context.is_none() {
        let _ = push_end(
            &sub,
            Some(MessageBody::Error(ProtocolError::new(
                ProtocolErrorCode::AuthRequired,
                "org context required",
            ))),
        );
        return;
    }
    tokio::spawn(async move {
        let end = StreamEndGuard::new(sub.clone());
        let outcome = serve(ctx, instance_id, wanted, sub).await;
        end.finish(outcome.err().map(MessageBody::Error)).await;
    });
}

inventory::submit! {
    StreamHandlerMeta {
        variant_name: "BusStatsSubscribeRequest",
        required_auth: SessionAuthKind::UserSession,
        handler_fn: bus_stats_subscribe_handler,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::bridge::status::BridgeSnapshot;
    use crate::metrics::traffic::cluster::{self, LocalStats, PeerFailure, PeerLink, PeerTarget};
    use crate::metrics::traffic::query::{Cut, HistoryBounds};
    use crate::metrics::traffic::recorder::{CellSample, StatsKey};
    use crate::metrics::traffic::status::ShipState;
    use crate::metrics::traffic::store::{StatsStore, FILE_NAME};
    use crate::metrics::traffic::{flow_binding, subject, TrafficResult, TrafficSource};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MINUTE_MS: i64 = 60_000;
    const HOUR_MS: i64 = 3_600_000;

    /// An instance with `topics` and the flows `flows` (named by their ids).
    fn catalog(instance_id: &str, topics: &[&str], flows: &[&str]) -> Catalog {
        Catalog {
            instance_id: instance_id.to_string(),
            topics: topics.iter().map(|t| t.to_string()).collect(),
            flows: flows
                .iter()
                .map(|id| {
                    let info = FlowInfo {
                        name: id.to_string(),
                        steps: HashMap::new(),
                        binding: None,
                    };
                    (id.to_string(), info)
                })
                .collect(),
            bridges: HashMap::from([(
                "bridge-1".to_string(),
                BridgeInfo {
                    name: "bridge".to_string(),
                },
            )]),
        }
    }

    /// What `Access::of` builds for a caller who may read `readable`.
    fn access(catalog: &Catalog, readable: &[&str], org_admin: bool) -> Access {
        let readable: HashSet<String> = readable.iter().map(|t| t.to_string()).collect();
        let existing: HashSet<String> = catalog.topics.iter().cloned().collect();
        Access {
            all_visible: readable.len() == existing.len(),
            topics_visible: readable.len() as u32,
            topics_total: existing.len() as u32,
            readable,
            existing,
            org_admin,
        }
    }

    fn parts(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    /// Flows belong to the organization and name topics of instances: a
    /// measurement is shown by the topics of the definition that ran (its
    /// binding). On an instance with no topic in the organization (so the
    /// caller "reads every topic" of it) a flow of another instance stays
    /// hidden, and one with no bus node, or counted before runs were bound,
    /// is shown to an org admin only.
    #[test]
    fn a_flow_is_shown_only_for_readable_topics_of_this_instance() {
        let bound = |refs: &[(&str, &str)]| Some(flow_binding(refs.iter().copied()));
        let rows: Vec<(&str, Option<String>)> = vec![
            ("of-b", bound(&[("inst-b", "orders")])),
            (
                "mixed",
                bound(&[("inst-b", "orders"), ("inst-b", "secret")]),
            ),
            ("no-bus", bound(&[])),
            ("unbound", None),
            (OTHER_SUBJECT, None),
        ];
        let shown = |catalog: &Catalog, access: &Access| -> Vec<&str> {
            rows.iter()
                .filter(|(id, binding)| {
                    let subject = |second: &str| {
                        let mut subject = parts(&[id, second]);
                        subject.extend(binding.clone());
                        subject
                    };
                    let flow = access.row(catalog, TrafficKind::Flow, &subject("manual"));
                    let step = access.row(catalog, TrafficKind::Step, &subject("n1"));
                    assert_eq!(flow, step, "{id}");
                    flow
                })
                .map(|(id, _)| *id)
                .collect()
        };

        let a = catalog("inst-a", &[], &["of-b", "mixed", "no-bus", "unbound"]);
        assert!(shown(&a, &access(&a, &[], false)).is_empty());
        assert_eq!(
            shown(&a, &access(&a, &[], true)),
            ["no-bus", "unbound", OTHER_SUBJECT]
        );

        let b = catalog("inst-b", &["orders", "secret"], &[]);
        assert_eq!(shown(&b, &access(&b, &["orders"], false)), ["of-b"]);
        assert_eq!(shown(&b, &access(&b, &["orders"], true)), ["of-b"]);
        assert_eq!(
            shown(&b, &access(&b, &["orders", "secret"], false)),
            ["of-b", "mixed"]
        );
        assert_eq!(
            shown(&b, &access(&b, &["orders", "secret"], true)),
            ["of-b", "mixed", "no-bus", "unbound", OTHER_SUBJECT]
        );
    }

    /// The flow `flow-1` read the secret topic; then its definition was
    /// changed, under the same id, to read the public one. A reader of the
    /// public topic alone sees the runs of the new definition only - as rows
    /// and as points of a series, from minutes and after they were folded into
    /// their hour - and one who reads both sees all of them as one row of the
    /// flow, under its id and trigger as the console names it.
    #[test]
    fn a_flow_is_shown_by_the_topics_of_the_definition_that_ran() {
        const ORG: &str = "org-stats";
        let dir = tempfile::tempdir().unwrap();
        let store = StatsStore::new(dir.path().join(FILE_NAME), "node-1".to_string());
        let hour = 1_700_000_000_000 / HOUR_MS * HOUR_MS;
        let definition = |topic: &str| -> crate::flow_engine::types::FlowDefinition {
            serde_json::from_value(serde_json::json!({
                "nodes": [
                    {"id": "in", "type": "bus_consume",
                     "config": {"instance_id": "inst", "topic": topic}},
                    {"id": "out", "type": "output", "config": {}}
                ],
                "edges": []
            }))
            .unwrap()
        };
        let before = definition("secret").stats_binding();
        let after = definition("public").stats_binding();
        let key = |kind: TrafficKind, second: &str, binding: &str| StatsKey {
            kind,
            org_id: ORG.to_string(),
            instance_id: String::new(),
            subject: subject(&["flow-1", second, binding]),
        };
        for (minute, binding, calls) in [(5, &before, 3), (6, &after, 2)] {
            store
                .dump(
                    &[
                        (key(TrafficKind::Flow, "manual", binding), sample(calls)),
                        (key(TrafficKind::Step, "in", binding), sample(calls)),
                    ],
                    hour + minute * MINUTE_MS,
                )
                .unwrap();
        }
        let catalog = catalog("inst", &["public", "secret"], &["flow-1"]);
        let query = |cut: Option<Cut>| TrafficQuery {
            org_id: ORG.to_string(),
            filter: TrafficFilter {
                kinds: vec![TrafficKind::Flow, TrafficKind::Step],
                instance_id: Some("inst".to_string()),
                ..Default::default()
            },
            from_ms: hour,
            to_ms: hour + HOUR_MS,
            resolution_ms: None,
            per_node: false,
            series_keys: vec![SeriesKey {
                kind: TrafficKind::Flow,
                subject: parts(&["flow-1", "manual"]),
            }],
            cut,
        };
        let answer_of = |result: TrafficResult| ClusterAnswer {
            traffic: Some(result),
            ..cluster(&["node-1"], &[])
        };
        type Seen = (Vec<(TrafficKind, Vec<String>, u64)>, Vec<(i64, u64)>);
        let seen = |answer: &ClusterAnswer, access: &Access| -> Seen {
            (
                visible_rows(answer, &catalog, access)
                    .into_iter()
                    .map(|row| (row.kind, row.subject, row.totals.calls))
                    .collect(),
                visible_points(answer, &catalog, access)
                    .into_iter()
                    .map(|point| (point.t_ms, point.totals.calls))
                    .collect(),
            )
        };
        let reader = access(&catalog, &["public"], false);
        let reads_both = access(&catalog, &["public", "secret"], false);
        let flow = parts(&["flow-1", "manual"]);
        let step = parts(&["flow-1", "in"]);

        let minutes = answer_of(
            store
                .query_at(&query(None), hour + 10 * MINUTE_MS, &[])
                .unwrap(),
        );
        assert_eq!(
            minutes.traffic.as_ref().unwrap().source,
            TrafficSource::Minutes
        );
        assert_eq!(
            seen(&minutes, &reader),
            (
                vec![
                    (TrafficKind::Flow, flow.clone(), 2),
                    (TrafficKind::Step, step.clone(), 2)
                ],
                vec![(hour + 6 * MINUTE_MS, 2)]
            )
        );
        assert_eq!(
            seen(&minutes, &reads_both),
            (
                vec![
                    (TrafficKind::Flow, flow.clone(), 5),
                    (TrafficKind::Step, step.clone(), 5)
                ],
                vec![(hour + 5 * MINUTE_MS, 3), (hour + 6 * MINUTE_MS, 2)]
            )
        );

        let later = hour + HOUR_MS + MINUTE_MS;
        assert!(store.maintain(later).unwrap().hours_rolled > 0);
        let hours = answer_of(
            store
                .query_at(
                    &query(Some(Cut {
                        source: TrafficSource::Hours,
                        end_ms: hour + HOUR_MS,
                        bucket_ms: HOUR_MS,
                    })),
                    later,
                    &[],
                )
                .unwrap(),
        );
        assert_eq!(hours.traffic.as_ref().unwrap().source, TrafficSource::Hours);
        assert_eq!(
            seen(&hours, &reader),
            (
                vec![
                    (TrafficKind::Flow, flow.clone(), 2),
                    (TrafficKind::Step, step.clone(), 2)
                ],
                vec![(hour, 2)]
            )
        );
        assert_eq!(
            seen(&hours, &reads_both),
            (
                vec![(TrafficKind::Flow, flow, 5), (TrafficKind::Step, step, 5)],
                vec![(hour, 5)]
            )
        );
    }

    /// A flow as the console stores it, with one bus step labelled `label`
    /// that reads `topic` of `inst`.
    fn stored_flow(name: &str, label: &str, topic: &str) -> crate::db::models::DbFlow {
        crate::db::models::DbFlow {
            id: "flow-1".to_string(),
            name: name.to_string(),
            description: None,
            version: 1,
            is_default: false,
            service_type: None,
            flow_json: serde_json::json!({
                "nodes": [
                    {"id": "in", "type": "bus_consume", "label": label,
                     "config": {"instance_id": "inst", "topic": topic}},
                    {"id": "out", "type": "output", "config": {}}
                ],
                "edges": []
            })
            .to_string(),
            status: "active".to_string(),
            published_model_name: None,
            is_system: false,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    /// `flow-1` read the public topic as "Faktury", with its step "Odbiór";
    /// then, under the same ids, it was renamed, the step relabelled, and the
    /// step moved to the secret topic. A reader of the public topic still
    /// sees the runs counted before the change, but by their ids alone: the
    /// names are the ones of the definition as it is now, whose runs that
    /// reader may not see. Before the change the same reader gets the names,
    /// and after it a reader of both topics gets the new ones.
    #[test]
    fn a_flow_is_named_only_for_a_caller_who_may_see_its_definition_as_it_is_now() {
        const ORG: &str = "org-stats";
        let dir = tempfile::tempdir().unwrap();
        let store = StatsStore::new(dir.path().join(FILE_NAME), "node-1".to_string());
        let hour = 1_700_000_000_000 / HOUR_MS * HOUR_MS;
        let before = stored_flow("Faktury", "Odbiór", "public");
        let after = stored_flow("Tajne rozliczenia", "Odbiór tajny", "secret");
        let binding = flow_info(&before).binding.expect("a definition");
        let key = |kind: TrafficKind, second: &str| StatsKey {
            kind,
            org_id: ORG.to_string(),
            instance_id: String::new(),
            subject: subject(&["flow-1", second, &binding]),
        };
        store
            .dump(
                &[
                    (key(TrafficKind::Flow, "manual"), sample(3)),
                    (key(TrafficKind::Step, "in"), sample(3)),
                ],
                hour + 5 * MINUTE_MS,
            )
            .unwrap();
        let query = TrafficQuery {
            org_id: ORG.to_string(),
            filter: TrafficFilter {
                kinds: vec![TrafficKind::Flow, TrafficKind::Step],
                instance_id: Some("inst".to_string()),
                ..Default::default()
            },
            from_ms: hour,
            to_ms: hour + HOUR_MS,
            resolution_ms: None,
            per_node: false,
            series_keys: Vec::new(),
            cut: None,
        };
        let answer = ClusterAnswer {
            traffic: Some(store.query_at(&query, hour + 10 * MINUTE_MS, &[]).unwrap()),
            ..cluster(&["node-1"], &[])
        };
        let scope = parse_scope(
            &BusStatsScopeWire {
                kinds: vec!["flow".to_string(), "step".to_string()],
                ..Default::default()
            },
            "inst",
        )
        .unwrap();
        type Named = (String, Vec<String>, u64, Option<String>, Option<String>);
        let named = |flow: &crate::db::models::DbFlow, readable: &[&str]| -> Vec<Named> {
            let mut catalog = catalog("inst", &["public", "secret"], &[]);
            catalog.flows.insert("flow-1".to_string(), flow_info(flow));
            let access = access(&catalog, readable, false);
            let wire = answer_wire(
                &scope,
                &catalog,
                &access,
                &answer,
                &answer,
                &HashMap::new(),
                (hour, hour + HOUR_MS),
            );
            let mut rows: Vec<Named> = wire
                .rows
                .into_iter()
                .map(|r| (r.kind, r.subject, r.calls, r.label, r.detail))
                .collect();
            rows.sort();
            rows
        };
        let row = |kind: &str, second: &str, label: Option<&str>, detail: Option<&str>| {
            (
                kind.to_string(),
                parts(&["flow-1", second]),
                3,
                label.map(str::to_string),
                detail.map(str::to_string),
            )
        };

        assert_eq!(
            named(&before, &["public"]),
            [
                row("flow", "manual", Some("Faktury"), None),
                row("step", "in", Some("Faktury"), Some("Odbiór")),
            ]
        );
        assert_eq!(
            named(&after, &["public"]),
            [
                row("flow", "manual", None, None),
                row("step", "in", None, None),
            ]
        );
        assert_eq!(
            named(&after, &["public", "secret"]),
            [
                row("flow", "manual", Some("Tajne rozliczenia"), None),
                row(
                    "step",
                    "in",
                    Some("Tajne rozliczenia"),
                    Some("Odbiór tajny")
                ),
            ]
        );
    }

    /// The rows of one flow under the three keys it can have: two parts
    /// (counted before runs were bound), a binding of exactly the most bytes
    /// one takes (1536), and the empty binding of a definition one byte over.
    /// A reader of the topic of the bound one sees its runs alone; an org admin
    /// who reads every topic, all of them as one row - from minutes and after
    /// they were folded into their hour.
    #[test]
    fn a_flow_counted_under_old_bound_and_unbound_keys_is_shown_by_each_key() {
        const ORG: &str = "org-stats";
        let dir = tempfile::tempdir().unwrap();
        let store = StatsStore::new(dir.path().join(FILE_NAME), "node-1".to_string());
        let hour = 1_700_000_000_000 / HOUR_MS * HOUR_MS;
        // `{"inst":["<topic>"]}` is 13 bytes and the topic.
        let (fits, over) = ("f".repeat(1536 - 13), "o".repeat(1537 - 13));
        let bound = flow_binding([("inst", fits.as_str())]);
        assert_eq!(bound.len(), 1536);
        assert_eq!(flow_binding([("inst", over.as_str())]), "");
        let key = |parts: &[&str]| StatsKey {
            kind: TrafficKind::Flow,
            org_id: ORG.to_string(),
            instance_id: String::new(),
            subject: subject(parts),
        };
        store
            .dump(
                &[
                    (key(&["flow-1", "manual"]), sample(2)),
                    (key(&["flow-1", "manual", &bound]), sample(3)),
                    (key(&["flow-1", "manual", ""]), sample(5)),
                ],
                hour + 5 * MINUTE_MS,
            )
            .unwrap();
        let catalog = catalog("inst", &[fits.as_str(), over.as_str()], &["flow-1"]);
        let query = |cut: Option<Cut>| TrafficQuery {
            org_id: ORG.to_string(),
            filter: TrafficFilter {
                kinds: vec![TrafficKind::Flow],
                instance_id: Some("inst".to_string()),
                ..Default::default()
            },
            from_ms: hour,
            to_ms: hour + HOUR_MS,
            resolution_ms: None,
            per_node: false,
            series_keys: Vec::new(),
            cut,
        };
        let seen = |result: TrafficResult, access: &Access| -> Vec<(Vec<String>, u64)> {
            let answer = ClusterAnswer {
                traffic: Some(result),
                ..cluster(&["node-1"], &[])
            };
            visible_rows(&answer, &catalog, access)
                .into_iter()
                .map(|row| (row.subject, row.totals.calls))
                .collect()
        };
        let readers = [
            (
                access(&catalog, &[fits.as_str()], false),
                vec![(parts(&["flow-1", "manual"]), 3)],
            ),
            (
                access(&catalog, &[fits.as_str(), over.as_str()], false),
                vec![(parts(&["flow-1", "manual"]), 3)],
            ),
            (access(&catalog, &[over.as_str()], true), Vec::new()),
            (
                access(&catalog, &[fits.as_str(), over.as_str()], true),
                vec![(parts(&["flow-1", "manual"]), 2 + 3 + 5)],
            ),
        ];

        let minutes = store
            .query_at(&query(None), hour + 10 * MINUTE_MS, &[])
            .unwrap();
        assert_eq!(minutes.source, TrafficSource::Minutes);
        assert_eq!(minutes.rows.len(), 3, "three keys, kept apart");
        for (reader, expected) in &readers {
            assert_eq!(&seen(minutes.clone(), reader), expected, "minutes");
        }

        let later = hour + HOUR_MS + MINUTE_MS;
        assert!(store.maintain(later).unwrap().hours_rolled > 0);
        let hours = store
            .query_at(
                &query(Some(Cut {
                    source: TrafficSource::Hours,
                    end_ms: hour + HOUR_MS,
                    bucket_ms: HOUR_MS,
                })),
                later,
                &[],
            )
            .unwrap();
        assert_eq!(hours.source, TrafficSource::Hours);
        assert_eq!(hours.rows.len(), 3, "three keys, kept apart in the hour");
        for (reader, expected) in &readers {
            assert_eq!(&seen(hours.clone(), reader), expected, "hours");
        }
    }

    fn sample(calls: u64) -> CellSample {
        CellSample {
            calls,
            records: calls,
            errors: 0,
            bytes: calls * 10,
            size_max: 0,
            dur_sum_us: 0,
            dur_max_us: 0,
            size_hist: Default::default(),
            dur_hist: Default::default(),
        }
    }

    /// A percentile is the middle of the bucket it falls into, and that middle
    /// can lie above everything measured: 142 B payloads fall into [128, 256)
    /// (middle 192 B), 960 us calls into [960, 1024) (middle 992 us). The row
    /// and the chart point never show a percentile above the maximum.
    #[test]
    fn a_percentile_is_never_shown_above_the_maximum() {
        use crate::metrics::traffic::hist::{DurHist, SizeHist};
        let (mut sizes, mut durations) = (SizeHist::new(), DurHist::new());
        for _ in 0..10 {
            sizes.add(142);
            durations.add(960);
        }
        // The scale alone puts both above the maximum.
        assert_eq!(
            (sizes.percentile(0.5), durations.percentile(0.5)),
            (192, 992)
        );
        let totals = Totals {
            calls: 10,
            records: 10,
            errors: 0,
            bytes: 1_420,
            size_max: 142,
            dur_sum_us: 9_600,
            dur_max_us: 960,
            size_hist: serde_bytes::ByteBuf::from(sizes.encode()),
            dur_hist: serde_bytes::ByteBuf::from(durations.encode()),
        };
        let row = TrafficRow {
            kind: TrafficKind::Publish,
            subject: parts(&["orders"]),
            node_id: None,
            totals,
        };
        let cat = catalog("inst-a", &["orders"], &[]);
        let wire = row_wire(&cat, &access(&cat, &["orders"], false), &row);
        assert_eq!((wire.size_avg, wire.size_max), (Some(142), Some(142)));
        assert_eq!((wire.size_p50, wire.size_p95), (Some(142), Some(142)));
        assert_eq!(
            (
                wire.dur_p50_us,
                wire.dur_p95_us,
                wire.dur_p99_us,
                wire.dur_max_us
            ),
            (Some(960), Some(960), Some(960), Some(960))
        );
        // Below the maximum the percentile is the scale's, as before.
        let mut spread = SizeHist::new();
        for size in [100, 100, 100, 4_000] {
            spread.add(size);
        }
        assert_eq!(percentile_within(&spread, 0.5, 4_000), 96);
    }

    /// Refused publishes count their records and bytes but leave no size in the
    /// histogram (PLAN-TB05 §4.1), and the mean is not capped at the maximum of
    /// what was taken. In the acceptance run a topic with 35 407
    /// refused calls of 55 818 showed a mean size of 0.4 KB next to a maximum of
    /// 0.1 KB.
    #[test]
    fn the_mean_size_counts_refused_records_with_their_bytes() {
        use crate::metrics::traffic::hist::{DurHist, SizeHist};
        let row = |kind: TrafficKind, records: u64, bytes: u64, size_max: u64, taken: &[u64]| {
            let mut sizes = SizeHist::new();
            for size in taken {
                sizes.add(*size);
            }
            TrafficRow {
                kind,
                subject: parts(&["orders"]),
                node_id: None,
                totals: Totals {
                    calls: records.max(taken.len() as u64),
                    records,
                    errors: 0,
                    bytes,
                    size_max,
                    dur_sum_us: 0,
                    dur_max_us: 0,
                    size_hist: serde_bytes::ByteBuf::from(sizes.encode()),
                    dur_hist: serde_bytes::ByteBuf::from(DurHist::new().encode()),
                },
            }
        };
        let cat = catalog("inst-a", &["orders"], &[]);
        let reader = access(&cat, &["orders"], false);
        // 10 records of 142 B taken, 20 refused: bytes cover all 30.
        let refused = row_wire(
            &cat,
            &reader,
            &row(TrafficKind::Publish, 30, 4_260, 142, &[142; 10]),
        );
        assert_eq!((refused.size_avg, refused.size_max), (Some(142), Some(142)));
        // A flow step has no records and one size per run.
        let step = row_wire(
            &cat,
            &reader,
            &row(TrafficKind::Step, 0, 800, 500, &[300, 500]),
        );
        assert_eq!((step.size_avg, step.size_max), (Some(400), Some(500)));
        // Refused records larger than every taken one: the mean is the plain
        // quotient, above the maximum of what was taken (no cap).
        let larger = row_wire(
            &cat,
            &reader,
            &row(TrafficKind::Publish, 20, 11_000, 100, &[100; 10]),
        );
        assert_eq!((larger.size_avg, larger.size_max), (Some(550), Some(100)));
        // Nothing taken: no size at all.
        let none = row_wire(&cat, &reader, &row(TrafficKind::Publish, 5, 710, 0, &[]));
        assert_eq!((none.size_avg, none.size_max), (None, None));
    }

    /// TB-05 review round 7, B2: on a topic with a 4096 B limit one window took
    /// 1024 B and 3072 B and refused 8192 B (`PayloadTooLarge`). The recorder
    /// counts the whole batch before the limit check, so the row holds 12 288 B,
    /// 3 records and 1 error, while the size histogram and the maximum hold the
    /// two taken records. The mean of the answer is 4096 B (every attempt, bytes
    /// over records), not the maximum of the taken records (3072 B, what the old
    /// cap showed) and not their mean (2048 B). The maximum stays 3072 B.
    #[test]
    fn a_refused_larger_publish_lifts_the_mean_above_the_maximum_of_the_taken() {
        use crate::metrics::traffic::hist::{DurHist, SizeHist};
        let mut sizes = SizeHist::new();
        for size in [1_024, 3_072] {
            sizes.add(size);
        }
        let row = TrafficRow {
            kind: TrafficKind::Publish,
            subject: parts(&["orders"]),
            node_id: None,
            totals: Totals {
                calls: 3,
                records: 3,
                errors: 1,
                bytes: 1_024 + 3_072 + 8_192,
                size_max: 3_072,
                dur_sum_us: 0,
                dur_max_us: 0,
                size_hist: serde_bytes::ByteBuf::from(sizes.encode()),
                dur_hist: serde_bytes::ByteBuf::from(DurHist::new().encode()),
            },
        };
        let cat = catalog("inst-a", &["orders"], &[]);
        let wire = row_wire(&cat, &access(&cat, &["orders"], false), &row);
        assert_eq!((wire.records, wire.errors, wire.bytes), (3, 1, 12_288));
        assert_eq!(wire.size_avg, Some(4_096));
        assert_eq!(wire.size_max, Some(3_072));
        // The percentiles cover the taken records and stay within their maximum.
        assert!(wire.size_p95.is_some_and(|p| p <= 3_072));
    }

    /// A route moved from a secret topic to a public one within one minute:
    /// the traffic of each topic stays a row of its own, also in the hour it
    /// is folded into, and a reader of the public topic sees only its part.
    /// A row counted before the topic was part of the key is shown only to an
    /// org admin who reads every topic.
    #[test]
    fn bridge_traffic_is_shown_by_the_topic_it_was_counted_on() {
        const ORG: &str = "org-stats";
        let dir = tempfile::tempdir().unwrap();
        let store = StatsStore::new(dir.path().join(FILE_NAME), "node-1".to_string());
        let hour = 1_700_000_000_000 / HOUR_MS * HOUR_MS;
        let minute = hour + 5 * MINUTE_MS;
        let key = |route: &[&str]| StatsKey {
            kind: TrafficKind::BridgeOut,
            org_id: ORG.to_string(),
            instance_id: "inst".to_string(),
            subject: subject(route),
        };
        store
            .dump(
                &[
                    (key(&["bridge-1", "route-1", "secret"]), sample(3)),
                    (key(&["bridge-1", "route-1", "public"]), sample(2)),
                    (key(&["bridge-1", "route-1"]), sample(7)),
                ],
                minute,
            )
            .unwrap();
        let catalog = catalog("inst", &["public", "secret"], &[]);
        let shown = |result: &TrafficResult, access: &Access| -> Vec<(Vec<String>, u64)> {
            let mut rows: Vec<_> = result
                .rows
                .iter()
                .filter(|row| access.row(&catalog, row.kind, &row.subject))
                .map(|row| (row.subject.clone(), row.totals.calls))
                .collect();
            rows.sort();
            rows
        };
        let query = |from_ms: i64, to_ms: i64, source: TrafficSource| TrafficQuery {
            org_id: ORG.to_string(),
            filter: TrafficFilter {
                kinds: vec![TrafficKind::BridgeOut],
                instance_id: Some("inst".to_string()),
                ..Default::default()
            },
            from_ms,
            to_ms,
            resolution_ms: None,
            per_node: false,
            series_keys: Vec::new(),
            cut: Some(Cut {
                source,
                end_ms: to_ms,
                bucket_ms: source.step_ms(),
            }),
        };
        let reader = access(&catalog, &["public"], false);
        let reads_all = access(&catalog, &["public", "secret"], false);
        let admin = access(&catalog, &["public", "secret"], true);
        let public = (parts(&["bridge-1", "route-1", "public"]), 2);
        let secret = (parts(&["bridge-1", "route-1", "secret"]), 3);
        let old = (parts(&["bridge-1", "route-1"]), 7);

        let minutes = store
            .query_at(
                &query(minute, minute + MINUTE_MS, TrafficSource::Minutes),
                minute + 2 * MINUTE_MS,
                &[],
            )
            .unwrap();
        assert_eq!(shown(&minutes, &reader), [public.clone()]);
        assert_eq!(
            shown(&minutes, &reads_all),
            [public.clone(), secret.clone()]
        );
        assert_eq!(
            shown(&minutes, &admin),
            [old.clone(), public.clone(), secret.clone()]
        );

        let later = hour + HOUR_MS + MINUTE_MS;
        assert!(store.maintain(later).unwrap().hours_rolled > 0);
        let hours = store
            .query_at(
                &query(hour, hour + HOUR_MS, TrafficSource::Hours),
                later,
                &[],
            )
            .unwrap();
        assert_eq!(hours.source, TrafficSource::Hours);
        assert_eq!(shown(&hours, &reader), [public.clone()]);
        assert_eq!(shown(&hours, &admin), [old, public, secret]);
    }

    fn wanted(live: Option<BusStatsLiveWire>) -> Wanted {
        Wanted {
            interval_ms: 1_000,
            overview: true,
            live,
        }
    }

    fn question(window_ms: i64) -> BusStatsLiveWire {
        BusStatsLiveWire {
            scope: BusStatsScopeWire::default(),
            window_ms,
        }
    }

    /// Each distinct live question is a question to every node per round:
    /// the hub answers a bounded number of them, while one more watcher of a
    /// question already asked, or of the overview only, costs nothing.
    #[test]
    fn a_hub_answers_a_bounded_number_of_live_questions() {
        let mut watchers = Watchers::default();
        for n in 0..MAX_LIVE_QUESTIONS {
            let one = wanted(Some(question(MIN_WINDOW_MS + n as i64)));
            assert!(watchers.admits(&one));
            watchers.wanted.insert(n as u64, one);
        }
        assert!(!watchers.admits(&wanted(Some(question(MAX_WINDOW_MS)))));
        assert!(watchers.admits(&wanted(Some(question(MIN_WINDOW_MS)))));
        assert!(watchers.admits(&wanted(None)));
    }

    /// The hub runs at the shortest interval of its watchers, a little late
    /// each round; a slower watcher still gets one event per its own interval.
    #[test]
    fn every_watcher_gets_the_rounds_of_its_own_interval() {
        let rounds: Vec<i64> = (0..12).map(|n| n * 1_007).collect();
        let delivered = |interval_ms: u32| -> Vec<i64> {
            let mut last = None;
            rounds
                .iter()
                .copied()
                .filter(|at| {
                    let send = due(last, *at, interval_ms);
                    if send {
                        last = Some(*at);
                    }
                    send
                })
                .collect()
        };
        assert_eq!(delivered(1_000), rounds);
        assert_eq!(delivered(5_000), [0, 5_035, 10_070]);
        assert!(due(Some(0), 4_800, 5_000), "a round a little early counts");
        assert!(!due(Some(0), 4_700, 5_000));
    }

    /// When the last watcher leaves, the hub leaves the registry and the round
    /// under way is told to stop.
    #[test]
    fn the_last_watcher_leaving_stops_the_hub() {
        let key = (format!("org-{}", uuid::Uuid::new_v4()), "inst".to_string());
        let hub = Arc::new(Hub::new());
        hubs().lock().insert(key.clone(), hub.clone());
        let seat = |id: u64| {
            hub.watchers.lock().wanted.insert(id, wanted(None));
            Seat {
                key: key.clone(),
                hub: hub.clone(),
                id,
            }
        };
        let (first, second) = (seat(1), seat(2));
        drop(first);
        assert!(!hub.deserted.is_cancelled());
        assert!(hubs().lock().contains_key(&key));
        drop(second);
        assert!(hub.deserted.is_cancelled());
        assert!(!hubs().lock().contains_key(&key));
    }

    fn cluster(answered: &[&str], missing: &[&str]) -> ClusterAnswer {
        ClusterAnswer {
            traffic: None,
            cut: None,
            traffic_error: None,
            history: HistorySource::Nodes,
            foreign: Vec::new(),
            database: None,
            nodes_answered: parts(answered),
            nodes_missing: missing
                .iter()
                .map(|node| NodeMissing::new(*node, "no_answer"))
                .collect(),
            rates: Vec::new(),
            bridges: Vec::new(),
            ship: Vec::new(),
        }
    }

    /// The series are asked on the cut of the ranking, so they are read from
    /// the same rows, on the same buckets, up to the same end, even when the
    /// clock has passed a minute or a retention bound in between
    /// (`cluster::tests::a_second_question_on_the_cut_of_the_first_reads_its_buckets`).
    #[test]
    fn the_series_are_asked_on_the_cut_of_the_ranking() {
        let ranked = ClusterAnswer {
            cut: Some(Cut {
                source: TrafficSource::Minutes,
                end_ms: 721 * MINUTE_MS,
                bucket_ms: MINUTE_MS,
            }),
            ..cluster(&["a"], &[])
        };
        let query = TrafficQuery {
            org_id: "org-stats".to_string(),
            filter: TrafficFilter::default(),
            from_ms: 361 * MINUTE_MS,
            to_ms: 720 * MINUTE_MS + 59_000,
            resolution_ms: None,
            per_node: false,
            series_keys: Vec::new(),
            cut: None,
        };
        assert!(series_question(query.clone(), &ranked, Vec::new()).is_none());
        let picked = vec![SeriesKey {
            kind: TrafficKind::Publish,
            subject: parts(&["orders"]),
        }];
        let asked = series_question(query.clone(), &ranked, picked.clone()).expect("asked");
        assert_eq!(
            asked,
            TrafficQuery {
                series_keys: picked,
                cut: ranked.cut,
                ..query
            }
        );
    }

    /// The series of a query are a second question: a node that does not
    /// answer it is missing from the whole answer, and a second question that
    /// cannot be asked makes the answer incomplete.
    #[test]
    fn a_node_missing_from_the_second_question_is_missing_from_the_answer() {
        let mut first = cluster(&["a", "b", "c"], &[]);
        assert!(second_round(&mut first, Ok(cluster(&["a", "c"], &["b"]))).is_some());
        assert_eq!(first.nodes_answered, ["a", "c"]);
        assert_eq!(first.nodes_missing, cluster(&[], &["b"]).nodes_missing);

        let mut first = cluster(&["a"], &[]);
        assert!(second_round(&mut first, Err("membership_unknown")).is_none());
        assert_eq!(first.nodes_missing.len(), 1);
        assert_eq!(first.nodes_missing[0].reason, "membership_unknown");
        assert_eq!(first.traffic_error.as_deref(), Some("membership_unknown"));
    }

    /// The figures and the chart are read as one: an answer covers its range
    /// from the later start of the ranking and the series.
    #[test]
    fn an_answer_covers_its_range_from_the_later_start_of_its_two_questions() {
        let scope = parse_scope(&BusStatsScopeWire::default(), "inst").unwrap();
        let catalog = catalog("inst", &[], &[]);
        let access = access(&catalog, &[], true);
        let covering = |from: Option<i64>| ClusterAnswer {
            traffic: Some(TrafficResult {
                from_ms: 0,
                to_ms: 100,
                source: TrafficSource::Minutes,
                bucket_ms: MINUTE_MS,
                nodes: Vec::new(),
                rows: Vec::new(),
                series: Vec::new(),
                covered_from_ms: from,
            }),
            ..cluster(&["a"], &[])
        };
        let covered = |ranking: Option<i64>, series: Option<i64>| {
            let (ranking, series) = (covering(ranking), covering(series));
            answer_wire(
                &scope,
                &catalog,
                &access,
                &ranking,
                &series,
                &HashMap::new(),
                (0, 100),
            )
            .covered_from_ms
        };
        assert_eq!(covered(None, Some(40)), Some(40));
        assert_eq!(covered(Some(50), Some(40)), Some(50));
        assert_eq!(covered(Some(50), None), Some(50));
        assert_eq!(covered(None, None), None);
    }

    /// What the shared history does on one call: read `database`, fail, or
    /// not finish in time.
    #[derive(Clone)]
    enum Call {
        Reads(Arc<cluster::tests::Database>),
        Fails,
        Slow,
    }

    /// A shared history that does on its n-th call the n-th of `calls` (the
    /// last one from then on). When it `remembers`, a failure makes it known
    /// to be away, as `SharedHistory` is for a while.
    struct Flaky {
        calls: Vec<Call>,
        asked: AtomicUsize,
        remembers: bool,
        failed: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl cluster::History for Flaky {
        fn unavailable(&self) -> Option<String> {
            (self.remembers && self.failed.load(Ordering::SeqCst)).then(|| "network".to_string())
        }

        async fn query(
            &self,
            query: &TrafficQuery,
            retention: crate::metrics::traffic::query::Retention,
            now_ms: i64,
            bounds: &BTreeMap<String, HistoryBounds>,
        ) -> Result<cluster::HistoryRead, String> {
            let n = self.asked.fetch_add(1, Ordering::SeqCst);
            match &self.calls[n.min(self.calls.len() - 1)] {
                Call::Reads(database) => {
                    cluster::History::query(database.as_ref(), query, retention, now_ms, bounds)
                        .await
                }
                Call::Fails => {
                    self.failed.store(true, Ordering::SeqCst);
                    Err("network".to_string())
                }
                Call::Slow => Err("history_slow".to_string()),
            }
        }
    }

    /// A cluster of one node: nobody else is asked.
    struct Alone;

    impl PeerLink for Alone {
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

    /// The ranking is read from the shared history, whose minutes are kept
    /// for 168 hours, of a range three days ago: the file of the node keeps
    /// minutes for 48 hours only, so it has the hour of the range and none
    /// of its minutes. When the history goes away before the series, or
    /// another database is read for them, the series cannot be read on the
    /// minutes of the ranking: both are asked again, on what is there now (the
    /// hour of the file, or the history again). While the history keeps
    /// going away between the two, the series are said to be unavailable.
    /// Another database is told apart by what it is, also when no node has
    /// marks of either; the files read twice, the history slow once and away
    /// the next time, are one reading. The figures are always the same; the
    /// chart is never drawn empty without a word.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_series_are_read_from_what_the_ranking_was_read_from() {
        use crate::metrics::traffic::store::ShipTable;
        use cluster::tests::{postgres, ship, Database, Node, ORG};

        let now = 20_000 * 24 * HOUR_MS + 12 * HOUR_MS + 30 * MINUTE_MS;
        let hour = now / HOUR_MS * HOUR_MS - 72 * HOUR_MS;
        let node = Arc::new(Node::empty("node-a", 0));
        let read = Arc::new(Database::named("db"));
        postgres(&node, 168);
        node.dump(hour + 5 * MINUTE_MS, 3);
        node.dump(hour + 6 * MINUTE_MS, 4);
        node.store.seal(hour + 6 * MINUTE_MS).unwrap();
        ship(&node, &read, ShipTable::Minute, hour + HOUR_MS);
        node.store.maintain(hour + HOUR_MS + MINUTE_MS).unwrap();
        ship(&node, &read, ShipTable::Hour, hour + HOUR_MS);
        assert!(node.store.maintain(now).unwrap().minute_rows_deleted > 0);
        node.set_clock(now);
        // A database the node does not ship to: its whole file answers for it.
        let other = Arc::new(Database::named("other"));

        let catalog = catalog("inst", &["orders"], &[]);
        let access = access(&catalog, &["orders"], false);
        let scope = parse_scope(
            &BusStatsScopeWire {
                kinds: vec!["publish".to_string()],
                series: true,
                ..Default::default()
            },
            "inst",
        )
        .unwrap();
        type Seen = (
            Vec<(Vec<String>, u64)>,
            Vec<(i64, u64)>,
            i64,
            String,
            Option<i64>,
            Option<String>,
            Option<String>,
        );
        let asked_of = |node: &Arc<Node>, calls: Vec<Call>, remembers: bool| {
            let history = Arc::new(Flaky {
                calls,
                asked: AtomicUsize::new(0),
                remembers,
                failed: Default::default(),
            });
            let (node, catalog, access, scope) = (node.clone(), &catalog, &access, &scope);
            async move {
                let ask = |traffic: TrafficQuery| {
                    let local: Arc<dyn LocalStats> = node.clone();
                    let shared: Arc<dyn cluster::History> = history.clone();
                    async move {
                        Ok::<_, &'static str>(
                            cluster::run(
                                local,
                                Arc::new(Alone),
                                Vec::new(),
                                Some(shared),
                                ClusterQuery {
                                    org_id: ORG.to_string(),
                                    traffic: Some(traffic),
                                    rate_topics: Vec::new(),
                                    bridges: false,
                                    ship: false,
                                    peer_timeout: None,
                                    cancel: CancellationToken::new(),
                                },
                                now,
                            )
                            .await,
                        )
                    }
                };
                let query = scope.query(ORG, hour, hour + HOUR_MS);
                let ranked = ranked(ask, query, scope, catalog, access)
                    .await
                    .expect("ranked");
                let wire = ranked_wire(
                    scope,
                    catalog,
                    access,
                    &ranked,
                    &HashMap::new(),
                    (hour, hour + HOUR_MS),
                );
                let seen: Seen = (
                    wire.rows
                        .iter()
                        .map(|r| (r.subject.clone(), r.calls))
                        .collect(),
                    wire.series.iter().map(|p| (p.at_ms, p.calls)).collect(),
                    wire.resolution_ms,
                    wire.history,
                    wire.covered_from_ms,
                    wire.error,
                    wire.series_error,
                );
                (seen, history.asked.load(Ordering::SeqCst))
            }
        };
        let asked = |calls: Vec<Call>, remembers: bool| asked_of(&node, calls, remembers);
        let rows = vec![(parts(&["orders"]), 7)];
        let minutes = vec![(hour + 5 * MINUTE_MS, 3), (hour + 6 * MINUTE_MS, 4)];
        let shared = |series: Vec<(i64, u64)>, width: i64, series_error: Option<&str>| -> Seen {
            (
                rows.clone(),
                series,
                width,
                "shared".to_string(),
                None,
                None,
                series_error.map(str::to_string),
            )
        };
        let reads = Call::Reads(read.clone());

        // The history answers both questions.
        assert_eq!(
            asked(vec![reads.clone()], true).await,
            (shared(minutes.clone(), MINUTE_MS, None), 2)
        );
        // It goes away before the series: both again from the file, on its hour.
        assert_eq!(
            asked(vec![reads.clone(), Call::Fails], true).await,
            (
                (
                    rows.clone(),
                    vec![(hour, 7)],
                    HOUR_MS,
                    "shared_unavailable".to_string(),
                    None,
                    None,
                    None
                ),
                2
            )
        );
        // The series are read from a database the node does not ship to (its
        // whole file has none of the minutes): both again, from the history.
        assert_eq!(
            asked(
                vec![reads.clone(), Call::Reads(other.clone()), reads.clone()],
                true
            )
            .await,
            (shared(minutes.clone(), MINUTE_MS, None), 4)
        );
        // It comes back for the series: both again, from it.
        assert_eq!(
            asked(vec![Call::Fails, reads.clone()], false).await,
            (shared(minutes.clone(), MINUTE_MS, None), 4)
        );
        // It goes away before the series twice: the figures, and no series.
        assert_eq!(
            asked(
                vec![reads.clone(), Call::Fails, reads.clone(), Call::Fails],
                false
            )
            .await,
            (shared(Vec::new(), MINUTE_MS, Some("series_unavailable")), 4)
        );
        // Slow for the ranking, away for the series: the file both times, on
        // its hour, asked once.
        assert_eq!(
            asked(vec![Call::Slow, Call::Fails], false).await,
            (
                (
                    rows.clone(),
                    vec![(hour, 7)],
                    HOUR_MS,
                    "shared_slow".to_string(),
                    None,
                    None,
                    None
                ),
                2
            )
        );

        // A node that shipped nothing (no marks): no node is foreign to any
        // database, and the ranking of database A and the series of B, which
        // holds none of its rows, would be taken for one reading. Both again,
        // from A.
        let a = Arc::new(Database::named("a"));
        let shipper = Node::empty("node-x", 0);
        postgres(&shipper, 168);
        shipper.dump(hour + 5 * MINUTE_MS, 3);
        shipper.dump(hour + 6 * MINUTE_MS, 4);
        shipper.store.seal(hour + 6 * MINUTE_MS).unwrap();
        ship(&shipper, &a, ShipTable::Minute, hour + HOUR_MS);
        let b = Arc::new(Database::named("b"));
        let fresh = Arc::new(Node::empty("node-b", 0));
        postgres(&fresh, 168);
        fresh.set_clock(now);
        assert_eq!(
            asked_of(
                &fresh,
                vec![Call::Reads(a.clone()), Call::Reads(b), Call::Reads(a)],
                true
            )
            .await,
            (shared(minutes.clone(), MINUTE_MS, None), 4)
        );
    }

    /// This node in a hub test: nothing of its own to tell.
    struct Quiet;

    impl LocalStats for Quiet {
        fn node_id(&self) -> String {
            "node-a".to_string()
        }
        fn settings(&self) -> TrafficSettings {
            TrafficSettings::default()
        }
        fn traffic(
            &self,
            _query: &TrafficQuery,
            _unshipped: bool,
        ) -> Result<(TrafficResult, Option<HistoryBounds>), String> {
            Err("stats_not_running".to_string())
        }
        fn publish_rates(&self, _org_id: &str, _topic: &str) -> (u64, u64) {
            (0, 0)
        }
        fn bridges(&self, _org_id: &str) -> Vec<BridgeSnapshot> {
            Vec::new()
        }
        fn ship_state(&self) -> ShipState {
            ShipState::default()
        }
    }

    /// The other node of a hub test: it answers each question `delay` after it
    /// got it (with a refusal), and counts the questions and the waits that
    /// were called off before.
    struct SlowPeer {
        delay: Duration,
        asked: AtomicUsize,
        cancelled: AtomicUsize,
    }

    impl PeerLink for SlowPeer {
        fn ask(
            &self,
            _node: &str,
            _request: &[u8],
            _timeout: Duration,
            cancel: &CancellationToken,
        ) -> Result<Vec<u8>, PeerFailure> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let until = std::time::Instant::now() + self.delay;
            while std::time::Instant::now() < until {
                if cancel.is_cancelled() {
                    self.cancelled.fetch_add(1, Ordering::SeqCst);
                    return Err(PeerFailure::NoAnswer("called off".to_string()));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(PeerFailure::Refused("busy".to_string()))
        }
    }

    /// The source of a hub in a test: a fixed catalog, an empty overview, and
    /// live questions asked of one slow peer through the real `cluster::run`.
    struct TestSource {
        catalog: Arc<Catalog>,
        peer: Arc<SlowPeer>,
        overviews: AtomicUsize,
        /// The window of every live question asked, in order.
        asked: parking_lot::Mutex<Vec<i64>>,
    }

    impl TestSource {
        fn new(delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                catalog: Arc::new(catalog("inst", &[], &[])),
                peer: Arc::new(SlowPeer {
                    delay,
                    asked: AtomicUsize::new(0),
                    cancelled: AtomicUsize::new(0),
                }),
                overviews: AtomicUsize::new(0),
                asked: Default::default(),
            })
        }

        fn asked_of(&self, window_ms: i64) -> usize {
            self.asked
                .lock()
                .iter()
                .filter(|w| **w == window_ms)
                .count()
        }
    }

    #[async_trait::async_trait]
    impl HubSource for TestSource {
        fn org_id(&self) -> String {
            "org".to_string()
        }
        fn instance_id(&self) -> String {
            "inst".to_string()
        }
        fn running(&self) -> bool {
            true
        }
        async fn catalog(&self) -> Result<Arc<Catalog>, ProtocolError> {
            Ok(self.catalog.clone())
        }
        async fn overview(
            &self,
            _cancel: CancellationToken,
        ) -> Result<(Overview, Vec<NodeMissing>), ProtocolError> {
            self.overviews.fetch_add(1, Ordering::SeqCst);
            let overview = Overview {
                topics: Vec::new(),
                groups: Vec::new(),
                keys: KeyGroupNames(HashMap::new()),
                rates: Some(HashMap::new()),
            };
            Ok((overview, Vec::new()))
        }
        async fn live(
            &self,
            query: TrafficQuery,
            cancel: CancellationToken,
        ) -> Option<ClusterAnswer> {
            self.asked.lock().push(query.to_ms - query.from_ms);
            let asked = ClusterQuery {
                org_id: "org".to_string(),
                traffic: Some(query),
                rate_topics: Vec::new(),
                bridges: false,
                ship: false,
                // Long enough that only the peer decides when it answers.
                peer_timeout: Some(self.peer.delay + Duration::from_secs(5)),
                cancel,
            };
            let peers = vec![PeerTarget {
                node_id: "node-b".to_string(),
                unavailable: None,
            }];
            Some(
                cluster::run(
                    Arc::new(Quiet),
                    self.peer.clone(),
                    peers,
                    None,
                    asked,
                    bus::now_ms(),
                )
                .await,
            )
        }
        fn labels(&self, _node_ids: &[String]) -> HashMap<String, String> {
            HashMap::new()
        }
    }

    fn live_watcher(interval_ms: u32, window_ms: i64) -> Wanted {
        Wanted {
            interval_ms,
            overview: false,
            live: Some(question(window_ms)),
        }
    }

    fn hub_of(watchers: Vec<(u64, Wanted)>) -> Arc<Hub> {
        let hub = Arc::new(Hub::new());
        hub.watchers.lock().wanted.extend(watchers);
        hub
    }

    fn hub_key() -> HubKey {
        ("org".to_string(), "inst".to_string())
    }

    /// Waits up to `within` for `done`.
    async fn eventually(within: Duration, done: impl Fn() -> bool) -> bool {
        let until = tokio::time::Instant::now() + within;
        while tokio::time::Instant::now() < until {
            if done() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        done()
    }

    /// Eight live questions, a peer that takes 1.5 s for each: the overview is
    /// published at once, not after the questions; they are asked a group of
    /// `LIVE_CONCURRENCY` at a time, and each answer is published by itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_overview_is_published_without_waiting_for_the_live_questions() {
        let source = TestSource::new(Duration::from_millis(1_500));
        let mut watchers = vec![(
            0,
            Wanted {
                interval_ms: 1_000,
                overview: true,
                live: None,
            },
        )];
        for n in 0..MAX_LIVE_QUESTIONS {
            watchers.push((
                n as u64 + 1,
                live_watcher(1_000, MIN_WINDOW_MS + n as i64 * 1_000),
            ));
        }
        let hub = hub_of(watchers);
        let mut published = hub.published.subscribe();
        let started = tokio::time::Instant::now();
        let task = tokio::spawn(run_hub(hub.clone(), hub_key(), source.clone()));

        tokio::time::timeout(
            Duration::from_secs(5),
            published.wait_for(|p| p.overview.is_some()),
        )
        .await
        .expect("an overview in time")
        .expect("a hub");
        assert!(started.elapsed() < Duration::from_millis(1_000));
        assert!(
            published.borrow().live.is_empty(),
            "no question answered yet"
        );
        assert!(
            eventually(Duration::from_secs(1), || source
                .peer
                .asked
                .load(Ordering::SeqCst)
                == LIVE_CONCURRENCY)
            .await
        );

        tokio::time::timeout(
            Duration::from_secs(10),
            published.wait_for(|p| p.live.len() == MAX_LIVE_QUESTIONS),
        )
        .await
        .expect("every answer in time")
        .expect("a hub");
        assert!(
            started.elapsed() >= Duration::from_millis(2 * 1_500),
            "two groups, one after the other"
        );
        hub.deserted.cancel();
        task.await.unwrap();
    }

    /// A question whose watcher wants it every 10 s is asked once in a few
    /// seconds, while one wanted every second is asked every second, and so
    /// is not the overview wanted every 10 s.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn each_part_is_made_at_the_interval_of_its_own_watchers() {
        let source = TestSource::new(Duration::ZERO);
        let (often, seldom) = (MIN_WINDOW_MS, MIN_WINDOW_MS + 1_000);
        let hub = hub_of(vec![
            (1, live_watcher(1_000, often)),
            (2, live_watcher(10_000, seldom)),
            (
                3,
                Wanted {
                    interval_ms: 10_000,
                    overview: true,
                    live: None,
                },
            ),
        ]);
        let task = tokio::spawn(run_hub(hub.clone(), hub_key(), source.clone()));
        tokio::time::sleep(Duration::from_millis(3_500)).await;
        hub.deserted.cancel();
        task.await.unwrap();
        assert!(source.asked_of(often) >= 3, "{:?}", source.asked.lock());
        assert_eq!(source.asked_of(seldom), 1, "{:?}", source.asked.lock());
        assert_eq!(source.overviews.load(Ordering::SeqCst), 1);
    }

    /// Eight questions and a peer that takes 4 s: the watchers of the first
    /// group leave while it waits. Its questions are called off where they
    /// stand - the waits for the peer end, not at its time - and the second
    /// group is asked at once. When the last watcher leaves, the rest stop the
    /// same way.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_question_nobody_watches_any_more_is_called_off_where_it_stands() {
        let source = TestSource::new(Duration::from_secs(4));
        let window = |n: u64| MIN_WINDOW_MS + n as i64 * 1_000;
        let hub = hub_of(
            (0..MAX_LIVE_QUESTIONS as u64)
                .map(|n| (n, live_watcher(1_000, window(n))))
                .collect(),
        );
        let started = tokio::time::Instant::now();
        let task = tokio::spawn(run_hub(hub.clone(), hub_key(), source.clone()));
        assert!(
            eventually(Duration::from_secs(2), || source
                .peer
                .asked
                .load(Ordering::SeqCst)
                == LIVE_CONCURRENCY)
            .await
        );
        let first: Vec<i64> = source.asked.lock().clone();
        assert_eq!(first.len(), LIVE_CONCURRENCY);
        {
            let mut watchers = hub.watchers.lock();
            watchers
                .wanted
                .retain(|_, wanted| !first.contains(&wanted.live.as_ref().unwrap().window_ms));
        }
        hub.changed.notify_one();

        assert!(
            eventually(Duration::from_secs(1), || {
                source.peer.cancelled.load(Ordering::SeqCst) == LIVE_CONCURRENCY
                    && source.peer.asked.load(Ordering::SeqCst) == MAX_LIVE_QUESTIONS
            })
            .await,
            "asked {}, called off {}",
            source.peer.asked.load(Ordering::SeqCst),
            source.peer.cancelled.load(Ordering::SeqCst)
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "before the peer's time"
        );
        assert!(hub.published.borrow().live.is_empty());

        hub.watchers.lock().wanted.clear();
        hub.deserted.cancel();
        task.await.unwrap();
        assert!(
            eventually(Duration::from_secs(1), || source
                .peer
                .cancelled
                .load(Ordering::SeqCst)
                == MAX_LIVE_QUESTIONS)
            .await
        );
        assert!(started.elapsed() < Duration::from_secs(4));
    }
}
