// =============================================================================
// File: bus/bridge/cursor_reset.rs - an administrator moves the read position
//       of a Kafka in route
// =============================================================================
// PLAN-M5-MOSTKI section 18.10. The handler of the move (`dispatch`) checks
// the rights and calls `move_read_position`, which:
//
//   1. finds the bridge (it must be a Kafka bridge) and the route (it must be
//      an in route);
//   2. asks the cluster where the position goes (`BridgeDriver::plan_reset`)
//      through a connection of its own, built the way the supervisor builds
//      the bridge's: the same sections and secrets, the same address guard,
//      TLS and login. A cluster that cannot be reached (or refuses the login)
//      ends the move here, with nothing written;
//   3. reads the cursor as it is (its epoch) and the epochs of the
//      deduplication marks the route's records left in TentaBus;
//   4. writes the new positions under an epoch above both. Above the
//      cursor's, so that the running driver sees an epoch higher than its
//      own and takes the positions up; above the marks', because the topic
//      fences every record of an epoch below its marks (`epoch_regressed`),
//      and a cursor that was lost and made again has no epoch of its own to
//      go by;
//   5. audits the move (`bus.bridge.cursor_reset`, without message data).
//
// The cursor topic is made again when it is missing: the move is the
// administrator's explicit recovery of a `cursor_lost` route, and nothing
// else makes that topic after the bridge store did (reads and writes never
// do, so a node whose copy of the topics lags cannot make a second
// incarnation of a topic that exists).
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::backoff::SystemClock;
use super::cursor_store::{
    BusCursorStore, CursorPosition, CursorRecord, CursorReset, CursorStore, CursorStoreError,
    Loaded,
};
use super::driver::{
    DriverFactory, DriverRoute, DriverSpec, ResetTo, SharedConnection, SourcePosition,
};
use super::model::{BridgeConfig, BridgeKind, BridgeSecret, RouteDirection, SECRET_NAMES};
use super::store;
use super::supervisor::parse_hosts;
use super::tls::{self, TlsSettings};
use crate::bus::BusService;
use crate::crypto::SettingsCipher;
use crate::db::repository;

/// How long the cluster gets to answer the questions of a move, connecting
/// included.
const PLAN_TIMEOUT: Duration = Duration::from_secs(20);

/// The audit row of a move.
pub const AUDIT_ACTION: &str = "bus.bridge.cursor_reset";

/// Longest list of positions an audit row holds; the rest is counted.
const AUDIT_LIST_CHARS: usize = 600;

/// Who asks for which move.
pub struct MoveRequest<'a> {
    pub org_id: &'a str,
    pub bridge_id: &'a str,
    pub route_id: &'a str,
    pub to: ResetTo,
    pub user_id: &'a str,
    pub node_id: &'a str,
    /// The highest epoch a live session of the route is known to read under,
    /// on any node (from the bridge status of the cluster); `0` when none is
    /// known. The move goes above it, or the running session would take the
    /// new position for an old write and ignore it.
    pub epoch_floor: u32,
}

/// What a move did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    /// The epoch the new positions were written under (0 for a preview).
    pub epoch: u32,
    /// The new positions, with the end of each partition.
    pub positions: Vec<SourcePosition>,
    /// Where the route read from before: the saved cursor, with the end of
    /// each partition the new positions name. Empty when none was saved.
    pub previous: Vec<SourcePosition>,
}

/// Why a move did not happen. The cursor is as it was before the call.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MoveError {
    #[error("the bridge does not exist")]
    NotFound,
    #[error("the bridge has no such route")]
    RouteNotFound,
    /// Not a Kafka bridge, not an in route, or a move that names no place.
    #[error("{0}")]
    Invalid(String),
    /// The cluster could not be asked: no connection, a refused login, or a
    /// route it cannot place. The text is the stable code of the failure.
    #[error("the source cannot be reached: {0}")]
    Unreachable(String),
    /// The cursor topic cannot be read or written now.
    #[error("the cursor topic is unavailable: {0}")]
    CursorUnavailable(String),
    /// Another move of the same route won the epoch: this one is void and
    /// the cursor holds the other's positions.
    #[error("another move of the route came in at the same time")]
    Conflict,
    #[error("{0}")]
    Internal(String),
}

/// The bridge and the route a move or a preview is about, with what the
/// connection to its source is built from.
struct Prepared {
    row: crate::db::repository::bus_bridges::DbBusBridge,
    config: BridgeConfig,
    secrets: BTreeMap<String, BridgeSecret>,
    route: DriverRoute,
    /// The TentaBus topic the route writes to.
    topic: String,
    created_at_ms: i64,
}

/// Finds the bridge (it must be a Kafka bridge) and the route (it must be an
/// in route) and reads the secrets of the connection.
async fn prepare(
    svc: &Arc<BusService>,
    cipher: &Arc<SettingsCipher>,
    request: &MoveRequest<'_>,
) -> Result<Prepared, MoveError> {
    let instance_id = svc.instance_id().to_string();
    let (db, org, bridge_id) = (
        svc.db().clone(),
        request.org_id.to_string(),
        request.bridge_id.to_string(),
    );
    let (row, config, secrets) = {
        let (instance, cipher) = (instance_id.clone(), cipher.clone());
        tokio::task::spawn_blocking(move || {
            let row = store::get(&db, &instance, &org, &bridge_id)
                .map_err(|e| MoveError::Internal(e.to_string()))?
                .ok_or(MoveError::NotFound)?;
            let config = BridgeConfig::from_row(&row).map_err(|e| {
                MoveError::Internal(format!("the stored bridge is unreadable: {e}"))
            })?;
            let mut secrets: BTreeMap<String, BridgeSecret> = BTreeMap::new();
            for name in SECRET_NAMES {
                if let Some(secret) =
                    store::secret_get(&db, &cipher, &instance, &org, &bridge_id, name)
                        .map_err(|e| MoveError::Internal(e.to_string()))?
                {
                    secrets.insert((*name).to_string(), secret);
                }
            }
            Ok::<_, MoveError>((row, config, secrets))
        })
        .await
        .map_err(|e| MoveError::Internal(e.to_string()))??
    };
    if config.kind != BridgeKind::Kafka {
        return Err(MoveError::Invalid(
            "only a Kafka bridge has a read position to move".to_string(),
        ));
    }
    let route = config
        .routes
        .iter()
        .find(|route| route.route_id == request.route_id)
        .ok_or(MoveError::RouteNotFound)?;
    if route.direction != RouteDirection::In {
        return Err(MoveError::Invalid(
            "only an in route has a read position to move".to_string(),
        ));
    }
    if let ResetTo::Timestamp(ms) = request.to {
        if ms < 0 {
            return Err(MoveError::Invalid("the time is before 1970".to_string()));
        }
    }
    let driver_route = DriverRoute {
        route_id: route.route_id.clone(),
        external: route.external.clone(),
    };
    let (topic, created_at_ms) = (
        route.topic.clone(),
        route.created_at_ms.unwrap_or(row.created_at_ms),
    );
    Ok(Prepared {
        route: driver_route,
        topic,
        created_at_ms,
        row,
        secrets,
        config,
    })
}

/// Moves the read position of the in route `route_id` of a Kafka bridge to
/// `to` in every partition at once. See the head of this file.
pub async fn move_read_position(
    svc: &Arc<BusService>,
    cipher: &Arc<SettingsCipher>,
    factory: Arc<dyn DriverFactory>,
    request: MoveRequest<'_>,
) -> Result<Moved, MoveError> {
    let prepared = prepare(svc, cipher, &request).await?;
    // The cluster first: when it cannot be asked, nothing is written.
    let planned = plan(
        svc,
        factory,
        &prepared.config,
        &prepared.row.instance_id,
        &prepared.row.bridge_id,
        prepared.secrets,
        &prepared.route,
        request.to,
    )
    .await?;
    commit(
        svc,
        &request,
        &prepared.topic,
        prepared.created_at_ms,
        planned,
    )
    .await
}

/// What `move_read_position` would do, without writing anything: where the
/// source puts the position (`positions`) and where the route reads from now
/// (`previous`). The cluster is asked the same way, so a cluster that cannot
/// be reached says so here too.
pub async fn preview_read_position(
    svc: &Arc<BusService>,
    cipher: &Arc<SettingsCipher>,
    factory: Arc<dyn DriverFactory>,
    request: MoveRequest<'_>,
) -> Result<Moved, MoveError> {
    let prepared = prepare(svc, cipher, &request).await?;
    let planned = plan(
        svc,
        factory,
        &prepared.config,
        &prepared.row.instance_id,
        &prepared.row.bridge_id,
        prepared.secrets,
        &prepared.route,
        request.to,
    )
    .await?;
    let store = BusCursorStore::new(
        svc.clone(),
        request.org_id.to_string(),
        request.bridge_id.to_string(),
        HashMap::from([(request.route_id.to_string(), prepared.created_at_ms)]),
    );
    let held = match store.load(request.route_id).await {
        Ok(Loaded::Saved(record)) => record.positions,
        // Nothing saved, or lost: there is no place to compare with.
        Ok(Loaded::Fresh) | Err(CursorStoreError::Lost) => Vec::new(),
        Err(CursorStoreError::Unavailable(m)) => return Err(MoveError::CursorUnavailable(m)),
    };
    Ok(Moved {
        epoch: 0,
        previous: previous_positions(&held, &planned),
        positions: planned,
    })
}

/// The positions the route held, each with the end of its partition as the
/// plan found it (the end is not part of the saved cursor).
fn previous_positions(held: &[CursorPosition], planned: &[SourcePosition]) -> Vec<SourcePosition> {
    held.iter()
        .map(|p| {
            let end = planned
                .iter()
                .find(|n| n.topic == p.topic && n.partition == p.partition)
                .map_or(p.next_offset, |n| n.high_watermark);
            SourcePosition {
                topic: p.topic.clone(),
                partition: p.partition,
                next_offset: p.next_offset,
                high_watermark: end.max(p.next_offset),
                last_ts_ms: p.last_ts_ms,
            }
        })
        .collect()
}

/// Moves in flight, one lock per route: a move holds its lock from the first
/// read of the cursor to the read-back of what it wrote, so two moves of one
/// route on this node never choose the same epoch. (Moves on different nodes
/// are told apart by the read-back: see `commit`.)
fn route_lock(org_id: &str, bridge_id: &str, route_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::OnceLock<
        parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::OnceLock::new();
    LOCKS
        .get_or_init(Default::default)
        .lock()
        .entry(format!("{org_id}/{bridge_id}/{route_id}"))
        .or_default()
        .clone()
}

static AUDIT_FAILURES: AtomicU64 = AtomicU64::new(0);

/// How many moves were made whose audit row could not be written (since
/// this process started).
pub fn audit_failures() -> u64 {
    AUDIT_FAILURES.load(Ordering::Relaxed)
}

/// Whether the bridge, and its route, are still there: a bridge deleted
/// while a move waited for the cluster must not get a cursor topic back.
async fn bridge_is_there(svc: &Arc<BusService>, request: &MoveRequest<'_>) -> bool {
    let (db, instance, org, bridge_id, route_id) = (
        svc.db().clone(),
        svc.instance_id().to_string(),
        request.org_id.to_string(),
        request.bridge_id.to_string(),
        request.route_id.to_string(),
    );
    tokio::task::spawn_blocking(move || {
        store::get(&db, &instance, &org, &bridge_id)
            .ok()
            .flatten()
            .and_then(|row| BridgeConfig::from_row(&row).ok())
            .is_some_and(|config| config.routes.iter().any(|r| r.route_id == route_id))
    })
    .await
    .unwrap_or(false)
}

async fn drop_cursor_topic(svc: &Arc<BusService>, request: &MoveRequest<'_>) {
    let (svc, org, bridge_id) = (
        svc.clone(),
        request.org_id.to_string(),
        request.bridge_id.to_string(),
    );
    let _ = tokio::task::spawn_blocking(move || svc.delete_bridge_cursor(&org, &bridge_id)).await;
}

/// Writes the planned positions to the cursor under the new epoch and audits
/// the move. `topic` is the TentaBus topic the route writes to.
///
/// Nothing is written unless the bridge is still there and the epoch is
/// known: above the cursor's, the marks' and the live sessions' (`epoch_floor`).
/// The marks are this node's own, so a cluster whose cursor was lost and
/// whose floor is not known at all is refused rather than guessed at.
/// The cursor topic is made only here, right before the write, and is
/// removed again when the write fails or the bridge went meanwhile.
async fn commit(
    svc: &Arc<BusService>,
    request: &MoveRequest<'_>,
    topic: &str,
    created_at_ms: i64,
    planned: Vec<SourcePosition>,
) -> Result<Moved, MoveError> {
    let lock = route_lock(request.org_id, request.bridge_id, request.route_id);
    let _held = lock.lock().await;
    if !bridge_is_there(svc, request).await {
        return Err(MoveError::NotFound);
    }
    let created_at = HashMap::from([(request.route_id.to_string(), created_at_ms)]);
    let store = BusCursorStore::new(
        svc.clone(),
        request.org_id.to_string(),
        request.bridge_id.to_string(),
        created_at.clone(),
    );
    let (old_epoch, old_positions, lost) = match store.load(request.route_id).await {
        Ok(Loaded::Saved(record)) => (record.epoch, record.positions, false),
        Ok(Loaded::Fresh) => (0, Vec::new(), false),
        // The position is lost: there is no epoch to go above but the marks'
        // and the sessions'.
        Err(CursorStoreError::Lost) => (0, Vec::new(), true),
        Err(CursorStoreError::Unavailable(m)) => return Err(MoveError::CursorUnavailable(m)),
    };
    let marked = {
        let (svc, org, topic, route_id) = (
            svc.clone(),
            request.org_id.to_string(),
            topic.to_string(),
            request.route_id.to_string(),
        );
        tokio::task::spawn_blocking(move || svc.stream_mark_epoch(&org, &topic, &route_id))
            .await
            .map_err(|e| MoveError::Internal(e.to_string()))?
            .map_err(|e| MoveError::CursorUnavailable(e.to_string()))?
    };
    if lost && marked == 0 && request.epoch_floor == 0 && svc.replication().is_some() {
        return Err(MoveError::CursorUnavailable(
            "no epoch to go above is known on this node".to_string(),
        ));
    }
    let epoch = old_epoch
        .max(marked)
        .max(request.epoch_floor)
        .checked_add(1)
        .ok_or_else(|| MoveError::Internal("the epoch of the cursor is at its end".to_string()))?;

    let created = {
        let (svc, org, bridge_id) = (
            svc.clone(),
            request.org_id.to_string(),
            request.bridge_id.to_string(),
        );
        tokio::task::spawn_blocking(move || svc.ensure_bridge_cursor(&org, &bridge_id))
            .await
            .map_err(|e| MoveError::Internal(e.to_string()))?
            .map_err(|e| MoveError::CursorUnavailable(e.to_string()))?
    };
    if !bridge_is_there(svc, request).await {
        drop_cursor_topic(svc, request).await;
        return Err(MoveError::NotFound);
    }
    let now = crate::bus::now_ms();
    let request_id = crate::bus::correlation::mint();
    let mut record = CursorRecord::new(
        request.route_id,
        epoch,
        planned
            .iter()
            .map(|p| CursorPosition {
                topic: p.topic.clone(),
                partition: p.partition,
                next_offset: p.next_offset,
                last_ts_ms: p.last_ts_ms,
                identity: None,
                leader_epoch: None,
            })
            .collect(),
        now,
    );
    record.reset = Some(CursorReset {
        at_ms: now,
        user_id: request.user_id.to_string(),
        to: request.to.token().to_string(),
        request_id: request_id.clone(),
    });
    if let Err(e) = store.save(&record).await {
        if created {
            drop_cursor_topic(svc, request).await;
        }
        return Err(MoveError::CursorUnavailable(e.to_string()));
    }
    if !bridge_is_there(svc, request).await {
        drop_cursor_topic(svc, request).await;
        return Err(MoveError::NotFound);
    }
    // What the cursor holds now decides, not what was written: another node
    // may have moved the same route to the same epoch at the same time, and
    // the newest record of a move in the log is the one that counts.
    let reread = BusCursorStore::new(
        svc.clone(),
        request.org_id.to_string(),
        request.bridge_id.to_string(),
        created_at,
    );
    match reread.load(request.route_id).await {
        Ok(Loaded::Saved(held))
            if held.epoch == epoch
                && held
                    .reset
                    .as_ref()
                    .is_some_and(|reset| reset.request_id == request_id) => {}
        Ok(Loaded::Saved(held)) if held.epoch < epoch => {
            return Err(MoveError::CursorUnavailable(
                "the cursor does not show the write yet".to_string(),
            ))
        }
        Ok(_) => return Err(MoveError::Conflict),
        Err(e) => return Err(MoveError::CursorUnavailable(e.to_string())),
    }

    let at = match request.to {
        ResetTo::Timestamp(ms) => ms.to_string(),
        _ => "-".to_string(),
    };
    let details = format!(
        "route={} to={} at={at} epoch={epoch} request={request_id} old={} new={}",
        request.route_id,
        request.to.token(),
        clip_list(
            old_positions
                .iter()
                .map(|p| place(&p.topic, p.partition, p.next_offset))
        ),
        clip_list(
            planned
                .iter()
                .map(|p| place(&p.topic, p.partition, p.next_offset))
        ),
    );
    let (db, user, node, resource) = (
        svc.db().clone(),
        request.user_id.to_string(),
        request.node_id.to_string(),
        format!("bridge:{}", request.bridge_id),
    );
    let audited = tokio::task::spawn_blocking(move || {
        repository::log_audit(
            &db,
            Some(&user),
            None,
            AUDIT_ACTION,
            Some(&resource),
            Some(&details),
            None,
            Some(&node),
        )
    })
    .await;
    if !matches!(audited, Ok(Ok(_))) {
        AUDIT_FAILURES.fetch_add(1, Ordering::Relaxed);
        tracing::error!(
            bridge = request.bridge_id,
            route = request.route_id,
            epoch,
            request = %request_id,
            "the move of a read position was made but its audit row was not written"
        );
    }
    Ok(Moved {
        epoch,
        previous: previous_positions(&old_positions, &planned),
        positions: planned,
    })
}

/// Asks the cluster where `to` puts the position, over a connection of this
/// call only.
#[allow(clippy::too_many_arguments)]
async fn plan(
    svc: &Arc<BusService>,
    factory: Arc<dyn DriverFactory>,
    config: &BridgeConfig,
    instance_id: &str,
    bridge_id: &str,
    secrets: BTreeMap<String, BridgeSecret>,
    route: &DriverRoute,
    to: ResetTo,
) -> Result<Vec<SourcePosition>, MoveError> {
    let hosts = parse_hosts(&config.endpoint)
        .map_err(|_| MoveError::Unreachable("config_invalid".to_string()))?;
    // Reading the system trust store can take a while: not on a worker.
    let (tls_json, client_key) = (
        config.tls.clone(),
        secrets
            .get("client_key_pem")
            .map(|key| BridgeSecret::new(key.expose().to_string())),
    );
    let built = tokio::task::spawn_blocking(move || {
        TlsSettings::from_json(&tls_json)
            .and_then(|settings| tls::build_client_config(&settings, client_key.as_ref()))
    })
    .await
    .map_err(|e| MoveError::Internal(e.to_string()))?
    .map_err(|_| MoveError::Unreachable("tls_invalid".to_string()))?;
    let env = svc.node_environment();
    let spec = DriverSpec {
        kind: config.kind,
        instance_id: instance_id.to_string(),
        bridge_id: bridge_id.to_string(),
        endpoint: config.endpoint.clone(),
        auth: config.auth.clone(),
        limits: config.limits.clone().unwrap_or_default(),
        tls: built,
        secrets,
        addresses: Vec::new(),
        env,
        cursor: None,
    };
    let connection = SharedConnection::new(factory, spec, hosts, env, Arc::new(SystemClock));
    let asked = tokio::time::timeout(PLAN_TIMEOUT, async {
        let driver = connection.get().await?;
        driver.plan_reset(route, to).await
    })
    .await;
    connection.close().await;
    match asked {
        Ok(Ok(positions)) => Ok(positions),
        Ok(Err(e)) => Err(MoveError::Unreachable(e.code)),
        Err(_) => Err(MoveError::Unreachable("timeout".to_string())),
    }
}

fn place(topic: &str, partition: i32, offset: i64) -> String {
    format!("{topic}/{partition}:{offset}")
}

/// `items` joined by commas, cut when it is longer than an audit row should
/// hold, with what was left out counted.
fn clip_list(items: impl Iterator<Item = String>) -> String {
    let mut out = String::new();
    let mut left_out = 0usize;
    for item in items {
        if left_out == 0 && out.len() + item.len() < AUDIT_LIST_CHARS {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(&item);
        } else {
            left_out += 1;
        }
    }
    if left_out > 0 {
        out.push_str(&format!(",+{left_out}"));
    }
    if out.is_empty() {
        out.push('-');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{Fixture, RouteSpec, ORG};
    use super::*;
    use crate::bus::producer::ProducerIdentity;
    use crate::bus::{PublishBatch, PublishRecord};

    #[test]
    fn a_long_list_of_places_is_cut_and_the_rest_counted() {
        let short = clip_list(["a/0:1".to_string(), "a/1:2".to_string()].into_iter());
        assert_eq!(short, "a/0:1,a/1:2");
        assert_eq!(clip_list(std::iter::empty()), "-");
        let many = clip_list((0..400).map(|p| place("orders", p, 123_456)));
        assert!(many.len() < AUDIT_LIST_CHARS + 12, "{}", many.len());
        let (kept, rest) = many
            .rsplit_once(",+")
            .expect("the count of what was left out");
        let kept = kept.split(',').count();
        assert_eq!(kept + rest.parse::<usize>().unwrap(), 400);
    }

    fn planned(offsets: &[i64]) -> Vec<SourcePosition> {
        offsets
            .iter()
            .enumerate()
            .map(|(partition, offset)| SourcePosition {
                topic: "orders".to_string(),
                partition: partition as i32,
                next_offset: *offset,
                high_watermark: offset + 10,
                last_ts_ms: 0,
            })
            .collect()
    }

    /// The id of the bridge's one route.
    fn rid(fixture: &Fixture) -> String {
        fixture.routes[0].route_id.clone()
    }

    fn request<'a>(fixture: &'a Fixture, rid: &'a str, to: ResetTo) -> MoveRequest<'a> {
        MoveRequest {
            org_id: ORG,
            bridge_id: &fixture.row.bridge_id,
            route_id: rid,
            to,
            user_id: "admin-1",
            node_id: "node-gate",
            epoch_floor: 0,
        }
    }

    fn store_of(fixture: &Fixture) -> BusCursorStore {
        store_made(fixture, 0)
    }

    /// The store of a route made at `created_at_ms`.
    fn store_made(fixture: &Fixture, created_at_ms: i64) -> BusCursorStore {
        BusCursorStore::new(
            fixture.svc.clone(),
            ORG.to_string(),
            fixture.row.bridge_id.clone(),
            HashMap::from([(rid(fixture), created_at_ms)]),
        )
    }

    async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        tokio::task::spawn_blocking(work).await.unwrap()
    }

    fn audit_rows(fixture: &Fixture) -> Vec<String> {
        let conn = fixture.db.read().unwrap();
        let mut stmt = conn
            .prepare("SELECT details FROM audit_log WHERE action = ?1 ORDER BY id")
            .unwrap();
        let rows = stmt
            .query_map([AUDIT_ACTION], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        rows
    }

    /// Marks of the route's stream in `topic`, as the in pump leaves them.
    fn leave_marks(svc: &BusService, topic: &str, route_id: &str, epoch: u32) {
        svc.publish(
            &super::super::test_support::admin_ctx(),
            topic,
            PublishBatch {
                partition: None,
                producer: Some(ProducerIdentity {
                    producer_id: format!("br:{route_id}:00ff:0"),
                    epoch,
                    base_seq: 0,
                }),
                records: vec![PublishRecord {
                    key: None,
                    headers: Vec::new(),
                    payload: bytes::Bytes::from_static(b"{}"),
                    timestamp_ms: 1,
                    schema_id: 0,
                    seq: Some(0),
                }],
            },
        )
        .expect("a marked record");
    }

    async fn make_cursor_topic(fixture: &Fixture) {
        let (svc, bridge) = (fixture.svc.clone(), fixture.row.bridge_id.clone());
        blocking(move || svc.ensure_bridge_cursor(ORG, &bridge).unwrap()).await;
    }

    async fn drop_topic(fixture: &Fixture) {
        let (svc, bridge) = (fixture.svc.clone(), fixture.row.bridge_id.clone());
        blocking(move || assert!(svc.delete_bridge_cursor(ORG, &bridge).unwrap())).await;
    }

    async fn has_topic(fixture: &Fixture) -> bool {
        let (svc, bridge) = (fixture.svc.clone(), fixture.row.bridge_id.clone());
        blocking(move || svc.has_bridge_cursor(ORG, &bridge).unwrap()).await
    }

    fn at(partition: i32, next_offset: i64) -> CursorPosition {
        CursorPosition {
            topic: "orders".to_string(),
            partition,
            next_offset,
            last_ts_ms: 5,
            ..CursorPosition::default()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_new_epoch_is_above_the_cursor_and_above_the_marks_and_the_move_is_audited() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
        let rid = rid(&fixture);
        make_cursor_topic(&fixture).await;
        let store = store_of(&fixture);
        store
            .save(&CursorRecord::new(&rid, 2, vec![at(0, 77)], 10))
            .await
            .unwrap();
        // The marks of the route's records are ahead of the cursor: a cursor
        // that was lost and made again, or one an older build wrote.
        let (svc, route) = (fixture.svc.clone(), rid.clone());
        blocking(move || leave_marks(&svc, "tt", &route, 5)).await;

        let moved = commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Timestamp(1_700_000_000_000)),
            "tt",
            0,
            planned(&[3, 4]),
        )
        .await
        .unwrap();
        assert_eq!(moved.epoch, 6, "above the marks (5) and the cursor (2)");
        assert_eq!(
            moved
                .previous
                .iter()
                .map(|p| (p.partition, p.next_offset))
                .collect::<Vec<_>>(),
            vec![(0, 77)],
            "the answer carries where the route read from before the move"
        );
        assert_eq!(moved.positions.len(), 2);

        // What a route reads now: the new epoch, the new positions, who moved.
        let Loaded::Saved(read) = store_of(&fixture).load(&rid).await.unwrap() else {
            panic!("saved");
        };
        assert_eq!(read.epoch, 6);
        assert_eq!(
            read.positions
                .iter()
                .map(|p| (p.partition, p.next_offset))
                .collect::<Vec<_>>(),
            vec![(0, 3), (1, 4)]
        );
        let reset = read.reset.expect("who moved it");
        assert_eq!(
            (reset.user_id.as_str(), reset.to.as_str()),
            ("admin-1", "timestamp")
        );

        let rows = audit_rows(&fixture);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0],
            format!(
                "route={rid} to=timestamp at=1700000000000 epoch=6 request={} \
                 old=orders/0:77 new=orders/0:3,orders/1:4",
                reset.request_id
            ),
            "the audit names the request that the cursor record carries"
        );

        // Without marks the epoch only goes above the cursor's.
        let moved = commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Latest),
            "other",
            0,
            planned(&[9]),
        )
        .await
        .unwrap();
        assert_eq!(moved.epoch, 7);
        assert_eq!(audit_rows(&fixture).len(), 2);
    }

    /// A running session reads under an epoch the cursor records do not show
    /// (the marks are on another node): the move goes above what the status
    /// of the cluster says it is, or the session would take it for an old
    /// write.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_epoch_goes_above_what_a_live_session_reads_under() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
        let rid = rid(&fixture);
        make_cursor_topic(&fixture).await;
        store_of(&fixture)
            .save(&CursorRecord::new(&rid, 2, vec![at(0, 7)], 10))
            .await
            .unwrap();
        let mut asked = request(&fixture, &rid, ResetTo::Earliest);
        asked.epoch_floor = 9;
        let moved = commit(&fixture.svc, &asked, "tt", 0, planned(&[0]))
            .await
            .unwrap();
        assert_eq!(moved.epoch, 10);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_move_makes_a_deleted_cursor_topic_again_and_a_lost_route_reads_it_at_once() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
        let rid = rid(&fixture);
        make_cursor_topic(&fixture).await;
        drop_topic(&fixture).await;

        // The route that is running asks and is told: lost, and again, from
        // what it remembers, without looking at the topic.
        let running = store_of(&fixture);
        assert_eq!(running.load(&rid).await, Err(CursorStoreError::Lost));
        assert_eq!(running.load(&rid).await, Err(CursorStoreError::Lost));
        assert!(!has_topic(&fixture).await, "reads do not make the topic");

        let moved = commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Earliest),
            "tt",
            0,
            planned(&[0]),
        )
        .await
        .unwrap();
        assert_eq!(moved.epoch, 1, "no cursor and no marks: the first epoch");
        assert!(has_topic(&fixture).await);

        // The same store that was told "lost" sees the move, not the old
        // verdict, and the news record is where its tail looks.
        let Loaded::Saved(read) = running.load(&rid).await.unwrap() else {
            panic!("the move is read at once");
        };
        assert_eq!((read.epoch, read.positions.len()), (1, 1));
    }

    /// The topic made again for one lost route is a new incarnation: the
    /// other routes of the bridge, which have no record in it, are lost
    /// still. Reading it as a first start would put them at the end of
    /// their source and skip what they had not read.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_move_of_one_lost_route_leaves_the_other_routes_of_the_bridge_lost() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
        let rid = rid(&fixture);
        let other = "r-other".to_string();
        let long_ago = crate::bus::now_ms() - 3_600_000;
        let both = |fixture: &Fixture| {
            BusCursorStore::new(
                fixture.svc.clone(),
                ORG.to_string(),
                fixture.row.bridge_id.clone(),
                HashMap::from([(rid.clone(), long_ago), (other.clone(), long_ago)]),
            )
        };
        make_cursor_topic(&fixture).await;
        both(&fixture)
            .save(&CursorRecord::new(&other, 3, vec![at(0, 40)], 10))
            .await
            .unwrap();
        drop_topic(&fixture).await;

        let running = both(&fixture);
        assert_eq!(running.load(&rid).await, Err(CursorStoreError::Lost));
        assert_eq!(running.load(&other).await, Err(CursorStoreError::Lost));

        commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Earliest),
            "tt",
            long_ago,
            planned(&[0]),
        )
        .await
        .unwrap();

        assert!(
            matches!(running.load(&rid).await, Ok(Loaded::Saved(_))),
            "the moved route reads its record"
        );
        assert_eq!(
            running.load(&other).await,
            Err(CursorStoreError::Lost),
            "the other one has none in the new topic and stays lost"
        );
        // Not by what one store remembers: a node that never saw the verdict
        // reads the same.
        assert_eq!(
            both(&fixture).load(&other).await,
            Err(CursorStoreError::Lost)
        );
        // A route made with the new topic (after it) is a first start.
        let now = crate::bus::now_ms();
        let fresh = BusCursorStore::new(
            fixture.svc.clone(),
            ORG.to_string(),
            fixture.row.bridge_id.clone(),
            HashMap::from([("r-new".to_string(), now)]),
        );
        assert_eq!(fresh.load("r-new").await, Ok(Loaded::Fresh));
    }

    /// A move that is told the bridge, or the route, was deleted while it
    /// waited for the cluster does not bring a topic back for it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_move_of_a_route_that_is_gone_makes_no_topic() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
        let rid = rid(&fixture);
        make_cursor_topic(&fixture).await;
        drop_topic(&fixture).await;
        let error = commit(
            &fixture.svc,
            &request(&fixture, "no-such-route", ResetTo::Latest),
            "tt",
            0,
            planned(&[1]),
        )
        .await
        .unwrap_err();
        assert_eq!(error, MoveError::NotFound);
        assert!(!has_topic(&fixture).await);
        assert!(audit_rows(&fixture).is_empty());
        // The route of the bridge is not refused.
        commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Latest),
            "tt",
            0,
            planned(&[1]),
        )
        .await
        .unwrap();
    }

    /// The cursor topic is never made over a placement the lagging copy of
    /// the topics does not show: any assignment of the name refuses it, and
    /// a move then writes nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cursor_topic_with_a_placement_elsewhere_is_not_made_again() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], true);
        let rid = rid(&fixture);
        let name = crate::bus::topics::bridge_cursor_topic_name(&fixture.row.bridge_id);
        fixture.roles.as_ref().expect("roles").assign(&name);
        // This node's rows know no such topic; the cluster's placements do.
        assert!(!has_topic(&fixture).await);
        let marks_svc = fixture.svc.clone();
        let route = rid.clone();
        blocking(move || leave_marks(&marks_svc, "tt", &route, 1)).await;
        let error = commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Latest),
            "tt",
            0,
            planned(&[1]),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, MoveError::CursorUnavailable(_)),
            "{error:?}"
        );
        assert!(!has_topic(&fixture).await, "no second incarnation");
        assert!(audit_rows(&fixture).is_empty());
    }

    /// In a cluster the marks are only this node's: a lost cursor with no
    /// epoch known anywhere is not guessed at.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lost_cursor_with_no_epoch_is_refused_in_a_cluster_and_a_failed_write_removes_its_topic(
    ) {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], true);
        let rid = rid(&fixture);
        let refused = commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Latest),
            "tt",
            0,
            planned(&[1]),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(refused, MoveError::CursorUnavailable(_)),
            "{refused:?}"
        );
        assert!(!has_topic(&fixture).await, "nothing was made");
        // With a live session's epoch known the move goes on to the write.
        // This coordinator has no leader for the new topic's partition, so
        // the write fails, and the topic the move made for it goes again.
        let mut asked = request(&fixture, &rid, ResetTo::Latest);
        asked.epoch_floor = 4;
        let failed = commit(&fixture.svc, &asked, "tt", 0, planned(&[1]))
            .await
            .unwrap_err();
        assert!(
            matches!(failed, MoveError::CursorUnavailable(_)),
            "{failed:?}"
        );
        assert!(
            !has_topic(&fixture).await,
            "a topic made for a write that failed is removed again"
        );
        assert!(audit_rows(&fixture).is_empty());
    }

    /// Two moves of one route at once get two epochs, in turn: the later one
    /// is what the route reads, and no merge of the two ever happens.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_moves_at_once_take_turns_and_the_later_one_counts() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
        let rid = rid(&fixture);
        make_cursor_topic(&fixture).await;
        let (first_request, second_request) = (
            request(&fixture, &rid, ResetTo::Earliest),
            request(&fixture, &rid, ResetTo::Latest),
        );
        let (a, b) = tokio::join!(
            commit(&fixture.svc, &first_request, "tt", 0, planned(&[2, 90])),
            commit(&fixture.svc, &second_request, "tt", 0, planned(&[50, 1])),
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        let mut epochs = [a.epoch, b.epoch];
        epochs.sort_unstable();
        assert_eq!(epochs, [1, 2], "the same epoch is never given twice");
        let Loaded::Saved(read) = store_of(&fixture).load(&rid).await.unwrap() else {
            panic!("saved");
        };
        assert_eq!(read.epoch, 2);
        let later = if a.epoch == 2 { &a } else { &b };
        assert_eq!(
            read.positions
                .iter()
                .map(|p| p.next_offset)
                .collect::<Vec<_>>(),
            later
                .positions
                .iter()
                .map(|p| p.next_offset)
                .collect::<Vec<_>>(),
            "the positions of the later move only, not the larger of both"
        );
        assert_eq!(audit_rows(&fixture).len(), 2);
    }

    /// A move that cannot write its audit row is still a move, and is
    /// counted.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_audit_row_that_cannot_be_written_is_counted_and_the_move_stands() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
        let rid = rid(&fixture);
        make_cursor_topic(&fixture).await;
        let db = fixture.db.clone();
        blocking(move || {
            db.write()
                .unwrap()
                .execute_batch("DROP TABLE audit_log")
                .unwrap();
        })
        .await;
        let before = audit_failures();
        let moved = commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Latest),
            "tt",
            0,
            planned(&[4]),
        )
        .await
        .expect("the move stands");
        assert_eq!(moved.epoch, 1);
        assert_eq!(audit_failures(), before + 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_running_session_sees_a_move_that_made_its_topic_again() {
        let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
        let rid = rid(&fixture);
        make_cursor_topic(&fixture).await;
        let running = store_of(&fixture);
        for n in 0..5 {
            running
                .save(&CursorRecord::new(&rid, 1, Vec::new(), n))
                .await
                .unwrap();
        }
        running.load(&rid).await.unwrap();
        // Deleted under the running route and made again by the move, which
        // another route of the bridge writes to before the tail looks.
        drop_topic(&fixture).await;
        commit(
            &fixture.svc,
            &request(&fixture, &rid, ResetTo::Latest),
            "tt",
            0,
            planned(&[8]),
        )
        .await
        .unwrap();
        for n in 0..300 {
            running
                .save(&CursorRecord::new("r-other", 1, Vec::new(), 100 + n))
                .await
                .unwrap();
        }
        let news = running
            .tail_epoch(&rid)
            .await
            .unwrap()
            .expect("the record of the move, though the topic is another one");
        assert_eq!(news.epoch, 1);
        assert_eq!(news.reset.map(|r| r.to), Some("latest".to_string()));
        // And what comes after is read from the end of that scan.
        assert_eq!(running.tail_epoch(&rid).await.unwrap(), None);
    }
}
