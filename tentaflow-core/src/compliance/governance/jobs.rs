// ============ File: jobs.rs - Immutable per-attempt inputs, accountable privacy changes and consistent task search. ============

mod execution;
mod marks;
mod purposes;
pub(super) use execution::{apply, apply_privacy, training_outcome, Change, PrivacyChange};
pub(crate) use execution::{recover, resolve_org, Attempt, Behalf, Evidence, Lineage, Trace};
pub(super) use marks::{follow_version, raised};

use super::{
    now, page, records, replication, required, revision, validate, Actor, Error, RegisterKind,
    Result,
};
use crate::bus::evidence;
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, Connection, Transaction};
use std::collections::HashMap;
use tentaflow_protocol::compliance::{
    DataDifference, DataFilter, DataResult, DataRevision, InputLabel, MessagesRead, RunSources,
    TaskAttempt, TaskInput, TaskPerformer, TaskPrivacy, TaskRow, TaskSubject,
};

fn timestamp(value: &str) -> Result<String> {
    if value.is_empty() {
        return Ok(String::new());
    }
    Ok(DateTime::parse_from_rfc3339(value)
        .map_err(|_| Error::Invalid("time range"))?
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Micros, true))
}

/// The account a task `j` ran for, as the filter knows it. What the system does by itself in one
/// channel is one account: every camera, meeting or process step acts under an identifier of its
/// own, which names nothing to a reader. The workers that classify stored files have fixed ones,
/// so each is told from the other work of its channel. The dashboard names them (`classifiers`).
const ACCOUNT: &str = "CASE WHEN j.actor_kind<>'system'
      OR j.actor_id IN ('catalog.project_files','catalog.ml_studio','catalog.s3_objects')
    THEN j.actor_id ELSE 'system/'||j.origin END";

/// Whose that account is. A task made with the key of a person is recorded under the person, so
/// they stay one `user` whatever the latest task came with; `api_key` is a key nobody stands
/// behind. A deleted person is known by what remains: a task of their own, or one whose call names
/// a key other than the account. The cross join makes SQLite walk the tasks of the account, newest
/// first, where the first one mostly decides; otherwise it reads every attempt of the organization.
const ACCOUNT_KIND: &str = "CASE WHEN j.actor_kind<>'api_key' THEN j.actor_kind
    WHEN EXISTS (SELECT 1 FROM user_accounts u WHERE u.id=j.actor_id) THEN 'user'
    WHEN (SELECT p.actor_kind='user' OR c.performer_id<>p.actor_id FROM ml_jobs p
            CROSS JOIN ml_job_attempts c ON c.org_id=p.org_id AND c.task_id=p.task_id
          WHERE p.org_id=j.org_id AND p.actor_id=j.actor_id
            AND (p.actor_kind='user' OR c.performer_kind='api_key')
          ORDER BY p.started_at DESC LIMIT 1) THEN 'user'
    ELSE 'api_key' END";

// A single joined attempt must satisfy every dimension, even when a retry changed the input.
// The row of role `run` holds the input and the outcome of a task that leads calls of several
// models. It calls none itself, so it finds its task by its data and never counts as a call.
const FILTER: &str = "
  FROM ml_jobs j LEFT JOIN ml_job_attempts a ON a.org_id=j.org_id AND a.task_id=j.task_id
  WHERE j.org_id=?1 AND (?2='' OR j.started_at>=?2) AND (?3='' OR j.started_at<?3)
    AND (?5='' OR a.model_id=?5) AND (?6='' OR a.model_version=?6)
    AND ((?5='' AND ?6='') OR a.model_role<>'run')
    AND ((?7='' AND ?14='') OR EXISTS (SELECT 1 FROM ml_job_inputs i WHERE i.org_id=a.org_id
          AND i.task_id=a.task_id AND i.attempt_id=a.attempt_id AND (?7='' OR i.asset_id=?7) AND (?14='' OR i.version_id=?14)))
    AND (?8='' OR j.personal=?8) AND (?9='' OR j.status=?9)
    AND (?10=0 OR (j.personal='yes' AND (j.purpose='' OR (j.activity_id IS NULL AND j.external_ref IS NULL))))
    AND (?11='' OR j.origin=?11)
    AND (?12='' OR instr(lower(j.task_id),lower(?12)) OR instr(lower(j.actor_name),lower(?12))
        OR instr(lower(j.operation),lower(?12)) OR instr(lower(a.model_id),lower(?12))
        OR instr(lower(a.model_version),lower(?12)) OR j.run_id=?12 OR j.conversation_id=?12
        OR j.question_id=?12)
    AND (?13='' OR j.task_id=?13)";

fn json_column<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<T> {
    serde_json::from_str(&row.get::<_, String>(index)?).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(err))
    })
}

pub(super) struct MatchedTask {
    pub row: TaskRow,
    pub attempts: std::collections::HashSet<String>,
}

pub(super) fn query(
    conn: &Connection,
    actor: &Actor,
    filter: &DataFilter,
    task_id: &str,
) -> Result<(Vec<MatchedTask>, u64)> {
    actor.require("compliance.jobs.read")?;
    let (limit, offset) = page(filter)?;
    let from = timestamp(&filter.from)?;
    let until = timestamp(&filter.until)?;
    if !until.is_empty() && from >= until {
        return Err(Error::Invalid("time range"));
    }
    let args = params![
        actor.org,
        from,
        until,
        filter.actor_id,
        filter.model_id,
        filter.model_version,
        filter.asset_id,
        filter.personal,
        filter.status,
        filter.missing,
        filter.kind,
        filter.query,
        task_id,
        filter.version_id
    ];
    let matching = format!("{FILTER} AND (?4='' OR {ACCOUNT}=?4)");
    let total = conn.query_row(
        &format!("SELECT count(DISTINCT j.task_id) {matching}"),
        args,
        |r| r.get::<_, i64>(0),
    )? as u64;
    let mut stmt=conn.prepare(&format!("SELECT j.task_id,j.parent_task_id,j.conversation_id,j.question_id,j.run_id,
          j.origin,j.operation,j.actor_kind,j.actor_id,j.actor_name,j.node_id,j.started_at,j.finished_at,j.status,
          j.personal,j.purpose,j.activity_id,j.external_ref,j.personal_source,j.revision,
          (SELECT json_array(count(*),count(DISTINCT CASE WHEN b.model_role<>'privacy' THEN b.operation_id END),
                             count(DISTINCT CASE WHEN b.model_role='privacy' THEN b.operation_id END))
             FROM ml_job_attempts b WHERE b.org_id=j.org_id AND b.task_id=j.task_id AND b.model_role<>'run'),
          count(a.attempt_id) FILTER(WHERE a.model_role<>'run'),
          COALESCE(group_concat(a.attempt_id,'|') FILTER(WHERE a.model_role<>'run'),''),
          json_group_array(DISTINCT json_array(a.model_id,a.model_version,a.model_role)) FILTER(WHERE a.model_role<>'run'),j.purpose_revision,
          coalesce(j.execution_id<>j.question_id,0),{ACCOUNT_KIND}
          {matching} GROUP BY j.org_id,j.task_id ORDER BY j.started_at DESC,j.task_id DESC LIMIT {limit} OFFSET {offset}"))?;
    let rows = stmt
        .query_map(args, |r| {
            let (attempts, calls, checks): (u32, u32, u32) = json_column(r, 20)?;
            Ok(MatchedTask {
                attempts: r
                    .get::<_, String>(22)?
                    .split('|')
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect(),
                row: TaskRow {
                    task_id: r.get(0)?,
                    parent_task_id: r.get(1)?,
                    conversation_id: r.get(2)?,
                    question_id: r.get(3)?,
                    repeat: r.get(25)?,
                    run_id: r.get(4)?,
                    origin: r.get(5)?,
                    operation: r.get(6)?,
                    actor_kind: r.get(7)?,
                    actor_id: r.get(8)?,
                    actor_name: r.get(9)?,
                    account_kind: r.get(26)?,
                    node_id: r.get(10)?,
                    started_at: r.get(11)?,
                    finished_at: r.get(12)?,
                    status: r.get(13)?,
                    privacy: TaskPrivacy {
                        personal: r.get(14)?,
                        purpose: r.get(15)?,
                        activity_id: r.get(16)?,
                        external_ref: r.get(17)?,
                    },
                    personal_source: r.get(18)?,
                    purpose_revision: r.get(24)?,
                    revision: r.get(19)?,
                    attempts,
                    matching: r.get(21)?,
                    calls,
                    checks,
                    retries: attempts - calls - checks,
                    models: json_column(r, 23)?,
                    writable_here: r.get::<_, String>(10)? == actor.node,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok((rows, total))
}

/// Every call of a model beside the operation it belongs to.
const CALLS: &str = "ml_job_attempts j JOIN ml_job_operations o
    ON o.org_id=j.org_id AND o.task_id=j.task_id AND o.operation_id=j.operation_id AND j.model_role<>'run'";

pub(super) fn choices(
    conn: &Connection,
    actor: &Actor,
    field: &str,
    query: &str,
) -> Result<DataResult> {
    actor.require("compliance.jobs.read")?;
    validate(query, 512, "search")?;
    let (source, key, title, kind, moment) = match field {
        "actor" => (
            "ml_jobs j",
            ACCOUNT,
            "CASE j.actor_kind WHEN 'system' THEN j.origin ELSE j.actor_name END",
            ACCOUNT_KIND,
            "max(j.started_at)",
        ),
        "asset" => {
            actor.require("compliance.catalog.read")?;
            (
                "ml_job_inputs j JOIN data_assets d ON d.org_id=j.org_id AND d.asset_id=j.asset_id",
                "j.asset_id",
                "d.name",
                "d.kind",
                "d.created_at",
            )
        }
        // The base of a training is recorded by a short word that says little without its use.
        "model" => (CALLS, "j.model_id", "j.model_id", "min(o.kind)", "''"),
        "version" => (
            CALLS,
            "j.model_version",
            "j.model_id",
            "min(o.kind)",
            "min(j.started_at)",
        ),
        "origin" => ("ml_jobs j", "j.origin", "j.origin", "''", "''"),
        _ => return Err(Error::Invalid("filter")),
    };
    // Two models may declare one version, so a version is listed with its model.
    // An account renamed since is one entry; SQLite takes its name from the row
    // of the latest task. What the reader's language adds to the name of an account
    // that is no person's, or of data handed straight to a model, only the browser can
    // compare with the query. Those are offered whatever was asked for, behind what
    // the query found, so that they never push that out of the answer.
    let group = if field == "version" { "1,2" } else { "1" };
    let worded = match field {
        "actor" => "j.actor_kind<>'user'",
        "asset" => r"d.kind='chat_file' OR d.kind LIKE 'direct\_%' ESCAPE '\'",
        _ => "0",
    };
    let found = format!("(instr(lower({key}),lower(?2)) OR instr(lower({title}),lower(?2)))");
    let mut statement = conn.prepare(&format!(
        "SELECT {key},{title},{kind},{moment} FROM {source} WHERE j.org_id=?1 AND {key}<>''
           AND ({found} OR {worded})
         GROUP BY {group} ORDER BY {found} DESC,2,4 DESC,1 LIMIT 100"
    ))?;
    let options = statement
        .query_map(params![actor.org, query], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(DataResult::Choices { options })
}

pub(super) fn labels(conn: &Connection, actor: &Actor, runs: &[String]) -> Result<DataResult> {
    actor.require("compliance.jobs.read")?;
    actor.require("compliance.catalog.read")?;
    if runs.len() > 100 || runs.iter().any(|id| id.is_empty() || id.len() > 256) {
        return Err(Error::Invalid("event runs"));
    }
    // A branch can contain many thousands of passages. Only the compact label
    // is needed here, and all versioned inputs remain available on expansion.
    let mut statement = conn.prepare(
        "WITH assets AS (
             SELECT DISTINCT j.run_id, a.name, a.kind
             FROM ml_jobs j
             JOIN ml_job_inputs i ON i.org_id=j.org_id AND i.task_id=j.task_id
             JOIN data_assets a ON a.org_id=i.org_id AND a.asset_id=i.asset_id
             WHERE j.org_id=?1 AND j.run_id IN (SELECT value FROM json_each(?2))
         ), ranked AS (
             SELECT run_id,name,kind,ROW_NUMBER() OVER (PARTITION BY run_id ORDER BY name,kind) AS pos,
                    COUNT(*) OVER (PARTITION BY run_id) AS total FROM assets
         )
         SELECT run_id,name,kind,total FROM ranked WHERE pos<=3 ORDER BY run_id,pos",
    )?;
    let mut found: Vec<RunSources> = vec![];
    let mut rows = statement.query(params![actor.org, serde_json::to_string(runs)?])?;
    while let Some(row) = rows.next()? {
        let run_id: String = row.get(0)?;
        let asset = (row.get(1)?, row.get(2)?);
        match found.last_mut().filter(|run| run.run_id == run_id) {
            Some(run) => run.assets.push(asset),
            None => found.push(RunSources {
                run_id,
                assets: vec![asset],
                total: row.get(3)?,
                messages: None,
            }),
        }
    }
    let topics: Vec<_> = found
        .iter()
        .filter(|run| run.total == 1 && run.assets[0].1 == evidence::KIND)
        .map(|run| &*run.run_id)
        .collect();
    let mut read = messages(conn, actor.org, "j.run_id", &topics)?;
    for run in &mut found {
        run.messages = read.remove(&run.run_id);
    }
    Ok(DataResult::Sources { runs: found })
}

/// The messages given to each of these runs or tasks, known by `key`, that worked on one topic. A
/// retry is given the same ones again; where two readings differ, neither tells of the whole.
fn messages(
    conn: &Connection,
    org: &str,
    key: &str,
    ids: &[&str],
) -> Result<HashMap<String, MessagesRead>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut statement = conn.prepare(&format!(
        "SELECT {key},min(i.selection) FROM ml_jobs j
         JOIN ml_job_inputs i ON i.org_id=j.org_id AND i.task_id=j.task_id
         WHERE j.org_id=?1 AND {key} IN (SELECT value FROM json_each(?2))
         GROUP BY {key} HAVING count(DISTINCT i.asset_id)=1 AND count(DISTINCT i.selection)=1"
    ))?;
    let read = statement
        .query_map(params![org, serde_json::to_string(ids)?], |row| {
            Ok((row.get(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(read
        .into_iter()
        .filter_map(|(id, selection)| Some((id, evidence::messages(&selection)?)))
        .collect())
}

/// When the organization first used each model version. Most versions are a
/// digest, which tells a reader nothing; the day it came into use does.
fn first_use(
    conn: &Connection,
    org: &str,
    rows: &[TaskRow],
) -> Result<Vec<(String, String, String)>> {
    let models: std::collections::BTreeSet<_> = rows
        .iter()
        .flat_map(|row| &row.models)
        .map(|(model, version, _)| (model, version))
        .collect();
    let mut stmt = conn.prepare(
        "SELECT min(started_at) FROM ml_job_attempts
         WHERE org_id=?1 AND model_version=?2 AND model_id=?3",
    )?;
    let mut found = vec![];
    for (model, version) in models {
        let at = stmt.query_row(params![org, version, model], |r| r.get(0))?;
        found.push((model.clone(), version.clone(), at));
    }
    Ok(found)
}

/// Tasks of one kind follow each other within a second; the data set each of
/// them worked on is what tells them apart in the list.
fn subjects(conn: &Connection, actor: &Actor, rows: &[TaskRow]) -> Result<Vec<TaskSubject>> {
    if !actor.has("compliance.catalog.read") {
        return Ok(vec![]);
    }
    let tasks: Vec<_> = rows.iter().map(|row| &row.task_id).collect();
    // The id decides between assets of one name, so that each reading names the same one.
    let mut stmt = conn.prepare(
        "SELECT task_id,asset_id,name,kind,total FROM (
             SELECT *,row_number() OVER (PARTITION BY task_id ORDER BY name,asset_id) AS position,
                    count(*) OVER (PARTITION BY task_id) AS total FROM (
                 SELECT DISTINCT i.task_id,a.asset_id,a.name,a.kind FROM ml_job_inputs i
                 JOIN data_assets a ON a.org_id=i.org_id AND a.asset_id=i.asset_id
                 WHERE i.org_id=?1 AND i.task_id IN (SELECT value FROM json_each(?2))))
         WHERE position=1",
    )?;
    let mut found = stmt
        .query_map(params![actor.org, serde_json::to_string(&tasks)?], |r| {
            Ok(TaskSubject {
                task_id: r.get(0)?,
                asset_id: r.get(1)?,
                name: r.get(2)?,
                kind: r.get(3)?,
                assets: r.get(4)?,
                messages: None,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let topics: Vec<_> = found
        .iter()
        .filter(|subject| subject.assets == 1 && subject.kind == evidence::KIND)
        .map(|subject| &*subject.task_id)
        .collect();
    let mut read = messages(conn, actor.org, "j.task_id", &topics)?;
    for subject in &mut found {
        subject.messages = read.remove(&subject.task_id);
    }
    Ok(found)
}

pub(super) fn list(conn: &Connection, actor: &Actor, filter: &DataFilter) -> Result<DataResult> {
    let (rows, total) = query(conn, actor, filter, "")?;
    let rows: Vec<_> = rows.into_iter().map(|m| m.row).collect();
    Ok(DataResult::Tasks {
        versions: first_use(conn, actor.org, &rows)?,
        subjects: subjects(conn, actor, &rows)?,
        rows,
        incomplete: replication::incomplete(conn, actor.org)?,
        total,
    })
}

fn one(conn: &Connection, actor: &Actor, task_id: &str) -> Result<TaskRow> {
    required(task_id, 256, "task id")?;
    query(conn, actor, &DataFilter::default(), task_id)?
        .0
        .pop()
        .map(|m| m.row)
        .ok_or(Error::Missing)
}

/// The calls of models a task made.
pub(super) fn attempts(
    conn: &Connection,
    actor: &Actor,
    task_id: &str,
    offset: u32,
    limit: u32,
) -> Result<Vec<TaskAttempt>> {
    recorded(conn, actor, task_id, "a.model_role<>'run'", offset, limit)
}

/// The run that led them, where the task has one of its own.
pub(super) fn run(conn: &Connection, actor: &Actor, task_id: &str) -> Result<Option<TaskAttempt>> {
    Ok(recorded(conn, actor, task_id, "a.model_role='run'", 0, 1)?.pop())
}

/// The one reading of recorded calls, for the card of a task and for its file alike, so what a
/// reader may learn of an input is decided here for both.
fn recorded(
    conn: &Connection,
    actor: &Actor,
    task_id: &str,
    role: &str,
    offset: u32,
    limit: u32,
) -> Result<Vec<TaskAttempt>> {
    let mut stmt=conn.prepare(&format!(
        "SELECT a.operation_id,o.parent_operation_id,o.kind,a.attempt_id,a.node_id,a.model_id,a.model_version,
          a.version_source,a.model_role,a.status,a.started_at,a.finished_at,a.input_count,o.step_id,
          a.performer_kind,a.performer_id,a.performer_name
         FROM ml_job_attempts a JOIN ml_job_operations o ON o.org_id=a.org_id AND o.task_id=a.task_id AND o.operation_id=a.operation_id
         WHERE a.org_id=?1 AND a.task_id=?2 AND {role} ORDER BY a.started_at,a.attempt_id LIMIT ?3 OFFSET ?4"))?;
    let mut inputs = conn.prepare(
        "SELECT asset_id,version_id,assessment_id,selection FROM ml_job_inputs
         WHERE org_id=?1 AND task_id=?2 AND attempt_id=?3 ORDER BY ordinal",
    )?;
    let catalogue = actor.has("compliance.catalog.read");
    let told = |selection: String| match evidence::closed(&selection) {
        Some(closed) if !catalogue => closed,
        _ => selection,
    };
    let mut cursor = stmt.query(params![actor.org, task_id, limit, offset])?;
    let mut result = vec![];
    while let Some(r) = cursor.next()? {
        let attempt_id: String = r.get(3)?;
        let rows: Vec<_> = inputs
            .query_map(params![actor.org, task_id, attempt_id], |i| {
                Ok(TaskInput {
                    asset_id: i.get(0)?,
                    version_id: i.get(1)?,
                    assessment_id: i.get(2)?,
                    selection: told(i.get(3)?),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        if rows.len() as i64 != r.get::<_, i64>(12)? {
            return Err(Error::Unavailable);
        }
        result.push(TaskAttempt {
            operation_id: r.get(0)?,
            parent_operation_id: r.get(1)?,
            step_id: r.get(13)?,
            kind: r.get(2)?,
            attempt_id,
            node_id: r.get(4)?,
            model_id: r.get(5)?,
            model_version: r.get(6)?,
            version_source: r.get(7)?,
            model_role: r.get(8)?,
            status: r.get(9)?,
            started_at: r.get(10)?,
            finished_at: r.get(11)?,
            inputs: rows,
            performer: match r.get::<_, Option<String>>(14)? {
                Some(kind) => Some(TaskPerformer {
                    kind,
                    id: r.get(15)?,
                    name: r.get(16)?,
                }),
                None => None,
            },
        });
    }
    Ok(result)
}

pub(super) fn detail(
    conn: &Connection,
    actor: &Actor,
    task_id: &str,
    offset: u32,
) -> Result<DataResult> {
    let row = one(conn, actor, task_id)?;
    // The first page opens with the run, which `row` does not count among the calls.
    let mut attempts = attempts(conn, actor, task_id, offset, 40)?;
    if offset == 0 {
        attempts.splice(0..0, run(conn, actor, task_id)?);
    }
    let mut stmt=conn.prepare(
        "SELECT revision,actor_id,actor_name,changed_at,reason,before_json,after_json
         FROM ml_job_privacy_history WHERE org_id=?1 AND task_id=?2 ORDER BY revision DESC LIMIT 40 OFFSET ?3")?;
    let mut cursor = stmt.query(params![actor.org, task_id, offset])?;
    let mut history = vec![];
    while let Some(item) = cursor.next()? {
        history.push(revision(item, true)?);
    }
    // People's changes are numbered from 1. What raised the mark by itself has no number, no author
    // and no stored row: it is told from the evidence, without naming the data.
    if offset == 0 {
        if let Some((before, at)) = raised(conn, actor.org, &row)? {
            let place = history.partition_point(|change| change.changed_at > at);
            let change = DataDifference {
                field: "personal".into(),
                before,
                after: row.privacy.personal.clone(),
            };
            history.insert(
                place,
                DataRevision {
                    revision: 0,
                    actor_id: String::new(),
                    actor_name: String::new(),
                    changed_at: at,
                    reason: String::new(),
                    fields: vec![change],
                },
            );
        }
    }
    let total = u64::from(row.attempts).max(row.revision as u64);
    let mut activities: std::collections::BTreeSet<_> =
        row.privacy.activity_id.iter().cloned().collect();
    for change in history.iter().flat_map(|entry| &entry.fields) {
        if change.field == "activity_id" {
            activities.extend([change.before.clone(), change.after.clone()]);
        }
    }
    Ok(DataResult::Task {
        versions: first_use(conn, actor.org, std::slice::from_ref(&row))?,
        inputs: input_labels(conn, actor, &attempts)?,
        activities: super::activities(conn, actor, activities)?,
        row,
        attempts,
        history,
        total,
        run_opens: false,
    })
}

fn input_labels(
    conn: &Connection,
    actor: &Actor,
    attempts: &[TaskAttempt],
) -> Result<Vec<InputLabel>> {
    if !actor.has("compliance.catalog.read") {
        return Ok(vec![]);
    }
    let used: std::collections::BTreeSet<_> = attempts
        .iter()
        .flat_map(|attempt| &attempt.inputs)
        .map(|input| (&input.asset_id, &input.version_id))
        .collect();
    let mut stmt = conn.prepare(&format!(
        "SELECT a.name,a.kind,{},{} FROM data_versions v
         JOIN data_assets a ON a.org_id=v.org_id AND a.asset_id=v.asset_id
         WHERE v.org_id=?1 AND v.asset_id=?2 AND v.version_id=?3",
        super::catalog::VERSION_NUMBER,
        super::material::STATED
    ))?;
    let mut labels = vec![];
    for (asset_id, version_id) in used {
        labels.push(
            stmt.query_row(params![actor.org, asset_id, version_id], |r| {
                Ok(InputLabel {
                    asset_id: asset_id.clone(),
                    version_id: version_id.clone(),
                    name: r.get(0)?,
                    kind: r.get(1)?,
                    version_number: r.get(2)?,
                    extent: super::material::extent(&r.get::<_, String>(3)?),
                })
            })?,
        );
    }
    Ok(labels)
}

fn reference(v: Option<String>) -> Result<Option<String>> {
    v.map(|s| {
        required(&s, 384, "activity reference")?;
        Ok(s.trim().to_owned())
    })
    .transpose()
}

pub(super) fn edit(
    tx: &Transaction,
    actor: &Actor,
    task_id: &str,
    version: i64,
    shown: &TaskPrivacy,
    mut privacy: TaskPrivacy,
    reason: &str,
) -> Result<DataResult> {
    actor.require("compliance.jobs.write")?;
    let row = one(tx, actor, task_id)?;
    if row.node_id != actor.node {
        return Err(Error::WrongNode);
    }
    if row.revision != version || row.privacy != *shown || row.status == "running" {
        return Err(Error::Conflict);
    }
    if !matches!(privacy.personal.as_str(), "yes" | "no" | "unknown") {
        return Err(Error::Invalid("personal data"));
    }
    if row.privacy.personal == "yes" && privacy.personal != "yes" {
        actor.require("compliance.jobs.correct")?;
    }
    if row.privacy.personal != privacy.personal {
        required(reason, 2048, "reason")?;
    }
    validate(reason, 2048, "reason")?;
    validate(&privacy.purpose, 4096, "purpose")?;
    privacy.purpose = privacy.purpose.trim().to_string();
    privacy.activity_id = reference(privacy.activity_id)?;
    privacy.external_ref = reference(privacy.external_ref)?;
    if let Some(internal) = &privacy.activity_id {
        if privacy.external_ref.is_some() {
            return Err(Error::Invalid("ambiguous reference"));
        }
        if row.privacy.activity_id.as_ref() != Some(internal) {
            actor.register(RegisterKind::Activity, "read")?;
            if !records::ready(tx, actor.org, internal)? {
                return Err(Error::Invalid("activity entry"));
            }
        }
    }
    if privacy == row.privacy {
        return Err(Error::Invalid("unchanged task"));
    }
    let update = execution::PrivacyChange {
        task: task_id.to_owned(),
        node: actor.node.into(),
        at: now(),
        actor: actor.id.into(),
        name: actor.name.clone(),
        revision: version + 1,
        reason: reason.into(),
        before: row.privacy,
        after: privacy,
    };
    replication::write(
        tx,
        actor.org,
        Some(actor.id),
        replication::Change::Privacy(update),
    )?;
    Ok(DataResult::Saved {
        id: task_id.to_owned(),
        revision: version + 1,
    })
}
