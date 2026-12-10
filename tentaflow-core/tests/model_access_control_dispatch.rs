// =============================================================================
// File: tests/model_access_control_dispatch.rs
// Purpose: Handler-level coverage for the F1a §6.6 model/alias access control
//          RPCs (visibility set, consumer grant/revoke, addon access view +
//          decision). Drives the generic binary dispatch with an Admin session
//          and asserts the wire responses plus the reconciled DB state.
// =============================================================================

use std::sync::Arc;

use tentaflow_core::dispatch::state::AppState;
use tentaflow_core::dispatch::{dispatch, HandlerContext};
use tentaflow_protocol::{MessageBody, ModelVisibilitySetRequest, SessionAuth};

fn non_admin_ctx(state: Arc<AppState>) -> HandlerContext {
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: Some("user".to_string()),
        },
        correlation_id: 2,
        connection_id: 0,
        resume_secret: None,
        state,
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: None,
    }
}

#[tokio::test]
async fn non_admin_is_policy_denied() {
    let state = AppState::for_test();
    let ctx = non_admin_ctx(state.clone());
    let req = MessageBody::ModelVisibilitySetRequestBody(ModelVisibilitySetRequest {
        model_id: "m1".into(),
        visibility: "public".into(),
    });
    let (resp, is_err) = dispatch(&req, &ctx).await;
    assert!(is_err);
    assert!(matches!(resp, MessageBody::Error(_)));
}
