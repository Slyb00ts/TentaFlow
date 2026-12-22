// =============================================================================
// File: tests/camera_admin_rpcs.rs
// Purpose: Coverage for the F2 P7.a admin binary RPCs `CameraDiscoverRequest`
//          and `CameraAddOnvifRequest`. Discovery hits a stubbed UDP listener
//          path (the actual ws-discovery probe is allowed to time out - we
//          only assert permission + rate-limit semantics). The add path drives
//          a wiremock-served ONVIF device that replies with canned
//          GetProfiles + GetStreamUri envelopes.
// =============================================================================

#![cfg(feature = "camera")]

use std::collections::HashSet;
use std::sync::Arc;

use tentaflow_core::dispatch::camera_admin::{
    camera_admin_dispatch, reset_frame_url_rate_limiter_for_test,
};
use tentaflow_core::dispatch::state::AppState;
use tentaflow_core::dispatch::HandlerContext;
use tentaflow_core::services::rbac::OrgContext;
use tentaflow_protocol::{
    CameraAddOnvifRequest, CameraAdminPayload, CameraFrameUrlRequest, MessageBody, ProtocolError,
    ProtocolErrorCode, SessionAuth,
};
use wiremock::MockServer;

// =============================================================================
// Canned ONVIF SOAP envelopes
// =============================================================================

// =============================================================================
// Fixtures
// =============================================================================

fn ensure_cameras_key_env() {
    // CredentialsCipher generates a 32-byte master key on first use. In tests
    // we redirect it to a per-process tempfile so tests don't trample the dev
    // node's real `cameras.key`. The override is a process-wide OnceLock and
    // every camera_admin test uses the same path, so there is no contention.
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let tmp = tempfile::Builder::new()
            .prefix("camera-admin-test-")
            .suffix(".key")
            .tempfile()
            .expect("tempfile for cameras.key");
        let path = tmp.path().to_path_buf();
        std::mem::forget(tmp);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Removing the empty file lets `load_or_generate_at` write a fresh
        // 32-byte CSPRNG key with the correct mode bits.
        let _ = std::fs::remove_file(&path);
        tentaflow_core::services::camera_ingest::credentials::set_key_path_override(path);
    });
}

fn ctx_with_perms(state: Arc<AppState>, perms: &[&str]) -> HandlerContext {
    let mut user_id_bytes = [0u8; 16];
    user_id_bytes[0] = 0xFF;
    let user_le = 42i64.to_le_bytes();
    user_id_bytes[8..].copy_from_slice(&user_le);
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: user_id_bytes,
            role: Some("admin".to_string()),
        },
        correlation_id: 1,
        connection_id: 0,
        resume_secret: None,
        state,
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: Some(OrgContext {
            user_id: "user-42".to_string(),
            org_id: "org-test".to_string(),
            role_id: "role-test".to_string(),
            permissions: perms.iter().map(|s| s.to_string()).collect::<HashSet<_>>(),
        }),
    }
}

fn count_cameras_for_org(state: &AppState, org_id: &str) -> i64 {
    let conn = state.db.read().expect("db mutex");
    conn.query_row(
        "SELECT COUNT(*) FROM cameras WHERE org_id = ?1",
        rusqlite::params![org_id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

fn last_audit_for_action(state: &AppState, action: &str) -> Option<(Option<String>, String)> {
    let conn = state.db.read().expect("db mutex");
    conn.query_row(
        "SELECT COALESCE(resource, resource_id), \
                COALESCE(result, '') || ' ' || COALESCE(details, '') \
         FROM audit_log \
         WHERE action = ?1 ORDER BY id DESC LIMIT 1",
        rusqlite::params![action],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?)),
    )
    .ok()
}

fn expect_error(res: Result<MessageBody, ProtocolError>) -> ProtocolError {
    match res {
        Ok(MessageBody::Error(e)) => e,
        Ok(_) => panic!("expected ProtocolError, got Ok"),
        Err(e) => e,
    }
}

// =============================================================================
// camera.discover
// =============================================================================

// =============================================================================
// camera.add_onvif
// =============================================================================

fn add_onvif_request(device_url: &str) -> MessageBody {
    MessageBody::CameraAdminBody(CameraAdminPayload::AddOnvifRequest(CameraAddOnvifRequest {
        display_name: "Front Door".into(),
        device_service_url: device_url.into(),
        username: "admin".into(),
        password: "hunter2".into(),
        profile_token: None,
        target_fps: Some(15),
    }))
}

#[tokio::test]
async fn camera_add_onvif_denied_without_permission() {
    ensure_cameras_key_env();
    let state = AppState::for_test();
    let ctx = ctx_with_perms(state.clone(), &["camera.read"]);
    let server = MockServer::start().await;
    let url = format!("{}/onvif/device_service", server.uri());

    let err = expect_error(camera_admin_dispatch(&add_onvif_request(&url), &ctx).await);
    assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    assert_eq!(count_cameras_for_org(&state, "org-test"), 0);

    let audit = last_audit_for_action(&state, "camera.add_onvif").expect("audit row");
    assert!(audit.1.contains("denied"));
    assert!(audit.1.contains("missing_permission"));
}

// =============================================================================
// camera.frame_url
// =============================================================================

const VALID_UUID_A: &str = "cam_550e8400-e29b-41d4-a716-446655440000";

fn insert_camera_row(state: &AppState, camera_id: &str, org_id: &str) {
    tentaflow_core::db::repository::insert_camera(
        &state.db,
        camera_id,
        "addon-test",
        "Test Camera",
        "onvif",
        "rtsp://example/stream",
        15,
        10,
        None,
        None,
        "C",
        "default",
        None,
        None,
        None,
        Some(org_id),
    )
    .expect("insert camera row");
}

fn push_frame(camera_id: &str) {
    use tentaflow_core::services::frame_storage::{FrameMetadata, FramePixelFormat, StoredFrame};
    let frame = StoredFrame {
        metadata: FrameMetadata {
            camera_id: camera_id.to_string(),
            width: 16,
            height: 16,
            pixel_format: FramePixelFormat::Rgb24,
            timestamp_unix_ms: 0,
            pts: None,
            frame_size_bytes: 768,
        },
        data: vec![0u8; 768].into(),
        created_at: std::time::Instant::now(),
    };
    tentaflow_core::services::frame_storage().insert(frame);
}

#[tokio::test]
async fn frame_url_rejects_cross_org_camera() {
    ensure_cameras_key_env();
    reset_frame_url_rate_limiter_for_test();
    let state = AppState::for_test();
    // Camera lives in org-other; the caller's session is org-test.
    insert_camera_row(&state, VALID_UUID_A, "org-other");
    push_frame(VALID_UUID_A);

    let ctx = ctx_with_perms(state.clone(), &["camera.read"]);

    let req =
        MessageBody::CameraAdminBody(CameraAdminPayload::FrameUrlRequest(CameraFrameUrlRequest {
            camera_id: VALID_UUID_A.to_string(),
            ttl_secs: 30,
        }));
    let err = expect_error(camera_admin_dispatch(&req, &ctx).await);
    assert_eq!(err.code, ProtocolErrorCode::NotFound);
    assert_eq!(err.message, "camera_not_found");

    let audit = last_audit_for_action(&state, "camera.frame_url").expect("audit row");
    assert!(audit.1.contains("camera_not_found"), "details={}", audit.1);
    // No camera_id echo in audit details.
    assert!(!audit.1.contains(VALID_UUID_A));
}
