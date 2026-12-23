//! What a bucket holds now, for the host's register of documents. It only
//! reads. An object is told apart from another one that had its name before,
//! and a write from the write it replaced, also in a bucket without versions.

use std::sync::Arc;

use futures::StreamExt;
use rusqlite::params_from_iter;
use rusqlite::types::Value;

use super::engine::BucketHandle;
use super::sse::SseMode;
use super::volume::is_data_id;
use super::Engine;
use crate::error::{Error, Result};

/// Where in its changes a bucket stands. A write raises `last_seq`, a removal
/// lowers `versions`: while neither moves, the bucket holds the same objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BucketMark {
    last_seq: i64,
    versions: i64,
    /// When the newest of the current objects was written.
    pub newest_ms: i64,
}

/// A current object as its last write left it.
#[derive(Clone, PartialEq, Eq)]
pub struct HeldObject {
    pub key: String,
    /// The same through every overwrite, another one after a deletion.
    pub object_id: String,
    /// This write alone. Random, so a volume brought back from a snapshot
    /// never gives it to another write, as it does with sequence numbers.
    pub write_id: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub modified_ms: i64,
    /// Only its client has the key to read it (SSE-C).
    pub customer_key: bool,
}

/// Where a listing goes on.
#[derive(Clone, PartialEq, Eq)]
pub enum After {
    /// All objects by key; the empty key comes before all of them.
    Key(String),
    /// By the time of the last write, then by key.
    Write(i64, String),
}

impl Engine {
    /// The bucket of that name while it still is the one with this id.
    pub(super) async fn held_bucket(
        &self,
        bucket: &str,
        bucket_id: &str,
    ) -> Result<Arc<BucketHandle>> {
        let h = self.bucket(bucket).await?;
        if h.record.bucket_id != bucket_id {
            return Err(Error::NoSuchBucket);
        }
        Ok(h)
    }

    pub async fn bucket_mark(&self, bucket: &str, bucket_id: &str) -> Result<BucketMark> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        h.db.read(|c| {
            Ok(c.query_row(
                "SELECT last_seq, versions, \
                 (SELECT COALESCE(max(last_modified_ms), 0) FROM current) FROM stats WHERE id = 1",
                [],
                |r| {
                    Ok(BucketMark {
                        last_seq: r.get(0)?,
                        versions: r.get(1)?,
                        newest_ms: r.get(2)?,
                    })
                },
            )?)
        })
        .await
    }

    /// Up to `limit` current objects after `after`.
    pub async fn held_objects(
        &self,
        bucket: &str,
        bucket_id: &str,
        after: After,
        limit: usize,
    ) -> Result<Vec<HeldObject>> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        h.db.read(move |c| {
            let (range, args) = match after {
                After::Key(key) => (
                    "c.key > ?2 ORDER BY c.key",
                    vec![Value::from(limit as i64), key.into()],
                ),
                After::Write(ms, key) => (
                    "(c.last_modified_ms, c.key) > (?3, ?2) ORDER BY c.last_modified_ms, c.key",
                    vec![Value::from(limit as i64), key.into(), ms.into()],
                ),
            };
            let mut stmt = c.prepare_cached(&format!(
                "SELECT c.key, COALESCE(v.object_id, v.data_id), v.data_id, v.size, \
                 v.content_type, c.last_modified_ms, v.sse_mode \
                 FROM current c JOIN versions v ON v.key = c.key AND v.seq = c.seq \
                 WHERE v.data_id IS NOT NULL AND {range} LIMIT ?1"
            ))?;
            let rows = stmt.query_map(params_from_iter(args), |r| {
                Ok(HeldObject {
                    key: r.get(0)?,
                    object_id: r.get(1)?,
                    write_id: r.get(2)?,
                    size: r.get::<_, i64>(3)?.max(0) as u64,
                    content_type: r.get(4)?,
                    modified_ms: r.get(5)?,
                    customer_key: r.get::<_, Option<String>>(6)?.as_deref()
                        == Some(SseMode::Customer.as_str()),
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    /// For each key the id of the object it names now, `None` for a free name.
    pub async fn held_ids(
        &self,
        bucket: &str,
        bucket_id: &str,
        keys: Vec<String>,
    ) -> Result<Vec<Option<String>>> {
        let h = self.held_bucket(bucket, bucket_id).await?;
        h.db.read(move |c| {
            keys.iter()
                .map(|key| super::meta::object_id(c, key))
                .collect()
        })
        .await
    }

    /// The content of one write, whole and decrypted. `NoSuchVersion` once
    /// the key names another write, `EntityTooLarge` above `limit` before
    /// anything is read. A stop of the engine ends it at the next block.
    pub async fn read_held(
        &self,
        bucket: &str,
        bucket_id: &str,
        key: &str,
        write_id: &str,
        limit: u64,
    ) -> Result<Vec<u8>> {
        // The volume is not given to another engine while this reads it.
        let _work = self.work()?;
        let h = self.held_bucket(bucket, bucket_id).await?;
        let rec =
            h.db.get(key.to_string())
                .await?
                .filter(|rec| rec.data_id.as_deref() == Some(write_id))
                .ok_or(Error::NoSuchVersion)?;
        if rec.size > limit {
            return Err(Error::EntityTooLarge);
        }
        let read_key = self.read_key(bucket_id, &rec, None).await?;
        let mut stream = self.read_stream(bucket_id, &rec, 0, rec.size, read_key)?;
        let mut content = Vec::with_capacity(rec.size as usize);
        while let Some(block) = stream.next().await {
            self.work()?;
            content.extend_from_slice(&block?);
        }
        Ok(content)
    }
}

impl HeldObject {
    /// Ids this engine writes. A database copied in from elsewhere may hold
    /// anything in their place.
    pub fn well_formed(&self) -> bool {
        is_data_id(&self.object_id) && is_data_id(&self.write_id)
    }
}
