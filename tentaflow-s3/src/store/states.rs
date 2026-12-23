//! What the console shows about versions beside the S3 answers: the lock, who
//! deleted the object, and until when a previous version can be brought back.
//! The caller decides who may see it ([`crate::authz`]); this only reads.

use rusqlite::{params, OptionalExtension};

use super::kind::Class;
use super::lifecycle::{due_after, LifecycleConfig};
use super::lock::{lock_from_columns, Retention, Tags};
use super::meta::class_from_columns;
use super::Engine;
use crate::error::Result;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionState {
    pub version_id: String,
    /// Versions of one key are newest first by descending sequence number.
    pub seq: i64,
    pub is_latest: bool,
    pub is_delete_marker: bool,
    pub size: u64,
    pub last_modified_ms: i64,
    pub retention: Option<Retention>,
    pub legal_hold: bool,
    /// The stored lock could not be read; the version is kept as if locked.
    pub lock_unreadable: bool,
    /// Who wrote it (`Principal::owner_id`), on a delete marker who deleted
    /// the object; `None` for the lifecycle and for a version written before
    /// this was kept.
    pub written_by: Option<String>,
    /// When the bucket's rules remove this previous version for good, as far
    /// as the rules alone say (a lock keeps it longer).
    pub removed_at_ms: Option<i64>,
    /// The object it is a version of ([`super::inventory::HeldObject`]);
    /// `None` for a delete marker.
    pub object_id: Option<String>,
    /// The write that made it, likewise.
    pub write_id: Option<String>,
    /// What the file is; `None` = nobody has looked at it yet.
    pub class: Option<Class>,
    /// Of the whole contents, in hex.
    pub sha256: Option<String>,
    /// `x-amz-meta-*` without the prefix. In the header of an answer a value
    /// beyond ASCII is encoded (RFC 2047); here it is as it was given.
    pub meta: Vec<(String, String)>,
    /// On a delete marker: the newest version it hides.
    pub hidden: Option<Box<VersionState>>,
}

const COLS: &str =
    "version_id, seq, size, last_modified_ms, lock_mode, lock_until_ms, legal_hold, \
                    written_by, noncurrent_since_ms, tags, is_delete_marker, is_latest, \
                    COALESCE(object_id, data_id), data_id, \
                    kind, packing, doubt, sha256, user_meta";

impl LifecycleConfig {
    /// When the rules remove a version that stopped being the current one at
    /// `since_ms` and has `newer` previous versions above it.
    pub fn noncurrent_due(
        &self,
        key: &str,
        tags: &Tags,
        size: u64,
        since_ms: i64,
        newer: u32,
    ) -> Option<i64> {
        self.rules
            .iter()
            .filter(|r| r.enabled && r.matches(key, tags, size))
            .filter_map(|r| r.noncurrent.as_ref())
            .filter(|n| n.newer_versions.is_none_or(|keep| newer >= keep))
            .map(|n| due_after(since_ms, n.days))
            .min()
    }
}

fn state(
    c: &rusqlite::Connection,
    key: &str,
    rules: Option<&LifecycleConfig>,
    r: &rusqlite::Row<'_>,
) -> Result<VersionState> {
    let lock = lock_from_columns(r.get(4)?, r.get(5)?, r.get(6)?);
    let mut s = VersionState {
        version_id: r.get(0)?,
        seq: r.get(1)?,
        is_delete_marker: r.get::<_, i64>(10)? != 0,
        is_latest: r.get::<_, i64>(11)? != 0,
        size: r.get::<_, i64>(2)?.max(0) as u64,
        last_modified_ms: r.get(3)?,
        lock_unreadable: lock.is_err(),
        written_by: r.get(7)?,
        object_id: r.get(12)?,
        write_id: r.get(13)?,
        class: class_from_columns(r.get(14)?, r.get(15)?, r.get(16)?),
        sha256: r.get(17)?,
        meta: r
            .get::<_, Option<Vec<u8>>>(18)?
            .and_then(|b| ciborium::de::from_reader(b.as_slice()).ok())
            .unwrap_or_default(),
        ..Default::default()
    };
    (s.retention, s.legal_hold) = lock.unwrap_or_default();
    if let (Some(rules), Some(since), false) = (rules, r.get::<_, Option<i64>>(8)?, s.is_latest) {
        let tags: Tags = r
            .get::<_, Option<Vec<u8>>>(9)?
            .and_then(|b| ciborium::de::from_reader(b.as_slice()).ok())
            .unwrap_or_default();
        let newer: u32 = c
            .prepare_cached(
                "SELECT count(*) FROM versions WHERE key = ?1 AND seq > ?2 \
                 AND is_latest = 0 AND is_delete_marker = 0",
            )?
            .query_row(params![key, s.seq], |r| r.get(0))?;
        s.removed_at_ms = rules.noncurrent_due(key, &tags, s.size, since, newer);
    }
    Ok(s)
}

impl Engine {
    /// Id of the version of `key` each of these writes made
    /// ([`VersionState::write_id`]) and whether it is the latest one, in their
    /// order; `None` once the bucket does not hold it.
    pub async fn versions_written(
        &self,
        bucket: &str,
        key: &str,
        write_ids: Vec<String>,
    ) -> Result<Vec<Option<(String, bool)>>> {
        let h = self.bucket(bucket).await?;
        let key = key.to_string();
        h.db.read(move |c| {
            let mut made = c.prepare_cached(
                "SELECT version_id, is_latest FROM versions \
                 WHERE data_id = ?1 AND key = ?2 AND is_delete_marker = 0",
            )?;
            let mut out = Vec::with_capacity(write_ids.len());
            for id in &write_ids {
                let version = made.query_row(params![id, key], |r| {
                    Ok((r.get(0)?, r.get::<_, i64>(1)? != 0))
                });
                out.push(version.optional()?);
            }
            Ok(out)
        })
        .await
    }

    /// The state of each `(key, version id)`, in their order; no version id
    /// asks for the latest version. `None` = there is no such version (any
    /// more).
    pub async fn version_states(
        &self,
        bucket: &str,
        items: Vec<(String, Option<String>)>,
    ) -> Result<Vec<Option<VersionState>>> {
        let h = self.bucket(bucket).await?;
        let rules = self
            .bucket_settings(bucket)
            .await?
            .and_then(|(_, cfg)| cfg.lifecycle.clone());
        h.db.read(move |c| {
            let mut one = c.prepare_cached(&format!(
                "SELECT {COLS} FROM versions WHERE key = ?1 AND version_id = ?2"
            ))?;
            let mut latest = c.prepare_cached(&format!(
                "SELECT {COLS} FROM versions WHERE key = ?1 AND is_latest = 1"
            ))?;
            let mut below = c.prepare_cached(&format!(
                "SELECT {COLS} FROM versions WHERE key = ?1 AND seq < ?2 AND is_delete_marker = 0 \
                 ORDER BY seq DESC LIMIT 1"
            ))?;
            let mut out = Vec::with_capacity(items.len());
            for (key, vid) in &items {
                let read = |r: &rusqlite::Row<'_>| Ok(state(c, key, rules.as_ref(), r));
                let found = match vid {
                    Some(vid) => one.query_row(params![key, vid], read),
                    None => latest.query_row(params![key], read),
                }
                .optional()?
                .transpose()?;
                let Some(mut s) = found else {
                    out.push(None);
                    continue;
                };
                if s.is_delete_marker {
                    s.hidden = below
                        .query_row(params![key, s.seq], |r| {
                            Ok(state(c, key, rules.as_ref(), r))
                        })
                        .optional()?
                        .transpose()?
                        .map(Box::new);
                }
                out.push(Some(s));
            }
            Ok(out)
        })
        .await
    }
}
