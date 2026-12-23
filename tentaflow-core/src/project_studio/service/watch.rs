// ============ File: project_studio/service/watch.rs - the loop that notices deadlines nobody clicks ============
//
// `service_clock_hints` in projects.db says when a project has to be looked at
// next, so the loop opens only the databases where something falls due and a
// project without service reports has no row at all. The row is a hint: it is
// set to "now" before a change of the project is committed and to the true
// moment afterwards, so a crash between the two databases costs one look too
// many and never a missed deadline. At every start all of them mean "now".

use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Result;
#[cfg(test)]
use rusqlite::OptionalExtension;
use rusqlite::{params, Connection};

use super::clock::Clock;
use super::{marks, notices, settings, store, MODULE};
use crate::db::DbPool;
use crate::project_studio::models::ProjectRecord;
use crate::project_studio::{db, project_db, repository};

const TICK: Duration = Duration::from_secs(30);
const BATCH: usize = 10;
/// A project that is archived, has the module off or cannot be opened keeps its
/// deadlines, but does not take a place in every batch.
const LOOK_AGAIN_MS: i64 = 10 * 60 * 1000;

/// Asks for a look at the project. Called before its database is changed, and
/// before its lock is taken.
pub(super) fn expect(project_id: &str) -> Result<()> {
    set_hint(project_id, Some(0))
}

fn set_hint(project_id: &str, next_check_ms: Option<i64>) -> Result<()> {
    db::pool()?.write()?.execute(
        "INSERT INTO service_clock_hints(project_id,next_check_ms) VALUES (?1,?2) \
         ON CONFLICT(project_id) DO UPDATE SET next_check_ms=excluded.next_check_ms",
        params![project_id, next_check_ms],
    )?;
    Ok(())
}

/// Sets the hint to what the database of the project says.
pub(super) fn refresh(project_id: &str, pool: &DbPool) -> Result<()> {
    // Under the lock of the project, so that an older answer never covers the
    // one of a later change.
    let conn = pool.read()?;
    set_hint(project_id, next_look_on(&conn)?)
}

/// After a change that is already saved: a hint that could not be written
/// still says "now".
pub(super) fn refresh_or_log(project_id: &str, pool: &DbPool) {
    if let Err(error) = refresh(project_id, pool) {
        tracing::warn!(
            project_id,
            "service deadline hint was not refreshed: {error:#}"
        );
    }
}

fn next_look_on(conn: &Connection) -> Result<Option<i64>> {
    if settings::is_copy_on(conn)? {
        Ok(None)
    } else if store::has_unannounced_on(conn)? {
        Ok(Some(0))
    } else {
        store::next_check_on(conn)
    }
}

/// Makes an imported copy watch the deadlines by itself.
pub fn take_over(project_id: &str, pool: &DbPool) -> Result<()> {
    expect(project_id)?;
    settings::set_copy(pool, false)?;
    refresh(project_id, pool)
}

/// Writes the warnings and overruns that fell due in one project.
pub(super) fn settle_due(pool: &DbPool, timezone: &str, now_ms: i64) -> Result<()> {
    let conn = pool.write()?;
    let tx = conn.unchecked_transaction()?;
    let clock = Clock::new(settings::read_on(&tx)?, timezone)?;
    for mut report in store::waiting_for_check_on(&tx, now_ms)? {
        marks::settle_on(&tx, &clock, &mut report, now_ms)?;
        store::save_on(&tx, &report)?;
    }
    tx.commit()?;
    Ok(())
}

fn is_watched(project: &ProjectRecord) -> Result<bool> {
    let ancestry = repository::project_ancestry(&project.org_id, &project.project_id)?;
    if ancestry
        .iter()
        .any(|node| node.status != "active" || node.lifecycle == "ended")
    {
        return Ok(false);
    }
    let (modules, _) = repository::effective_project_settings(&project.project_id)?;
    Ok(modules.iter().any(|module| module == MODULE))
}

pub(super) fn look(core_db: &DbPool, project_id: &str, now_ms: i64) -> Result<()> {
    let Some(project) = repository::project_record(project_id)? else {
        return Ok(());
    };
    if !is_watched(&project)? {
        return postpone(project_id, now_ms);
    }
    let pool = project_db::open(project_id)?;
    if !settings::is_copy(&pool)? {
        settle_due(
            &pool,
            &settings::timezone(core_db, &project.org_id)?,
            now_ms,
        )?;
        notices::announce_marks(&project, &pool)?;
    }
    refresh(project_id, &pool)
}

fn postpone(project_id: &str, now_ms: i64) -> Result<()> {
    set_hint(project_id, Some(now_ms + LOOK_AGAIN_MS))
}

/// Looks at the projects where something falls due; returns how many there were.
pub(super) fn run_due_once(core_db: &DbPool, now_ms: i64) -> Result<usize> {
    let due: Vec<String> = {
        let central = db::pool()?;
        let conn = central.read()?;
        let mut stmt = conn.prepare(
            "SELECT project_id FROM service_clock_hints WHERE next_check_ms<=?1 \
             ORDER BY next_check_ms LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![now_ms, BATCH as i64], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for project_id in &due {
        if let Err(error) = look(core_db, project_id, now_ms) {
            tracing::warn!(project_id, "service deadlines were not checked: {error:#}");
            postpone(project_id, now_ms)?;
        }
    }
    Ok(due.len())
}

/// Every project with the module is looked at once after a start, whatever the
/// hints say, also when they were lost.
pub(super) fn rebuild_hints() -> Result<()> {
    db::pool()?
        .write()?
        .execute("UPDATE service_clock_hints SET next_check_ms=0", [])?;
    for project in repository::all_project_records()? {
        if is_watched(&project)? {
            expect(&project.project_id)?;
        }
    }
    Ok(())
}

/// The moment the project is looked at next; `None` without a row or a deadline.
#[cfg(test)]
pub(super) fn hint(project_id: &str) -> Result<Option<Option<i64>>> {
    Ok(db::pool()?
        .read()?
        .query_row(
            "SELECT next_check_ms FROM service_clock_hints WHERE project_id=?1",
            [project_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// Starts the loop once per process.
pub fn start(core_db: DbPool) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    tokio::spawn(async move {
        let mut rebuilt = false;
        loop {
            let core_db = core_db.clone();
            let tick = tokio::task::spawn_blocking(move || -> Result<()> {
                if !rebuilt {
                    rebuild_hints()?;
                }
                while run_due_once(&core_db, chrono::Utc::now().timestamp_millis())? == BATCH {}
                Ok(())
            });
            match tick.await {
                Ok(Ok(())) => rebuilt = true,
                Ok(Err(error)) => tracing::warn!("service deadline check failed: {error:#}"),
                Err(error) => tracing::warn!("service deadline check stopped: {error}"),
            }
            tokio::time::sleep(TICK).await;
        }
    });
}
