// =============================================================================
// File: documents/store.rs - purposes, templates, brand kit and their files
// Purpose: the database side of document generation. Every write of a
//          replicated table records its Sync Ledger capture in the same
//          transaction (full row, LWW on the receiver), and a stored file is
//          written content-addressed into the node blob store and ledgered as
//          `core.blob` chunks routed like its `document_files` row, so a phone
//          receives the template bytes together with the template. Generated
//          documents are node-local history.
// =============================================================================

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::db::DbPool;
use crate::sync::core_registry::CoreSyncResourceKind as Kind;
use crate::sync::ledger::FieldValue;
use crate::sync::runtime::SqlWriteAction;

use super::brand::BrandKit;
use super::spec::Format;

/// Blob id prefix of a document file; the sync runtime routes these chunks to
/// the targets of the `core.document_file` row with the same hash.
pub const DOCUMENT_FILE_BLOB_PREFIX: &str = "document-file:";

/// Largest template, font or logo accepted.
pub const MAX_FILE_BYTES: usize = 40 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Template,
    Font,
    Logo,
}

impl FileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Template => "template",
            Self::Font => "font",
            Self::Logo => "logo",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Purpose {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub skill_name: Option<String>,
    pub formats: Vec<Format>,
    pub group_ids: Vec<String>,
    pub enabled: bool,
    pub sort_order: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    pub id: String,
    pub org_id: String,
    pub purpose_id: String,
    pub format: Format,
    pub version: i64,
    pub file_sha256: String,
    pub file_name: String,
    pub size_bytes: i64,
    /// Role (`SlideRole::as_str`) -> layout part name, PPTX only.
    pub layout_map: BTreeMap<String, String>,
    pub uploaded_at: String,
    pub uploaded_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Generated {
    pub id: String,
    pub org_id: String,
    pub user_id: Option<String>,
    pub purpose_id: Option<String>,
    pub template_id: Option<String>,
    pub format: Format,
    pub title: String,
    pub file_name: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub source: String,
    pub session_id: Option<String>,
    pub created_at: String,
}

fn s(value: &str) -> FieldValue {
    FieldValue::String(value.to_string())
}

fn opt(value: Option<&str>) -> FieldValue {
    value.map(s).unwrap_or(FieldValue::Null)
}

fn capture(
    tx: &rusqlite::Transaction<'_>,
    kind: Kind,
    org_id: &str,
    resource_id: &str,
    action: SqlWriteAction,
    fields: BTreeMap<String, FieldValue>,
    actor: Option<&str>,
) -> Result<()> {
    crate::db::repository::record_core_capture_for_org_tx(
        tx,
        kind,
        org_id,
        resource_id.to_string(),
        action,
        fields,
        actor.map(str::to_string),
    )?;
    Ok(())
}

fn formats_json(formats: &[Format]) -> String {
    serde_json::to_string(&formats.iter().map(|f| f.as_str()).collect::<Vec<_>>())
        .unwrap_or_else(|_| "[]".into())
}

fn parse_formats(json: &str) -> Vec<Format> {
    serde_json::from_str::<Vec<String>>(json)
        .unwrap_or_default()
        .iter()
        .filter_map(|f| Format::parse(f))
        .collect()
}

// ---- Files ---------------------------------------------------------------

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Where the bytes of a stored file live: the node blob store layout the
/// sync receiver reassembles replicated chunks into.
pub fn file_path(sha256: &str) -> Result<PathBuf> {
    if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(anyhow!("invalid file hash"));
    }
    Ok(crate::paths::blobs_dir()
        .join(&sha256[0..2])
        .join(&sha256[2..4])
        .join(format!("{sha256}.bin")))
}

/// The bytes of a stored file, or `None` when they have not reached this
/// node yet (the row replicates before its chunks finish).
pub fn read_file(sha256: &str) -> Result<Option<Vec<u8>>> {
    let path = file_path(sha256)?;
    match std::fs::read(&path) {
        Ok(bytes) => {
            if sha256_hex(&bytes) != sha256 {
                return Err(anyhow!("stored file {sha256} is damaged"));
            }
            Ok(Some(bytes))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow!("read document file: {e}")),
    }
}

/// Stores a file: bytes into the blob store, its row (replicated) and the
/// ledger chunks of its bytes. Storing the same bytes twice is a no-op.
pub fn put_file(
    pool: &DbPool,
    org_id: &str,
    kind: FileKind,
    file_name: &str,
    mime: &str,
    bytes: &[u8],
    actor: Option<&str>,
) -> Result<String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(anyhow!(
            "file larger than {} MB",
            MAX_FILE_BYTES / 1024 / 1024
        ));
    }
    let sha = sha256_hex(bytes);
    let path = file_path(&sha)?;
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).context("create blob directory")?;
        }
        let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, bytes).context("write document file")?;
        std::fs::rename(&tmp, &path).context("store document file")?;
    }
    let inserted = {
        let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
        let tx = conn.transaction()?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO document_files (sha256, org_id, kind, file_name, mime, size_bytes, created_by) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![sha, org_id, kind.as_str(), file_name, mime, bytes.len() as i64, actor],
        )?;
        if inserted > 0 {
            let mut fields = BTreeMap::new();
            fields.insert("org_id".into(), s(org_id));
            fields.insert("kind".into(), s(kind.as_str()));
            fields.insert("file_name".into(), s(file_name));
            fields.insert("mime".into(), s(mime));
            fields.insert("size_bytes".into(), FieldValue::I64(bytes.len() as i64));
            fields.insert("created_by".into(), opt(actor));
            capture(
                &tx,
                Kind::DocumentFile,
                org_id,
                &sha,
                SqlWriteAction::Insert,
                fields,
                actor,
            )?;
        }
        tx.commit()?;
        inserted > 0
    };
    if inserted {
        ledger_file_bytes(pool, org_id, &sha, mime, bytes.len() as u64, &path, actor)?;
    }
    Ok(sha)
}

fn ledger_file_bytes(
    pool: &DbPool,
    org_id: &str,
    sha: &str,
    mime: &str,
    size: u64,
    path: &std::path::Path,
    actor: Option<&str>,
) -> Result<()> {
    let capture = crate::sync::blob_capture::BlobWriteCapture::new(
        org_id,
        &format!("{DOCUMENT_FILE_BLOB_PREFIX}{sha}"),
        sha,
        mime,
        size,
        path.to_string_lossy().to_string(),
        actor.map(str::to_string),
    );
    {
        let conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
        crate::sync::blob_capture::record_blob_write_capture(&conn, &capture)?;
    }
    crate::sync::blob_capture::ledger_blob_capture_now(pool, &capture)
}

// ---- Brand kit -----------------------------------------------------------

/// The organization's brand kit; the default look when none was saved.
pub fn brand_kit(pool: &DbPool, org_id: &str) -> Result<BrandKit> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    let json: Option<String> = conn
        .query_row(
            "SELECT kit_json FROM document_brand_kits WHERE org_id = ?1",
            params![org_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match json {
        Some(json) => serde_json::from_str(&json).unwrap_or_default(),
        None => BrandKit::default(),
    })
}

pub fn save_brand_kit(
    pool: &DbPool,
    org_id: &str,
    kit: &BrandKit,
    actor: Option<&str>,
) -> Result<()> {
    let json = serde_json::to_string(kit)?;
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO document_brand_kits (org_id, kit_json, updated_at, updated_by) VALUES (?1, ?2, datetime('now'), ?3) \
         ON CONFLICT(org_id) DO UPDATE SET kit_json = excluded.kit_json, updated_at = excluded.updated_at, updated_by = excluded.updated_by",
        params![org_id, json, actor],
    )?;
    let mut fields = BTreeMap::new();
    fields.insert("kit_json".into(), s(&json));
    fields.insert("updated_by".into(), opt(actor));
    capture(
        &tx,
        Kind::DocumentBrandKit,
        org_id,
        org_id,
        SqlWriteAction::Update,
        fields,
        actor,
    )?;
    tx.commit()?;
    Ok(())
}

// ---- Purposes ------------------------------------------------------------

const PURPOSE_COLS: &str =
    "id, org_id, name, description, instructions, skill_name, formats_json, \
                            group_ids_json, enabled, sort_order, updated_at";

fn row_to_purpose(r: &rusqlite::Row<'_>) -> rusqlite::Result<Purpose> {
    Ok(Purpose {
        id: r.get(0)?,
        org_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        instructions: r.get(4)?,
        skill_name: r.get(5)?,
        formats: parse_formats(&r.get::<_, String>(6)?),
        group_ids: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
        enabled: r.get::<_, i64>(8)? != 0,
        sort_order: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

pub fn list_purposes(pool: &DbPool, org_id: &str) -> Result<Vec<Purpose>> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {PURPOSE_COLS} FROM document_purposes WHERE org_id = ?1 ORDER BY sort_order, name"
    ))?;
    let rows = stmt
        .query_map(params![org_id], row_to_purpose)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn get_purpose(pool: &DbPool, id: &str) -> Result<Option<Purpose>> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    Ok(conn
        .query_row(
            &format!("SELECT {PURPOSE_COLS} FROM document_purposes WHERE id = ?1"),
            params![id],
            row_to_purpose,
        )
        .optional()?)
}

/// What an admin edits on a purpose.
#[derive(Debug, Clone)]
pub struct PurposeWrite<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub instructions: &'a str,
    pub skill_name: Option<&'a str>,
    pub formats: &'a [Format],
    pub group_ids: &'a [String],
    pub enabled: bool,
    pub sort_order: i64,
}

fn purpose_fields(
    org_id: &str,
    w: &PurposeWrite<'_>,
    actor: Option<&str>,
) -> BTreeMap<String, FieldValue> {
    let mut f = BTreeMap::new();
    f.insert("org_id".into(), s(org_id));
    f.insert("name".into(), s(w.name));
    f.insert("description".into(), s(w.description));
    f.insert("instructions".into(), s(w.instructions));
    f.insert("skill_name".into(), opt(w.skill_name));
    f.insert("formats_json".into(), s(&formats_json(w.formats)));
    f.insert(
        "group_ids_json".into(),
        s(&serde_json::to_string(w.group_ids).unwrap_or_else(|_| "[]".into())),
    );
    f.insert("enabled".into(), FieldValue::Bool(w.enabled));
    f.insert("sort_order".into(), FieldValue::I64(w.sort_order));
    f.insert("updated_by".into(), opt(actor));
    f
}

/// Creates (`id = None`) or updates a purpose; returns its id, or `None` when
/// the purpose to update does not exist.
pub fn save_purpose(
    pool: &DbPool,
    org_id: &str,
    id: Option<&str>,
    w: &PurposeWrite<'_>,
    actor: Option<&str>,
) -> Result<Option<String>> {
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    let groups = serde_json::to_string(w.group_ids)?;
    let (id, action) = match id {
        Some(id) => {
            let changed = tx.execute(
                "UPDATE document_purposes SET name = ?2, description = ?3, instructions = ?4, skill_name = ?5, \
                 formats_json = ?6, group_ids_json = ?7, enabled = ?8, sort_order = ?9, \
                 updated_at = datetime('now'), updated_by = ?10 WHERE id = ?1",
                params![id, w.name, w.description, w.instructions, w.skill_name, formats_json(w.formats), groups, w.enabled, w.sort_order, actor],
            )?;
            if changed == 0 {
                return Ok(None);
            }
            (id.to_string(), SqlWriteAction::Update)
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO document_purposes (id, org_id, name, description, instructions, skill_name, formats_json, \
                 group_ids_json, enabled, sort_order, updated_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![id, org_id, w.name, w.description, w.instructions, w.skill_name, formats_json(w.formats), groups, w.enabled, w.sort_order, actor],
            )?;
            (id, SqlWriteAction::Insert)
        }
    };
    capture(
        &tx,
        Kind::DocumentPurpose,
        org_id,
        &id,
        action,
        purpose_fields(org_id, w, actor),
        actor,
    )?;
    tx.commit()?;
    Ok(Some(id))
}

/// Deletes a purpose and its templates. Returns false when there was none.
pub fn delete_purpose(pool: &DbPool, id: &str, actor: Option<&str>) -> Result<bool> {
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    let org_id: Option<String> = tx
        .query_row(
            "SELECT org_id FROM document_purposes WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(org_id) = org_id else {
        return Ok(false);
    };
    let template_ids: Vec<String> = {
        let mut stmt = tx.prepare("SELECT id FROM document_templates WHERE purpose_id = ?1")?;
        let ids = stmt
            .query_map(params![id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids
    };
    for template_id in &template_ids {
        tx.execute(
            "DELETE FROM document_templates WHERE id = ?1",
            params![template_id],
        )?;
        capture(
            &tx,
            Kind::DocumentTemplate,
            &org_id,
            template_id,
            SqlWriteAction::Delete,
            BTreeMap::new(),
            actor,
        )?;
    }
    tx.execute("DELETE FROM document_purposes WHERE id = ?1", params![id])?;
    capture(
        &tx,
        Kind::DocumentPurpose,
        &org_id,
        id,
        SqlWriteAction::Delete,
        BTreeMap::new(),
        actor,
    )?;
    tx.commit()?;
    Ok(true)
}

// ---- Templates -----------------------------------------------------------

const TEMPLATE_COLS: &str = "t.id, t.org_id, t.purpose_id, t.format, t.version, t.file_sha256, t.file_name, \
                             COALESCE(f.size_bytes, 0), t.layout_map_json, t.uploaded_at, t.uploaded_by";

fn row_to_template(r: &rusqlite::Row<'_>) -> rusqlite::Result<Template> {
    let format: String = r.get(3)?;
    Ok(Template {
        id: r.get(0)?,
        org_id: r.get(1)?,
        purpose_id: r.get(2)?,
        format: Format::parse(&format).unwrap_or(Format::Docx),
        version: r.get(4)?,
        file_sha256: r.get(5)?,
        file_name: r.get(6)?,
        size_bytes: r.get(7)?,
        layout_map: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        uploaded_at: r.get(9)?,
        uploaded_by: r.get(10)?,
    })
}

/// Every version of every template of a purpose, newest version first.
pub fn list_templates(pool: &DbPool, purpose_id: &str) -> Result<Vec<Template>> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {TEMPLATE_COLS} FROM document_templates t LEFT JOIN document_files f ON f.sha256 = t.file_sha256 \
         WHERE t.purpose_id = ?1 ORDER BY t.format, t.version DESC"
    ))?;
    let rows = stmt
        .query_map(params![purpose_id], row_to_template)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The template in use: the highest version for the purpose and format.
pub fn active_template(
    pool: &DbPool,
    purpose_id: &str,
    format: Format,
) -> Result<Option<Template>> {
    Ok(list_templates(pool, purpose_id)?
        .into_iter()
        .find(|t| t.format == format))
}

pub fn get_template(pool: &DbPool, id: &str) -> Result<Option<Template>> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    Ok(conn
        .query_row(
            &format!(
                "SELECT {TEMPLATE_COLS} FROM document_templates t LEFT JOIN document_files f ON f.sha256 = t.file_sha256 \
                 WHERE t.id = ?1"
            ),
            params![id],
            row_to_template,
        )
        .optional()?)
}

fn template_fields(t: &Template) -> BTreeMap<String, FieldValue> {
    let mut f = BTreeMap::new();
    f.insert("org_id".into(), s(&t.org_id));
    f.insert("purpose_id".into(), s(&t.purpose_id));
    f.insert("format".into(), s(t.format.as_str()));
    f.insert("version".into(), FieldValue::I64(t.version));
    f.insert("file_sha256".into(), s(&t.file_sha256));
    f.insert("file_name".into(), s(&t.file_name));
    f.insert(
        "layout_map_json".into(),
        s(&serde_json::to_string(&t.layout_map).unwrap_or_else(|_| "{}".into())),
    );
    f.insert("uploaded_by".into(), opt(t.uploaded_by.as_deref()));
    f
}

/// Adds a new version of the purpose's template in `format`, pointing at an
/// already stored file. The new version becomes the one in use.
pub fn add_template_version(
    pool: &DbPool,
    org_id: &str,
    purpose_id: &str,
    format: Format,
    file_sha256: &str,
    file_name: &str,
    layout_map: &BTreeMap<String, String>,
    actor: Option<&str>,
) -> Result<Template> {
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    let version: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM document_templates WHERE purpose_id = ?1 AND format = ?2",
        params![purpose_id, format.as_str()],
        |r| r.get(0),
    )?;
    let template = Template {
        id: uuid::Uuid::new_v4().to_string(),
        org_id: org_id.to_string(),
        purpose_id: purpose_id.to_string(),
        format,
        version,
        file_sha256: file_sha256.to_string(),
        file_name: file_name.to_string(),
        size_bytes: 0,
        layout_map: layout_map.clone(),
        uploaded_at: String::new(),
        uploaded_by: actor.map(str::to_string),
    };
    tx.execute(
        "INSERT INTO document_templates (id, org_id, purpose_id, format, version, file_sha256, file_name, layout_map_json, uploaded_by) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            template.id,
            org_id,
            purpose_id,
            format.as_str(),
            version,
            file_sha256,
            file_name,
            serde_json::to_string(layout_map)?,
            actor
        ],
    )?;
    capture(
        &tx,
        Kind::DocumentTemplate,
        org_id,
        &template.id,
        SqlWriteAction::Insert,
        template_fields(&template),
        actor,
    )?;
    tx.commit()?;
    drop(conn);
    get_template(pool, &template.id)?.ok_or_else(|| anyhow!("template vanished after insert"))
}

/// Changes which layout a slide role uses. Returns false when there is no
/// such template.
pub fn set_layout_map(
    pool: &DbPool,
    template_id: &str,
    layout_map: &BTreeMap<String, String>,
    actor: Option<&str>,
) -> Result<bool> {
    let Some(mut template) = get_template(pool, template_id)? else {
        return Ok(false);
    };
    template.layout_map = layout_map.clone();
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE document_templates SET layout_map_json = ?2 WHERE id = ?1",
        params![template_id, serde_json::to_string(layout_map)?],
    )?;
    capture(
        &tx,
        Kind::DocumentTemplate,
        &template.org_id,
        template_id,
        SqlWriteAction::Update,
        template_fields(&template),
        actor,
    )?;
    tx.commit()?;
    Ok(true)
}

/// Removes one template version. Returns false when there was none.
pub fn delete_template(pool: &DbPool, template_id: &str, actor: Option<&str>) -> Result<bool> {
    let Some(template) = get_template(pool, template_id)? else {
        return Ok(false);
    };
    let mut conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM document_templates WHERE id = ?1",
        params![template_id],
    )?;
    capture(
        &tx,
        Kind::DocumentTemplate,
        &template.org_id,
        template_id,
        SqlWriteAction::Delete,
        BTreeMap::new(),
        actor,
    )?;
    tx.commit()?;
    Ok(true)
}

// ---- Generated documents (node-local) ------------------------------------

fn generated_dir() -> PathBuf {
    crate::paths::data_dir().join("documents").join("generated")
}

pub fn generated_path(id: &str, format: Format) -> Result<PathBuf> {
    if uuid::Uuid::parse_str(id).is_err() {
        return Err(anyhow!("invalid document id"));
    }
    Ok(generated_dir().join(format!("{id}.{}", format.as_str())))
}

pub struct NewGenerated<'a> {
    pub org_id: &'a str,
    pub user_id: Option<&'a str>,
    pub purpose_id: Option<&'a str>,
    pub template_id: Option<&'a str>,
    pub format: Format,
    pub title: &'a str,
    pub file_name: &'a str,
    pub source: &'a str,
    pub session_id: Option<&'a str>,
}

pub fn save_generated(pool: &DbPool, new: &NewGenerated<'_>, bytes: &[u8]) -> Result<Generated> {
    let id = uuid::Uuid::new_v4().to_string();
    let path = generated_path(&id, new.format)?;
    std::fs::create_dir_all(generated_dir()).context("create documents directory")?;
    std::fs::write(&path, bytes).context("write generated document")?;
    let sha = sha256_hex(bytes);
    let conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    conn.execute(
        "INSERT INTO generated_documents (id, org_id, user_id, purpose_id, template_id, format, title, file_name, size_bytes, sha256, source, session_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            id,
            new.org_id,
            new.user_id,
            new.purpose_id,
            new.template_id,
            new.format.as_str(),
            new.title,
            new.file_name,
            bytes.len() as i64,
            sha,
            new.source,
            new.session_id
        ],
    )?;
    drop(conn);
    get_generated(pool, &id)?.ok_or_else(|| anyhow!("document vanished after insert"))
}

const GENERATED_COLS: &str =
    "id, org_id, user_id, purpose_id, template_id, format, title, file_name, \
                              size_bytes, sha256, source, session_id, created_at";

fn row_to_generated(r: &rusqlite::Row<'_>) -> rusqlite::Result<Generated> {
    let format: String = r.get(5)?;
    Ok(Generated {
        id: r.get(0)?,
        org_id: r.get(1)?,
        user_id: r.get(2)?,
        purpose_id: r.get(3)?,
        template_id: r.get(4)?,
        format: Format::parse(&format).unwrap_or(Format::Pdf),
        title: r.get(6)?,
        file_name: r.get(7)?,
        size_bytes: r.get(8)?,
        sha256: r.get(9)?,
        source: r.get(10)?,
        session_id: r.get(11)?,
        created_at: r.get(12)?,
    })
}

pub fn get_generated(pool: &DbPool, id: &str) -> Result<Option<Generated>> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    Ok(conn
        .query_row(
            &format!("SELECT {GENERATED_COLS} FROM generated_documents WHERE id = ?1"),
            params![id],
            row_to_generated,
        )
        .optional()?)
}

/// Newest first. `user_id = None` lists everyone's (admin view).
pub fn list_generated(
    pool: &DbPool,
    user_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<(Vec<Generated>, i64)> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    let (filter, total): (&str, i64) = match user_id {
        Some(uid) => (
            "WHERE user_id = ?1",
            conn.query_row(
                "SELECT COUNT(*) FROM generated_documents WHERE user_id = ?1",
                params![uid],
                |r| r.get(0),
            )?,
        ),
        None => (
            "WHERE ?1 IS NULL",
            conn.query_row("SELECT COUNT(*) FROM generated_documents", [], |r| r.get(0))?,
        ),
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT {GENERATED_COLS} FROM generated_documents {filter} ORDER BY created_at DESC, id LIMIT ?2 OFFSET ?3"
    ))?;
    let rows = stmt
        .query_map(
            params![user_id, limit as i64, offset as i64],
            row_to_generated,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((rows, total))
}

/// Documents a user made in one conversation of an organization since `since`
/// and before `until` (SQLite `datetime` text), oldest first: what the chat shows
/// under an answer.
pub fn generated_in_session(
    pool: &DbPool,
    org_id: &str,
    user_id: &str,
    session_id: &str,
    since: &str,
    until: Option<&str>,
) -> Result<Vec<Generated>> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {GENERATED_COLS} FROM generated_documents \
         WHERE org_id = ?1 AND user_id = ?2 AND session_id = ?3 AND created_at >= ?4 \
           AND (?5 IS NULL OR created_at < ?5) \
         ORDER BY created_at, id"
    ))?;
    let rows = stmt
        .query_map(
            params![org_id, user_id, session_id, since, until],
            row_to_generated,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Document count per purpose, for the purpose cards.
pub fn generated_counts(pool: &DbPool) -> Result<BTreeMap<String, i64>> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    let mut stmt = conn.prepare(
        "SELECT purpose_id, COUNT(*) FROM generated_documents WHERE purpose_id IS NOT NULL GROUP BY purpose_id",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    Ok(rows)
}

pub fn delete_generated(pool: &DbPool, id: &str) -> Result<bool> {
    let Some(doc) = get_generated(pool, id)? else {
        return Ok(false);
    };
    let conn = pool.write().map_err(|e| anyhow!("db lock: {e}"))?;
    conn.execute("DELETE FROM generated_documents WHERE id = ?1", params![id])?;
    drop(conn);
    match std::fs::remove_file(generated_path(&doc.id, doc.format)?) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(anyhow!("delete generated document: {e}")),
    }
    Ok(true)
}

/// Group ids the user belongs to, for a purpose's "available to" check.
pub fn user_group_ids(pool: &DbPool, user_id: &str) -> Result<Vec<String>> {
    let conn = pool.read().map_err(|e| anyhow!("db read: {e}"))?;
    let mut stmt = conn.prepare("SELECT group_id FROM group_members WHERE user_id = ?1")?;
    let rows = stmt
        .query_map(params![user_id], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(rows)
}

// ---- Sync reseed ---------------------------------------------------------

/// Captures every current row of one document table, for a baseline reseed.
pub(crate) fn reseed(tx: &rusqlite::Transaction<'_>, kind: Kind) -> Result<usize> {
    let mut emitted = 0;
    match kind {
        Kind::DocumentFile => {
            let mut stmt = tx.prepare(
                "SELECT sha256, org_id, kind, file_name, mime, size_bytes, created_by FROM document_files",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, Option<String>>(6)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (sha, org, file_kind, name, mime, size, by) in rows {
                let mut f = BTreeMap::new();
                f.insert("org_id".into(), s(&org));
                f.insert("kind".into(), s(&file_kind));
                f.insert("file_name".into(), s(&name));
                f.insert("mime".into(), s(&mime));
                f.insert("size_bytes".into(), FieldValue::I64(size));
                f.insert("created_by".into(), opt(by.as_deref()));
                capture(tx, kind, &org, &sha, SqlWriteAction::Insert, f, None)?;
                emitted += 1;
            }
        }
        Kind::DocumentBrandKit => {
            let mut stmt =
                tx.prepare("SELECT org_id, kit_json, updated_by FROM document_brand_kits")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (org, json, by) in rows {
                let mut f = BTreeMap::new();
                f.insert("kit_json".into(), s(&json));
                f.insert("updated_by".into(), opt(by.as_deref()));
                capture(tx, kind, &org, &org, SqlWriteAction::Insert, f, None)?;
                emitted += 1;
            }
        }
        Kind::DocumentPurpose => {
            let mut stmt = tx.prepare(&format!("SELECT {PURPOSE_COLS} FROM document_purposes"))?;
            let rows = stmt
                .query_map([], row_to_purpose)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for p in rows {
                let w = PurposeWrite {
                    name: &p.name,
                    description: &p.description,
                    instructions: &p.instructions,
                    skill_name: p.skill_name.as_deref(),
                    formats: &p.formats,
                    group_ids: &p.group_ids,
                    enabled: p.enabled,
                    sort_order: p.sort_order,
                };
                capture(
                    tx,
                    kind,
                    &p.org_id,
                    &p.id,
                    SqlWriteAction::Insert,
                    purpose_fields(&p.org_id, &w, None),
                    None,
                )?;
                emitted += 1;
            }
        }
        Kind::DocumentTemplate => {
            let mut stmt = tx.prepare(&format!(
                "SELECT {TEMPLATE_COLS} FROM document_templates t LEFT JOIN document_files f ON f.sha256 = t.file_sha256"
            ))?;
            let rows = stmt
                .query_map([], row_to_template)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for t in rows {
                capture(
                    tx,
                    kind,
                    &t.org_id,
                    &t.id,
                    SqlWriteAction::Insert,
                    template_fields(&t),
                    None,
                )?;
                emitted += 1;
            }
        }
        _ => {}
    }
    Ok(emitted)
}
