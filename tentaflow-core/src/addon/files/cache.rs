// =============================================================================
// File: addon/files/cache.rs - eviction of fetched addon file bytes
// Purpose: bytes a reader fetched over the mesh (`BlobOrigin::Cache`) are a
//          cache: the bytes an instance holds on this node stay within its
//          file quota (the admin setting, 10 GiB by default; at most 512 MiB
//          on a phone), and room is made by dropping the least recently read
//          cached blobs. Bytes committed here or replicated here are never
//          evicted - a node may be their only holder.
// Example: cache::make_room(&index, &dir, size, cache::budget(&db, addon_id))?;
// =============================================================================

use std::path::Path;

use rusqlite::OptionalExtension;

use super::store::{self, BlobOrigin};
use super::{on_phone, quota_bytes, FileError};
use crate::db::DbPool;

/// Most a phone keeps of one instance's files, whatever the quota says.
pub const PHONE_BUDGET_BYTES: u64 = 512 * 1024 * 1024;

/// Bytes the instance may hold on this node, `None` = no limit.
pub fn budget(db: &DbPool, addon_id: &str) -> Option<u64> {
    let quota = quota_bytes(db, addon_id);
    if on_phone() {
        Some(quota.map_or(PHONE_BUDGET_BYTES, |q| q.min(PHONE_BUDGET_BYTES)))
    } else {
        quota
    }
}

/// Evicts cached blobs, least recently read first, until `incoming` more
/// bytes fit into `budget`. Returns how many were evicted; `QuotaExceeded`
/// when even an empty cache leaves no room. Called with the instance lock
/// held.
pub fn make_room(
    index: &rusqlite::Connection,
    dir: &Path,
    incoming: u64,
    budget: Option<u64>,
) -> Result<usize, FileError> {
    let Some(budget) = budget else {
        return Ok(0);
    };
    let held: i64 = index
        .query_row(
            "SELECT COALESCE(SUM(size), 0) FROM local_blobs",
            [],
            |row| row.get(0),
        )
        .map_err(|_| FileError::Io)?;
    let mut held = held.max(0) as u64;
    let mut evicted = 0;
    while held.saturating_add(incoming) > budget {
        let oldest: Option<(String, i64)> = index
            .query_row(
                "SELECT sha, size FROM local_blobs WHERE origin = ?1 \
                 ORDER BY last_access_ms, sha LIMIT 1",
                [BlobOrigin::Cache as i64],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| FileError::Io)?;
        let Some((sha, size)) = oldest else {
            return Err(FileError::QuotaExceeded);
        };
        match std::fs::remove_file(store::blob_path(dir, &sha)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(FileError::Io),
        }
        index
            .execute("DELETE FROM local_blobs WHERE sha = ?1", [&sha])
            .map_err(|_| FileError::Io)?;
        held = held.saturating_sub(size.max(0) as u64);
        evicted += 1;
    }
    Ok(evicted)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Over budget, eviction takes cached blobs in least-recently-read order
    /// and stops when the bytes fit; committed and replicated bytes stay even
    /// when that means refusing the new bytes.
    #[test]
    fn cache_eviction_never_drops_local_or_replicated() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        let index = store::open_index(dir).expect("index");
        let blobs = [
            ("a", BlobOrigin::Local, 0),
            ("b", BlobOrigin::Replicated, 0),
            ("c", BlobOrigin::Cache, 300),
            ("d", BlobOrigin::Cache, 100),
            ("e", BlobOrigin::Cache, 200),
        ];
        for (name, origin, last_access) in blobs {
            let sha = name.repeat(64);
            let path = store::blob_path(dir, &sha);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            std::fs::write(&path, [0u8; 10]).expect("blob");
            index
                .execute(
                    "INSERT INTO local_blobs (sha, size, origin, last_access_ms, created_ms) \
                     VALUES (?1, 10, ?2, ?3, 0)",
                    rusqlite::params![sha, origin as i64, last_access],
                )
                .expect("row");
        }
        let present = |name: &str| store::blob_path(dir, &name.repeat(64)).is_file();

        // 50 held + 15 incoming in 50: the two least recently read go.
        assert_eq!(make_room(&index, dir, 15, Some(50)), Ok(2));
        assert!(!present("d") && !present("e"));
        assert!(present("a") && present("b") && present("c"));

        // Only local and replicated bytes left to drop: refused, both kept.
        assert_eq!(
            make_room(&index, dir, 15, Some(20)),
            Err(FileError::QuotaExceeded)
        );
        assert!(present("a") && present("b") && !present("c"));
        let origins: Vec<i64> = index
            .prepare("SELECT origin FROM local_blobs ORDER BY sha")
            .expect("stmt")
            .query_map([], |row| row.get(0))
            .expect("rows")
            .collect::<rusqlite::Result<_>>()
            .expect("origins");
        assert_eq!(origins, vec![0, 1]);
    }
}
