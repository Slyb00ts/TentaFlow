// =============================================================================
// File: bus/bridge/supervisor.rs - which pumps run on this node
// =============================================================================
// PLAN-M5-MOSTKI section 14.3. One supervisor per running engine. Every tick
// it reads the bridges of the instance and brings the running pumps to what
// the rows say:
//
//   not enabled                      -> no pump, `bridge_disabled`
//   another environment than the node -> no pump, `environment_mismatch`
//   key disabled / gone              -> no pump, `key_disabled` / `key_missing`
//   configuration unusable           -> no pump, `config_invalid`
//   a mesh is configured and replication is not up yet
//                                    -> no pump, `waiting_for_replication`
//   otherwise: per enabled route
//     out: a pump on every node (it idles when the node leads nothing)
//     in : a pump while this node leads partition 0 of the topic, started
//          after the role has been stable for a second, stopped when lost
//
// A change of the row (`generation`) or of a secret restarts the bridge's
// pumps and connection. A pump that was cancelled is awaited (it may be inside
// a publish) before a replacement for the same route starts. The status of
// every bridge on this node goes to `__bus.bridge-status` every few seconds
// and, per route and minute, into the local history.
//
// Blocking work (database reads, secret decryption, TLS building) runs on the
// blocking pool, not on the async worker that ticks.
// =============================================================================

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::auth::actor::ActorKind;
use crate::bus::instance::BusInstanceId;
use crate::bus::{BusCallContext, BusService};
use crate::crypto::SettingsCipher;
use crate::db::repository::bus_bridges::DbBusBridge;

use super::audit::{self, BridgeAudit};
use super::backoff::{Clock, SystemClock};
use super::cursor_store::{BusCursorStore, CursorStore};
use super::driver::{DriverFactory, DriverSpec, SharedConnection, UnavailableDriverFactory};
use super::mapping::{RouteMapping, WireIdentity};
use super::metrics::{self, BridgeLedger, BridgeMetrics};
use super::model::{
    BridgeConfig, BridgeKind, BridgeRoute, BridgeSecret, RouteDirection, SECRET_NAMES,
};
use super::pump::{blocking, PumpEnv, PumpLimits, PumpTimings, RouteRuntime, IN_STABLE_ROLE};
use super::status::{self, BridgeSnapshot, BridgeState, PumpStats, Sample, SNAPSHOT_VERSION};
use super::store::{self, BridgeKeyError};
use super::tls::{self, TlsSettings};
use super::{pump_in, pump_out, BRIDGE_ORIGIN};

/// How long one pump gets to end after it was told to stop, before it is
/// dropped at its next await point.
pub(crate) const PUMP_STOP_BUDGET: Duration = Duration::from_secs(1);
/// How long the sources get to drop what they keep for a route that is gone.
const DISCARD_BUDGET: Duration = Duration::from_secs(3);
/// Ticks on which a group deleted by a removal is deleted once more.
const RECHECK_TICKS: u8 = 2;

#[derive(Debug, Clone, Copy)]
pub struct SupervisorConfig {
    pub tick: Duration,
    pub status_every: Duration,
    pub sample_every: Duration,
    pub stable_role: Duration,
    pub timings: PumpTimings,
    /// Whether pumps must wait for a replication coordinator. `None` asks the
    /// node (`replication::router::mesh_expected`): a node whose mesh is
    /// configured never pumps before replication is up. Tests pin it.
    pub replication_required: Option<bool>,
    /// How long a bridge may wait for replication before it says so loudly
    /// (one `warn!` per bridge and a plain detail in the status).
    pub wait_warn_after: Duration,
    /// How long a consumer group must be seen as an orphan, tick after tick,
    /// before it is deleted.
    pub orphan_grace: Duration,
    /// How long after a change of the bridge a secret that has not reached
    /// this node is awaited: the secrets travel apart from the bridge row and
    /// come to the other nodes a little later, so until then the bridge is
    /// waiting, not refused. Past it the secret is reported missing.
    pub secret_wait: Duration,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(2),
            status_every: Duration::from_secs(5),
            sample_every: Duration::from_secs(60),
            stable_role: IN_STABLE_ROLE,
            timings: PumpTimings::default(),
            replication_required: None,
            wait_warn_after: Duration::from_secs(5 * 60),
            orphan_grace: Duration::from_secs(10 * 60),
            secret_wait: Duration::from_secs(2 * 60),
        }
    }
}

struct PumpHandle {
    direction: RouteDirection,
    cancel: CancellationToken,
    join: JoinHandle<()>,
    stats: Arc<PumpStats>,
}

/// Which in routes of a retired entry the source is to forget.
struct Discard {
    bridge_id: String,
    /// The routes that stay (even switched off): everything else is gone.
    kept: HashSet<String>,
}

/// A route as the snapshot shows it when no pump speaks for it.
struct RouteMeta {
    route_id: String,
    direction: RouteDirection,
    topic: String,
    state: BridgeState,
    since_ms: i64,
    detail: Option<String>,
}

struct Entry {
    /// The bridge's key: its out groups are `k:<key_uid>.br-<route>`.
    key_uid: String,
    signature: String,
    generation: i64,
    conn: Option<Arc<SharedConnection>>,
    pumps: HashMap<String, PumpHandle>,
    /// Pumps that were told to stop and have not ended yet, by route: no
    /// replacement for the route starts before the old one is gone.
    draining: HashMap<String, JoinHandle<()>>,
    routes: Vec<RouteMeta>,
    state: BridgeState,
    since_ms: i64,
    detail: Option<String>,
    cert_expires_ms: Option<i64>,
    /// Totals at the last local sample, per route: samples hold the change.
    sampled: HashMap<String, (u64, u64)>,
    /// What was last written to `bus_bridge_state`, per route.
    stored: HashMap<String, (i64, i64)>,
    /// The long wait for replication was already logged for this entry.
    waiting_warned: bool,
    /// The counters of the pumps of the entry this one replaced, by route: a
    /// route that is still there goes on counting where it was, so an edit of
    /// the bridge does not zero the totals of its routes.
    carried: HashMap<String, Arc<PumpStats>>,
}

impl Entry {
    fn blocked(
        generation: i64,
        routes: Vec<RouteMeta>,
        state: BridgeState,
        since_ms: i64,
        detail: Option<String>,
    ) -> Self {
        Self {
            key_uid: String::new(),
            signature: String::new(),
            generation,
            conn: None,
            pumps: HashMap::new(),
            draining: HashMap::new(),
            routes,
            state,
            since_ms,
            detail,
            cert_expires_ms: None,
            sampled: HashMap::new(),
            stored: HashMap::new(),
            waiting_warned: false,
            carried: HashMap::new(),
        }
    }
}

#[derive(Default)]
struct State {
    /// `(org_id, bridge_id)` -> what runs for it.
    bridges: HashMap<(String, String), Entry>,
    /// Orgs being purged: their bridges are left alone until their rows are
    /// gone (a tick between the stop and the delete must not restart them).
    purging: HashSet<String>,
    last_status: Option<Instant>,
    last_sample: Option<Instant>,
    closed: bool,
    /// Since when each `(org, group)` has been seen as an orphan, without a
    /// break (`sweep_orphan_groups`).
    orphan_since: HashMap<(String, String), Instant>,
    /// Backlog of the out routes that have no pump, by `(org, bridge, route)`:
    /// what the group has not committed, read each tick, so a stopped route
    /// shows the same number as the consumers tab.
    idle_backlog: HashMap<(String, String, String), u64>,
    /// When the idle backlog was last read (every `status_every`).
    idle_read_at: Option<Instant>,
    /// Bridges waiting for a secret that has not reached this node, by
    /// `(org, bridge)`: the `updated_at_ms` of the version waited on and when
    /// this supervisor first saw it wait. Bounds the wait by the local
    /// monotonic clock, whatever the writer's clock stamped on the row.
    secret_awaited_since: HashMap<(String, String), (i64, Instant)>,
    /// Start offsets of groups that never committed, found once and kept.
    new_group_starts: crate::bus::NewGroupStarts,
    /// Groups deleted a moment ago with the ticks left to delete them once
    /// more: a commit or dead letter that was in flight when the pump was
    /// dropped can write its offsets after the first delete.
    recheck: Vec<(String, String, u8)>,
}

enum Evaluated {
    /// The row or the key could not be read now: leave everything as it is.
    Skip,
    Blocked(BridgeState, Option<String>),
    Run {
        cfg: Box<BridgeConfig>,
        signature: String,
    },
}

pub struct BridgeSupervisor {
    svc: Arc<BusService>,
    factory: Arc<dyn DriverFactory>,
    cipher: Option<Arc<SettingsCipher>>,
    clock: Arc<dyn Clock>,
    config: SupervisorConfig,
    state: parking_lot::Mutex<State>,
    cancel: CancellationToken,
    task: parking_lot::Mutex<Option<JoinHandle<()>>>,
    /// Held by the tick loop for as long as it lives: a supervisor started for
    /// an instance that is being re-enabled waits here for the one before it.
    instance_lock: Arc<tokio::sync::Mutex<()>>,
    /// What the windowed audit rows (`bus.bridge.state`, `delivery_failed`,
    /// `loop_dropped`) have already reported.
    audit: BridgeAudit,
    /// Keeps the exported counters monotonic across dropped pumps.
    ledger: Arc<BridgeLedger>,
}

/// Whether the login of `auth` is a user name and a password: a connection
/// without the password then can only be refused, so it says so up front.
fn login_needs_password(auth: &serde_json::Map<String, serde_json::Value>) -> bool {
    let has_user = auth
        .get("username")
        .and_then(|v| v.as_str())
        .is_some_and(|u| !u.is_empty());
    match auth.get("mechanism").and_then(|v| v.as_str()) {
        Some("plain" | "scram_sha_256" | "scram_sha_512") => true,
        None => has_user,
        Some(_) => false,
    }
}

/// Whether `cfg` is a message journal that writes to a file of this node (no
/// host to connect to).
pub(crate) fn journal_is_local(cfg: &BridgeConfig) -> bool {
    cfg.kind == BridgeKind::MessageLog
        && cfg
            .endpoint
            .get("backend")
            .and_then(serde_json::Value::as_str)
            == Some(super::journal::BACKEND_SQLITE)
}

/// Every out pump's group starts with this (`pump::out_group`).
pub(crate) const OUT_GROUP_PREFIX: &str = "k:";

/// `(key uid, route id)` of an out pump's group `k:<key uid>.br-<route id>`.
pub(crate) fn split_out_group(group: &str) -> Option<(&str, &str)> {
    let (key, route) = group.strip_prefix(OUT_GROUP_PREFIX)?.split_once(".br-")?;
    let canonical =
        |text: &str| uuid::Uuid::parse_str(text).is_ok_and(|u| u.hyphenated().to_string() == text);
    (canonical(key) && canonical(route)).then_some((key, route))
}

fn now_ms() -> i64 {
    crate::bus::now_ms()
}

/// `host` or `host:port` (`[v6]:port`), with `endpoint.port` as the default.
/// An error never quotes the host text: a mistyped `user:secret@host` must not
/// reach the status, the status topic or the logs.
pub(crate) fn parse_hosts(
    endpoint: &serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<(String, u16)>, String> {
    let default_port = endpoint
        .get("port")
        .and_then(serde_json::Value::as_u64)
        .and_then(|p| u16::try_from(p).ok());
    let hosts = endpoint
        .get("hosts")
        .and_then(serde_json::Value::as_array)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "the connection names no host".to_string())?;
    hosts
        .iter()
        .enumerate()
        .map(|(n, entry)| {
            let number = n + 1;
            let text = entry
                .as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| format!("host {number} is not text"))?;
            let (host, port) = if let Some(rest) = text.strip_prefix('[') {
                let (host, tail) = rest
                    .split_once(']')
                    .ok_or_else(|| format!("host {number} is not a valid address"))?;
                (host.to_string(), tail.strip_prefix(':').map(str::to_string))
            } else if text.matches(':').count() == 1 {
                let (host, port) = text.split_once(':').unwrap_or((text, ""));
                (host.to_string(), Some(port.to_string()))
            } else {
                (text.to_string(), None)
            };
            let port = match port {
                Some(p) => p
                    .parse::<u16>()
                    .map_err(|_| format!("host {number} has an invalid port"))?,
                None => default_port.ok_or_else(|| format!("host {number} has no port"))?,
            };
            Ok((host, port))
        })
        .collect()
}

fn instance_locks() -> &'static DashMap<String, Arc<tokio::sync::Mutex<()>>> {
    static LOCKS: OnceLock<DashMap<String, Arc<tokio::sync::Mutex<()>>>> = OnceLock::new();
    LOCKS.get_or_init(DashMap::new)
}

impl BridgeSupervisor {
    pub fn new(
        svc: Arc<BusService>,
        factory: Arc<dyn DriverFactory>,
        cipher: Option<Arc<SettingsCipher>>,
        clock: Arc<dyn Clock>,
        config: SupervisorConfig,
    ) -> Arc<Self> {
        Self::new_with_ledger(
            svc,
            factory,
            cipher,
            clock,
            config,
            Arc::new(BridgeLedger::default()),
        )
    }

    /// Like `new`, counting into `ledger` (the process-wide one of the
    /// instance, so a supervisor started again goes on where the last stopped).
    pub fn new_with_ledger(
        svc: Arc<BusService>,
        factory: Arc<dyn DriverFactory>,
        cipher: Option<Arc<SettingsCipher>>,
        clock: Arc<dyn Clock>,
        config: SupervisorConfig,
        ledger: Arc<BridgeLedger>,
    ) -> Arc<Self> {
        let instance_lock = instance_locks()
            .entry(svc.instance_id().to_string())
            .or_default()
            .clone();
        Arc::new(Self {
            svc,
            factory,
            cipher,
            clock,
            config,
            state: parking_lot::Mutex::new(State::default()),
            cancel: CancellationToken::new(),
            task: parking_lot::Mutex::new(None),
            instance_lock,
            audit: BridgeAudit::default(),
            ledger,
        })
    }

    /// The node id the snapshots carry: the coordinator's once there is one.
    fn node_id(&self) -> String {
        self.svc
            .replication()
            .map(|c| c.local_node_id())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| "local".to_string())
    }

    /// Starts the tick loop on the current runtime. It first waits for the
    /// previous supervisor of the same instance to be gone.
    pub fn spawn(self: &Arc<Self>) {
        let this = self.clone();
        let handle = tokio::spawn(async move {
            let _alone = tokio::select! {
                guard = this.instance_lock.clone().lock_owned() => guard,
                _ = this.cancel.cancelled() => return,
            };
            this.forget_deleted_bridges().await;
            while !this.cancel.is_cancelled() {
                this.reconcile_once().await;
                this.housekeeping().await;
                tokio::select! {
                    _ = this.cancel.cancelled() => break,
                    _ = tokio::time::sleep(this.config.tick) => {}
                }
            }
        });
        *self.task.lock() = Some(handle);
    }

    // -- one reconcile ------------------------------------------------------

    pub async fn reconcile_once(self: &Arc<Self>) {
        self.reconcile_rows().await;
        self.refresh_idle_backlog().await;
        self.recheck_deleted_groups().await;
        self.sweep_orphan_groups().await;
    }

    /// Reads the backlog of every out route that has no pump (a disabled key,
    /// a paused or blocked bridge): the group keeps filling while nothing
    /// sends.
    async fn refresh_idle_backlog(self: &Arc<Self>) {
        let targets: Vec<(String, String, String, String)> = {
            let mut st = self.state.lock();
            if st.closed {
                return;
            }
            let due = st
                .idle_read_at
                .is_none_or(|at| at.elapsed() >= self.config.status_every);
            if !due {
                return;
            }
            st.idle_read_at = Some(Instant::now());
            st.bridges
                .iter()
                .flat_map(|((org, bridge), entry)| {
                    entry
                        .routes
                        .iter()
                        .filter(|r| {
                            r.direction == RouteDirection::Out
                                && !entry.pumps.contains_key(&r.route_id)
                        })
                        .map(move |r| {
                            (
                                org.clone(),
                                bridge.clone(),
                                r.route_id.clone(),
                                r.topic.clone(),
                            )
                        })
                })
                .collect()
        };
        if targets.is_empty() {
            self.state.lock().idle_backlog.clear();
            return;
        }
        let mut starts = std::mem::take(&mut self.state.lock().new_group_starts);
        let this = self.clone();
        let read = blocking(move || {
            let rows = store::list_instance(this.svc.db(), this.svc.instance_id()).ok()?;
            // Each row is read once: its key and the time of each of its routes.
            let mut by_bridge: HashMap<(String, String), (String, HashMap<String, Option<i64>>)> =
                HashMap::new();
            for row in &rows {
                let times = BridgeConfig::from_row(row)
                    .map(|c| {
                        c.routes
                            .into_iter()
                            .map(|r| (r.route_id, r.created_at_ms.or(Some(row.created_at_ms))))
                            .collect()
                    })
                    .unwrap_or_default();
                by_bridge.insert(
                    (row.org_id.clone(), row.bridge_id.clone()),
                    (row.key_uid.clone(), times),
                );
            }
            let mut found: HashMap<(String, String, String), u64> = HashMap::new();
            for (org, bridge, route, topic) in targets {
                let Some((key_uid, times)) = by_bridge.get(&(org.clone(), bridge.clone())) else {
                    continue;
                };
                let group = super::pump::out_group(key_uid, &route);
                let created_at = times.get(&route).copied().flatten();
                if let Ok(lag) =
                    this.svc
                        .route_group_backlog(&org, &group, &topic, created_at, &mut starts)
                {
                    found.insert((org, bridge, route), lag);
                }
            }
            Some((found, starts))
        })
        .await
        .flatten();
        if let Some((found, starts)) = read {
            let mut st = self.state.lock();
            if !st.closed {
                st.idle_backlog = found;
                st.new_group_starts = starts;
            }
        }
    }

    async fn reconcile_rows(self: &Arc<Self>) {
        if self.state.lock().closed {
            return;
        }
        let this = self.clone();
        let rows = match blocking(move || -> anyhow::Result<_> {
            let mut rows = store::list_instance(this.svc.db(), this.svc.instance_id())?;
            // The bridges of a deleted organization end as deleted ones do, and
            // none starts again after a restart of the node.
            let deleted = crate::db::repository::erasures::deleted_org_ids(this.svc.db())?;
            rows.retain(|row| !deleted.contains(&row.org_id));
            Ok(rows)
        })
        .await
        {
            Some(Ok(rows)) => rows,
            Some(Err(e)) => {
                tracing::warn!(instance = self.svc.instance_id(), error = %e, "bridges: cannot read the bridge rows");
                return;
            }
            None => return,
        };
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut orgs_with_rows: HashSet<String> = HashSet::new();
        for row in rows {
            seen.insert((row.org_id.clone(), row.bridge_id.clone()));
            orgs_with_rows.insert(row.org_id.clone());
            if self.cancel.is_cancelled() {
                return;
            }
            if self.state.lock().purging.contains(&row.org_id) {
                continue;
            }
            self.reconcile_bridge(row).await;
        }
        let gone: Vec<((String, String), Entry)> = {
            let mut state = self.state.lock();
            state.purging.retain(|org| orgs_with_rows.contains(org));
            state.secret_awaited_since.retain(|k, _| seen.contains(k));
            let keys: Vec<_> = state
                .bridges
                .keys()
                .filter(|k| !seen.contains(*k))
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| state.bridges.remove(&k).map(|e| (k, e)))
                .collect()
        };
        if gone.is_empty() {
            return;
        }
        let local = self.svc.local_db().clone();
        let ids: Vec<String> = gone.iter().map(|((_, id), _)| id.clone()).collect();
        let cursors: Vec<(String, String)> = gone
            .iter()
            .map(|((org, id), _)| (org.clone(), id.clone()))
            .collect();
        let groups: Vec<(String, String)> = gone
            .iter()
            .flat_map(|((org, _), e)| Self::out_groups_to_drop(e, org, &[]))
            .collect();
        futures::future::join_all(gone.into_iter().map(|((_, bridge_id), e)| {
            Self::retire_with(
                e,
                PUMP_STOP_BUDGET,
                Some(Discard {
                    bridge_id,
                    kept: HashSet::new(),
                }),
            )
        }))
        .await;
        self.delete_groups(groups).await;
        // The read positions of its in routes go with the bridge, once the
        // pumps that wrote them have ended.
        let this = self.clone();
        let _ = blocking(move || {
            for (org, bridge_id) in cursors {
                if let Err(e) = this.svc.delete_bridge_cursor(&org, &bridge_id) {
                    tracing::warn!(bridge = %bridge_id, error = %e, "bridges: cannot remove the cursor topic of a deleted bridge");
                }
            }
        })
        .await;
        // A deleted bridge leaves nothing behind on this node.
        let _ = blocking(move || {
            for id in ids {
                let _ = status::delete_local(&local, &id);
            }
        })
        .await;
    }

    /// The `(org, group)` of every out route of `entry` that the new routes
    /// do not carry on: gone, or under the same id with another topic or
    /// direction (a different stream: its group starts again from the route's
    /// new time).
    fn out_groups_to_drop(
        entry: &Entry,
        org: &str,
        new_routes: &[(String, String, RouteDirection)],
    ) -> Vec<(String, String)> {
        if entry.key_uid.is_empty() {
            return Vec::new();
        }
        let carried_on = |id: &str, topic: Option<&str>| {
            new_routes.iter().any(|(nid, ntopic, ndir)| {
                nid == id && *ndir == RouteDirection::Out && topic.is_none_or(|t| t == ntopic)
            })
        };
        let mut ids: Vec<&str> = entry
            .routes
            .iter()
            .filter(|r| r.direction == RouteDirection::Out)
            .filter(|r| !carried_on(&r.route_id, Some(&r.topic)))
            .map(|r| r.route_id.as_str())
            .chain(
                entry
                    .pumps
                    .iter()
                    .filter(|(id, p)| p.direction == RouteDirection::Out && !carried_on(id, None))
                    .map(|(id, _)| id.as_str()),
            )
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter()
            .map(|id| (org.to_string(), super::pump::out_group(&entry.key_uid, id)))
            .collect()
    }

    /// The routes of `old` whose counters carry on under `new_routes`: the
    /// same id, topic and direction. Anything else starts again at zero.
    fn unchanged_route_ids(
        old: &Entry,
        new_routes: &[(String, String, RouteDirection)],
    ) -> HashSet<String> {
        new_routes
            .iter()
            .filter(|(id, topic, dir)| {
                old.routes.is_empty()
                    || old
                        .routes
                        .iter()
                        .any(|m| &m.route_id == id && &m.topic == topic && m.direction == *dir)
            })
            .map(|(id, ..)| id.clone())
            .collect()
    }

    /// Deletes consumer groups of routes that were removed or changed here,
    /// once their pumps have ended (so nothing new can commit into them).
    /// Every node does it for itself: the supervisor of each node sees the
    /// removal in its own copy of the bridge row and retires its own pumps,
    /// so no replica waits for the sweep. A pump of a node that has not seen
    /// the removal yet may still commit; the sweep and its grace catch that.
    /// A commit or dead letter that was in flight when the pump was dropped
    /// can still land after this delete (the pump is only aborted at its next
    /// await point), so the groups are deleted once more on the next ticks.
    async fn delete_groups(self: &Arc<Self>, groups: Vec<(String, String)>) {
        if groups.is_empty() {
            return;
        }
        let this = self.clone();
        let again = groups.clone();
        let _ = blocking(move || this.delete_groups_now(groups)).await;
        let mut st = self.state.lock();
        for (org, group) in again {
            st.recheck.push((org, group, RECHECK_TICKS));
        }
    }

    fn delete_groups_now(&self, groups: Vec<(String, String)>) {
        for (org, group) in groups {
            match self.svc.delete_group(&org, &group) {
                Ok(_) => {
                    self.state.lock().orphan_since.remove(&(org, group));
                }
                Err(e) => {
                    tracing::warn!(group = %group, error = %e, "bridges: cannot remove the consumer group of a removed route")
                }
            }
        }
    }

    /// Deletes once more the groups removed in the last ticks (offsets
    /// included: offsets left without a group row are invisible to the sweep),
    /// except a group whose route is still an out route of a bridge: the
    /// name does not hold the topic, so it is the new pump's group now.
    async fn recheck_deleted_groups(self: &Arc<Self>) {
        let due: Vec<(String, String)> = {
            let mut st = self.state.lock();
            if st.closed || st.recheck.is_empty() {
                return;
            }
            // A group name is `k:<key>.br-<route>`: a route that keeps its id
            // (a topic change) keeps the name, and the group its new pump
            // opened since must not be deleted by the removal of the old one.
            let live: HashSet<String> = st
                .bridges
                .values()
                .flat_map(|entry| {
                    entry
                        .routes
                        .iter()
                        .filter(|r| r.direction == RouteDirection::Out)
                        .map(|r| r.route_id.as_str())
                        .chain(
                            entry
                                .pumps
                                .iter()
                                .filter(|(_, p)| p.direction == RouteDirection::Out)
                                .map(|(id, _)| id.as_str()),
                        )
                        .map(|id| super::pump::out_group(&entry.key_uid, id))
                        .collect::<Vec<_>>()
                })
                .collect();
            st.recheck.retain(|(_, group, _)| !live.contains(group));
            let due = st
                .recheck
                .iter()
                .map(|(org, group, _)| (org.clone(), group.clone()))
                .collect();
            st.recheck.retain_mut(|(_, _, left)| {
                *left -= 1;
                *left > 0
            });
            due
        };
        let this = self.clone();
        let _ = blocking(move || this.delete_groups_now(due)).await;
    }

    /// Deletes the consumer groups an out route left behind: `k:<key>.br-<route>`
    /// groups (both parts canonical uuids, nothing else: a general key's own
    /// group never matches) in two cases only - the key is a bridge key whose
    /// bridge row no longer has the route, and the bridge row changed after
    /// the group did; or the key no longer exists at all. A group whose pump
    /// runs or drains here, and a group of a key that is not a bridge key, are
    /// never touched. Group rows and offsets replicate through the bus while
    /// bridge rows and keys arrive through the ledger, unordered, so an orphan
    /// must be seen as one on every tick for `orphan_grace` before it goes; a
    /// group that stops being one starts over.
    pub(crate) async fn sweep_orphan_groups(self: &Arc<Self>) -> usize {
        if self.state.lock().closed || self.waiting_for_replication() {
            return 0;
        }
        let this = self.clone();
        let busy: HashSet<String> = {
            let st = self.state.lock();
            st.bridges
                .values()
                .flat_map(|e| e.pumps.keys().chain(e.draining.keys()).cloned())
                .collect()
        };
        let found = blocking(move || {
            let rows = store::list_instance(this.svc.db(), this.svc.instance_id()).ok()?;
            // The out routes of each bridge: a route that is now an in route
            // has no out group any more.
            let mut live: HashMap<String, (Option<HashSet<String>>, i64)> = HashMap::new();
            for row in &rows {
                let routes = BridgeConfig::from_row(row).ok().map(|c| {
                    c.routes
                        .iter()
                        .filter(|r| r.direction == RouteDirection::Out)
                        .map(|r| r.route_id.clone())
                        .collect()
                });
                live.insert(row.key_uid.clone(), (routes, row.updated_at_ms));
            }
            let groups = this.svc.group_rows_with_prefix(OUT_GROUP_PREFIX).ok()?;
            let mut orphans: Vec<(String, String)> = Vec::new();
            for (org, group, group_ms) in groups {
                let Some((key_uid, route_id)) = split_out_group(&group) else {
                    continue;
                };
                if busy.contains(route_id) {
                    continue;
                }
                let orphan = match live.get(key_uid) {
                    // A bridge row whose routes cannot be read: do not guess.
                    Some((None, _)) => false,
                    Some((Some(routes), row_ms)) => {
                        !routes.contains(route_id)
                            && *row_ms > group_ms
                            && matches!(
                                crate::db::repository::bus_bridges::key_is_bridge_key(
                                    this.svc.db(),
                                    key_uid
                                ),
                                Ok(true)
                            )
                    }
                    None => matches!(
                        crate::db::repository::get_api_key_by_uid(this.svc.db(), key_uid),
                        Ok(None)
                    ),
                };
                if orphan {
                    orphans.push((org, group));
                }
            }
            Some(orphans)
        })
        .await
        .flatten()
        .unwrap_or_default();

        let now = Instant::now();
        let due: Vec<(String, String)> = {
            let mut st = self.state.lock();
            st.orphan_since.retain(|k, _| found.contains(k));
            found
                .into_iter()
                .filter(|k| {
                    let since = *st.orphan_since.entry(k.clone()).or_insert(now);
                    now.duration_since(since) >= self.config.orphan_grace
                })
                .collect()
        };
        if due.is_empty() {
            return 0;
        }
        let this = self.clone();
        let removed = blocking(move || {
            let mut removed = 0;
            for (org, group) in due {
                match this.svc.delete_group(&org, &group) {
                    Ok(_) => {
                        removed += 1;
                        this.state.lock().orphan_since.remove(&(org, group.clone()));
                        tracing::info!(group = %group, "bridges: removed the consumer group of a route that is gone");
                    }
                    Err(e) => {
                        tracing::warn!(group = %group, error = %e, "bridges: cannot remove an orphan consumer group")
                    }
                }
            }
            removed
        })
        .await;
        removed.unwrap_or(0)
    }

    /// Whether pumps must wait: a mesh is configured and no coordinator is up.
    fn waiting_for_replication(&self) -> bool {
        let required = self
            .config
            .replication_required
            .unwrap_or_else(crate::bus::replication::router::mesh_expected);
        required && self.svc.replication().is_none()
    }

    /// Everything read from the database for one bridge (blocking work).
    fn evaluate(&self, row: &DbBusBridge) -> Evaluated {
        if !row.enabled {
            return Evaluated::Blocked(BridgeState::BridgeDisabled, None);
        }
        let cfg = match BridgeConfig::from_row(row).and_then(|c| c.validate().map(|()| c)) {
            Ok(cfg) => cfg,
            Err(e) => return Evaluated::Blocked(BridgeState::ConfigInvalid, Some(e.to_string())),
        };
        if NodeEnvironment::parse(&row.environment) != Some(self.svc.node_environment()) {
            return Evaluated::Blocked(
                BridgeState::EnvironmentMismatch,
                Some(status::coded_detail(
                    "bridge_environment_mismatch",
                    &format!(
                        "bridge={} node={}",
                        row.environment,
                        self.svc.node_environment().as_str()
                    ),
                )),
            );
        }
        match store::check_key(self.svc.db(), &row.key_uid) {
            Ok(()) => {}
            Err(BridgeKeyError::Disabled) => {
                return Evaluated::Blocked(BridgeState::KeyDisabled, None)
            }
            Err(BridgeKeyError::Missing | BridgeKeyError::NotABridgeKey) => {
                return Evaluated::Blocked(BridgeState::KeyMissing, None)
            }
            Err(BridgeKeyError::Unavailable(e)) => {
                tracing::warn!(bridge = %row.bridge_id, error = %e, "bridges: the key cannot be read, keeping the current state");
                return Evaluated::Skip;
            }
        }
        if self.waiting_for_replication() {
            return Evaluated::Blocked(
                BridgeState::WaitingForReplication,
                Some("replication is not up yet; the bridge waits to know who leads".to_string()),
            );
        }
        // The signature covers the row and every secret (name, full hybrid
        // timestamp, sealed value): a change of either restarts the bridge.
        // A read error skips the tick; it is never an empty signature.
        let secrets = match store::secret_signature(
            self.svc.db(),
            &row.instance_id,
            &row.org_id,
            &row.bridge_id,
        ) {
            Ok(digest) => digest,
            Err(e) => {
                tracing::warn!(bridge = %row.bridge_id, error = %e, "bridges: the secrets cannot be read, keeping the current state");
                return Evaluated::Skip;
            }
        };
        Evaluated::Run {
            cfg: Box::new(cfg),
            signature: format!("{}|{secrets}", row.generation),
        }
    }

    async fn reconcile_bridge(self: &Arc<Self>, row: DbBusBridge) {
        let key = (row.org_id.clone(), row.bridge_id.clone());
        let this = self.clone();
        let for_eval = row.clone();
        let Some(evaluated) = blocking(move || this.evaluate(&for_eval)).await else {
            return;
        };
        match evaluated {
            Evaluated::Skip => {}
            Evaluated::Blocked(state, detail) => self.block(&key, &row, state, detail).await,
            Evaluated::Run { cfg, signature } => self.run_bridge(&key, &row, *cfg, signature).await,
        }
    }

    /// Stops everything of the bridge and records why.
    async fn block(
        self: &Arc<Self>,
        key: &(String, String),
        row: &DbBusBridge,
        state: BridgeState,
        detail: Option<String>,
    ) {
        let now = now_ms();
        // A bridge that has waited for replication for long says so: one
        // warning per bridge and a plain detail in its status.
        let wait_warn_ms =
            i64::try_from(self.config.wait_warn_after.as_millis()).unwrap_or(i64::MAX);
        let (since, was_warned) = {
            let st = self.state.lock();
            match st.bridges.get(key) {
                Some(old) if old.state == state && old.conn.is_none() => {
                    (old.since_ms, old.waiting_warned)
                }
                _ => (now, false),
            }
        };
        let long_wait = state == BridgeState::WaitingForReplication
            && now.saturating_sub(since) >= wait_warn_ms;
        let detail = if long_wait {
            Some(
                "replication has not come up for a long time: check the mesh connection and \
                 the replication log of this node; the bridge stays stopped until it does"
                    .to_string(),
            )
        } else {
            detail
        };
        if long_wait && !was_warned {
            tracing::warn!(
                bridge = %row.bridge_id,
                waited_ms = now.saturating_sub(since),
                "bridges: still waiting for replication; the bridge is not pumping"
            );
        }
        let row_routes =
            serde_json::from_str::<Vec<BridgeRoute>>(&row.routes_json).unwrap_or_default();
        let new_routes: Vec<(String, String, RouteDirection)> = row_routes
            .iter()
            .map(|r| (r.route_id.clone(), r.topic.clone(), r.direction))
            .collect();
        let routes = row_routes
            .into_iter()
            .map(|r| RouteMeta {
                route_id: r.route_id,
                direction: r.direction,
                topic: r.topic,
                state,
                since_ms: now,
                detail: detail.clone(),
            })
            .collect();
        let old = {
            let mut st = self.state.lock();
            if st.closed {
                return;
            }
            let old = st.bridges.remove(key);
            let mut entry = Entry::blocked(row.generation, routes, state, since, detail);
            entry.key_uid = row.key_uid.clone();
            entry.waiting_warned = was_warned || long_wait;
            // Counters go on across a pause or a disabled key, for the routes
            // that are still the same route (id, topic, direction).
            if let Some(old) = &old {
                let same = Self::unchanged_route_ids(old, &new_routes);
                entry.carried = old
                    .carried
                    .iter()
                    .map(|(id, stats)| (id.clone(), stats.clone()))
                    .chain(
                        old.pumps
                            .iter()
                            .map(|(id, p)| (id.clone(), p.stats.clone())),
                    )
                    .filter(|(id, _)| same.contains(id))
                    .collect();
                entry.sampled = old
                    .sampled
                    .iter()
                    .filter(|(id, _)| same.contains(*id))
                    .map(|(id, v)| (id.clone(), *v))
                    .collect();
                entry.stored = old
                    .stored
                    .iter()
                    .filter(|(id, _)| same.contains(*id))
                    .map(|(id, v)| (id.clone(), *v))
                    .collect();
            }
            st.bridges.insert(key.clone(), entry);
            old
        };
        if let Some(old) = old {
            let groups = Self::out_groups_to_drop(&old, &row.org_id, &new_routes);
            Self::retire(old, PUMP_STOP_BUDGET).await;
            self.delete_groups(groups).await;
        }
    }

    /// The connection spec of a bridge: its sections, decrypted secrets and
    /// TLS configuration (blocking work). An error text never holds a secret.
    fn build_connection(
        &self,
        row: &DbBusBridge,
        cfg: &BridgeConfig,
    ) -> Result<(Arc<SharedConnection>, Option<i64>), String> {
        // A journal that writes to a file of this node connects to no host.
        let hosts = if journal_is_local(cfg) {
            Vec::new()
        } else {
            parse_hosts(&cfg.endpoint)?
        };
        let mut secrets: BTreeMap<String, BridgeSecret> = BTreeMap::new();
        if let Some(cipher) = &self.cipher {
            for name in SECRET_NAMES {
                match store::secret_get(
                    self.svc.db(),
                    cipher,
                    &row.instance_id,
                    &row.org_id,
                    &row.bridge_id,
                    name,
                ) {
                    Ok(Some(secret)) => {
                        secrets.insert((*name).to_string(), secret);
                    }
                    Ok(None) => {}
                    Err(e) => return Err(format!("secret '{name}' cannot be read: {e}")),
                }
            }
        }
        if self.cipher.is_some()
            && login_needs_password(&cfg.auth)
            && !secrets.contains_key("password")
        {
            let known = store::secret_known(
                self.svc.db(),
                &row.instance_id,
                &row.org_id,
                &row.bridge_id,
                "password",
            )
            .map_err(|e| format!("secret 'password' cannot be read: {e}"))?;
            let code = if known {
                "secret_missing"
            } else {
                "secret_awaited"
            };
            return Err(status::coded_detail(code, "secret=password"));
        }
        let settings = TlsSettings::from_json(&cfg.tls).map_err(|e| e.to_string())?;
        let built = tls::build_client_config(&settings, secrets.get("client_key_pem"))
            .map_err(|e| e.to_string())?;
        let cert_expires = built.as_ref().and_then(|b| b.earliest_not_after_ms);
        let spec = DriverSpec {
            kind: cfg.kind,
            instance_id: row.instance_id.clone(),
            bridge_id: row.bridge_id.clone(),
            endpoint: cfg.endpoint.clone(),
            auth: cfg.auth.clone(),
            limits: cfg.limits.clone().unwrap_or_default(),
            tls: built,
            secrets,
            addresses: Vec::new(),
            env: self.svc.node_environment(),
            // The in routes of a Kafka bridge keep their read position on the
            // bus: a Kafka the bridge does not commit to has none for it.
            cursor: (cfg.kind == BridgeKind::Kafka).then(|| {
                Arc::new(
                    BusCursorStore::new(
                        self.svc.clone(),
                        row.org_id.clone(),
                        row.bridge_id.clone(),
                        cfg.routes
                            .iter()
                            .map(|r| {
                                (
                                    r.route_id.clone(),
                                    r.created_at_ms.unwrap_or(row.created_at_ms),
                                )
                            })
                            .collect(),
                    )
                    .with_route_topics(
                        cfg.routes
                            .iter()
                            .map(|r| (r.route_id.clone(), r.topic.clone()))
                            .collect(),
                    ),
                ) as Arc<dyn CursorStore>
            }),
        };
        let conn = SharedConnection::new(
            self.factory.clone(),
            spec,
            hosts,
            self.svc.node_environment(),
            self.clock.clone(),
        );
        conn.count_reconnects_in(self.ledger.reconnect_counter());
        Ok((conn, cert_expires))
    }

    /// The state of a bridge whose connection cannot be built, by the detail of
    /// why. A secret that has not reached this node keeps a bridge changed in
    /// the last `secret_wait` waiting (`idle`, `secret_awaited`): a login
    /// refusal shown meanwhile would send the operator after a password that
    /// is fine. Past the wait, or for a secret that was cleared, it is missing.
    ///
    /// The change time comes from the writer's clock. A row stamped ahead of
    /// this node's clock counts as changed just now, never in the future, and
    /// the wait also ends `secret_wait` after this supervisor first saw that
    /// version wait, so a clock behind the writer's cannot stretch it.
    fn unbuilt_state(&self, row: &DbBusBridge, detail: String) -> (BridgeState, String) {
        let key = (row.org_id.clone(), row.bridge_id.clone());
        let Some(facts) = detail.strip_prefix("~secret_awaited") else {
            self.state.lock().secret_awaited_since.remove(&key);
            let state = if detail.starts_with("~secret_missing") {
                BridgeState::AccessRefused
            } else {
                BridgeState::ConfigInvalid
            };
            return (state, detail);
        };
        let wait_ms = i64::try_from(self.config.secret_wait.as_millis()).unwrap_or(i64::MAX);
        let changed_ago_ms = now_ms().saturating_sub(row.updated_at_ms).max(0);
        let waited = {
            let mut st = self.state.lock();
            let since = st
                .secret_awaited_since
                .entry(key)
                .or_insert((row.updated_at_ms, Instant::now()));
            if since.0 != row.updated_at_ms {
                *since = (row.updated_at_ms, Instant::now());
            }
            since.1.elapsed()
        };
        if changed_ago_ms < wait_ms && waited < self.config.secret_wait {
            return (BridgeState::Idle, detail);
        }
        (
            BridgeState::AccessRefused,
            status::coded_detail("secret_missing", facts.trim_start()),
        )
    }

    async fn run_bridge(
        self: &Arc<Self>,
        key: &(String, String),
        row: &DbBusBridge,
        cfg: BridgeConfig,
        signature: String,
    ) {
        let up_to_date = {
            let st = self.state.lock();
            st.bridges
                .get(key)
                .is_some_and(|e| e.conn.is_some() && e.signature == signature)
        };
        if !up_to_date {
            let this = self.clone();
            let (row_for_build, cfg_for_build) = (row.clone(), cfg.clone());
            let Some(built) =
                blocking(move || this.build_connection(&row_for_build, &cfg_for_build)).await
            else {
                return;
            };
            let (conn, cert_expires_ms) = match built {
                Ok(built) => {
                    self.state.lock().secret_awaited_since.remove(key);
                    built
                }
                Err(detail) => {
                    let (state, detail) = self.unbuilt_state(row, detail);
                    self.block(key, row, state, Some(detail)).await;
                    return;
                }
            };
            // The old pumps are gone before the new ones can start. An in route
            // the edit removed loses its session at the source, through the
            // old connection (the new entry has no pumps to diff against).
            let old = self.state.lock().bridges.remove(key);
            let mut kept_totals: Option<(
                HashMap<String, Arc<PumpStats>>,
                HashMap<String, (u64, u64)>,
                HashMap<String, (i64, i64)>,
            )> = None;
            if let Some(old) = old {
                // The counters of a route carry on only while it is the same
                // route (id, topic, direction); a removed one drops its own.
                let new_routes: Vec<(String, String, RouteDirection)> = cfg
                    .routes
                    .iter()
                    .map(|r| (r.route_id.clone(), r.topic.clone(), r.direction))
                    .collect();
                let same = Self::unchanged_route_ids(&old, &new_routes);
                kept_totals = Some((
                    old.carried
                        .iter()
                        .map(|(id, stats)| (id.clone(), stats.clone()))
                        .chain(
                            old.pumps
                                .iter()
                                .map(|(id, pump)| (id.clone(), pump.stats.clone())),
                        )
                        .filter(|(id, _)| same.contains(id))
                        .collect(),
                    old.sampled
                        .iter()
                        .filter(|(id, _)| same.contains(*id))
                        .map(|(id, v)| (id.clone(), *v))
                        .collect(),
                    old.stored
                        .iter()
                        .filter(|(id, _)| same.contains(*id))
                        .map(|(id, v)| (id.clone(), *v))
                        .collect(),
                ));
                let kept: HashSet<String> = cfg.routes.iter().map(|r| r.route_id.clone()).collect();
                let groups = Self::out_groups_to_drop(&old, &row.org_id, &new_routes);
                let discard = Discard {
                    bridge_id: row.bridge_id.clone(),
                    kept,
                };
                Self::retire_with(old, PUMP_STOP_BUDGET, Some(discard)).await;
                self.delete_groups(groups).await;
            }
            let now = now_ms();
            let refused = {
                let mut st = self.state.lock();
                if st.closed {
                    Some(conn)
                } else {
                    let mut entry =
                        Entry::blocked(row.generation, Vec::new(), BridgeState::Idle, now, None);
                    entry.signature = signature;
                    entry.key_uid = row.key_uid.clone();
                    if let Some((carried, sampled, stored)) = kept_totals.take() {
                        entry.carried = carried;
                        entry.sampled = sampled;
                        entry.stored = stored;
                    }
                    entry.conn = Some(conn);
                    entry.cert_expires_ms = cert_expires_ms;
                    st.bridges.insert(key.clone(), entry);
                    None
                }
            };
            if let Some(conn) = refused {
                conn.close().await;
                return;
            }
        }

        let Some(conn) = self
            .state
            .lock()
            .bridges
            .get(key)
            .and_then(|e| e.conn.clone())
        else {
            return;
        };
        let limits = if cfg.kind == BridgeKind::MessageLog {
            super::journal::pump_limits(cfg.limits.as_ref())
        } else {
            PumpLimits::from_json(cfg.limits.as_ref())
        };
        let identity = WireIdentity::new(&row.instance_id, &row.bridge_id);
        let Ok(instance_id) = BusInstanceId::parse(&row.instance_id) else {
            return;
        };
        let ctx = BusCallContext {
            instance_id,
            org_id: row.org_id.clone(),
            actor: Some(row.key_uid.clone()),
            actor_kind: ActorKind::ApiKey,
            correlation_id: None,
            origin: BRIDGE_ORIGIN.to_string(),
        };
        if let Some(entry) = self.state.lock().bridges.get_mut(key) {
            entry.draining.retain(|_, join| !join.is_finished());
        }

        let now = now_ms();
        let mut metas = Vec::with_capacity(cfg.routes.len());
        let mut wanted: HashSet<String> = HashSet::new();
        for route in &cfg.routes {
            let mut meta = RouteMeta {
                route_id: route.route_id.clone(),
                direction: route.direction,
                topic: route.topic.clone(),
                state: BridgeState::Idle,
                since_ms: now,
                detail: None,
            };
            if !route.enabled {
                meta.state = BridgeState::BridgeDisabled;
                meta.detail = Some("the route is switched off".to_string());
                self.stop_pump(key, &route.route_id, true);
                metas.push(meta);
                continue;
            }
            let mapping =
                match RouteMapping::parse(&route.mapping, &route.loop_guard, &route.on_reject) {
                    Ok(mapping) => mapping,
                    Err(e) => {
                        meta.state = BridgeState::ConfigInvalid;
                        meta.detail = Some(e.to_string());
                        self.stop_pump(key, &route.route_id, true);
                        metas.push(meta);
                        continue;
                    }
                };
            let org = &row.org_id;
            // A topic made for another environment is fenced by the engine for
            // every publish and fetch: say so instead of idling.
            let node_env = self.svc.node_environment();
            if let Some(topic_env) = self.svc.topic_environment(org, &route.topic) {
                if topic_env != node_env {
                    meta.state = BridgeState::EnvironmentMismatch;
                    meta.detail = Some(status::coded_detail(
                        "topic_environment_mismatch",
                        &format!("topic={} node={}", topic_env.as_str(), node_env.as_str()),
                    ));
                    self.stop_pump(key, &route.route_id, true);
                    metas.push(meta);
                    continue;
                }
            }
            let start = match route.direction {
                RouteDirection::Out => true,
                RouteDirection::In => {
                    // Observed every tick: the supervisor's own looks are what
                    // the stability is measured between.
                    let stable =
                        self.svc
                            .leadership_stable(org, &route.topic, 0, self.config.stable_role);
                    let leader = self.svc.is_partition_leader(org, &route.topic, 0);
                    if !leader {
                        self.stop_pump(key, &route.route_id, true);
                        meta.detail =
                            Some("this node does not lead partition 0 of the topic".to_string());
                    }
                    stable
                }
            };
            if start {
                wanted.insert(route.route_id.clone());
                self.ensure_pump(
                    key,
                    PumpEnvParts {
                        conn: conn.clone(),
                        ctx: ctx.clone(),
                        identity: identity.clone(),
                        bridge_id: row.bridge_id.clone(),
                        bridge_name: row.name.clone(),
                        limits,
                        route: RouteRuntime {
                            route_id: route.route_id.clone(),
                            topic: route.topic.clone(),
                            external: route.external.clone(),
                            mapping,
                            // A route stored before it had a time starts at
                            // the creation of its bridge, not at the end of
                            // a topic that may hold what it was retrying.
                            created_at_ms: route.created_at_ms.or(Some(row.created_at_ms)),
                            journal: (cfg.kind == BridgeKind::MessageLog).then(|| {
                                super::journal::JournalRoute::of_route(
                                    &route.external,
                                    &route.topic,
                                )
                            }),
                        },
                        direction: route.direction,
                    },
                );
            }
            metas.push(meta);
        }
        // Routes removed from the row.
        let stale: Vec<String> = self
            .state
            .lock()
            .bridges
            .get(key)
            .map(|e| {
                e.pumps
                    .keys()
                    .filter(|id| !cfg.routes.iter().any(|r| &r.route_id == *id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for route_id in stale {
            self.stop_pump(key, &route_id, false);
        }
        let mut st = self.state.lock();
        if let Some(entry) = st.bridges.get_mut(key) {
            // The totals of a route the row no longer has go with it.
            let current: HashSet<&str> = metas.iter().map(|m| m.route_id.as_str()).collect();
            entry.carried.retain(|id, _| current.contains(id.as_str()));
            entry.sampled.retain(|id, _| current.contains(id.as_str()));
            entry.stored.retain(|id, _| current.contains(id.as_str()));
            entry.routes = metas;
            entry.generation = row.generation;
            entry
                .pumps
                .retain(|id, p| wanted.contains(id) || !p.join.is_finished());
        }
    }

    fn ensure_pump(self: &Arc<Self>, key: &(String, String), parts: PumpEnvParts) {
        {
            let mut st = self.state.lock();
            if st.closed {
                return;
            }
            let Some(entry) = st.bridges.get_mut(key) else {
                return;
            };
            if let Some(existing) = entry.pumps.get(&parts.route.route_id) {
                if !existing.join.is_finished() {
                    return;
                }
                entry.pumps.remove(&parts.route.route_id);
            }
            // The old pump of this route is still ending (it may be inside a
            // publish): never two pumps for one route on one node.
            if let Some(old) = entry.draining.get(&parts.route.route_id) {
                if !old.is_finished() {
                    return;
                }
                entry.draining.remove(&parts.route.route_id);
            }
        }
        let cancel = self.cancel.child_token();
        let route_id = parts.route.route_id.clone();
        let carried = self.state.lock().bridges.get_mut(key).and_then(|entry| {
            let carried = entry.carried.remove(&route_id);
            if carried.is_none() {
                // Fresh counters start at zero: a baseline from earlier counters
                // would hide the first messages from the chart.
                entry.sampled.remove(&route_id);
                entry.stored.remove(&route_id);
            }
            carried
        });
        let stats = match carried {
            Some(stats) => {
                stats.restart(now_ms());
                stats
            }
            None => PumpStats::tracked(now_ms(), &self.ledger, parts.direction),
        };
        let direction = parts.direction;
        let env = PumpEnv {
            svc: self.svc.clone(),
            conn: parts.conn,
            clock: self.clock.clone(),
            cancel: cancel.clone(),
            stats: stats.clone(),
            timings: self.config.timings,
            ctx: parts.ctx,
            identity: parts.identity,
            bridge_id: parts.bridge_id,
            bridge_name: parts.bridge_name,
            route: parts.route,
            limits: parts.limits,
        };
        let join = match direction {
            RouteDirection::Out => tokio::spawn(pump_out::run(env)),
            RouteDirection::In => tokio::spawn(pump_in::run(env)),
        };
        let mut st = self.state.lock();
        let closed = st.closed;
        match st.bridges.get_mut(key) {
            Some(entry) if !closed => {
                entry.pumps.insert(
                    route_id,
                    PumpHandle {
                        direction,
                        cancel,
                        join,
                        stats,
                    },
                );
            }
            _ => {
                cancel.cancel();
                join.abort();
            }
        }
    }

    /// Tells the pump of a route to stop and keeps its handle: the route gets
    /// no new pump until this one has ended.
    fn stop_pump(&self, key: &(String, String), route_id: &str, keep_totals: bool) {
        let mut st = self.state.lock();
        let Some(entry) = st.bridges.get_mut(key) else {
            return;
        };
        if let Some(pump) = entry.pumps.remove(route_id) {
            pump.cancel.cancel();
            entry.draining.insert(route_id.to_string(), pump.join);
            // The next pump of the route goes on counting where this one was,
            // unless the route is gone.
            if keep_totals {
                entry.carried.insert(route_id.to_string(), pump.stats);
            }
        }
    }

    /// Cancels the pumps of `entry` (and waits for them, in parallel, up to
    /// `budget` each, then drops what is left) and closes its connection.
    async fn retire(entry: Entry, budget: Duration) {
        Self::retire_with(entry, budget, None).await;
    }

    /// `retire`. With `discard` (the bridge is deleted, or one of its routes
    /// is gone from an edited configuration) the source is told, once the pumps
    /// have ended and before the connection is closed, that the in routes of
    /// the entry that are not in `discard.kept` are gone for good, so it can
    /// drop what it keeps for them (an MQTT session). A route that is only
    /// switched off is in `kept`: it keeps its session.
    async fn retire_with(mut entry: Entry, budget: Duration, discard: Option<Discard>) {
        let gone_routes: Vec<String> = match &discard {
            Some(discard) => {
                let mut ids: Vec<String> = entry
                    .pumps
                    .iter()
                    .filter(|(_, p)| p.direction == RouteDirection::In)
                    .map(|(id, _)| id.clone())
                    .chain(
                        entry
                            .routes
                            .iter()
                            .filter(|r| r.direction == RouteDirection::In)
                            .map(|r| r.route_id.clone()),
                    )
                    .filter(|id| !discard.kept.contains(id))
                    .collect();
                ids.sort();
                ids.dedup();
                ids
            }
            None => Vec::new(),
        };
        let mut joins: Vec<JoinHandle<()>> = Vec::new();
        for (_, pump) in entry.pumps.drain() {
            pump.cancel.cancel();
            joins.push(pump.join);
        }
        joins.extend(entry.draining.drain().map(|(_, join)| join));
        futures::future::join_all(joins.into_iter().map(|join| async move {
            let abort = join.abort_handle();
            if tokio::time::timeout(budget, join).await.is_err() {
                abort.abort();
            }
        }))
        .await;
        if let Some(conn) = entry.conn.take() {
            if !gone_routes.is_empty() {
                let routes: Vec<super::driver::DriverRoute> = gone_routes
                    .iter()
                    .map(|id| super::driver::DriverRoute {
                        route_id: id.clone(),
                        external: serde_json::Value::Null,
                    })
                    .collect();
                let _ = tokio::time::timeout(
                    DISCARD_BUDGET,
                    futures::future::join_all(routes.iter().map(|route| conn.discard(route))),
                )
                .await;
                if let Some(discard) = &discard {
                    for id in &gone_routes {
                        pump_in::forget_route_lock(&discard.bridge_id, id);
                    }
                }
            }
            let _ = tokio::time::timeout(budget, conn.close()).await;
        }
    }

    // -- status -------------------------------------------------------------

    /// The state of the bridge as a whole, from its own state when it is
    /// blocked and otherwise from its routes (the most urgent wins).
    fn aggregate(entry: &Entry) -> (BridgeState, i64, Option<String>) {
        if entry.conn.is_none() {
            return (entry.state, entry.since_ms, entry.detail.clone());
        }
        let rank = |s: BridgeState| match s {
            BridgeState::AccessRefused => 6,
            BridgeState::DriverUnavailable => 5,
            BridgeState::ConfigInvalid | BridgeState::EnvironmentMismatch => 4,
            BridgeState::Reconnecting => 3,
            BridgeState::PausedByAdmin => 2,
            BridgeState::Running => 1,
            _ => 0,
        };
        let mut best: Option<(BridgeState, i64, Option<String>)> = None;
        for pump in entry.pumps.values() {
            let (state, since) = pump.stats.state();
            if best.as_ref().is_none_or(|(b, ..)| rank(state) > rank(*b)) {
                best = Some((state, since, pump.stats.detail()));
            }
        }
        for meta in &entry.routes {
            if matches!(
                meta.state,
                BridgeState::ConfigInvalid | BridgeState::EnvironmentMismatch
            ) && best
                .as_ref()
                .is_none_or(|(b, ..)| rank(meta.state) > rank(*b))
            {
                best = Some((meta.state, meta.since_ms, meta.detail.clone()));
            }
        }
        best.unwrap_or((BridgeState::Idle, entry.since_ms, None))
    }

    /// One snapshot per bridge of this node, with the org it belongs to.
    pub fn snapshots(&self) -> Vec<(String, BridgeSnapshot)> {
        let st = self.state.lock();
        let ts = now_ms();
        st.bridges
            .iter()
            .map(|((org, bridge_id), entry)| {
                let (state, since_ms, detail) = Self::aggregate(entry);
                let routes = entry
                    .routes
                    .iter()
                    .map(|meta| {
                        let direction = match meta.direction {
                            RouteDirection::Out => "out",
                            RouteDirection::In => "in",
                        };
                        match entry.pumps.get(&meta.route_id) {
                            Some(pump) => {
                                let (state, since) = pump.stats.state();
                                status::route_snapshot(
                                    &meta.route_id,
                                    direction,
                                    &meta.topic,
                                    state,
                                    since,
                                    pump.stats.detail(),
                                    Some(&pump.stats),
                                )
                            }
                            None => {
                                let mut snapshot = status::route_snapshot(
                                    &meta.route_id,
                                    direction,
                                    &meta.topic,
                                    meta.state,
                                    meta.since_ms,
                                    meta.detail.clone(),
                                    entry.carried.get(&meta.route_id).map(|s| s.as_ref()),
                                );
                                // No pump: what the group holds is the backlog.
                                snapshot.lag = st
                                    .idle_backlog
                                    .get(&(org.clone(), bridge_id.clone(), meta.route_id.clone()))
                                    .copied()
                                    .unwrap_or(0);
                                snapshot
                            }
                        }
                    })
                    .collect();
                (
                    org.clone(),
                    BridgeSnapshot {
                        v: SNAPSHOT_VERSION,
                        bridge_id: bridge_id.clone(),
                        node_id: self.node_id(),
                        ts_ms: ts,
                        generation: entry.generation,
                        state,
                        since_ms,
                        detail,
                        cert_expires_ms: entry.cert_expires_ms,
                        protocol: entry.conn.as_ref().and_then(|conn| conn.protocol()),
                        routes,
                    },
                )
            })
            .collect()
    }

    /// The figures of the exporter for this instance on this node
    /// (`metrics::BridgeMetrics`). The counters come from the ledger; the
    /// gauges are read from the running state, in one pass under its lock.
    pub fn metrics(&self) -> BridgeMetrics {
        let mut out = BridgeMetrics::with_totals(self.ledger.totals());
        let now = now_ms();
        let st = self.state.lock();
        for ((org, bridge_id), entry) in &st.bridges {
            out.bridges_configured += 1;
            let (state, ..) = Self::aggregate(entry);
            if state == BridgeState::Running {
                out.bridges_running += 1;
            }
            if metrics::is_failing(state) {
                out.bridges_failing += 1;
            }
            for meta in &entry.routes {
                if meta.direction != RouteDirection::Out {
                    continue;
                }
                let lag = match entry.pumps.get(&meta.route_id) {
                    Some(pump) => pump.stats.lag.load(std::sync::atomic::Ordering::Relaxed),
                    None => st
                        .idle_backlog
                        .get(&(org.clone(), bridge_id.clone(), meta.route_id.clone()))
                        .copied()
                        .unwrap_or(0),
                };
                out.bridge_out_lag_max = out.bridge_out_lag_max.max(lag);
            }
            for pump in entry.pumps.values() {
                let stats = &pump.stats;
                match pump.direction {
                    RouteDirection::Out => {
                        let head = stats.head_ms.load(std::sync::atomic::Ordering::Relaxed);
                        out.bridge_out_lag_seconds_max = out
                            .bridge_out_lag_seconds_max
                            .max(metrics::age_seconds(head, now));
                    }
                    RouteDirection::In => {
                        out.bridge_in_inflight_bytes += stats
                            .inflight_bytes
                            .load(std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }
        }
        out
    }

    /// Publishes the snapshots to `__bus.bridge-status`, one call per org.
    pub async fn publish_status_once(&self) {
        let mut per_org: BTreeMap<String, Vec<(String, Vec<u8>)>> = BTreeMap::new();
        for (org, snapshot) in self.snapshots() {
            match serde_json::to_vec(&snapshot) {
                Ok(payload) => per_org
                    .entry(org)
                    .or_default()
                    .push((snapshot.record_key(), payload)),
                Err(e) => tracing::warn!(error = %e, "bridges: status snapshot not serialized"),
            }
        }
        for (org, records) in per_org {
            let svc = self.svc.clone();
            let org_for_log = org.clone();
            match blocking(move || svc.publish_bridge_status(&org, records)).await {
                Some(Ok(())) | None => {}
                Some(Err(e)) => tracing::debug!(
                    org = %org_for_log, error = %e,
                    "bridges: status not published (the topic is not ready here yet)"
                ),
            }
        }
    }

    /// The rows of bridges deleted while nothing ran here, or while the process
    /// that was writing them ended.
    async fn forget_deleted_bridges(&self) {
        let svc = self.svc.clone();
        let _ = blocking(move || {
            if let Err(e) = status::forget_deleted(svc.db(), svc.instance_id(), svc.local_db()) {
                tracing::warn!(error = %e, "bridges: local rows of deleted bridges not removed");
            }
        })
        .await;
    }

    /// Local state rows (on change) and the per-minute samples.
    async fn record_local(&self, sample: bool) {
        let ts = now_ms();
        let mut writes: Vec<(String, String, Option<i64>, Option<status::LastError>)> = Vec::new();
        let mut samples: Vec<(String, String, Sample)> = Vec::new();
        {
            let mut st = self.state.lock();
            for ((_, bridge_id), entry) in st.bridges.iter_mut() {
                let ids: Vec<String> = entry.pumps.keys().cloned().collect();
                for route_id in ids {
                    let Some(pump) = entry.pumps.get(&route_id) else {
                        continue;
                    };
                    let s = &pump.stats;
                    let ok = s.last_ok_ms.load(std::sync::atomic::Ordering::Relaxed);
                    let error = s.last_error();
                    let marker = (ok, error.as_ref().map_or(0, |e| e.ms));
                    if entry.stored.get(&route_id) != Some(&marker) && marker != (0, 0) {
                        writes.push((
                            bridge_id.clone(),
                            route_id.clone(),
                            (ok > 0).then_some(ok),
                            error,
                        ));
                        entry.stored.insert(route_id.clone(), marker);
                    }
                    if sample {
                        let msgs = s.msgs.load(std::sync::atomic::Ordering::Relaxed);
                        let errors = s.errors.load(std::sync::atomic::Ordering::Relaxed);
                        let (prev_msgs, prev_errors) = entry
                            .sampled
                            .insert(route_id.clone(), (msgs, errors))
                            .unwrap_or((msgs, errors));
                        let moved = msgs.saturating_sub(prev_msgs);
                        let (out_msgs, in_msgs) = match pump.direction {
                            RouteDirection::Out => (moved, 0),
                            RouteDirection::In => (0, moved),
                        };
                        samples.push((
                            bridge_id.clone(),
                            route_id.clone(),
                            Sample {
                                sampled_at_ms: ts,
                                lag: s.lag.load(std::sync::atomic::Ordering::Relaxed),
                                out_msgs,
                                in_msgs,
                                errors: errors.saturating_sub(prev_errors),
                            },
                        ));
                    }
                }
            }
        }
        if writes.is_empty() && samples.is_empty() {
            return;
        }
        let db = self.svc.local_db().clone();
        let (platform, instance_id) = (self.svc.db().clone(), self.svc.instance_id().to_string());
        let _ = blocking(move || {
            for (bridge, route, ok, error) in writes {
                if let Err(e) = status::write_state(&db, &bridge, &route, ok, error.as_ref()) {
                    tracing::debug!(error = %e, "bridges: local state not written");
                }
            }
            for (bridge, route, sample) in samples {
                if let Err(e) = status::write_sample(&db, &bridge, &route, &sample) {
                    tracing::debug!(error = %e, "bridges: local sample not written");
                }
            }
            let _ = status::prune_samples(&db, ts);
            // A bridge deleted while this was on its way had its rows removed
            // just before they were written again.
            if let Err(e) = status::forget_deleted(&platform, &instance_id, &db) {
                tracing::debug!(error = %e, "bridges: local rows of deleted bridges not removed");
            }
        })
        .await;
    }

    /// The windowed audit rows of this node's bridges (see `audit`).
    async fn record_audit(&self) {
        let rows = self.audit.observe(&self.snapshots(), now_ms());
        self.write_audit(rows).await;
    }

    async fn write_audit(&self, rows: Vec<audit::AuditRow>) {
        if rows.is_empty() {
            return;
        }
        let db = self.svc.db().clone();
        let node_id = self.node_id();
        let _ = blocking(move || {
            for row in rows {
                audit::write_row(&db, &node_id, &row);
            }
        })
        .await;
    }

    pub(crate) async fn housekeeping(&self) {
        let (publish, sample) = {
            let mut st = self.state.lock();
            let due = |last: &mut Option<Instant>, every: Duration| {
                let due = last.is_none_or(|t| t.elapsed() >= every);
                if due {
                    *last = Some(Instant::now());
                }
                due
            };
            (
                due(&mut st.last_status, self.config.status_every),
                due(&mut st.last_sample, self.config.sample_every),
            )
        };
        self.record_local(sample).await;
        self.record_audit().await;
        // While replication is awaited, nothing is written to the bus: with no
        // coordinator a publish takes the local single-node path and could even
        // create the status topic without a placement. The local rows above are
        // kept.
        if publish && !self.waiting_for_replication() {
            self.publish_status_once().await;
        }
    }

    // -- stopping -----------------------------------------------------------

    /// Stops the pumps of one org (purge of the org) without waiting; the
    /// org's bridges are left alone until their rows are gone.
    pub fn stop_org(&self, org_id: &str) {
        let removed: Vec<Entry> = {
            let mut st = self.state.lock();
            st.purging.insert(org_id.to_string());
            let keys: Vec<_> = st
                .bridges
                .keys()
                .filter(|(org, _)| org == org_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| st.bridges.remove(&k))
                .collect()
        };
        if removed.is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                futures::future::join_all(
                    removed
                        .into_iter()
                        .map(|e| Self::retire(e, PUMP_STOP_BUDGET)),
                )
                .await;
            });
        } else {
            for entry in &removed {
                for pump in entry.pumps.values() {
                    pump.cancel.cancel();
                }
            }
        }
    }

    /// Lets the org's bridges run again: the purge that stopped them failed
    /// and their rows are still there.
    pub fn resume_org(&self, org_id: &str) {
        self.state.lock().purging.remove(org_id);
    }

    /// Stops reading and acknowledging: ends the tick loop, cancels every
    /// pump, waits up to `budget` (all of them in parallel) for them to end,
    /// drops what is left and closes the connections. The pumps finish the
    /// batch they hold when it fits the budget, so a planned stop leaves at
    /// most that one batch to be sent again.
    pub async fn close(&self, budget: Duration) {
        self.cancel.cancel();
        let deadline = tokio::time::Instant::now() + budget;
        // The loop first: after it is gone nothing starts a pump any more.
        let task = self.task.lock().take();
        if let Some(task) = task {
            let abort = task.abort_handle();
            if tokio::time::timeout_at(deadline, task).await.is_err() {
                abort.abort();
            }
        }
        let entries: Vec<Entry> = {
            let mut st = self.state.lock();
            st.closed = true;
            st.bridges.drain().map(|(_, e)| e).collect()
        };
        let left = deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .max(Duration::from_millis(1));
        futures::future::join_all(entries.into_iter().map(|e| Self::retire(e, left))).await;
        // What is still folded is written now: nothing observes it later.
        self.write_audit(self.audit.flush_all()).await;
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().closed
    }

    /// The pumps running now, as `(route_id, direction)`; for tests.
    #[cfg(test)]
    pub(crate) fn running_pumps(&self) -> Vec<(String, RouteDirection)> {
        let st = self.state.lock();
        let mut out: Vec<_> = st
            .bridges
            .values()
            .flat_map(|e| {
                e.pumps
                    .iter()
                    .filter(|(_, p)| !p.join.is_finished())
                    .map(|(id, p)| (id.clone(), p.direction))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    #[cfg(test)]
    pub(crate) fn stats_of(&self, route_id: &str) -> Option<Arc<PumpStats>> {
        let st = self.state.lock();
        st.bridges
            .values()
            .find_map(|e| e.pumps.get(route_id).map(|p| p.stats.clone()))
    }
}

struct PumpEnvParts {
    conn: Arc<SharedConnection>,
    ctx: BusCallContext,
    identity: WireIdentity,
    bridge_id: String,
    bridge_name: String,
    limits: PumpLimits,
    route: RouteRuntime,
    direction: RouteDirection,
}

// ---------------------------------------------------------------------------
// Registry (one supervisor per running engine)
// ---------------------------------------------------------------------------

fn registry() -> &'static DashMap<String, Arc<BridgeSupervisor>> {
    static REGISTRY: OnceLock<DashMap<String, Arc<BridgeSupervisor>>> = OnceLock::new();
    REGISTRY.get_or_init(DashMap::new)
}

fn factory_slot() -> &'static parking_lot::RwLock<Arc<dyn DriverFactory>> {
    static FACTORY: OnceLock<parking_lot::RwLock<Arc<dyn DriverFactory>>> = OnceLock::new();
    FACTORY.get_or_init(|| parking_lot::RwLock::new(Arc::new(UnavailableDriverFactory)))
}

/// Registers the factory that opens real connections (M5-M/A/K). Until then a
/// bridge shows `driver_unavailable`.
pub fn set_driver_factory(factory: Arc<dyn DriverFactory>) {
    *factory_slot().write() = factory;
}

/// The factory bridges connect through now (the connection test uses the same).
pub fn driver_factory() -> Arc<dyn DriverFactory> {
    factory_slot().read().clone()
}

/// The kinds the screens may offer (the registered ones minus those not
/// advertised yet), as the tokens of `BridgeKind::as_str`; empty while no
/// driver is registered.
pub fn registered_kinds() -> Vec<String> {
    driver_factory()
        .advertised_kinds()
        .into_iter()
        .map(|kind| kind.as_str().to_string())
        .collect()
}

/// What the bridges running on this node say about themselves right now, for
/// the engine of `instance_id`: `(org_id, snapshot)` per bridge. Fresher than
/// the record this node published to the status topic a few seconds ago.
/// Empty when no supervisor runs for the instance.
pub fn local_snapshots(instance_id: &str) -> Vec<(String, BridgeSnapshot)> {
    registry()
        .get(instance_id)
        .map(|supervisor| supervisor.snapshots())
        .unwrap_or_default()
}

/// The ledger of an instance: one per instance for the life of the process, so
/// the exported counters survive a supervisor that is stopped and started again.
fn ledger_for(instance_id: &str) -> Arc<BridgeLedger> {
    static LEDGERS: OnceLock<DashMap<String, Arc<BridgeLedger>>> = OnceLock::new();
    LEDGERS
        .get_or_init(DashMap::new)
        .entry(instance_id.to_string())
        .or_default()
        .clone()
}

/// What the bridges of `instance_id` add up to on this node, for the Zabbix
/// exporter. Node-local: see `metrics.rs`. Without a running supervisor (no
/// bridge runtime, or the instance's bridges were stopped) the gauges are 0 and
/// the counters keep what they reached.
pub fn bridge_metrics(instance_id: &str) -> BridgeMetrics {
    match registry().get(instance_id) {
        Some(supervisor) => supervisor.metrics(),
        None => BridgeMetrics::with_totals(ledger_for(instance_id).totals()),
    }
}

/// Starts the supervisor of an engine (a no-op when there already is one or
/// no async runtime to run it on). When the instance was disabled a moment
/// ago, the new supervisor waits for the old one to finish stopping.
pub fn start_for_instance(svc: Arc<BusService>, cipher: Option<Arc<SettingsCipher>>) -> bool {
    let id = svc.instance_id().to_string();
    if registry().contains_key(&id) {
        return false;
    }
    if tokio::runtime::Handle::try_current().is_err() {
        tracing::debug!(instance = %id, "bridges: no async runtime, supervisor not started");
        return false;
    }
    let ledger = ledger_for(&id);
    let supervisor = BridgeSupervisor::new_with_ledger(
        svc,
        factory_slot().read().clone(),
        cipher,
        Arc::new(SystemClock),
        SupervisorConfig::default(),
        ledger,
    );
    supervisor.spawn();
    registry().insert(id, supervisor);
    true
}

/// Stops the supervisor of an instance (it is being disabled): the pumps are
/// told to stop and the connections closed in the background. A supervisor
/// started for the same instance meanwhile does not begin before this one has
/// finished.
pub fn stop_instance(instance_id: &str) {
    let Some((_, supervisor)) = registry().remove(instance_id) else {
        return;
    };
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(async move { supervisor.close(Duration::from_secs(2)).await });
        }
        Err(_) => supervisor.cancel.cancel(),
    }
}

/// Stops the pumps of an org (its purge).
pub fn stop_org(instance_id: &str, org_id: &str) {
    if let Some(supervisor) = registry().get(instance_id) {
        supervisor.stop_org(org_id);
    }
}

/// The purge of an org failed before it removed its bridges: they run again.
pub fn resume_org(instance_id: &str, org_id: &str) {
    if let Some(supervisor) = registry().get(instance_id) {
        supervisor.resume_org(org_id);
    }
}

/// Graceful stop of the node: every supervisor closes its pumps within
/// `budget`, BEFORE partitions are handed over (a pump that reads or
/// acknowledges while its partition moves would only make duplicates).
pub async fn close_all(budget: Duration) {
    let all: Vec<Arc<BridgeSupervisor>> = registry().iter().map(|e| e.value().clone()).collect();
    registry().clear();
    futures::future::join_all(all.iter().map(|s| s.close(budget))).await;
}

#[cfg(test)]
mod login_tests {
    use super::login_needs_password;

    fn auth(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        v.as_object().expect("object").clone()
    }

    #[test]
    fn every_user_name_and_password_login_needs_the_password() {
        for mechanism in ["plain", "scram_sha_256", "scram_sha_512"] {
            assert!(
                login_needs_password(&auth(
                    serde_json::json!({"mechanism": mechanism, "username": "u"})
                )),
                "{mechanism}"
            );
        }
        assert!(login_needs_password(&auth(
            serde_json::json!({"username": "u"})
        )));
        assert!(!login_needs_password(&auth(serde_json::json!({}))));
        assert!(!login_needs_password(&auth(
            serde_json::json!({"mechanism": "none"})
        )));
        assert!(!login_needs_password(&auth(
            serde_json::json!({"mechanism": "external"})
        )));
    }
}
