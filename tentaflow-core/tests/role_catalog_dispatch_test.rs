// ============ File: tests/role_catalog_dispatch_test.rs ============
//
// Pelne pokrycie binarnych RPC dispatcha katalogu rol
// (`dispatch::role_catalog::role_catalog_dispatch`).
//
// Testy wywoluja realny dispatch wokol `services::role_catalog::repo`
// (zadne mocki) na DB stworzonej przez `AppState::for_test()`. Migracje v40
// + v41 sa wykonywane przez `db::init`, wiec po starcie testu mamy 14
// seedowanych rol w organizacji `org-default` plus 2 aktywne locale (pl, en).

use std::collections::HashSet;
use std::sync::Arc;

use tentaflow_core::dispatch::role_catalog::role_catalog_dispatch;
use tentaflow_core::dispatch::state::AppState;
use tentaflow_core::dispatch::HandlerContext;
use tentaflow_core::services::rbac::OrgContext;
use tentaflow_protocol::{
    MessageBody, ProtocolErrorCode, RoleCatalogCreateRequest, RoleCatalogPayload, SessionAuth,
};

const ORG_DEFAULT: &str = "org-default";

// =============================================================================
// Fixtures
// =============================================================================

fn make_ctx(state: Arc<AppState>, role: &str) -> HandlerContext {
    let mut user_id_bytes = [0u8; 16];
    user_id_bytes[0] = 0xFF;
    let user_le = 7i64.to_le_bytes();
    user_id_bytes[8..].copy_from_slice(&user_le);
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: user_id_bytes,
            role: Some(role.to_string()),
        },
        correlation_id: 1,
        connection_id: 0,
        resume_secret: None,
        state,
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: Some(OrgContext {
            user_id: "user-dispatch-test".to_string(),
            org_id: ORG_DEFAULT.to_string(),
            role_id: "role-test".to_string(),
            permissions: HashSet::new(),
        }),
    }
}

fn user_ctx(state: Arc<AppState>) -> HandlerContext {
    make_ctx(state, "user")
}

async fn run(ctx: &HandlerContext, body: MessageBody) -> MessageBody {
    role_catalog_dispatch(&body, ctx)
        .await
        .unwrap_or_else(|e| MessageBody::Error(e))
}

fn pair(k: &str, v: &str) -> (String, String) {
    (k.to_string(), v.to_string())
}

fn pl_en(pl: &str, en: &str) -> Vec<(String, String)> {
    vec![pair("pl", pl), pair("en", en)]
}

fn expect_error(body: MessageBody) -> tentaflow_protocol::ProtocolError {
    match body {
        MessageBody::Error(e) => e,
        other => panic!("expected Error, got {:?}", other),
    }
}

// =============================================================================
// Read API
// =============================================================================

// =============================================================================
// Create
// =============================================================================

fn fresh_create_request(slug: &str) -> RoleCatalogCreateRequest {
    RoleCatalogCreateRequest {
        slug: slug.to_string(),
        kind: "other".to_string(),
        name_translations: pl_en("Testowa rola", "Test role"),
        description_translations: Vec::new(),
        icon: None,
        color_hint: None,
        is_manager: false,
        default_visibility_scope: "assigned".to_string(),
    }
}

#[tokio::test]
async fn test_dispatch_role_catalog_create_non_admin_denied() {
    let state = AppState::for_test();
    let ctx = user_ctx(state);
    let req = fresh_create_request("nowa_rola_denied");
    let resp = run(
        &ctx,
        MessageBody::RoleCatalogBody(RoleCatalogPayload::CreateRequest(req)),
    )
    .await;
    let err = expect_error(resp);
    assert_eq!(err.code, ProtocolErrorCode::PolicyDenied);
    assert!(
        err.message.contains("admin required"),
        "message should mention admin: {}",
        err.message
    );
}

// =============================================================================
// Update
// =============================================================================

// =============================================================================
// Deactivate
// =============================================================================

// =============================================================================
// Audit
// =============================================================================
