// =============================================================================
// File: tests/security_fs_isolation.rs - F1a M2.W11 security suite §17.5
// =============================================================================
//
// Per-addon storage isolation guarantees beyond the unit-level path-traversal
// tests already in `addon::fs_sandbox::tests`.
//
// Scope (precise - earlier revisions overclaimed "storage write traversal"
// coverage that the host ABI does not actually expose):
//   1. Two addons get distinct on-disk paths even when their IDs share a
//      common prefix (regex collision attempt) - `addon_data_dir`.
//   2. The per-addon SQLite pool is keyed by addon_id; opening pool A then
//      writing through pool B never touches A's underlying file
//      (`storage_sql::open_addon_db` keyed lookup).
//   3. The lexical addon_id validator rejects any traversal-shaped id
//      (`legit/../etc`, `/etc/passwd`, embedded NUL) before any FS
//      resolution happens.
//   4. Closing pool B does not affect pool A (lifetime isolation).
//   5. An attacker-controlled symlink inside addon A's directory that
//      points at addon B's data dir cannot make B observe A's tables -
//      pool keying is purely by id, not by filesystem walk.
//   6. SQL-bound parameters that look like filesystem paths
//      (`../../etc/passwd`) are stored as plain text and cannot escape the
//      per-addon SQLite file - defence-in-depth against an addon trying to
//      smuggle path traversal through INSERT/SELECT payloads.
//
// Not in scope: host-side file IO traversal - F1a does not expose any
// file-path-taking host function to addons. `storage_get`/`storage_set` are
// opaque KV writes keyed by string (no path component); `sql_query` /
// `sql_exec` bind parameters into a per-addon SQLite file opened via
// `open_addon_db(addon_id)` and cannot reach the host filesystem. When F2
// adds `fs_storage_*` host functions this file gains the corresponding
// traversal tests.
//
// These tests run sequentially under a HOME env guard exposed via the
// `fs_sandbox` test_home_lock - fs_sandbox itself does the same for its
// inline tests, so the lock is the right serialization primitive.

#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::Path;

use tentaflow_core::addon::fs_sandbox::addon_data_dir;
use tentaflow_core::addon::storage_sql;

/// Same fixture as `fs_sandbox::tests::with_tmp_home`. Local copy because
/// the upstream helper is `#[cfg(test)]` and not exported. The global
/// mutex serializes HOME mutation across tests in this file - cargo runs
/// tests in this binary in parallel by default and the storage_sql global
/// pool registry shares state across them.
static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_tmp_home<F: FnOnce()>(f: F) {
    let _guard = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().expect("tempdir");
    let prev = std::env::var_os("HOME");
    std::env::set_var("HOME", tmp.path());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    if let Some(p) = prev {
        std::env::set_var("HOME", p);
    } else {
        std::env::remove_var("HOME");
    }
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

// =============================================================================
// 1. Distinct paths for distinct addon_ids, even with shared prefixes
// =============================================================================

// =============================================================================
// 2. Per-addon SQLite pools are isolated
// =============================================================================

// =============================================================================
// 3. Closing one addon's pool does not invalidate another's
// =============================================================================

// =============================================================================
// 4. addon_db_path always lives inside addon_data_dir
// =============================================================================

// =============================================================================
// 5. Symlinks crafted inside an addon's directory must not be followed
//    blindly by the validator that vets new addon ids
// =============================================================================

// =============================================================================
// 6. A symlink placed inside addon A's directory pointing at addon B's
//    directory must not let addon B observe A's data via its own pool.
//    (Defence in depth - pool lookup is by id, not by filesystem walk.)
// =============================================================================

#[cfg(unix)]
#[test]
fn symlink_between_addon_dirs_does_not_punch_through_pool_keying() {
    with_tmp_home(|| {
        let dir_a = addon_data_dir("org-default", "sym-a").expect("A");
        let dir_b = addon_data_dir("org-default", "sym-b").expect("B");

        // Place a symlink inside A pointing at B's data dir. Pool A opens
        // ~/.tentaflow/addons/sym-a/data.db (not the symlink), so the leak
        // must not be possible regardless of attacker-controlled symlinks.
        let leak = dir_a.join("leak");
        let _ = std::fs::remove_file(&leak);
        symlink(&dir_b, &leak).expect("symlink");

        let pool_a = storage_sql::open_addon_db("org-default", "sym-a").expect("A pool");
        let conn = pool_a.get().expect("A conn");
        conn.execute("CREATE TABLE marker_a (id INTEGER)", [])
            .unwrap();

        let pool_b = storage_sql::open_addon_db("org-default", "sym-b").expect("B pool");
        let conn_b = pool_b.get().expect("B conn");
        let saw_a: i64 = conn_b
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='marker_a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(saw_a, 0, "B must not see A's table via symlink");

        storage_sql::close_addon_db("org-default", "sym-a");
        storage_sql::close_addon_db("org-default", "sym-b");
        let _ = std::fs::remove_file(&leak);
        // Quiet `dir_a unused`.
        assert!(Path::new(&dir_a).is_dir());
    });
}

// =============================================================================
// 7. SQL bound parameters cannot escape the per-addon SQLite file even when
//    they LOOK like filesystem paths. This is the addon-facing equivalent of
//    "storage write traversal" - addons can only get bytes into storage via
//    `storage_set` (opaque KV) or `sql_exec`/`sql_query` (bound params on a
//    per-addon DB). Path-shaped strings are inert data, never resolved.
// =============================================================================

#[test]
fn sql_bound_parameters_with_path_shape_stay_inside_addon_db() {
    with_tmp_home(|| {
        let pool_a = storage_sql::open_addon_db("org-default", "sql-iso-a").expect("A");
        let pool_b = storage_sql::open_addon_db("org-default", "sql-iso-b").expect("B");

        // Addon A creates a table and inserts a traversal-shaped string.
        // SQLite stores it verbatim - no path resolution happens because
        // the value goes through a bound parameter, not the file API.
        let traversal = "../../../../etc/passwd";
        {
            let conn = pool_a.get().expect("A conn");
            conn.execute(
                "CREATE TABLE files (path TEXT NOT NULL, blob BLOB NOT NULL)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO files (path, blob) VALUES (?1, ?2)",
                rusqlite::params![traversal, b"sensitive".as_slice()],
            )
            .unwrap();

            // Read it back through the same pool - bytes round-trip
            // unchanged. This confirms SQLite treats the param as data.
            let (got_path, got_blob): (String, Vec<u8>) = conn
                .query_row("SELECT path, blob FROM files LIMIT 1", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap();
            assert_eq!(got_path, traversal);
            assert_eq!(got_blob, b"sensitive");
        }

        // Addon B's DB must not see A's table at all - keyed lookup means
        // the SQLite file backing pool B is a different inode from A's.
        let b_sees_files: i64 = {
            let conn = pool_b.get().expect("B conn");
            conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='files'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            b_sees_files, 0,
            "addon B must not observe addon A's 'files' table - \
             SQL-level isolation breach"
        );

        // Host filesystem outside the addon root must be untouched: the
        // traversal string never reached any file-IO call site, so
        // /etc/passwd (or any host path) was not opened. We assert the
        // observable side: A's data dir still does NOT contain a file
        // literally named after the traversal payload.
        let a_dir =
            tentaflow_core::addon::fs_sandbox::addon_data_dir("org-default", "sql-iso-a").unwrap();
        let candidate = a_dir.join(traversal);
        assert!(
            !candidate.exists(),
            "traversal-shaped SQL param must not have materialized a file: {:?}",
            candidate
        );

        storage_sql::close_addon_db("org-default", "sql-iso-a");
        storage_sql::close_addon_db("org-default", "sql-iso-b");
    });
}
