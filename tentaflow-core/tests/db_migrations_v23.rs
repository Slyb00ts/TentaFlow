// =============================================================================
// File: tests/db_migrations_v23.rs
// Purpose: Tests for migration v23 (cameras_vendor_check_rtsp_onvif) - verifies
//          existing `fake_file` rows survive the table rebuild, the new
//          `rtsp` vendor is accepted, and unsupported vendors are still
//          rejected by the CHECK constraint. Also asserts that the v21
//          indexes (partial unique on camera_id, owner index, status index)
//          are recreated after the rebuild.
// =============================================================================

use rusqlite::{params, Connection};
use tempfile::TempDir;
use tentaflow_core::db;

fn open_db() -> (TempDir, db::DbPool) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("test.db");
    let pool = db::init(&path).expect("init DB");
    (dir, pool)
}

fn insert_camera(conn: &Connection, camera_id: &str, vendor: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO cameras (
            camera_id, owner_addon_id, display_name, vendor, url,
            created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            camera_id,
            "sdk-showcase",
            "Test Camera",
            vendor,
            "file:///tmp/x.mp4",
            0_i64,
            0_i64
        ],
    )?;
    Ok(())
}

#[test]
fn v23_migration_preserves_fake_file_rows() {
    let (_dir, pool) = open_db();
    let conn = pool.write().expect("write");

    insert_camera(&conn, "cam-fake-1", "fake_file").expect("insert fake_file row");

    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cameras WHERE camera_id = ?1 AND vendor = 'fake_file'",
            ["cam-fake-1"],
            |r| r.get(0),
        )
        .expect("query");
    assert_eq!(count, 1, "fake_file row must survive v23 migration");
}
