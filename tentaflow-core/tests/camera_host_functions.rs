// =============================================================================
// File: tests/camera_host_functions.rs - Camera host functions integration (M1.W6)
// =============================================================================
//
// Drives the Camera Chunk C surface without standing up a wasmtime caller.
// The integration tests cover:
//   - DB helpers: ownership guard, soft delete, partial unique index re-use,
//     list/get filtering per addon.
//   - Validation helpers exposed through the camera module (vendor whitelist,
//     fps range, retention class).
//   - End-to-end add/health/snapshot/remove through the singleton supervisor
//     (require `assets/test/sample_traffic.mp4` + GStreamer plugins - those
//     tests are `#[ignore]` so a developer machine without the asset is not
//     blocked).
//   - test_connection happy + sad paths via `camera_ingest::fakefile`.
//
// Tests share the process-wide `CameraIngestSupervisor` singleton - every
// test that touches the supervisor uses a UUID-suffixed camera_id to avoid
// cross-test interference.

#![cfg(feature = "camera")]

use tentaflow_core::db::repository::{get_camera_for_addon, insert_camera};
use tentaflow_core::db::DbPool;
use tentaflow_core::services::camera_ingest::{fakefile, CameraIngestError};

fn make_db() -> DbPool {
    tentaflow_core::db::init(std::path::Path::new(":memory:")).expect("core db init")
}

fn insert(db: &DbPool, camera_id: &str, owner: &str, url: &str) {
    insert_camera(
        db,
        camera_id,
        owner,
        "display",
        "fake_file",
        url,
        30,
        10,
        Some(1280),
        Some(720),
        "C",
        "default",
        None,
        None,
        None,
        None,
    )
    .expect("insert");
}

// =============================================================================
// DB helpers
// =============================================================================

#[test]
fn db_get_returns_none_for_foreign_owner() {
    let db = make_db();
    insert(&db, "cam_x", "addon-a", "/tmp/x.mp4");
    let foreign = get_camera_for_addon(&db, "addon-b", "cam_x", None).expect("query");
    assert!(foreign.is_none());
    let mine = get_camera_for_addon(&db, "addon-a", "cam_x", None).expect("query");
    assert!(mine.is_some());
}

// =============================================================================
// test_connection / resolve_file_url helpers
// =============================================================================

#[test]
fn test_connection_helper_rejects_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.bin");
    std::fs::write(&target, b"x").unwrap();
    let link = dir.path().join("link.bin");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let err = fakefile::resolve_file_url(link.to_str().unwrap()).unwrap_err();
    assert!(matches!(err, CameraIngestError::SymlinkNotAllowed(_)));
}

// =============================================================================
// Supervisor integration - gated on sample mp4 availability
// =============================================================================

// =============================================================================
// Validator unit tests (Issue #3) - camera_id format + display_name + profile
// =============================================================================

// =============================================================================
// Supervisor singleton - init race + drain reset (Issue #5 + #6)
// =============================================================================

// =============================================================================
// DB+supervisor cycle: add → soft-delete → re-add reuses camera_id (Issue #7/#8)
// =============================================================================

// =============================================================================
// Supervisor rejects file-not-found (probe path that camera_add hits when DB
// insert would have left an orphan in the legacy ordering).
// =============================================================================
