// =============================================================================
// File: tentaflow-cli/tests/cli_policy.rs
// Purpose: End-to-end tests for `tentaflow-cli policy {issue,list,verify,
//          revoke,show}` against a tempdir SQLite. Verifies admin lifecycle
//          of policy claims used by the F1c P4 gate engine.
// =============================================================================

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use tempfile::TempDir;

fn cli() -> Command {
    Command::cargo_bin("tentaflow-cli").expect("binary built")
}

#[test]
fn policy_verify_invalid_for_revoked_claim() {
    let d = TempDir::new().unwrap();
    let db = d.path().join("t.db");
    cli()
        .args([
            "policy", "issue", "--claim-id", "c1", "--type", "dpia", "--label", "x",
            "--valid-until", "2030-01-01T00:00:00Z", "--signer", "dpo:a", "--db",
        ])
        .arg(&db)
        .assert()
        .success();
    cli()
        .args(["policy", "revoke", "--claim-id", "c1", "--reason", "x", "--db"])
        .arg(&db)
        .assert()
        .success();
    cli()
        .args([
            "policy", "verify", "--claim-id", "c1", "--type", "dpia",
            "--signer-role", "dpo", "--db",
        ])
        .arg(&db)
        .assert()
        .failure()
        .stderr(contains("INVALID [revoked]"));
}
