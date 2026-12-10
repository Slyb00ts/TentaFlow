// ===== File: code_studio/db.rs - the instance content database of Code Studio =====
//
// The node-local half of Code Studio lives in `<instance data dir>/code_studio.db`
// (plan-01 §6): the vault and the provisioning saga state. Neither may travel
// through the Sync Ledger, and keeping them out of the main `tentaflow.db`
// removes them from the sync engine's reach by construction instead of by an
// entry it must remember not to add:
//
//   * `code_workspace_secrets` - key material encrypted with the PER-NODE
//     SettingsCipher key. Replicated it would be undecryptable at the far end
//     anyway, so shipping it would only widen the attack surface for no gain.
//     Provider credentials are NOT here: they belong to an account in the
//     `provider_accounts` registry, which is addressed by account id rather
//     than by (org, node, engine).
//   * `code_workspace_saga_steps` - the provisioning run state of ONE node's
//     saga. No other node can resume, retry or compensate it; the durable
//     outcome a remote UI needs (`status` + `status_detail`) travels on the
//     `code_workspaces` registry row in the main database.
//
// The database has no foreign keys outside itself: `workspace_id` values are
// handles into the registry, resolved by the callers. Deleting a workspace
// therefore removes the content rows here FIRST and the registry row second -
// a registry tombstone with live key material behind it would be a secret
// nobody can reach or revoke.
//
// The registry tables (`code_workspaces` and its satellites) stay in the main
// database; `session_assertion_jti` stays there too because the assertion
// dispatch verifies it without an app instance in hand.

use anyhow::Result;
use rusqlite::Connection;
use tracing::warn;

use crate::addon::app_db;
use crate::db::DbPool;

/// Package id of the Code Studio native app, as declared in `app-manifest.toml`.
pub const PACKAGE_ID: &str = "code-studio";

/// The rung that retires the node-local provider credentials. Named rather than
/// spelled twice because the drop rung and the "is the drop still pending?"
/// probe must agree: one of them drifting would report rows the other never
/// deletes, or delete rows nobody counted.
const CREDENTIAL_DROP_VERSION: i64 = 2;

/// Schema steps, applied once each by `app_db::run_versioned_migrations`.
/// Append-only: a change to the content schema is a new step, never an edit.
const STEPS: &[(i64, &str)] = &[
    (
        1,
        "
CREATE TABLE code_workspace_saga_steps (
    workspace_id TEXT NOT NULL,
    step TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','done','failed','compensated')),
    detail TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (workspace_id, step)
);
CREATE TABLE code_workspace_secrets (
    secret_ref TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('git_token','ssh_key')),
    material_enc BLOB NOT NULL,
    fingerprint TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    rotated_at TEXT,
    last_used_at TEXT
);
CREATE INDEX idx_code_workspace_secrets_ws
    ON code_workspace_secrets(workspace_id);
",
    ),
    // Provider credentials moved to the `provider_accounts` registry, which
    // keys them by account rather than by (org, node, engine). A node-local
    // copy would keep a second, unrevocable answer to "which key does this
    // engine run with" - dropping the table is what makes the registry the
    // only one. `IF EXISTS` because only a database created by step 1 before
    // this rung ever had it.
    (
        CREDENTIAL_DROP_VERSION,
        "DROP TABLE IF EXISTS code_agent_credentials;",
    ),
];

/// One `(node_id, engine_id)` group of the rows the drop rung retires. Two id
/// columns and a count, and nothing else: the material, its fingerprint and
/// `created_by` are precisely the fields that must not survive in a log.
struct CredentialGroup {
    node_id: String,
    engine_id: String,
    rows: i64,
}

/// Whether this database still holds the credentials the drop rung retires.
/// The probe has to answer BEFORE the runner, which is the only moment both
/// facts are still true - and it is what keeps a database that already went
/// through the rung from reporting a second time.
fn credential_drop_is_pending(conn: &Connection) -> Result<bool> {
    let holds_credentials: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'table' AND name = 'code_agent_credentials'",
        [],
        |row| row.get(0),
    )?;
    if holds_credentials == 0 {
        return Ok(false);
    }
    // On a fresh file the runner has not created the version table yet, which
    // means no rung has been applied and every one of them is pending.
    let versioned: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'table' AND name = 'app_schema_version'",
        [],
        |row| row.get(0),
    )?;
    if versioned == 0 {
        return Ok(true);
    }
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM app_schema_version",
        [],
        |row| row.get(0),
    )?;
    Ok(current < CREDENTIAL_DROP_VERSION)
}

/// How many credential rows each node and engine is about to lose. Read on
/// purpose: nothing adopts these rows into `provider_accounts`, so this count is
/// the only record of what the upgrade cost the operator.
fn credential_rows_about_to_drop(conn: &Connection) -> Result<Vec<CredentialGroup>> {
    let mut stmt = conn.prepare(
        "SELECT node_id, engine_id, COUNT(*) FROM code_agent_credentials \
         GROUP BY node_id, engine_id ORDER BY node_id, engine_id",
    )?;
    let groups = stmt
        .query_map([], |row| {
            Ok(CredentialGroup {
                node_id: row.get(0)?,
                engine_id: row.get(1)?,
                rows: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(groups)
}

/// The sentences the drop rung writes, rendered separately from the logging
/// call so a test can read exactly what an operator would see - counts and the
/// two id columns, never any part of a credential.
fn dropped_credential_lines(groups: &[CredentialGroup]) -> Vec<String> {
    if groups.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = groups
        .iter()
        .map(|group| {
            format!(
                "code-studio: dropping {} provider credential row(s) for node '{}', engine '{}' - \
                 this account is not migrated and needs a sign-in after the upgrade",
                group.rows, group.node_id, group.engine_id
            )
        })
        .collect();
    lines.push(format!(
        "code-studio: {} provider credential row(s) dropped in total; every adopted account \
         starts as 'requires sign-in'",
        groups.iter().map(|group| group.rows).sum::<i64>()
    ));
    lines
}

fn report_dropped_credentials(groups: &[CredentialGroup]) {
    for line in dropped_credential_lines(groups) {
        warn!("{line}");
    }
}

/// Brings a content database up to date. Idempotent: the versioned runner
/// skips applied steps, so the install hook and every first open of the
/// process may call it.
pub fn migrate(conn: &Connection) -> Result<()> {
    // Counted before the runner: the rung this reports on is a DROP, so
    // afterwards there is nothing left to count. Nothing is logged when the
    // runner fails, because then nothing was dropped either.
    let doomed = if credential_drop_is_pending(conn)? {
        credential_rows_about_to_drop(conn)?
    } else {
        Vec::new()
    };
    app_db::run_versioned_migrations(conn, PACKAGE_ID, STEPS)?;
    report_dropped_credentials(&doomed);
    Ok(())
}

/// Pool of the installed Code Studio instance's content database, opened on
/// first use. Code Studio is a singleton app of the default organization, so
/// the instance is resolved by package rather than carried through every
/// caller that never went through the app gate (provisioning threads, the
/// delegation adapter, the git broker).
pub fn pool(main_db: &DbPool) -> Result<DbPool> {
    let (_addon_id, pool) = app_db::open_for_package(
        main_db,
        crate::services::org::DEFAULT_ORG_ID,
        PACKAGE_ID,
        migrate,
    )?;
    Ok(pool)
}

/// An in-memory content database for tests of the code that writes to it:
/// the same schema as the instance file, without an installed instance.
#[cfg(test)]
pub(crate) fn test_pool() -> DbPool {
    let conn = Connection::open_in_memory().expect("in-memory content db");
    migrate(&conn).expect("content db schema");
    std::sync::Arc::new(crate::db::Db::from_connection(conn))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_is_idempotent_and_creates_the_content_tables() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let applied: i64 = conn
            .query_row("SELECT COUNT(*) FROM app_schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(applied, STEPS.len() as i64);
        for table in ["code_workspace_saga_steps", "code_workspace_secrets"] {
            let present: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "{table} must exist in the content database");
        }
        // Step 2 drops the node-local credential table. A database that went
        // through step 1 while it still created it is the only one that has
        // the table; a fresh install never does.
        let dropped: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'table' AND name = 'code_agent_credentials'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dropped, 0, "provider credentials belong to the registry");
        let index: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' \
                 AND name = 'idx_code_workspace_secrets_ws'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
    }

    // -----------------------------------------------------------------------
    // The credential drop rung reports what it costs before it costs it
    // -----------------------------------------------------------------------
}
