// ============ File: human_tasks/notices.rs - notices about a person's tasks, pushed as private live events ============

use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::json;
use tentaflow_protocol::SystemEventPayload;

use super::store::UNASSIGNED_SQL;
use crate::db::DbPool;
use crate::processes::notices::{
    is_private_simulation, live_page, push_grouped, reads_in_default_org, short_name,
    DefaultOrgs, NoticeThrottle, PASS_SIZE, STALE_AFTER_MS,
};
use crate::processes::repository::{self, ProcessActor};

/// `UserNotification.kind` of a notice about a task. The dashboard builds the
/// sentence from the code in the link.
pub const TASK_NOTICE_KIND: &str = "process_task";

struct Notice {
    notice_id: i64,
    user_id: String,
    code: String,
    queued_at_ms: i64,
    org_id: String,
    instance_id: String,
    user_task_id: String,
    node_id: String,
    task_name: String,
    process_name: String,
    owner: String,
    due_at_ms: Option<i64>,
    /// Still about something: the person has a part in the open task or, for a
    /// notice to the queue, the task still needs a hand.
    current: bool,
}

/// Pushes queued notices to the people who are connected, by the same rules as
/// incident notices (`processes::notices`): a notice waits until its person
/// connects, is dropped after a week or when it is no longer true, and is sent
/// before it is settled, so a crash repeats it under the same id. It carries
/// the names of the task and the process, never a value of the case.
pub fn deliver_pending(
    db: &DbPool,
    now_ms: i64,
    live_users: &[String],
    throttle: &mut NoticeThrottle,
    publish: &dyn Fn(SystemEventPayload),
) -> Result<usize> {
    if live_users.is_empty() {
        return Ok(0);
    }
    let pending = {
        let conn = db.read()?;
        let waiting: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bpmn_task_notices WHERE notified_at_ms IS NULL)",
            [],
            |row| row.get(0),
        )?;
        if !waiting || is_private_simulation(&conn)? {
            return Ok(0);
        }
        pending(&conn, live_users, now_ms)?
    };
    let mut orgs = DefaultOrgs::default();
    let mut settled = Vec::with_capacity(pending.len());
    let mut deliverable = Vec::new();
    for notice in &pending {
        let deliver = notice.current
            && now_ms - notice.queued_at_ms <= STALE_AFTER_MS
            && reads_in_default_org(db, &mut orgs, &notice.user_id, &notice.org_id, |conn| {
                let actor = ProcessActor {
                    org_id: notice.org_id.clone(),
                    user_id: notice.user_id.clone(),
                };
                Ok(repository::actor_active_on(conn, &actor)?
                    && (!about_queue(&notice.code)
                        || repository::minds_task_queue_on(conn, &actor, &notice.owner)?))
            });
        if deliver {
            deliverable.push((notice.user_id.as_str(), notice.org_id.as_str(), notice));
        }
        settled.push((notice.notice_id, deliver));
    }
    let pushed = push_grouped(&deliverable, now_ms, throttle, publish, event, summary_event);

    let mut conn = db.write()?;
    let tx = conn.transaction()?;
    for (notice_id, deliver) in settled {
        tx.execute(
            "UPDATE bpmn_task_notices SET notified_at_ms=?1,suppressed=?2 WHERE notice_id=?3",
            params![now_ms, i64::from(!deliver), notice_id],
        )?;
    }
    tx.commit()?;
    Ok(pushed)
}

/// Sent to whoever minds tasks without a performer, not to a performer.
fn about_queue(code: &str) -> bool {
    matches!(code, "unassigned" | "escalation_nobody")
}

fn pending(conn: &Connection, live_users: &[String], now_ms: i64) -> Result<Vec<Notice>> {
    let (marks, mut values) = live_page(live_users);
    values.push((now_ms - STALE_AFTER_MS).into());
    let mut statement = conn.prepare(&format!(
        "SELECT n.notice_id,n.user_id,n.code,n.queued_at_ms,i.org_id,i.instance_id,t.user_task_id,t.node_id,t.name,d.name,d.owner_user_id,w.due_at_ms,\
         w.closed_at_ms IS NULL AND CASE n.code \
         WHEN 'unassigned' THEN {UNASSIGNED_SQL} \
         WHEN 'escalation_nobody' THEN 1 \
         ELSE EXISTS(SELECT 1 FROM bpmn_task_people p WHERE p.user_task_id=n.user_task_id AND p.user_id=n.user_id \
         AND p.role<>'candidate' AND p.state IN ('offered','working')) END \
         FROM bpmn_task_notices n \
         JOIN bpmn_task_work w ON w.user_task_id=n.user_task_id \
         JOIN bpmn_user_tasks t ON t.user_task_id=n.user_task_id \
         JOIN bpmn_instances i ON i.instance_id=t.instance_id \
         JOIN bpmn_definitions d ON d.definition_id=i.definition_id \
         WHERE n.notified_at_ms IS NULL AND (n.user_id IN ({marks}) OR n.queued_at_ms<?) \
         ORDER BY n.queued_at_ms,n.notice_id LIMIT {PASS_SIZE}"
    ))?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(values), |row| {
            Ok(Notice {
                notice_id: row.get(0)?,
                user_id: row.get(1)?,
                code: row.get(2)?,
                queued_at_ms: row.get(3)?,
                org_id: row.get(4)?,
                instance_id: row.get(5)?,
                user_task_id: row.get(6)?,
                node_id: row.get(7)?,
                task_name: row.get(8)?,
                process_name: row.get(9)?,
                owner: row.get(10)?,
                due_at_ms: row.get(11)?,
                current: row.get(12)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn event(notice: &Notice) -> SystemEventPayload {
    let task_name = short_name(&notice.task_name);
    SystemEventPayload::UserNotification {
        user_id: notice.user_id.clone(),
        notification_id: format!("process-task:{}:{}", notice.user_task_id, notice.notice_id),
        project_id: String::new(),
        kind: TASK_NOTICE_KIND.to_string(),
        title: task_name.clone(),
        body: notice.code.clone(),
        link_json: json!({
            "instanceId": notice.instance_id,
            "userTaskId": notice.user_task_id,
            "orgId": notice.org_id,
            "nodeId": notice.node_id,
            "code": notice.code,
            "taskName": task_name,
            "processName": short_name(&notice.process_name),
            "dueAtMs": notice.due_at_ms,
        })
        .to_string(),
    }
}

fn summary_event(user_id: &str, org_id: &str, notices: &[&Notice]) -> SystemEventPayload {
    SystemEventPayload::UserNotification {
        user_id: user_id.to_string(),
        notification_id: format!("process-task-batch:{}:{}", notices[0].notice_id, user_id),
        project_id: String::new(),
        kind: TASK_NOTICE_KIND.to_string(),
        title: String::new(),
        body: String::new(),
        link_json: json!({ "summary": true, "count": notices.len(), "orgId": org_id }).to_string(),
    }
}
