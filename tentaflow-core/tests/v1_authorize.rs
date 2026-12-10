// =============================================================================
// Plik: tests/v1_authorize.rs
// Opis: Unit-level tests for the /v1 default-DENY authorization gate
//       (`authorize_model`) covering user / group / general (api_key) keys,
//       flow/alias resource kinds and per-Principal /v1/models filtering.
// =============================================================================

use std::sync::Arc;

use tentaflow_core::api::openai::server::{authorize_model, AuthDecision};
use tentaflow_core::auth::acl::Principal;
use tentaflow_core::db::DbPool;
use tentaflow_core::services::catalog::{
    CatalogEntry, CatalogEntryKind, CatalogSnapshot, Strategy,
};

fn open_pool() -> (tempfile::TempDir, DbPool) {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("v1_authorize.db");
    let pool = tentaflow_core::db::init(&path).expect("db init");
    (dir, pool)
}

fn service_model(id: &str) -> CatalogEntry {
    CatalogEntry {
        reasoning_levels: Vec::new(),
        id: id.to_string(),
        kind: CatalogEntryKind::ServiceModel { instances: vec![] },
        service_surfaces: vec![],
        input_modalities: vec![],
        output_modalities: vec![],
        diagnostic: None,
    }
}

fn alias_entry(id: &str, target: &str, fallbacks: &[&str]) -> CatalogEntry {
    CatalogEntry {
        reasoning_levels: Vec::new(),
        id: id.to_string(),
        kind: CatalogEntryKind::Alias {
            target: target.to_string(),
            fallback_targets: fallbacks.iter().map(|s| s.to_string()).collect(),
            strategy: Strategy::FirstAvailable,
        },
        service_surfaces: vec![],
        input_modalities: vec![],
        output_modalities: vec![],
        diagnostic: None,
    }
}

fn snapshot(entries: Vec<CatalogEntry>) -> CatalogSnapshot {
    CatalogSnapshot {
        entries: Arc::from(entries.into_boxed_slice()),
        version: 1,
    }
}

fn set_perm(
    pool: &DbPool,
    resource_type: &str,
    resource_id: &str,
    subject_type: &str,
    subject_id: &str,
    level: &str,
) {
    tentaflow_core::db::repository::resource_permissions::set(
        pool,
        resource_type,
        resource_id,
        subject_type,
        subject_id,
        level,
    )
    .expect("set perm");
}

fn user(uid: &str) -> Principal {
    Principal::User {
        user_id: uid.to_string(),
        role: "user".to_string(),
    }
}

// ---------------------------------------------------------------------------
// user-key
// ---------------------------------------------------------------------------

#[test]
fn user_key_model_no_rule_default_deny() {
    let (_d, db) = open_pool();
    let snap = snapshot(vec![service_model("m1")]);
    // No rule at all → default-DENY on /v1.
    assert_eq!(
        authorize_model(&snap, &db, &user("u1"), "m1"),
        AuthDecision::Denied
    );
}

#[test]
fn user_key_alias_allow_but_target_deny_denied() {
    let (_d, db) = open_pool();
    let snap = snapshot(vec![alias_entry("a1", "m1", &[]), service_model("m1")]);
    set_perm(&db, "alias", "a1", "user", "u1", "allow");
    // Target m1 has no allow → alias must not bypass target ACL.
    assert_eq!(
        authorize_model(&snap, &db, &user("u1"), "a1"),
        AuthDecision::Denied
    );
}

// ---------------------------------------------------------------------------
// general-key (ApiKey) - own allowlist only, no admin-bypass
// ---------------------------------------------------------------------------

#[test]
fn general_key_no_admin_bypass() {
    let (_d, db) = open_pool();
    let snap = snapshot(vec![service_model("m1")]);
    // An allow rule for a *user* must not leak to a general key.
    set_perm(&db, "model", "m1", "user", "u1", "allow");
    let p = Principal::ApiKey {
        uid: "k1".to_string(),
    };
    assert_eq!(authorize_model(&snap, &db, &p, "m1"), AuthDecision::Denied);
}

// ---------------------------------------------------------------------------
// group-key
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// /v1/models filtering via authorize_model (the same gate the handler uses, so
// an entry shown on the list is exactly one the principal can actually reach)
// ---------------------------------------------------------------------------
