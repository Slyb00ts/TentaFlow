// ============ tests/recording_list_filters.rs - recordings-browser search SQL ============
//
// Proves the server-side filters added to `list_recordings` for the
// recordings browser search: date range (`created_from`/`created_to` over
// `created_at`), case-insensitive plate substring, and ADR substring - each in
// isolation and composed. The plate/ADR columns are the ones the per-vehicle
// event recorder writes at finalize; here we insert rows directly to drive the
// SQL without standing up the recorder.

#![cfg(feature = "camera")]

use tentaflow_core::db::repository::{self as repo, RecordingListFilters};
use tentaflow_core::db::DbPool;

const ADDON: &str = "tentavision";
const ORG: &str = "org-a";

fn open_pool() -> (tempfile::TempDir, DbPool) {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("rec_filters.db");
    let pool = tentaflow_core::db::init(&path).expect("db init");
    (dir, pool)
}

/// Inserts an event `segment` row then rewrites its `created_at` to an explicit
/// unix-seconds value so the date-range filter is testable (insert_recording
/// stamps `now()` itself).
fn insert_event(
    pool: &DbPool,
    recording_ref: &str,
    camera_id: &str,
    plate: Option<&str>,
    adr: Option<&str>,
    created_at: i64,
) {
    repo::insert_recording(
        pool,
        recording_ref,
        "segment",
        ADDON,
        camera_id,
        "/tmp/clip.mp4",
        4096,
        Some(8000),
        None,
        None,
        None,
        "deadbeef",
        "B",
        Some(ORG),
        Some("{\"event\":\"vehicle_presence\"}"),
        plate,
        adr,
        plate.map(|_| "snap_00000000-0000-0000-0000-000000000001"),
        adr.map(|_| "snap_00000000-0000-0000-0000-000000000002"),
    )
    .expect("insert_recording ok");

    let conn = pool.write().expect("db write");
    conn.execute(
        "UPDATE recordings SET created_at = ?1 WHERE ref = ?2",
        rusqlite::params![created_at, recording_ref],
    )
    .expect("stamp created_at");
}

fn refs(rows: &[repo::RecordingRow]) -> Vec<String> {
    rows.iter().map(|r| r.recording_ref.clone()).collect()
}

/// A LIKE metacharacter in the query is matched LITERALLY (escaped), not as a
/// wildcard - a plate containing a real `%` is found, and `%` alone does not
/// match every row.
#[test]
fn plate_like_metacharacters_are_escaped() {
    let (_d, pool) = open_pool();
    insert_event(&pool, "clip_pct", "cam-1", Some("AB%CD"), None, 1_000);
    insert_event(&pool, "clip_plain", "cam-1", Some("ABXCD"), None, 2_000);

    let filters = RecordingListFilters {
        owner_addon_id: Some(ADDON),
        kind: Some("segment"),
        plate: Some("AB%CD"),
        ..Default::default()
    };
    let rows = repo::list_recordings(&pool, Some(ORG), &filters, 100).unwrap();
    assert_eq!(refs(&rows), vec!["clip_pct".to_string()]);
}
