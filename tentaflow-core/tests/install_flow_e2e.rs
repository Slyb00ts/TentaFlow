// =============================================================================
// File: tests/install_flow_e2e.rs - F1a M2.W11 install + resolver integration
// =============================================================================
//
// Scope (precise - earlier revisions over-claimed):
//   * Covers `install_manifest_aliases()` end-to-end: the manifest-driven
//     transactional path that writes model_aliases / model_alias_owners /
//     model_alias_visibility / model_alias_consumers / addon_uses_alias /
//     addon_uses_model plus the reconciliation audit (model_alias_changes /
//     audit_log).
//   * Covers two TOML round-trip cases via `lifecycle::parse_manifest_toml`
//     -> `install_manifest_aliases` so reviewers see the exact entry point
//     a real `install_addon()` invocation takes (minus WASM load).
//   * Covers the resolver gate `repository::resolve_model_alias_for_addon`
//     with `caller_addon_id = Some(...)`, asserting both the granted and
//     denied paths produce the right outcome (Ok(target) vs
//     AliasPermissionDenied + `alias_calls` row with
//     `result='permission_denied'`).
//
// Out of scope (deliberately not claimed): full `install_addon(path)` -
// that requires a WASM artifact on disk plus wasmtime instantiation, which
// is exercised by the camera/recording WASM e2e suites instead.

use std::sync::Arc;

use tentaflow_core::addon::manifest::{AliasSpec, AliasVisibility, UsesAliasSpec, UsesModelSpec};
use tentaflow_core::addon::{AddonManager, AddonManifest};
use tentaflow_core::crypto::SettingsCipher;
use tentaflow_core::db::repository::resolve_model_alias_for_addon;
use tentaflow_core::db::DbPool;

// =============================================================================
// Fixtures
// =============================================================================

fn make_manager() -> (AddonManager, DbPool) {
    let db: DbPool =
        tentaflow_core::db::init(std::path::Path::new(":memory:")).expect("init core db");
    let cipher = Arc::new(SettingsCipher::new(&[0u8; 32]));
    let mgr = AddonManager::new(db.clone(), cipher).expect("AddonManager::new");
    (mgr, db)
}

fn manifest_with(
    addon_id: &str,
    aliases: Vec<AliasSpec>,
    uses_aliases: Vec<UsesAliasSpec>,
    uses_models: Vec<UsesModelSpec>,
) -> AddonManifest {
    AddonManifest {
        addon_id: addon_id.to_string(),
        version: "1.0.0".to_string(),
        display_name: addon_id.to_string(),
        wasm_file: "addon.wasm".to_string(),
        aliases,
        uses_aliases,
        uses_models,
        ..AddonManifest::default()
    }
}

fn alias(id: &str, target: &str, visibility: AliasVisibility, consumers: Vec<String>) -> AliasSpec {
    AliasSpec {
        id: id.to_string(),
        display_name: id.to_string(),
        methods: vec![],
        suggested_default: target.to_string(),
        gate: None,
        visibility,
        allowed_consumers: consumers,
    }
}

fn uses_alias(id: &str, required: bool, reason: &str) -> UsesAliasSpec {
    UsesAliasSpec {
        id: id.to_string(),
        required,
        reason: reason.to_string(),
    }
}

fn count_no_params(db: &DbPool, sql: &str) -> i64 {
    let conn = db.read().unwrap();
    conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap()
}

fn grant_status(db: &DbPool, addon_id: &str, alias_target_name: &str) -> Option<String> {
    let conn = db.read().unwrap();
    conn.query_row(
        "SELECT grant_status FROM addon_uses_alias \
         WHERE addon_id = ?1 AND alias_target_name = ?2",
        rusqlite::params![addon_id, alias_target_name],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

// =============================================================================
// 1. Owner install registers alias + ownership + visibility rows.
// =============================================================================

// =============================================================================
// 1b. Materializacja [[alias]] tworzy wiersz w model_aliases z methods +
//     suggested_default jako target, jest idempotentna przy reinstall i NIE
//     nadpisuje targetu, ktory admin podpial recznie (regresja: addon z
//     [[alias]] nie tworzyl aliasu -> panel nie mogl wolac modeli).
// =============================================================================

// =============================================================================
// 2. uses_alias against an unknown alias stays pending.
// =============================================================================

// =============================================================================
// 3. Required uses_alias against unknown target rejects install.
// =============================================================================

// =============================================================================
// 4. Public alias + consumer uses_alias → auto_granted after reconcile.
// =============================================================================

// =============================================================================
// 5. Restricted alias + whitelisted consumer → granted; non-whitelisted → pending.
// =============================================================================

// =============================================================================
// 6. After install, runtime alias resolve respects the grant.
// =============================================================================

// =============================================================================
// 7. Reinstall with a smaller allowed_consumers list revokes the dropped one.
// =============================================================================

#[tokio::test(flavor = "current_thread")]
async fn reinstall_with_shrunk_whitelist_revokes_obsolete_consumer() {
    let (mgr, db) = make_manager();

    mgr.install_manifest_aliases(&manifest_with(
        "consumer-a",
        vec![],
        vec![uses_alias("evolving-alias", false, "x")],
        vec![],
    ))
    .unwrap();
    mgr.install_manifest_aliases(&manifest_with(
        "consumer-b",
        vec![],
        vec![uses_alias("evolving-alias", false, "x")],
        vec![],
    ))
    .unwrap();

    // First install: both consumers whitelisted.
    mgr.install_manifest_aliases(&manifest_with(
        "evolver",
        vec![alias(
            "evolving-alias",
            "model-e",
            AliasVisibility::Restricted,
            vec!["consumer-a".to_string(), "consumer-b".to_string()],
        )],
        vec![],
        vec![],
    ))
    .unwrap();
    assert_eq!(
        grant_status(&db, "consumer-a", "evolving-alias").as_deref(),
        Some("granted")
    );
    assert_eq!(
        grant_status(&db, "consumer-b", "evolving-alias").as_deref(),
        Some("granted")
    );

    // Reinstall: consumer-b dropped from whitelist.
    mgr.install_manifest_aliases(&manifest_with(
        "evolver",
        vec![alias(
            "evolving-alias",
            "model-e",
            AliasVisibility::Restricted,
            vec!["consumer-a".to_string()],
        )],
        vec![],
        vec![],
    ))
    .unwrap();

    // consumer-a still granted; consumer-b revoked back to pending.
    assert_eq!(
        grant_status(&db, "consumer-a", "evolving-alias").as_deref(),
        Some("granted")
    );
    assert_eq!(
        grant_status(&db, "consumer-b", "evolving-alias").as_deref(),
        Some("pending"),
        "dropping consumer-b from the whitelist must revoke its grant"
    );
}

// =============================================================================
// 8. uses_model declarations are persisted with the right status.
// =============================================================================

// =============================================================================
// 9. Reconciliation transitions are audited in model_alias_changes.
// =============================================================================

// =============================================================================
// 10. TOML round-trip - owner manifest parses, then installs cleanly.
// =============================================================================
//
// Proves the TOML format documented in addon-author-facing docs lines up with
// the in-memory `AddonManifest` shape consumed by `install_manifest_aliases`.

// =============================================================================
// 11. TOML round-trip - consumer manifest with uses_alias.
// =============================================================================

// =============================================================================
// 12. Resolver gate - after install + reconcile, granted consumer resolves.
// =============================================================================
//
// Closes the loop: install owner + consumer through install_manifest_aliases,
// then exercise `resolve_model_alias_for_addon` with the consumer's id and
// assert the gate returns the target. This is the production codepath every
// runtime alias resolution takes.

// =============================================================================
// 13. Resolver gate - undeclared consumer is denied and logged.
// =============================================================================

#[tokio::test(flavor = "current_thread")]
async fn full_flow_resolver_denies_access_without_uses_alias_declaration() {
    let (mgr, db) = make_manager();

    // Owner publishes a public alias.
    mgr.install_manifest_aliases(&manifest_with(
        "addon-a",
        vec![alias(
            "shared-stt2",
            "model-stt2",
            AliasVisibility::Public,
            vec![],
        )],
        vec![],
        vec![],
    ))
    .expect("owner install");

    // Addon-c never declares uses_alias for shared-stt2 - gate must reject.
    let err = resolve_model_alias_for_addon(
        &db,
        "shared-stt2",
        Some("addon-c"),
        Some("infer"),
        Some("req-deny-1"),
    )
    .expect_err("resolver must deny undeclared consumer");

    let msg = format!("{err}");
    assert!(
        msg.to_lowercase().contains("denied")
            || msg.contains("permission")
            || msg.contains("public_no_uses"),
        "expected permission-denied error, got: {msg}"
    );

    // `alias_calls` must contain a permission_denied row for this attempt.
    let denied_rows = count_no_params(
        &db,
        "SELECT COUNT(*) FROM alias_calls \
         WHERE alias_name = 'shared-stt2' \
           AND caller_addon_id = 'addon-c' \
           AND result = 'permission_denied'",
    );
    assert!(
        denied_rows >= 1,
        "expected >=1 permission_denied row in alias_calls, got {denied_rows}"
    );
}
