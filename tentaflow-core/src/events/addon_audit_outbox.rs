// ===== File: events/addon_audit_outbox.rs - addon host-call audit rows, off the request path =====
//
// Every SQL statement an addon runs - and every directory lookup - leaves an
// `audit_log` row. Writing that row
// on the request path meant taking the main database's single writer lock and
// computing the hash-chain link for every query - including plain reads, which
// otherwise never touch the writer. This outbox moves that cost out of the
// request (decision D8 of docs/NOTATKI_PLAN.md):
//
// * the request inserts ONE row into `addon_audit_outbox` in `events.db` - its
//   own file and its own writer, no chain, no main-database lock. The row is
//   durable once that insert commits, so a restart before delivery loses
//   nothing;
// * the delivery loop moves rows into `audit_log` in batches, computing the
//   chain link at insert under the main writer lock, exactly like every other
//   chain writer. The row keeps the timestamp of the call, not of delivery.
//
// Ordering: rows of ONE addon reach `audit_log` in the order they were
// recorded - a row that cannot be delivered holds back every later row of the
// same addon until it goes through. Relative to other chain writers a row lands
// later than its timestamp says; the chain is ordered by insertion (`id`), and
// that shift is accepted by D8.
//
// Delivery is AT LEAST ONCE, the same rule as `audit_outbox.rs`: the audit row
// is inserted first and the outbox row deleted second, so a crash in between
// would replay a duplicate rather than lose an entry. Every outbox row carries
// a random `audit_key`, written to `audit_log.request_id`; delivery skips a
// row whose key is already there, so the replay after a lost acknowledgement
// inserts nothing twice.
//
// The request never fails because of its audit row (`record`), but a row that
// could not be recorded is not silent either: it is counted (`lost_total`) and
// logged at error level, and the counter and the backlog are exported with the
// node metrics (`services::metrics_export`).
//
// Query parameters are never recorded - only the short query hash the caller
// passes as `resource_id`, as before.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{anyhow, Result};
use tokio::sync::Notify;
use tracing::{error, info, warn};

use super::audit_outbox::{backoff_seconds, DeliveryReport};
use crate::audit::chain::{compute_chain_for_insert, AuditRowHashInput};
use crate::db::DbPool;

/// Rows moved per pass, under ONE acquisition of the main writer lock. Small
/// enough that the lock is held for milliseconds, large enough that a burst of
/// addon queries drains in a few passes.
const DELIVERY_BATCH: usize = 256;

/// A pass runs this long after the first wake-up, so a burst of queries from
/// one UI action is delivered together instead of one lock per row.
const COALESCE_DELAY: Duration = Duration::from_millis(200);

/// Upper bound on the wait between passes when nothing wakes the loop: picks
/// up rows left by a previous process and rows whose backoff has expired.
const IDLE_INTERVAL: Duration = Duration::from_secs(5);

/// Wait after a failed pass, doubled per consecutive failure up to
/// `MAX_PASS_BACKOFF`, so a broken acknowledgement does not re-run the batch
/// every tick.
const BASE_PASS_BACKOFF: Duration = Duration::from_secs(1);
const MAX_PASS_BACKOFF: Duration = Duration::from_secs(300);

/// Backlog above which the loop reports the queue as a problem.
const BACKLOG_ALERT: i64 = 10_000;

/// Same rendering as SQLite's `datetime('now')`, which is what the chain
/// verifier reads back from `audit_log.timestamp`.
const TIMESTAMP_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// One audit fact of an addon host call, as the caller knows it.
#[derive(Debug, Clone, Copy)]
pub struct AddonAuditRecord<'a> {
    pub user_id: Option<&'a str>,
    pub addon_id: &'a str,
    pub instance_id: &'a str,
    pub org_id: &'a str,
    pub action: &'a str,
    pub resource_type: Option<&'a str>,
    pub resource_id: Option<&'a str>,
    pub result: &'a str,
    pub error_message: Option<&'a str>,
    pub risk_class: crate::audit::RiskClass,
}

/// Audit rows the process could not record since it started.
static LOST_ROWS: AtomicU64 = AtomicU64::new(0);

/// Audit rows lost since the process started (enqueue failed).
pub fn lost_total() -> u64 {
    LOST_ROWS.load(Ordering::Relaxed)
}

fn wake() -> &'static Notify {
    static WAKE: OnceLock<Notify> = OnceLock::new();
    WAKE.get_or_init(Notify::new)
}

/// Records `record` in the process-wide event log and wakes the delivery loop.
/// Never fails the caller: a row that cannot be recorded is counted and logged
/// at error level instead.
pub fn record(record: &AddonAuditRecord<'_>) {
    record_into(super::db::pool(), record);
}

fn record_into(pool: Result<DbPool>, record: &AddonAuditRecord<'_>) {
    let timestamp = chrono::Utc::now().format(TIMESTAMP_FORMAT).to_string();
    match pool.and_then(|pool| enqueue_at(&pool, record, &timestamp)) {
        Ok(()) => wake().notify_one(),
        Err(e) => {
            let lost = LOST_ROWS.fetch_add(1, Ordering::Relaxed) + 1;
            error!(
                addon = %record.addon_id,
                action = record.action,
                lost_total = lost,
                "addon audit row LOST, not recorded: {e:#}"
            );
        }
    }
}

/// Inserts the outbox row with an explicit event timestamp.
pub fn enqueue_at(
    events_pool: &DbPool,
    record: &AddonAuditRecord<'_>,
    timestamp: &str,
) -> Result<()> {
    let conn = events_pool
        .write()
        .map_err(|e| anyhow!("events db write: {e}"))?;
    conn.prepare_cached(
        "INSERT INTO addon_audit_outbox \
          (audit_key, created_at, user_id, addon_id, instance_id, org_id, action, \
           resource_type, resource_id, result, error_message, risk_class) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?
    .execute(rusqlite::params![
        uuid::Uuid::new_v4().to_string(),
        timestamp,
        record.user_id,
        record.addon_id,
        record.instance_id,
        record.org_id,
        record.action,
        record.resource_type,
        record.resource_id,
        record.result,
        record.error_message,
        record.risk_class.as_db_str(),
    ])?;
    Ok(())
}

/// Undelivered rows waiting on this node.
pub fn backlog(events_pool: &DbPool) -> Result<i64> {
    let conn = events_pool
        .read()
        .map_err(|e| anyhow!("events db read: {e}"))?;
    Ok(
        conn.query_row("SELECT COUNT(*) FROM addon_audit_outbox", [], |row| {
            row.get(0)
        })?,
    )
}

struct OutboxRow {
    id: i64,
    audit_key: String,
    attempts: i64,
    created_at: String,
    user_id: Option<String>,
    addon_id: String,
    instance_id: String,
    org_id: String,
    action: String,
    resource_type: Option<String>,
    resource_id: Option<String>,
    result: String,
    error_message: Option<String>,
    risk_class: String,
}

/// Moves up to `limit` due rows into `audit_log`, preserving each addon's
/// order.
pub fn deliver_pending(
    main_db: &DbPool,
    events_pool: &DbPool,
    limit: usize,
) -> Result<DeliveryReport> {
    let due = due_rows(events_pool, limit.min(DELIVERY_BATCH))?;
    let mut report = DeliveryReport::default();
    if due.is_empty() {
        report.backlog = backlog(events_pool)?;
        return Ok(report);
    }

    let mut delivered: Vec<i64> = Vec::with_capacity(due.len());
    let mut failed: Vec<(i64, i64, String)> = Vec::new();
    {
        let conn = main_db.write().map_err(|e| anyhow!("main db write: {e}"))?;
        // An addon whose row failed in this pass delivers nothing more in it:
        // a later row must not overtake the one waiting for a retry.
        let mut held_back: HashSet<String> = HashSet::new();
        for row in &due {
            if held_back.contains(&row.addon_id) {
                continue;
            }
            match write_audit_row_once(&conn, row) {
                Ok(()) => delivered.push(row.id),
                Err(error) => {
                    warn!(
                        outbox_id = row.id,
                        addon = %row.addon_id,
                        "addon audit delivery failed: {error:#}"
                    );
                    held_back.insert(row.addon_id.clone());
                    failed.push((row.id, row.attempts, error.to_string()));
                }
            }
        }
    }

    acknowledge(events_pool, &delivered, &failed)?;
    report.delivered = delivered.len();
    report.failed = failed.len();
    report.backlog = backlog(events_pool)?;
    Ok(report)
}

/// Runs delivery for the lifetime of the process: woken by `enqueue`, with
/// an idle tick for rows left by a previous run and expired backoffs.
pub fn spawn_delivery_loop(main_db: DbPool, events_pool: DbPool) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut failed_passes: u32 = 0;
        loop {
            if failed_passes > 0 {
                tokio::time::sleep(pass_backoff(failed_passes)).await;
            }
            tokio::select! {
                _ = wake().notified() => {}
                _ = tokio::time::sleep(IDLE_INTERVAL) => {}
            }
            tokio::time::sleep(COALESCE_DELAY).await;
            loop {
                let main = main_db.clone();
                let events = events_pool.clone();
                let pass = tokio::task::spawn_blocking(move || {
                    deliver_pending(&main, &events, DELIVERY_BATCH)
                })
                .await;
                let report = match pass {
                    Ok(Ok(report)) => {
                        failed_passes = 0;
                        report
                    }
                    Ok(Err(e)) => {
                        failed_passes = failed_passes.saturating_add(1);
                        warn!(
                            retry_in_s = pass_backoff(failed_passes).as_secs(),
                            "addon audit outbox pass failed: {e:#}"
                        );
                        break;
                    }
                    Err(e) => {
                        failed_passes = failed_passes.saturating_add(1);
                        warn!("addon audit outbox pass panicked: {e}");
                        break;
                    }
                };
                if report.failed > 0 {
                    info!(
                        delivered = report.delivered,
                        failed = report.failed,
                        backlog = report.backlog,
                        "addon audit outbox pass"
                    );
                }
                if report.backlog > BACKLOG_ALERT {
                    warn!(
                        backlog = report.backlog,
                        "addon audit outbox backlog is growing"
                    );
                }
                // A full batch means more rows may be due right now; anything
                // short of it means the due set is drained.
                if report.delivered + report.failed < DELIVERY_BATCH {
                    break;
                }
            }
        }
    })
}

/// Wait before the next pass after `failed_passes` consecutive failures.
fn pass_backoff(failed_passes: u32) -> Duration {
    let shift = failed_passes.clamp(1, 16) - 1;
    BASE_PASS_BACKOFF
        .saturating_mul(1u32 << shift)
        .min(MAX_PASS_BACKOFF)
}

/// Due rows in insertion order. A row is skipped while an EARLIER row of the
/// same addon is waiting on its backoff, so a deferred row is never overtaken.
fn due_rows(events_pool: &DbPool, limit: usize) -> Result<Vec<OutboxRow>> {
    let conn = events_pool
        .read()
        .map_err(|e| anyhow!("events db read: {e}"))?;
    let mut stmt = conn.prepare_cached(
        "SELECT o.id, o.audit_key, o.attempts, o.created_at, o.user_id, o.addon_id, o.instance_id, \
                o.org_id, o.action, o.resource_type, o.resource_id, o.result, \
                o.error_message, o.risk_class \
         FROM addon_audit_outbox o \
         WHERE (o.next_attempt_at IS NULL OR o.next_attempt_at <= datetime('now')) \
           AND NOT EXISTS (SELECT 1 FROM addon_audit_outbox p \
                           WHERE p.addon_id = o.addon_id AND p.id < o.id \
                             AND p.next_attempt_at > datetime('now')) \
         ORDER BY o.id LIMIT ?1",
    )?;
    let rows = stmt.query_map(rusqlite::params![limit as i64], |row| {
        Ok(OutboxRow {
            id: row.get(0)?,
            audit_key: row.get(1)?,
            attempts: row.get(2)?,
            created_at: row.get(3)?,
            user_id: row.get(4)?,
            addon_id: row.get(5)?,
            instance_id: row.get(6)?,
            org_id: row.get(7)?,
            action: row.get(8)?,
            resource_type: row.get(9)?,
            resource_id: row.get(10)?,
            result: row.get(11)?,
            error_message: row.get(12)?,
            risk_class: row.get(13)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Deletes delivered rows and schedules a retry for failed ones, in one
/// transaction of the event log.
fn acknowledge(
    events_pool: &DbPool,
    delivered: &[i64],
    failed: &[(i64, i64, String)],
) -> Result<()> {
    let mut conn = events_pool
        .write()
        .map_err(|e| anyhow!("events db write: {e}"))?;
    let tx = conn.transaction()?;
    {
        let mut delete = tx.prepare_cached("DELETE FROM addon_audit_outbox WHERE id = ?1")?;
        for id in delivered {
            delete.execute(rusqlite::params![id])?;
        }
        let mut defer = tx.prepare_cached(
            "UPDATE addon_audit_outbox SET attempts = attempts + 1, last_error = ?2, \
              next_attempt_at = datetime('now', ?3) WHERE id = ?1",
        )?;
        for (id, attempts, error) in failed {
            let delay = backoff_seconds(attempts + 1);
            defer.execute(rusqlite::params![id, error, format!("+{delay} seconds")])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Writes the row unless an earlier pass already did (its acknowledgement was
/// lost): `audit_key` is unique per outbox row and indexed in `audit_log` as
/// `request_id`.
fn write_audit_row_once(conn: &rusqlite::Connection, row: &OutboxRow) -> Result<()> {
    let request_id = format!("addon_audit:{}", row.audit_key);
    let already: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM audit_log WHERE request_id = ?1)")?
        .query_row(rusqlite::params![request_id], |r| r.get(0))?;
    if already {
        return Ok(());
    }
    write_audit_row(conn, row, &request_id)
}

/// One chained `audit_log` row. The caller holds the main writer lock for the
/// whole batch, so "read the latest hash + INSERT" cannot interleave with any
/// other chain writer.
fn write_audit_row(conn: &rusqlite::Connection, row: &OutboxRow, request_id: &str) -> Result<()> {
    let hash_input = AuditRowHashInput {
        user_id: row.user_id.as_deref(),
        addon_id: Some(row.addon_id.as_str()),
        instance_id: Some(row.instance_id.as_str()),
        action: row.action.as_str(),
        resource: None,
        resource_type: row.resource_type.as_deref(),
        resource_id: row.resource_id.as_deref(),
        result: Some(row.result.as_str()),
        error_message: row.error_message.as_deref(),
        details: None,
        ip_address: None,
        node_id: None,
        severity: Some("info"),
        risk_class: row.risk_class.as_str(),
        related_claim_id: None,
        request_id: Some(request_id),
        timestamp: row.created_at.as_str(),
    };
    let (prev_hash, hash) =
        compute_chain_for_insert(conn, &hash_input).map_err(|e| anyhow!("audit chain: {e}"))?;
    conn.prepare_cached(
        "INSERT INTO audit_log (user_id, addon_id, instance_id, action, resource_type, \
           resource_id, result, error_message, action_hash, risk_class, request_id, timestamp, \
           severity, prev_hash, hash, org_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )?
    .execute(rusqlite::params![
        row.user_id,
        row.addon_id,
        row.instance_id,
        row.action,
        row.resource_type,
        row.resource_id,
        row.result,
        row.error_message,
        crate::addon::utils::fnv1a_hash(&row.action),
        row.risk_class,
        request_id,
        row.created_at,
        "info",
        prev_hash,
        hash,
        row.org_id,
    ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::RiskClass;
    use crate::events::test_support::{events_db, main_db};

    fn record<'a>(addon_id: &'a str, action: &'a str, query_hash: &'a str) -> AddonAuditRecord<'a> {
        AddonAuditRecord {
            user_id: Some("u-1"),
            addon_id,
            instance_id: "inst-1",
            org_id: "org-default",
            action,
            resource_type: Some("sql"),
            resource_id: Some(query_hash),
            result: "ok",
            error_message: None,
            risk_class: RiskClass::A,
        }
    }

    fn audit_rows(main: &DbPool) -> Vec<(String, String, String, String)> {
        let conn = main.read().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT addon_id, action, resource_id, timestamp FROM audit_log \
                 WHERE resource_type = 'sql' ORDER BY id",
            )
            .unwrap();
        stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    }

    fn assert_chain_verifies(main: &DbPool) {
        let conn = main.read().unwrap();
        let report = crate::audit::verify::verify_chain(&conn).unwrap();
        assert!(report.tampered.is_empty(), "{:?}", report.tampered);
    }

    /// A failing row holds back every later row of the SAME addon - in the
    /// pass where it failed and while it waits on its backoff - but not the
    /// rows of another addon.
    #[test]
    fn a_failed_row_is_not_overtaken_by_later_rows_of_its_addon() {
        let (_dir, events) = events_db();
        let main = main_db();
        enqueue_at(
            &events,
            &record("notes", "sql.exec", "first"),
            "2026-01-01 10:00:00",
        )
        .unwrap();
        enqueue_at(
            &events,
            &record("notes", "sql.exec", "second"),
            "2026-01-01 10:00:01",
        )
        .unwrap();
        enqueue_at(
            &events,
            &record("contacts", "sql.exec", "other"),
            "2026-01-01 10:00:02",
        )
        .unwrap();
        {
            let conn = main.write().unwrap();
            conn.execute_batch(
                "CREATE TRIGGER first_is_rejected BEFORE INSERT ON audit_log \
                 WHEN NEW.resource_id = 'first' \
                 BEGIN SELECT RAISE(ABORT, 'audit unavailable'); END;",
            )
            .unwrap();
        }

        let report = deliver_pending(&main, &events, 100).unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.delivered, 1, "only the other addon's row may pass");
        let hashes: Vec<String> = audit_rows(&main).into_iter().map(|r| r.2).collect();
        assert_eq!(hashes, ["other"]);

        // While the first row waits on its backoff the second stays put.
        let waiting = deliver_pending(&main, &events, 100).unwrap();
        assert_eq!(waiting.delivered, 0);
        assert_eq!(waiting.backlog, 2);

        {
            let conn = main.write().unwrap();
            conn.execute_batch("DROP TRIGGER first_is_rejected;")
                .unwrap();
        }
        {
            let conn = events.write().unwrap();
            conn.execute(
                "UPDATE addon_audit_outbox SET next_attempt_at = datetime('now', '-1 second') \
                 WHERE next_attempt_at IS NOT NULL",
                [],
            )
            .unwrap();
        }
        let recovered = deliver_pending(&main, &events, 100).unwrap();
        assert_eq!(recovered.delivered, 2);
        let hashes: Vec<String> = audit_rows(&main).into_iter().map(|r| r.2).collect();
        assert_eq!(hashes, ["other", "first", "second"]);
        assert_chain_verifies(&main);
    }
}
