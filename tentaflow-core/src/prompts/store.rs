// =============================================================================
// File: prompts/store.rs - prompts and their versions in the database
// Purpose: every save, also a return to an older text, adds a version and moves
//          the prompt to it; no version is ever changed. Both rows are captured
//          for the paired servers in the same transaction, the prompt first, so
//          a version never arrives before the prompt it belongs to.
// =============================================================================

use std::collections::{BTreeMap, HashMap};

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use super::usage::{Place, Pointers, Use};
use crate::db::DbPool;
use crate::sync::core_registry::CoreSyncResourceKind as Kind;
use crate::sync::ledger::FieldValue;
use crate::sync::runtime::SqlWriteAction;

#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub id: String,
    /// What a reader asks for together with a language. Equal to `id` for a
    /// prompt a person made.
    pub key: String,
    pub language: String,
    pub name: String,
    pub description: String,
    pub content: String,
    pub version: i64,
    pub version_id: String,
    /// Follows the text of the installed TentaFlow until a person edits it.
    pub is_system: bool,
    pub updated_at: String,
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Version {
    #[serde(flatten)]
    pub info: VersionInfo,
    pub content: String,
}

/// What the history says about a version, without its text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub id: String,
    pub prompt_id: String,
    pub version: i64,
    pub name: String,
    pub description: String,
    pub note: String,
    pub restored_from: Option<String>,
    pub created_at: String,
    /// An account and a server of this mesh, so neither goes to another one.
    #[serde(skip)]
    pub created_by: Option<String>,
    #[serde(skip)]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Draft<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub content: &'a str,
    pub note: &'a str,
}

/// Who writes, and on which server.
#[derive(Debug, Clone, Copy)]
pub struct Author<'a> {
    pub user_id: Option<&'a str>,
    pub node_id: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("the prompt no longer exists")]
    NotFound,
    /// Somebody saved another version since this one was read.
    #[error("a newer version of the prompt was saved in the meantime")]
    Outdated(Box<Version>),
    /// The prompt here is no longer the one a carried text was compared with.
    #[error("the prompt changed in the meantime")]
    Moved,
    #[error("nothing was changed in the prompt")]
    Unchanged,
    #[error("the prompt is used in {} places, {} more could not be read", .uses.len(), .unread.len())]
    InUse { uses: Vec<Use>, unread: Vec<Place> },
    #[error(transparent)]
    Database(#[from] anyhow::Error),
}

impl From<rusqlite::Error> for WriteError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error.into())
    }
}

const PROMPT_COLS: &str = "id, prompt_id, language, name, description, content, version, \
     version_id, is_system, updated_at, updated_by";
const INFO_COLS: &str = "id, prompt_id, version, name, description, note, restored_from, \
     created_at, created_by, node_id";

fn row_to_prompt(r: &rusqlite::Row<'_>) -> rusqlite::Result<Prompt> {
    Ok(Prompt {
        id: r.get(0)?,
        key: r.get(1)?,
        language: r.get(2)?,
        name: r.get(3)?,
        description: r.get(4)?,
        content: r.get(5)?,
        version: r.get(6)?,
        version_id: r.get(7)?,
        is_system: r.get(8)?,
        updated_at: r.get(9)?,
        updated_by: r.get(10)?,
    })
}

fn row_to_info(r: &rusqlite::Row<'_>) -> rusqlite::Result<VersionInfo> {
    Ok(VersionInfo {
        id: r.get(0)?,
        prompt_id: r.get(1)?,
        version: r.get(2)?,
        name: r.get(3)?,
        description: r.get(4)?,
        note: r.get(5)?,
        restored_from: r.get(6)?,
        created_at: r.get(7)?,
        created_by: r.get(8)?,
        node_id: r.get(9)?,
    })
}

/// A row of `INFO_COLS` with the text after them.
fn row_to_version(r: &rusqlite::Row<'_>) -> rusqlite::Result<Version> {
    Ok(Version {
        info: row_to_info(r)?,
        content: r.get(10)?,
    })
}

fn reader(pool: &DbPool) -> Result<impl std::ops::Deref<Target = Connection> + '_> {
    pool.read().map_err(|e| anyhow!("db read: {e}"))
}

pub fn list(pool: &DbPool) -> Result<Vec<Prompt>> {
    let conn = reader(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {PROMPT_COLS} FROM prompts ORDER BY name COLLATE NOCASE, language, id"
    ))?;
    let rows = stmt
        .query_map([], row_to_prompt)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn prompt_row(conn: &Connection, id: &str) -> rusqlite::Result<Option<Prompt>> {
    conn.prepare_cached(&format!("SELECT {PROMPT_COLS} FROM prompts WHERE id = ?1"))?
        .query_row([id], row_to_prompt)
        .optional()
}

fn version_row(conn: &Connection, id: &str) -> rusqlite::Result<Option<Version>> {
    conn.prepare_cached(&format!(
        "SELECT {INFO_COLS}, content FROM prompt_versions WHERE id = ?1"
    ))?
    .query_row([id], row_to_version)
    .optional()
}

pub fn get(pool: &DbPool, id: &str) -> Result<Option<Prompt>> {
    Ok(prompt_row(&*reader(pool)?, id)?)
}

/// The prompt a program asks for by its key, in `language` or else in Polish.
pub fn find(pool: &DbPool, key: &str, language: &str) -> Result<Option<Prompt>> {
    let conn = reader(pool)?;
    let found = conn
        .prepare_cached(&format!(
            "SELECT {PROMPT_COLS} FROM prompts WHERE prompt_id = ?1 AND language IN (?2, 'pl') \
             ORDER BY language = ?2 DESC LIMIT 1"
        ))?
        .query_row([key, language], row_to_prompt)
        .optional()?;
    Ok(found)
}

/// The prompt a flow block points at: by its id, or by the key a flow made before
/// prompts had ids of their own still carries.
pub fn resolve(pool: &DbPool, reference: &str) -> Result<Option<Prompt>> {
    match get(pool, reference)? {
        Some(prompt) => Ok(Some(prompt)),
        None => find(pool, reference, "pl"),
    }
}

/// Every version of a prompt, the newest first.
pub fn versions(pool: &DbPool, prompt_id: &str) -> Result<Vec<VersionInfo>> {
    let conn = reader(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {INFO_COLS} FROM prompt_versions WHERE prompt_id = ?1 \
         ORDER BY version DESC, created_at DESC, id"
    ))?;
    let rows = stmt
        .query_map([prompt_id], row_to_info)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// The number of every version of a prompt, by the id of the version.
pub fn numbers(pool: &DbPool, prompt_id: &str) -> Result<HashMap<String, u32>> {
    let conn = reader(pool)?;
    let mut stmt =
        conn.prepare_cached("SELECT id, version FROM prompt_versions WHERE prompt_id = ?1")?;
    let rows = stmt
        .query_map([prompt_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn version(pool: &DbPool, prompt_id: &str, version_id: &str) -> Result<Option<Version>> {
    let found = version_row(&*reader(pool)?, version_id)?;
    Ok(found.filter(|version| version.info.prompt_id == prompt_id))
}

/// The text a flow block asked for: the newest one, or that of a fixed version.
/// `None` when there is no such prompt; a missing version of an existing prompt
/// is an error, because another text must never be used in its place.
pub fn text(pool: &DbPool, reference: &str, version_id: Option<&str>) -> Result<Option<String>> {
    let Some(prompt) = resolve(pool, reference)? else {
        return Ok(None);
    };
    let Some(wanted) = version_id.filter(|v| *v != super::LATEST) else {
        return Ok(Some(prompt.content));
    };
    match version(pool, &prompt.id, wanted)? {
        Some(version) => Ok(Some(version.content)),
        None => Err(anyhow!(
            "the chosen version of the prompt '{}' does not exist on this server",
            prompt.name
        )),
    }
}

// ---- Writes --------------------------------------------------------------

fn s(value: &str) -> FieldValue {
    FieldValue::String(value.to_string())
}

fn opt(value: Option<&str>) -> FieldValue {
    value.map(s).unwrap_or(FieldValue::Null)
}

fn capture(
    tx: &Transaction<'_>,
    kind: Kind,
    id: &str,
    action: SqlWriteAction,
    fields: BTreeMap<String, FieldValue>,
    actor: Option<&str>,
) -> Result<()> {
    crate::db::repository::record_core_capture_for_org_tx(
        tx,
        kind,
        crate::services::org::DEFAULT_ORG_ID,
        id,
        action,
        fields,
        actor.map(str::to_string),
    )?;
    Ok(())
}

fn prompt_fields(prompt: &Prompt) -> BTreeMap<String, FieldValue> {
    BTreeMap::from([
        ("prompt_id".into(), s(&prompt.key)),
        ("language".into(), s(&prompt.language)),
        ("name".into(), s(&prompt.name)),
        ("description".into(), s(&prompt.description)),
        ("content".into(), s(&prompt.content)),
        ("version".into(), FieldValue::I64(prompt.version)),
        ("version_id".into(), s(&prompt.version_id)),
        ("updated_at".into(), s(&prompt.updated_at)),
        ("updated_by".into(), opt(prompt.updated_by.as_deref())),
    ])
}

fn version_fields(Version { info, content }: &Version) -> BTreeMap<String, FieldValue> {
    BTreeMap::from([
        ("prompt_id".into(), s(&info.prompt_id)),
        ("version".into(), FieldValue::I64(info.version)),
        ("name".into(), s(&info.name)),
        ("description".into(), s(&info.description)),
        ("content".into(), s(content)),
        ("note".into(), s(&info.note)),
        ("restored_from".into(), opt(info.restored_from.as_deref())),
        ("created_at".into(), s(&info.created_at)),
        ("created_by".into(), opt(info.created_by.as_deref())),
        ("node_id".into(), opt(info.node_id.as_deref())),
    ])
}

/// Writes a prompt as it stands, over the row that carries its id.
pub(crate) fn put_prompt(conn: &Connection, prompt: &Prompt) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO prompts (id, prompt_id, language, name, description, content, version, \
                              version_id, is_system, updated_at, updated_by) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description, \
             content = excluded.content, version = excluded.version, \
             version_id = excluded.version_id, is_system = excluded.is_system, \
             updated_at = excluded.updated_at, updated_by = excluded.updated_by",
        params![
            prompt.id,
            prompt.key,
            prompt.language,
            prompt.name,
            prompt.description,
            prompt.content,
            prompt.version,
            prompt.version_id,
            prompt.is_system,
            prompt.updated_at,
            prompt.updated_by,
        ],
    )
}

/// Adds a version. One already here keeps its text: a version never changes.
pub(crate) fn put_version(
    conn: &Connection,
    Version { info, content }: &Version,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT OR IGNORE INTO prompt_versions (id, prompt_id, version, name, description, content, \
                                                note, restored_from, created_at, created_by, node_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            info.id,
            info.prompt_id,
            info.version,
            info.name,
            info.description,
            content,
            info.note,
            info.restored_from,
            info.created_at,
            info.created_by,
            info.node_id,
        ],
    )
}

fn add_version(
    tx: &Transaction<'_>,
    prompt: Prompt,
    note: &str,
    restored_from: Option<&str>,
    author: Author<'_>,
    action: SqlWriteAction,
) -> Result<Prompt> {
    let version = Version {
        info: VersionInfo {
            id: prompt.version_id.clone(),
            prompt_id: prompt.id.clone(),
            version: prompt.version,
            name: prompt.name.clone(),
            description: prompt.description.clone(),
            note: note.to_string(),
            restored_from: restored_from.map(str::to_string),
            created_at: prompt.updated_at.clone(),
            created_by: prompt.updated_by.clone(),
            node_id: Some(author.node_id.to_string()),
        },
        content: prompt.content.clone(),
    };
    put_prompt(tx, &prompt)?;
    put_version(tx, &version)?;
    capture(
        tx,
        Kind::Prompt,
        &prompt.id,
        action,
        prompt_fields(&prompt),
        author.user_id,
    )?;
    capture(
        tx,
        Kind::PromptVersion,
        &version.info.id,
        SqlWriteAction::Insert,
        version_fields(&version),
        author.user_id,
    )?;
    Ok(prompt)
}

fn now(conn: &Connection) -> rusqlite::Result<String> {
    conn.query_row("SELECT datetime('now')", [], |r| r.get(0))
}

pub fn create(pool: &DbPool, draft: Draft<'_>, author: Author<'_>) -> Result<Prompt> {
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    let prompt = create_tx(&tx, draft, author)?;
    tx.commit()?;
    Ok(prompt)
}

/// `create` within a write of the caller.
pub(crate) fn create_tx(
    tx: &Transaction<'_>,
    draft: Draft<'_>,
    author: Author<'_>,
) -> Result<Prompt> {
    let id = uuid::Uuid::new_v4().to_string();
    let prompt = Prompt {
        key: id.clone(),
        id,
        language: String::new(),
        name: draft.name.to_string(),
        description: draft.description.to_string(),
        content: draft.content.to_string(),
        version: 1,
        version_id: uuid::Uuid::new_v4().to_string(),
        is_system: false,
        updated_at: now(tx)?,
        updated_by: author.user_id.map(str::to_string),
    };
    add_version(tx, prompt, draft.note, None, author, SqlWriteAction::Insert)
}

/// Saves an edited text as the next version.
pub fn update(
    pool: &DbPool,
    id: &str,
    base_version_id: &str,
    draft: Draft<'_>,
    author: Author<'_>,
) -> Result<Prompt, WriteError> {
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    let prompt = update_tx(&tx, id, base_version_id, draft, author)?;
    tx.commit()?;
    Ok(prompt)
}

/// `update` within a write of the caller.
pub(crate) fn update_tx(
    tx: &Transaction<'_>,
    id: &str,
    base_version_id: &str,
    draft: Draft<'_>,
    author: Author<'_>,
) -> Result<Prompt, WriteError> {
    next_version(tx, id, base_version_id, author, |_, current| {
        if (
            current.name.as_str(),
            current.description.as_str(),
            current.content.as_str(),
        ) == (draft.name, draft.description, draft.content)
        {
            return Err(WriteError::Unchanged);
        }
        Ok((
            [draft.name, draft.description, draft.content].map(str::to_string),
            draft.note.to_string(),
            None,
        ))
    })
}

/// Brings back an older version as the next one.
pub fn restore(
    pool: &DbPool,
    id: &str,
    version_id: &str,
    base_version_id: &str,
    author: Author<'_>,
) -> Result<Prompt, WriteError> {
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    let prompt = next_version(&tx, id, base_version_id, author, |tx, current| {
        let Version { info, content } = version_row(tx, version_id)?
            .filter(|version| version.info.prompt_id == id)
            .ok_or(WriteError::NotFound)?;
        if info.id == current.version_id {
            return Err(WriteError::Unchanged);
        }
        Ok((
            [info.name, info.description, content],
            String::new(),
            Some(info.id),
        ))
    })?;
    tx.commit()?;
    Ok(prompt)
}

/// Takes over a prompt of another server under the ids it has there, so a block
/// that holds on to one of `versions` finds it here. Its newest text becomes the
/// newest one here; what is here stays in the history. `seen` is the newest
/// version here the caller compared it with.
pub fn bring(
    pool: &DbPool,
    incoming: Version,
    key: &str,
    language: &str,
    versions: Vec<Version>,
    seen: Option<&str>,
    author: Author<'_>,
) -> Result<Prompt, WriteError> {
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    let current = prompt_row(&tx, &incoming.info.prompt_id)?;
    let held = current.as_ref().map(|prompt| prompt.version_id.as_str());
    if held != seen {
        return Err(WriteError::Moved);
    }
    let Version { info, content } = incoming;
    let mut prompt = Prompt {
        id: info.prompt_id,
        key: key.to_string(),
        language: language.to_string(),
        name: info.name,
        description: info.description,
        content,
        version: info.version,
        version_id: info.id,
        is_system: false,
        updated_at: now(&tx)?,
        updated_by: author.user_id.map(str::to_string),
    };
    let saved = match current {
        None => add_version(
            &tx,
            prompt,
            &info.note,
            None,
            author,
            SqlWriteAction::Insert,
        )?,
        Some(current)
            if [&current.name, &current.description, &current.content]
                == [&prompt.name, &prompt.description, &prompt.content] =>
        {
            current
        }
        Some(current) => {
            take_shipped_along(&tx, &current, author)?;
            let mut restored_from = None;
            if let Some(held) = version_row(&tx, &prompt.version_id)? {
                // Two servers can have different texts under the id an upgrade gave them.
                restored_from = (held.content == prompt.content).then_some(held.info.id);
                prompt.version_id = uuid::Uuid::new_v4().to_string();
            }
            prompt.version = next_number(&tx, &current)?;
            let from = restored_from.as_deref();
            add_version(
                &tx,
                prompt,
                &info.note,
                from,
                author,
                SqlWriteAction::Update,
            )?
        }
    };
    for mut version in versions {
        // Accounts of the other server mean nobody here.
        version.info.created_by = author.user_id.map(str::to_string);
        version.info.node_id = Some(author.node_id.to_string());
        version.info.prompt_id = saved.id.clone();
        if put_version(&tx, &version)? == 1 {
            capture(
                &tx,
                Kind::PromptVersion,
                &version.info.id,
                SqlWriteAction::Insert,
                version_fields(&version),
                author.user_id,
            )?;
        }
    }
    tx.commit()?;
    Ok(saved)
}

/// The first edit of a text TentaFlow ships takes that text along: a server with
/// another release does not have it to go back to.
fn take_shipped_along(tx: &Transaction<'_>, current: &Prompt, author: Author<'_>) -> Result<()> {
    if current.is_system {
        if let Some(shipped) = version_row(tx, &current.version_id)? {
            capture(
                tx,
                Kind::PromptVersion,
                &shipped.info.id,
                SqlWriteAction::Insert,
                version_fields(&shipped),
                author.user_id,
            )?;
        }
    }
    Ok(())
}

/// A version from a paired server may carry a number above the current one.
fn next_number(tx: &Transaction<'_>, current: &Prompt) -> rusqlite::Result<i64> {
    let highest: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM prompt_versions WHERE prompt_id = ?1",
        [&current.id],
        |r| r.get(0),
    )?;
    Ok(highest.max(current.version) + 1)
}

type NextText = ([String; 3], String, Option<String>);

fn next_version(
    tx: &Transaction<'_>,
    id: &str,
    base_version_id: &str,
    author: Author<'_>,
    next: impl FnOnce(&Transaction<'_>, &Prompt) -> Result<NextText, WriteError>,
) -> Result<Prompt, WriteError> {
    let current = prompt_row(tx, id)?.ok_or(WriteError::NotFound)?;
    if current.version_id != base_version_id {
        let latest = version_row(tx, &current.version_id)?.ok_or_else(|| {
            anyhow!("the newest version of the prompt has not reached this server yet")
        })?;
        return Err(WriteError::Outdated(Box::new(latest)));
    }
    let ([name, description, content], note, restored_from) = next(tx, &current)?;
    take_shipped_along(tx, &current, author)?;
    let prompt = Prompt {
        name,
        description,
        content,
        version: next_number(tx, &current)?,
        version_id: uuid::Uuid::new_v4().to_string(),
        is_system: false,
        updated_at: now(tx)?,
        updated_by: author.user_id.map(str::to_string),
        ..current
    };
    Ok(add_version(
        tx,
        prompt,
        &note,
        restored_from.as_deref(),
        author,
        SqlWriteAction::Update,
    )?)
}

/// Deletes a prompt nobody uses, with its history. The places are read in the
/// same transaction, so a flow saved a moment ago is seen.
pub fn delete(pool: &DbPool, id: &str, actor: Option<&str>) -> Result<Prompt, WriteError> {
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    let prompt = prompt_row(&tx, id)?.ok_or(WriteError::NotFound)?;
    let pointers = Pointers::read(&tx)?;
    let uses = pointers.of(&prompt);
    if !(uses.is_empty() && pointers.unread.is_empty()) {
        return Err(WriteError::InUse {
            uses,
            unread: pointers.unread,
        });
    }
    remove(&tx, id)?;
    let fields = BTreeMap::from([("id".to_string(), s(id))]);
    capture(&tx, Kind::Prompt, id, SqlWriteAction::Delete, fields, actor)?;
    tx.commit()?;
    Ok(prompt)
}

/// Removes a prompt somebody deleted on a paired server. One that a process of this
/// server works with stays: processes do not travel, so nobody there could see it.
pub(crate) fn remove_as_told(tx: &Transaction<'_>, id: &str) -> Result<usize> {
    if let Some(prompt) = prompt_row(tx, id)? {
        let pointers = Pointers::read(tx)?;
        if !(pointers.of(&prompt).is_empty() && pointers.unread.is_empty()) {
            tracing::warn!(prompt = %id, "a prompt deleted on a paired server is, or may be, still in use here and stays");
            return Ok(0);
        }
    }
    Ok(remove(tx, id)?)
}

/// Removes a prompt and every version of it.
fn remove(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<usize> {
    tx.execute("DELETE FROM prompt_versions WHERE prompt_id = ?1", [id])?;
    tx.execute("DELETE FROM prompts WHERE id = ?1", [id])
}

/// Captures what this server holds again, for a ledger that starts anew. The
/// texts TentaFlow ships are left out: every server has the same ones.
pub(crate) fn reseed(tx: &Transaction<'_>, kind: Kind) -> Result<usize> {
    let mut emitted = 0;
    match kind {
        Kind::Prompt => {
            let rows: Vec<Prompt> = tx
                .prepare(&format!(
                    "SELECT {PROMPT_COLS} FROM prompts WHERE is_system = 0"
                ))?
                .query_map([], row_to_prompt)?
                .collect::<rusqlite::Result<_>>()?;
            for row in rows {
                capture(
                    tx,
                    kind,
                    &row.id,
                    SqlWriteAction::Insert,
                    prompt_fields(&row),
                    None,
                )?;
                emitted += 1;
            }
        }
        Kind::PromptVersion => {
            let rows: Vec<Version> = tx
                .prepare(&format!(
                    "SELECT {INFO_COLS}, content FROM prompt_versions \
                     WHERE prompt_id IN (SELECT id FROM prompts WHERE is_system = 0)"
                ))?
                .query_map([], row_to_version)?
                .collect::<rusqlite::Result<_>>()?;
            for row in rows {
                capture(
                    tx,
                    kind,
                    &row.info.id,
                    SqlWriteAction::Insert,
                    version_fields(&row),
                    None,
                )?;
                emitted += 1;
            }
        }
        other => return Err(anyhow!("{other:?} is not a table of the prompt library")),
    }
    Ok(emitted)
}

/// Keeps a prompt TentaFlow ships at the text of the installed release, until a
/// person edits it. Its version id comes from the text, so every server names
/// the same version the same way.
pub(crate) fn seed(
    conn: &Connection,
    key: &str,
    language: &str,
    name: &str,
    description: &str,
    content: &str,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    let id = format!("{key}:{language}");
    let digest = hex::encode(Sha256::digest(serde_json::to_vec(&[
        name,
        description,
        content,
    ])?));
    let version_id = format!("{id}:{}", &digest[..16]);
    let current = prompt_row(conn, &id)?;
    if current
        .as_ref()
        .is_some_and(|prompt| !prompt.is_system || prompt.version_id == version_id)
    {
        return Ok(());
    }
    // A release that goes back to an earlier text goes back to its version too.
    let version = match version_row(conn, &version_id)? {
        Some(known) => known.info.version,
        None => current.map_or(1, |prompt| prompt.version + 1),
    };
    let updated_at = now(conn)?;
    let prompt = Prompt {
        id: id.clone(),
        key: key.to_string(),
        language: language.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        content: content.to_string(),
        version,
        version_id: version_id.clone(),
        is_system: true,
        updated_at: updated_at.clone(),
        updated_by: None,
    };
    put_prompt(conn, &prompt)?;
    put_version(
        conn,
        &Version {
            info: VersionInfo {
                id: version_id,
                prompt_id: id,
                version,
                name: prompt.name,
                description: prompt.description,
                note: String::new(),
                restored_from: None,
                created_at: updated_at,
                created_by: None,
                node_id: None,
            },
            content: prompt.content,
        },
    )?;
    Ok(())
}
