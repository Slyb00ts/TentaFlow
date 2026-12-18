//! Sweeper and consistency scan (plan §5.3 step 7).
//!
//! Orphans come only from interrupted writes: a temporary file whose request
//! died, a part file whose upload is gone, a data file renamed into place
//! whose metadata commit never happened. Inside a registered bucket they are
//! removed once older than `min_age`, so writes in flight are never touched.
//! The reverse state (a row without its file) cannot arise from the write
//! order; the consistency scan reports it as an error instead of fixing it.
//!
//! Whole bucket trees (database, data, uploads) are removed only when this
//! engine's own bucket delete committed (owner decision P12, review S3-6-3
//! B4): the delete marks a bucket with an intent before its registration
//! goes and commits the mark after. An intent alone never lets the sweeper
//! remove anything; a tree that no registered bucket owns and whose delete
//! did not commit (a volume restored from a copy, a registration lost, a
//! delete interrupted midway) is counted and left in place:
//! [`Engine::orphans`] reports it, an administrator registers it again or
//! removes it. Names that are not bucket ids are never touched.
//!
//! Each pass also records the registration of every bucket in its own
//! database (for a later re-registration) and delivers audit entries left
//! in the buckets' outboxes.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use rusqlite::OptionalExtension;

use super::engine::Engine;
use super::volume::{
    is_bucket_id, is_data_id, is_random_name, is_upload_id, part_file_name, segment_name,
    DeleteMark,
};
use crate::error::Result;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    pub tmp_files: usize,
    pub part_files: usize,
    pub upload_dirs: usize,
    pub data_files: usize,
    /// Trees of buckets whose delete committed, removed.
    pub bucket_trees: usize,
    /// Trees no registered bucket owns and no tombstone marks: kept.
    pub unknown_trees: usize,
}

fn older_than(path: &Path, min_age: Duration) -> bool {
    fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age >= min_age)
}

/// A directory entry that is a real directory (a symbolic link is never
/// followed: a tree copied in from elsewhere cannot lead the sweeper to
/// files outside the volume, audit S3-6-3 N21).
fn real_dir(e: &fs::DirEntry) -> bool {
    e.file_type().is_ok_and(|t| t.is_dir())
}

/// Removes a file or tree; a symbolic link is removed itself, never what
/// it points at.
fn remove_any(path: &Path) -> bool {
    let r = match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    r.is_ok()
}

impl Engine {
    /// Runs [`Engine::sweep`] now and then every `interval`, removing orphans
    /// older than `min_age`. The task holds only a weak reference and ends
    /// when the engine is dropped.
    pub fn spawn_sweeper(
        self: &std::sync::Arc<Self>,
        interval: Duration,
        min_age: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let weak = std::sync::Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval.max(Duration::from_secs(1)));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let Some(engine) = weak.upgrade() else {
                    break;
                };
                match engine.sweep(min_age).await {
                    Ok(rep) => {
                        if rep.unknown_trees > 0 {
                            tracing::warn!(
                                unknown = rep.unknown_trees,
                                "s3 sweeper: bucket trees on the volume without a registration \
                                 are kept; register them again or remove them by hand"
                            );
                        }
                        let removed = SweepReport {
                            unknown_trees: 0,
                            ..rep.clone()
                        };
                        if removed != SweepReport::default() {
                            tracing::info!(?rep, "s3 sweeper removed orphans");
                        }
                        // One line per finished pass: an operator, and the
                        // restore gate, see that a pass ran to its end
                        // (review S3-6-3 D8).
                        tracing::info!(unknown = rep.unknown_trees, "s3 sweeper pass finished");
                    }
                    Err(e) => tracing::warn!("s3 sweeper failed: {e}"),
                }
            }
        })
    }

    pub async fn sweep(self: &std::sync::Arc<Self>, min_age: Duration) -> Result<SweepReport> {
        self.volume().check_layout()?;
        let buckets = self.list_buckets().await?;
        let mut live: Vec<(String, String)> = Vec::new(); // (name, bucket_id)
        for b in &buckets {
            live.push((b.name.clone(), b.bucket_id.clone()));
        }
        let mut handles = Vec::new();
        for (b, (name, id)) in buckets.iter().zip(&live) {
            let h = match self.bucket(name).await {
                Ok(h) => h,
                // Deleted since the list was taken.
                Err(crate::error::Error::NoSuchBucket) => continue,
                Err(e) => return Err(e),
            };
            // The name was deleted and created again (another id) since
            // the list was taken: nothing of the listed id is written into
            // the new bucket's database or tied to its handle (review
            // S3-6-3 D6). Its trees are kept: the id still counts as live.
            if h.record.bucket_id != *id {
                continue;
            }
            self.keep_bucket_records(&h, b).await;
            handles.push((id.clone(), h.db.clone()));
        }
        let listed: HashSet<String> = live.iter().map(|(_, id)| id.clone()).collect();
        let vol = self.volume().clone();
        let mut rep = tokio::task::spawn_blocking(move || -> Result<SweepReport> {
            // The volume's own directories may have become links since it
            // opened: nothing is listed or removed through one (audit
            // S3-6-4 N33).
            vol.check_layout()?;
            let mut rep = SweepReport::default();
            let live_ids: HashSet<&str> = listed.iter().map(|id| id.as_str()).collect();
            // Only a tree whose delete committed may go; anything else
            // unknown is counted and kept (P12, B4).
            let mut unknown: HashSet<String> = HashSet::new();
            let mut unregistered = |bid: &str, path: &Path, rep: &mut SweepReport| -> Result<()> {
                if live_ids.contains(bid) || !is_bucket_id(bid) {
                    return Ok(());
                }
                if vol.delete_mark(bid)? == Some(DeleteMark::Committed) {
                    if remove_any(path) {
                        rep.bucket_trees += 1;
                    }
                } else {
                    unknown.insert(bid.to_string());
                }
                Ok(())
            };

            // Only names this engine gives are removed below: whoever else
            // writes to the volume chooses the others (audit S3-6-5 N41).
            // 1. tmp/<rand>
            for e in fs::read_dir(vol.tmp_dir())?.flatten() {
                let p = e.path();
                let file = e.file_type().is_ok_and(|t| t.is_file());
                let ours = e.file_name().to_str().is_some_and(is_random_name);
                if file && ours && older_than(&p, min_age) && remove_any(&p) {
                    rep.tmp_files += 1;
                }
            }

            // 2. tmp/mpu/<bucket>/<upload>/<part files>
            for be in fs::read_dir(vol.mpu_root())?.flatten() {
                let bid = be.file_name().to_string_lossy().into_owned();
                let Some((_, db)) = handles.iter().find(|(id, _)| *id == bid) else {
                    unregistered(&bid, &be.path(), &mut rep)?;
                    continue;
                };
                if !real_dir(&be) {
                    continue;
                }
                for ue in fs::read_dir(be.path())?.flatten().filter(real_dir) {
                    let uid = ue.file_name().to_string_lossy().into_owned();
                    if !is_upload_id(&uid) {
                        continue;
                    }
                    let referenced: Option<HashSet<String>> = db.read_blocking(|c| {
                        let exists = c
                            .query_row("SELECT 1 FROM uploads WHERE upload_id = ?1", [&uid], |_| {
                                Ok(())
                            })
                            .optional()?
                            .is_some();
                        if !exists {
                            return Ok(None);
                        }
                        let mut st =
                            c.prepare("SELECT tmp_path FROM parts WHERE upload_id = ?1")?;
                        // Rows written before S3-3 hold absolute paths; compare
                        // the last component of either form.
                        let set = st
                            .query_map([&uid], |r| r.get::<_, String>(0))?
                            .map(|v| {
                                v.map(|p| {
                                    Path::new(&p)
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or(p)
                                })
                            })
                            .collect::<rusqlite::Result<HashSet<_>>>()?;
                        Ok(Some(set))
                    })?;
                    match referenced {
                        None => {
                            if older_than(&ue.path(), min_age) && remove_any(&ue.path()) {
                                rep.upload_dirs += 1;
                            }
                        }
                        Some(set) => {
                            for pe in fs::read_dir(ue.path())?.flatten() {
                                let p = pe.path();
                                let name = pe.file_name().to_string_lossy().into_owned();
                                if part_file_name(&name) == Some(name.as_str())
                                    && !set.contains(&name)
                                    && older_than(&p, min_age)
                                    && remove_any(&p)
                                {
                                    rep.part_files += 1;
                                }
                            }
                        }
                    }
                }
            }

            // 3. data/<bucket>/<aa>/<bb>/<data_id>[.d]
            for be in fs::read_dir(vol.data_root())?.flatten() {
                let bid = be.file_name().to_string_lossy().into_owned();
                let Some((_, db)) = handles.iter().find(|(id, _)| *id == bid) else {
                    unregistered(&bid, &be.path(), &mut rep)?;
                    continue;
                };
                if !real_dir(&be) {
                    continue;
                }
                for aa in fs::read_dir(be.path())?.flatten().filter(real_dir) {
                    for bb in fs::read_dir(aa.path())?.flatten().filter(real_dir) {
                        for f in fs::read_dir(bb.path())?.flatten() {
                            let name = f.file_name().to_string_lossy().into_owned();
                            let data_id = name.strip_suffix(".d").unwrap_or(&name).to_string();
                            if !is_data_id(&data_id) {
                                continue;
                            }
                            let known = db.read_blocking(|c| {
                                Ok(c.query_row(
                                    "SELECT 1 FROM versions WHERE data_id = ?1",
                                    [&data_id],
                                    |_| Ok(()),
                                )
                                .optional()?
                                .is_some())
                            })?;
                            if !known && older_than(&f.path(), min_age) && remove_any(&f.path()) {
                                rep.data_files += 1;
                            }
                        }
                    }
                }
            }

            // 4. Databases of buckets that are not registered here.
            for e in fs::read_dir(vol.meta_dir())?.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let id = ["", "-wal", "-shm"]
                    .iter()
                    .find_map(|sfx| name.strip_suffix(&format!(".db{sfx}")));
                if let Some(id) = id {
                    unregistered(id, &e.path(), &mut rep)?;
                }
            }
            // 5. Committed marks whose trees are all gone. An intent mark
            // stays: the next open of a registered bucket removes it, an
            // administrator decides about an unregistered one.
            for e in fs::read_dir(vol.tombstone_dir())?.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Some(id) = name.strip_suffix(".deleted").filter(|id| is_bucket_id(id)) else {
                    continue;
                };
                // Only a tree known to be gone lets the mark go: one that
                // cannot be checked may still be there (review S3-6-4).
                let left = |p: std::path::PathBuf| {
                    !matches!(fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
                };
                let trees_left = ["", "-wal", "-shm"]
                    .iter()
                    .any(|sfx| left(vol.meta_dir().join(format!("{id}.db{sfx}"))))
                    || left(vol.bucket_data_dir(id))
                    || left(vol.mpu_root().join(id));
                if !trees_left && !live_ids.contains(id) {
                    let _ = fs::remove_file(e.path());
                }
            }
            rep.unknown_trees = unknown.len();
            Ok(rep)
        })
        .await
        .map_err(|e| crate::error::Error::Internal(e.to_string()))??;
        // The pass above saw the volume without the `trees` lock, so a bucket
        // being created counted as unknown; the count reported is that of
        // the orphans search, which takes the lock (ids only: no database
        // is opened for a count, review S3-6-3 D6).
        if rep.unknown_trees > 0 {
            rep.unknown_trees = self.orphan_ids().await?.len();
        }
        Ok(rep)
    }

    /// The bucket's registration recorded in its own database (buckets
    /// created before schema v6 get it here), and its undelivered audit
    /// entries delivered. Failures are logged: the next pass tries again.
    async fn keep_bucket_records(
        &self,
        h: &super::engine::BucketHandle,
        record: &crate::platform::BucketRecord,
    ) {
        if h.record.bucket_id != record.bucket_id {
            return;
        }
        let stored =
            h.db.read(|c| {
                Ok(
                    c.query_row("SELECT record FROM identity WHERE id = 1", [], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()?,
                )
            })
            .await;
        let current = serde_json::to_string(record).ok();
        if matches!(&stored, Ok(s) if *s != current) {
            if let Err(e) = h.db.set_identity(record).await {
                tracing::warn!(bucket = %record.name, "s3 sweeper: registration not recorded: {e}");
            }
        }
        if let Err(e) = self.deliver_audit(h).await {
            tracing::warn!(bucket = %record.name, "s3 sweeper: audit entries still wait: {e}");
        }
    }

    /// Rows whose data is missing or shorter than recorded: `bucket/key` list.
    pub async fn scan_consistency(self: &std::sync::Arc<Self>) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        for b in self.list_buckets().await? {
            let h = self.bucket(&b.name).await?;
            let vol = self.volume().clone();
            let bid = b.bucket_id.clone();
            let name = b.name.clone();
            let mut found = h
                .db
                .read(move |c| {
                    let mut st = c.prepare(
                        "SELECT key, data_id, size, segments, sse_mode IS NOT NULL FROM versions WHERE data_id IS NOT NULL",
                    )?;
                    let mut out = Vec::new();
                    let rows = st.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)? as u64,
                            r.get::<_, Option<Vec<u8>>>(3)?,
                            r.get::<_, bool>(4)?,
                        ))
                    })?;
                    for row in rows {
                        let (key, data_id, size, segs, sealed) = row?;
                        // An encrypted segment holds its header and one tag
                        // per package besides the recorded plaintext.
                        let on_disk = |plain: u64| {
                            if sealed {
                                super::sse::sealed_len(plain)
                            } else {
                                plain
                            }
                        };
                        let multipart = segs.as_ref().map(|b| super::meta::cbor_de::<Vec<u64>>(b));
                        let ok = match (vol.data_path(&bid, &data_id, multipart.is_some()), multipart) {
                            (Err(_), _) => false,
                            (Ok(p), None) => fs::symlink_metadata(p)
                                .is_ok_and(|m| m.is_file() && m.len() == on_disk(size)),
                            (Ok(_), Some(None)) => false,
                            (Ok(dir), Some(Some(sizes))) => {
                                sizes.iter().enumerate().all(|(i, len)| {
                                    fs::symlink_metadata(dir.join(segment_name(i)))
                                        .is_ok_and(|m| m.is_file() && m.len() == on_disk(*len))
                                })
                            }
                        };
                        if !ok {
                            out.push(format!("{name}/{key}"));
                        }
                    }
                    Ok(out)
                })
                .await?;
            problems.append(&mut found);
        }
        Ok(problems)
    }
}
