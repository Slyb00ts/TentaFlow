// =============================================================================
// File: tests/alias_host_functions.rs
// Purpose: Integration tests for readonly alias host functions (F1a M1.W5
//          Chunk C - alias_get_v1, alias_list_owned_v1). Drives the same
//          internal logic as the WASM host function wrappers via
//          `host_functions::aliases::test_api`, covering: get-with-stats,
//          list-owned filtering, payload limits, alias_id format validation,
//          cross-addon stat visibility.
//
//          Alias lifecycle (create/deactivate) is no longer addon-callable
//          - it runs at install/uninstall time via
//          `addon::install_manifest_aliases`. Setup here writes alias rows
//          directly through `repository::create_or_reactivate_model_alias_with_active`.
// =============================================================================

use serde_json::{json, Value};
use tentaflow_core::addon::host_functions::aliases::test_api;
use tentaflow_core::db::repository::create_or_reactivate_model_alias_with_active;
use tentaflow_core::db::DbPool;

// =============================================================================
// Test helpers
// =============================================================================

fn make_core_db() -> DbPool {
    tentaflow_core::db::init(std::path::Path::new(":memory:")).expect("core db init")
}

/// Installs an addon-owned alias in the active state. Used by tests that
/// need a fixture before exercising the readonly host functions.
fn install_addon_alias(db: &DbPool, addon_id: &str, alias: &str, target: &str) {
    create_or_reactivate_model_alias_with_active(
        db,
        alias,
        target,
        "first_available",
        "addon",
        Some(addon_id),
        true,
    )
    .expect("install_addon_alias");
}

fn fetch_alias_row(db: &DbPool, alias: &str) -> Option<(i64, String, i64)> {
    let conn = db.read().unwrap();
    conn.query_row(
        "SELECT id, target_model, is_active FROM model_aliases WHERE alias = ?1",
        rusqlite::params![alias],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )
    .ok()
}

fn insert_alias_call(
    db: &DbPool,
    alias_id: i64,
    alias_name: &str,
    target_used: &str,
    fallback_used: bool,
    ts: i64,
) {
    let conn = db.write().unwrap();
    conn.execute(
        "INSERT INTO alias_calls \
         (alias_id, alias_name, target_used, fallback_used, result, ts) \
         VALUES (?1, ?2, ?3, ?4, 'ok', ?5)",
        rusqlite::params![alias_id, alias_name, target_used, fallback_used as i64, ts],
    )
    .unwrap();
}

// =============================================================================
// alias_get
// =============================================================================

// =============================================================================
// alias_list_owned
// =============================================================================

// =============================================================================
// CR-002: stat visibility - addon stats are private to the owner
// =============================================================================

#[test]
fn alias_get_strips_stats_for_cross_addon_caller() {
    let db = make_core_db();
    install_addon_alias(&db, "owner-addon", "private-stats", "model-p");

    let alias_db_id = fetch_alias_row(&db, "private-stats").unwrap().0;
    let now = chrono::Utc::now().timestamp();
    insert_alias_call(
        &db,
        alias_db_id,
        "private-stats",
        "model-p",
        false,
        now - 10,
    );
    insert_alias_call(&db, alias_db_id, "private-stats", "model-p", true, now - 20);

    let owner_view = test_api::alias_get_internal(&db, "private-stats", "owner-addon").unwrap();
    assert_eq!(owner_view["calls_24h"], json!(2));
    assert_eq!(owner_view["fallback_calls_24h"], json!(1));
    assert_eq!(owner_view["last_used_target"], json!("model-p"));
    assert!(owner_view["last_used_at"].as_i64().is_some());

    let stranger_view =
        test_api::alias_get_internal(&db, "private-stats", "snooper-addon").unwrap();
    assert_eq!(stranger_view["id"], json!("private-stats"));
    assert_eq!(stranger_view["owner"], json!("addon:owner-addon"));
    assert_eq!(stranger_view["current_target"], json!("model-p"));
    assert_eq!(stranger_view["is_active"], json!(true));
    assert_eq!(stranger_view["calls_24h"], json!(0));
    assert_eq!(stranger_view["fallback_calls_24h"], json!(0));
    assert_eq!(stranger_view["last_used_target"], Value::Null);
    assert_eq!(stranger_view["last_used_at"], Value::Null);
}

// =============================================================================
// CR-007: payload size enforcement reaches do_alias_* (defense in depth)
// =============================================================================

// =============================================================================
// alias_list_available
// =============================================================================

/// Writes a `[[uses_alias]]` declaration row directly. Mirrors what the install
/// path produces in `addon_uses_alias`.
fn insert_uses_alias(db: &DbPool, addon_id: &str, alias: &str, status: &str, required: bool) {
    let conn = db.write().unwrap();
    conn.execute(
        "INSERT INTO addon_uses_alias \
            (addon_id, alias_target_name, required, reason, grant_status, created_at) \
         VALUES (?1, ?2, ?3, 'test', ?4, strftime('%s','now'))",
        rusqlite::params![addon_id, alias, required as i64, status],
    )
    .unwrap();
}

#[test]
fn alias_list_available_scoped_to_caller() {
    let db = make_core_db();
    install_addon_alias(&db, "a", "a-alias", "m-a");
    insert_uses_alias(&db, "a", "a-alias", "auto_granted", false);
    install_addon_alias(&db, "b", "b-alias", "m-b");
    insert_uses_alias(&db, "b", "b-alias", "auto_granted", false);

    let out = test_api::alias_list_available_internal(&db, "a").unwrap();
    let arr = out["aliases"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["alias_id"], "a-alias");
}
