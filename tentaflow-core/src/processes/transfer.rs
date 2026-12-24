// ============ File: processes/transfer.rs - a process as it is carried between two servers ============
//
// For the configuration bundle of a whole organization. The caller has checked
// that an administrator asks, so a process of anybody is read and a draft of
// anybody is replaced. What is carried is the model alone: versions, cases, tasks
// and the records of a form stay where they are, and nothing is published here.

use std::collections::HashSet;

use anyhow::{bail, ensure, Result};
use rusqlite::{params, OptionalExtension};
use tentaflow_protocol::processes::{ProcessFieldRule, ProcessModel, ProcessPayload};
use uuid::Uuid;

use super::human_tasks::people_options_on;
use super::repository::{self, ProcessActor};
use crate::addon::process_forms::forms_of_manifest;
use crate::db::DbPool;

/// One process of an organization.
pub(crate) struct Carried {
    pub definition_id: String,
    pub name: String,
    pub description: String,
    pub draft: ProcessModel,
    /// The version that runs, once there is one.
    pub published: Option<ProcessModel>,
    /// An administrator tied it to the form it steers.
    pub has_form: bool,
}

/// Something a step can name, as this server knows it.
pub(crate) enum Present {
    User,
    Unit,
    UnitType,
    Role,
    Addon,
    /// `addon/form`; it goes by the name of its addon.
    Form,
    Process,
    /// `process@version`, with what the version holds.
    Version {
        content: String,
    },
}

/// The model without what publishing adds: the calendar data of that day on that
/// server and the rule for a missing field, which publishing there sets again.
/// Publishing writes both into the draft too, so a draft that was only published
/// is still the one that was seen.
fn portable(text: &str) -> Result<ProcessModel> {
    let mut model: ProcessModel = serde_json::from_str(text)?;
    model.calendar_pin = None;
    model.field_rule = ProcessFieldRule::default();
    for body in &mut model.additional_processes {
        body.calendar_pin = None;
    }
    Ok(model)
}

/// The processes of an organization that are not archived.
pub(crate) fn list(pool: &DbPool, org_id: &str) -> Result<Vec<Carried>> {
    repository::read_snapshot(pool, |conn| {
        let mut statement = conn.prepare(
            "SELECT d.definition_id,d.name,d.description,d.model_json,v.model_json, \
             EXISTS(SELECT 1 FROM app_form_bindings b WHERE b.org_id=d.org_id AND b.definition_id=d.definition_id) \
             FROM bpmn_definitions d \
             LEFT JOIN bpmn_versions v ON v.definition_id=d.definition_id AND v.version=d.published_version \
             WHERE d.org_id=?1 AND d.archived=0 ORDER BY d.name,d.definition_id",
        )?;
        let mut rows = statement.query([org_id])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let published: Option<String> = row.get(4)?;
            found.push(Carried {
                definition_id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                draft: portable(&row.get::<_, String>(3)?)?,
                published: published.as_deref().map(portable).transpose()?,
                has_form: row.get(5)?,
            });
        }
        Ok(found)
    })
}

/// Processes whose number cannot be written to: archived here, or of another
/// organization.
pub(crate) fn closed(pool: &DbPool, org_id: &str) -> Result<HashSet<String>> {
    repository::read_snapshot(pool, |conn| {
        let mut statement = conn
            .prepare("SELECT definition_id FROM bpmn_definitions WHERE org_id<>?1 OR archived=1")?;
        let rows = statement.query_map([org_id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

pub(crate) fn owner_name(pool: &DbPool, definition_id: &str) -> Result<Option<String>> {
    Ok(pool
        .read()?
        .query_row(
            "SELECT COALESCE(NULLIF(u.display_name,''),u.username) \
             FROM bpmn_definitions d JOIN user_accounts u ON u.id=d.owner_user_id WHERE d.definition_id=?1",
            [definition_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// What the steps of a process can name on this server: kind, id and name.
pub(crate) fn present(pool: &DbPool, org_id: &str) -> Result<Vec<(Present, String, String)>> {
    repository::read_snapshot(pool, |conn| {
        let mut found = Vec::new();
        if let ProcessPayload::PeopleOptionsResponse { units, roles, unit_types, users } =
            people_options_on(conn, org_id)?
        {
            found.extend(users.into_iter().map(|user| (Present::User, user.user_id, user.display_name)));
            found.extend(units.into_iter().map(|unit| (Present::Unit, unit.unit_id, unit.name)));
            found.extend(roles.into_iter().map(|role| (Present::Role, role.role_id, role.name)));
            found.extend(unit_types.into_iter().map(|kind| (Present::UnitType, kind.type_id, kind.name)));
        }
        let mut statement = conn.prepare(
            "SELECT addon_id,COALESCE(NULLIF(display_name,''),name),manifest_json FROM addons WHERE is_enabled=1",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let (id, name): (String, String) = (row.get(0)?, row.get(1)?);
            // An addon whose forms cannot be read has none to offer.
            for form in forms_of_manifest(&row.get::<_, String>(2)?).unwrap_or_default() {
                found.push((Present::Form, format!("{id}/{}", form.id), name.clone()));
            }
            found.push((Present::Addon, id, name));
        }
        let mut statement = conn.prepare(
            "SELECT d.definition_id,d.name,v.version,v.model_sha256 FROM bpmn_definitions d \
             LEFT JOIN bpmn_versions v ON v.definition_id=d.definition_id WHERE d.org_id=?1 AND d.archived=0",
        )?;
        let mut rows = statement.query([org_id])?;
        while let Some(row) = rows.next()? {
            let (id, name): (String, String) = (row.get(0)?, row.get(1)?);
            if let Some(version) = row.get::<_, Option<u32>>(2)? {
                let content = Present::Version { content: row.get(3)? };
                found.push((content, format!("{id}@{version}"), format!("{name} ({version})")));
            }
            found.push((Present::Process, id, name));
        }
        Ok(found)
    })
}

/// Saves a carried process as a draft under its own number. A new one belongs to
/// `actor`; one that is here keeps its owner, its versions and its cases. `seen`
/// is the draft the change was compared with, None for a new process.
pub(crate) fn save_draft(
    pool: &DbPool,
    actor: &ProcessActor,
    definition_id: &str,
    name: &str,
    description: &str,
    model: &ProcessModel,
    seen: Option<&ProcessModel>,
) -> Result<()> {
    repository::check_draft(name, description, model)?;
    ensure!(Uuid::parse_str(definition_id).is_ok(), "invalid process number");
    let now = repository::now_ms()?;
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    repository::require_actor(&tx, actor)?;
    let here: Option<(String, bool, String)> = tx
        .query_row(
            "SELECT org_id,archived,model_json FROM bpmn_definitions WHERE definition_id=?1",
            [definition_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    match (here, seen) {
        (None, None) => {
            repository::insert_draft_on(&tx, actor, definition_id, name, description, model, now)?
        }
        (Some((org_id, archived, _)), _) if archived || org_id != actor.org_id => {
            bail!("import.process_closed")
        }
        (Some((_, _, held)), Some(seen)) if portable(&held)? == *seen => {
            tx.execute(
                "UPDATE bpmn_definitions SET name=?1,description=?2,model_json=?3, \
                 draft_revision=draft_revision+1,updated_at_ms=?4 WHERE definition_id=?5",
                params![name.trim(), description, serde_json::to_string(model)?, now, definition_id],
            )?;
        }
        _ => bail!("import.changed_here"),
    }
    tx.commit()?;
    Ok(())
}
