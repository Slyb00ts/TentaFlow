// =============================================================================
// File: bus/bridge/status.rs - what a bridge says about itself
// =============================================================================
// PLAN-M5-MOSTKI section 14.3/14.4. The state names are the ones the mockups
// show; the snapshot is one JSON record per (bridge, node) published to
// `__bus.bridge-status`; the local history (`bus_bridge_state`,
// `bus_bridge_samples` of `tentabus.db` step 4) feeds the 24-hour chart.
// =============================================================================

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::db::DbPool;

use super::cursor_store::CursorReset;
use super::driver::{ErrorScope, SourcePosition};
use super::metrics::BridgeLedger;
use super::model::RouteDirection;

pub const SNAPSHOT_VERSION: u32 = 1;
/// Longest error text kept in a snapshot or the local state.
pub const MAX_ERROR_TEXT: usize = 300;
/// Samples older than this are dropped (the chart shows 24 hours).
pub const SAMPLE_RETENTION_MS: i64 = 24 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeState {
    Running,
    /// This node has nothing to do for the route (it leads none of the
    /// partitions, or is not the leader of partition 0 of the target).
    Idle,
    Reconnecting,
    /// Credentials refused (three times in a row: one attempt per ten minutes).
    AccessRefused,
    KeyDisabled,
    KeyMissing,
    /// An administrator paused the route's consumer group.
    PausedByAdmin,
    /// `enabled = 0`: the bridge was created paused or paused later.
    BridgeDisabled,
    EnvironmentMismatch,
    ConfigInvalid,
    DriverUnavailable,
    /// A mesh is configured and replication is not up yet: who leads which
    /// partition is not known, and a bridge that guessed could run twice.
    WaitingForReplication,
}

impl BridgeState {
    pub fn as_str(self) -> &'static str {
        match self {
            BridgeState::Running => "running",
            BridgeState::Idle => "idle",
            BridgeState::Reconnecting => "reconnecting",
            BridgeState::AccessRefused => "access_refused",
            BridgeState::KeyDisabled => "key_disabled",
            BridgeState::KeyMissing => "key_missing",
            BridgeState::PausedByAdmin => "paused_by_admin",
            BridgeState::BridgeDisabled => "bridge_disabled",
            BridgeState::EnvironmentMismatch => "environment_mismatch",
            BridgeState::ConfigInvalid => "config_invalid",
            BridgeState::DriverUnavailable => "driver_unavailable",
            BridgeState::WaitingForReplication => "waiting_for_replication",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastError {
    pub code: String,
    pub text: String,
    pub ms: i64,
}

/// Keeps the text short and on one line; a driver message is built from fixed
/// words and the host, and this is the last line of defence for the rest.
pub fn clip(text: &str) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    one_line.chars().take(MAX_ERROR_TEXT).collect()
}

#[derive(Debug, Clone)]
struct StateCell {
    state: BridgeState,
    since_ms: i64,
    detail: Option<String>,
    last_error: Option<LastError>,
    /// What has to work again before `last_error` is dropped: `None` for an
    /// error that records an event (a rejected message, a gap) and stays.
    error_scope: Option<ErrorScope>,
}

/// The counters and the state of one pump, shared with the supervisor that
/// reads them for the snapshot.
#[derive(Debug)]
pub struct PumpStats {
    pub msgs: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    pub rejected: AtomicU64,
    pub loop_dropped: AtomicU64,
    pub dropped: AtomicU64,
    /// In messages acknowledged without a write because their source stream
    /// was moved to a newer epoch after they were read (a stale position).
    pub fenced: AtomicU64,
    /// In messages acknowledged without a write because the topic already had
    /// them (a replay after a restart, per source number).
    pub deduplicated: AtomicU64,
    pub gap_msgs: AtomicU64,
    pub inflight_bytes: AtomicU64,
    pub lag: AtomicU64,
    /// Timestamp of the oldest record an out pump holds and has not delivered
    /// yet (0: none). The age of that record is the out lag in seconds.
    pub head_ms: AtomicI64,
    pub last_ok_ms: AtomicI64,
    /// How far an in route has read each partition of its source (sources
    /// that keep a log); `lag` is what is left of it.
    positions: parking_lot::Mutex<Vec<SourcePosition>>,
    /// The last time an administrator moved the read position of the route.
    cursor_reset: parking_lot::Mutex<Option<CursorReset>>,
    /// The epoch of the last cursor session the route read under (0: none
    /// yet): what a move of the read position has to go above.
    session_epoch: AtomicU64,
    cell: parking_lot::Mutex<StateCell>,
    /// Set for the stats of a supervised pump: when the last owner lets go,
    /// the totals move into the ledger so the exported counters never fall.
    tracking: Option<Tracking>,
}

struct Tracking {
    ledger: Arc<BridgeLedger>,
    id: u64,
    direction: RouteDirection,
}

impl std::fmt::Debug for Tracking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tracking").field("id", &self.id).finish()
    }
}

impl Drop for PumpStats {
    fn drop(&mut self) {
        if let Some(tracking) = self.tracking.take() {
            tracking
                .ledger
                .retire(tracking.id, tracking.direction, self);
        }
    }
}

impl PumpStats {
    pub fn new(now_ms: i64) -> Arc<Self> {
        Arc::new(Self::build(now_ms, None))
    }

    /// Stats whose totals the `ledger` keeps counting after they are dropped
    /// (a removed route, a deleted bridge).
    pub fn tracked(
        now_ms: i64,
        ledger: &Arc<BridgeLedger>,
        direction: RouteDirection,
    ) -> Arc<Self> {
        let id = ledger.next_id();
        let stats = Arc::new(Self::build(
            now_ms,
            Some(Tracking {
                ledger: ledger.clone(),
                id,
                direction,
            }),
        ));
        ledger.register(id, direction, &stats);
        stats
    }

    fn build(now_ms: i64, tracking: Option<Tracking>) -> Self {
        Self {
            msgs: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
            loop_dropped: AtomicU64::new(0),
            fenced: AtomicU64::new(0),
            deduplicated: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            gap_msgs: AtomicU64::new(0),
            inflight_bytes: AtomicU64::new(0),
            lag: AtomicU64::new(0),
            head_ms: AtomicI64::new(0),
            last_ok_ms: AtomicI64::new(0),
            positions: parking_lot::Mutex::new(Vec::new()),
            cursor_reset: parking_lot::Mutex::new(None),
            session_epoch: AtomicU64::new(0),
            cell: parking_lot::Mutex::new(StateCell {
                state: BridgeState::Idle,
                since_ms: now_ms,
                detail: None,
                last_error: None,
                error_scope: None,
            }),
            tracking,
        }
    }

    /// A new pump takes the counters over: the totals stay, what describes
    /// the old pump (its backlog, what it had in flight, its last state)
    /// does not.
    pub fn restart(&self, now_ms: i64) {
        // The backlog of a pump is its own, except what a source that keeps
        // a log last said of it: a route that is down does not read, so
        // that backlog does not go away, and showing none would hide it.
        let kept: u64 = self
            .positions
            .lock()
            .iter()
            .map(SourcePosition::behind)
            .sum();
        self.lag.store(kept, Ordering::Relaxed);
        self.head_ms.store(0, Ordering::Relaxed);
        self.inflight_bytes.store(0, Ordering::Relaxed);
        let mut cell = self.cell.lock();
        cell.state = BridgeState::Idle;
        cell.since_ms = now_ms;
        cell.detail = None;
    }

    /// Moves to `state`; `since` restarts only when the state changes.
    pub fn set_state(&self, state: BridgeState, detail: Option<&str>, now_ms: i64) {
        let mut cell = self.cell.lock();
        if cell.state != state {
            cell.state = state;
            cell.since_ms = now_ms;
        }
        cell.detail = detail.map(clip);
    }

    pub fn state(&self) -> (BridgeState, i64) {
        let cell = self.cell.lock();
        (cell.state, cell.since_ms)
    }

    pub fn detail(&self) -> Option<String> {
        self.cell.lock().detail.clone()
    }

    pub fn last_error(&self) -> Option<LastError> {
        self.cell.lock().last_error.clone()
    }

    /// An error that stays as the last one until another replaces it.
    pub fn record_error(&self, code: &str, text: &str, now_ms: i64) {
        self.record(code, text, None, now_ms);
    }

    /// A fault of the connection (`Connection`) or of this route alone
    /// (`Route`). It is dropped by `clear_error_if` once the proof for its
    /// scope arrives, so a route that works again stops naming it, and one
    /// that keeps failing never loses it.
    pub fn record_fault(&self, code: &str, text: &str, scope: ErrorScope, now_ms: i64) {
        self.record(code, text, Some(scope), now_ms);
    }

    /// A fault that goes on after the call that found it, shown as the last
    /// error: counted when it first appears, and only shown again while it
    /// stays.
    pub fn hold_fault(&self, code: &str, text: &str, scope: ErrorScope, now_ms: i64) {
        let shown = self
            .cell
            .lock()
            .last_error
            .as_ref()
            .is_some_and(|last| last.code == code);
        if !shown {
            self.record_fault(code, text, scope, now_ms);
        }
    }

    fn record(&self, code: &str, text: &str, scope: Option<ErrorScope>, now_ms: i64) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        let mut cell = self.cell.lock();
        cell.last_error = Some(LastError {
            code: code.to_string(),
            text: clip(text),
            ms: now_ms,
        });
        cell.error_scope = scope;
    }

    /// Drops the last error when `proof` shows its cause is gone.
    /// `Connection`: the connection or the route's open succeeded, which
    /// clears connection faults only. `Route`: messages went through (a
    /// delivery, a receive, a store), which proves the connection as well and
    /// clears both kinds. Errors recorded as events are never dropped here.
    pub fn clear_error_if(&self, proof: ErrorScope) {
        let mut cell = self.cell.lock();
        let gone = match cell.error_scope {
            Some(scope) => proof == ErrorScope::Route || scope == ErrorScope::Connection,
            None => false,
        };
        if gone {
            cell.last_error = None;
            cell.error_scope = None;
        }
    }

    /// A message the topic refused (it went to the unprocessed ones): counted
    /// as rejected and shown as the last error, without being an `errors`
    /// event of the connection.
    pub fn note_rejection(&self, code: &str, text: &str, now_ms: i64) {
        self.rejected.fetch_add(1, Ordering::Relaxed);
        let mut cell = self.cell.lock();
        cell.last_error = Some(LastError {
            code: code.to_string(),
            text: clip(text),
            ms: now_ms,
        });
        cell.error_scope = None;
    }

    /// Messages the source's retention removed before the pump read them:
    /// lost for good. Counted in `gap_msgs` (never in `errors`, which are
    /// retried) and shown as the last error `code` (`offset_gap` for a
    /// TentaBus topic, `source_gap` for an external log).
    pub fn note_data_gap(&self, code: &str, skipped: u64, text: &str, now_ms: i64) {
        self.gap_msgs.fetch_add(skipped, Ordering::Relaxed);
        let mut cell = self.cell.lock();
        cell.last_error = Some(LastError {
            code: code.to_string(),
            text: clip(text),
            ms: now_ms,
        });
        cell.error_scope = None;
    }

    /// What the source of an in route says of how far it has been read. The
    /// backlog (`lag`) is what the source holds beyond those positions.
    pub fn set_source_positions(&self, positions: Vec<SourcePosition>) {
        self.lag.store(
            positions.iter().map(SourcePosition::behind).sum(),
            Ordering::Relaxed,
        );
        *self.positions.lock() = positions;
    }

    /// The epoch of the cursor session the route reads under; a route with
    /// none now keeps the last one it had.
    pub fn set_session_epoch(&self, epoch: u32) {
        if epoch > 0 {
            self.session_epoch
                .store(u64::from(epoch), Ordering::Relaxed);
        }
    }

    pub fn session_epoch(&self) -> u32 {
        u32::try_from(self.session_epoch.load(Ordering::Relaxed)).unwrap_or(u32::MAX)
    }

    pub fn source_positions(&self) -> Vec<SourcePosition> {
        self.positions.lock().clone()
    }

    /// What the source says of the last manual move of the read position. A
    /// route that has no session now keeps what it showed last.
    pub fn set_cursor_reset(&self, reset: Option<CursorReset>) {
        if reset.is_some() {
            *self.cursor_reset.lock() = reset;
        }
    }

    pub fn cursor_reset(&self) -> Option<CursorReset> {
        self.cursor_reset.lock().clone()
    }

    pub fn record_ok(&self, msgs: u64, bytes: u64, now_ms: i64) {
        self.msgs.fetch_add(msgs, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.last_ok_ms.store(now_ms, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// The snapshot
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteSnapshot {
    pub route_id: String,
    pub direction: String,
    pub topic: String,
    pub state: BridgeState,
    pub since_ms: i64,
    #[serde(default)]
    pub detail: Option<String>,
    pub lag: u64,
    pub msgs: u64,
    pub bytes: u64,
    pub errors: u64,
    pub rejected: u64,
    pub dropped: u64,
    pub loop_dropped: u64,
    /// `PumpStats::fenced`; absent from a snapshot of a node that predates it.
    #[serde(default)]
    pub fenced: u64,
    /// `PumpStats::deduplicated`; absent from a snapshot of a node that
    /// predates it.
    #[serde(default)]
    pub deduplicated: u64,
    pub gap_msgs: u64,
    pub inflight_bytes: u64,
    pub last_ok_ms: i64,
    #[serde(default)]
    pub last_error: Option<LastError>,
    /// How far an in route has read each partition of its source.
    #[serde(default)]
    pub source_positions: Vec<SourcePosition>,
    /// The last time an administrator moved the read position (who, when,
    /// where to).
    #[serde(default)]
    pub cursor_reset: Option<CursorReset>,
    /// The epoch of the cursor session of the route (0: none yet).
    #[serde(default)]
    pub session_epoch: u32,
}

/// A detail the UI translates: a stable `code` and the `key=value` facts it
/// needs. Stored in the free-text `detail` slot as `~code facts`, so no
/// snapshot or status shape changes; `split_detail` takes it apart on the
/// way to the wire.
pub fn coded_detail(code: &str, facts: &str) -> String {
    if facts.is_empty() {
        format!("~{code}")
    } else {
        format!("~{code} {facts}")
    }
}

/// `(code, text)` of a detail: the code and the facts of a `coded_detail`, or
/// no code and the text as written.
pub fn split_detail(detail: Option<&str>) -> (Option<String>, Option<String>) {
    match detail {
        Some(text) => match text.strip_prefix('~') {
            Some(coded) => {
                let (code, facts) = coded.split_once(' ').unwrap_or((coded, ""));
                (
                    Some(code.to_string()),
                    (!facts.is_empty()).then(|| facts.to_string()),
                )
            }
            None => (None, Some(text.to_string())),
        },
        None => (None, None),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeSnapshot {
    pub v: u32,
    pub bridge_id: String,
    pub node_id: String,
    pub ts_ms: i64,
    pub generation: i64,
    pub state: BridgeState,
    pub since_ms: i64,
    #[serde(default)]
    pub detail: Option<String>,
    /// Earliest `notAfter` of the certificates the bridge uses, when it
    /// uses any (the UI warns below 14 days).
    #[serde(default)]
    pub cert_expires_ms: Option<i64>,
    /// The protocol the driver speaks on the live connection ("mqtt 5",
    /// "mqtt 3.1.1"), when it has one.
    #[serde(default)]
    pub protocol: Option<String>,
    pub routes: Vec<RouteSnapshot>,
}

impl BridgeSnapshot {
    /// The key of the record on `__bus.bridge-status`: the latest record per
    /// key is the current picture of that bridge on that node.
    pub fn record_key(&self) -> String {
        format!("{}/{}", self.bridge_id, self.node_id)
    }
}

pub fn route_snapshot(
    route_id: &str,
    direction: &str,
    topic: &str,
    state: BridgeState,
    since_ms: i64,
    detail: Option<String>,
    stats: Option<&PumpStats>,
) -> RouteSnapshot {
    let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
    let (msgs, bytes, errors, rejected, dropped, loop_dropped, gap, inflight, lag) = match stats {
        Some(s) => (
            load(&s.msgs),
            load(&s.bytes),
            load(&s.errors),
            load(&s.rejected),
            load(&s.dropped),
            load(&s.loop_dropped),
            load(&s.gap_msgs),
            load(&s.inflight_bytes),
            load(&s.lag),
        ),
        None => (0, 0, 0, 0, 0, 0, 0, 0, 0),
    };
    RouteSnapshot {
        route_id: route_id.to_string(),
        direction: direction.to_string(),
        topic: topic.to_string(),
        state,
        since_ms,
        detail,
        lag,
        msgs,
        bytes,
        errors,
        rejected,
        dropped,
        loop_dropped,
        fenced: stats.map_or(0, |s| load(&s.fenced)),
        deduplicated: stats.map_or(0, |s| load(&s.deduplicated)),
        gap_msgs: gap,
        inflight_bytes: inflight,
        last_ok_ms: stats.map_or(0, |s| s.last_ok_ms.load(Ordering::Relaxed)),
        last_error: stats.and_then(|s| s.last_error()),
        source_positions: stats.map(|s| s.source_positions()).unwrap_or_default(),
        cursor_reset: stats.and_then(|s| s.cursor_reset()),
        session_epoch: stats.map_or(0, PumpStats::session_epoch),
    }
}

// ---------------------------------------------------------------------------
// Local history (tentabus.db, step 4)
// ---------------------------------------------------------------------------

/// Stores what this node measured for a route: the last success and error
/// (`bus_bridge_state`) and a per-minute sample (`bus_bridge_samples`).
pub fn write_state(
    db: &DbPool,
    bridge_id: &str,
    route_id: &str,
    last_ok_ms: Option<i64>,
    last_error: Option<&LastError>,
) -> Result<()> {
    let conn = db.write()?;
    conn.execute(
        "INSERT INTO bus_bridge_state \
         (bridge_id, route_id, last_ok_ms, last_error_code, last_error_ms, last_error_text) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(bridge_id, route_id) DO UPDATE SET \
           last_ok_ms = COALESCE(excluded.last_ok_ms, last_ok_ms), \
           last_error_code = COALESCE(excluded.last_error_code, last_error_code), \
           last_error_ms = COALESCE(excluded.last_error_ms, last_error_ms), \
           last_error_text = COALESCE(excluded.last_error_text, last_error_text)",
        rusqlite::params![
            bridge_id,
            route_id,
            last_ok_ms.filter(|ms| *ms > 0),
            last_error.map(|e| e.code.as_str()),
            last_error.map(|e| e.ms),
            last_error.map(|e| e.text.as_str()),
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredState {
    pub last_ok_ms: Option<i64>,
    pub last_error: Option<LastError>,
}

pub fn read_state(db: &DbPool, bridge_id: &str, route_id: &str) -> Result<Option<StoredState>> {
    let conn = db.read()?;
    let row = conn
        .query_row(
            "SELECT last_ok_ms, last_error_code, last_error_ms, last_error_text \
             FROM bus_bridge_state WHERE bridge_id = ?1 AND route_id = ?2",
            rusqlite::params![bridge_id, route_id],
            |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })?;
    Ok(row.map(|(ok, code, ms, text)| StoredState {
        last_ok_ms: ok,
        last_error: match (code, ms, text) {
            (Some(code), Some(ms), Some(text)) => Some(LastError { code, text, ms }),
            _ => None,
        },
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub sampled_at_ms: i64,
    pub lag: u64,
    pub out_msgs: u64,
    pub in_msgs: u64,
    pub errors: u64,
}

pub fn write_sample(db: &DbPool, bridge_id: &str, route_id: &str, sample: &Sample) -> Result<()> {
    let conn = db.write()?;
    conn.execute(
        "INSERT OR REPLACE INTO bus_bridge_samples \
         (bridge_id, route_id, sampled_at_ms, lag, out_msgs, in_msgs, errors) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            bridge_id,
            route_id,
            sample.sampled_at_ms,
            sample.lag as i64,
            sample.out_msgs as i64,
            sample.in_msgs as i64,
            sample.errors as i64,
        ],
    )?;
    Ok(())
}

/// Removes everything this node stored about a bridge (it was deleted).
pub fn delete_local(db: &DbPool, bridge_id: &str) -> Result<()> {
    let conn = db.write()?;
    conn.execute(
        "DELETE FROM bus_bridge_state WHERE bridge_id = ?1",
        rusqlite::params![bridge_id],
    )?;
    conn.execute(
        "DELETE FROM bus_bridge_samples WHERE bridge_id = ?1",
        rusqlite::params![bridge_id],
    )?;
    Ok(())
}

pub fn prune_samples(db: &DbPool, now_ms: i64) -> Result<usize> {
    let conn = db.write()?;
    Ok(conn.execute(
        "DELETE FROM bus_bridge_samples WHERE sampled_at_ms < ?1",
        rusqlite::params![now_ms - SAMPLE_RETENTION_MS],
    )?)
}

pub fn read_samples(db: &DbPool, bridge_id: &str, route_id: &str) -> Result<Vec<Sample>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare(
        "SELECT sampled_at_ms, lag, out_msgs, in_msgs, errors FROM bus_bridge_samples \
         WHERE bridge_id = ?1 AND route_id = ?2 ORDER BY sampled_at_ms",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![bridge_id, route_id], |row| {
            Ok(Sample {
                sampled_at_ms: row.get(0)?,
                lag: row.get::<_, i64>(1)? as u64,
                out_msgs: row.get::<_, i64>(2)? as u64,
                in_msgs: row.get::<_, i64>(3)? as u64,
                errors: row.get::<_, i64>(4)? as u64,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_coded_detail_splits_into_its_code_and_facts() {
        assert_eq!(
            split_detail(Some(&coded_detail(
                "topic_environment_mismatch",
                "topic=prod node=dev"
            ))),
            (
                Some("topic_environment_mismatch".to_string()),
                Some("topic=prod node=dev".to_string())
            )
        );
        assert_eq!(
            split_detail(Some(&coded_detail("secret_missing", ""))),
            (Some("secret_missing".to_string()), None)
        );
        // A free-text detail has no code and is kept as written.
        assert_eq!(
            split_detail(Some("the route is switched off")),
            (None, Some("the route is switched off".to_string()))
        );
        assert_eq!(split_detail(None), (None, None));
    }

    #[test]
    fn a_rejection_counts_and_names_the_last_error_without_an_error_event() {
        let stats = PumpStats::new(1);
        stats.note_rejection("bridge_rejected", "the topic refused the message", 5);
        assert_eq!(stats.rejected.load(Ordering::Relaxed), 1);
        assert_eq!(stats.errors.load(Ordering::Relaxed), 0);
        assert_eq!(stats.last_error().unwrap().code, "bridge_rejected");
        stats.msgs.store(7, Ordering::Relaxed);
        stats.lag.store(3, Ordering::Relaxed);
        stats.restart(9);
        assert_eq!(stats.msgs.load(Ordering::Relaxed), 7, "totals stay");
        assert_eq!(
            stats.lag.load(Ordering::Relaxed),
            0,
            "the backlog is the new pump's own"
        );
        // What a source that keeps a log said of its backlog is not.
        stats.set_source_positions(vec![SourcePosition {
            topic: "orders".into(),
            partition: 0,
            next_offset: 4,
            high_watermark: 10,
            last_ts_ms: 0,
        }]);
        stats.restart(11);
        assert_eq!(stats.lag.load(Ordering::Relaxed), 6, "last known");
    }

    fn local_db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::bus::db::migrate(&conn).unwrap();
        Arc::new(crate::db::Db::from_connection(conn))
    }

    #[test]
    fn since_moves_only_when_the_state_changes() {
        let stats = PumpStats::new(10);
        stats.set_state(BridgeState::Running, None, 20);
        stats.set_state(BridgeState::Running, Some("x"), 30);
        assert_eq!(stats.state(), (BridgeState::Running, 20));
        stats.set_state(BridgeState::Reconnecting, None, 40);
        assert_eq!(stats.state(), (BridgeState::Reconnecting, 40));
    }

    #[test]
    fn a_fault_is_dropped_only_by_the_proof_for_its_scope() {
        let stats = PumpStats::new(1);
        stats.record_fault(
            "auth_refused",
            "bad user name or password",
            ErrorScope::Connection,
            2,
        );
        stats.set_state(BridgeState::AccessRefused, None, 2);
        // Running again by itself proves nothing.
        stats.set_state(BridgeState::Running, None, 3);
        assert_eq!(stats.last_error().unwrap().code, "auth_refused");
        stats.restart(4);
        stats.set_state(BridgeState::Running, None, 5);
        assert_eq!(stats.last_error().unwrap().code, "auth_refused");
        // The connection works again.
        stats.clear_error_if(ErrorScope::Connection);
        assert!(stats.last_error().is_none(), "the refusal is over");
        assert_eq!(stats.errors.load(Ordering::Relaxed), 1, "the count stays");

        // A route fault survives a reconnect and falls to a delivery.
        stats.record_fault(
            "topic_not_authorized",
            "no write right",
            ErrorScope::Route,
            6,
        );
        stats.clear_error_if(ErrorScope::Connection);
        assert_eq!(stats.last_error().unwrap().code, "topic_not_authorized");
        stats.clear_error_if(ErrorScope::Route);
        assert!(stats.last_error().is_none());

        // A delivery also proves the connection.
        stats.record_fault("network", "connection reset", ErrorScope::Connection, 7);
        stats.clear_error_if(ErrorScope::Route);
        assert!(stats.last_error().is_none());

        // An event stays, whatever works again.
        stats.record_error("mapping", "not JSON", 8);
        stats.clear_error_if(ErrorScope::Route);
        assert_eq!(stats.last_error().unwrap().code, "mapping");
        stats.note_rejection("bridge_rejected", "refused", 9);
        stats.clear_error_if(ErrorScope::Route);
        assert_eq!(stats.last_error().unwrap().code, "bridge_rejected");

        // A newer event replaces a fault and takes its scope with it.
        stats.record_fault("network", "reset", ErrorScope::Connection, 10);
        stats.record_error("mapping", "not JSON", 11);
        stats.clear_error_if(ErrorScope::Connection);
        assert_eq!(stats.last_error().unwrap().code, "mapping");
    }

    #[test]
    fn state_names_are_the_stable_snake_case_tokens() {
        assert_eq!(
            serde_json::to_string(&BridgeState::PausedByAdmin).unwrap(),
            "\"paused_by_admin\""
        );
        for state in [
            BridgeState::Running,
            BridgeState::Idle,
            BridgeState::Reconnecting,
            BridgeState::AccessRefused,
            BridgeState::KeyDisabled,
            BridgeState::KeyMissing,
            BridgeState::PausedByAdmin,
            BridgeState::BridgeDisabled,
            BridgeState::EnvironmentMismatch,
            BridgeState::ConfigInvalid,
            BridgeState::DriverUnavailable,
        ] {
            assert_eq!(
                serde_json::to_string(&state).unwrap(),
                format!("\"{}\"", state.as_str())
            );
        }
    }

    #[test]
    fn clip_keeps_one_short_line() {
        let text = format!("a\nb\t{}", "x".repeat(1000));
        let clipped = clip(&text);
        assert_eq!(clipped.chars().count(), MAX_ERROR_TEXT);
        assert!(!clipped.contains('\n') && !clipped.contains('\t'));
    }

    #[test]
    fn the_snapshot_round_trips_and_names_its_record_key() {
        let stats = PumpStats::new(1);
        stats.set_state(BridgeState::Running, None, 2);
        stats.record_ok(5, 500, 3);
        stats.record_error("send", "boom", 4);
        let snapshot = BridgeSnapshot {
            v: SNAPSHOT_VERSION,
            bridge_id: "b1".to_string(),
            node_id: "n1".to_string(),
            ts_ms: 9,
            generation: 3,
            state: BridgeState::Running,
            since_ms: 2,
            detail: None,
            cert_expires_ms: Some(77),
            protocol: None,
            routes: vec![route_snapshot(
                "r1",
                "out",
                "t",
                BridgeState::Running,
                2,
                None,
                Some(&stats),
            )],
        };
        let json = serde_json::to_vec(&snapshot).unwrap();
        let back: BridgeSnapshot = serde_json::from_slice(&json).unwrap();
        assert_eq!(back, snapshot);
        assert_eq!(back.record_key(), "b1/n1");
        assert_eq!(back.routes[0].msgs, 5);
        assert_eq!(back.routes[0].last_error.as_ref().unwrap().code, "send");
    }

    #[test]
    fn local_state_keeps_the_last_success_and_the_last_error_separately() {
        let db = local_db();
        write_state(&db, "b", "r", Some(100), None).unwrap();
        let error = LastError {
            code: "connect".to_string(),
            text: "refused".to_string(),
            ms: 200,
        };
        write_state(&db, "b", "r", None, Some(&error)).unwrap();
        let stored = read_state(&db, "b", "r").unwrap().unwrap();
        assert_eq!(
            stored.last_ok_ms,
            Some(100),
            "an error does not erase the success"
        );
        assert_eq!(stored.last_error, Some(error));
        assert!(read_state(&db, "b", "other").unwrap().is_none());
    }

    #[test]
    fn samples_are_kept_for_a_day() {
        let db = local_db();
        let now = 10 * SAMPLE_RETENTION_MS;
        for (at, lag) in [
            (now - SAMPLE_RETENTION_MS - 1, 1),
            (now - 1000, 2),
            (now, 3),
        ] {
            write_sample(
                &db,
                "b",
                "r",
                &Sample {
                    sampled_at_ms: at,
                    lag,
                    out_msgs: 1,
                    in_msgs: 0,
                    errors: 0,
                },
            )
            .unwrap();
        }
        assert_eq!(prune_samples(&db, now).unwrap(), 1);
        let kept = read_samples(&db, "b", "r").unwrap();
        assert_eq!(kept.iter().map(|s| s.lag).collect::<Vec<_>>(), vec![2, 3]);
    }
}
