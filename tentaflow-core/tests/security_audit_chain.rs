// =============================================================================
// File: tests/security_audit_chain.rs - integration coverage for the F1b P4
// audit Merkle chain. Drives the public `audit::verify::verify_chain` API
// against rows produced by the production audit writer (`log_audit` in
// `db::repository`) and asserts the standard tamper scenarios from
// `notes/tentavision-f1b-handoff.md` §4.
// =============================================================================

use rusqlite::params;
use tempfile::TempDir;

use tentaflow_core::audit::verify::{verify_chain, TamperKind};
use tentaflow_core::db;
use tentaflow_core::db::repository::log_audit;

fn open_pool() -> (TempDir, db::DbPool) {
    let td = TempDir::new().expect("tempdir");
    let db_path = td.path().join("router.db");
    let pool = db::init(&db_path).expect("init db");
    (td, pool)
}

#[test]
fn tampering_action_is_detected() {
    let (_td, pool) = open_pool();

    log_audit(
        &pool,
        Some("1"),
        Some("a1"),
        "act_a",
        None,
        None,
        None,
        None,
    )
    .unwrap();
    log_audit(
        &pool,
        Some("2"),
        Some("a2"),
        "act_b",
        None,
        None,
        None,
        None,
    )
    .unwrap();
    log_audit(
        &pool,
        Some("3"),
        Some("a3"),
        "act_c",
        None,
        None,
        None,
        None,
    )
    .unwrap();

    {
        let conn = pool.write().unwrap();
        conn.execute(
            "UPDATE audit_log SET action = 'evil' WHERE id = ?1",
            params![2i64],
        )
        .unwrap();
    }

    let conn = pool.read().unwrap();
    let report = verify_chain(&conn).expect("verify ok");
    assert!(!report.is_clean());
    assert!(
        report
            .tampered
            .iter()
            .any(|t| t.id == 2 && t.kind == TamperKind::HashMismatch),
        "expected HashMismatch on id=2, got {:?}",
        report.tampered
    );
}

#[test]
fn raw_bypass_insert_after_chain_start_is_tamper() {
    let (_td, pool) = open_pool();

    log_audit(&pool, Some("1"), Some("a"), "first", None, None, None, None).unwrap();

    {
        let conn = pool.write().unwrap();
        // Direct raw INSERT bypassing `log_audit` - leaves prev_hash/hash NULL.
        conn.execute(
            "INSERT INTO audit_log (action, risk_class) VALUES ('snuck_in', 'unclassified')",
            [],
        )
        .unwrap();
    }

    let conn = pool.read().unwrap();
    let report = verify_chain(&conn).expect("verify ok");
    assert!(!report.is_clean());
    assert!(report
        .tampered
        .iter()
        .any(|t| t.kind == TamperKind::NullHashAfterChainStart));
}
