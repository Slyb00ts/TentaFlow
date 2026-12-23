// ============ File: app_forms/catalog.rs - forms of the installed addons and the processes bound to them ============

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use tentaflow_protocol::processes::{
    ProcessApplication, ProcessCaseCondition, ProcessFormCandidate, ProcessFormSpec, ProcessModel,
    ProcessNodeKind,
};

use crate::addon::process_forms::{forms_of_manifest, ProcessForm};
use crate::db::DbPool;
use crate::processes::human_tasks::TaskRefusal;
use crate::processes::repository::{self, ProcessActor};

/// A declared form with the addon that declares it.
pub(crate) struct AppForm {
    pub addon_name: String,
    pub is_enabled: bool,
    pub form: ProcessForm,
}

const ADDON_NAME: &str = "COALESCE(NULLIF(display_name,''),name)";

pub(crate) fn form_on(conn: &Connection, addon_id: &str, form_id: &str) -> Result<Option<AppForm>> {
    let row: Option<(String, bool, String)> = conn
        .query_row(
            &format!("SELECT {ADDON_NAME},is_enabled,manifest_json FROM addons WHERE addon_id=?1"),
            [addon_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((addon_name, is_enabled, manifest)) = row else { return Ok(None) };
    Ok(forms_of_manifest(&manifest)?
        .into_iter()
        .find(|form| form.id == form_id)
        .map(|form| AppForm { addon_name, is_enabled, form }))
}

/// The form a request names, of an addon that runs and that the person may open.
/// A form they may not see answers like one that does not exist.
pub(super) fn open_form_on(
    conn: &Connection,
    actor: &ProcessActor,
    addon_id: &str,
    form_id: &str,
) -> Result<AppForm> {
    let form = form_on(conn, addon_id, form_id)?.filter(|form| form.is_enabled);
    match form {
        Some(form) if sees_addon_on(conn, actor, addon_id)? => Ok(form),
        _ => Err(TaskRefusal::denied("app_form_missing").into()),
    }
}

pub(super) fn sees_addon_on(conn: &Connection, actor: &ProcessActor, addon_id: &str) -> Result<bool> {
    let enabled: bool = conn
        .query_row("SELECT is_enabled FROM addons WHERE addon_id=?1", [addon_id], |row| row.get(0))
        .optional()?
        .unwrap_or(false);
    Ok(enabled
        && (repository::actor_administers_on(conn, actor)?
            || crate::db::repository::is_addon_visible_to_user_on(conn, addon_id, &actor.user_id)?))
}

/// Translated texts of an addon. Read before the snapshot of a request: the
/// table comes through the pool.
pub(super) fn texts(pool: &DbPool, addon_id: &str, locale: &str) -> HashMap<String, String> {
    crate::addon::i18n::addon_i18n_in(pool, addon_id, locale)
        .map(|table| table.texts.0.into_iter().collect())
        .unwrap_or_default()
}

/// The published process bound to a form, and its model. A process whose current
/// version steers another form no longer counts as bound.
pub(super) struct Bound {
    pub candidate: ProcessFormCandidate,
    pub model: Rc<ProcessModel>,
}

const CANDIDATE_SQL: &str = "SELECT d.definition_id,d.name,v.version,\
    COALESCE((SELECT COALESCE(NULLIF(u.display_name,''),u.username) FROM user_accounts u WHERE u.id=d.owner_user_id),''),\
    v.model_json FROM bpmn_definitions d \
    JOIN bpmn_versions v ON v.definition_id=d.definition_id AND v.version=d.published_version";

fn candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<(ProcessFormCandidate, String)> {
    Ok((
        ProcessFormCandidate {
            definition_id: row.get(0)?,
            name: row.get(1)?,
            version: row.get(2)?,
            owner_name: row.get(3)?,
        },
        row.get(4)?,
    ))
}

fn steers(model: &ProcessModel, addon_id: &str, form_id: &str) -> bool {
    model
        .application
        .as_ref()
        .is_some_and(|app| app.addon_id == addon_id && app.form_id == form_id)
}

pub(super) fn bound_on(
    conn: &Connection,
    org_id: &str,
    addon_id: &str,
    form_id: &str,
) -> Result<Option<Bound>> {
    let found = conn
        .query_row(
            &format!(
                "{CANDIDATE_SQL} JOIN app_form_bindings b ON b.definition_id=d.definition_id AND b.org_id=d.org_id \
                 WHERE b.org_id=?1 AND b.addon_id=?2 AND b.form_id=?3 AND d.archived=0"
            ),
            params![org_id, addon_id, form_id],
            candidate,
        )
        .optional()?;
    let Some((candidate, model)) = found else { return Ok(None) };
    let model: ProcessModel = serde_json::from_str(&model)?;
    Ok(steers(&model, addon_id, form_id).then_some(Bound { candidate, model: Rc::new(model) }))
}

/// Published processes of the organization that steer the form.
fn candidates_on(
    conn: &Connection,
    org_id: &str,
    addon_id: &str,
    form_id: &str,
) -> Result<Vec<ProcessFormCandidate>> {
    let mut statement = conn.prepare(&format!(
        "{CANDIDATE_SQL} WHERE d.org_id=?1 AND d.archived=0 \
         AND json_extract(v.model_json,'$.application.addon_id')=?2 \
         AND json_extract(v.model_json,'$.application.form_id')=?3 ORDER BY d.name,d.definition_id LIMIT 100"
    ))?;
    let rows = statement
        .query_map(params![org_id, addon_id, form_id], candidate)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().map(|(candidate, _)| candidate).collect())
}

/// The form as the wire carries it to somebody who may open the addon.
pub(super) fn spec_on(
    conn: &Connection,
    actor: &ProcessActor,
    addon_id: &str,
    form: &AppForm,
    texts: &HashMap<String, String>,
    with_candidates: bool,
) -> Result<ProcessFormSpec> {
    let mut spec = form.form.spec(addon_id, &form.addon_name, texts);
    spec.bound = bound_on(conn, &actor.org_id, addon_id, &form.form.id)?.map(|bound| bound.candidate);
    spec.can_create = sees_addon_on(conn, actor, addon_id)?;
    if with_candidates && repository::actor_administers_on(conn, actor)? {
        spec.candidates = candidates_on(conn, &actor.org_id, addon_id, &form.form.id)?;
    }
    Ok(spec)
}

pub(super) fn list_forms(
    pool: &DbPool,
    actor: &ProcessActor,
    locale: &str,
) -> Result<Vec<ProcessFormSpec>> {
    let addons = repository::read_snapshot(pool, |conn| {
        repository::require_actor(conn, actor)?;
        let mut statement = conn.prepare(&format!(
            "SELECT addon_id,{ADDON_NAME},manifest_json FROM addons \
             WHERE is_enabled=1 AND instr(manifest_json,'process_form')>0 ORDER BY 2,1"
        ))?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?;
        Ok(rows)
    })?;
    let mut shown = Vec::new();
    for (addon_id, addon_name, manifest) in addons {
        let forms = match forms_of_manifest(&manifest) {
            Ok(forms) if !forms.is_empty() => forms,
            Ok(_) => continue,
            Err(error) => {
                tracing::warn!(addon = %addon_id, error = %error, "forms of an addon cannot be read");
                continue;
            }
        };
        let texts = texts(pool, &addon_id, locale);
        repository::read_snapshot(pool, |conn| {
            if !sees_addon_on(conn, actor, &addon_id)? {
                return Ok(());
            }
            for form in forms {
                let form = AppForm { addon_name: addon_name.clone(), is_enabled: true, form };
                shown.push(spec_on(conn, actor, &addon_id, &form, &texts, true)?);
            }
            Ok(())
        })?;
    }
    Ok(shown)
}

pub(super) fn bind(
    pool: &DbPool,
    actor: &ProcessActor,
    locale: &str,
    addon_id: &str,
    form_id: &str,
    definition_id: Option<&str>,
    at_ms: i64,
) -> Result<ProcessFormSpec> {
    let texts = texts(pool, addon_id, locale);
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    repository::require_actor(&tx, actor)?;
    if !repository::actor_administers_on(&tx, actor)? {
        return Err(TaskRefusal::denied("app_binding_denied").into());
    }
    let form = open_form_on(&tx, actor, addon_id, form_id)?;
    match definition_id {
        None => {
            tx.execute(
                "DELETE FROM app_form_bindings WHERE org_id=?1 AND addon_id=?2 AND form_id=?3",
                params![actor.org_id, addon_id, form_id],
            )?;
        }
        Some(definition_id) => {
            let known = candidates_on(&tx, &actor.org_id, addon_id, form_id)?
                .iter()
                .any(|candidate| candidate.definition_id == definition_id);
            if !known {
                return Err(TaskRefusal::invalid("app_binding_process").into());
            }
            tx.execute(
                "INSERT INTO app_form_bindings(org_id,addon_id,form_id,definition_id,bound_by,bound_at_ms) \
                 VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(org_id,addon_id,form_id) DO UPDATE SET \
                 definition_id=excluded.definition_id,bound_by=excluded.bound_by,bound_at_ms=excluded.bound_at_ms",
                params![actor.org_id, addon_id, form_id, definition_id, actor.user_id, at_ms],
            )?;
        }
    }
    let spec = spec_on(&tx, actor, addon_id, &form, &texts, true)?;
    tx.commit()?;
    Ok(spec)
}

/// Publication only: what the process says about the form must exist in the form
/// the addon declares today.
pub(crate) fn check_model_on(conn: &Connection, model: &ProcessModel) -> Result<()> {
    let Some(app) = &model.application else { return Ok(()) };
    let Some(form) = form_on(conn, &app.addon_id, &app.form_id)?.filter(|form| form.is_enabled)
    else {
        return Err(TaskRefusal::invalid("app_form_missing").into());
    };
    check_against(app, model, &form.form).map_err(Into::into)
}

fn check_against(
    app: &ProcessApplication,
    model: &ProcessModel,
    form: &ProcessForm,
) -> Result<(), TaskRefusal> {
    let sections: HashSet<&str> = form.sections.iter().map(|section| section.id.as_str()).collect();
    let actions: HashSet<&str> = form.actions.iter().map(|action| action.id.as_str()).collect();
    let known = |id: &str| {
        if sections.contains(id) {
            Ok(())
        } else {
            Err(TaskRefusal::invalid("app_section_unknown").with("section", id))
        }
    };
    for field in &model.fields {
        let Some(section) = &field.section else { continue };
        known(section)?;
        // A field the addon dropped or turned into another kind: its values would
        // no longer mean what the process reads them as.
        if form.field(&field.id).map(|declared| declared.kind.wire()) != Some(field.kind) {
            return Err(TaskRefusal::invalid("app_field_changed").with("field", field.name.clone()));
        }
    }
    for field in [&form.title_field] {
        if !model.fields.iter().any(|own| own.id == *field && own.section.is_some()) {
            return Err(TaskRefusal::invalid("app_field_missing").with("field", field.clone()));
        }
    }
    for rules in [&app.author, &app.others] {
        for section in rules.hidden.iter().chain(rules.when.iter().map(|rule| &rule.section)) {
            known(section)?;
        }
        for action in rules.actions_off.iter().chain(rules.actions_when.iter().map(|rule| &rule.action)) {
            if !actions.contains(action.as_str()) {
                return Err(TaskRefusal::invalid("app_action_unknown").with("action", action.clone()));
            }
        }
    }
    for at in &app.stages {
        if !form.stages.iter().any(|stage| stage.id == at.stage) {
            return Err(TaskRefusal::invalid("app_stage_unknown").with("stage", at.stage.clone()));
        }
    }
    for node in crate::processes::model::all_nodes(model) {
        if let ProcessNodeKind::UserTask { work: Some(work), .. } = &node.kind {
            for shown in &work.sections {
                known(&shown.section)
                    .map_err(|refusal| crate::processes::model::at_node(refusal, node))?;
            }
        }
    }
    Ok(())
}

/// Fields and steps a condition points at.
pub(super) fn waits_for_step(condition: &ProcessCaseCondition) -> Option<&str> {
    match condition {
        ProcessCaseCondition::Step { node_id, done: true } => Some(node_id),
        _ => None,
    }
}
