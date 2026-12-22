// =============================================================================
// File: addon/files/gc.rs - per-node sweep of addon file bytes
// Purpose: every node removes, on its own, the bytes no live metadata row
//          needs any more. A blob only tombstoned rows name goes after a
//          short grace (a delete racing a commit of the same content keeps
//          it); a blob no row names at all waits a week, because replicated
//          bytes may arrive before their row. Staged uploads expire after
//          their TTL, chunks whose manifest never came after a week, an
//          abandoned mesh fetch after an hour, and cached bytes over the
//          instance's budget. Nothing here replicates: a tombstone already
//          did.
// Example: gc::spawn_sweeper(db.clone(), shutdown_rx);
// =============================================================================

use std::path::Path;
use std::time::Duration;

use super::store::{self, now_ms};
use super::FileError;
use crate::db::DbPool;

/// How often the sweep runs.
const SWEEP_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// A blob only tombstoned rows name is removed this long after the sweep
/// first saw it so.
pub const TOMBSTONED_GRACE_MS: i64 = 10 * 60 * 1000;
/// A blob no row names, or chunks without their manifest, wait this long.
pub const ORPHAN_GRACE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SweepReport {
    pub blobs_removed: usize,
    pub staged_removed: usize,
    pub incoming_removed: usize,
    pub cache_evicted: usize,
    pub fetch_removed: usize,
}

/// Runs the sweep every [`SWEEP_INTERVAL`] until shutdown, on the blocking
/// pool.
pub fn spawn_sweeper(db: DbPool, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = shutdown.changed() => return,
            }
            let db = db.clone();
            if let Err(e) = tokio::task::spawn_blocking(move || sweep_all(&db)).await {
                tracing::warn!(error = %e, "file store sweep task failed");
            }
        }
    });
}

/// Sweeps every installed instance that ever stored a file on this node.
pub fn sweep_all(db: &DbPool) {
    super::archive::expire();
    let addons = match crate::db::repository::list_addons(db) {
        Ok(addons) => addons,
        Err(e) => {
            tracing::warn!(error = %e, "file store sweep: listing addons failed");
            return;
        }
    };
    let org_id = "org-default";
    for addon in addons {
        let has_files = crate::addon::fs_sandbox::addon_data_dir_no_create(org_id, &addon.addon_id)
            .is_ok_and(|dir| dir.join("files").is_dir());
        if !has_files {
            continue;
        }
        let budget = super::cache::budget(db, &addon.addon_id);
        match sweep_instance(org_id, &addon.addon_id, now_ms(), budget) {
            Ok(report) if report != SweepReport::default() => tracing::debug!(
                addon_id = %addon.addon_id,
                blobs = report.blobs_removed,
                staged = report.staged_removed,
                incoming = report.incoming_removed,
                evicted = report.cache_evicted,
                fetch = report.fetch_removed,
                "file store sweep"
            ),
            Ok(_) => {}
            Err(e) => tracing::warn!(
                addon_id = %addon.addon_id,
                error = e.kind(),
                "file store sweep failed"
            ),
        }
    }
}

/// What the metadata rows of the instance say about one digest.
enum Reference {
    Live,
    TombstonedOnly,
    None,
}

fn reference_of(
    conn: &rusqlite::Connection,
    decls: &[super::FileStoreDecl],
    sha: &str,
) -> Result<Reference, FileError> {
    let mut tombstoned = false;
    for decl in decls {
        let (live, dead): (i64, i64) = conn
            .query_row(
                &format!(
                    "SELECT COALESCE(SUM(deleted_at IS NULL), 0), COALESCE(SUM(deleted_at IS NOT NULL), 0) \
                     FROM \"{}\" WHERE sha256 = ?1",
                    decl.table.replace('"', "\"\"")
                ),
                [sha],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|_| FileError::Io)?;
        if live > 0 {
            return Ok(Reference::Live);
        }
        tombstoned |= dead > 0;
    }
    Ok(if tombstoned {
        Reference::TombstonedOnly
    } else {
        Reference::None
    })
}

/// One pass over one instance, as of `now`, keeping its bytes on this node
/// within `budget`.
pub fn sweep_instance(
    org_id: &str,
    addon_id: &str,
    now: i64,
    budget: Option<u64>,
) -> Result<SweepReport, FileError> {
    let dir = store::files_dir(org_id, addon_id)?;
    let lock = store::instance_lock(org_id, addon_id);
    let _guard = lock.lock();
    let mut report = SweepReport {
        staged_removed: store::sweep_staging(&dir, now)?,
        ..SweepReport::default()
    };
    let pool =
        crate::addon::storage_sql::open_addon_db(org_id, addon_id).map_err(|_| FileError::Io)?;
    let decls = pool.file_stores();
    let conn = pool.get().map_err(|_| FileError::Io)?;
    let index = store::open_index(&dir)?;
    let blobs: Vec<(String, Option<i64>)> = {
        let mut stmt = index
            .prepare("SELECT sha, unreferenced_since_ms FROM local_blobs")
            .map_err(|_| FileError::Io)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|_| FileError::Io)?;
        rows.collect::<rusqlite::Result<_>>()
            .map_err(|_| FileError::Io)?
    };
    for (sha, since) in blobs {
        let grace = match reference_of(&conn, &decls, &sha)? {
            Reference::Live => {
                if since.is_some() {
                    index
                        .execute(
                            "UPDATE local_blobs SET unreferenced_since_ms = NULL WHERE sha = ?1",
                            [&sha],
                        )
                        .map_err(|_| FileError::Io)?;
                }
                continue;
            }
            Reference::TombstonedOnly => TOMBSTONED_GRACE_MS,
            Reference::None => ORPHAN_GRACE_MS,
        };
        let Some(since) = since else {
            index
                .execute(
                    "UPDATE local_blobs SET unreferenced_since_ms = ?1 WHERE sha = ?2",
                    rusqlite::params![now, sha],
                )
                .map_err(|_| FileError::Io)?;
            continue;
        };
        if now - since < grace {
            continue;
        }
        match std::fs::remove_file(store::blob_path(&dir, &sha)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(FileError::Io),
        }
        index
            .execute("DELETE FROM local_blobs WHERE sha = ?1", [&sha])
            .map_err(|_| FileError::Io)?;
        report.blobs_removed += 1;
    }
    // A lowered quota leaves more cached bytes than it allows; with nothing
    // cached left to drop the rest is committed or replicated and stays.
    report.cache_evicted = match super::cache::make_room(&index, &dir, 0, budget) {
        Ok(evicted) => evicted,
        Err(FileError::QuotaExceeded) => 0,
        Err(e) => return Err(e),
    };
    report.incoming_removed = sweep_incoming(&dir.join("incoming"))?;
    report.fetch_removed = sweep_fetch(org_id, addon_id, &dir.join("fetch"));
    Ok(report)
}

/// Removes partial fetches no running fetch owns and nobody touched for the
/// staging TTL; a later read starts over.
fn sweep_fetch(org_id: &str, addon_id: &str, fetch: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(fetch) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let owned = path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|sha| super::fetch::is_running(org_id, addon_id, sha));
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_millis() as i64 >= store::STAGING_TTL_MS);
        if !owned && stale && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn sweep_incoming(incoming: &Path) -> Result<usize, FileError> {
    let Ok(entries) = std::fs::read_dir(incoming) else {
        return Ok(0);
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_millis() as i64 >= ORPHAN_GRACE_MS);
        if stale && std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::files::testing::{commit_as, decl, instance, stage, with_home, ORG};
    use sha2::Digest;
    use tentaflow_sdk_spec::FileDeleteTarget;

    /// A staged upload commits only in its instance and for its user; a
    /// tombstone frees the bytes on the sweep after the grace, unless a live
    /// file of another scope still names the same content.
    #[test]
    fn staged_ref_bound_and_tombstone_gc_keeps_shared_sha() {
        with_home(|_| {
            let addon = instance("files-gc");
            let other = instance("files-gc-other");
            let bytes = b"same bytes";

            let first = stage(&addon, "u1", "up-1", bytes);
            assert_eq!(
                commit_as(&addon, &first, "n1", "u2"),
                Err(FileError::NotFound)
            );
            assert_eq!(
                commit_as(&other, &first, "n1", "u1"),
                Err(FileError::NotFound)
            );
            let f1 = commit_as(&addon, &first, "n1", "u1").expect("commit n1");
            let f2 = commit_as(&addon, &stage(&addon, "u1", "up-2", bytes), "n2", "u1")
                .expect("commit n2");
            assert_ne!(f1, f2);

            let dir = store::files_dir(ORG, &addon).expect("dir");
            let sha = hex::encode(sha2::Sha256::digest(bytes));
            let blob = store::blob_path(&dir, &sha);
            let decl = decl();
            store::delete(
                ORG,
                &addon,
                &decl,
                &FileDeleteTarget::File { file_id: f1 },
                "u1",
            )
            .expect("delete f1");
            let now = now_ms();
            let later = now + TOMBSTONED_GRACE_MS + 1;
            sweep_instance(ORG, &addon, now, None).expect("sweep");
            sweep_instance(ORG, &addon, later, None).expect("sweep");
            assert!(blob.is_file(), "a live file still names the bytes");

            let n2 = FileDeleteTarget::Scope {
                scope_id: "n2".into(),
            };
            store::delete(ORG, &addon, &decl, &n2, "u1").expect("delete n2");
            sweep_instance(ORG, &addon, now, None).expect("sweep");
            assert!(blob.is_file(), "the grace keeps the bytes");
            let report = sweep_instance(ORG, &addon, later, None).expect("sweep");
            assert_eq!(report.blobs_removed, 1);
            assert!(!blob.exists());
        });
    }
}
