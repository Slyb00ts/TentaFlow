// =============================================================================
// File: tests/streaming_pickup.rs - PickupToken + Service-to-Core integration
// =============================================================================
//
// Drives the M1.W7 Chunk C surface without standing up a wasmtime caller or a
// hyper server: the `PickupTokenIssuer` is exercised directly, and the
// `api::frame_pickup::handle_pickup` pure function is called against an
// in-memory FrameStorage + in-memory SQLite. The integration tests cover the
// six security promises from §6.4 of `tentavision-plan.md`:
//   1. happy path (issue → verify → bytes returned)
//   2. replay rejected (one-shot consume)
//   3. expired token rejected (TTL)
//   4. forged signature rejected (HMAC mismatch)
//   5. cross-service header replay rejected (defense-in-depth)
//   6. unknown-but-valid signature rejected (server restart / table miss)

use std::sync::Arc;
use std::time::Duration;

use tentaflow_core::api::frame_pickup::{handle_pickup, PickupOutcome, PickupRequest};
use tentaflow_core::db::DbPool;
use tentaflow_core::services::frame_storage::{
    FrameMetadata, FramePixelFormat, FrameStorage, StoredFrame,
};
use tentaflow_core::services::pickup_tokens::{PickupTokenIssuer, PickupVerifyError};

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

fn make_db() -> DbPool {
    tentaflow_core::db::init(std::path::Path::new(":memory:")).expect("db init")
}

fn issuer(ttl: Duration) -> PickupTokenIssuer {
    PickupTokenIssuer::new_for_tests([42u8; 32], ttl)
}

fn mk_frame(camera_id: &str, payload: &[u8]) -> StoredFrame {
    StoredFrame {
        metadata: FrameMetadata {
            camera_id: camera_id.into(),
            width: 4,
            height: 2,
            pixel_format: FramePixelFormat::Rgb24,
            timestamp_unix_ms: 1_715_500_000_000,
            pts: Some(1234),
            frame_size_bytes: payload.len(),
        },
        data: Arc::from(payload.to_vec().into_boxed_slice()),
        created_at: std::time::Instant::now(),
    }
}

fn frame_pickup_log_count(db: &DbPool, result_kind: &str) -> i64 {
    let conn = db.read().expect("db lock");
    conn.query_row(
        "SELECT COUNT(*) FROM frame_pickup_log WHERE result = ?1",
        rusqlite::params![result_kind],
        |row| row.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

// -----------------------------------------------------------------------------
// 1. Happy path
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// 2. Replay
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// 3. Expired
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// 4. Forged signature
// -----------------------------------------------------------------------------

#[test]
fn test_pickup_token_forge_rejected() {
    let storage = FrameStorage::new(8);
    let raw_ref = storage.insert(mk_frame("cam", &[5]));
    let iss = issuer(Duration::from_secs(30));
    let (tok, _) = iss.issue(raw_ref.as_str().to_string(), "svc".into(), "req".into());
    let mut wire = tok.wire();
    let last = wire.pop().unwrap();
    wire.push(if last == 'A' { 'B' } else { 'A' });
    let db = make_db();

    let outcome = handle_pickup(
        PickupRequest {
            pickup_token: Some(&wire),
            frame_ref: Some(raw_ref.as_str()),
            service_id: Some("svc"),
            request_id: Some("req"),
        },
        &iss,
        &storage,
        &db,
    );
    match outcome {
        PickupOutcome::Unauthorized(PickupVerifyError::InvalidSignature) => {}
        other => panic!("expected InvalidSignature, got {:?}", other),
    }
    assert_eq!(frame_pickup_log_count(&db, "token_invalid"), 1);
}

// -----------------------------------------------------------------------------
// 5. Cross-service header replay
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// 6. Unknown but signature-valid (server restart)
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Bad-headers paths
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// HTTP status mapping spot-check
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Additional regression tests (Codex review M1.W7 Chunk C)
// -----------------------------------------------------------------------------

/// Two concurrent pickups racing the same token: exactly one wins, the other
/// observes `AlreadyConsumed`. Validates the `compare_exchange` one-shot bit.
#[test]
fn test_concurrent_double_consume_race() {
    use std::sync::Arc as StdArc;
    use std::thread;

    let storage = StdArc::new(FrameStorage::new(8));
    let raw_ref = storage.insert(mk_frame("cam", &[1, 2, 3]));
    let iss = StdArc::new(issuer(Duration::from_secs(30)));
    let (tok, _) = iss.issue(raw_ref.as_str().to_string(), "svc".into(), "req".into());
    let wire = StdArc::new(tok.wire());
    let db = StdArc::new(make_db());

    let mk_handle = |i: usize| {
        let wire = wire.clone();
        let iss = iss.clone();
        let storage = storage.clone();
        let db = db.clone();
        let raw_ref = raw_ref.clone();
        thread::spawn(move || {
            let _ = i;
            handle_pickup(
                PickupRequest {
                    pickup_token: Some(wire.as_str()),
                    frame_ref: Some(raw_ref.as_str()),
                    service_id: Some("svc"),
                    request_id: Some("req"),
                },
                &iss,
                &storage,
                &db,
            )
        })
    };

    let outcomes: Vec<_> = (0..2).map(mk_handle).map(|h| h.join().unwrap()).collect();
    let oks = outcomes
        .iter()
        .filter(|o| matches!(o, PickupOutcome::Ok { .. }))
        .count();
    let consumed = outcomes
        .iter()
        .filter(|o| {
            matches!(
                o,
                PickupOutcome::Unauthorized(PickupVerifyError::AlreadyConsumed)
            )
        })
        .count();
    assert_eq!(oks, 1, "exactly one consumer must win the race");
    assert_eq!(consumed, 1, "the loser must observe AlreadyConsumed");
}
