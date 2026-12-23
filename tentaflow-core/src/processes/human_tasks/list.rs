// ============ File: human_tasks/list.rs - one person's open tasks and the queue of tasks without a performer ============

use anyhow::Result;
use rusqlite::{params, Connection};
use tentaflow_protocol::processes::{ProcessRecordRef, ProcessTaskListScope, ProcessTaskRow};

use super::store::UNASSIGNED_SQL;
use crate::processes::repository::{task_kind_from_text, ProcessActor};

/// Open tasks, the nearest deadline first. `Mine` also holds the tasks the
/// engine gave the person directly; `Unassigned` holds the processes they own
/// and, for an administrator, those of the whole organization.
pub(crate) fn tasks_on(
    conn: &Connection,
    actor: &ProcessActor,
    scope: ProcessTaskListScope,
    is_admin: bool,
    offset: u32,
    limit: u32,
    now_ms: i64,
) -> Result<(Vec<ProcessTaskRow>, u32)> {
    let condition = match scope {
        ProcessTaskListScope::Mine => "?3=?3 AND ((w.user_task_id IS NULL AND t.assignee_user_id=?2) OR EXISTS(\
             SELECT 1 FROM bpmn_task_people p WHERE p.user_task_id=t.user_task_id AND p.user_id=?2 \
             AND p.role<>'candidate' AND p.state IN ('offered','working')))"
            .to_string(),
        ProcessTaskListScope::Unassigned => {
            format!("(?3 OR d.owner_user_id=?2) AND w.user_task_id IS NOT NULL AND {UNASSIGNED_SQL}")
        }
    };
    let from = format!(
        "FROM bpmn_user_tasks t JOIN bpmn_instances i ON i.instance_id=t.instance_id \
         JOIN bpmn_definitions d ON d.definition_id=i.definition_id \
         LEFT JOIN bpmn_task_work w ON w.user_task_id=t.user_task_id \
         LEFT JOIN app_form_records r ON r.instance_id=t.instance_id \
         WHERE t.status='open' AND i.org_id=?1 AND i.status NOT IN ('completed','cancelled','error') AND {condition}"
    );
    let total = conn.query_row(
        &format!("SELECT COUNT(*) {from}"),
        params![actor.org_id, actor.user_id, is_admin],
        |row| row.get(0),
    )?;
    let name = |column: &str| {
        format!("(SELECT COALESCE(NULLIF(u.display_name,''),u.username) FROM user_accounts u WHERE u.id={column})")
    };
    let mut statement = conn.prepare(&format!(
        "SELECT t.instance_id,i.revision,t.user_task_id,t.node_id,t.name,t.kind,i.definition_id,d.name,\
         COALESCE({},i.initiator_user_id),t.created_at_ms,w.due_at_ms,\
         CASE WHEN w.user_task_id IS NULL THEN 0 ELSE {UNASSIGNED_SQL} END,\
         (SELECT COALESCE({},p.user_id) FROM bpmn_task_people p WHERE p.user_task_id=t.user_task_id \
          AND p.role='performer' AND p.state='working' ORDER BY p.ord LIMIT 1),w.user_task_id IS NOT NULL,\
         r.addon_id,r.form_id,r.record_id,r.title,\
         (SELECT COUNT(*)>1 AND SUM(p.state='working')=0 FROM bpmn_task_people p \
          WHERE p.user_task_id=t.user_task_id AND p.role='performer' AND p.state IN ('offered','working')) \
         {from} ORDER BY w.due_at_ms IS NULL,w.due_at_ms,t.created_at_ms,t.user_task_id LIMIT ?4 OFFSET ?5",
        name("i.initiator_user_id"),
        name("p.user_id"),
    ))?;
    let mut rows =
        statement.query(params![actor.org_id, actor.user_id, is_admin, limit, offset])?;
    let mut tasks = Vec::new();
    while let Some(row) = rows.next()? {
        let due_at_ms: Option<i64> = row.get(10)?;
        tasks.push(ProcessTaskRow {
            instance_id: row.get(0)?,
            instance_revision: u64::try_from(row.get::<_, i64>(1)?)?,
            user_task_id: row.get(2)?,
            node_id: row.get(3)?,
            name: row.get(4)?,
            kind: task_kind_from_text(&row.get::<_, String>(5)?)?,
            definition_id: row.get(6)?,
            definition_name: row.get(7)?,
            starter_name: row.get(8)?,
            created_at_ms: row.get(9)?,
            due_at_ms,
            overdue: due_at_ms.is_some_and(|due| due < now_ms),
            unassigned: row.get(11)?,
            taken_by: row.get(12)?,
            up_for_grabs: row.get::<_, Option<bool>>(18)?.unwrap_or(false),
            has_form: row.get(13)?,
            record: match row.get::<_, Option<String>>(16)? {
                Some(record_id) => Some(ProcessRecordRef {
                    addon_id: row.get(14)?,
                    form_id: row.get(15)?,
                    record_id,
                }),
                None => None,
            },
            record_title: row.get(17)?,
        });
    }
    Ok((tasks, total))
}
