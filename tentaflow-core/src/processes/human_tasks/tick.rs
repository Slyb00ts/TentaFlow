// ============ File: human_tasks/tick.rs - reminders and escalations that came due, each exactly once ============

use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use tentaflow_protocol::processes::ProcessTaskEscalateTo;

use super::resolve::OrgDay;
use super::store;
use crate::db::DbPool;
use crate::processes::repository;

const PASS_SIZE: u32 = 50;
/// How long a deadline whose handling failed is left alone, so one broken task
/// neither spins the worker nor holds back the others.
const RETRY_AFTER_MS: i64 = 60_000;

#[derive(Clone, Copy)]
enum Kind {
    Remind,
    Escalate,
}

impl Kind {
    fn columns(self) -> (&'static str, &'static str) {
        match self {
            Self::Remind => ("remind_at_ms", "reminded_at_ms"),
            Self::Escalate => ("escalate_at_ms", "escalated_at_ms"),
        }
    }
}

/// Runs what came due and returns how many deadlines fired. The mark that a
/// deadline fired and everything it did commit together, so a crash repeats
/// the whole of it or none. An idle pass reads two partial indexes and never
/// takes the writer lock.
pub(crate) fn drain_due(db: &DbPool, now_ms: i64) -> Result<usize> {
    let mut fired = 0;
    for kind in [Kind::Remind, Kind::Escalate] {
        let due = due_tasks(&*db.read()?, kind, now_ms)?;
        for (task_id, instance_id) in due {
            match fire(db, kind, &task_id, &instance_id, now_ms) {
                Ok(true) => fired += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(error = %error, "task deadline failed and will be tried again");
                    db.write()?.execute(
                        "UPDATE bpmn_task_work SET retry_at_ms=?1 WHERE user_task_id=?2",
                        params![now_ms + RETRY_AFTER_MS, task_id],
                    )?;
                }
            }
        }
    }
    Ok(fired)
}

fn due_tasks(conn: &Connection, kind: Kind, now_ms: i64) -> Result<Vec<(String, String)>> {
    let (at, done) = kind.columns();
    let mut statement = conn.prepare_cached(&format!(
        "SELECT w.user_task_id,t.instance_id FROM bpmn_task_work w \
         JOIN bpmn_user_tasks t ON t.user_task_id=w.user_task_id \
         WHERE w.closed_at_ms IS NULL AND w.{done} IS NULL AND w.{at}<=?1 AND w.retry_at_ms<=?1 \
         ORDER BY w.{at} LIMIT {PASS_SIZE}"
    ))?;
    let rows = statement
        .query_map([now_ms], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn fire(
    db: &DbPool,
    kind: Kind,
    task_id: &str,
    instance_id: &str,
    now_ms: i64,
) -> Result<bool> {
    let (_, done) = kind.columns();
    let mut conn = db.write()?;
    let tx = conn.transaction()?;
    // The task may have been closed, or the deadline fired, since it was read.
    let claimed = tx.execute(
        &format!(
            "UPDATE bpmn_task_work SET {done}=?1 WHERE user_task_id=?2 AND {done} IS NULL AND closed_at_ms IS NULL"
        ),
        params![now_ms, task_id],
    )?;
    if claimed == 0 {
        return Ok(false);
    }
    let context = repository::task_context_on(&tx, instance_id, task_id)?
        .context("a task with people has no people settings in its pinned model")?;
    match kind {
        Kind::Remind => {
            store::remind_on(&tx, &context, now_ms)?;
        }
        Kind::Escalate => {
            let to = context
                .work
                .due
                .as_ref()
                .map_or(ProcessTaskEscalateTo::default(), |due| due.escalate_to);
            let org = OrgDay::today(&tx, &context.org_id)?;
            store::escalate_on(&tx, &context, &org, to, now_ms)?;
        }
    }
    crate::processes::app_forms::people_changed_on(&tx, instance_id)?;
    tx.commit()?;
    Ok(true)
}
