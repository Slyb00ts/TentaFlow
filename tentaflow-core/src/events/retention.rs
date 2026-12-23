// ===== File: events/retention.rs - the retention sweep that ships WITH the table =====
//
// §2.9 is explicit that retention arrives together with the log and not later,
// which is why this module exists in the same change as the schema. The term is
// NOT a constant here: it is resolved from `compliance_retention_policies`
// under `RetentionScopeKind::Events`, seeded per organisation at 30 days by
// migration v129, so an admin who moves the policy moves the cutoff with no
// code change.
//
// **Every row is purged on ITS OWN organisation's term.** A retention policy is
// a promise a tenant made about its own data, so it may only be applied to that
// tenant's rows; `run_events.org_id` is what makes that possible, and the sweep
// deletes per organisation over the `(org_id, at_ms)` index rather than with
// one cutoff for the whole file.
//
// **The sweep never holds the writer for long.** The event-log writer also
// takes every timeline append and every addon SQL audit row (the durable
// `addon_audit_outbox` insert sits on the addon's request path). So every
// DELETE runs in batches of `DELETE_BATCH` rows, each batch under its own short
// acquisition of the writer, and the freed pages go back in `VACUUM_PAGES`
// steps the same way. Rows appended between batches are newer than the
// cutoffs, which are computed once up front, so batching changes nothing about
// WHAT is purged. A node with one organisation - the
// ordinary case - sees exactly its own policy, as before.
//
// **Rows no organisation claims are purged on the SHORTEST term on the node.**
// A row falls into this class when no policy can speak for it: `org_id IS NULL`
// (a camera, scheduler or maintenance run genuinely started by no tenant), an
// organisation that has since been deleted, or one whose policy does not
// resolve. Guessing an owner would fabricate a fact (invariant 6), and leaving
// the class alone would make it immortal - the file would grow for the life of
// the node and a row whose attribution is merely MISSING would outlive every
// term on it. Of the terms actually present, the shortest is the only safe one:
// keeping such a row longer would hold data past somebody's policy, while
// dropping it early costs diagnostics on a tool §2.8 already classifies as
// losable.
//
// Deliveries are not collateral. Only DELIVERED outbox rows are removed, and
// they are removed on the unattributed cutoff - the outbox carries no tenant
// and a delivered row is a spent receipt whose durable copy already lives in
// `audit_log` under compliance retention. An audit copy still waiting to reach
// `audit_log` outlives the timeline entry it came from, which is precisely what
// its self-contained shape in `db.rs` is for.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{anyhow, Result};
use rusqlite::Connection;

use crate::compliance::models::RetentionScopeKind;
use crate::compliance::repository::resolve_retention_policy;
use crate::db::{repository, DbPool};

/// Cadence of the sweep. Daily is ample for a day-granularity term and keeps
/// the file from growing unbounded between restarts.
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Pages returned to the filesystem per `incremental_vacuum` step, each step
/// under its own acquisition of the writer.
const VACUUM_PAGES: i64 = 1024;

/// Rows removed per DELETE statement, each under its own acquisition of the
/// writer - a few milliseconds, so an addon's audit insert waits at most one
/// batch.
const DELETE_BATCH: usize = 2000;

/// What one sweep removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub events_deleted: usize,
    pub outbox_deleted: usize,
    /// How many organisations the sweep applied an own term for.
    pub organisations_swept: usize,
    /// Term applied to rows no organisation claims, and to the delivered
    /// outbox, in days.
    pub unattributed_retention_days: i64,
}

/// The terms one sweep runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionTerms {
    /// Active `events` term per organisation, in days. An organisation whose
    /// policy cannot be resolved is absent - its rows are not swept on somebody
    /// else's promise, they fall to `unattributed` like any other row nothing
    /// can speak for.
    pub per_org: BTreeMap<String, i64>,
    /// Term for rows no entry of `per_org` claims: the shortest term present.
    pub unattributed: i64,
}

/// Resolves the `events` term of every organisation on the node. `None` when no
/// organisation resolved a policy at all - with nothing to compare against, an
/// unattributed cutoff would be invented rather than derived, so the sweep
/// stands down instead.
pub fn resolve_retention_terms(main_db: &DbPool) -> Result<Option<RetentionTerms>> {
    let org_ids = repository::list_all_org_ids(main_db)?;
    let conn = main_db.read().map_err(|e| anyhow!("main db read: {e}"))?;
    let mut per_org = BTreeMap::new();
    for org_id in &org_ids {
        match resolve_retention_policy(&conn, org_id, RetentionScopeKind::Events, None) {
            // A non-positive term would purge live history on the spot; the
            // policy CHECK only guarantees `retention_days >= minimum_days` and
            // `minimum_days` may be 0, so clamp to one day as a guard.
            Ok(policy) => {
                per_org.insert(org_id.clone(), policy.retention_days.max(1));
            }
            Err(e) => tracing::warn!("event log retention: no policy for org '{org_id}': {e}"),
        }
    }
    let Some(unattributed) = per_org.values().copied().min() else {
        return Ok(None);
    };
    Ok(Some(RetentionTerms {
        per_org,
        unattributed,
    }))
}

/// Cutoffs for one term, evaluated IN SQLite and then bound as parameters, so
/// the literal matches the stored representation exactly - epoch milliseconds
/// for `at_ms`, `datetime('now')` text for `delivered_at` - with no client-side
/// clock or formatting skew.
fn cutoffs(conn: &Connection, retention_days: i64) -> Result<(i64, String)> {
    let offset = format!("-{retention_days} days");
    Ok(conn.query_row(
        "SELECT CAST(strftime('%s', 'now', ?1) AS INTEGER) * 1000, datetime('now', ?1)",
        rusqlite::params![offset],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
    )?)
}

/// Runs one sweep: deletes each organisation's events past that organisation's
/// term, then the rows no organisation claims, then outbox rows that were
/// already delivered before the unattributed cutoff, and returns the freed
/// pages - all in short batches (see the header).
pub fn sweep(main_db: &DbPool, events_pool: &DbPool) -> Result<SweepReport> {
    let Some(terms) = resolve_retention_terms(main_db)? else {
        tracing::warn!("event log retention: no organisation resolved a policy, nothing purged");
        return Ok(SweepReport::default());
    };

    // Cutoffs are fixed once, before the first batch, so the whole sweep
    // applies one consistent set of terms however many batches it takes.
    let (per_org_cutoffs, unattributed_ms, unattributed_text) = {
        let conn = events_pool
            .read()
            .map_err(|e| anyhow!("events db read: {e}"))?;
        let mut per_org = Vec::with_capacity(terms.per_org.len());
        for (org_id, days) in &terms.per_org {
            per_org.push((org_id.clone(), cutoffs(&conn, *days)?.0));
        }
        let (ms, text) = cutoffs(&conn, terms.unattributed)?;
        (per_org, ms, text)
    };

    let mut events_deleted = 0usize;
    for (org_id, cutoff_ms) in &per_org_cutoffs {
        events_deleted += delete_in_batches(
            events_pool,
            "DELETE FROM run_events WHERE rowid IN (SELECT rowid FROM run_events \
             WHERE org_id = ?1 AND at_ms < ?2 LIMIT ?3)",
            &[org_id as &dyn rusqlite::ToSql, cutoff_ms],
        )?;
    }

    // Everything the loop above could not speak for: no tenant on the row, or a
    // tenant with no resolvable policy on this node.
    // `per_org` is non-empty whenever `resolve_retention_terms` returned Some -
    // `unattributed` is the minimum over its values - so the exclusion list is
    // always built. `?1` is the cutoff, the org ids follow, the batch size is
    // the last parameter.
    let placeholders = (2..2 + terms.per_org.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let limit_index = 2 + terms.per_org.len();
    let sql = format!(
        "DELETE FROM run_events WHERE rowid IN (SELECT rowid FROM run_events \
         WHERE at_ms < ?1 AND (org_id IS NULL OR org_id NOT IN ({placeholders})) \
         LIMIT ?{limit_index})"
    );
    let mut params: Vec<&dyn rusqlite::ToSql> = vec![&unattributed_ms];
    for org_id in terms.per_org.keys() {
        params.push(org_id);
    }
    events_deleted += delete_in_batches(events_pool, &sql, &params)?;

    let outbox_deleted = delete_in_batches(
        events_pool,
        "DELETE FROM audit_outbox WHERE rowid IN (SELECT rowid FROM audit_outbox \
         WHERE delivered_at IS NOT NULL AND delivered_at < ?1 LIMIT ?2)",
        &[&unattributed_text as &dyn rusqlite::ToSql],
    )?;
    if events_deleted > 0 || outbox_deleted > 0 {
        vacuum_in_steps(events_pool)?;
    }
    // Which question a run executed is worth no more than the run itself.
    repository::purge_conversation_turns(main_db, &per_org_cutoffs, unattributed_ms)?;
    // A day of appends and a purge move the row counts the planner chooses
    // indexes by; stale statistics sent the browser down the wrong index.
    // `optimize` re-analyses only when the counts drifted, and unsampled: a
    // sampled estimate misjudged the `org_id` index the same way none did.
    // A full analysis of a 3.6 million row log holds the writer ~1.5 s.
    events_pool
        .write()
        .map_err(|e| anyhow!("events db write: {e}"))?
        .execute_batch("PRAGMA optimize;")?;

    Ok(SweepReport {
        events_deleted,
        outbox_deleted,
        organisations_swept: terms.per_org.len(),
        unattributed_retention_days: terms.unattributed,
    })
}

/// Runs `sql` - a DELETE whose LAST parameter is the batch size - until a batch
/// removes fewer than `DELETE_BATCH` rows. The writer is taken per batch and
/// released in between, so other writers interleave.
fn delete_in_batches(
    events_pool: &DbPool,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<usize> {
    let batch = DELETE_BATCH as i64;
    let mut bound: Vec<&dyn rusqlite::ToSql> = params.to_vec();
    bound.push(&batch);
    let mut total = 0usize;
    loop {
        let removed = {
            let conn = events_pool
                .write()
                .map_err(|e| anyhow!("events db write: {e}"))?;
            let mut delete = conn.prepare_cached(sql)?;
            delete.execute(bound.as_slice())?
        };
        total += removed;
        if removed < DELETE_BATCH {
            return Ok(total);
        }
    }
}

/// `auto_vacuum = INCREMENTAL` only moves freed pages onto the freelist; this
/// returns them to the filesystem, `VACUUM_PAGES` per acquisition of the
/// writer, until the freelist is empty or a step frees nothing more.
fn vacuum_in_steps(events_pool: &DbPool) -> Result<()> {
    let mut previous = i64::MAX;
    loop {
        let remaining: i64 = {
            let conn = events_pool
                .write()
                .map_err(|e| anyhow!("events db write: {e}"))?;
            conn.execute_batch(&format!("PRAGMA incremental_vacuum({VACUUM_PAGES});"))?;
            conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?
        };
        if remaining == 0 || remaining >= previous {
            return Ok(());
        }
        previous = remaining;
    }
}

/// Runs one sweep synchronously at startup, then daily in the background.
/// Started from `events::init` - a retention task nobody starts is the same as
/// no retention at all.
pub fn start_retention_task(main_db: DbPool, events_pool: DbPool) {
    match sweep(&main_db, &events_pool) {
        Ok(report) if report.events_deleted > 0 || report.outbox_deleted > 0 => tracing::info!(
            "event log retention: removed {} event(s) and {} outbox row(s) across {} \
             organisation(s); rows with no organisation kept {} day(s)",
            report.events_deleted,
            report.outbox_deleted,
            report.organisations_swept,
            report.unattributed_retention_days
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!("event log retention sweep at startup failed: {e:#}"),
    }

    tokio::spawn(async move {
        loop {
            tokio::time::sleep(SWEEP_INTERVAL).await;
            match sweep(&main_db, &events_pool) {
                Ok(report) if report.events_deleted > 0 || report.outbox_deleted > 0 => {
                    tracing::debug!(
                        "event log retention: removed {} event(s) and {} outbox row(s)",
                        report.events_deleted,
                        report.outbox_deleted
                    )
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("event log retention sweep failed: {e:#}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::store::{append, EventPayload, RunEvent};
    use crate::events::test_support::{events_db, main_db};
    use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
    use crate::services::org::DEFAULT_ORG_ID;

    fn ms_ago(pool: &DbPool, days: i64) -> i64 {
        let conn = pool.read().unwrap();
        conn.query_row(
            "SELECT CAST(strftime('%s', 'now', ?1) AS INTEGER) * 1000",
            rusqlite::params![format!("-{days} days")],
            |row| row.get(0),
        )
        .unwrap()
    }

    /// An audit copy that has not reached `audit_log` yet must outlive the
    /// timeline entry it came from - the outbox row is self-contained exactly
    /// so a diagnostic-grade retention term cannot destroy a compliance-grade
    /// record.
    #[test]
    fn retention_never_removes_an_undelivered_audit_copy() {
        let (_dir, pool) = events_db();
        let main = main_db();
        let old = ms_ago(&pool, 90);
        append(
            &pool,
            RunEvent::new(
                "r-old",
                old,
                FlowOrigin::Api,
                &FlowActor::api_key("key-1", None),
                EventPayload::RequestStarted {
                    model: Some("qwen3".into()),
                    flow_id: None,
                    service_type: Some("llm".into()),
                    modality: Some("text".into()),
                    bus_source: None,
                    repeats: None,
                },
            )
            .with_org(DEFAULT_ORG_ID),
        )
        .unwrap();

        let report = sweep(&main, &pool).unwrap();
        assert_eq!(report.events_deleted, 1, "the stale event should be gone");
        assert_eq!(report.outbox_deleted, 0);

        let conn = pool.read().unwrap();
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_outbox WHERE delivered_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1, "retention destroyed an audit obligation");
    }
}
