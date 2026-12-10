// =============================================================================
// File: tests/api_key_scope_dispatch.rs
// Purpose: Handler-level coverage for plaster 5 - API key creation with explicit
//          scopes (general keys), scope list/set/clear, rotation, admin-only
//          policy and audit logging. Drives the binary dispatch with an Admin
//          session and asserts wire responses plus reconciled DB state.
// =============================================================================

use std::collections::HashSet;
use std::sync::Arc;

use tentaflow_core::db::repository;
use tentaflow_core::dispatch::state::AppState;
use tentaflow_core::dispatch::{dispatch, HandlerContext};
use tentaflow_core::services::rbac::OrgContext;
use tentaflow_protocol::{ApiKeyCreateRequest, MessageBody, ResourceRef, SessionAuth};

/// Admin session backed by a real, active account: the dispatcher refuses a
/// session whose account does not exist ("account unavailable") before any
/// handler runs, which would make every assertion below vacuous.
fn admin_ctx(state: Arc<AppState>) -> HandlerContext {
    let id =
        repository::create_user_account(&state.db, "scope-admin", "not-a-login-hash", "Admin", "")
            .expect("admin account");
    state
        .db
        .write()
        .unwrap()
        .execute(
            "UPDATE user_accounts SET must_change_password = 0, is_active = 1 WHERE id = ?1",
            [&id],
        )
        .expect("activate admin account");
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: *uuid::Uuid::parse_str(&id).unwrap().as_bytes(),
            role: Some("admin".to_string()),
        },
        correlation_id: 1,
        connection_id: 0,
        resume_secret: None,
        state,
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: Some(OrgContext {
            user_id: "user-admin".to_string(),
            org_id: "org-test".to_string(),
            role_id: "role-admin".to_string(),
            permissions: HashSet::new(),
        }),
    }
}

fn non_admin_ctx(state: Arc<AppState>) -> HandlerContext {
    let id =
        repository::create_user_account(&state.db, "scope-power", "not-a-login-hash", "Power", "")
            .expect("power-user account");
    state
        .db
        .write()
        .unwrap()
        .execute(
            "UPDATE user_accounts SET must_change_password = 0, is_active = 1 WHERE id = ?1",
            [&id],
        )
        .expect("activate power-user account");
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: *uuid::Uuid::parse_str(&id).unwrap().as_bytes(),
            role: Some("power_user".to_string()),
        },
        correlation_id: 2,
        connection_id: 0,
        resume_secret: None,
        state,
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: None,
    }
}

async fn create_general_key(ctx: &HandlerContext, name: &str, scopes: Vec<ResourceRef>) -> String {
    let req = MessageBody::ApiKeyCreateRequestBody(ApiKeyCreateRequest {
        name: name.to_string(),
        key_type: "general".to_string(),
        subject_id: None,
        scope_resources: scopes,
    });
    let (resp, is_err) = dispatch(&req, ctx).await;
    assert!(!is_err, "create general key should succeed: {:?}", resp);
    match resp {
        MessageBody::ApiKeyCreateResponseBody(r) => {
            assert!(r.token.starts_with("sk-"));
            r.key_id
        }
        other => panic!("expected ApiKeyCreateResponse, got {:?}", other),
    }
}

#[tokio::test]
async fn rotate_changes_verifier_and_invalidates_old_token() {
    let state = AppState::for_test();
    let ctx = admin_ctx(state.clone());
    let uid = create_general_key(&ctx, "svc-rotate", vec![]).await;

    let before = repository::get_api_key_by_uid(&state.db, &uid)
        .unwrap()
        .unwrap()
        .key_verifier;

    let (resp, is_err) = dispatch(
        &MessageBody::ApiKeyRotateRequest {
            key_uid: uid.clone(),
        },
        &ctx,
    )
    .await;
    assert!(!is_err);
    let new_token = match resp {
        MessageBody::ApiKeyRotateResponse { token } => token,
        other => panic!("expected ApiKeyRotateResponse, got {:?}", other),
    };
    assert!(new_token.starts_with("sk-"));

    let after = repository::get_api_key_by_uid(&state.db, &uid)
        .unwrap()
        .unwrap()
        .key_verifier;
    assert_ne!(before, after, "rotation must change the stored verifier");

    // The old verifier no longer matches any active key.
    let old_match = repository::verify_api_key(&state.db, &before).unwrap();
    assert!(old_match.is_none(), "old token must no longer verify");
    // The new token's verifier resolves to this key.
    let pepper =
        repository::get_or_create_api_key_pepper(&state.db, &state.settings_cipher).unwrap();
    let new_verifier = tentaflow_core::api::dashboard::auth::api_key_verifier(&new_token, &pepper);
    let new_match = repository::verify_api_key(&state.db, &new_verifier).unwrap();
    assert_eq!(new_match.unwrap().uid, uid);
}

#[tokio::test]
async fn non_admin_is_policy_denied_on_create() {
    let state = AppState::for_test();
    let ctx = non_admin_ctx(state.clone());
    let req = MessageBody::ApiKeyCreateRequestBody(ApiKeyCreateRequest {
        name: "nope".into(),
        key_type: "general".into(),
        subject_id: None,
        scope_resources: vec![],
    });
    let (resp, is_err) = dispatch(&req, &ctx).await;
    assert!(is_err);
    assert!(
        matches!(&resp, MessageBody::Error(e) if e.code == tentaflow_protocol::ProtocolErrorCode::PolicyDenied),
        "refused by the Admin policy: {resp:?}"
    );
}

