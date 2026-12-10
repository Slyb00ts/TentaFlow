// ===== File: tests/critic_code_studio.rs - adversarial tests for Code Studio =====
//
// Written by a reviewer, not by the author of the feature. Each test pins ONE
// invariant the plan states in words and the suite does not check in code.
// A test in here that fails is a defect in the production code, not in the test.

use tentaflow_core::agents::{AgentPrincipal, ToolCatalog};
use tentaflow_core::dispatch::code_studio::code_studio_dispatch;
use tentaflow_core::dispatch::{AppState, HandlerContext};
use tentaflow_core::services::rbac::middleware::OrgContext;
use tentaflow_protocol::code_studio::CodeStudioPayload;
use tentaflow_protocol::{MessageBody, ProtocolErrorCode, SessionAuth};

// =============================================================================
// 1. Registration - derived from the protocol, not from a second hand list
// =============================================================================

// =============================================================================
// 2. Routing happens before authorization
// =============================================================================

fn context(org: OrgContext) -> HandlerContext {
    let state = AppState::for_test();
    // The gates read the app-permission matrix now (P2.3): an enabled
    // code-studio instance is registered and every permission the fixture org
    // lists becomes a per-user MATRIX grant - a fixture with no permissions
    // is refused by the matrix exactly as org-RBAC used to refuse it. The row
    // carries the real manifest so it is an instance the handlers could open
    // a content database for, not a bare registry entry.
    {
        let conn = state.db.write().expect("test db");
        conn.execute(
            "INSERT OR IGNORE INTO addons \
               (addon_id, name, version, package_id, package_version, runtime, is_enabled, \
                manifest_json) \
             VALUES ('code-studio-testinst', 'code-studio', '1.0.0', 'code-studio', '1.0.0', \
                     'native', 1, ?1)",
            [include_str!("../src/code_studio/app-manifest.toml")],
        )
        .expect("test instance row");
        for perm in &org.permissions {
            conn.execute(
                "INSERT OR IGNORE INTO addon_permissions \
                   (addon_id, subject_type, subject_id, permission_id, granted, grant_mode) \
                 VALUES ('code-studio-testinst', 'user', ?1, ?2, 1, 'allow')",
                rusqlite::params![org.user_id, perm],
            )
            .expect("test grant row");
        }
    }
    state
        .permission_checker
        .as_ref()
        .expect("test state has a checker")
        .refresh_addon("code-studio-testinst");
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: [7u8; 16],
            role: None,
        },
        correlation_id: 1,
        connection_id: 0,
        resume_secret: None,
        state,
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: Some(org),
    }
}

fn org(user_id: &str, permissions: &[&str]) -> OrgContext {
    OrgContext {
        user_id: user_id.to_string(),
        org_id: "org-1".to_string(),
        role_id: "role-1".to_string(),
        permissions: permissions.iter().map(|p| p.to_string()).collect(),
    }
}

/// §9.2 - creating a workspace needs `code_studio.read` plus a creator grant.
/// `code_studio_dispatch` runs `route_to_owner` FIRST, and that function reads
/// `node_id` straight off the wire and forwards to it. A caller who holds no
/// Code Studio permission at all therefore reaches the mesh layer, and the
/// error it gets back describes the mesh ("not running", "not a trusted peer")
/// instead of the refusal it should have received.
///
/// That is both an authorization-ordering defect and a probe: the answer for a
/// node id differs by whether that node is a trusted peer.
#[tokio::test]
async fn critic_a_caller_without_permission_is_refused_before_the_mesh_is_touched() {
    let ctx = context(org("u-nobody", &[]));
    let req = MessageBody::CodeStudioBody(CodeStudioPayload::WorkspaceCreateRequest {
        name: "probe".into(),
        node_id: "some-other-node".into(),
        exec_mode: "trusted_native".into(),
        container_image: None,
        repo_kind: "empty".into(),
        repo_url: None,
        repo_auth_kind: None,
        secret_material: None,
        ssh_host_fingerprint: None,
        default_branch: None,
        autonomy_ceiling: "normal".into(),
        egress_policy: "org_approved".into(),
        index_enabled: false,
        members: Vec::new(),
    });

    let err = code_studio_dispatch(&req, &ctx)
        .await
        .expect_err("a caller with no permission must be refused");
    assert_eq!(
        err.code,
        ProtocolErrorCode::PolicyDenied,
        "the permission gate must run before routing, but the caller got: {:?} / {}",
        err.code,
        err.message
    );
}

// =============================================================================
// 3. The administrator overlay is metadata and lifecycle, never policy
// =============================================================================

// =============================================================================
// 4. What `no_permission_grant_can_add_a_tool_the_allowlist_omits` really tests
// =============================================================================

/// `tests/code_harness_flow_e2e.rs::no_permission_grant_can_add_a_tool_the_allowlist_omits`
/// passes a maximally permissive closure (`|_| true`) to `ToolCatalog::resolve`
/// and concludes that "no permission grant can add a tool".
///
/// The closure is the ADDON permission checker; `resolve` never consults it for
/// `core.*` names (agents/catalog.rs, the `for core in CoreToolName::all()`
/// loop). The demonstration below flips the closure to `|_| false` and gets the
/// identical answer, so the original test defeats nothing: it would still pass
/// if `code_workspace_allowlist`, `session_grants` or an `approvals` decision
/// could widen the agent's tool surface, because it touches none of them.
#[test]
fn critic_the_permissive_grant_closure_never_reaches_a_core_tool() {
    let committer = r#"["core.fs_read","core.git_commit"]"#;
    let principal = AgentPrincipal::user("u1");

    let permissive: Vec<String> = ToolCatalog::resolve(committer, &principal, &[], true, |_| true)
        .into_iter()
        .map(|s| s.name)
        .collect();
    let denying: Vec<String> = ToolCatalog::resolve(committer, &principal, &[], true, |_| false)
        .into_iter()
        .map(|s| s.name)
        .collect();

    assert_eq!(
        permissive, denying,
        "if the grant closure mattered for core tools these would differ"
    );
    assert!(permissive.iter().any(|n| n == "core.git_commit"));
}
