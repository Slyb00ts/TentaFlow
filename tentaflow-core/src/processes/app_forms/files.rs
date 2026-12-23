// ============ File: app_forms/files.rs - files named by `Files` fields: stored once by content, readable by whoever sees the field ============

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tentaflow_protocol::processes::{ProcessFileRef, ProcessRecordFile};

use crate::db::DbPool;
use crate::processes::human_tasks::form::Directory;
use crate::processes::human_tasks::{OrgDay, TaskRefusal};
use crate::processes::repository::{self, ProcessActor};

const MAX_NAME_CHARS: usize = 200;
/// Files one person may keep uploaded without any field naming them.
const MAX_LOOSE_FILES: u32 = 50;
/// An upload nobody put into a field is dropped after a day.
const LOOSE_TTL_MS: i64 = 24 * 60 * 60 * 1000;
pub(crate) const READ_CHUNK_BYTES: usize = 512 * 1024;

fn dir() -> PathBuf {
    crate::paths::data_dir().join("process-files")
}

fn path(sha256: &str) -> PathBuf {
    dir().join(sha256)
}

/// Turns an upload into a file only its uploader may use until a value names it.
pub(crate) fn add(
    pool: &DbPool,
    actor: &ProcessActor,
    name: &str,
    bytes: &[u8],
    at_ms: i64,
) -> Result<ProcessFileRef> {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
        || bytes.is_empty()
    {
        return Err(TaskRefusal::invalid("file_name").into());
    }
    let sha256 = hex::encode(Sha256::digest(bytes));
    let file = ProcessFileRef {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_string(),
        size: bytes.len() as u64,
    };
    std::fs::create_dir_all(dir()).context("create the directory of process files")?;
    let mut conn = pool.write()?;
    let tx = conn.transaction()?;
    // Under the writer lock, because the clean-up removes the same bytes there
    // when the last row that named them goes.
    let target = path(&sha256);
    if !target.exists() {
        let temporary = dir().join(format!("{}.part", file.id));
        std::fs::write(&temporary, bytes).context("write a process file")?;
        std::fs::rename(&temporary, &target).context("store a process file")?;
    }
    repository::require_actor(&tx, actor)?;
    let loose: u32 = tx.query_row(
        "SELECT COUNT(*) FROM app_form_files WHERE uploaded_by=?1 AND case_id IS NULL",
        [&actor.user_id],
        |row| row.get(0),
    )?;
    if loose >= MAX_LOOSE_FILES {
        return Err(TaskRefusal::invalid("file_too_many").into());
    }
    tx.execute(
        "INSERT INTO app_form_files(file_id,org_id,uploaded_by,name,size_bytes,sha256,created_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![file.id, actor.org_id, actor.user_id, file.name, i64::try_from(file.size)?, sha256, at_ms],
    )?;
    tx.commit()?;
    Ok(file)
}

/// Who added each of the named files, and when.
pub(super) fn origins_on(conn: &Connection, org: &OrgDay, ids: &[&str]) -> Result<Vec<ProcessRecordFile>> {
    let mut statement =
        conn.prepare_cached("SELECT uploaded_by,created_at_ms FROM app_form_files WHERE file_id=?1")?;
    let mut origins = Vec::with_capacity(ids.len());
    for id in ids {
        let origin = statement
            .query_row([id], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))
            .optional()?;
        if let Some((user_id, added_at_ms)) = origin {
            origins.push(ProcessRecordFile {
                id: id.to_string(),
                added_by: org.name(&user_id),
                added_at_ms,
            });
        }
    }
    Ok(origins)
}

/// What a person may name in a `Files` field: files already in the case and their
/// own uploads.
fn usable_on(
    conn: &Connection,
    org_id: &str,
    user_id: &str,
    case_id: &str,
) -> Result<HashMap<String, ProcessFileRef>> {
    let mut statement = conn.prepare_cached(
        "SELECT file_id,name,size_bytes FROM app_form_files \
         WHERE org_id=?1 AND (case_id=?2 OR (case_id IS NULL AND uploaded_by=?3))",
    )?;
    let files = statement
        .query_map(params![org_id, case_id, user_id], |row| {
            let id: String = row.get(0)?;
            Ok((id.clone(), ProcessFileRef { id, name: row.get(1)?, size: row.get::<_, i64>(2)? as u64 }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(files)
}

/// The organization together with the files one person may name in one case.
pub(crate) struct CaseDirectory<'a> {
    org: &'a OrgDay,
    files: HashMap<String, ProcessFileRef>,
}

impl<'a> CaseDirectory<'a> {
    pub fn on(
        conn: &Connection,
        org: &'a OrgDay,
        org_id: &str,
        user_id: &str,
        case_id: &str,
    ) -> Result<Self> {
        Ok(Self { org, files: usable_on(conn, org_id, user_id, case_id)? })
    }
}

impl Directory for CaseDirectory<'_> {
    fn is_member(&self, user_id: &str) -> bool {
        self.org.avail.is_active(user_id)
    }
    fn is_unit(&self, unit_id: &str) -> bool {
        self.org.snap.unit(unit_id).is_some()
    }
    fn file(&self, id: &str) -> Option<ProcessFileRef> {
        self.files.get(id).cloned()
    }
}

/// What the files of a case are filed under: its record, or the case itself.
pub(crate) fn case_id_on(conn: &Connection, instance_id: &str) -> Result<String> {
    Ok(conn
        .query_row(
            "SELECT record_id FROM app_form_records WHERE instance_id=?1",
            [instance_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_else(|| instance_id.to_string()))
}

/// Puts the files the values name into the case, so the next person may read
/// them and nobody's clean-up takes them away.
pub(crate) fn attach_on<'v>(
    conn: &Connection,
    user_id: &str,
    case_id: &str,
    values: impl Iterator<Item = &'v Value>,
) -> Result<()> {
    for id in values.flat_map(file_ids) {
        conn.execute(
            "UPDATE app_form_files SET case_id=?1 WHERE file_id=?2 AND uploaded_by=?3 AND case_id IS NULL",
            params![case_id, id, user_id],
        )?;
    }
    Ok(())
}

/// The ids of a `Files` value; anything of another shape names no file.
pub(super) fn file_ids(value: &Value) -> impl Iterator<Item = &str> {
    value.as_array().into_iter().flatten().filter_map(|file| file.get("id")?.as_str())
}

pub(super) struct Stored {
    pub name: String,
    pub size: u64,
    sha256: String,
}

pub(super) fn stored_on(conn: &Connection, case_id: &str, file_id: &str) -> Result<Option<Stored>> {
    Ok(conn
        .query_row(
            "SELECT name,size_bytes,sha256 FROM app_form_files WHERE file_id=?1 AND case_id=?2",
            params![file_id, case_id],
            |row| Ok(Stored { name: row.get(0)?, size: row.get::<_, i64>(1)? as u64, sha256: row.get(2)? }),
        )
        .optional()?)
}

pub(super) fn read(stored: &Stored, offset: u64) -> Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path(&stored.sha256)).context("open a process file")?;
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(READ_CHUNK_BYTES as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Drops uploads nobody put into a field, and their bytes once no row names them.
pub(crate) fn drop_loose(pool: &DbPool, now_ms: i64) -> Result<()> {
    let before = now_ms - LOOSE_TTL_MS;
    let due: bool = pool.read()?.query_row(
        "SELECT EXISTS(SELECT 1 FROM app_form_files WHERE case_id IS NULL AND created_at_ms<?1)",
        [before],
        |row| row.get(0),
    )?;
    if !due {
        return Ok(());
    }
    let conn = pool.write()?;
    let mut statement = conn.prepare(
        "DELETE FROM app_form_files WHERE case_id IS NULL AND created_at_ms<?1 RETURNING sha256",
    )?;
    let hashes = statement
        .query_map([before], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    for sha256 in hashes {
        let used: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_form_files WHERE sha256=?1)",
            [&sha256],
            |row| row.get(0),
        )?;
        if !used {
            if let Err(error) = std::fs::remove_file(path(&sha256)) {
                tracing::warn!(error = %error, "a dropped process file stays on disk");
            }
        }
    }
    Ok(())
}
