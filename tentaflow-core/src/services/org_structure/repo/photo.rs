//! Photos of the people of the structure: one small JPEG per person, kept as
//! base64 text because a structure row carries no binary field. A photo is the
//! person's own: they set and remove it, and so may an administrator.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rusqlite::{Connection, Transaction};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{derived_id, opt, run, text, Audited, Session};
use crate::db::DbPool;
use crate::services::org_structure::error::{OrgStructureError as E, Result};
use crate::services::org_structure::replication as repl;
use crate::services::org_structure::types::{Subject, WriteCtx, Written};
use crate::sync::runtime::SqlWriteAction;

/// The screen draws faces at up to 64 points; the browser sends a square cut to
/// twice that. The row replicates to every node, hence the hard limit.
pub const MAX_PHOTO_BYTES: usize = 32 * 1024;
/// The most photos one read returns.
pub const MAX_PHOTOS_PER_READ: usize = 100;

const JPEG_START: [u8; 3] = [0xFF, 0xD8, 0xFF];

/// Who has a photo and which one, so a screen fetches only what it lacks.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PhotoRef {
    pub subject: Subject,
    pub rev: String,
}

pub struct Photo {
    pub subject: Subject,
    pub rev: String,
    pub image: Vec<u8>,
}

fn photo_id(org_id: &str, subject: &Subject) -> String {
    let key = match subject {
        Subject::User(id) => format!("user:{id}"),
        Subject::External(id) => format!("external:{id}"),
    };
    // One id per person, whatever node writes it: two photos set at once are
    // one row the later write wins.
    derived_id(&format!("photo:{org_id}:{key}"), 0)
}

/// Sets the photo of a person, or takes it away with `None`.
pub fn set_photo(
    pool: &DbPool,
    ctx: &WriteCtx<'_>,
    subject: &Subject,
    image: Option<&[u8]>,
) -> Result<Written<()>> {
    if let Some(image) = image {
        if image.len() > MAX_PHOTO_BYTES {
            return Err(E::InvalidValue {
                field: "image",
                reason: format!("larger than {MAX_PHOTO_BYTES} bytes"),
            });
        }
        if !image.starts_with(&JPEG_START) {
            return Err(E::InvalidValue {
                field: "image",
                reason: "not a JPEG".to_string(),
            });
        }
    }
    let action = if image.is_some() {
        "org.photo.set"
    } else {
        "org.photo.remove"
    };
    run(pool, ctx, action, |s| set_photo_in(s, subject, image))
}

fn set_photo_in(
    s: &mut Session<'_>,
    subject: &Subject,
    image: Option<&[u8]>,
) -> Result<Audited<()>> {
    let (column, id) = match subject {
        Subject::User(id) => {
            s.require_user(id)?;
            ("user_id", id)
        }
        Subject::External(id) => {
            s.require_in_org("org_external_persons", "external person", "id", id)?;
            ("external_person_id", id)
        }
    };
    let row_id = photo_id(s.org_id, subject);
    let stored = s.get_row(&repl::PERSON_PHOTOS, &row_id)?.is_some();
    match image {
        Some(image) => {
            let encoded = BASE64.encode(image);
            let rev = hex::encode(&Sha256::digest(image)[..6]);
            let updated_by = opt(s.actor.as_deref());
            if stored {
                s.set_cols(
                    &repl::PERSON_PHOTOS,
                    &row_id,
                    &[
                        ("image", text(&encoded)),
                        ("rev", text(&rev)),
                        ("updated_by", updated_by),
                    ],
                )?;
            } else {
                let mut row = s.new_row(&repl::PERSON_PHOTOS);
                row.set("id", text(&row_id));
                row.set(column, text(id));
                row.set("image", text(&encoded));
                row.set("rev", text(&rev));
                row.set("updated_by", updated_by);
                s.insert(&repl::PERSON_PHOTOS, &row)?;
            }
        }
        None if stored => s.delete(&repl::PERSON_PHOTOS, &row_id)?,
        None => {}
    }
    Ok(Audited {
        value: (),
        target: match subject {
            Subject::User(id) => format!("user:{id}"),
            Subject::External(id) => format!("org_external_person:{id}"),
        },
        summary: json!({}),
    })
}

fn subject_from(user_id: Option<String>, external: Option<String>) -> Option<Subject> {
    user_id
        .map(Subject::User)
        .or_else(|| external.map(Subject::External))
}

pub fn photo_refs(pool: &DbPool, org_id: &str) -> Result<Vec<PhotoRef>> {
    let conn = pool.read().map_err(|e| E::Db(e.to_string()))?;
    let mut stmt = conn.prepare(
        "SELECT user_id, external_person_id, rev FROM org_person_photos WHERE org_id = ?1 ORDER BY id",
    )?;
    let rows = stmt
        .query_map([org_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(user, external, rev)| {
            subject_from(user, external).map(|subject| PhotoRef { subject, rev })
        })
        .collect())
}

/// The photos of the named people; the ones without a photo are left out.
pub fn photos_of(pool: &DbPool, org_id: &str, subjects: &[Subject]) -> Result<Vec<Photo>> {
    let conn = pool.read().map_err(|e| E::Db(e.to_string()))?;
    subjects
        .iter()
        .take(MAX_PHOTOS_PER_READ)
        .filter_map(|subject| read_photo(&conn, org_id, subject).transpose())
        .collect()
}

fn read_photo(conn: &Connection, org_id: &str, subject: &Subject) -> Result<Option<Photo>> {
    use rusqlite::OptionalExtension;
    let found: Option<(String, String)> = conn
        .query_row(
            "SELECT image, rev FROM org_person_photos WHERE id = ?1 AND org_id = ?2",
            [&photo_id(org_id, subject), org_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((image, rev)) = found else {
        return Ok(None);
    };
    // A peer's row that does not decode is no photo, not a failure of the read.
    Ok(BASE64.decode(image).ok().map(|image| Photo {
        subject: subject.clone(),
        rev,
        image,
    }))
}

/// Takes away the photo of a person who leaves the organization, with the
/// capture that takes it away on the peers.
pub(super) fn remove_photo_tx(
    tx: &Transaction<'_>,
    org_id: &str,
    user_id: &str,
    actor: Option<&str>,
) -> Result<()> {
    let id = photo_id(org_id, &Subject::User(user_id.to_string()));
    let removed = tx.execute(
        "DELETE FROM org_person_photos WHERE id = ?1 AND org_id = ?2",
        [&id, org_id],
    )?;
    if removed > 0 {
        repl::capture_row(
            tx,
            &repl::PERSON_PHOTOS,
            org_id,
            &id,
            SqlWriteAction::Delete,
            actor,
        )?;
    }
    Ok(())
}
