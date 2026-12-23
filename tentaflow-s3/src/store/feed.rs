//! What changes in a bucket, for the host's index of files. The bucket's
//! writer notes every version that came, went or changed in the transaction
//! that did it; the host takes the notes over into its index and only then
//! has them dropped, so an index that stops anywhere goes on where it was.
//!
//! The one who follows holds a token, a new one after every take. An index
//! and a bucket that name different tokens have lost each other, one of them
//! was brought back from an older copy: the index is made anew from
//! [`Engine::listed_after`].

use rusqlite::{params, Connection, OptionalExtension};

use super::kind::Class;
use super::lock::Tags;
use super::meta::{record_from_row, ObjectRecord, VERSION_COLS};
use super::volume::random_hex;
use super::Engine;
use crate::error::Result;

/// One version of a file as the index keeps it. Delete markers are none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub key: String,
    /// Its number in the bucket, never used twice there.
    pub seq: i64,
    pub version_id: String,
    pub latest: bool,
    pub size: u64,
    pub modified_ms: i64,
    pub etag: String,
    pub content_type: Option<String>,
    /// `None`: nobody has looked at the file yet.
    pub class: Option<Class>,
    pub sha256: Option<String>,
    /// `x-amz-meta-*` without the prefix, the descriptive fields among them.
    pub meta: Vec<(String, String)>,
    pub tags: Tags,
    /// Owner id of the caller who wrote it.
    pub written_by: Option<String>,
}

/// Who follows the bucket and how far its changes have come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Following {
    /// `None`: nobody, and nothing is noted.
    pub token: Option<String>,
    /// The number of the last change.
    pub mark: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Listed(Box<Listed>),
    /// There is no such version now.
    Gone {
        key: String,
        seq: i64,
    },
}

/// The oldest changes nobody has taken over, each version once, as it is now.
#[derive(Debug, Clone)]
pub struct Changes {
    pub following: Following,
    pub changes: Vec<Change>,
    /// The number to take them over with.
    pub upto: i64,
}

impl Listed {
    fn of(rec: ObjectRecord, written_by: Option<String>) -> Self {
        Self {
            key: rec.key,
            seq: rec.seq,
            version_id: rec.version_id,
            latest: rec.is_latest,
            size: rec.size,
            modified_ms: rec.last_modified_ms,
            etag: rec.etag,
            content_type: rec.meta.content_type,
            class: rec.class,
            sha256: rec.sha256,
            meta: rec.meta.user_meta,
            tags: rec.tags,
            written_by,
        }
    }
}

fn following(c: &Connection) -> Result<Following> {
    Ok(
        c.query_row("SELECT token, mark FROM follower WHERE id = 1", [], |r| {
            Ok(Following {
                token: r.get(0)?,
                mark: r.get(1)?,
            })
        })?,
    )
}

fn version_sql() -> String {
    format!(
        "SELECT {VERSION_COLS}, written_by FROM versions \
         WHERE key = ?1 AND seq = ?2 AND is_delete_marker = 0"
    )
}

/// A row of [`VERSION_COLS`] and `written_by`.
fn listed_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Listed> {
    Ok(Listed::of(record_from_row(r)?, r.get("written_by")?))
}

/// A version that does not read cannot be opened by anybody either: it is
/// not listed, and it keeps no other one from being listed.
fn readable(key: &str, seq: i64, row: rusqlite::Result<Option<Listed>>) -> Result<Option<Listed>> {
    match row {
        Ok(found) => Ok(found),
        Err(e @ rusqlite::Error::SqliteFailure(..)) => Err(e.into()),
        Err(e) => {
            tracing::warn!(key, seq, "s3: a version is left out of the index: {e}");
            Ok(None)
        }
    }
}

impl Engine {
    /// Begins to follow the bucket under a new token.
    pub async fn follow(&self, bucket: &str, bucket_id: &str) -> Result<Following> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        h.db.follow(random_hex(16)).await?;
        h.db.read(following).await
    }

    pub async fn changes(&self, bucket: &str, bucket_id: &str, limit: usize) -> Result<Changes> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        h.db.read(move |c| {
            // One view of the bucket: a version is never read as it was
            // before a change that counts as taken over.
            let view = c.unchecked_transaction()?;
            let following = following(&view)?;
            let noted = view
                .prepare_cached("SELECT key, seq, mark FROM changed ORDER BY mark LIMIT ?1")?
                .query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<(String, i64, i64)>>>()?;
            let upto = noted.last().map_or(0, |n| n.2);
            let mut changes = Vec::with_capacity(noted.len());
            let mut version = view.prepare_cached(&version_sql())?;
            for (key, seq, _) in noted {
                let row = version
                    .query_row(params![key, seq], listed_from_row)
                    .optional();
                changes.push(match readable(&key, seq, row)? {
                    Some(l) => Change::Listed(Box::new(l)),
                    None => Change::Gone { key, seq },
                });
            }
            Ok(Changes {
                following,
                changes,
                upto,
            })
        })
        .await
    }

    /// Drops the changes up to `upto`: the index has them. The follower holds
    /// the token `now` from here on; `PreconditionFailed` when `was` is not
    /// its token any more.
    pub async fn take_changes(
        &self,
        bucket: &str,
        bucket_id: &str,
        upto: i64,
        was: String,
        now: String,
    ) -> Result<()> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        h.db.take_changes(upto, was, now).await
    }

    /// Up to `limit` versions after `after` (file and number), by file and
    /// number; the next page begins after the second value returned. `None`
    /// there: these were the last.
    pub async fn listed_after(
        &self,
        bucket: &str,
        bucket_id: &str,
        after: (String, i64),
        limit: usize,
    ) -> Result<(Vec<Listed>, Option<(String, i64)>)> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        h.db.read(move |c| {
            let mut page = c.prepare_cached(&format!(
                "SELECT {VERSION_COLS}, written_by FROM versions \
                 WHERE (key, seq) > (?1, ?2) ORDER BY key, seq LIMIT ?3"
            ))?;
            let mut rows = page.query(params![after.0, after.1, limit as i64])?;
            let mut listed = Vec::new();
            let mut last = None;
            let mut read = 0;
            while let Some(r) = rows.next()? {
                read += 1;
                let (key, seq): (String, i64) = (r.get(0)?, r.get(1)?);
                if !r.get::<_, bool>("is_delete_marker")? {
                    let row = listed_from_row(r).map(Some);
                    listed.extend(readable(&key, seq, row)?);
                }
                last = Some((key, seq));
            }
            Ok((listed, last.filter(|_| read == limit)))
        })
        .await
    }

    /// One version as the bucket has it now; `None` = it is gone.
    pub async fn listed_now(
        &self,
        bucket: &str,
        bucket_id: &str,
        key: &str,
        seq: i64,
    ) -> Result<Option<Listed>> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        let key = key.to_string();
        h.db.read(move |c| {
            let row = c
                .prepare_cached(&version_sql())?
                .query_row(params![key, seq], listed_from_row)
                .optional();
            readable(&key, seq, row)
        })
        .await
    }

    /// Where the bucket's changes stand.
    pub async fn following(&self, bucket: &str, bucket_id: &str) -> Result<Following> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        h.db.read(following).await
    }
}
