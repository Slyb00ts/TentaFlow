//! Sweeper and consistency scan (plan §5.3 step 7).
//!
//! Orphans come only from interrupted writes: a temporary file whose request
//! died, a part file whose upload is gone, a data file renamed into place
//! whose metadata commit never happened, a bucket removed halfway. All are
//! removed once older than `min_age`, so writes in flight are never touched.
//! The reverse state (a row without its file) cannot arise from the write
//! order; the consistency scan reports it as an error instead of fixing it.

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
    pub bucket_trees: usize,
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
    pub async fn sweep(self: &std::sync::Arc<Self>, min_age: Duration) -> Result<SweepReport> {
        let buckets = self.list_buckets().await?;
        let mut live: Vec<(String, String)> = Vec::new(); // (name, bucket_id)
        for b in &buckets {
            live.push((b.name.clone(), b.bucket_id.clone()));
        }
        let mut handles = Vec::new();
        for (name, id) in &live {
            handles.push((id.clone(), self.bucket(name).await?.db.clone()));
        }
        let vol = self.volume().clone();
        tokio::task::spawn_blocking(move || -> Result<SweepReport> {
            let mut rep = SweepReport::default();
            let live_ids: HashSet<&str> = handles.iter().map(|(id, _)| id.as_str()).collect();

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
                    if older_than(&be.path(), min_age) && remove_any(&be.path()) {
                        rep.bucket_trees += 1;
                    }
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
                        let set = st
                            .query_map([&uid], |r| r.get::<_, String>(0))?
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
                                if !set.contains(p.to_string_lossy().as_ref())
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
                    if !live_ids.contains(bid.as_str())
                        && older_than(&be.path(), min_age)
                        && remove_any(&be.path())
                    {
                        rep.bucket_trees += 1;
                    }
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

            // 4. Databases of buckets that are no longer registered.
            for e in fs::read_dir(vol.meta_dir())?.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let id = name.split('.').next().unwrap_or_default();
                if !live_ids.contains(id) && older_than(&e.path(), min_age) && remove_any(&e.path())
                {
                    rep.bucket_trees += 1;
                }
            }
            Ok(rep)
        })
        .await
        .map_err(|e| crate::error::Error::Internal(e.to_string()))?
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
                        "SELECT key, data_id, size, segments FROM versions WHERE data_id IS NOT NULL",
                    )?;
                    let mut out = Vec::new();
                    let rows = st.query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)? as u64,
                            r.get::<_, Option<Vec<u8>>>(3)?,
                        ))
                    })?;
                    for row in rows {
                        let (key, data_id, size, segs) = row?;
                        let ok = match segs.and_then(|b| super::meta::cbor_de::<Vec<u64>>(&b)) {
                            None => fs::metadata(vol.data_path(&bid, &data_id, false)).is_ok_and(|m| m.len() == size),
                            Some(sizes) => {
                                let dir = vol.data_path(&bid, &data_id, true);
                                sizes.iter().enumerate().all(|(i, len)| {
                                    fs::metadata(dir.join(segment_name(i))).is_ok_and(|m| m.len() == *len)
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
