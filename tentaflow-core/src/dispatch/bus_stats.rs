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
//                             flow names a topic of this instance the caller
//                             may read; a flow with none, or unknown, only for
//                             a caller who may read every topic
//   bridge_out, bridge_in     the topic of the route
//   `__other`, deleted topics only for an org admin who may read every topic
//
// Totals and series are made of the visible rows only.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tentaflow_protocol::bus::{
    BusGroupStatsWire, BusPayload, BusStatsAnswerWire, BusStatsLiveWire, BusStatsPgBridgeWire,
    BusStatsScopeWire, BusStatsSettingsWire, BusStatsShipNodeWire, BusStatsSnapshotWire,
    BusTopicStatsWire, StatsAlarmWire, StatsNodeWire, StatsPointWire, StatsRowWire,
    StatsSeriesKeyWire,
};
use tentaflow_protocol::environment::NodeEnvironment;
use tentaflow_protocol::{BusEnvelope, MessageBody, ProtocolError, ProtocolErrorCode};
use tokio::sync::{watch, Notify};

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
use crate::metrics::traffic::query::{SeriesKey, Totals, TrafficRow, MAX_POINTS};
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
    /// `(instance, topic)` of every bus node of the flow.
    refs: Vec<(String, String)>,
}

struct BridgeInfo {
    name: String,
    /// Route id → topic.
    routes: HashMap<String, String>,
}

/// The names and topics the rows refer to; the same for every caller.
struct Catalog {
    instance_id: String,
    /// Topics of the instance, the bridges' own left out.
    topics: Vec<String>,
    flows: HashMap<String, FlowInfo>,
    bridges: HashMap<String, BridgeInfo>,
}

fn flow_info(flow: &crate::db::models::DbFlow) -> FlowInfo {
    let mut info = FlowInfo {
        name: flow.name.clone(),
        steps: HashMap::new(),
        refs: Vec::new(),
    };
    let Ok(definition) =
        serde_json::from_str::<crate::flow_engine::types::FlowDefinition>(&flow.flow_json)
    else {
        return info;
    };
    for node in definition.nodes {
        let label = node
            .label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .unwrap_or(&node.node_type)
            .to_string();
        if node.node_type == crate::flow_engine::node_adapters::bus_consume::NODE_TYPE
            || node.node_type == crate::flow_engine::node_adapters::bus_publish::NODE_TYPE
        {
            let text = |key: &str| {
                node.config
                    .get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string()
            };
            info.refs.push((text("instance_id"), text("topic")));
        }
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
            .filter_map(|row| {
                let config = crate::bus::bridge::model::BridgeConfig::from_row(row).ok()?;
                let routes = config
                    .routes
                    .into_iter()
                    .map(|r| (r.route_id, r.topic))
                    .collect();
                let name = config.name;
                Some((row.bridge_id.clone(), BridgeInfo { name, routes }))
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

    fn flow(&self, catalog: &Catalog, flow_id: &str) -> bool {
        if self.all_visible {
            return true;
        }
        catalog.flows.get(flow_id).is_some_and(|flow| {
            !flow.refs.is_empty()
                && flow.refs.iter().all(|(instance, topic)| {
                    *instance == catalog.instance_id && self.readable.contains(topic)
                })
        })
    }

    fn row(&self, catalog: &Catalog, kind: TrafficKind, subject: &[String]) -> bool {
        let Some(first) = subject.first() else {
            return false;
        };
        if first == OTHER_SUBJECT {
            return match kind {
                TrafficKind::Flow | TrafficKind::Step => self.all_visible,
                _ => self.sees_everything(),
            };
        }
        match kind {
            TrafficKind::Publish => self.topic(first),
            TrafficKind::Consume | TrafficKind::Fetch => {
                !subject.get(1).is_some_and(|group| is_hidden_group(group)) && self.topic(first)
            }
            TrafficKind::Flow | TrafficKind::Step => self.flow(catalog, first),
            TrafficKind::BridgeOut | TrafficKind::BridgeIn => catalog
                .bridges
                .get(first)
                .and_then(|bridge| subject.get(1).and_then(|route| bridge.routes.get(route)))
                .map_or_else(|| self.sees_everything(), |topic| self.topic(topic)),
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
        }
    }

    /// The series are chosen from the rows of a first answer.
    fn wants_top_series(&self) -> bool {
        self.series && self.series_of.is_empty()
    }
}

/// The keys of the rows with the most calls, the nodes added up.
fn top_series(rows: &[&TrafficRow]) -> Vec<SeriesKey> {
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

fn visible_rows<'a>(
    answer: &'a ClusterAnswer,
    catalog: &'a Catalog,
    access: &'a Access,
) -> impl Iterator<Item = &'a TrafficRow> {
    answer
        .traffic
        .iter()
        .flat_map(|t| &t.rows)
        .filter(move |row| access.row(catalog, row.kind, &row.subject))
}

async fn cluster_answer(
    g: &Gate,
    db: &DbPool,
    query: TrafficQuery,
    rate_topics: Vec<String>,
) -> Result<ClusterAnswer, &'static str> {
    g.svc
        .stats_cluster_query(
            db.clone(),
            ClusterQuery {
                org_id: g.org_id.clone(),
                traffic: Some(query),
                rate_topics,
                bridges: false,
                ship: true,
                peer_timeout: None,
            },
        )
        .await
}

/// A rounded mean or a percentile, only when something was measured.
fn measured(count: u64, value: impl FnOnce() -> u64) -> Option<u64> {
    (count > 0).then(value)
}

fn row_wire(catalog: &Catalog, row: &TrafficRow) -> StatsRowWire {
    let totals: &Totals = &row.totals;
    let (sizes, durations) = (totals.size_hist(), totals.dur_hist());
    let (sized, timed) = (sizes.total(), durations.total());
    let mean = |sum: u64, count: u64| (sum + count / 2).checked_div(count).unwrap_or(0);
    let first = row.subject.first().map(String::as_str).unwrap_or_default();
    let second = row.subject.get(1);
    let (label, detail) = match row.kind {
        TrafficKind::Flow | TrafficKind::Step => {
            let flow = catalog.flows.get(first);
            let step = (row.kind == TrafficKind::Step)
                .then(|| flow.zip(second).and_then(|(f, id)| f.steps.get(id)))
                .flatten();
            (flow.map(|f| f.name.clone()), step.cloned())
        }
        TrafficKind::BridgeOut | TrafficKind::BridgeIn => {
            let bridge = catalog.bridges.get(first);
            (
                bridge.map(|b| b.name.clone()),
                bridge
                    .zip(second)
                    .and_then(|(b, id)| b.routes.get(id))
                    .cloned(),
            )
        }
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
        size_avg: measured(sized, || mean(totals.bytes, sized)),
        size_max: measured(sized, || totals.size_max),
        size_p50: measured(sized, || sizes.percentile(0.5)),
        size_p95: measured(sized, || sizes.percentile(0.95)),
        dur_avg_us: measured(timed, || mean(totals.dur_sum_us, timed)),
        dur_p50_us: measured(timed, || durations.percentile(0.5)),
        dur_p95_us: measured(timed, || durations.percentile(0.95)),
        dur_p99_us: measured(timed, || durations.percentile(0.99)),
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
        .map(|m| node_wire(&m.node_id, labels, Some(m.reason.clone())))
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
        .map(|row| row_wire(catalog, row))
        .collect();
    let series: Vec<StatsPointWire> = series_from
        .traffic
        .iter()
        .flat_map(|t| &t.series)
        .filter(|point| access.row(catalog, point.kind, &point.subject))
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
                dur_p95_us: measured(durations.total(), || durations.percentile(0.95)),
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
        nodes_missing: vec![StatsNodeWire {
            node_id: String::new(),
            node_label: String::new(),
            reason: Some("membership_unknown".to_string()),
        }],
        topics_visible: access.topics_visible,
        topics_total: access.topics_total,
        error: Some("membership_unknown".to_string()),
        ..Default::default()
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
    let mut query = scope.query(&g.org_id, from_ms, to_ms);
    let Ok(answer) = cluster_answer(&g, &ctx.state.db, query.clone(), Vec::new()).await else {
        return Ok(BusPayload::StatsQueryResponse {
            answer: unknown_membership(&access, (from_ms, to_ms)),
        });
    };
    let mut series_answer = None;
    if scope.wants_top_series() {
        let rows: Vec<&TrafficRow> = visible_rows(&answer, &catalog, &access).collect();
        query.series_keys = top_series(&rows);
        if !query.series_keys.is_empty() {
            series_answer = cluster_answer(&g, &ctx.state.db, query, Vec::new())
                .await
                .ok();
        }
    }
    let labels = labels_of(ctx, &answer);
    Ok(BusPayload::StatsQueryResponse {
        answer: answer_wire(
            &scope,
            &catalog,
            &access,
            &answer,
            series_answer.as_ref().unwrap_or(&answer),
            &labels,
            (from_ms, to_ms),
        ),
    })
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
    };
    let Ok(answer) = g.svc.stats_cluster_query(ctx.state.db.clone(), asked).await else {
        view.nodes_missing = vec![StatsNodeWire {
            node_id: String::new(),
            node_label: String::new(),
            reason: Some("membership_unknown".to_string()),
        }];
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

/// One round of the hub: everything its watchers need, not yet filtered.
struct Frame {
    at_ms: i64,
    catalog: Arc<Catalog>,
    overview: Option<Arc<Overview>>,
    cache: Arc<parking_lot::Mutex<OverviewCache>>,
    /// Nodes that gave no publish rates.
    rates_missing: Vec<NodeMissing>,
    live: HashMap<BusStatsLiveWire, Arc<LiveAnswer>>,
    labels: HashMap<String, String>,
}

struct LiveAnswer {
    scope: Scope,
    range: (i64, i64),
    /// `None` when the membership of the instance cannot be read.
    answer: Option<ClusterAnswer>,
}

#[derive(Default)]
struct Watchers {
    next_id: u64,
    wanted: HashMap<u64, Wanted>,
    /// The series each watcher of a live question picked from the last round.
    series: HashMap<u64, (BusStatsLiveWire, Vec<SeriesKey>)>,
}

/// The one producer of an (organization, instance) while somebody watches it.
struct Hub {
    watchers: parking_lot::Mutex<Watchers>,
    frames: watch::Sender<Option<Arc<Frame>>>,
    changed: Notify,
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
        if empty
            && registry
                .get(&self.key)
                .is_some_and(|held| Arc::ptr_eq(held, &self.hub))
        {
            registry.remove(&self.key);
        }
        drop(registry);
        self.hub.changed.notify_one();
    }
}

/// Takes a place in the hub of `g`'s organization and instance, starting it
/// when this is the first watcher.
fn join(db: &DbPool, ctx: &HandlerContext, g: &Gate, wanted: Wanted) -> Seat {
    let key = (g.org_id.clone(), g.svc.instance_id().to_string());
    let mut registry = hubs().lock();
    let mut started = None;
    let hub = registry
        .entry(key.clone())
        .or_insert_with(|| {
            let hub = Arc::new(Hub {
                watchers: Default::default(),
                frames: watch::Sender::new(None),
                changed: Notify::new(),
            });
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
            tokio::spawn(run_hub(hub, ctx.clone(), db.clone(), g.clone()));
        }
        None => hub.changed.notify_one(),
    }
    Seat { key, hub, id }
}

/// How many watchers the hub of an (organization, instance) has; 0 with no hub.
#[cfg(test)]
pub(super) fn watchers_of(org_id: &str, instance_id: &str) -> usize {
    hubs()
        .lock()
        .get(&(org_id.to_string(), instance_id.to_string()))
        .map_or(0, |hub| hub.watchers.lock().wanted.len())
}

/// What the watchers want of the next round.
struct Demand {
    interval: Duration,
    overview: bool,
    /// Every distinct live question with the series its watchers picked.
    live: HashMap<BusStatsLiveWire, Vec<SeriesKey>>,
}

impl Hub {
    fn demand(&self) -> Option<Demand> {
        let watchers = self.watchers.lock();
        let interval = watchers.wanted.values().map(|w| w.interval_ms).min()?;
        let mut live: HashMap<BusStatsLiveWire, Vec<SeriesKey>> = HashMap::new();
        for (id, wanted) in &watchers.wanted {
            let Some(question) = &wanted.live else {
                continue;
            };
            let keys = live.entry(question.clone()).or_default();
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
            interval: Duration::from_millis(u64::from(interval)),
            overview: watchers.wanted.values().any(|w| w.overview),
            live,
        })
    }
}

/// The rates of the topics, added over the cluster.
async fn cluster_rates(
    g: &Gate,
    db: &DbPool,
    topics: &[String],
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
                },
            )
            .await;
        let Ok(answer) = answer else {
            return (
                None,
                vec![NodeMissing {
                    node_id: String::new(),
                    reason: "membership_unknown".to_string(),
                }],
            );
        };
        for rate in answer.rates {
            rates.insert(rate.topic, (rate.records_per_s, rate.bytes_per_s));
        }
        missing = answer.nodes_missing;
    }
    (Some(rates), missing)
}

async fn round(
    ctx: &HandlerContext,
    db: &DbPool,
    g: &Gate,
    demand: &Demand,
) -> Result<Frame, ProtocolError> {
    let (load_db, load_g, overview) = (db.clone(), g.clone(), demand.overview);
    let (catalog, overview) = run_blocking(move || {
        let catalog = Catalog::load(&load_db, load_g.svc.instance_id(), &load_g.org_id)?;
        let overview = overview
            .then(|| Overview::load(&load_g.svc, &load_db, &load_g.org_id, None))
            .transpose()?;
        Ok((catalog, overview))
    })
    .await?;
    let mut rates_missing = Vec::new();
    let overview = match overview {
        Some(mut overview) => {
            let topics: Vec<String> = overview.topics.iter().map(|t| t.name.clone()).collect();
            (overview.rates, rates_missing) = cluster_rates(g, db, &topics).await;
            Some(Arc::new(overview))
        }
        None => None,
    };
    let at_ms = bus::now_ms();
    let mut live = HashMap::new();
    let mut ids: HashSet<String> = rates_missing.iter().map(|m| m.node_id.clone()).collect();
    for (question, picked) in &demand.live {
        // Validated when the watcher joined.
        let Ok(scope) = parse_scope(&question.scope, g.svc.instance_id()) else {
            continue;
        };
        let range = (at_ms - question.window_ms, at_ms);
        let mut query = scope.query(&g.org_id, range.0, range.1);
        if scope.wants_top_series() {
            query.series_keys = picked.clone();
        }
        let answer = cluster_answer(g, db, query, Vec::new()).await.ok();
        if let Some(answer) = &answer {
            ids.extend(answer.nodes_answered.iter().cloned());
            ids.extend(answer.nodes_missing.iter().map(|m| m.node_id.clone()));
        }
        live.insert(
            question.clone(),
            Arc::new(LiveAnswer {
                scope,
                range,
                answer,
            }),
        );
    }
    let ids: Vec<String> = ids.into_iter().filter(|id| !id.is_empty()).collect();
    Ok(Frame {
        at_ms,
        catalog: Arc::new(catalog),
        overview,
        cache: Default::default(),
        rates_missing,
        live,
        labels: node_labels(&ctx.state, &ids),
    })
}

/// The shortest time between two rounds, also when a new watcher wakes the hub.
const MIN_GAP: Duration = Duration::from_millis(MIN_INTERVAL_MS as u64);

/// Produces a round per interval until the last watcher leaves. `g` and `ctx`
/// are the first watcher's: they only name the organization and the instance
/// here, what a watcher may see is decided in its own task.
async fn run_hub(hub: Arc<Hub>, ctx: HandlerContext, db: DbPool, g: Gate) {
    while let Some(demand) = hub.demand() {
        let started = tokio::time::Instant::now();
        let mut g = g.clone();
        // The instance may have been restarted since the hub began.
        match bus::instance(&g.instance) {
            Some(svc) => g.svc = svc,
            None => {
                // Watchers notice it at their own permission check.
                tokio::time::sleep(demand.interval).await;
                continue;
            }
        }
        match round(&ctx, &db, &g, &demand).await {
            Ok(frame) => {
                hub.frames.send_replace(Some(Arc::new(frame)));
            }
            Err(e) => {
                tracing::warn!(error = %e.message, "bus statistics stream: a round failed")
            }
        }
        let next = started + demand.interval;
        tokio::select! {
            _ = tokio::time::sleep_until(next) => {}
            _ = hub.changed.notified() => {
                tokio::time::sleep_until(started + MIN_GAP).await;
            }
        }
    }
}

/// The event of `frame` for one watcher, and the series it picks for the next
/// round. Blocking.
fn event_for(
    g: &Gate,
    org_admin: bool,
    wanted: &Wanted,
    frame: &Frame,
    seq: u64,
) -> (BusPayload, Vec<SeriesKey>) {
    let bctx = bus_ctx(g);
    let access = Access::of(&g.svc, &bctx, org_admin, &frame.catalog);
    let snapshot = frame
        .overview
        .as_ref()
        .filter(|_| wanted.overview)
        .map(|overview| overview.snapshot(&g.svc, &bctx, &access, &mut frame.cache.lock()));
    let mut picked = Vec::new();
    let mut nodes_missing = missing_wire(&frame.rates_missing, &[], &frame.labels);
    let live = wanted
        .live
        .as_ref()
        .and_then(|question| frame.live.get(question))
        .map(|live| match &live.answer {
            None => unknown_membership(&access, live.range),
            Some(answer) => {
                if live.scope.wants_top_series() {
                    let rows: Vec<&TrafficRow> =
                        visible_rows(answer, &frame.catalog, &access).collect();
                    picked = top_series(&rows);
                }
                let mut wire = answer_wire(
                    &live.scope,
                    &frame.catalog,
                    &access,
                    answer,
                    answer,
                    &frame.labels,
                    live.range,
                );
                // The round asked for the series every watcher picked; each gets
                // its own.
                if live.scope.wants_top_series() {
                    wire.series.retain(|point| {
                        picked.iter().any(|key| {
                            key.kind.as_str() == point.kind && key.subject == point.subject
                        })
                    });
                }
                wire
            }
        });
    if let Some(live) = &live {
        for node in &live.nodes_missing {
            if !nodes_missing.iter().any(|n| n.node_id == node.node_id) {
                nodes_missing.push(node.clone());
            }
        }
    }
    let event = BusPayload::StatsEvent {
        seq,
        at_ms: frame.at_ms,
        snapshot,
        live,
        nodes_missing,
    };
    (event, picked)
}

/// Sends one watcher its events until the connection goes, the stream is
/// cancelled or the caller loses the right to read the instance.
async fn serve(
    ctx: HandlerContext,
    instance_id: String,
    wanted: Wanted,
    sub: Arc<Subscription>,
) -> Result<(), ProtocolError> {
    let check_ctx = ctx.clone();
    let check_id = instance_id.clone();
    let g = run_blocking(move || gate_read(&check_ctx, &check_id)).await?;
    let seat = join(&ctx.state.db, &ctx, &g, wanted.clone());
    let mut frames = seat.hub.frames.subscribe();
    let mut seq = 0u64;
    loop {
        tokio::select! {
            // The writer drops the receiver when the client cancels the stream
            // or goes away.
            _ = sub.tx.closed() => return Ok(()),
            changed = frames.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
        }
        let Some(frame) = frames.borrow_and_update().clone() else {
            continue;
        };
        // A watcher that wants a live question joins between rounds: skip the
        // round that did not ask it.
        if wanted
            .live
            .as_ref()
            .is_some_and(|q| !frame.live.contains_key(q))
        {
            continue;
        }
        seq += 1;
        let (event_ctx, event_id, event_wanted) =
            (ctx.clone(), instance_id.clone(), wanted.clone());
        let (event, picked) = run_blocking(move || {
            // Asked again every time: a right taken away ends the stream.
            let g = gate_read(&event_ctx, &event_id)?;
            Ok(event_for(
                &g,
                is_org_admin(&event_ctx),
                &event_wanted,
                &frame,
                seq,
            ))
        })
        .await?;
        if let Some(question) = &wanted.live {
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
        // A slow reader loses a round, never delays the others.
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
