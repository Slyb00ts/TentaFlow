// =============================================================================
// Plik: tests/sdk_boilerplate.rs
// Opis: Testy integracyjne SDK boilerplate F1a (M0.W2) - AbiError, sdk_version
//       compatibility, payload limits, audit_log risk_class w DB.
// =============================================================================

use rusqlite::Connection;
use tentaflow_core::addon::errors::AbiError;

// =============================================================================
// AbiError - 24 kody
// =============================================================================

#[test]
fn abi_error_codes_unique_and_match_spec() {
    let pairs = [
        (AbiError::Ok, 0),
        (AbiError::Permission, 1),
        (AbiError::NotFound, 2),
        (AbiError::NoAvailableTarget, 3),
        (AbiError::Timeout, 4),
        (AbiError::Operation, 5),
        (AbiError::OutputBufferTooSmall, 6),
        (AbiError::Conflict, 7),
        (AbiError::SqlSyntax, 8),
        (AbiError::SqlConstraint, 9),
        (AbiError::SqlNoResult, 10),
        (AbiError::QuotaExceeded, 11),
        (AbiError::CameraUnreachable, 12),
        (AbiError::CameraAuthFailed, 13),
        (AbiError::CameraVendorUnsupported, 14),
        (AbiError::StreamNotFound, 15),
        (AbiError::StreamClosed, 16),
        (AbiError::Backpressure, 17),
        (AbiError::RecordingNotFound, 18),
        (AbiError::RecordingPurged, 19),
        (AbiError::RecordingTimeOutOfRing, 20),
        (AbiError::PayloadTooLarge, 21),
        (AbiError::GateNotSatisfied, 22),
        (AbiError::FrameTokenInvalid, 23),
        (AbiError::FramePurged, 24),
    ];

    let mut seen = std::collections::HashSet::new();
    for (variant, expected_code) in pairs {
        assert_eq!(variant.as_i32(), expected_code, "Bad i32 for {:?}", variant);
        assert!(
            seen.insert(expected_code),
            "Duplicate code {}",
            expected_code
        );
    }
    assert_eq!(seen.len(), 25, "Brakuje wariantow AbiError");
}

// =============================================================================
// Payload size limits
// =============================================================================

// =============================================================================
// out_cap retry pattern - test z wasmtime Memory
// =============================================================================

// =============================================================================
// SDK version compatibility
// =============================================================================

// =============================================================================
// audit_log + risk_class - bezposredni SQL test (in-memory SQLite z pelnym
// schematem audit_log po migracji v7)
// =============================================================================

/// Buduje schemat tabeli audit_log identyczny z produkcyjnym po migracji 7.
fn audit_log_test_schema(conn: &Connection) {
    conn.execute_batch(
        r#"
        CREATE TABLE audit_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            timestamp TEXT NOT NULL DEFAULT (datetime('now')),
            user_id INTEGER,
            addon_id TEXT,
            action TEXT NOT NULL,
            resource TEXT,
            details TEXT,
            ip_address TEXT,
            node_id TEXT,
            instance_id TEXT,
            resource_type TEXT,
            resource_id TEXT,
            result TEXT,
            error_message TEXT,
            action_hash INTEGER,
            severity TEXT NOT NULL DEFAULT 'info',
            risk_class TEXT NOT NULL DEFAULT 'unclassified',
            related_claim_id TEXT,
            request_id TEXT
        );
        CREATE INDEX idx_audit_risk_class ON audit_log(risk_class) WHERE risk_class IN ('B','C');
        CREATE INDEX idx_audit_claim ON audit_log(related_claim_id) WHERE related_claim_id IS NOT NULL;
        CREATE INDEX idx_audit_request_id ON audit_log(request_id);
        "#,
    )
    .unwrap();
}

#[test]
fn audit_log_backward_compat_unclassified_default() {
    let conn = Connection::open_in_memory().unwrap();
    audit_log_test_schema(&conn);

    // Stary INSERT bez risk_class - kolumna ma DEFAULT 'unclassified'.
    conn.execute(
        "INSERT INTO audit_log (addon_id, action, result) VALUES (?1, ?2, ?3)",
        rusqlite::params!["teams-bot", "tool.call", "ok"],
    )
    .unwrap();

    let rc: String = conn
        .query_row(
            "SELECT risk_class FROM audit_log WHERE addon_id='teams-bot'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rc, "unclassified");
}
