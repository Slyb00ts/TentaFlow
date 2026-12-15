//! The single writer of a bucket database (group commit, see `mod.rs`).

use std::sync::mpsc;

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use tokio::sync::oneshot;

use super::{
    cbor_ser, part_from_row, upload_from_row, DataRef, ObjectRecord, PartRecord, PutResult,
    UploadRecord, WriteCond,
};
use crate::error::{Error, Result};

const MAX_BATCH: usize = 256;

pub(super) enum Op {
    Put {
        rec: ObjectRecord,
        cond: WriteCond,
    },
    Delete {
        key: String,
    },
    CreateUpload(UploadRecord),
    PutPart {
        upload_id: String,
        part: PartRecord,
    },
    BeginComplete {
        upload_id: String,
        key: String,
    },
    FinishComplete {
        upload_id: String,
        rec: ObjectRecord,
        cond: WriteCond,
    },
    CancelComplete {
        upload_id: String,
    },
    Abort {
        upload_id: String,
    },
    /// Refuses with `BucketNotEmpty` while the bucket has objects or an upload
    /// is being completed; otherwise every later operation fails with
    /// `NoSuchBucket`. Open multipart uploads do not keep the bucket (as in
    /// AWS and Ceph RGW): they go away with it. Checked inside the writer, so
    /// no write can slip in between.
    CloseIfEmpty,
    /// Undoes `CloseIfEmpty` (the bucket could not be unregistered).
    Reopen,
}

// Results live for one round trip through a oneshot channel; boxing buys nothing.
#[allow(clippy::large_enum_variant)]
pub(super) enum OpResult {
    Put(PutResult),
    Removed(Option<DataRef>),
    Path(Option<String>),
    Upload(UploadRecord, Vec<PartRecord>),
    Parts(Vec<PartRecord>),
    Done,
}

pub(super) struct Job {
    pub op: Op,
    pub reply: oneshot::Sender<Result<OpResult>>,
}

pub(super) fn run(mut conn: Connection, rx: mpsc::Receiver<Job>) {
    let mut last_seq: i64 = conn
        .query_row("SELECT last_seq FROM stats WHERE id = 1", [], |r| r.get(0))
        .unwrap_or(0);
    let mut closed = false;
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while batch.len() < MAX_BATCH {
            match rx.try_recv() {
                Ok(j) => batch.push(j),
                Err(_) => break,
            }
        }
        let seq_before = last_seq;
        let closed_before = closed;
        let outcome = apply_batch(&mut conn, &mut batch, &mut last_seq, &mut closed);
        match outcome {
            Ok(results) => {
                for (job, res) in batch.into_iter().zip(results) {
                    let _ = job.reply.send(res);
                }
            }
            Err(e) => {
                last_seq = seq_before;
                closed = closed_before;
                let msg = e.to_string();
                tracing::error!(error = %msg, "s3 bucket database commit failed");
                for job in batch {
                    let _ = job.reply.send(Err(Error::Internal(format!(
                        "metadata commit failed: {msg}"
                    ))));
                }
            }
        }
    }
    // All senders gone: checkpoint so the WAL does not outlive the store.
    let _ = conn.pragma_update(None, "wal_checkpoint", "TRUNCATE");
}

fn apply_batch(
    conn: &mut Connection,
    batch: &mut [Job],
    last_seq: &mut i64,
    closed: &mut bool,
) -> Result<Vec<Result<OpResult>>> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut results = Vec::with_capacity(batch.len());
    for job in batch.iter_mut() {
        tx.execute_batch("SAVEPOINT op")?;
        let op = std::mem::replace(
            &mut job.op,
            Op::CancelComplete {
                upload_id: String::new(),
            },
        );
        let mut seq = *last_seq;
        let r = match op {
            Op::Reopen => {
                *closed = false;
                Ok(OpResult::Done)
            }
            _ if *closed => Err(Error::NoSuchBucket),
            Op::CloseIfEmpty => {
                let objects: i64 =
                    tx.query_row("SELECT objects FROM stats WHERE id = 1", [], |r| r.get(0))?;
                let completing: i64 =
                    tx.query_row("SELECT count(*) FROM uploads WHERE state <> 0", [], |r| {
                        r.get(0)
                    })?;
                if objects > 0 || completing > 0 {
                    Err(Error::BucketNotEmpty)
                } else {
                    *closed = true;
                    Ok(OpResult::Done)
                }
            }
            op => apply(&tx, op, &mut seq),
        };
        if r.is_ok() {
            tx.execute_batch("RELEASE op")?;
            *last_seq = seq;
        } else {
            tx.execute_batch("ROLLBACK TO op; RELEASE op")?;
        }
        results.push(r);
    }
    tx.execute("UPDATE stats SET last_seq = ?1 WHERE id = 1", [*last_seq])?;
    tx.commit()?;
    Ok(results)
}

fn apply(tx: &Transaction<'_>, op: Op, seq: &mut i64) -> Result<OpResult> {
    match op {
        Op::Put { rec, cond } => put(tx, rec, &cond, seq).map(OpResult::Put),
        Op::Delete { key } => delete(tx, &key).map(OpResult::Removed),
        Op::CloseIfEmpty | Op::Reopen => unreachable!("handled by apply_batch"),
        Op::CreateUpload(up) => {
            tx.execute(
                "INSERT INTO uploads (upload_id, key, initiated_ms, meta, checksum_alg, checksum_type, state) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
                params![up.upload_id, up.key, up.initiated_ms, cbor_ser(&up.meta), up.checksum_alg, up.checksum_type],
            )?;
            Ok(OpResult::Done)
        }
        Op::PutPart { upload_id, part } => {
            upload_state(tx, &upload_id, 0)?;
            let old: Option<(String, i64)> = tx
                .query_row(
                    "SELECT tmp_path, size FROM parts WHERE upload_id = ?1 AND part_number = ?2",
                    params![upload_id, part.part_number],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            tx.execute(
                "INSERT OR REPLACE INTO parts (upload_id, part_number, size, etag, checksum_value, tmp_path, uploaded_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    upload_id,
                    part.part_number,
                    part.size as i64,
                    part.etag,
                    part.checksum_value,
                    part.file_name,
                    part.uploaded_ms
                ],
            )?;
            let delta = part.size as i64 - old.as_ref().map(|o| o.1).unwrap_or(0);
            tx.execute(
                "UPDATE stats SET mpu_bytes = mpu_bytes + ?1 WHERE id = 1",
                [delta],
            )?;
            Ok(OpResult::Path(old.map(|o| o.0)))
        }
        Op::BeginComplete { upload_id, key } => {
            let up = tx
                .query_row(
                    "SELECT upload_id, key, initiated_ms, meta, checksum_alg, checksum_type, state FROM uploads WHERE upload_id = ?1",
                    [&upload_id],
                    |r| Ok((upload_from_row(r)?, r.get::<_, i64>(6)?)),
                )
                .optional()?;
            let (up, state) = up.ok_or(Error::NoSuchUpload)?;
            if up.key != key {
                return Err(Error::NoSuchUpload);
            }
            if state != 0 {
                return Err(Error::ConditionalRequestConflict(
                    "upload is already being completed".into(),
                ));
            }
            tx.execute(
                "UPDATE uploads SET state = 1 WHERE upload_id = ?1",
                [&upload_id],
            )?;
            let parts = list_parts(tx, &upload_id)?;
            Ok(OpResult::Upload(up, parts))
        }
        Op::FinishComplete {
            upload_id,
            rec,
            cond,
        } => {
            upload_state(tx, &upload_id, 1)?;
            let r = put(tx, rec, &cond, seq)?;
            remove_upload(tx, &upload_id)?;
            Ok(OpResult::Put(r))
        }
        Op::CancelComplete { upload_id } => {
            tx.execute(
                "UPDATE uploads SET state = 0 WHERE upload_id = ?1",
                [&upload_id],
            )?;
            Ok(OpResult::Done)
        }
        Op::Abort { upload_id } => {
            upload_state(tx, &upload_id, 0)?;
            let parts = list_parts(tx, &upload_id)?;
            remove_upload(tx, &upload_id)?;
            Ok(OpResult::Parts(parts))
        }
    }
}

fn upload_state(tx: &Transaction<'_>, upload_id: &str, want: i64) -> Result<()> {
    let state: Option<i64> = tx
        .query_row(
            "SELECT state FROM uploads WHERE upload_id = ?1",
            [upload_id],
            |r| r.get(0),
        )
        .optional()?;
    match state {
        None => Err(Error::NoSuchUpload),
        Some(s) if s == want => Ok(()),
        Some(_) => Err(Error::ConditionalRequestConflict(
            "upload is being completed".into(),
        )),
    }
}

fn list_parts(tx: &Transaction<'_>, upload_id: &str) -> Result<Vec<PartRecord>> {
    let mut st = tx.prepare_cached(
        "SELECT part_number, size, etag, checksum_value, tmp_path, uploaded_ms FROM parts \
         WHERE upload_id = ?1 ORDER BY part_number",
    )?;
    let rows = st.query_map([upload_id], part_from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn remove_upload(tx: &Transaction<'_>, upload_id: &str) -> Result<()> {
    let bytes: i64 = tx.query_row(
        "SELECT COALESCE(SUM(size), 0) FROM parts WHERE upload_id = ?1",
        [upload_id],
        |r| r.get(0),
    )?;
    tx.execute("DELETE FROM parts WHERE upload_id = ?1", [upload_id])?;
    tx.execute("DELETE FROM uploads WHERE upload_id = ?1", [upload_id])?;
    tx.execute(
        "UPDATE stats SET mpu_bytes = mpu_bytes - ?1 WHERE id = 1",
        [bytes],
    )?;
    Ok(())
}

fn check_cond(tx: &Transaction<'_>, key: &str, cond: &WriteCond) -> Result<()> {
    if *cond == WriteCond::None {
        return Ok(());
    }
    let cur: Option<Option<String>> = tx
        .query_row("SELECT etag FROM current WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?;
    match (cond, cur) {
        (WriteCond::IfNoneMatchAny, Some(_)) => Err(Error::PreconditionFailed),
        (WriteCond::IfMatch(_) | WriteCond::IfMatchAny, None) => Err(Error::NoSuchKey),
        (WriteCond::IfMatch(want), Some(have)) if have.as_deref() != Some(want.as_str()) => {
            Err(Error::PreconditionFailed)
        }
        (WriteCond::IfNoneMatch(e), Some(have)) if have.as_deref() == Some(e.as_str()) => {
            Err(Error::PreconditionFailed)
        }
        _ => Ok(()),
    }
}

/// Replaces the `null` version of `rec.key` (bucket without versioning).
fn put(
    tx: &Transaction<'_>,
    mut rec: ObjectRecord,
    cond: &WriteCond,
    seq: &mut i64,
) -> Result<PutResult> {
    check_cond(tx, &rec.key, cond)?;
    let old: Option<(Option<String>, bool, i64)> = tx
        .query_row(
            "SELECT data_id, segments IS NOT NULL, size FROM versions WHERE key = ?1 AND version_id = 'null'",
            [&rec.key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if old.is_some() {
        tx.execute(
            "DELETE FROM versions WHERE key = ?1 AND version_id = 'null'",
            [&rec.key],
        )?;
    }
    *seq += 1;
    rec.seq = *seq;
    let m = &rec.meta;
    let (calg, cty, cval) = match &rec.checksum {
        Some(c) => (
            Some(c.algorithm.as_str()),
            Some(c.checksum_type.as_str()),
            Some(c.value.as_str()),
        ),
        None => (None, None, None),
    };
    tx.prepare_cached(
        "INSERT INTO versions (key, seq, version_id, is_latest, is_delete_marker, size, etag, last_modified_ms, \
         data_id, segments, content_type, content_encoding, content_disposition, content_language, cache_control, \
         expires, user_meta, storage_class, checksum_alg, checksum_type, checksum_value, part_checksums) \
         VALUES (?1, ?2, ?3, 1, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
    )?
    .execute(params![
        rec.key,
        rec.seq,
        rec.version_id,
        rec.size as i64,
        rec.etag,
        rec.last_modified_ms,
        rec.data_id,
        rec.segments.as_ref().map(cbor_ser),
        m.content_type,
        m.content_encoding,
        m.content_disposition,
        m.content_language,
        m.cache_control,
        m.expires,
        if m.user_meta.is_empty() { None } else { Some(cbor_ser(&m.user_meta)) },
        m.storage_class,
        calg,
        cty,
        cval,
        rec.part_checksums.as_ref().map(cbor_ser),
    ])?;
    tx.prepare_cached(
        "INSERT OR REPLACE INTO current (key, seq, size, etag, last_modified_ms, storage_class) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        rec.key,
        rec.seq,
        rec.size as i64,
        rec.etag,
        rec.last_modified_ms,
        m.storage_class
    ])?;
    let (new_obj, old_size) = match &old {
        Some((_, _, s)) => (0i64, *s),
        None => (1i64, 0),
    };
    tx.prepare_cached(
        "UPDATE stats SET objects = objects + ?1, versions = versions + ?1, bytes = bytes + ?2, \
         version_bytes = version_bytes + ?2 WHERE id = 1",
    )?
    .execute(params![new_obj, rec.size as i64 - old_size])?;
    Ok(PutResult {
        seq: rec.seq,
        replaced: old.and_then(|(d, mp, _)| {
            d.map(|data_id| DataRef {
                data_id,
                multipart: mp,
            })
        }),
    })
}

fn delete(tx: &Transaction<'_>, key: &str) -> Result<Option<DataRef>> {
    let old: Option<(Option<String>, bool, i64)> = tx
        .query_row(
            "SELECT data_id, segments IS NOT NULL, size FROM versions WHERE key = ?1 AND version_id = 'null'",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((data_id, mp, size)) = old else {
        return Ok(None);
    };
    tx.execute(
        "DELETE FROM versions WHERE key = ?1 AND version_id = 'null'",
        [key],
    )?;
    tx.execute("DELETE FROM current WHERE key = ?1", [key])?;
    tx.execute(
        "UPDATE stats SET objects = objects - 1, versions = versions - 1, bytes = bytes - ?1, \
         version_bytes = version_bytes - ?1 WHERE id = 1",
        [size],
    )?;
    Ok(data_id.map(|data_id| DataRef {
        data_id,
        multipart: mp,
    }))
}
