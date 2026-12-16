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
//! engine's own bucket delete marked them with a tombstone (owner decision
//! P12). A tree that no registered bucket owns and no tombstone marks (a
//! volume restored from a copy, a registration lost) is counted and left in
//! place: [`Engine::orphans`] reports it, an administrator registers it
//! again or removes it.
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
use super::volume::segment_name;
use crate::error::Result;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    pub tmp_files: usize,
    pub part_files: usize,
    pub upload_dirs: usize,
    pub data_files: usize,
    /// Trees of buckets this engine deleted (tombstone), removed.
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

fn remove_any(path: &Path) -> bool {
    let r = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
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
                    }
                    Err(e) => tracing::warn!("s3 sweeper failed: {e}"),
                }
            }
        })
    }

    pub async fn sweep(self: &std::sync::Arc<Self>, min_age: Duration) -> Result<SweepReport> {
        let buckets = self.list_buckets().await?;
        let mut live: Vec<(String, String)> = Vec::new(); // (name, bucket_id)
        for b in &buckets {
            live.push((b.name.clone(), b.bucket_id.clone()));
        }
        let mut handles = Vec::new();
        for (b, (name, id)) in buckets.iter().zip(&live) {
            let h = self.bucket(name).await?;
            self.keep_bucket_records(&h, b).await;
            handles.push((id.clone(), h.db.clone()));
        }
        let vol = self.volume().clone();
        let mut rep = tokio::task::spawn_blocking(move || -> Result<SweepReport> {
            let mut rep = SweepReport::default();
            let live_ids: HashSet<&str> = handles.iter().map(|(id, _)| id.as_str()).collect();
            // Only a tree this engine deleted may go; anything else unknown
            // is counted and kept (P12).
            let mut unknown: HashSet<String> = HashSet::new();
            let mut unregistered = |bid: &str, path: &Path, rep: &mut SweepReport| {
                if live_ids.contains(bid) {
                    return;
                }
                if vol.has_tombstone(bid) {
                    // A delete still running removes its own trees.
                    if older_than(&vol.tombstone_dir().join(bid), min_age) && remove_any(path) {
                        rep.bucket_trees += 1;
                    }
                } else {
                    unknown.insert(bid.to_string());
                }
            };

            // 1. tmp/<rand>
            for e in fs::read_dir(vol.tmp_dir())?.flatten() {
                let p = e.path();
                if p.is_file() && older_than(&p, min_age) && remove_any(&p) {
                    rep.tmp_files += 1;
                }
            }

            // 2. tmp/mpu/<bucket>/<upload>/<part files>
            for be in fs::read_dir(vol.mpu_root())?.flatten() {
                let bid = be.file_name().to_string_lossy().into_owned();
                let Some((_, db)) = handles.iter().find(|(id, _)| *id == bid) else {
                    unregistered(&bid, &be.path(), &mut rep);
                    continue;
                };
                for ue in fs::read_dir(be.path())?.flatten() {
                    let uid = ue.file_name().to_string_lossy().into_owned();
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
                                if !set.contains(pe.file_name().to_string_lossy().as_ref())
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
                    unregistered(&bid, &be.path(), &mut rep);
                    continue;
                };
                for aa in fs::read_dir(be.path())?.flatten() {
                    for bb in fs::read_dir(aa.path())?.flatten() {
                        for f in fs::read_dir(bb.path())?.flatten() {
                            let name = f.file_name().to_string_lossy().into_owned();
                            let data_id = name.trim_end_matches(".d").to_string();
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
                let id = match name.split_once('.') {
                    Some((id, _)) if !id.is_empty() => id.to_string(),
                    _ => name.clone(),
                };
                unregistered(&id, &e.path(), &mut rep);
            }
            // 5. Tombstones whose trees are all gone; a tombstone of a bucket
            // that is registered is stale (its delete failed after the mark)
            // and must not doom a tree registered again later. Only once it
            // is older than `min_age`: a delete running now marked its bucket
            // before taking the registration, and its mark must outlive a
            // crash before the trees are gone.
            for e in fs::read_dir(vol.tombstone_dir())?.flatten() {
                let id = e.file_name().to_string_lossy().into_owned();
                let trees_left = vol.meta_dir().join(format!("{id}.db")).exists()
                    || vol.bucket_data_dir(&id).exists()
                    || vol.mpu_root().join(&id).exists();
                let stale = live_ids.contains(id.as_str()) && older_than(&e.path(), min_age);
                if stale || !trees_left {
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
        // the orphans search, which takes the lock.
        if rep.unknown_trees > 0 {
            rep.unknown_trees = self.orphans().await?.len();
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
                        let ok = match segs.and_then(|b| super::meta::cbor_de::<Vec<u64>>(&b)) {
                            None => fs::metadata(vol.data_path(&bid, &data_id, false))
                                .is_ok_and(|m| m.len() == on_disk(size)),
                            Some(sizes) => {
                                let dir = vol.data_path(&bid, &data_id, true);
                                sizes.iter().enumerate().all(|(i, len)| {
                                    fs::metadata(dir.join(segment_name(i)))
                                        .is_ok_and(|m| m.len() == on_disk(*len))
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
