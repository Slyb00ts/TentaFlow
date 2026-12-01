// =============================================================================
// File: bus/db.rs - schema of the per-instance `tentabus.db` (plan-app-
//       platform §1.4). Consumer group state (commit mode, pause flag) is
//       node-local by construction and was never part of
//       `sync::core_registry::CORE_SYNC_DESCRIPTORS`; this file formalizes
//       that as its own database instead of a table inside the synced
//       `tentaflow.db`.
//
//       No `instance_id` column anywhere in here: the file itself IS the
//       instance (`<instance data dir>/tentabus.db`, opened through
//       `addon::app_db`), unlike the five core bus tables that stay in the
//       main database and carry `instance_id` as a leading PK column
//       (migrations 141-145, W3).
// =============================================================================

use anyhow::Result;
use rusqlite::Connection;

use crate::addon::app_db;

use super::instance::BusInstanceId;

/// Schema steps, applied once each by `app_db::run_versioned_migrations`.
/// Append-only: a change to the content schema is a new step, never an edit.
///
/// Step 2 - lag/DLQ history (`bus::lag_history`, PLAN-UI B1b): one row per
/// (group, topic) and one per source topic with a DLQ, per minute, kept 24 h.
/// Rows are aggregated over partitions (the UI trends a group, never a single
/// partition), which bounds the table at 1 440 rows per series. It lives here
/// and not in `tentaflow.db` for the same reason `bus_groups` does: it
/// describes what THIS node measured for THIS instance, so it must never
/// reach the Sync Ledger, and it disappears with the instance.
const STEPS: &[(i64, &str)] = &[
    (
        1,
        "CREATE TABLE IF NOT EXISTS bus_groups (
            org_id         TEXT NOT NULL,
            group_id       TEXT NOT NULL,
            topic          TEXT NOT NULL,
            commit_mode    TEXT NOT NULL,
            paused         INTEGER NOT NULL DEFAULT 0,
            created_at_ms  INTEGER NOT NULL,
            updated_at_ms  INTEGER NOT NULL,
            PRIMARY KEY (org_id, group_id, topic)
        );
        CREATE INDEX IF NOT EXISTS idx_bus_groups_org ON bus_groups(org_id);",
    ),
    (
        2,
        "CREATE TABLE IF NOT EXISTS bus_lag_samples (
            org_id           TEXT NOT NULL,
            group_id         TEXT NOT NULL,
            topic            TEXT NOT NULL,
            sampled_at_ms    INTEGER NOT NULL,
            lag_total        INTEGER NOT NULL,
            committed_total  INTEGER NOT NULL,
            PRIMARY KEY (org_id, group_id, topic, sampled_at_ms)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS idx_bus_lag_samples_at ON bus_lag_samples(sampled_at_ms);
        CREATE TABLE IF NOT EXISTS bus_dlq_samples (
            org_id         TEXT NOT NULL,
            topic          TEXT NOT NULL,
            sampled_at_ms  INTEGER NOT NULL,
            dlq_depth      INTEGER NOT NULL,
            PRIMARY KEY (org_id, topic, sampled_at_ms)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS idx_bus_dlq_samples_at ON bus_dlq_samples(sampled_at_ms);",
    ),
    // Step 3 - the leader epoch a replicated `bus_groups` row arrived under
    // (`bus_group_apply_replicated`); `0` for a row written on this node.
    (
        3,
        "ALTER TABLE bus_groups ADD COLUMN repl_epoch INTEGER NOT NULL DEFAULT 0;",
    ),
    // Step 4 - what THIS node measured about the bridges of this instance
    // (`bus::bridge`, PLAN-M5-MOSTKI section 13): last success and last error
    // per route, and a per-minute sample kept 24 h. Local like `bus_groups`:
    // never replicated, gone with the instance.
    (
        4,
        "CREATE TABLE IF NOT EXISTS bus_bridge_state (
            bridge_id        TEXT NOT NULL,
            route_id         TEXT NOT NULL,
            last_ok_ms       INTEGER,
            last_error_code  TEXT,
            last_error_ms    INTEGER,
            last_error_text  TEXT,
            PRIMARY KEY (bridge_id, route_id)
        );
        CREATE TABLE IF NOT EXISTS bus_bridge_samples (
            bridge_id      TEXT NOT NULL,
            route_id       TEXT NOT NULL,
            sampled_at_ms  INTEGER NOT NULL,
            lag            INTEGER NOT NULL,
            out_msgs       INTEGER NOT NULL,
            in_msgs        INTEGER NOT NULL,
            errors         INTEGER NOT NULL,
            PRIMARY KEY (bridge_id, route_id, sampled_at_ms)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS idx_bus_bridge_samples_at ON bus_bridge_samples(sampled_at_ms);",
    ),
];

/// Brings the instance's content database up to date. Idempotent: the
/// versioned runner skips applied steps, so the install/enable hooks and
/// every first open of the process may call it.
pub fn migrate(conn: &Connection) -> Result<()> {
    app_db::run_versioned_migrations(conn, BusInstanceId::PACKAGE_ID, STEPS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_is_idempotent_and_creates_bus_groups() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let applied: i64 = conn
            .query_row("SELECT COUNT(*) FROM app_schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(applied, STEPS.len() as i64);
        let present: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'bus_groups'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(present, 1, "bus_groups must exist in the content database");
        for table in [
            "bus_lag_samples",
            "bus_dlq_samples",
            "bus_bridge_state",
            "bus_bridge_samples",
        ] {
            let present: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "{table} must exist in the content database");
        }
        let index: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' \
                 AND name = 'idx_bus_groups_org'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
    }

    /// The file itself is the instance; an `instance_id` column here would be
    /// redundant with the platform's own per-instance containment and would
    /// invite the same scoping mistake the core tables need `instance_id` to
    /// prevent.
    #[test]
    fn bus_groups_has_no_instance_id_column() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        let has_column: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('bus_groups') WHERE name = 'instance_id'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_column, 0);
    }

    /// A step-3 database picks up the bridge tables (step 4), which carry no
    /// `instance_id` either.
    #[test]
    fn step_four_adds_the_bridge_tables_to_a_step_three_database() {
        let conn = Connection::open_in_memory().unwrap();
        app_db::run_versioned_migrations(&conn, BusInstanceId::PACKAGE_ID, &STEPS[..3]).unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        for table in ["bus_bridge_state", "bus_bridge_samples"] {
            let columns: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = 'instance_id'",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(columns, 0, "{table}");
        }
    }

    /// An instance database created before step 2 existed (only step 1
    /// applied) must pick up the history tables on the next open, keeping
    /// its `bus_groups` rows.
    #[test]
    fn migrate_upgrades_a_step_one_database_without_touching_bus_groups() {
        let conn = Connection::open_in_memory().unwrap();
        app_db::run_versioned_migrations(&conn, BusInstanceId::PACKAGE_ID, &STEPS[..1]).unwrap();
        conn.execute(
            "INSERT INTO bus_groups \
             (org_id, group_id, topic, commit_mode, paused, created_at_ms, updated_at_ms) \
             VALUES ('org-1', 'g1', 'orders', 'explicit', 1, 1, 1)",
            [],
        )
        .unwrap();
        migrate(&conn).unwrap();
        let history_tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('bus_lag_samples', 'bus_dlq_samples')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(history_tables, 2);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM bus_groups", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1);
    }

    #[test]
    fn bus_groups_round_trips_a_row() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO bus_groups \
             (org_id, group_id, topic, commit_mode, paused, created_at_ms, updated_at_ms) \
             VALUES ('org-1', 'g1', 'orders', 'auto', 0, 1, 1)",
            [],
        )
        .unwrap();
        let paused: i64 = conn
            .query_row(
                "SELECT paused FROM bus_groups WHERE org_id = 'org-1' AND group_id = 'g1' \
                 AND topic = 'orders'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(paused, 0);
    }
}
