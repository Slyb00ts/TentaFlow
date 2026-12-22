// ============ File: storage.rs - Merge concurrent property edits and create owned notes from templates ============

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tentaflow_addon_sdk::{sql_query, sql_query_one, SqlValue};

use super::{Create, Edit, Props, View, MAX_FIELDS, MAX_ICON, MAX_NAME, MAX_STATUS, MAX_VALUE};
use crate::db::{self, UserCtx, WriteTarget};
use crate::errors::NotesError;
use crate::{index, ui, ui_workspace, vault, widgets::valid_note_id};

type Metadata = Map<String, Value>;

fn calendar_day(day: &str) -> bool {
    let b = day.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
    {
        return false;
    }
    let y = day[..4].parse::<u16>().unwrap_or_default();
    let m = day[5..7].parse::<u8>().unwrap_or_default();
    let d = day[8..].parse::<u8>().unwrap_or_default();
    let last = match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    y > 0 && (1..=last).contains(&d)
}

fn valid_text(value: &str, limit: usize) -> bool {
    !value.chars().any(char::is_control) && value.chars().count() <= limit
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && valid_text(name, MAX_NAME)
        && !matches!(
            name.to_lowercase().as_str(),
            "aliases"
                | "alias"
                | "title"
                | "tags"
                | "tag"
                | "icon"
                | "status"
                | "date"
                | "template"
                | "tentaflow_daily"
                | "tentaflow_attachments"
        )
}

fn validate(props: &Props) -> Result<(), NotesError> {
    let mut keys = BTreeSet::new();
    if !valid_text(&props.icon, MAX_ICON)
        || !valid_text(&props.status, MAX_STATUS)
        || (!props.date.is_empty() && !calendar_day(&props.date))
        || props.fields.len() > MAX_FIELDS
        || props.fields.iter().any(|(name, value)| {
            !valid_name(name) || !valid_text(value, MAX_VALUE) || !keys.insert(name.to_lowercase())
        })
    {
        return Err(NotesError::PropertiesInvalid);
    }
    Ok(())
}

fn metadata(raw: &str) -> Result<Metadata, NotesError> {
    serde_json::from_str(raw).map_err(|_| NotesError::PropertiesInvalid)
}

fn projection(data: &Metadata) -> Result<Props, NotesError> {
    let string = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into()
    };
    let fields = match data.get("properties") {
        None => Vec::new(),
        Some(Value::Object(p)) => p
            .iter()
            .map(|(key, value)| {
                let text = value.as_str().ok_or(NotesError::PropertiesInvalid)?;
                Ok((key.clone(), text.to_owned()))
            })
            .collect::<Result<_, NotesError>>()?,
        _ => return Err(NotesError::PropertiesInvalid),
    };
    let props = Props {
        icon: string("icon"),
        status: string("status"),
        date: string("date"),
        template: data.get("template").and_then(Value::as_bool) == Some(true),
        fields,
    };
    validate(&props)?;
    Ok(props)
}

fn write_projection(data: &mut Metadata, props: &Props) {
    for (name, value) in [
        ("icon", &props.icon),
        ("status", &props.status),
        ("date", &props.date),
    ] {
        if value.is_empty() {
            data.remove(name);
        } else {
            data.insert(name.into(), Value::String(value.clone()));
        }
    }
    if props.template {
        data.insert("template".into(), Value::Bool(true));
    } else {
        data.remove("template");
    }
    if props.fields.is_empty() {
        data.remove("properties");
    } else {
        data.insert(
            "properties".into(),
            Value::Object(
                props
                    .fields
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect(),
            ),
        );
    }
}

/// Keep complex YAML and fields that do not fit the editable projection
/// verbatim as values. They survive edits to the visible properties.
pub(crate) fn import_header(mut header: Metadata, stem: &str) -> String {
    let mut data = Metadata::new();
    // Wiki targets use the file stem. A YAML title can be different, and
    // changing it later must not rename the file on the next export.
    data.insert("vault_name".into(), Value::String(stem.into()));
    let mut props = Props::default();
    let mut names = BTreeSet::new();
    header.retain(|name, value| {
        let s = value.as_str().unwrap_or_default();
        match name.as_str() {
            "icon" if !s.is_empty() && valid_text(s, MAX_ICON) => props.icon = s.into(),
            "status" if !s.is_empty() && valid_text(s, MAX_STATUS) => props.status = s.into(),
            "date" if calendar_day(s) => props.date = s.into(),
            "template" if value.is_boolean() => props.template = value == &Value::Bool(true),
            "tentaflow_daily" if calendar_day(s) => {
                data.insert("daily".into(), Value::String(s.into()));
            }
            _ if props.fields.len() < MAX_FIELDS
                && value.is_string()
                && valid_name(name)
                && valid_text(s, MAX_VALUE)
                && names.insert(name.to_lowercase()) =>
            {
                props.fields.push((name.clone(), s.into()))
            }
            _ => return true,
        }
        false
    });
    write_projection(&mut data, &props);
    if !header.is_empty() {
        data.insert("frontmatter".into(), Value::Object(header));
    }
    Value::Object(data).to_string()
}

pub(crate) fn export_header(raw: &str) -> Result<Metadata, NotesError> {
    let mut data = metadata(raw)?;
    let props = projection(&data)?;
    let mut header = match data.remove("frontmatter") {
        Some(Value::Object(header)) => header,
        Some(_) => return Err(NotesError::PropertiesInvalid),
        None => Metadata::new(),
    };
    for key in ["icon", "status", "date", "template", "daily"] {
        if let Some(value) = data.remove(key) {
            let name = if key == "daily" {
                "tentaflow_daily"
            } else {
                key
            };
            header.insert(name.into(), value);
        }
    }
    for (name, value) in props.fields {
        header.insert(name, Value::String(value));
    }
    Ok(header)
}

fn merge<T: PartialEq + Clone>(before: &T, after: &T, current: &T) -> Result<T, NotesError> {
    if before == after {
        Ok(current.clone())
    } else if current == before || current == after {
        Ok(after.clone())
    } else {
        Err(NotesError::PropertiesChanged)
    }
}

/// The browser only sees fields it can edit. Diff those fields against its
/// snapshot so an unrelated tag edit or a second author survives this save.
fn edited(raw: &str, before: &Props, after: &Props) -> Result<String, NotesError> {
    validate(before)?;
    validate(after)?;
    let mut data = metadata(raw)?;
    let current = projection(&data)?;
    let fields = |props: &Props| props.fields.iter().cloned().collect::<BTreeMap<_, _>>();
    let (a, b, c) = (fields(before), fields(after), fields(&current));
    let mut merged = Vec::new();
    for key in a
        .keys()
        .chain(b.keys())
        .chain(c.keys())
        .collect::<BTreeSet<_>>()
    {
        if let Some(value) = merge(&a.get(key), &b.get(key), &c.get(key))? {
            merged.push((key.clone(), value.clone()));
        }
    }
    let result = Props {
        icon: merge(&before.icon, &after.icon, &current.icon)?,
        status: merge(&before.status, &after.status, &current.status)?,
        date: merge(&before.date, &after.date, &current.date)?,
        template: merge(&before.template, &after.template, &current.template)?,
        fields: merged,
    };
    validate(&result)?;
    if let Some(header) = data.get("frontmatter").and_then(Value::as_object) {
        if result
            .fields
            .iter()
            .any(|(name, _)| header.contains_key(name))
        {
            return Err(NotesError::PropertiesInvalid);
        }
    }
    if current == result {
        return Ok(raw.into());
    }
    write_projection(&mut data, &result);
    Ok(Value::Object(data).to_string())
}

fn active(ctx: &UserCtx, id: &str) -> Result<WriteTarget, NotesError> {
    if !valid_note_id(id) {
        return Err(NotesError::NotFound);
    }
    let target = db::write_target(ctx, id)?;
    if target.trashed || !target.can_read {
        return Err(NotesError::NotFound);
    }
    Ok(target)
}

pub(super) fn view(ctx: &UserCtx, id: &str) -> Result<View, NotesError> {
    let row = active(ctx, id)?;
    Ok(View {
        props: projection(&metadata(&row.props_json)?)?,
        editable: row.can_write,
        owner: row.is_owner,
    })
}

pub(super) fn writable(ctx: &UserCtx, edit: &Edit) -> Result<WriteTarget, NotesError> {
    let row = active(ctx, &edit.id)?;
    if !row.can_write || (!row.is_owner && edit.after.template != edit.before.template) {
        return Err(NotesError::NoWrite);
    }
    Ok(row)
}

pub(super) fn save(ctx: &UserCtx, edit: &Edit) -> Result<(), NotesError> {
    let row = writable(ctx, edit)?;
    let value = edited(&row.props_json, &edit.before, &edit.after)?;
    db::save_props(&row, &value)
}

pub(super) fn templates(ctx: &UserCtx, query: &str) -> Result<Vec<(String, String)>, NotesError> {
    db::check_size(Some(query), None)?;
    let rows = sql_query(
        "SELECT n.id, substr(v.title,1,512) FROM notes n JOIN note_view v ON v.note_id=n.id \
         WHERE n.owner_user_id=? AND n.deleted_at IS NULL AND n.purged_at IS NULL \
         AND CASE WHEN json_valid(n.props_json) THEN json_extract(n.props_json,'$.template') END=1 \
         AND instr(lower(v.title),lower(?))>0 ORDER BY v.title COLLATE NOCASE,n.id LIMIT 24",
        &[
            SqlValue::String(ctx.user_id.clone()),
            SqlValue::String(query.trim().into()),
        ],
    )
    .map_err(|e| NotesError::internal("templates", e))?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let id = row.first()?.as_str()?;
            let title = row.get(1)?.as_str()?;
            Some((
                id.into(),
                if title.is_empty() {
                    ui::tr("notes.workspace.untitled")
                } else {
                    title.into()
                },
            ))
        })
        .collect())
}

pub(super) fn template(ctx: &UserCtx, id: &str) -> Result<WriteTarget, NotesError> {
    let row = active(ctx, id)?;
    if !row.is_owner || !projection(&metadata(&row.props_json)?)?.template {
        return Err(NotesError::TemplateMissing);
    }
    if row.materialization_pending {
        return Err(NotesError::PropertiesChanged);
    }
    Ok(row)
}

fn existing_day(ctx: &UserCtx, day: &str) -> Result<Option<String>, NotesError> {
    let row = sql_query_one(
        "SELECT id,deleted_at FROM notes WHERE owner_user_id=? AND purged_at IS NULL \
        AND CASE WHEN json_valid(props_json) THEN json_extract(props_json,'$.daily') END=? \
        ORDER BY deleted_at IS NOT NULL,id LIMIT 1",
        &[
            SqlValue::String(ctx.user_id.clone()),
            SqlValue::String(day.into()),
        ],
    )
    .map_err(|e| NotesError::internal("daily note", e))?;
    let Some(row) = row else { return Ok(None) };
    if row.get(1).and_then(SqlValue::as_i64).is_some() {
        return Err(NotesError::DailyTrashed);
    }
    Ok(row.first().and_then(SqlValue::as_str).map(str::to_owned))
}

fn daily(ctx: &UserCtx, day: &str, folder_id: Option<String>) -> Result<String, NotesError> {
    if let Some(id) = existing_day(ctx, day)? {
        return Ok(id);
    }
    // Concurrent tabs on different nodes must choose the same primary key.
    // A purged document retains its tombstone and must never be revived.
    let org = db::org_id()?;
    let mut generation = 0u32;
    let id = loop {
        let mut digest = Sha256::new();
        for part in ["daily", &org, &ctx.user_id, day] {
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part.as_bytes());
        }
        digest.update(generation.to_le_bytes());
        let id = format!("note_{}", hex::encode(&digest.finalize()[..16]));
        let purged = sql_query_one(
            "SELECT 1 FROM notes WHERE id=? AND owner_user_id=? AND purged_at IS NOT NULL",
            &[
                SqlValue::String(id.clone()),
                SqlValue::String(ctx.user_id.clone()),
            ],
        )
        .map_err(|e| NotesError::internal("daily tombstone", e))?;
        if purged.is_none() {
            break id;
        }
        generation = generation
            .checked_add(1)
            .ok_or(NotesError::PropertiesInvalid)?;
    };
    let note = db::NewNote {
        title: day.into(),
        folder_id,
        props_json: json!({"daily":day,"date":day}).to_string(),
        ..Default::default()
    };
    if let Err(e) = db::create_doc(ctx, &id, &note) {
        return existing_day(ctx, day)?.ok_or(e);
    }
    ui_workspace::publish_change(ctx, &id);
    Ok(id)
}

pub(super) fn create(ctx: &UserCtx, request: Create) -> Result<Option<String>, NotesError> {
    let Create {
        source,
        day,
        title,
        folder,
    } = request;
    if !calendar_day(&day) {
        return Err(NotesError::PropertiesInvalid);
    }
    if source == "daily" {
        return daily(ctx, &day, folder).map(Some);
    }
    let title = title.trim().to_owned();
    if title.is_empty() {
        return Err(NotesError::EmptyNote);
    }
    db::check_size(Some(&title), None)?;
    let expand = |input: &str| input.replace("{{date}}", &day).replace("{{title}}", &title);
    if matches!(source.as_str(), "meeting" | "project") {
        let note = db::NewNote {
            content: expand(&ui::tr(&format!("notes.templates.{source}_body"))),
            title,
            folder_id: folder,
            props_json: json!({"date":day}).to_string(),
            ..Default::default()
        };
        let id = db::create_note(ctx, note)?;
        ui_workspace::publish_change(ctx, &id);
        return Ok(Some(id));
    }
    let original = template(ctx, &source)?;
    let mut props = metadata(&original.props_json)?;
    props.remove("daily");
    props.remove("template");
    props.remove("vault_name");
    if let Some(frontmatter) = props.get_mut("frontmatter").and_then(Value::as_object_mut) {
        for name in ["title", "alias", "aliases"] {
            frontmatter.remove(name);
        }
    }
    let note = db::NewNote {
        content: expand(&original.content),
        title,
        folder_id: folder,
        tags: index::explicit_tags(&original.props_json),
        props_json: Value::Object(props).to_string(),
    };
    vault::from_template(ctx, &original, note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    #[test]
    fn concurrent_metadata_edits_keep_tags_typed_frontmatter_and_unrelated_fields() {
        let original = json!({"status":"open", "date":"2024-02-29", "icon":"🌙","alias":["A","B"],
            "template":true,"Project":"Notes","nested":{"enabled":false},"count":34});
        let raw = import_header(original.as_object().unwrap().clone(), "Plan");
        assert_eq!(Value::Object(export_header(&raw).unwrap()), original);
        let before = projection(&metadata(&raw).unwrap()).unwrap();
        let other = Props {
            status: "closed".into(),
            fields: vec![("Project".into(), "Sync".into())],
            ..before.clone()
        };
        let updated =
            db::props_with_tags_of(&edited(&raw, &before, &other).unwrap(), &["keep".into()]);
        let mine = Props {
            icon: "🌕".into(),
            date: "2025-03-01".into(),
            fields: vec![
                ("Project".into(), "Notes".into()),
                ("Owner".into(), "Ola".into()),
            ],
            ..before.clone()
        };
        let saved = edited(&updated, &before, &mine).unwrap();
        assert_eq!(index::explicit_tags(&saved), ["keep"]);
        assert_eq!(metadata(&saved).unwrap()["vault_name"], "Plan");
        let header = export_header(&saved).unwrap();
        assert_eq!(header["nested"], original["nested"]);
        assert_eq!(header["count"], 34);
        assert_eq!(header["status"], "closed");
        assert_eq!(header["Project"], "Sync");
        assert_eq!(header["Owner"], "Ola");
        assert_eq!(header["date"], "2025-03-01");
        assert_eq!(header["icon"], "🌕");
        assert_eq!(
            edited(
                &saved,
                &before,
                &Props {
                    status: "blocked".into(),
                    ..before.clone()
                }
            ),
            Err(NotesError::PropertiesChanged)
        );
        assert_eq!(
            edited(
                &saved,
                &before,
                &Props {
                    date: "2025-02-29".into(),
                    ..before.clone()
                }
            ),
            Err(NotesError::PropertiesInvalid)
        );
    }

    #[test]
    fn losing_write_access_invalidates_the_prepared_property_transaction() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "note_a", "owner", "Title", "Body");
        conn.execute_batch(
            "INSERT INTO note_shares(note_id,subject_type,subject_id,access,created_by,created_at)
            VALUES('note_a','user','editor','write','owner',1);",
        )
        .unwrap();
        let seq = testdb::scalar_i64(&conn, "SELECT feed_seq FROM notes WHERE id='note_a'");
        let guard = db::props_guard_stmt("note_a", seq);
        testdb::exec(&conn, &guard);
        conn.execute_batch("UPDATE note_shares SET revoked=1 WHERE note_id='note_a';")
            .unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let err = tx
            .execute(&guard.0, rusqlite::params_from_iter(testdb::bind(&guard.1)))
            .unwrap_err();
        assert!(err.to_string().contains("stale note properties"));
    }
}
