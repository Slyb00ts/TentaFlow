// ============ File: human_tasks/commands.rs - taking, giving back and assigning a task, and the reads of the people layer ============

use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tentaflow_protocol::processes::{
    ProcessPayload, ProcessTaskListScope, ProcessTaskRow, ProcessUserTask,
};

use super::preview::{self, Question};
use super::refusal::TaskRefusal;
use super::resolve::{members_on, OrgDay};
use super::store::{self, TaskContext};
use super::{list, Reader};
use crate::db::DbPool;
use crate::processes::repository::{self, CommandStamp, ProcessActor};

/// What a repeated command answers with: the task as it is now.
#[derive(Serialize, Deserialize)]
struct StoredTask {
    user_task_id: String,
}

fn change(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    instance_id: &str,
    user_task_id: &str,
    at_ms: i64,
    run: impl FnOnce(&Connection, &TaskContext, &OrgDay, bool) -> Result<()>,
) -> Result<ProcessUserTask> {
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    repository::require_actor(&tx, actor)?;
    // Whoever gave the task back or handed it to somebody else no longer reads
    // it, and still gets the answer to their own command.
    let answer = |conn: &Connection| {
        repository::user_task_for_on(conn, actor, instance_id, user_task_id, Some(Reader::Queue))
    };
    if repository::command_replay::<StoredTask>(&tx, actor, stamp)?.is_some() {
        return answer(&tx);
    }
    repository::user_task_for_on(&tx, actor, instance_id, user_task_id, None)?;
    let context = repository::task_context_on(&tx, instance_id, user_task_id)?
        .ok_or(TaskRefusal::invalid("task_without_people"))?;
    let org = OrgDay::today(&tx, &actor.org_id)?;
    let minds_queue = repository::minds_task_queue_on(&tx, actor, &context.owner)?;
    run(&tx, &context, &org, minds_queue)?;
    crate::processes::app_forms::people_changed_on(&tx, instance_id)?;
    let task = answer(&tx)?;
    let stored = StoredTask { user_task_id: user_task_id.to_string() };
    repository::store_command(&tx, actor, stamp, &stored, at_ms)?;
    tx.commit()?;
    Ok(task)
}

pub fn take(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    instance_id: &str,
    user_task_id: &str,
    at_ms: i64,
) -> Result<ProcessUserTask> {
    change(pool, actor, stamp, instance_id, user_task_id, at_ms, |conn, context, org, _| {
        store::take_on(conn, context, org, &actor.user_id, at_ms)
    })
}

pub fn release(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    instance_id: &str,
    user_task_id: &str,
    at_ms: i64,
) -> Result<ProcessUserTask> {
    change(pool, actor, stamp, instance_id, user_task_id, at_ms, |conn, context, org, _| {
        store::release_on(conn, context, org, &actor.user_id, at_ms)
    })
}

pub fn assign(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    instance_id: &str,
    user_task_id: &str,
    target: &str,
    at_ms: i64,
) -> Result<ProcessUserTask> {
    change(pool, actor, stamp, instance_id, user_task_id, at_ms, |conn, context, _, minds_queue| {
        let members = members_on(conn, &actor.org_id)?;
        store::assign_on(conn, context, minds_queue, &members, &actor.user_id, target, at_ms)
    })
}

pub fn list_tasks(
    pool: &DbPool,
    actor: &ProcessActor,
    scope: ProcessTaskListScope,
    offset: u32,
    limit: u32,
    now_ms: i64,
) -> Result<(Vec<ProcessTaskRow>, u32, bool)> {
    repository::page(offset, limit)?;
    repository::read_snapshot(pool, |conn| {
        repository::require_actor(conn, actor)?;
        let is_admin = repository::actor_administers_on(conn, actor)?;
        let (tasks, total) = list::tasks_on(conn, actor, scope, is_admin, offset, limit, now_ms)?;
        Ok((tasks, total, offset.saturating_add(limit) < total))
    })
}

pub fn people_options(pool: &DbPool, actor: &ProcessActor) -> Result<ProcessPayload> {
    repository::read_snapshot(pool, |conn| {
        repository::require_actor(conn, actor)?;
        preview::options_on(conn, &actor.org_id)
    })
}

/// Answers `TaskPeoplePreviewRequest`; any other payload is a caller's bug.
pub fn preview_people(
    pool: &DbPool,
    actor: &ProcessActor,
    request: &ProcessPayload,
    now_ms: i64,
) -> Result<ProcessPayload> {
    let ProcessPayload::TaskPeoplePreviewRequest {
        work,
        fields,
        variables,
        starter_user_id,
        away_user_ids,
        calendar,
        timezone,
    } = request
    else {
        anyhow::bail!("not a people preview request");
    };
    let question = Question {
        work,
        fields,
        variables,
        starter_user_id: starter_user_id.as_deref(),
        away_user_ids,
        calendar: calendar.as_ref(),
        timezone: timezone.as_deref(),
    };
    repository::read_snapshot(pool, |conn| {
        repository::require_actor(conn, actor)?;
        preview::preview_on(conn, actor, &question, now_ms)
    })
}
