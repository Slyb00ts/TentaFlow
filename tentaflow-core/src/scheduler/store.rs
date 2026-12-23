// ===== File: scheduler/store.rs - rows of the schedules and of their runs =====
//
// A schedule is replicated configuration (`core.scheduled_job`, the whole row
// as JSON), so every server shows it, but only the one in `node_id` starts it.
// When it starts next (`next_run_at`) and what its runs gave are known only
// there: neither is replicated, and on another server `next_run_at` is empty.
//
// The jobs core makes for itself (`SYSTEM`) have the same id on every server
// and run on each of them, so they are never replicated.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use regex::Regex;
use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::calendar::Rule;
use crate::db::repository::{self, with_writer_tx};
use crate::db::DbPool;
use crate::sync::core_registry::CoreSyncResourceKind;
use crate::sync::ledger::FieldValue;
use crate::sync::runtime::SqlWriteAction;

/// Author of the jobs core makes for itself.
pub const SYSTEM: &str = "system";
/// Runs kept of one schedule; one that starts every minute makes 1440 a day.
const RUNS_KEPT: i64 = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduledJob {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Kind of the action (`ScheduledAction::kind`).
    pub target_type: String,
    /// The addon of an addon action, empty for other kinds.
    pub target_addon_id: String,
    /// What is started, as the kind names it.
    pub target_action_id: String,
    pub payload_json: String,
    pub schedule_kind: String,
    pub schedule_expr: String,
    pub timezone: String,
    pub next_run_at: Option<String>,
    pub max_runtime_seconds: i64,
    pub retry_policy_json: String,
    pub concurrency_policy: String,
    /// Whose rights a run has: whoever saved the schedule last.
    pub created_by_user_id: Option<String>,
    /// The organization a run works in; none = the default one.
    pub org_id: Option<String>,
    /// The only server that starts the schedule; none until one takes it over.
    pub node_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl ScheduledJob {
    pub fn org_id(&self) -> &str {
        let org_id = self.org_id.as_deref();
        org_id.unwrap_or(crate::services::org::DEFAULT_ORG_ID)
    }

    pub fn is_system(&self) -> bool {
        self.created_by_user_id.as_deref() == Some(SYSTEM)
    }

    pub fn rule(&self) -> Result<Rule> {
        Rule::parse(&self.schedule_kind, &self.schedule_expr, &self.timezone)
    }

    /// Whether `other` starts at the same times on the same server.
    fn same_plan(&self, other: &Self) -> bool {
        self.enabled == other.enabled
            && self.schedule_kind == other.schedule_kind
            && self.schedule_expr == other.schedule_expr
            && self.timezone == other.timezone
            && self.node_id == other.node_id
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledRun {
    pub id: String,
    pub job_id: String,
    /// `running`, `success`, `failed`, `timeout`, `skipped` or `interrupted`.
    pub status: String,
    pub scheduled_for: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub result_json: Option<String>,
    pub error: Option<String>,
}

impl ScheduledRun {
    /// As somebody sees it who reads the settings and not the data: what an
    /// addon answered and how it put a failure may be anybody's data.
    pub fn without_data(mut self) -> Self {
        let recorded = self.result_json.take();
        let recorded = recorded.filter(|_| self.status == "failed");
        let recorded = recorded.and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let step = recorded.as_ref().and_then(|value| value.get("failed_step"));
        self.result_json = step.map(|step| json!({ "failed_step": step }).to_string());
        self.error = self.error.as_deref().and_then(failure_code);
        self
    }
}

/// The code the console has words for (`www/js/lib/failure-reason.js`), without
/// the sentence after it: that one may quote the answer of a service or a value
/// of the flow.
fn failure_code(error: &str) -> Option<String> {
    static CODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?x)
            ^scheduler\.[a-z_]+$
            | \bexternal_service\.[a-z_]+(?:\d{3})?:
            | \bdata_protection\.[a-z_]+
            | (?:data\ protection\ blocked\ the\ operation|privacy\ review\ required)\ \([a-z_]+\)",
        )
        .expect("a fixed expression")
    });
    CODE.find(error).map(|found| found.as_str().to_string())
}

const JOB_COLUMNS: &str = "id, name, enabled, target_type, target_addon_id, target_action_id, \
     payload_json, schedule_kind, schedule_expr, timezone, next_run_at, max_runtime_seconds, \
     retry_policy_json, concurrency_policy, created_by_user_id, org_id, node_id, created_at, \
     updated_at";
const RUN_COLUMNS: &str =
    "id, job_id, status, scheduled_for, started_at, finished_at, result_json, error";

fn read_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledJob> {
    Ok(ScheduledJob {
        id: row.get(0)?,
        name: row.get(1)?,
        enabled: row.get::<_, i64>(2)? != 0,
        target_type: row.get(3)?,
        target_addon_id: row.get(4)?,
        target_action_id: row.get(5)?,
        payload_json: row.get(6)?,
        schedule_kind: row.get(7)?,
        schedule_expr: row.get(8)?,
        timezone: row.get(9)?,
        next_run_at: row.get(10)?,
        max_runtime_seconds: row.get(11)?,
        retry_policy_json: row.get(12)?,
        concurrency_policy: row.get(13)?,
        created_by_user_id: row.get(14)?,
        org_id: row.get(15)?,
        node_id: row.get(16)?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
    })
}

fn read_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledRun> {
    Ok(ScheduledRun {
        id: row.get(0)?,
        job_id: row.get(1)?,
        status: row.get(2)?,
        scheduled_for: row.get(3)?,
        started_at: row.get(4)?,
        finished_at: row.get(5)?,
        result_json: row.get(6)?,
        error: row.get(7)?,
    })
}

fn jobs(
    conn: &rusqlite::Connection,
    tail: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<ScheduledJob>> {
    let mut stmt = conn.prepare(&format!("SELECT {JOB_COLUMNS} FROM scheduled_jobs {tail}"))?;
    let rows = stmt.query_map(values, read_job)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn job(conn: &rusqlite::Connection, id: &str) -> Result<Option<ScheduledJob>> {
    Ok(jobs(conn, "WHERE id = ?1", [id])?.pop())
}

/// Asked before a write, so that a tick with nothing to do writes nothing.
fn any(db: &DbPool, tail: &str, values: impl rusqlite::Params) -> Result<bool> {
    let conn = db.read().context("schedules")?;
    Ok(!jobs(&conn, tail, values)?.is_empty())
}

pub fn list(db: &DbPool) -> Result<Vec<ScheduledJob>> {
    let conn = db.read().context("schedules")?;
    jobs(&conn, "ORDER BY name COLLATE NOCASE, id", [])
}

pub fn get(db: &DbPool, id: &str) -> Result<Option<ScheduledJob>> {
    let conn = db.read().context("schedules")?;
    job(&conn, id)
}

pub fn runs(db: &DbPool, job_id: &str, limit: i64) -> Result<Vec<ScheduledRun>> {
    let conn = db.read().context("schedules")?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM scheduled_runs WHERE job_id = ?1 \
         ORDER BY scheduled_for DESC, rowid DESC LIMIT ?2"
    ))?;
    let rows = stmt.query_map(params![job_id, limit.clamp(1, RUNS_KEPT)], read_run)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// ----- configuration, replicated -----

fn capture_tx(tx: &Transaction<'_>, job: &ScheduledJob, action: SqlWriteAction) -> Result<()> {
    if job.is_system() {
        return Ok(());
    }
    let row = ScheduledJob {
        next_run_at: None,
        ..job.clone()
    };
    let row_json = FieldValue::String(serde_json::to_string(&row)?);
    repository::record_core_capture_for_org_tx(
        tx,
        CoreSyncResourceKind::ScheduledJob,
        job.org_id(),
        job.id.clone(),
        action,
        BTreeMap::from([("row_json".to_string(), row_json)]),
        None,
    )?;
    Ok(())
}

fn write_tx(tx: &Transaction<'_>, job: &ScheduledJob) -> Result<()> {
    tx.execute(
        &format!(
            "INSERT INTO scheduled_jobs ({JOB_COLUMNS}) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19) \
             ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, enabled = excluded.enabled, \
                 target_type = excluded.target_type, \
                 target_addon_id = excluded.target_addon_id, \
                 target_action_id = excluded.target_action_id, \
                 payload_json = excluded.payload_json, \
                 schedule_kind = excluded.schedule_kind, \
                 schedule_expr = excluded.schedule_expr, timezone = excluded.timezone, \
                 next_run_at = excluded.next_run_at, \
                 max_runtime_seconds = excluded.max_runtime_seconds, \
                 retry_policy_json = excluded.retry_policy_json, \
                 concurrency_policy = excluded.concurrency_policy, \
                 created_by_user_id = excluded.created_by_user_id, org_id = excluded.org_id, \
                 node_id = excluded.node_id, updated_at = excluded.updated_at"
        ),
        params![
            job.id,
            job.name,
            job.enabled as i64,
            job.target_type,
            job.target_addon_id,
            job.target_action_id,
            job.payload_json,
            job.schedule_kind,
            job.schedule_expr,
            job.timezone,
            job.next_run_at,
            job.max_runtime_seconds,
            job.retry_policy_json,
            job.concurrency_policy,
            job.created_by_user_id,
            job.org_id,
            job.node_id,
            job.created_at,
            job.updated_at,
        ],
    )?;
    Ok(())
}

/// Writes a schedule that came from another server. The next start stays only
/// while the times and the server do; otherwise the owner plans it again.
pub(crate) fn apply_tx(tx: &Transaction<'_>, job: &ScheduledJob) -> Result<()> {
    let stored = self::job(tx, &job.id)?;
    let next_run_at = stored
        .filter(|stored| stored.same_plan(job))
        .and_then(|stored| stored.next_run_at);
    write_tx(
        tx,
        &ScheduledJob {
            next_run_at,
            ..job.clone()
        },
    )
}

pub(crate) fn remove_tx(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute("DELETE FROM scheduled_jobs WHERE id = ?1", [id])?;
    Ok(())
}

/// Every server erases the schedules of a deleted organization for itself.
pub(crate) fn remove_org_tx(tx: &Transaction<'_>, org_id: &str) -> Result<()> {
    tx.execute("DELETE FROM scheduled_jobs WHERE org_id = ?1", [org_id])?;
    Ok(())
}

/// Writes every schedule to the ledger again, after the ledger was emptied.
pub(crate) fn reseed_tx(tx: &Transaction<'_>) -> Result<usize> {
    let mut written = 0;
    for job in jobs(tx, "ORDER BY id", [])? {
        if !job.is_system() {
            capture_tx(tx, &job, SqlWriteAction::Insert)?;
            written += 1;
        }
    }
    Ok(written)
}

/// Saves a schedule and plans its next start if this server starts it. A change
/// that leaves the times alone leaves the planned start alone too.
pub fn save(
    db: &DbPool,
    mut job: ScheduledJob,
    node_id: &str,
    actor: &str,
) -> Result<ScheduledJob> {
    with_writer_tx(db, |tx| {
        repository::erasures::refuse_if_deleted_tx(tx, job.org_id())?;
        let stored = self::job(tx, &job.id)?;
        job.next_run_at = stored
            .filter(|stored| stored.same_plan(&job))
            .and_then(|stored| stored.next_run_at);
        if job.next_run_at.is_none() && job.enabled && job.node_id.as_deref() == Some(node_id) {
            job.next_run_at = job.rule()?.first(Utc::now()).map(|at| at.to_rfc3339());
        }
        write_tx(tx, &job)?;
        capture_tx(tx, &job, SqlWriteAction::Update)?;
        if !job.is_system() {
            audit_tx(tx, actor, "scheduler.save", &job)?;
        }
        Ok(job.clone())
    })
}

pub fn delete(db: &DbPool, id: &str, actor: &str) -> Result<()> {
    with_writer_tx(db, |tx| {
        let Some(job) = job(tx, id)? else {
            return Ok(());
        };
        capture_tx(tx, &job, SqlWriteAction::Delete)?;
        remove_tx(tx, id)?;
        audit_tx(tx, actor, "scheduler.delete", &job)
    })
}

fn audit_tx(tx: &Transaction<'_>, actor: &str, action: &str, job: &ScheduledJob) -> Result<()> {
    let addon = Some(job.target_addon_id.as_str()).filter(|id| !id.is_empty());
    let details = serde_json::json!({
        "name": job.name,
        "kind": job.target_type,
        "action": job.target_action_id,
    });
    repository::log_audit_tx(
        tx,
        Some(actor),
        addon,
        action,
        Some(&job.id),
        Some(&details.to_string()),
        None,
        job.node_id.as_deref(),
    )
    .map(|_| ())
}

// ----- starts, known only on the server that makes them -----

/// Puts a next start on every schedule of this server that has none, and takes
/// over the ones that name no server: they were made before schedules had one,
/// or by this server for itself.
pub fn plan(db: &DbPool, node_id: &str, now: DateTime<Utc>) -> Result<()> {
    const WAITING: &str =
        "WHERE node_id IS NULL OR (node_id = ?1 AND enabled = 1 AND next_run_at IS NULL)";
    if !any(db, WAITING, [node_id])? {
        return Ok(());
    }
    with_writer_tx(db, |tx| {
        for mut job in jobs(tx, WAITING, [node_id])? {
            let adopted = job.node_id.is_none();
            let planned = job.next_run_at.is_some() || !job.enabled;
            job.node_id = Some(node_id.to_string());
            if !planned {
                // A rule of a newer server is not for this one to read.
                job.next_run_at = match job.rule() {
                    Ok(rule) => rule.first(now).map(|at| at.to_rfc3339()),
                    Err(error) => {
                        tracing::debug!(job = %job.id, "schedule not planned: {error:#}");
                        None
                    }
                };
            }
            tx.execute(
                "UPDATE scheduled_jobs SET node_id = ?1, next_run_at = ?2 WHERE id = ?3",
                params![job.node_id, job.next_run_at, job.id],
            )?;
            if adopted {
                capture_tx(tx, &job, SqlWriteAction::Update)?;
            }
        }
        Ok(())
    })
}

/// A start that was taken: the run is on record as `running`.
pub struct Taken {
    pub job: ScheduledJob,
    pub run_id: String,
}

/// Takes every start that is due. The next one is written in the same
/// transaction as the run, so a start cannot be taken twice, and one taken just
/// before the server stopped stays visible as interrupted. While the previous
/// run of a schedule still works its start is skipped.
pub fn take_due(db: &DbPool, node_id: &str, now: DateTime<Utc>) -> Result<Vec<Taken>> {
    const DUE: &str = "WHERE enabled = 1 AND node_id = ?1 AND next_run_at <= ?2 \
         ORDER BY next_run_at LIMIT 20";
    let instant = now.to_rfc3339();
    if !any(db, DUE, [node_id, &instant])? {
        return Ok(Vec::new());
    }
    with_writer_tx(db, |tx| {
        let mut taken = Vec::new();
        for mut job in jobs(tx, DUE, [node_id, &instant])? {
            let Some(planned) = job.next_run_at.take() else {
                continue;
            };
            let next = DateTime::parse_from_rfc3339(&planned)
                .map_err(anyhow::Error::from)
                .and_then(|planned| Ok(job.rule()?.after(planned.to_utc(), now)))
                .unwrap_or_else(|error| {
                    tracing::warn!(job = %job.id, "schedule stopped: {error:#}");
                    None
                });
            job.next_run_at = next.map(|at| at.to_rfc3339());
            // A one-time schedule is over with its start, on every server.
            job.enabled = job.schedule_kind != "once";
            tx.execute(
                "UPDATE scheduled_jobs SET next_run_at = ?1, enabled = ?2 WHERE id = ?3",
                params![job.next_run_at, job.enabled as i64, job.id],
            )?;
            if !job.enabled {
                capture_tx(tx, &job, SqlWriteAction::Update)?;
            }
            if is_running_tx(tx, &job.id)? {
                skip_tx(tx, &job.id, &planned)?;
                continue;
            }
            let run_id = begin_tx(tx, &job.id, &planned)?;
            taken.push(Taken { job, run_id });
        }
        Ok(taken)
    })
}

/// Records a run started by hand, `None` while another one works.
pub fn take_by_hand(db: &DbPool, job_id: &str) -> Result<Option<ScheduledRun>> {
    with_writer_tx(db, |tx| {
        if is_running_tx(tx, job_id)? {
            return Ok(None);
        }
        let run_id = begin_tx(tx, job_id, &Utc::now().to_rfc3339())?;
        let sql = format!("SELECT {RUN_COLUMNS} FROM scheduled_runs WHERE id = ?1");
        Ok(tx.query_row(&sql, [run_id], read_run).optional()?)
    })
}

fn is_running_tx(tx: &Transaction<'_>, job_id: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM scheduled_runs WHERE job_id = ?1 AND status = 'running')",
        [job_id],
        |row| row.get(0),
    )?)
}

fn begin_tx(tx: &Transaction<'_>, job_id: &str, planned: &str) -> Result<String> {
    let run_id = uuid::Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO scheduled_runs (id, job_id, status, scheduled_for, started_at) \
         VALUES (?1, ?2, 'running', ?3, ?4)",
        params![run_id, job_id, planned, Utc::now().to_rfc3339()],
    )?;
    tx.execute(
        "DELETE FROM scheduled_runs WHERE job_id = ?1 AND status <> 'running' AND id NOT IN \
             (SELECT id FROM scheduled_runs WHERE job_id = ?1 ORDER BY rowid DESC LIMIT ?2)",
        params![job_id, RUNS_KEPT],
    )?;
    Ok(run_id)
}

/// One row per wait, however many starts it takes: a job of every 30 seconds
/// would otherwise bury its runs under hundreds of skipped ones.
fn skip_tx(tx: &Transaction<'_>, job_id: &str, planned: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO scheduled_runs (id, job_id, status, scheduled_for, finished_at) \
         SELECT ?1, ?2, 'skipped', ?3, ?4 WHERE 'skipped' IS NOT \
             (SELECT status FROM scheduled_runs WHERE job_id = ?2 ORDER BY rowid DESC LIMIT 1)",
        params![
            uuid::Uuid::new_v4().to_string(),
            job_id,
            planned,
            Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

pub fn finish_run(
    db: &DbPool,
    run_id: &str,
    status: &str,
    result_json: Option<&str>,
    error: Option<&str>,
) -> Result<()> {
    let conn = db.write().context("schedules")?;
    conn.execute(
        "UPDATE scheduled_runs SET status = ?1, finished_at = ?2, result_json = ?3, error = ?4 \
         WHERE id = ?5",
        params![status, Utc::now().to_rfc3339(), result_json, error, run_id],
    )?;
    Ok(())
}

/// Closes the runs a server that stopped has left open; nothing of them works
/// any more. They are not repeated: how far they got is not known.
pub fn close_interrupted(db: &DbPool) -> Result<usize> {
    let conn = db.write().context("schedules")?;
    Ok(conn.execute(
        "UPDATE scheduled_runs SET status = 'interrupted', finished_at = ?1 \
         WHERE status = 'running'",
        [Utc::now().to_rfc3339()],
    )?)
}
