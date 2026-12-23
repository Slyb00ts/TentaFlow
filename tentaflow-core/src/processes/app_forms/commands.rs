// ============ File: app_forms/commands.rs - what people do with a record: create, start, edit, comment, end and answer ============

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tentaflow_protocol::processes::{
    ProcessFieldKind, ProcessFormSpec, ProcessPayload, ProcessRecordRef, ProcessRecordStatus,
    ProcessRecordTarget, ProcessRecordView,
};

use super::access::Ground;
use super::files::{self, CaseDirectory};
use super::list::{self, Question};
use super::store::{self, is_ended, Opening, Record};
use super::view::{self, Opened};
use super::{case_changed_on, catalog};
use crate::addon::process_forms::{FormStart, ProcessForm};
use crate::db::DbPool;
use crate::processes::human_tasks::form::check_field;
use crate::processes::human_tasks::{self, OrgDay, TaskRefusal};
use crate::processes::repository::{
    self, CancelledJobClaim, CommandStamp, ProcessActor, ProcessPlanInput,
};

const MAX_COMMENT_CHARS: usize = 4_000;
const MAX_NOTE_CHARS: usize = 1_000;
const MAX_KEY_BYTES: usize = 200;
const REMIND_AGAIN_AFTER_MS: i64 = 60 * 60 * 1000;
/// Times an answer is given again after somebody else moved the case meanwhile.
const ANSWER_ATTEMPTS: usize = 5;

/// What a repeated create answers with.
#[derive(Serialize, Deserialize)]
struct StoredRecord {
    record_id: String,
}

pub(crate) fn list_forms(pool: &DbPool, actor: &ProcessActor, locale: &str) -> Result<Vec<ProcessFormSpec>> {
    catalog::list_forms(pool, actor, locale)
}

pub(crate) fn bind(
    pool: &DbPool,
    actor: &ProcessActor,
    locale: &str,
    addon_id: &str,
    form_id: &str,
    definition_id: Option<&str>,
    at_ms: i64,
) -> Result<ProcessFormSpec> {
    catalog::bind(pool, actor, locale, addon_id, form_id, definition_id, at_ms)
}

/// Answers `RecordListRequest`; any other payload is a caller's bug.
pub(crate) fn list(pool: &DbPool, actor: &ProcessActor, request: &ProcessPayload) -> Result<ProcessPayload> {
    let ProcessPayload::RecordListRequest { addon_id, form_id, filter, search, stage, offset, limit } =
        request
    else {
        anyhow::bail!("not a record list request");
    };
    let question = Question {
        addon_id,
        form_id,
        filter: *filter,
        search,
        stage: stage.as_deref(),
        offset: *offset,
        limit: *limit,
    };
    list::list(pool, actor, &question)
}

pub(crate) fn get(
    pool: &DbPool,
    actor: &ProcessActor,
    locale: &str,
    target: &ProcessRecordTarget,
    if_revision: Option<u64>,
) -> Result<(Option<ProcessRecordView>, bool)> {
    view::get(pool, actor, locale, target, if_revision)
}

/// Checks values against the form's fields. An empty value clears its field.
fn checked(
    form: &ProcessForm,
    sent: &Value,
    directory: &CaseDirectory<'_>,
    allowed: impl Fn(&str) -> bool,
) -> Result<Map<String, Value>> {
    let sent = sent.as_object().ok_or(TaskRefusal::invalid("record_values_shape"))?;
    let mut values = Map::new();
    let spec = form.spec("", "", &Default::default());
    for (id, value) in sent {
        let field = spec
            .fields
            .iter()
            .find(|field| field.id == *id)
            .ok_or_else(|| TaskRefusal::invalid("record_field_unknown").with("field_id", id.chars().take(64).collect::<String>()))?;
        if !allowed(id) {
            return Err(TaskRefusal::denied("record_field_locked")
                .with("field_id", id.clone())
                .with("field", field.name.clone())
                .into());
        }
        values.insert(id.clone(), check_field(field, value, directory)?);
    }
    Ok(values)
}

fn require_title(form: &ProcessForm, values: &Map<String, Value>) -> Result<()> {
    let filled = values
        .get(&form.title_field)
        .and_then(Value::as_str)
        .is_some_and(|title| !title.trim().is_empty());
    if filled {
        return Ok(());
    }
    let name = form.field(&form.title_field).map(|field| field.name.clone()).unwrap_or_default();
    Err(TaskRefusal::invalid("task_field_missing")
        .with("field_id", form.title_field.clone())
        .with("field", name)
        .into())
}

/// The record a repeated create or start command made the first time.
fn replayed_on(conn: &Connection, actor: &ProcessActor, stamp: &CommandStamp) -> Result<Option<ProcessRecordRef>> {
    let stored: Option<(String, String)> = conn
        .query_row(
            "SELECT request_hash,result_json FROM bpmn_commands WHERE org_id=?1 AND actor_user_id=?2 AND command_id=?3",
            params![actor.org_id, actor.user_id, stamp.command_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((hash, result)) = stored else { return Ok(None) };
    anyhow::ensure!(hash == stamp.request_hash, "command_id was reused for a different request");
    let result: Value = serde_json::from_str(&result)?;
    let id = |key: &str| result.get(key).and_then(Value::as_str);
    let found = conn
        .query_row(
            "SELECT addon_id,form_id,record_id FROM app_form_records WHERE org_id=?1 AND (record_id=?2 OR instance_id=?3)",
            params![actor.org_id, id("record_id"), id("instance_id")],
            |row| Ok(ProcessRecordRef { addon_id: row.get(0)?, form_id: row.get(1)?, record_id: row.get(2)? }),
        )
        .optional()?;
    Ok(found)
}

/// Creates a record in the name of `actor`; with a process bound to a form that
/// starts at once, its case starts in the same transaction.
pub(crate) fn create(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    addon_id: &str,
    form_id: &str,
    external_key: Option<&str>,
    values: &Value,
    at_ms: i64,
) -> Result<ProcessRecordRef> {
    let record_id = uuid::Uuid::new_v4().to_string();
    let (replayed, prepared) = repository::read_snapshot(pool, |conn| {
        repository::require_actor(conn, actor)?;
        if let Some(record) = replayed_on(conn, actor, stamp)? {
            return Ok((Some(record), None));
        }
        if let Some(open) = external_key
            .map(|key| store::by_key(conn, &actor.org_id, addon_id, form_id, key))
            .transpose()?
            .flatten()
            .filter(|record| !is_ended(record.status))
        {
            return Ok((Some(open.reference()), None));
        }
        let form = catalog::open_form_on(conn, actor, addon_id, form_id)?.form;
        let org = OrgDay::today(conn, &actor.org_id)?;
        let directory = CaseDirectory::on(conn, &org, &actor.org_id, &actor.user_id, &record_id)?;
        // An addon fills in whatever it knows of its own object; a person only
        // what the window of a new record asks for.
        let values = checked(&form, values, &directory, |id| {
            external_key.is_some() || form.create.iter().any(|own| own == id)
        })?;
        require_title(&form, &values)?;
        let bound = catalog::bound_on(conn, &actor.org_id, addon_id, form_id)?;
        let mut record = Record {
            id: record_id.clone(),
            org_id: actor.org_id.clone(),
            addon_id: addon_id.to_string(),
            form_id: form_id.to_string(),
            external_key: external_key.map(str::to_string),
            author: actor.user_id.clone(),
            title: String::new(),
            subtitle: String::new(),
            values: Value::Object(values),
            stage: form.stages.first().map(|stage| stage.id.clone()),
            status: if bound.is_some() { ProcessRecordStatus::Ready } else { ProcessRecordStatus::Plain },
            instance_id: None,
            revision: 1,
            created_at_ms: at_ms,
            updated_at_ms: at_ms,
        };
        record.name_after(&form);
        Ok((None, Some((record, bound.filter(|_| form.start == FormStart::Create)))))
    })?;
    let Some((record, bound)) = prepared else {
        return replayed.ok_or_else(|| anyhow::anyhow!("a replayed command lost its record"));
    };
    let reference = record.reference();
    if let Some(bound) = bound {
        start_case(pool, actor, stamp, Opening { record, is_new: true }, bound, at_ms)?;
        return Ok(reference);
    }
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    repository::require_actor(&tx, actor)?;
    if let Some(prior) = replayed_on(&tx, actor, stamp)? {
        return Ok(prior);
    }
    store::insert(&tx, &record)?;
    store::log(&tx, &record.id, at_ms, "created", Some(&actor.user_id), json!({}))?;
    repository::store_command(&tx, actor, stamp, &StoredRecord { record_id: record.id.clone() }, at_ms)?;
    tx.commit()?;
    Ok(reference)
}

/// Opens the record of one of the addon's own objects, or answers with the one
/// already open.
pub(crate) fn open_for_key(
    pool: &DbPool,
    actor: &ProcessActor,
    addon_id: &str,
    form_id: &str,
    key: &str,
    values: &Value,
    at_ms: i64,
) -> Result<ProcessRecordRef> {
    if key.is_empty() || key.len() > MAX_KEY_BYTES {
        return Err(TaskRefusal::invalid("record_values_shape").into());
    }
    let stamp = CommandStamp {
        command_id: uuid::Uuid::new_v4().to_string(),
        request_hash: repository::request_hash(&(addon_id, form_id, key, values))?,
    };
    create(pool, actor, &stamp, addon_id, form_id, Some(key), values, at_ms)
}

/// The newest state of the record of one of the addon's own objects.
pub(crate) fn state_of_key(
    pool: &DbPool,
    org_id: &str,
    addon_id: &str,
    form_id: &str,
    key: &str,
) -> Result<Option<tentaflow_sdk_spec::ProcessRecord>> {
    let conn = pool.read()?;
    store::by_key(&conn, org_id, addon_id, form_id, key)?
        .map(|record| super::delivery::wire(&record))
        .transpose()
}

fn start_case(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    opening: Opening,
    bound: catalog::Bound,
    at_ms: i64,
) -> Result<()> {
    let mut variables = Map::new();
    for field in bound.model.fields.iter().filter(|field| field.section.is_some()) {
        let value = opening.record.values.get(&field.id).cloned().unwrap_or(Value::Null);
        // An empty field takes the value the process gives it at the start.
        if !value.is_null() || !bound.model.variables.contains_key(&field.id) {
            variables.insert(field.id.clone(), value);
        }
    }
    repository::start_case(
        pool,
        actor,
        stamp,
        &uuid::Uuid::new_v4().to_string(),
        &bound.candidate.definition_id,
        bound.candidate.version,
        &Value::Object(variables),
        Some(&bound.model.process_id),
        None,
        ProcessPlanInput::Canonical,
        at_ms,
        Some(&opening),
    )?;
    Ok(())
}

pub(crate) fn start(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    reference: &ProcessRecordRef,
    at_ms: i64,
) -> Result<()> {
    let prepared = repository::read_snapshot(pool, |conn| {
        if replayed_on(conn, actor, stamp)?.is_some() {
            return Ok(None);
        }
        let opened = view::open_on(conn, actor, &ProcessRecordTarget::Record(reference.clone()))?;
        let gate = opened.gate(conn, actor)?;
        let bound = catalog::bound_on(conn, &actor.org_id, &reference.addon_id, &reference.form_id)?
            .ok_or(TaskRefusal::invalid("record_no_process"))?;
        if opened.ground != Ground::Record || !opened.rights(&gate).may_start() {
            return Err(TaskRefusal::denied("record_start_denied").into());
        }
        Ok(Some((opened.record, bound)))
    })?;
    let Some((record, bound)) = prepared else { return Ok(()) };
    // The case belongs to the author whoever presses the button: superiors and
    // rules of the process are looked up from them.
    let author = ProcessActor { org_id: actor.org_id.clone(), user_id: record.author.clone() };
    start_case(pool, &author, stamp, Opening { record, is_new: false }, bound, at_ms)
}

/// Changes fields outside a task. Values the process holds go into the case and
/// come back to the record; the others are the record's own.
pub(crate) fn edit(
    pool: &DbPool,
    actor: &ProcessActor,
    reference: &ProcessRecordRef,
    sent: &Value,
    at_ms: i64,
) -> Result<()> {
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    let opened = view::open_on(&tx, actor, &ProcessRecordTarget::Record(reference.clone()))?;
    if opened.ground != Ground::Record {
        return Err(TaskRefusal::denied("record_missing").into());
    }
    let form = &opened.form.form;
    let gate = opened.gate(&tx, actor)?;
    let rights = opened.rights(&gate);
    let directory =
        CaseDirectory::on(&tx, &opened.org, &actor.org_id, &actor.user_id, &opened.record.id)?;
    let mut changed = checked(form, sent, &directory, |id| rights.may_edit(id))?;
    changed.retain(|id, value| opened.record.values.get(id).unwrap_or(&Value::Null) != value);
    if changed.is_empty() {
        return Ok(());
    }
    if changed.contains_key(&form.title_field) {
        require_title(form, &changed)?;
    }
    let ids: Vec<String> = changed.keys().cloned().collect();
    files::attach_on(&tx, &actor.user_id, &opened.record.id, changed.values())?;
    store::log(&tx, &opened.record.id, at_ms, "edited", Some(&actor.user_id), json!({ "fields": ids }))?;

    let mut record = opened.record.clone();
    let mut in_case = Map::new();
    if let (Some(case), Some(_)) = (&opened.case, &record.instance_id) {
        for id in case.form_field_ids() {
            if let Some(value) = changed.get(id) {
                in_case.insert(id.to_string(), value.clone());
            }
        }
    }
    if let Some(values) = record.values.as_object_mut() {
        values.extend(changed);
    }
    record.name_after(form);
    store::save(&tx, &record, at_ms)?;
    if let Some(instance_id) = record.instance_id.as_ref().filter(|_| !in_case.is_empty()) {
        repository::set_case_values_on(&tx, instance_id, &actor.user_id, &in_case, at_ms)?;
        case_changed_on(&tx, instance_id, at_ms)?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn add_comment(
    pool: &DbPool,
    actor: &ProcessActor,
    target: &ProcessRecordTarget,
    text: &str,
    at_ms: i64,
) -> Result<()> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_COMMENT_CHARS {
        return Err(TaskRefusal::invalid("comment_length")
            .with("limit", MAX_COMMENT_CHARS.to_string())
            .into());
    }
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    let opened = opened_for_comments(&tx, actor, target)?;
    tx.execute(
        "INSERT INTO app_form_comments(comment_id,record_id,user_id,at_ms,text) VALUES(?1,?2,?3,?4,?5)",
        params![uuid::Uuid::new_v4().to_string(), opened.record.id, actor.user_id, at_ms, text],
    )?;
    reader_view_moved_on(&tx, &opened.record.id)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn remove_comment(
    pool: &DbPool,
    actor: &ProcessActor,
    target: &ProcessRecordTarget,
    comment_id: &str,
) -> Result<()> {
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    let opened = opened_for_comments(&tx, actor, target)?;
    let removed = tx.execute(
        "DELETE FROM app_form_comments WHERE comment_id=?1 AND record_id=?2 AND user_id=?3",
        params![comment_id, opened.record.id, actor.user_id],
    )?;
    if removed == 0 {
        return Err(TaskRefusal::denied("comment_not_yours").into());
    }
    reader_view_moved_on(&tx, &opened.record.id)?;
    tx.commit()?;
    Ok(())
}

fn opened_for_comments(
    conn: &Connection,
    actor: &ProcessActor,
    target: &ProcessRecordTarget,
) -> Result<Opened> {
    let opened = view::open_on(conn, actor, target)?;
    let gate = opened.gate(conn, actor)?;
    let (tasks, _) = opened.tasks_on(conn, actor)?;
    if is_ended(opened.record.status) || !opened.sees_comments(&opened.rights(&gate), &tasks) {
        return Err(TaskRefusal::denied("comment_denied").into());
    }
    drop(gate);
    Ok(opened)
}

/// A comment or a reminder is no change of the object, so the addon is not told.
fn reader_view_moved_on(conn: &Connection, record_id: &str) -> Result<()> {
    conn.execute("UPDATE app_form_records SET revision=revision+1 WHERE record_id=?1", [record_id])?;
    Ok(())
}

/// Ends the case with one of the form's buttons.
pub(crate) fn act(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    reference: &ProcessRecordRef,
    action_id: &str,
    note: &str,
    at_ms: i64,
) -> Result<Vec<CancelledJobClaim>> {
    let note = note.trim();
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(TaskRefusal::invalid("task_note_too_long").with("limit", MAX_NOTE_CHARS.to_string()).into());
    }
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    if repository::command_replay::<StoredRecord>(&tx, actor, stamp)?.is_some() {
        return Ok(Vec::new());
    }
    let opened = view::open_on(&tx, actor, &ProcessRecordTarget::Record(reference.clone()))?;
    let gate = opened.gate(&tx, actor)?;
    if opened.ground != Ground::Record || !opened.rights(&gate).may_act(action_id) {
        return Err(TaskRefusal::denied("record_action_denied").into());
    }
    let instance_id = opened.record.instance_id.clone().unwrap_or_default();
    store::log(
        &tx,
        &opened.record.id,
        at_ms,
        "action",
        Some(&actor.user_id),
        json!({ "action": action_id, "note": note }),
    )?;
    let ends_in = opened.form.form.actions.iter().find(|action| action.id == action_id);
    if let Some(stage) = ends_in.and_then(|action| action.stage.clone()) {
        let mut record = opened.record.clone();
        record.stage = Some(stage);
        store::save(&tx, &record, at_ms)?;
    }
    let claims = repository::cancel_case_on(&tx, actor, &instance_id, at_ms)?;
    repository::store_command(&tx, actor, stamp, &StoredRecord { record_id: opened.record.id.clone() }, at_ms)?;
    tx.commit()?;
    Ok(claims)
}

/// Reminds the people an open task of the record waits for.
pub(crate) fn remind(
    pool: &DbPool,
    actor: &ProcessActor,
    reference: &ProcessRecordRef,
    user_task_id: &str,
    at_ms: i64,
) -> Result<()> {
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    let opened = view::open_on(&tx, actor, &ProcessRecordTarget::Record(reference.clone()))?;
    let (_, waiting) = opened.tasks_on(&tx, actor)?;
    let task = waiting
        .iter()
        .find(|task| task.user_task_id == user_task_id)
        .ok_or(TaskRefusal::denied("record_missing"))?;
    let recent: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM bpmn_task_notices WHERE user_task_id=?1 AND code='reminder' AND queued_at_ms>?2)",
        params![user_task_id, at_ms - REMIND_AGAIN_AFTER_MS],
        |row| row.get(0),
    )?;
    if recent {
        return Err(TaskRefusal::invalid("record_reminded").into());
    }
    let instance_id = opened.record.instance_id.as_deref().unwrap_or_default();
    let context = repository::task_context_on(&tx, instance_id, user_task_id)?
        .ok_or(TaskRefusal::denied("record_missing"))?;
    if human_tasks::remind_on(&tx, &context, at_ms)? == 0 {
        return Err(TaskRefusal::invalid("record_nobody_to_remind").into());
    }
    store::log(&tx, &opened.record.id, at_ms, "reminded", Some(&actor.user_id), json!({ "step": task.name }))?;
    reader_view_moved_on(&tx, &opened.record.id)?;
    tx.commit()?;
    Ok(())
}

/// Gives one person's answer to a task. Somebody else's comment or edit moves
/// the case, which is no reason to refuse the answer: it is judged again on the
/// newer state.
pub(crate) fn complete(
    pool: &DbPool,
    actor: &ProcessActor,
    stamp: &CommandStamp,
    instance_id: &str,
    user_task_id: &str,
    outputs: &Value,
    at_ms: i64,
) -> Result<Vec<CancelledJobClaim>> {
    let mut attempt = 1;
    loop {
        let revision = repository::read_snapshot(pool, |conn| {
            repository::require_actor(conn, actor)?;
            repository::instance_revision_on(conn, &actor.org_id, instance_id)
        })?
        .ok_or(TaskRefusal::denied("record_missing"))?;
        let answered = repository::complete_user_task(
            pool,
            actor,
            stamp,
            instance_id,
            user_task_id,
            revision,
            outputs,
            None,
            ProcessPlanInput::Canonical,
            at_ms,
        );
        match answered {
            Ok(outcome) => return Ok(outcome.cancelled_claims),
            Err(error) if attempt < ANSWER_ATTEMPTS && error.to_string().contains("revision conflict") => {
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) struct FilePart {
    pub name: String,
    pub size: u64,
    pub bytes: Vec<u8>,
}

/// A part of a file the reader sees named in the record or in their task.
pub(crate) fn read_file(
    pool: &DbPool,
    actor: &ProcessActor,
    target: &ProcessRecordTarget,
    file_id: &str,
    offset: u64,
) -> Result<FilePart> {
    let stored = repository::read_snapshot(pool, |conn| {
        let missing = || TaskRefusal::denied("file_missing");
        // A task of a case without a record names its files too.
        let task_only = match target {
            ProcessRecordTarget::Task { instance_id, .. } => {
                store::by_instance(conn, instance_id)?.is_none()
            }
            ProcessRecordTarget::Record(_) => false,
        };
        let (case_id, named) = if let (true, ProcessRecordTarget::Task { instance_id, user_task_id }) =
            (task_only, target)
        {
            repository::require_actor(conn, actor)?;
            let task = repository::user_task_for_on(conn, actor, instance_id, user_task_id, None)?;
            (instance_id.clone(), names_file(&[task], file_id))
        } else {
            let opened = view::open_on(conn, actor, target)?;
            let gate = opened.gate(conn, actor)?;
            let rights = opened.rights(&gate);
            let (tasks, _) = opened.tasks_on(conn, actor)?;
            let in_record = opened.ground == Ground::Record
                && opened.form.form.fields().any(|(section, field)| {
                    field.kind.wire() == ProcessFieldKind::Files
                        && rights.sees(&section.id)
                        && opened
                            .record
                            .values
                            .get(&field.id)
                            .is_some_and(|value| files::file_ids(value).any(|id| id == file_id))
                });
            let named = in_record || names_file(&tasks, file_id);
            (opened.record.id.clone(), named)
        };
        if !named {
            return Err(missing().into());
        }
        files::stored_on(conn, &case_id, file_id)?.ok_or_else(|| missing().into())
    })?;
    let bytes = files::read(&stored, offset)?;
    Ok(FilePart { name: stored.name, size: stored.size, bytes })
}

fn names_file(tasks: &[tentaflow_protocol::processes::ProcessUserTask], file_id: &str) -> bool {
    tasks.iter().filter_map(|task| task.work.as_ref()).any(|work| {
        work.sees
            .iter()
            .map(|field| (&field.field, &field.value))
            .chain(work.form.iter().map(|field| (&field.field, &field.value)))
            .any(|(field, value)| {
                field.kind == ProcessFieldKind::Files && files::file_ids(value).any(|id| id == file_id)
            })
    })
}

pub(crate) struct LookupTool {
    pub addon_id: String,
    pub tool_name: String,
}

/// The tool a lookup field asks, for somebody who may open its form. `None`
/// when no running addon of that package is visible to them.
pub(crate) fn lookup_of(
    pool: &DbPool,
    actor: &ProcessActor,
    addon_id: &str,
    form_id: &str,
    field_id: &str,
) -> Result<Option<LookupTool>> {
    repository::read_snapshot(pool, |conn| {
        repository::require_actor(conn, actor)?;
        let form = catalog::open_form_on(conn, actor, addon_id, form_id)?.form;
        let lookup = form
            .field(field_id)
            .and_then(|field| field.lookup.as_deref())
            .and_then(|lookup| lookup.split_once('.'))
            .ok_or(TaskRefusal::invalid("lookup_missing"))?;
        let (package, tool_name) = lookup;
        let mut statement = conn.prepare_cached(
            "SELECT addon_id FROM addons WHERE package_id=?1 AND is_enabled=1 ORDER BY addon_id",
        )?;
        let instances = statement
            .query_map([package], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        for addon_id in instances {
            if catalog::sees_addon_on(conn, actor, &addon_id)? {
                return Ok(Some(LookupTool { addon_id, tool_name: tool_name.to_string() }));
            }
        }
        Ok(None)
    })
}
