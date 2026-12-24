// =============================================================================
// Plik: db/migrations.rs
// Opis: Schemat bazy danych SQLite i mechanizm migracji wersjonowanych.
//       Po squashu wszystkich historycznych migracji 1..71 do jednego
//       `initial_schema (v1)` - kazda nowa instalacja dostaje czysty
//       finalny schemat w jednym kroku.
// =============================================================================

use anyhow::Result;
use rusqlite::Connection;
use tracing::{info, warn};

/// Migracje moga byc:
/// - `Sql` - zwykly batch SQL wykonany przez `execute_batch`
/// - `Rust` - funkcja, ktora dostaje `&Connection` w transakcji. Uzywana
///   gdy logika nie da sie zapisac jako pure SQL (np. row-by-row JSON
///   serializacja po stronie Rust).
/// - `RustSelfManaged` - funkcja, ktora sama zarzadza pragma + transakcja.
///   Uzywana dla rebuildow tabel wymagajacych `PRAGMA foreign_keys=OFF`
///   POZA transakcja (SQLite ignoruje zmiane tego pragma wewnatrz aktywnej
///   transakcji) oraz `PRAGMA foreign_key_check` przed commitem. Funkcja
///   musi sama zapisac wiersz `_migrations` w obrebie swojej transakcji,
///   bo runner nie otwiera dla niej wlasnej.
pub enum MigrationStep {
    Sql(&'static str),
    Rust(fn(&Connection) -> Result<()>),
    RustSelfManaged(fn(&Connection, i64, &str) -> Result<()>),
}

/// First version of the rewritten-in-place TentaBus ladder, and the name it
/// carries now. A database that recorded a DIFFERENT name under this version
/// was migrated by a pre-multi-instance build.
const BUS_LADDER_FIRST_VERSION: i64 = 141;
const BUS_LADDER_FIRST_NAME: &str = "bus_topics";

/// Refuses to run against a database whose bus tables were created by a
/// build from before the multi-instance rewrite (plan-app-platform §1.4/W3),
/// or whose recorded max version is newer than this build's own migration
/// ladder head (plan-app-platform §7/W4).
///
/// Versions 141-144 were rewritten in place rather than appended, which is
/// only sound because the bus ladder never shipped and every dev database is
/// being reset (§5.3). Nothing enforced that premise: `run` applies a step
/// only when `version > current_version`, and never compares what a recorded
/// version actually DID. A database already at the old head therefore skips
/// the whole rewritten range in silence and keeps `bus_topics` on
/// `PRIMARY KEY (org_id, name)` - the first topic write then fails with
/// "table bus_topics has no column named instance_id", far from the cause.
/// A database stopped mid-range is worse: it applies the NEW 144 onto the OLD
/// 141, producing a schema no code path can serve.
///
/// Such a database also carries `resource_permissions` rows of
/// `resource_type = 'topic'` keyed by the bare topic name, while
/// `services::bus_authorizer::topic_acl_resource_id` now keys them by
/// instance/org/topic. Those rows cannot be rewritten here - the table has no
/// org column, so an old row does not say which org's topic it denied - and
/// leaving them in place is a silent fail-OPEN: a per-user `deny` on a topic
/// stops matching and the user regains access, with the ACL list showing
/// empty. Refusing the whole database is what keeps that from happening.
///
/// The pre-multi-instance check is deliberately narrow - one version, one
/// name - so an ordinary upgrade of a database below the bus range is
/// untouched.
///
/// The SECOND check below guards the same kind of ladder surgery from the
/// other direction: a database migrated to a version this build's ladder does
/// not reach. `run`'s own loop (`version > current_version`) would silently
/// skip every step such a database is missing and start serving requests
/// against a schema this build never produced, so it is refused outright -
/// this build has no upgrade OR rollback path that reconciles a database
/// ahead of its own ladder. The head is read from `get_migrations()` rather
/// than hard-coded, so it follows the ladder.
///
/// W4 deleted the bodies of migrations 145
/// (`bus_rbac_permissions_until_instance_matrix`) and 146
/// (`bus_groups_until_instance_db`), but their NUMBERS stay occupied by
/// `retired_migration`, so a database that ran a build carrying the original
/// 145/146 is NOT ahead of this ladder and upgrades normally from 147 on.
/// What those two steps left behind - `roles` rows and a `bus_groups` table
/// in the MAIN database - stays as inert clutter that no code in this build
/// reads or writes.
fn reject_pre_multi_instance_bus_database(conn: &Connection, current_version: i64) -> Result<()> {
    use rusqlite::OptionalExtension;

    let ladder_head = migration_ladder_head();
    if current_version > ladder_head {
        anyhow::bail!(
            "this database has already been migrated to version {current_version}, newer than \
             this build's own migration ladder (head {ladder_head}). Running this build against \
             a NEWER database is refused rather than silently skipped - a higher version number \
             does not guarantee this build's schema is a strict prefix of what produced it \
             (in-place-rewritten/deleted ladder ranges, like the TentaBus bus ladder, break that \
             assumption). Upgrade this build, or reset the database."
        );
    }

    if current_version < BUS_LADDER_FIRST_VERSION {
        return Ok(());
    }
    let recorded: Option<String> = conn
        .query_row(
            "SELECT name FROM _migrations WHERE version = ?1",
            [BUS_LADDER_FIRST_VERSION],
            |row| row.get(0),
        )
        .optional()?;
    let Some(recorded) = recorded else {
        return reject_renumbered_ladder_database(conn);
    };
    if recorded != BUS_LADDER_FIRST_NAME {
        anyhow::bail!(
            "this database was migrated by a build from before the TentaBus \
             multi-instance rewrite (migration {BUS_LADDER_FIRST_VERSION} is recorded as \
             '{recorded}', this build ships '{BUS_LADDER_FIRST_NAME}'). Migrations \
             {BUS_LADDER_FIRST_VERSION}-144 were rewritten in place, so this build cannot \
             upgrade it: the bus tables would keep their single-instance shape and every \
             topic write would fail, and per-topic ACL denies recorded under the old \
             resource id would silently stop applying. The bus ladder never shipped in a \
             release - reset this database (or remove it and let it be recreated) rather \
             than upgrading it."
        );
    }
    reject_renumbered_ladder_database(conn)
}

/// First rung whose recorded name is verified against this build's ladder.
/// Rungs 178-179 now come from main; the org-structure branch used to occupy
/// them before it was renumbered to 180+, so a database from that branch
/// records `178 = org_structure` and would skip main's 178/179 in silence.
const RENUMBERED_LADDER_FIRST_VERSION: i64 = 178;

fn reject_renumbered_ladder_database(conn: &Connection) -> Result<()> {
    let ladder: std::collections::HashMap<i64, &'static str> = get_migrations()
        .into_iter()
        .map(|(version, name, _)| (version, name))
        .collect();
    let mut stmt = conn
        .prepare("SELECT version, name FROM _migrations WHERE version >= ?1 ORDER BY version")?;
    let recorded = stmt
        .query_map([RENUMBERED_LADDER_FIRST_VERSION], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (version, name) in recorded {
        if ladder.get(&version).copied() != Some(name.as_str()) {
            anyhow::bail!(
                "this database records migration {version} as '{name}', but this build ships \
                 '{}' at that version. Migrations from {RENUMBERED_LADDER_FIRST_VERSION} up \
                 were renumbered, so a database migrated by a build from before the \
                 renumbering would skip the rungs it is missing and start on a schema this \
                 build never produced. Reset this database (or remove it and let it be \
                 recreated) rather than upgrading it.",
                ladder.get(&version).copied().unwrap_or("<none>")
            );
        }
    }
    Ok(())
}

/// The highest version this build's ladder reaches. Derived from
/// `get_migrations()` rather than written down, so the guard and every test
/// that reasons about the head follow the ladder - a rung added without
/// touching either cannot leave the guard comparing against a stale number.
fn migration_ladder_head() -> i64 {
    get_migrations()
        .into_iter()
        .map(|(version, _, _)| version)
        .max()
        .unwrap_or(0)
}

/// Applies one rung exactly as `run` does - the transaction and the
/// `_migrations` record are part of the rung, not of the loop around it, so a
/// test that walks the ladder to a version sees the same database a real
/// upgrade at that version would have left.
fn apply_migration(
    conn: &Connection,
    version: i64,
    name: &str,
    step: &MigrationStep,
) -> Result<()> {
    match step {
        MigrationStep::Sql(sql) => {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.execute(
                "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
                rusqlite::params![version, name],
            )?;
            tx.commit()?;
        }
        MigrationStep::Rust(f) => {
            let tx = conn.unchecked_transaction()?;
            f(&tx)?;
            tx.execute(
                "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
                rusqlite::params![version, name],
            )?;
            tx.commit()?;
        }
        MigrationStep::RustSelfManaged(f) => {
            // Runner nie otwiera transakcji ani nie zapisuje
            // `_migrations` - robi to sama funkcja, bo musi
            // sterowac `PRAGMA foreign_keys` poza transakcja.
            f(conn, version, name)?;
        }
    }
    Ok(())
}

/// Uruchamia migracje bazy danych.
pub fn run(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS _migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
    ",
    )?;

    // Local meeting builds used 234–236 before upstream allocated those numbers.
    // Reconcile only those exact records. Step 243 keeps their data in place.
    conn.execute(
        "DELETE FROM _migrations WHERE (version, name) IN
         ((234,'user_assistant'),(235,'meeting_assistant'),(236,'meeting_minutes'))
         AND (SELECT MAX(version) FROM _migrations) <= 236",
        [],
    )?;

    let current_version: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM _migrations",
        [],
        |row| row.get(0),
    )?;

    reject_pre_multi_instance_bus_database(conn, current_version)?;

    // The v56 INTEGER→UUID identity flip rewrites every core PK, so every core
    // operation a peer already holds points at a dead integer id. Upgrading ACROSS
    // v56 this run arms a one-shot baseline reset that the sync runtime consumes
    // after it is up (it owns the Fjall ledger + signer this `Connection` lacks):
    // bump the epoch, drop the stale core ledger state, and re-seed the outbox
    // from the post-flip rows. The marker is set only on the crossing boot and
    // cleared by the consumer, so a routine restart never re-bumps the epoch.
    //
    // A FRESH install (`current_version == 0`) runs v56 against empty identity
    // tables and has no peers holding stale integer-keyed ops, so it must NOT
    // bump: it stays on the genesis epoch every other fresh node shares,
    // otherwise two fresh nodes could never exchange core ops (epoch is compared
    // for exact equality, origin node included).
    let crossing_identity_flip =
        current_version > 0 && current_version < CORE_IDENTITY_FLIP_VERSION;

    // v140 widens the core sync partition namespace with an environment
    // segment (`core/org/...` -> `core/env/{env}/org/...`, ROADMAP Z12). An
    // EXISTING installation's local Fjall ledger still holds partitions under
    // the OLD format after this migration runs - `partition_id()` from here
    // on only ever emits the new format, so those old partitions become
    // permanently unreadable by fresh code unless remapped. A FRESH install
    // never held anything under the old format, so it must not arm this
    // (mirrors `crossing_identity_flip` above).
    let crossing_env_partition_format =
        current_version > 0 && current_version < ENV_PARTITION_FORMAT_VERSION;

    // The baseline reset rebuilds the ledger from current rows, which drops the
    // operation bodies that carried fleet secrets in plaintext. It costs a new
    // epoch and a fleet-wide reconcile, so only nodes whose ledger can hold such
    // a body pay for it.
    //
    // Absences lost their reason in v200. Operations that carried one are in the
    // ledger as long as it holds them, so a node that ever recorded or received an
    // absence pays the same reset to drop them.
    let crossing_absence_reason_purge = current_version > 0
        && current_version < ABSENCE_REASON_PURGE_VERSION
        && ledger_may_hold_absences(conn)?;
    let crossing_ledger_secret_purge = current_version > 0
        && current_version < LEDGER_SECRET_PURGE_VERSION
        && ledger_may_hold_shared_secrets(conn)?;

    for (version, name, step) in get_migrations() {
        if version > current_version {
            info!("Migracja {}: {}", version, name);
            apply_migration(conn, version, name, &step)?;
        }
    }

    if crossing_absence_reason_purge {
        // The purge runs inside the migration's transaction, where a checkpoint cannot; this is
        // the first point outside it. It folds the zeroed pages into the main file and truncates
        // the WAL, which otherwise still holds the pre-purge page images until the next checkpoint.
        // A reader holding the WAL open only delays that, so it is not an error here.
        if let Err(e) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
            warn!("WAL checkpoint after the absence reason purge failed: {e}");
        }
    }

    if crossing_identity_flip || crossing_ledger_secret_purge {
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, '1')",
            rusqlite::params![CORE_BASELINE_RESET_PENDING_KEY],
        )?;
    }

    if crossing_env_partition_format {
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, '1')",
            rusqlite::params![ENV_PARTITION_REMAP_PENDING_KEY],
        )?;
    }

    Ok(())
}

/// Migration version that dropped the reason of an absence.
pub const ABSENCE_REASON_PURGE_VERSION: i64 = 200;

/// Whether an absence was ever minted or materialized here: `core_resource_versions`
/// is stamped for both, so a row means the local ledger may hold an operation body
/// that carries the reason. An absence capture that was never drained into the ledger
/// carries it too and becomes an operation body later, so it counts as well (v200
/// deletes those rows, so this must be asked before the ladder runs).
fn ledger_may_hold_absences(conn: &Connection) -> Result<bool> {
    let table_exists = |name: &str| -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [name],
            |row| row.get(0),
        )?)
    };
    if table_exists("core_resource_versions")?
        && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM core_resource_versions WHERE resource_type = 'core.org_absence')",
            [],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(true);
    }
    if !table_exists("__tentaflow_core_sync_captures")? {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM __tentaflow_core_sync_captures WHERE resource_type = 'core.org_absence')",
        [],
        |row| row.get(0),
    )?)
}

/// Migration version of the INTEGER→UUID core identity flip. Crossing it arms
/// the one-shot Sync Ledger baseline reset.
pub const CORE_IDENTITY_FLIP_VERSION: i64 = 56;

/// Migration version from which fleet secrets no longer live in the sync ledger.
/// Crossing it on a node whose ledger may hold one arms the baseline reset.
pub const LEDGER_SECRET_PURGE_VERSION: i64 = 158;

/// `settings` key holding the one-shot "baseline reset pending after cutover"
/// flag. Written by `run` when v56 is crossed, consumed (and cleared) by the
/// sync runtime once it owns the ledger.
pub const CORE_BASELINE_RESET_PENDING_KEY: &str = "core_baseline_reset_pending";

/// Migration version that widened the core sync partition namespace with an
/// environment segment (ROADMAP Z12). Crossing it arms a one-shot partition
/// remap (wipe+reseed local core partitions under the new
/// `core/env/{env}/org/...` format).
pub const ENV_PARTITION_FORMAT_VERSION: i64 = 140;

/// `settings` key holding the one-shot "environment partition remap pending"
/// flag. Written by `run` when `ENV_PARTITION_FORMAT_VERSION` is crossed,
/// consumed (and cleared) by the sync runtime once it owns the ledger
/// (`sync::runtime::run_pending_env_partition_remap`).
pub const ENV_PARTITION_REMAP_PENDING_KEY: &str = "sync_env_partition_remap_pending";

/// `settings` key holding the target environment of an in-progress `SetKind`
/// change (ROADMAP Z12, P3) - mirrors `CORE_BASELINE_RESET_PENDING_KEY`'s
/// resume pattern. `perform_environment_change` writes it BEFORE flipping the
/// ledger's environment and wiping+reseeding core partitions, and clears it
/// only after both complete; a crash in between leaves it set so
/// `sync::runtime::run_pending_environment_change_resume` (called at startup,
/// alongside the other two pending-marker resumes) finishes the switch
/// instead of leaving the node with a flipped ledger environment but stale
/// (pre-switch) core partitions.
pub const ENV_CHANGE_RESET_PENDING_KEY: &str = "sync_env_change_reset_pending";

/// A rung whose body was deleted but whose number must stay occupied.
///
/// plan-app-platform §7 W4 removed migrations 145 and 146 together with the
/// authorizer rewrite and the instance-db handle that made them dead. Later
/// rungs (147+) had already been numbered above them, and `_migrations` records
/// what a database has applied by version, so renumbering would make every
/// database that already ran 147-149 try to create those tables a second time.
/// The rungs therefore stay in the ladder as no-ops: a database still at 144
/// walks past them, one that applied the original 145/146 keeps its rows, and
/// the ladder stays contiguous either way.
fn retired_migration(_conn: &Connection) -> Result<()> {
    Ok(())
}

fn get_migrations() -> Vec<(i64, &'static str, MigrationStep)> {
    vec![
        (1, "initial_schema", MigrationStep::Sql(INITIAL_SCHEMA)),
        (
            2,
            "flow_executions_allow_completed",
            MigrationStep::Sql(FLOW_EXECUTIONS_ALLOW_COMPLETED),
        ),
        (
            3,
            "deployments_full_columns",
            MigrationStep::Sql(DEPLOYMENTS_FULL_COLUMNS),
        ),
        (
            4,
            "flow_json_rename_edge_fields",
            MigrationStep::Sql(FLOW_JSON_RENAME_EDGE_FIELDS),
        ),
        (
            5,
            "services_progress_message",
            MigrationStep::Sql(SERVICES_PROGRESS_MESSAGE),
        ),
        (
            6,
            "flow_node_templates_params_schema",
            MigrationStep::Sql(FLOW_NODE_TEMPLATES_PARAMS_SCHEMA),
        ),
        (
            7,
            "audit_log_risk_class",
            MigrationStep::Sql(AUDIT_LOG_RISK_CLASS),
        ),
        (
            8,
            "model_alias_owners",
            MigrationStep::Sql(MODEL_ALIAS_OWNERS),
        ),
        (9, "alias_calls", MigrationStep::Sql(ALIAS_CALLS)),
        (
            10,
            "model_alias_changes",
            MigrationStep::Sql(MODEL_ALIAS_CHANGES),
        ),
        (
            11,
            "addon_migrations_applied",
            MigrationStep::Sql(ADDON_MIGRATIONS_APPLIED),
        ),
        (12, "frame_pickup_log", MigrationStep::Sql(FRAME_PICKUP_LOG)),
        (
            13,
            "teams_bot_aliases_ownership_backfill",
            MigrationStep::Sql(TEAMS_BOT_ALIASES_OWNERSHIP_BACKFILL),
        ),
        (
            14,
            "rename_alias_manage_to_read",
            MigrationStep::Sql(RENAME_ALIAS_MANAGE_TO_READ),
        ),
        (
            15,
            "model_alias_visibility",
            MigrationStep::Sql(MODEL_ALIAS_VISIBILITY),
        ),
        (
            16,
            "model_alias_consumers",
            MigrationStep::Sql(MODEL_ALIAS_CONSUMERS),
        ),
        (17, "model_visibility", MigrationStep::Sql(MODEL_VISIBILITY)),
        (18, "model_consumers", MigrationStep::Sql(MODEL_CONSUMERS)),
        (19, "addon_uses_alias", MigrationStep::Sql(ADDON_USES_ALIAS)),
        (20, "addon_uses_model", MigrationStep::Sql(ADDON_USES_MODEL)),
        (21, "cameras_table", MigrationStep::Sql(CAMERAS_TABLE)),
        (22, "recordings_table", MigrationStep::Sql(RECORDINGS_TABLE)),
        (
            23,
            "cameras_vendor_check_rtsp_onvif",
            MigrationStep::Sql(CAMERAS_VENDOR_CHECK_RTSP_ONVIF),
        ),
        (
            24,
            "frame_pickup_log_source_node_id",
            MigrationStep::Rust(frame_pickup_log_add_source_node_id),
        ),
        (
            25,
            "audit_log_merkle_chain",
            MigrationStep::Rust(audit_log_add_merkle_chain_columns),
        ),
        (
            26,
            "trusted_publishers",
            MigrationStep::Sql(TRUSTED_PUBLISHERS),
        ),
        (
            27,
            "addon_vector_namespaces",
            MigrationStep::Sql(ADDON_VECTOR_NAMESPACES),
        ),
        (28, "policy_claims", MigrationStep::Sql(POLICY_CLAIMS)),
        (29, "flow_invocations", MigrationStep::Sql(FLOW_INVOCATIONS)),
        (
            30,
            "cameras_onvif_metadata",
            MigrationStep::Rust(cameras_add_onvif_metadata_columns),
        ),
        (
            31,
            "flow_invocations_actor_user_id",
            MigrationStep::Rust(flow_invocations_add_actor_user_id),
        ),
        (
            32,
            "multi_tenant_rbac_org_isolation",
            MigrationStep::Rust(setup_multi_tenant),
        ),
        (
            33,
            "model_aliases_strategy_round_robin",
            MigrationStep::Rust(model_aliases_strategy_round_robin),
        ),
        (34, "gate_check_cache", MigrationStep::Sql(GATE_CHECK_CACHE)),
        (
            35,
            "cameras_metadata_supported",
            MigrationStep::Rust(cameras_add_metadata_supported_column),
        ),
        (
            36,
            "roles_add_camera_metadata",
            MigrationStep::Rust(roles_add_camera_metadata_permission),
        ),
        (
            37,
            "legal_documents",
            MigrationStep::Rust(create_legal_documents_table),
        ),
        (
            38,
            "backfill_admin_org_memberships",
            MigrationStep::Rust(backfill_admin_org_memberships),
        ),
        (39, "scheduled_jobs", MigrationStep::Sql(SCHEDULED_JOBS)),
        (
            40,
            "platform_locales",
            MigrationStep::Sql(PLATFORM_LOCALES_SCHEMA),
        ),
        (41, "role_catalog", MigrationStep::Sql(ROLE_CATALOG_SCHEMA)),
        (
            42,
            "sync_identity_registry",
            MigrationStep::Sql(SYNC_IDENTITY_REGISTRY),
        ),
        (
            43,
            "sync_permission_engine",
            MigrationStep::Sql(SYNC_PERMISSION_ENGINE),
        ),
        (44, "sync_policy", MigrationStep::Sql(SYNC_POLICY)),
        (
            45,
            "core_sync_captures",
            MigrationStep::Sql(CORE_SYNC_CAPTURES),
        ),
        (46, "kv_sync_captures", MigrationStep::Sql(KV_SYNC_CAPTURES)),
        (
            47,
            "blob_sync_captures",
            MigrationStep::Sql(BLOB_SYNC_CAPTURES),
        ),
        (
            48,
            "cameras_vendor_check_local_sources",
            MigrationStep::Sql(CAMERAS_VENDOR_CHECK_LOCAL_SOURCES),
        ),
        (
            49,
            "deployment_jobs_as_services",
            MigrationStep::Sql(DEPLOYMENT_JOBS_AS_SERVICES),
        ),
        (
            50,
            "compliance_core_foundation",
            MigrationStep::Rust(create_compliance_core_foundation),
        ),
        (
            51,
            "cameras_restore_org_id",
            MigrationStep::Rust(cameras_restore_org_id_column),
        ),
        (
            52,
            "services_deployed_source_hash",
            MigrationStep::Sql(SERVICES_DEPLOYED_SOURCE_HASH),
        ),
        (
            53,
            "addon_vector_namespaces_fields",
            MigrationStep::Sql(ADDON_VECTOR_NAMESPACES_FIELDS),
        ),
        (
            54,
            "addon_vector_namespaces_sparse",
            MigrationStep::Sql(ADDON_VECTOR_NAMESPACES_SPARSE),
        ),
        (
            55,
            "core_resource_versions",
            MigrationStep::Sql(CORE_RESOURCE_VERSIONS),
        ),
        (
            56,
            "core_identity_int_to_uuid",
            MigrationStep::RustSelfManaged(core_identity_int_to_uuid),
        ),
        (
            57,
            "core_sync_captures_hlc",
            MigrationStep::Sql(CORE_SYNC_CAPTURES_HLC),
        ),
        (
            58,
            "repair_admin_non_uuid_id",
            MigrationStep::RustSelfManaged(repair_admin_non_uuid_id),
        ),
        (
            59,
            "drop_legacy_users_table",
            MigrationStep::Sql(DROP_LEGACY_USERS_TABLE),
        ),
        (
            60,
            "addon_packages_and_instance_versioning",
            MigrationStep::Sql(ADDON_PACKAGES_AND_INSTANCE_VERSIONING),
        ),
        (
            61,
            "repair_default_flow_random_id",
            MigrationStep::RustSelfManaged(repair_default_flow_random_id),
        ),
        (
            62,
            "compliance_ai_tool_calls_llm_call_id",
            MigrationStep::Sql(COMPLIANCE_AI_TOOL_CALLS_LLM_CALL_ID),
        ),
        (63, "skills_registry", MigrationStep::Sql(SKILLS_REGISTRY)),
        (64, "agents_registry", MigrationStep::Sql(AGENTS_REGISTRY)),
        (
            65,
            "compliance_retention_agent_runs_scope",
            MigrationStep::RustSelfManaged(widen_retention_scope_for_agent_runs),
        ),
        (
            66,
            "compliance_ai_events_agent_context",
            MigrationStep::RustSelfManaged(add_ai_events_agent_context),
        ),
        (
            67,
            "flow_executions_parent_execution_id",
            MigrationStep::Sql(FLOW_EXECUTIONS_PARENT_EXECUTION_ID),
        ),
        (
            68,
            "agent_mailbox_and_auto_continuation",
            MigrationStep::Sql(AGENT_MAILBOX_AND_AUTO_CONTINUATION),
        ),
        (
            69,
            "skills_curator_snapshots",
            MigrationStep::Sql(SKILLS_CURATOR_SNAPSHOTS),
        ),
        (
            70,
            "conversation_messages",
            MigrationStep::Sql(CONVERSATION_MESSAGES),
        ),
        (
            71,
            "agent_run_inline_loop_region",
            MigrationStep::Rust(rewrite_agent_run_to_inline_region),
        ),
        (
            72,
            "agent_run_region_streaming",
            MigrationStep::Rust(rewrite_agent_run_to_inline_region),
        ),
        (
            73,
            "drop_legacy_harness_flows",
            MigrationStep::Rust(drop_legacy_harness_flows),
        ),
        (
            74,
            "agent_run_filled_defaults",
            MigrationStep::Rust(rewrite_agent_run_to_inline_region),
        ),
        (
            75,
            "model_visibility_changes",
            MigrationStep::Sql(MODEL_VISIBILITY_CHANGES),
        ),
        (
            76,
            "model_aliases_methods_column",
            MigrationStep::Rust(model_aliases_add_methods_column),
        ),
        (
            77,
            "addons_installed_bundle_hash_column",
            MigrationStep::Rust(addons_add_installed_bundle_hash_column),
        ),
        (
            78,
            "cameras_analysis_fps_column",
            MigrationStep::Rust(cameras_add_analysis_fps_column),
        ),
        (
            79,
            "cameras_analysis_flow_id_column",
            MigrationStep::Rust(cameras_add_analysis_flow_id_column),
        ),
        (
            80,
            "cameras_vendor_check_webrtc",
            MigrationStep::Sql(CAMERAS_VENDOR_CHECK_WEBRTC),
        ),
        (
            81,
            "camera_grants_table",
            MigrationStep::Sql(CAMERA_GRANTS_TABLE),
        ),
        (
            82,
            "api_keys_access_v2",
            MigrationStep::RustSelfManaged(api_keys_access_v2),
        ),
        (
            83,
            "roles_add_robot_permissions",
            MigrationStep::Rust(roles_add_robot_permissions),
        ),
        (
            84,
            "addon_state_table",
            MigrationStep::Sql(ADDON_STATE_TABLE),
        ),
        (
            85,
            "pii_rules_uuid_org_v2",
            MigrationStep::RustSelfManaged(pii_rules_uuid_org_v2),
        ),
        (
            86,
            "token_metrics_tables",
            MigrationStep::Sql(TOKEN_METRICS_SCHEMA),
        ),
        (
            87,
            "token_metrics_permissions",
            MigrationStep::Rust(token_metrics_add_permissions),
        ),
        (
            88,
            "token_metrics_modalities",
            MigrationStep::Sql(TOKEN_METRICS_MODALITIES),
        ),
        (
            89,
            "cameras_depth_mapping_columns",
            MigrationStep::Rust(cameras_add_depth_mapping_columns),
        ),
        (
            90,
            "cameras_depth_pose_source_column",
            MigrationStep::Rust(cameras_add_depth_pose_source_column),
        ),
        (
            91,
            "addon_graph_collections",
            MigrationStep::Rust(create_addon_graph_collections),
        ),
        (
            92,
            "roles_add_graph_permissions",
            MigrationStep::Rust(roles_add_graph_permissions),
        ),
        (
            93,
            "addon_document_store_limits",
            MigrationStep::Rust(create_addon_document_store_limits),
        ),
        (
            94,
            "roles_add_document_permissions",
            MigrationStep::Rust(roles_add_document_permissions),
        ),
        (
            95,
            "scheduled_jobs_org_id",
            MigrationStep::Rust(scheduled_jobs_add_org_id_column),
        ),
        (
            96,
            "cameras_depth_extrinsics_columns",
            MigrationStep::Rust(cameras_add_depth_extrinsics_columns),
        ),
        (
            97,
            "cameras_depth_fov_v",
            MigrationStep::Rust(cameras_add_depth_fov_v_column),
        ),
        (
            98,
            "cluster_members_rdma_columns",
            MigrationStep::Rust(cluster_members_add_rdma_columns),
        ),
        (
            99,
            "cluster_deployments_tables",
            MigrationStep::Rust(create_cluster_deployments_tables),
        ),
        (
            100,
            "cluster_members_rdma_gid_index",
            MigrationStep::Rust(cluster_members_add_gid_index),
        ),
        (
            101,
            "cluster_deployments_dist_port",
            MigrationStep::Rust(cluster_deployments_add_dist_port),
        ),
        (
            102,
            "model_metrics_rollup_table",
            MigrationStep::Sql(MODEL_METRICS_ROLLUP_SCHEMA),
        ),
        (
            103,
            "model_pricing_table",
            MigrationStep::Sql(MODEL_PRICING_SCHEMA),
        ),
        (
            104,
            "model_metrics_permissions",
            MigrationStep::Rust(model_metrics_add_permissions),
        ),
        (
            105,
            "ensure_token_permissions",
            MigrationStep::Rust(ensure_token_permissions),
        ),
        (
            106,
            "cameras_vendor_check_mjpeg",
            MigrationStep::Rust(cameras_vendor_check_add_mjpeg),
        ),
        (
            107,
            "benchmark_studio_tables",
            MigrationStep::Sql(BENCHMARK_STUDIO_SCHEMA),
        ),
        (
            108,
            "benchmark_permissions",
            MigrationStep::Rust(benchmark_add_permissions),
        ),
        (
            109,
            "camera_cv_pipelines",
            MigrationStep::Rust(create_camera_cv_pipelines),
        ),
        (
            110,
            "camera_cv_pipelines_org_scope",
            MigrationStep::Rust(camera_cv_pipelines_add_org_scope),
        ),
        (
            111,
            "vision_models_registry",
            MigrationStep::Rust(create_vision_models),
        ),
        (
            112,
            "drop_notes_table",
            MigrationStep::Sql(DROP_NOTES_TABLE),
        ),
        (
            113,
            "strip_pii_from_default_chat_flow",
            MigrationStep::Rust(strip_pii_from_default_chat_flow),
        ),
        (
            114,
            "cameras_vision_worker_slot",
            MigrationStep::Rust(cameras_add_vision_worker_slot_column),
        ),
        (
            115,
            "recordings_event_meta",
            MigrationStep::Rust(recordings_add_event_meta_column),
        ),
        (
            116,
            "recordings_search_columns",
            MigrationStep::Rust(recordings_add_search_columns),
        ),
        (
            117,
            "cameras_detection_zones",
            MigrationStep::Rust(cameras_add_zones_column),
        ),
        (
            118,
            "flows_is_system",
            MigrationStep::Rust(flows_add_is_system_column),
        ),
        (
            119,
            "project_studio_permissions",
            MigrationStep::Rust(roles_add_project_studio_permissions),
        ),
        (
            120,
            "conversation_messages_citations",
            MigrationStep::Rust(conversation_messages_add_citations_column),
        ),
        (
            121,
            "managed_cli_service_tags",
            MigrationStep::RustSelfManaged(managed_cli_service_tags),
        ),
        (
            122,
            "service_usage_snapshot",
            MigrationStep::Sql(SERVICE_USAGE_SNAPSHOT),
        ),
        (
            123,
            "conversation_messages_reasoning_content",
            MigrationStep::Sql(CONVERSATION_MESSAGES_REASONING_CONTENT),
        ),
        (
            124,
            "benchmark_targets_local_api_type",
            MigrationStep::RustSelfManaged(benchmark_targets_allow_local_api_type),
        ),
        (
            125,
            "code_studio_registry",
            MigrationStep::Sql(CODE_STUDIO_REGISTRY),
        ),
        (
            126,
            "code_studio_permissions",
            MigrationStep::Rust(roles_add_code_studio_permissions),
        ),
        (
            127,
            "agent_runs_token_accounting",
            MigrationStep::Rust(agent_runs_add_token_accounting_columns),
        ),
        (
            128,
            "agents_delegation_roster",
            MigrationStep::Rust(agents_add_delegation_roster),
        ),
        (
            129,
            "model_pricing_embedding_rate",
            MigrationStep::Rust(model_pricing_add_embedding_rate),
        ),
        (
            130,
            "model_metrics_rollup_usage_missing",
            MigrationStep::Rust(model_metrics_rollup_add_usage_missing),
        ),
        (
            131,
            "meeting_sessions_pipeline",
            MigrationStep::Rust(meeting_sessions_add_pipeline_columns),
        ),
        (
            132,
            "services_config_runtime_truth",
            MigrationStep::Sql(SERVICES_CONFIG_RUNTIME_TRUTH),
        ),
        (
            133,
            "events_tracking_foundation",
            MigrationStep::RustSelfManaged(create_events_tracking_foundation),
        ),
        (
            134,
            "graph_collection_paths_repair",
            MigrationStep::Rust(repair_graph_collection_paths),
        ),
        (
            135,
            "run_provenance_columns",
            MigrationStep::Rust(add_run_provenance_columns),
        ),
        (
            136,
            "addon_packages_native_source",
            MigrationStep::Sql(ADDON_PACKAGES_NATIVE_SOURCE),
        ),
        (
            137,
            "benchmark_studio_instance_db",
            MigrationStep::Sql(BENCHMARK_STUDIO_INSTANCE_DB),
        ),
        (
            138,
            "code_studio_content_tables_to_instance_db",
            MigrationStep::Sql(CODE_STUDIO_CONTENT_TABLES_TO_INSTANCE_DB),
        ),
        (
            139,
            "flow_executions_result_metadata_column",
            MigrationStep::Rust(add_flow_executions_result_metadata_column),
        ),
        (
            140,
            "trusted_nodes_environment_column",
            MigrationStep::Rust(add_trusted_nodes_environment_column),
        ),
        (141, "bus_topics", MigrationStep::Sql(BUS_TOPICS)),
        (
            142,
            "bus_partition_assignments",
            MigrationStep::Sql(BUS_PARTITION_ASSIGNMENTS),
        ),
        (
            143,
            "bus_field_policies",
            MigrationStep::Sql(BUS_FIELD_POLICIES),
        ),
        (
            144,
            "bus_schema_registry",
            MigrationStep::Rust(bus_schema_registry_create_tables_and_normalize_legacy_validation),
        ),
        (
            145,
            "bus_rbac_permissions_until_instance_matrix_retired",
            MigrationStep::Rust(retired_migration),
        ),
        (
            146,
            "bus_groups_until_instance_db_retired",
            MigrationStep::Rust(retired_migration),
        ),
        (
            147,
            "coding_agent_account_access",
            MigrationStep::Sql(CODING_AGENT_ACCOUNT_ACCESS),
        ),
        (
            148,
            "code_studio_process_and_local",
            MigrationStep::RustSelfManaged(code_studio_process_and_local),
        ),
        (149,"coding_agent_account_moves",MigrationStep::Sql(CODING_AGENT_ACCOUNT_MOVES)),
        // Renumbered 139-142 -> 150-153 when this branch merged into main.
        // Those four numbers were taken there first, and a migration number
        // that has run outside its author's machine is immutable; these never
        // left this branch.
        (
            150,
            "tentavm_registry",
            MigrationStep::Sql(TENTAVM_REGISTRY),
        ),
        (
            151,
            "sync_nodes_operator",
            MigrationStep::Sql(SYNC_NODES_OPERATOR),
        ),
        (
            152,
            "tentavm_host_capacity",
            MigrationStep::Sql(TENTAVM_HOST_CAPACITY),
        ),
        (
            153,
            "tentavm_access_requests",
            MigrationStep::Sql(TENTAVM_ACCESS_REQUESTS),
        ),
        (154, "bus_org_quotas", MigrationStep::Sql(BUS_ORG_QUOTAS)),
        (
            155,
            "single_code_harness_flow",
            MigrationStep::Rust(keep_only_the_pinned_code_harness),
        ),
        (
            156,
            "provider_accounts",
            MigrationStep::Sql(PROVIDER_ACCOUNTS),
        ),
        (
            157,
            "operators_from_direct_pairing",
            MigrationStep::Sql(OPERATORS_FROM_DIRECT_PAIRING),
        ),
        (
            LEDGER_SECRET_PURGE_VERSION,
            "purge_shared_secrets_from_sync_journal",
            MigrationStep::Rust(purge_shared_secrets_from_sync_journal),
        ),
        (
            159,
            "provider_account_credential_revocation",
            MigrationStep::Sql(PROVIDER_ACCOUNT_CREDENTIAL_REVOCATION),
        ),
        (
            160,
            "adopt_coding_agent_accounts",
            MigrationStep::Sql(ADOPT_CODING_AGENT_ACCOUNTS),
        ),
        (
            161,
            "provider_account_session_binding_and_limit",
            MigrationStep::Sql(PROVIDER_ACCOUNT_SESSION_BINDING_AND_LIMIT),
        ),
        (
            162,
            "model_metrics_rollup_account_id",
            MigrationStep::Rust(model_metrics_rollup_add_account_id),
        ),
        (
            163,
            "drop_coding_agent_account_moves",
            MigrationStep::Sql(DROP_CODING_AGENT_ACCOUNT_MOVES),
        ),
        (
            164,
            "provider_account_home_lost",
            MigrationStep::Sql(PROVIDER_ACCOUNT_HOME_LOST),
        ),
        (
            165,
            "drop_coding_agent_account_grants",
            MigrationStep::Sql(DROP_CODING_AGENT_ACCOUNT_GRANTS),
        ),
        (
            166,
            "drop_coding_agent_legacy_service_path",
            MigrationStep::Sql(DROP_CODING_AGENT_LEGACY_SERVICE_PATH),
        ),
        (
            167,
            "bus_field_policy_subject_kind_and_compact_cleanup",
            MigrationStep::Sql(BUS_FIELD_POLICY_SUBJECT_KIND_AND_COMPACT_CLEANUP),
        ),
        (
            168,
            "topic_acl_actions_and_groups",
            MigrationStep::Sql(TOPIC_ACL_ACTIONS_AND_GROUPS),
        ),
        (169, "shared_maps", MigrationStep::Sql(SHARED_MAPS)),
        (
            170,
            "shared_maps_permissions",
            MigrationStep::Rust(roles_add_map_permissions),
        ),
        (
            171,
            "code_workspaces_release_deleted_slugs",
            MigrationStep::Sql(CODE_WORKSPACES_RELEASE_DELETED_SLUGS),
        ),
        (
            172,
            "bus_topic_incarnations",
            MigrationStep::Sql(BUS_TOPIC_INCARNATIONS),
        ),
        (
            173,
            "bus_orphan_assignments",
            MigrationStep::Rust(bus_delete_orphan_assignments),
        ),
        (
            174,
            "bus_topic_tombstones",
            MigrationStep::Sql(BUS_TOPIC_TOMBSTONES),
        ),
        (
            175,
            "bus_assignment_epoch_slots",
            MigrationStep::Sql(BUS_ASSIGNMENT_EPOCH_SLOTS),
        ),
        (
            176,
            "bus_topic_description_and_schema_version_deprecation",
            MigrationStep::Sql(BUS_TOPIC_DESCRIPTION_AND_SCHEMA_VERSION_DEPRECATION),
        ),
        (
            177,
            "topic_acl_addon_subjects",
            MigrationStep::Sql(TOPIC_ACL_ADDON_SUBJECTS),
        ),
        (
            178,
            "cameras_depth_camera_offset",
            MigrationStep::Rust(cameras_add_depth_offset_columns),
        ),
        (
            179,
            "bus_schema_registry_widen_types",
            MigrationStep::RustSelfManaged(bus_schema_registry_widen_types),
        ),
        (180, "org_structure", MigrationStep::Sql(ORG_STRUCTURE)),
        (181, "org_deputies_absences", MigrationStep::Sql(ORG_DEPUTIES_ABSENCES)),
        (182, "org_handovers", MigrationStep::Sql(ORG_HANDOVERS)),
        (183, "bpmn_processes", MigrationStep::Sql(BPMN_PROCESSES)),
        (184, "bpmn_timers", MigrationStep::Sql(BPMN_TIMERS)),
        (
            185,
            "bpmn_boundary_timers",
            MigrationStep::RustSelfManaged(bpmn_boundary_timers),
        ),
        (
            186,
            "bpmn_messages_and_event_races",
            MigrationStep::Sql(BPMN_MESSAGES_AND_EVENT_RACES),
        ),
        (
            187,
            "bpmn_scopes",
            MigrationStep::RustSelfManaged(bpmn_scopes),
        ),
        (
            188,
            "bpmn_calls_and_terminal_errors",
            MigrationStep::RustSelfManaged(bpmn_calls_and_terminal_errors),
        ),
        (
            189,
            "bpmn_gateway_receipts",
            MigrationStep::Rust(bpmn_gateway_receipts),
        ),
        (
            190,
            "bpmn_boundary_escalation_subscriptions",
            MigrationStep::RustSelfManaged(bpmn_boundary_escalation_subscriptions),
        ),
        (
            191,
            "process_activity_repetition",
            MigrationStep::Rust(process_activity_repetition),
        ),
        (
            192,
            "bpmn_manual_task_acknowledgments",
            MigrationStep::RustSelfManaged(bpmn_manual_task_acknowledgments),
        ),
        (
            193,
            "bpmn_send_receive_task_subscriptions",
            MigrationStep::RustSelfManaged(bpmn_send_receive_task_subscriptions),
        ),
        (
            194,
            "bpmn_signal_fanout",
            MigrationStep::RustSelfManaged(bpmn_signal_fanout),
        ),
        (
            195,
            "bpmn_event_gateway_wait_subscriptions",
            MigrationStep::RustSelfManaged(bpmn_event_gateway_wait_subscriptions),
        ),
        (
            196,
            "bpmn_repetition_accepted_source_instance",
            MigrationStep::Rust(bpmn_repetition_accepted_source_instance),
        ),
        (
            197,
            "bpmn_selected_body_pins",
            MigrationStep::RustSelfManaged(bpmn_selected_body_pins),
        ),
        (
            198,
            "bpmn_service_invocations",
            MigrationStep::Rust(bpmn_service_invocations),
        ),
        (
            199,
            "bpmn_activity_io_witnesses",
            MigrationStep::Rust(bpmn_activity_io_witnesses),
        ),
        (
            200,
            "org_absences_drop_reason",
            MigrationStep::Rust(org_absences_drop_reason),
        ),
        (
            201,
            "bpmn_service_invocation_implementation_kind",
            MigrationStep::Rust(bpmn_service_invocation_implementation_kind),
        ),
        (
            202,
            "bpmn_deferred_jobs_and_result_recovery",
            MigrationStep::Rust(bpmn_deferred_jobs_and_result_recovery),
        ),
        (
            203,
            "bpmn_agent_completions_and_invocation_kinds",
            MigrationStep::RustSelfManaged(bpmn_agent_completions_and_invocation_kinds),
        ),
        (
            204,
            "bpmn_verification_completions",
            MigrationStep::Rust(bpmn_verification_completions),
        ),
        (
            205,
            "bpmn_service_invocation_critic_verified",
            MigrationStep::Rust(bpmn_service_invocation_critic_verified),
        ),
        (
            206,
            "bus_field_policy_mask_hash",
            MigrationStep::Sql(BUS_FIELD_POLICY_MASK_HASH),
        ),
        (
            207,
            "bpmn_monitor_permission",
            MigrationStep::Rust(roles_add_process_monitor_permission),
        ),
        (
            208,
            "bpmn_incident_notices",
            MigrationStep::Sql(BPMN_INCIDENT_NOTICES),
        ),
        (
            209,
            "bpmn_activity_io_generations",
            MigrationStep::Sql(BPMN_ACTIVITY_IO_GENERATIONS),
        ),
        (
            210,
            "bpmn_incident_retry_attempts",
            MigrationStep::Sql(BPMN_INCIDENT_RETRY_ATTEMPTS),
        ),
        (
            211,
            "service_sla_policies",
            MigrationStep::Sql(SERVICE_SLA_POLICIES),
        ),
        (
            212,
            "sla_breaches_and_samples",
            MigrationStep::Sql(SLA_BREACHES_AND_SAMPLES),
        ),
        (
            213,
            "sla_manage_permission",
            MigrationStep::Rust(roles_add_sla_manage_permission),
        ),
        (
            214,
            "sla_breaches_call_counts",
            MigrationStep::Sql(SLA_BREACHES_CALL_COUNTS),
        ),
        (
            215,
            "agent_run_unpinned_temperature",
            MigrationStep::Rust(unpin_agent_run_temperature),
        ),
        (216, "bus_bridges", MigrationStep::Sql(BUS_BRIDGES)),
        (
            217,
            "retire_rag_query_flow",
            MigrationStep::Rust(retire_rag_query_flow),
        ),
        (
            218,
            "knowledge_tool_names",
            MigrationStep::Rust(rename_knowledge_tools),
        ),
        (
            219,
            "drop_project_cozo_graph",
            MigrationStep::RustSelfManaged(drop_project_cozo_graph),
        ),
        (
            220,
            "drop_graph_collections",
            MigrationStep::RustSelfManaged(drop_graph_collections),
        ),
        (
            221,
            "tentagraf_saved_rag_flows",
            MigrationStep::Rust(rewire_saved_rag_flows),
        ),
        (
            222,
            "bus_bridges_message_log_kind",
            MigrationStep::Sql(BUS_BRIDGES_MESSAGE_LOG_KIND),
        ),
        (223, "s3_storage", MigrationStep::Sql(S3_STORAGE)),
        (
            224,
            "s3_bucket_compliance_archive",
            MigrationStep::Sql(S3_BUCKET_COMPLIANCE_ARCHIVE),
        ),
        (225, "s3_instance_keys", MigrationStep::Sql(S3_INSTANCE_KEYS)),
        (
            226,
            "addon_migrations_applied_per_org",
            MigrationStep::Sql(ADDON_MIGRATIONS_APPLIED_PER_ORG),
        ),
        (
            227,
            "addon_state_per_org",
            MigrationStep::Sql(ADDON_STATE_PER_ORG),
        ),
        (
            228,
            "addon_service_orgs",
            MigrationStep::Sql(ADDON_SERVICE_ORGS),
        ),
        (
            229,
            "bundled_addon_names",
            MigrationStep::Rust(restore_bundled_names),
        ),
        (
            230,
            "speech_text_rules",
            MigrationStep::Sql(SPEECH_TEXT_RULES),
        ),
        (
            231,
            "speech_text_rules_sync",
            MigrationStep::Rust(speech_text_rules_sync),
        ),
        (
            232,
            "s3_removed_instances_and_host_announcements",
            MigrationStep::Sql(S3_REMOVED_INSTANCES_AND_HOST_ANNOUNCEMENTS),
        ),
        (233, "document_generation", MigrationStep::Sql(DOCUMENT_GENERATION)),
        (234, "addon_idempotency", MigrationStep::Sql(ADDON_IDEMPOTENCY)),
        (
            235,
            "addon_reply_erasure",
            MigrationStep::Sql(ADDON_REPLY_ERASURE),
        ),
        (
            236,
            "org_membership_backfill",
            MigrationStep::Sql(ORG_MEMBERSHIP_BACKFILL),
        ),
        (
            237,
            "legal_documents_author_as_text",
            MigrationStep::RustSelfManaged(legal_documents_author_as_text),
        ),
        (
            238,
            "bus_topic_ack_guarantee",
            MigrationStep::Sql(BUS_TOPIC_ACK_GUARANTEE),
        ),
        (239, "erasure_jobs", MigrationStep::Sql(ERASURE_JOBS)),
        (240, "s3_cluster", MigrationStep::Rust(s3_cluster)),
        (
            241,
            "private_document_access",
            MigrationStep::Sql(
                "ALTER TABLE agent_runs ADD COLUMN document_access TEXT;
                 ALTER TABLE conversation_messages ADD COLUMN document_access TEXT;",
            ),
        ),
        (
            242,
            "knowledge_extraction_usage",
            MigrationStep::Sql(
                "CREATE TABLE knowledge_extraction_usage (
                    org_id TEXT NOT NULL, owner TEXT NOT NULL, day INTEGER NOT NULL,
                    calls INTEGER NOT NULL CHECK(calls>0), PRIMARY KEY(org_id,owner)
                 ) WITHOUT ROWID;",
            ),
        ),
        (243, "assistant_and_minutes", MigrationStep::Rust(assistant_and_minutes)),
        (
            244,
            "meeting_note_exports",
            MigrationStep::Sql(
                "CREATE TABLE meeting_note_exports (
                    session_id INTEGER PRIMARY KEY REFERENCES meeting_sessions(id) ON DELETE CASCADE,
                    org_id TEXT NOT NULL, note_id TEXT NOT NULL UNIQUE, addon_id TEXT,
                    attempts INTEGER NOT NULL DEFAULT 0, next_attempt INTEGER NOT NULL DEFAULT 0,
                    published_at TEXT
                 );
                 CREATE TABLE meeting_note_attendees (
                    session_id INTEGER NOT NULL REFERENCES meeting_note_exports(session_id) ON DELETE CASCADE,
                    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
                    email TEXT NOT NULL, PRIMARY KEY(session_id,user_id)
                 );",
            ),
        ),
        (245, "data_governance", MigrationStep::Rust(data_governance)),
        (
            246,
            "member_compliance_access",
            MigrationStep::Sql(
                "ALTER TABLE org_memberships ADD COLUMN compliance_permissions_json TEXT
                 CHECK(json_valid(compliance_permissions_json)
                   AND json_type(compliance_permissions_json)='array');",
            ),
        ),
        (247, "conversation_owners", MigrationStep::Sql(CONVERSATION_OWNERS)),
        (
            248,
            // An attempt from before keeps no performer: nothing stored says who made it.
            "model_call_performers",
            MigrationStep::Sql(
                "ALTER TABLE ml_job_attempts ADD COLUMN performer_kind TEXT;
                 ALTER TABLE ml_job_attempts ADD COLUMN performer_id TEXT;
                 ALTER TABLE ml_job_attempts ADD COLUMN performer_name TEXT
                 CHECK((performer_kind IS NULL)=(performer_id IS NULL)
                   AND (performer_id IS NULL)=(performer_name IS NULL));",
            ),
        ),
        (249, "conversation_turns", MigrationStep::Sql(CONVERSATION_TURNS)),
        (
            250,
            "agent_result_sources",
            MigrationStep::Rust(super::agent_result_sources::settle_results_from_before),
        ),
        (251, "org_structure_editor", MigrationStep::Rust(org_structure_editor)),
        (252, "bpmn_task_people", MigrationStep::Sql(BPMN_TASK_PEOPLE)),
        (253, "app_form_records", MigrationStep::Sql(APP_FORM_RECORDS)),
        (
            254,
            "relay_from_config_file",
            MigrationStep::Sql(RELAY_FROM_CONFIG_FILE),
        ),
        (
            255,
            "drop_unused_tls_settings",
            // The console stored a certificate and its key here, and nothing
            // served them. `api::tls_store` keeps them in files now. A deleted
            // row stays readable in the file, so the key is written over first.
            MigrationStep::Sql(
                "UPDATE settings SET value = printf('%*s', length(value), '') WHERE key = 'tls_key_pem';
                 DELETE FROM settings WHERE key IN ('tls_cert_pem', 'tls_key_pem');",
            ),
        ),
        (
            256,
            "previous_access",
            MigrationStep::Rust(super::repository::previous_access::keep),
        ),
        (
            257,
            "audit_log_logins",
            // `signed_in_from` is asked at every login while somebody tries
            // passwords, so it may not read the whole log of an account.
            MigrationStep::Sql(
                "CREATE INDEX idx_audit_log_logins ON audit_log(user_id, ip_address, timestamp) \
                 WHERE action IN ('user.login', 'sso.login');",
            ),
        ),
        (
            258,
            "ready_roles",
            MigrationStep::Rust(super::repository::ready_roles::create),
        ),
        (259, "external_services", MigrationStep::Sql(EXTERNAL_SERVICES)),
        (260, "external_service_releases", MigrationStep::Sql(EXTERNAL_SERVICE_RELEASES)),
        (261, "scheduled_jobs_node", MigrationStep::Sql(SCHEDULED_JOBS_NODE)),
        (
            262,
            "login_sessions",
            MigrationStep::Rust(crate::auth::sessions::create),
        ),
        (263, "prompt_library", MigrationStep::Sql(PROMPT_LIBRARY)),
        (264, "model_history", MigrationStep::Sql(MODEL_HISTORY)),
        (
            265,
            "bridge_secret_place",
            MigrationStep::Rust(crate::bus::bridge::store::keep_secret_places),
        ),
        (
            266,
            "external_service_files",
            MigrationStep::Sql(EXTERNAL_SERVICE_FILES),
        ),
        (
            267,
            "tables_collections",
            MigrationStep::Sql(super::repository::tables_collections::CREATE),
        ),
        (
            268,
            "bus_bridges_mllp_kind",
            MigrationStep::Sql(BUS_BRIDGES_MLLP_KIND),
        ),
        (
            269,
            "system_alerts",
            MigrationStep::Sql(crate::services::alerts::store::TABLES),
        ),
        (
            270,
            "mail_outbox",
            MigrationStep::Sql(crate::services::mail::outbox::TABLE),
        ),
        (
            271,
            "audit_data_switch",
            MigrationStep::Rust(crate::audit::data::create),
        ),
        (
            272,
            "data_watch_runs_and_files_of_letters",
            MigrationStep::Rust(|conn| {
                conn.execute_batch(crate::services::data_watch::store::TABLE)?;
                Ok(conn.execute_batch(crate::services::mail::outbox::FILES)?)
            }),
        ),
        (
            SOAP_LOGINS_MIGRATION,
            "soap_logins",
            MigrationStep::Sql(super::repository::soap_logins::CREATE),
        ),
    ]
}

/// The logins of SOAP services. A working number: the final one is given when
/// the work is joined, so nothing else names it.
pub(crate) const SOAP_LOGINS_MIGRATION: i64 = 273;

// external_services - foreign HTTP systems an administrator let the flows call. The configuration
// is one JSON document (`tentaflow_protocol::ExternalServiceForm`), so another kind of service, login
// or a client certificate needs no new column. The secrets stand apart, by name: they never travel
// with the row, so each says the place it is sent to and is used for no other.
//
// `external_waits` holds the calls that started a job in such a system and wait for its result,
// so the wait of a process step outlives a restart. The callback token is stored only as a hash.
const EXTERNAL_SERVICES: &str = r#"
CREATE TABLE external_services (
    service_id    TEXT PRIMARY KEY,
    org_id        TEXT NOT NULL,
    kind          TEXT NOT NULL,
    config_json   TEXT NOT NULL,
    created_by    TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_external_services_org ON external_services(org_id);

CREATE TABLE external_service_secrets (
    service_id      TEXT NOT NULL,
    name            TEXT NOT NULL,
    place           TEXT NOT NULL,
    encrypted_value TEXT,
    hlc_wall_ms     INTEGER NOT NULL,
    hlc_logical     INTEGER NOT NULL,
    hlc_node        TEXT NOT NULL,
    updated_by      TEXT,
    PRIMARY KEY (service_id, name)
);

CREATE TABLE external_waits (
    invocation_id       TEXT PRIMARY KEY,
    job_id              TEXT NOT NULL,
    attempt             INTEGER NOT NULL,
    org_id              TEXT NOT NULL,
    service_id          TEXT NOT NULL,
    kind                TEXT NOT NULL CHECK (kind IN ('poll', 'callback')),
    state               TEXT NOT NULL CHECK (state IN ('starting', 'waiting', 'answered', 'done')),
    plan_json           TEXT NOT NULL,
    answer_json         TEXT,
    callback_token_hash TEXT UNIQUE,
    checks              INTEGER NOT NULL DEFAULT 0,
    next_check_at_ms    INTEGER NOT NULL,
    deadline_at_ms      INTEGER NOT NULL,
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL
);
CREATE INDEX idx_external_waits_job ON external_waits(job_id);
CREATE INDEX idx_external_waits_due ON external_waits(next_check_at_ms) WHERE state IN ('waiting', 'answered');
"#;

// scheduled_jobs_node - every server shows a schedule, the one in `node_id` starts it.
//
// A daily schedule used to be planned in UTC, whatever its zone said, so a start that is still
// ahead is planned again. A one-time schedule that has started is now switched off by its start;
// one left on would look like a schedule that still waits for it.
const SCHEDULED_JOBS_NODE: &str = r#"
ALTER TABLE scheduled_jobs ADD COLUMN node_id TEXT;
UPDATE scheduled_jobs SET next_run_at = NULL
    WHERE schedule_kind = 'cron' AND next_run_at > strftime('%Y-%m-%dT%H:%M:%S', 'now');
UPDATE scheduled_jobs SET enabled = 0 WHERE schedule_kind = 'once' AND next_run_at IS NULL;
"#;

// external_service_files - the WSDL and XSD files a SOAP service is called by, packed into one text
// (`external_services::soap::pack`). They may be megabytes, so they stand apart from the row that
// every call and the list read, and are read only when the service is described.
const EXTERNAL_SERVICE_FILES: &str = r#"
CREATE TABLE external_service_files (
    service_id TEXT PRIMARY KEY REFERENCES external_services(service_id) ON DELETE CASCADE,
    files      TEXT NOT NULL
);
"#;

// external_service_releases - the policy may name an external service as a destination of
// anonymized content. SQLite cannot widen a CHECK in place, so the table is written anew with
// the same columns and rows; nothing refers to it.
const EXTERNAL_SERVICE_RELEASES: &str = r#"
CREATE TABLE compliance_releases_wider (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    destination TEXT NOT NULL CHECK(destination IN ('bus','training','external_service')),
    scope TEXT NOT NULL,
    target TEXT NOT NULL,
    profile TEXT NOT NULL CHECK(json_valid(profile)),
    revision INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(org_id,destination,scope,target)
);
INSERT INTO compliance_releases_wider (org_id,destination,scope,target,profile,revision,actor_id,updated_at)
    SELECT org_id,destination,scope,target,profile,revision,actor_id,updated_at FROM compliance_releases;
DROP TABLE compliance_releases;
ALTER TABLE compliance_releases_wider RENAME TO compliance_releases;
"#;

// model_history - what happened to every model. Rows are only added. `org_id` is empty for a model
// that serves the whole server, and `node_id` where a row does not say which server it was; the
// account and the model of an event may be gone, so none of these is a reference.
const MODEL_HISTORY: &str = r#"
CREATE TABLE model_events (
    event_id TEXT PRIMARY KEY NOT NULL,
    node_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    model_name TEXT NOT NULL,
    origin TEXT NOT NULL,
    version_id TEXT NOT NULL,
    stage TEXT NOT NULL,
    place TEXT NOT NULL,
    at TEXT NOT NULL,
    actor_id TEXT,
    details TEXT NOT NULL CHECK(json_valid(details))
);
CREATE INDEX idx_model_events_model ON model_events(model_id, version_id);
CREATE INDEX idx_model_events_version ON model_events(version_id);
CREATE INDEX idx_model_events_place ON model_events(place) WHERE place <> '';
"#;

// prompt_library - a prompt gets an id every server knows it by and a history. The
// texts TentaFlow ships are not carried over: the seed that follows the migrations
// writes them with their first version. `is_system` marks a text nobody edited.
const PROMPT_LIBRARY: &str = r#"
ALTER TABLE prompts RENAME TO prompts_before;
CREATE TABLE prompts (
    id TEXT PRIMARY KEY NOT NULL,
    prompt_id TEXT NOT NULL,
    language TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    content TEXT NOT NULL,
    version INTEGER NOT NULL,
    version_id TEXT NOT NULL,
    is_system INTEGER NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by TEXT,
    UNIQUE(prompt_id, language)
);
CREATE TABLE prompt_versions (
    id TEXT PRIMARY KEY NOT NULL,
    prompt_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    content TEXT NOT NULL,
    note TEXT NOT NULL,
    restored_from TEXT,
    created_at TEXT NOT NULL,
    created_by TEXT,
    node_id TEXT
);
CREATE INDEX idx_prompt_versions_prompt ON prompt_versions(prompt_id, version);
INSERT INTO prompts
SELECT prompt_id || ':' || language, prompt_id, language, name, COALESCE(description, ''), content,
       COALESCE(version, 1), prompt_id || ':' || language || ':before', 0, updated_at, NULL
FROM prompts_before WHERE is_system = 0;
INSERT INTO prompt_versions
SELECT version_id, id, version, name, description, content, '', NULL, updated_at, NULL, NULL
FROM prompts;
DROP TABLE prompts_before;
"#;

// relay_from_config_file - the base schema used to write the public relay into every new database,
// where it won over config.toml. A value the schema wrote cannot be told from the
// same one saved in the console, and an empty one meant the default there, so both
// are set aside: `net::iroh::relay` uses them only while the file has no relay.
const RELAY_FROM_CONFIG_FILE: &str = r#"
INSERT OR IGNORE INTO settings(key, value)
SELECT 'mesh.iroh_relay_url_inherited', 'https://relay.nextapp.pl' FROM settings
WHERE key = 'mesh.iroh_relay_url' AND rtrim(trim(value), '/') IN ('', 'https://relay.nextapp.pl');
DELETE FROM settings
WHERE key = 'mesh.iroh_relay_url' AND rtrim(trim(value), '/') IN ('', 'https://relay.nextapp.pl');
"#;

/// v253 - records of the forms addons declare (`processes/app_forms`). A case is
/// node-local, and so is the record it steers: nothing here replicates.
/// `instance_id` has no foreign key, because the record names its case in the
/// transaction that creates it, before the case is written.
/// `app_form_outbox` marks a record whose newest state the addon has not heard
/// of; one mark per record, so a slow addon gets the latest state once.
const APP_FORM_RECORDS: &str = r#"
CREATE TABLE app_form_bindings (
    org_id TEXT NOT NULL,
    addon_id TEXT NOT NULL,
    form_id TEXT NOT NULL,
    definition_id TEXT NOT NULL REFERENCES bpmn_definitions(definition_id) ON DELETE CASCADE,
    bound_by TEXT NOT NULL,
    bound_at_ms INTEGER NOT NULL,
    PRIMARY KEY(org_id, addon_id, form_id)
);
CREATE INDEX idx_app_form_bindings_definition ON app_form_bindings(definition_id);
CREATE TABLE app_form_records (
    record_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    addon_id TEXT NOT NULL,
    form_id TEXT NOT NULL,
    external_key TEXT,
    author_user_id TEXT NOT NULL,
    title TEXT NOT NULL,
    subtitle TEXT NOT NULL,
    values_json TEXT NOT NULL CHECK(json_valid(values_json)),
    stage TEXT,
    status TEXT NOT NULL CHECK(status IN ('plain','ready','running','halted','completed','cancelled')),
    instance_id TEXT UNIQUE,
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_app_form_records_form ON app_form_records(org_id, addon_id, form_id, updated_at_ms DESC);
CREATE UNIQUE INDEX uq_app_form_records_key ON app_form_records(org_id, addon_id, form_id, external_key)
    WHERE external_key IS NOT NULL;
CREATE TABLE app_form_comments (
    comment_id TEXT PRIMARY KEY,
    record_id TEXT NOT NULL REFERENCES app_form_records(record_id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    text TEXT NOT NULL
);
CREATE INDEX idx_app_form_comments_record ON app_form_comments(record_id, at_ms);
CREATE TABLE app_form_log (
    record_id TEXT NOT NULL REFERENCES app_form_records(record_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    code TEXT NOT NULL,
    user_id TEXT,
    data_json TEXT NOT NULL,
    PRIMARY KEY(record_id, seq)
);
CREATE TABLE app_form_files (
    file_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    uploaded_by TEXT NOT NULL,
    case_id TEXT,
    name TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    sha256 TEXT NOT NULL CHECK(length(sha256) = 64),
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_app_form_files_case ON app_form_files(case_id);
CREATE INDEX idx_app_form_files_loose ON app_form_files(created_at_ms) WHERE case_id IS NULL;
CREATE INDEX idx_app_form_files_sha ON app_form_files(sha256);
CREATE TABLE app_form_outbox (
    record_id TEXT PRIMARY KEY REFERENCES app_form_records(record_id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_app_form_outbox_due ON app_form_outbox(next_at_ms);
"#;

/// v252 - the people of a BPMN task, beside the engine's own row: who may do
/// it, what each of them answered, its deadlines, its history and the notices
/// about it. A task without a `bpmn_task_work` row runs on the engine's
/// assignee alone, so every task opened before this version stays as it was.
/// `bpmn_versions.note` is the author's sentence about what a version changed.
///
/// The trigger closes the layer with the task whichever path closes it: an
/// answer, a cancelled or failed case, a boundary event. A migration that
/// rebuilds `bpmn_user_tasks` drops it with the table and must recreate it.
const BPMN_TASK_PEOPLE: &str = r#"
CREATE TABLE bpmn_task_work (
    user_task_id TEXT PRIMARY KEY REFERENCES bpmn_user_tasks(user_task_id) ON DELETE CASCADE,
    org_id TEXT NOT NULL,
    places INTEGER NOT NULL CHECK(places > 0),
    due_at_ms INTEGER,
    remind_at_ms INTEGER,
    escalate_at_ms INTEGER,
    reminded_at_ms INTEGER,
    escalated_at_ms INTEGER,
    retry_at_ms INTEGER NOT NULL DEFAULT 0,
    closed_at_ms INTEGER
);
CREATE INDEX idx_bpmn_task_work_remind ON bpmn_task_work(remind_at_ms)
    WHERE closed_at_ms IS NULL AND reminded_at_ms IS NULL AND remind_at_ms IS NOT NULL;
CREATE INDEX idx_bpmn_task_work_escalate ON bpmn_task_work(escalate_at_ms)
    WHERE closed_at_ms IS NULL AND escalated_at_ms IS NULL AND escalate_at_ms IS NOT NULL;
CREATE TABLE bpmn_task_people (
    user_task_id TEXT NOT NULL REFERENCES bpmn_task_work(user_task_id) ON DELETE CASCADE,
    place INTEGER NOT NULL CHECK(place >= 0),
    role TEXT NOT NULL CHECK(role IN ('performer', 'candidate', 'chooser')),
    user_id TEXT NOT NULL,
    ord INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('offered', 'working', 'done', 'released')),
    covering_user_id TEXT,
    escalated INTEGER NOT NULL DEFAULT 0 CHECK(escalated IN (0, 1)),
    assigned INTEGER NOT NULL DEFAULT 0 CHECK(assigned IN (0, 1)),
    answer_json TEXT,
    answered_at_ms INTEGER,
    PRIMARY KEY(user_task_id, place, role, user_id)
);
CREATE INDEX idx_bpmn_task_people_user ON bpmn_task_people(user_id, state);
CREATE TABLE bpmn_task_log (
    user_task_id TEXT NOT NULL REFERENCES bpmn_task_work(user_task_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    at_ms INTEGER NOT NULL,
    code TEXT NOT NULL,
    user_id TEXT,
    data_json TEXT NOT NULL,
    PRIMARY KEY(user_task_id, seq)
);
CREATE TABLE bpmn_task_notices (
    notice_id INTEGER PRIMARY KEY,
    user_task_id TEXT NOT NULL REFERENCES bpmn_task_work(user_task_id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    code TEXT NOT NULL,
    queued_at_ms INTEGER NOT NULL,
    notified_at_ms INTEGER,
    suppressed INTEGER NOT NULL DEFAULT 0 CHECK(suppressed IN (0, 1))
);
CREATE INDEX idx_bpmn_task_notices_pending
    ON bpmn_task_notices(user_id, queued_at_ms) WHERE notified_at_ms IS NULL;
CREATE INDEX idx_bpmn_task_notices_task ON bpmn_task_notices(user_task_id);
ALTER TABLE bpmn_versions ADD COLUMN note TEXT NOT NULL DEFAULT '';
CREATE TRIGGER bpmn_user_tasks_close_people
AFTER UPDATE OF status ON bpmn_user_tasks
WHEN OLD.status = 'open' AND NEW.status <> 'open'
BEGIN
    UPDATE bpmn_task_people SET state = 'released'
    WHERE user_task_id = NEW.user_task_id AND state IN ('offered', 'working');
    UPDATE bpmn_task_notices SET notified_at_ms = NEW.updated_at_ms, suppressed = 1
    WHERE user_task_id = NEW.user_task_id AND notified_at_ms IS NULL;
    INSERT INTO bpmn_task_log(user_task_id, seq, at_ms, code, data_json)
    SELECT w.user_task_id,
        (SELECT COALESCE(MAX(l.seq), 0) + 1 FROM bpmn_task_log l WHERE l.user_task_id = w.user_task_id),
        NEW.updated_at_ms, 'cancelled', '{}'
    FROM bpmn_task_work w
    WHERE w.user_task_id = NEW.user_task_id AND NEW.status = 'cancelled';
    UPDATE bpmn_task_work SET closed_at_ms = NEW.updated_at_ms
    WHERE user_task_id = NEW.user_task_id AND closed_at_ms IS NULL;
END;
"#;

// v251 - what the structure editor needs. `sort_order` is nullable: a row from a
// peer's ledger written before this version carries none and sorts last by name.
// `org_structure_drafts` is the one table of the structure that does not
// replicate: it is what an administrator is typing on this node, not a fact.
fn org_structure_editor(conn: &Connection) -> Result<()> {
    for (table, column, definition) in [
        ("org_units", "short_name", "TEXT"),
        ("org_units", "sort_order", "INTEGER"),
        ("org_positions", "sort_order", "INTEGER"),
        ("org_unit_types", "sort_order", "INTEGER"),
        ("org_change_sets", "note", "TEXT"),
        ("org_change_sets", "reject_reason", "TEXT"),
        ("org_handovers", "undo", "TEXT"),
        ("org_handovers", "cancelled_at_ms", "INTEGER"),
    ] {
        if !column_exists(conn, table, column)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition};"))?;
        }
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS org_person_photos (
            id                 TEXT PRIMARY KEY,
            org_id             TEXT NOT NULL,
            user_id            TEXT,
            external_person_id TEXT,
            image              TEXT NOT NULL,
            rev                TEXT NOT NULL,
            updated_by         TEXT,
            CHECK ((user_id IS NULL) <> (external_person_id IS NULL))
         );
         CREATE INDEX IF NOT EXISTS org_person_photos_org ON org_person_photos(org_id);
         CREATE TABLE IF NOT EXISTS org_structure_drafts (
            org_id        TEXT NOT NULL,
            user_id       TEXT NOT NULL,
            payload       TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            PRIMARY KEY (org_id, user_id)
         );",
    )?;
    Ok(())
}

// v249 - one execution of a question asked in the chat, written before the run
// starts, because a run that fails or is stopped leaves no message. It is kept
// no longer than the Events log keeps its run. `turn_id` is the name the browser
// gave the execution, so the browser can ask what became of it even when no
// reply ever reached it; it means something only inside its conversation.
// `question_id` is the first run of the question, and the digest tells whether
// the text and the files of a repeat are the same. `outcome` is NULL until the
// answer was given whole (`answered`), or was not kept because its author lost
// the right to a document it was made from (`withheld`).
//
// `turn_id` and `question_id` of a message say which execution wrote it, and
// `superseded_by` names the repeat whose answer replaced it. A message from
// before has none of them: nothing stored says which run it came from. A
// delegated result names the run that was given it, so that it is not lost with
// an execution that never answered.
const CONVERSATION_TURNS: &str = "
CREATE TABLE conversation_turns (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL UNIQUE,
    turn_id TEXT NOT NULL,
    question_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    owner TEXT NOT NULL,
    session_id TEXT NOT NULL,
    digest TEXT,
    outcome TEXT CHECK(outcome IN ('answered', 'withheld')),
    created_ms INTEGER NOT NULL,
    UNIQUE(org_id, owner, session_id, turn_id)
);
ALTER TABLE conversation_messages ADD COLUMN turn_id TEXT;
ALTER TABLE conversation_messages ADD COLUMN question_id TEXT;
ALTER TABLE conversation_messages ADD COLUMN superseded_by TEXT;
ALTER TABLE agent_mailbox ADD COLUMN delivered_run_id TEXT;
ALTER TABLE ml_jobs ADD COLUMN execution_id TEXT;
";

// v247 - a stored message belongs to one account in one organization
// (`ConversationOwner`), and a session id is only a name inside that pair. The
// position is therefore unique per owner, which SQLite changes only with the
// table. A row keeps its id: the project chat addresses it by id.
//
// The rows from before stay without an owner and are not read until
// `settle_known_owners` finds one. It compares registers kept in several
// databases of this node, so no single one of them decides here.
const CONVERSATION_OWNERS: &str = "
CREATE TABLE conversation_messages_247 (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_id TEXT,
    owner TEXT,
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('system','user','assistant','tool')),
    content TEXT,
    reasoning_content TEXT,
    tool_calls TEXT,
    tool_call_id TEXT,
    name TEXT,
    payload_ref TEXT,
    payload_kind TEXT,
    node_id TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    citations_json TEXT,
    document_access TEXT,
    CHECK((org_id IS NULL) = (owner IS NULL)),
    UNIQUE(org_id, owner, session_id, seq)
);
INSERT INTO conversation_messages_247
    (id, session_id, seq, role, content, reasoning_content, tool_calls, tool_call_id, name,
     payload_ref, payload_kind, node_id, created_at, citations_json, document_access)
SELECT id, session_id, seq, role, content, reasoning_content, tool_calls, tool_call_id, name,
       payload_ref, payload_kind, node_id, created_at, citations_json, document_access
FROM conversation_messages;
DROP TABLE conversation_messages;
ALTER TABLE conversation_messages_247 RENAME TO conversation_messages;
CREATE INDEX idx_conv_msgs_unowned ON conversation_messages(session_id) WHERE owner IS NULL;
";

fn data_governance(conn: &Connection) -> Result<()> {
    conn.execute_batch(include_str!("../compliance/governance/schema.sql"))?;
    roles_add_permissions(
        conn,
        &["org_admin", "dpo"],
        crate::compliance::governance::REGISTER_PERMISSIONS,
    )?;
    roles_add_permissions(conn, &["org_admin"], &["compliance.policy.manage"])
}

fn assistant_and_minutes(conn: &Connection) -> Result<()> {
    for (table, column, definition) in [
        ("user_accounts", "preferred_assistant", "TEXT CHECK (preferred_assistant IN ('jarvis','doris'))"),
        ("meeting_sessions", "assistant", "TEXT CHECK (assistant IN ('jarvis','doris'))"),
        ("meeting_summaries", "stage", "TEXT NOT NULL DEFAULT 'minute'"),
        ("meeting_summaries", "decision_sources", "TEXT NOT NULL DEFAULT '[]'"),
        ("meeting_action_items", "source_ms", "INTEGER"),
        ("meeting_action_items", "in_current_notes", "INTEGER NOT NULL DEFAULT 1"),
    ] {
        if !column_exists(conn, table, column)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition};"))?;
        }
    }
    Ok(())
}

// v236 - the last backfill of memberships in the default organization. It used to
// run on every start and gave back what an administrator had removed; since this
// version every path that creates or activates an account gives it its membership,
// so an inactive one waits for that. A removal made since the last start has a
// version and no row, and is left alone. Nothing is captured: every node runs
// this for itself.
const ORG_MEMBERSHIP_BACKFILL: &str = r#"
INSERT OR IGNORE INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by)
SELECT 'org-default', u.id,
       CASE
           WHEN u.is_admin = 1 OR u.role = 'admin' THEN 'role-org-admin'
           WHEN u.role = 'power_user' THEN 'role-org-operator'
           ELSE 'role-org-viewer'
       END,
       strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), 'system'
FROM user_accounts u
WHERE u.is_active = 1 AND NOT EXISTS (
    SELECT 1 FROM core_resource_versions v
    WHERE v.resource_type = 'core.org_membership' AND v.resource_id = 'org-default:' || u.id
);
"#;

const LEGAL_DOCUMENTS_AUTHOR_AS_TEXT: &str = r#"
CREATE TABLE legal_documents_237 (
    id TEXT NOT NULL PRIMARY KEY
        CHECK (length(id) = 36 AND id LIKE '________-____-____-____-____________'),
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE RESTRICT,
    variant TEXT NOT NULL CHECK (variant IN ('short','standard','full')),
    generated_at INTEGER NOT NULL,
    generated_by_user_id TEXT NOT NULL,
    content_hash TEXT NOT NULL
        CHECK (length(content_hash) = 64 AND content_hash GLOB '[0-9a-f]*'),
    pdf_path TEXT NOT NULL,
    signed_url_ref TEXT NULL,
    revoked_at INTEGER NULL
);
INSERT INTO legal_documents_237
    (id, org_id, variant, generated_at, generated_by_user_id, content_hash, pdf_path,
     signed_url_ref, revoked_at)
SELECT id, org_id, variant, generated_at, generated_by_user_id, content_hash, pdf_path,
       signed_url_ref, revoked_at
FROM legal_documents;
"#;

const LEGAL_DOCUMENTS_AUTHOR_AS_TEXT_SWAP: &str = r#"
DROP TABLE legal_documents;
ALTER TABLE legal_documents_237 RENAME TO legal_documents;
CREATE INDEX idx_legal_documents_org_id_generated_at
    ON legal_documents(org_id, generated_at DESC);
"#;

/// v237 - the author of a legal document is history, not access: the foreign key
/// to their membership refused to end it, whether an administrator removed it,
/// the account was deleted or another node said so. SQLite drops a foreign key
/// only with its table, and the drop must not reach `compliance_documents`,
/// whose rows refer to the documents.
fn legal_documents_author_as_text(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let enforced: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let rebuilt = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(LEGAL_DOCUMENTS_AUTHOR_AS_TEXT)?;
        let lost: i64 = tx.query_row(
            "SELECT COUNT(*) FROM (SELECT * FROM legal_documents \
                                   EXCEPT SELECT * FROM legal_documents_237)",
            [],
            |row| row.get(0),
        )?;
        anyhow::ensure!(lost == 0, "legal documents changed by the rebuild: {lost}");
        tx.execute_batch(LEGAL_DOCUMENTS_AUTHOR_AS_TEXT_SWAP)?;
        for table in ["legal_documents", "compliance_documents"] {
            let violations = foreign_key_check_table(&tx, table)?;
            anyhow::ensure!(
                violations.is_empty(),
                "legal documents rebuild: {}",
                violations.join("; ")
            );
        }
        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        Ok(tx.commit()?)
    })();
    conn.execute_batch(&format!("PRAGMA foreign_keys = {enforced};"))?;
    rebuilt
}

// These keys outlive an uninstall and must never cascade with addon or account rows.
const ADDON_IDEMPOTENCY: &str = r#"
CREATE TABLE addon_idempotency_floor (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    accept_floor_ms INTEGER NOT NULL
);
INSERT INTO addon_idempotency_floor VALUES (1, 0);
CREATE TABLE addon_idempotency (
    org_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    addon_id TEXT NOT NULL,
    function_name TEXT NOT NULL,
    key BLOB NOT NULL CHECK (length(key) = 16),
    key_time_ms INTEGER NOT NULL,
    args_hash BLOB NOT NULL CHECK (length(args_hash) = 32),
    session_id BLOB NOT NULL CHECK (length(session_id) = 16),
    bundle_hash TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('running','done','failed','unknown')),
    result BLOB CHECK (length(result) <= 65536),
    CHECK ((status = 'done') = (result IS NOT NULL)),
    PRIMARY KEY (org_id, user_id, addon_id, function_name, key)
) WITHOUT ROWID;
CREATE INDEX addon_idempotency_expiry ON addon_idempotency(key_time_ms) WHERE status <> 'running';
CREATE INDEX addon_idempotency_quota ON addon_idempotency(user_id, addon_id);
"#;

// Both local operations and sync can delete these rows. Retire running
// reservations too so a concurrent finish cannot restore the erased data.
const ADDON_REPLY_ERASURE: &str = r#"
CREATE TRIGGER erase_user_addon_replies AFTER DELETE ON user_accounts
BEGIN
    UPDATE addon_idempotency SET status='unknown', result=NULL
    WHERE user_id=OLD.id AND status IN ('done','running');
END;
CREATE TRIGGER erase_uninstalled_addon_replies AFTER DELETE ON addons
BEGIN
    UPDATE addon_idempotency SET status='unknown', result=NULL
    WHERE addon_id=OLD.addon_id AND status IN ('done','running');
END;
UPDATE addon_idempotency SET status='unknown', result=NULL
WHERE status='done' AND (
    NOT EXISTS (SELECT 1 FROM user_accounts WHERE id=addon_idempotency.user_id)
    OR NOT EXISTS (SELECT 1 FROM addons WHERE addon_id=addon_idempotency.addon_id)
);
"#;

// Document generation: purposes with their Word/PowerPoint templates, the
// brand kit and the files they name (templates, fonts, logos) replicate to every
// node, so a phone writes the same document offline. `document_files` rows are
// keyed by content hash; their bytes travel as `core.blob` chunks routed like the
// row. `generated_documents` is node-local history: the bytes stay on the node
// that wrote them. The default purposes have fixed ids, so every node seeds the
// same rows and a deleted default never comes back (this rung runs once).
const DOCUMENT_GENERATION: &str = r#"
CREATE TABLE IF NOT EXISTS document_files (
    sha256 TEXT PRIMARY KEY NOT NULL,
    org_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('template', 'font', 'logo')),
    file_name TEXT NOT NULL,
    mime TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    created_by TEXT
);

CREATE TABLE IF NOT EXISTS document_brand_kits (
    org_id TEXT PRIMARY KEY NOT NULL,
    kit_json TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_by TEXT
);

CREATE TABLE IF NOT EXISTS document_purposes (
    id TEXT PRIMARY KEY NOT NULL,
    org_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    instructions TEXT NOT NULL DEFAULT '',
    skill_name TEXT,
    formats_json TEXT NOT NULL DEFAULT '["docx","pdf"]',
    group_ids_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    sort_order INTEGER NOT NULL DEFAULT 100,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_by TEXT
);

CREATE TABLE IF NOT EXISTS document_templates (
    id TEXT PRIMARY KEY NOT NULL,
    org_id TEXT NOT NULL,
    purpose_id TEXT NOT NULL,
    format TEXT NOT NULL CHECK (format IN ('docx', 'pptx')),
    version INTEGER NOT NULL,
    file_sha256 TEXT NOT NULL,
    file_name TEXT NOT NULL,
    layout_map_json TEXT NOT NULL DEFAULT '{}',
    uploaded_at TEXT NOT NULL DEFAULT (datetime('now')),
    uploaded_by TEXT
);
CREATE INDEX IF NOT EXISTS idx_document_templates_purpose
    ON document_templates(purpose_id, format, version);

CREATE TABLE IF NOT EXISTS generated_documents (
    id TEXT PRIMARY KEY NOT NULL,
    org_id TEXT NOT NULL,
    user_id TEXT,
    purpose_id TEXT,
    template_id TEXT,
    format TEXT NOT NULL,
    title TEXT NOT NULL,
    file_name TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    source TEXT NOT NULL,
    -- Conversation the document was made in, so the chat can show it under
    -- the answer that produced it.
    session_id TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_generated_documents_user
    ON generated_documents(user_id, created_at);
CREATE INDEX IF NOT EXISTS idx_generated_documents_session
    ON generated_documents(session_id, created_at);
CREATE INDEX IF NOT EXISTS idx_generated_documents_created
    ON generated_documents(created_at);

INSERT OR IGNORE INTO document_purposes
    (id, org_id, name, description, instructions, formats_json, sort_order)
VALUES
    ('doc-purpose-general', 'org-default', 'Dokument ogólny',
     'Domyślny wygląd, gdy prośba nie pasuje do żadnego innego celu.',
     'Pisz rzeczowo. Zacznij od krótkiego wstępu, dziel treść nagłówkami, liczby podawaj w tabelach.',
     '["docx","pdf","pptx","xlsx"]', 900),
    ('doc-purpose-report', 'org-default', 'Raport',
     'Raport okresowy z wynikami, porównaniem z planem i wnioskami.',
     'Sekcje: podsumowanie (najważniejsze liczby jako KPI), wyniki w tabeli z porównaniem do poprzedniego okresu, wykres najważniejszej wielkości, odchylenia z przyczynami, wnioski i działania. Każda liczba z okresem, którego dotyczy.',
     '["docx","pdf","xlsx"]', 10),
    ('doc-purpose-presentation', 'org-default', 'Prezentacja',
     'Prezentacja na spotkanie lub dla klienta.',
     'Slajd tytułowy, potem jedna myśl na slajd, najwyżej 5 punktów na slajdzie, liczby na wykresie lub w tabeli, slajd zamykający z kolejnymi krokami lub kontaktem.',
     '["pptx","pdf"]', 20),
    ('doc-purpose-minutes', 'org-default', 'Protokół ze spotkania',
     'Uczestnicy, ustalenia i zadania z terminami.',
     'Sekcje: data i uczestnicy, cel spotkania, omówione tematy, ustalenia (lista), zadania w tabeli: zadanie, osoba odpowiedzialna, termin.',
     '["docx","pdf"]', 30),
    ('doc-purpose-memo', 'org-default', 'Notatka',
     'Krótka notatka służbowa.',
     'Najwyżej dwie strony: temat w tytule, sedno w pierwszym akapicie, szczegóły w punktach.',
     '["docx","pdf"]', 40),
    ('doc-purpose-sheet', 'org-default', 'Zestawienie',
     'Arkusz z danymi do dalszych obliczeń.',
     'Jeden arkusz na temat, pierwsza kolumna jako etykieta wiersza, kolumny liczbowe z formatem (currency, percent, integer, number), wiersz sumy tam, gdzie sumowanie ma sens.',
     '["xlsx"]', 50);

-- The system agent `general` gets the two document tools whatever its tool
-- list looks like by now: an admin who edited the list for other reasons must
-- not be left without documents in chat. Running once per database, this never
-- puts back a tool an admin later removes. A fresh database has no agent row
-- yet; the seed writes the full list there.
UPDATE agents SET tools_json = json_insert(tools_json, '$[#]', 'core.document_purposes'),
                  updated_at = datetime('now')
 WHERE id = '00000000-0000-4000-8000-000000000014'
   AND json_valid(tools_json) AND json_type(tools_json) = 'array'
   AND NOT EXISTS (SELECT 1 FROM json_each(agents.tools_json) WHERE value = 'core.document_purposes');
UPDATE agents SET tools_json = json_insert(tools_json, '$[#]', 'core.document_create'),
                  updated_at = datetime('now')
 WHERE id = '00000000-0000-4000-8000-000000000014'
   AND json_valid(tools_json) AND json_type(tools_json) = 'array'
   AND NOT EXISTS (SELECT 1 FROM json_each(agents.tools_json) WHERE value = 'core.document_create');
"#;

// STT corrections join the TTS reading rules; TTS rules gain an explicit
// match mode, because plain substring replacement rewrote word endings
// ("wieczór." -> "wieczóroku") and domains ("mamom.pl."). The fast-path table
// never had a reader and goes away.
const SPEECH_TEXT_RULES: &str = r#"
CREATE TABLE stt_corrections (
    id TEXT PRIMARY KEY,
    heard TEXT NOT NULL,
    replacement TEXT NOT NULL,
    match_mode TEXT NOT NULL DEFAULT 'words' CHECK(match_mode IN ('words','fragment','regex')),
    case_insensitive INTEGER NOT NULL DEFAULT 1,
    language TEXT NOT NULL DEFAULT '*',
    description TEXT,
    priority INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1,
    use_count INTEGER NOT NULL DEFAULT 0,
    last_used_at TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

ALTER TABLE tts_cleaning_rules ADD COLUMN match_mode TEXT NOT NULL DEFAULT 'words'
    CHECK(match_mode IN ('words','fragment','after_number','regex'));
ALTER TABLE tts_cleaning_rules ADD COLUMN case_insensitive INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tts_cleaning_rules ADD COLUMN description TEXT;
UPDATE tts_cleaning_rules SET match_mode = 'regex' WHERE rule_type IN ('regex_remove', 'emoji_range');
UPDATE tts_cleaning_rules SET match_mode = 'after_number' WHERE rule_type = 'abbreviation' AND pattern = 'r.';

DROP TABLE IF EXISTS fast_path_patterns;
"#;

/// The reading rules every node starts with: (abbreviation, read as, priority).
const FACTORY_TTS_RULES: &[(&str, &str, i64)] = &[
    ("np.", "na przykład", 10),
    ("m.in.", "między innymi", 11),
    ("itd.", "i tak dalej", 12),
    ("itp.", "i tym podobne", 13),
    ("tzw.", "tak zwany", 14),
    ("tzn.", "to znaczy", 15),
    ("tj.", "to jest", 16),
    ("dr.", "doktor", 17),
    ("mgr.", "magister", 18),
    ("inż.", "inżynier", 19),
    ("prof.", "profesor", 20),
    ("ul.", "ulica", 21),
    ("al.", "aleja", 22),
    ("pl.", "plac", 23),
    ("os.", "osiedle", 24),
    ("nr.", "numer", 25),
    ("tel.", "telefon", 26),
    ("godz.", "godzina", 27),
    ("min.", "minut", 28),
    ("sek.", "sekund", 29),
    ("pkt.", "punkt", 30),
    ("str.", "strona", 31),
    ("r.", "roku", 32),
    ("ok.", "około", 33),
    ("wg.", "według", 34),
    ("dot.", "dotyczący", 35),
    ("ds.", "do spraw", 36),
    ("ws.", "w sprawie", 37),
    ("zł.", "złotych", 38),
    ("tys.", "tysięcy", 39),
];

/// "r." means "roku" only after a year; elsewhere it ends a word.
fn factory_tts_match_mode(pattern: &str) -> &'static str {
    if pattern == "r." {
        "after_number"
    } else {
        "words"
    }
}

/// A factory reading rule still exactly as migration 231 wrote it.
pub(crate) fn is_factory_tts_rule(row: &super::models::DbTtsCleaningRule) -> bool {
    FACTORY_TTS_RULES
        .iter()
        .any(|(pattern, replacement, priority)| {
            row.id == format!("tts-abbreviation-{pattern}")
                && row.rule_type == "abbreviation"
                && row.pattern == *pattern
                && row.replacement.as_deref() == Some(*replacement)
                && row.language == "pl"
                && row.is_active
                && row.priority == *priority
                && row.match_mode == factory_tts_match_mode(pattern)
                && !row.case_insensitive
                && row.description.is_none()
        })
}

/// Makes the speech rules replicable. A reading rule's id becomes text: an
/// autoincrement differs per node, while a rule an existing node already holds
/// gets `tts-<type>-<pattern>` - the same id on every node, since a type and
/// pattern were unique - so the factory rules all nodes seeded alike stay ONE
/// row per rule across the mesh. The UNIQUE index goes: two nodes adding the
/// same rule at once must both replicate; the write path checks duplicates.
/// The factory rules are written here, once, so a rule an admin deleted does
/// not come back at the next start.
fn speech_text_rules_sync(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
CREATE TABLE tts_cleaning_rules_new (
    id TEXT PRIMARY KEY,
    rule_type TEXT NOT NULL CHECK(rule_type IN ('abbreviation','phonetic','emoji_range','regex_remove')),
    pattern TEXT NOT NULL,
    replacement TEXT,
    language TEXT NOT NULL DEFAULT 'pl',
    is_active INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 0,
    match_mode TEXT NOT NULL DEFAULT 'words'
        CHECK(match_mode IN ('words','fragment','after_number','regex')),
    case_insensitive INTEGER NOT NULL DEFAULT 0,
    description TEXT
);
INSERT INTO tts_cleaning_rules_new
    (id, rule_type, pattern, replacement, language, is_active, priority, match_mode, case_insensitive, description)
SELECT 'tts-' || rule_type || '-' || pattern, rule_type, pattern, replacement, language, is_active,
       COALESCE(priority, 0), match_mode, case_insensitive, description
FROM tts_cleaning_rules;
DROP TABLE tts_cleaning_rules;
ALTER TABLE tts_cleaning_rules_new RENAME TO tts_cleaning_rules;
CREATE INDEX idx_tts_rules_active ON tts_cleaning_rules(is_active, priority);
"#,
    )?;
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO tts_cleaning_rules (id, rule_type, pattern, replacement, language, priority, match_mode) \
         VALUES (?1, 'abbreviation', ?2, ?3, 'pl', ?4, ?5)",
    )?;
    for (pattern, replacement, priority) in FACTORY_TTS_RULES {
        stmt.execute(rusqlite::params![
            format!("tts-abbreviation-{pattern}"),
            pattern,
            replacement,
            priority,
            factory_tts_match_mode(pattern),
        ])?;
    }
    Ok(())
}

// The package retains its original TOML even when the instance's copy had its
// name replaced at install time. Use the pinned version, including old bundles
// that are no longer shipped. Spans let us preserve the rest of the instance.
fn manifest_addon_name(raw: &str) -> Option<toml::Spanned<String>> {
    #[derive(serde::Deserialize)]
    struct Manifest {
        addon: Addon,
    }
    #[derive(serde::Deserialize)]
    struct Addon {
        name: toml::Spanned<String>,
    }
    let name = toml::from_str::<Manifest>(raw).ok()?.addon.name;
    (!name.get_ref().trim().is_empty()).then_some(name)
}

// Each node repairs its own rows without minting competing full-row ledger
// writes. The materializer applies the same rule to pre-upgrade captures.
fn restore_bundled_names(conn: &Connection) -> Result<()> {
    let packages: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT package_id, version, manifest_json FROM addon_packages \
             WHERE source = 'bundled' AND name = package_id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, version, manifest) in packages {
        if let Some(name) = manifest_addon_name(&manifest) {
            conn.execute(
                "UPDATE addon_packages SET name = ?3 WHERE package_id = ?1 AND version = ?2",
                rusqlite::params![id, version, name.get_ref()],
            )?;
        }
    }
    let instances = conn
        .prepare("SELECT addon_id FROM addons WHERE display_name = package_id")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in instances {
        restore_bundled_instance_name(conn, &id)?;
    }
    Ok(())
}

pub(crate) fn restore_bundled_instance_name(conn: &Connection, id: &str) -> rusqlite::Result<()> {
    use rusqlite::OptionalExtension;

    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT a.package_id, p.manifest_json, a.manifest_json FROM addons a \
             JOIN addon_packages p ON p.package_id = a.package_id AND p.version = a.package_version \
             WHERE a.addon_id = ?1 AND a.display_name = a.package_id AND p.source = 'bundled'",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((package_id, package, mut instance)) = row else {
        return Ok(());
    };
    let Some(name) = manifest_addon_name(&package) else {
        return Ok(());
    };
    if let Some(old) = manifest_addon_name(&instance).filter(|n| n.get_ref() == &package_id) {
        let literal = toml::Value::String(name.get_ref().clone()).to_string();
        instance.replace_range(old.span(), &literal);
    }
    conn.execute(
        "UPDATE addons SET display_name = ?2, \
         name = CASE WHEN name = package_id THEN ?2 ELSE name END, manifest_json = ?3 \
         WHERE addon_id = ?1",
        rusqlite::params![id, name.get_ref(), instance],
    )?;
    Ok(())
}

// Before the service registry, durable state and applied SQL migrations
// already recorded organizations that had used an addon on this node.
const ADDON_SERVICE_ORGS: &str = r#"
CREATE TABLE addon_service_orgs (
    addon_id TEXT NOT NULL REFERENCES addons(addon_id) ON DELETE CASCADE,
    org_id TEXT NOT NULL,
    PRIMARY KEY (addon_id, org_id)
);
INSERT INTO addon_service_orgs (addon_id, org_id)
SELECT active.addon_id, active.org_id FROM (
    SELECT addon_id, org_id FROM addon_migrations_applied WHERE status = 'success'
    UNION SELECT addon_id, org_id FROM addon_state
) AS active JOIN addons USING (addon_id);
"#;

// The old shard had no ownership column. Move it once to the installation's
// default organization. Published model names now come from the manifest.
const ADDON_STATE_PER_ORG: &str = r#"
CREATE TABLE addon_state_new (
    addon_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    state_key TEXT NOT NULL,
    value BLOB NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (addon_id, org_id, state_key)
);
INSERT INTO addon_state_new (addon_id, org_id, state_key, value, updated_at)
SELECT addon_id, 'org-default', state_key, value, updated_at
FROM addon_state
WHERE state_key <> 'engine_flow_model' AND state_key NOT GLOB 'engine_flow_model:*';
DROP TABLE addon_state;
ALTER TABLE addon_state_new RENAME TO addon_state;
"#;

/// An addon's SQL storage is one database per organization, so a migration
/// applied in one organization says nothing about another: the registry is
/// keyed by organization too. Rows written before belong to the default
/// organization, the only one installs prepared.
const ADDON_MIGRATIONS_APPLIED_PER_ORG: &str = r#"
CREATE TABLE addon_migrations_applied_new (
    addon_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    migration_name TEXT NOT NULL,
    migration_hash TEXT NOT NULL,
    applied_at TEXT NOT NULL DEFAULT (datetime('now')),
    applied_in_addon_version TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('success', 'failed', 'partial')),
    error_message TEXT,
    duration_ms INTEGER,
    PRIMARY KEY (addon_id, org_id, migration_name)
);
INSERT INTO addon_migrations_applied_new
    (addon_id, org_id, migration_name, migration_hash, applied_at, applied_in_addon_version,
     status, error_message, duration_ms)
SELECT addon_id, 'org-default', migration_name, migration_hash, applied_at,
       applied_in_addon_version, status, error_message, duration_ms
FROM addon_migrations_applied;
DROP TABLE addon_migrations_applied;
ALTER TABLE addon_migrations_applied_new RENAME TO addon_migrations_applied;
CREATE INDEX idx_addon_migrations_status ON addon_migrations_applied(addon_id, status);
"#;

/// The search flow without an agent (`core:rag-query`).
const RETIRED_RAG_QUERY_FLOW_ID: &str = "00000000-0000-4000-8000-000000000051";

/// The agents only that flow ran: its judge, answer verifier and planner.
const RETIRED_RAG_QUERY_AGENT_IDS: [&str; 3] = [
    "00000000-0000-4000-8000-000000000090",
    "00000000-0000-4000-8000-000000000098",
    "00000000-0000-4000-8000-000000000099",
];

/// The blocks only that flow used.
const RETIRED_RAG_QUERY_NODE_TYPES: [&str; 7] = [
    "rag_plan",
    "rag_judge",
    "rag_overview",
    "rag_answer_check",
    "rag_answer_verdict",
    "rag_graph_seed",
    "rag_graph_facts",
];

/// v217 - retires the search flow without an agent. Its row stays:
/// `flow_executions.flow_id REFERENCES flows(id)` has no cascade, so a node
/// that ran it would break the key. It loses its published name and becomes a
/// draft, so nothing can dispatch it. Its agents and the palette entries of its
/// blocks go; nothing references an agent by key. A user flow still holding
/// one of the blocks fails validation by the block's name when it is run.
fn retire_rag_query_flow(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE flows SET status = 'draft', is_system = 0, published_model_name = NULL, \
                updated_at = datetime('now') \
         WHERE id = ?1",
        rusqlite::params![RETIRED_RAG_QUERY_FLOW_ID],
    )?;
    conn.execute(
        "DELETE FROM flow_model_bindings WHERE flow_id = ?1 OR model_pattern = 'core:rag-query'",
        rusqlite::params![RETIRED_RAG_QUERY_FLOW_ID],
    )?;
    conn.execute(
        "DELETE FROM agents WHERE id IN (?1, ?2, ?3)",
        rusqlite::params_from_iter(RETIRED_RAG_QUERY_AGENT_IDS),
    )?;
    conn.execute(
        "DELETE FROM flow_node_templates WHERE node_type IN (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params_from_iter(RETIRED_RAG_QUERY_NODE_TYPES),
    )?;
    Ok(())
}

/// Agents only the removed project graph blocks used: the two-step extractor,
/// the fact checker and the two conflict agents.
const RETIRED_PROJECT_GRAPH_AGENT_IDS: [&str; 5] = [
    "00000000-0000-4000-8000-000000000092",
    "00000000-0000-4000-8000-000000000094",
    "00000000-0000-4000-8000-000000000095",
    "00000000-0000-4000-8000-000000000096",
    "00000000-0000-4000-8000-000000000097",
];

/// Blocks TentaGraf replaced.
const RETIRED_PROJECT_GRAPH_NODE_TYPES: [&str; 3] =
    ["graph_extract", "graph_conflicts", "graph_fact_vectors"];

/// v219 - the project knowledge graph moves into TentaGraf tables of each
/// `project.db`. The old graph cannot be converted (other unit, no
/// fact-to-passage link, other ids), so what only it used goes: the `facts`
/// vector namespaces of every project scope, the agents and block templates
/// only the removed blocks used. The graph collections themselves, of projects
/// and addons alike, go with their registry in v220. The files those rows named
/// are deleted only after the commit - the registry rows are the source of
/// truth, and a file left behind by an I/O error is unreachable garbage, while
/// a row left behind by a premature delete would point at nothing. A project
/// gets its TentaGraf by an explicit build.
fn drop_project_cozo_graph(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let candidates: Vec<(String, String)> = tx
        .prepare(
            "SELECT addon_id, file_path FROM addon_vector_namespaces \
             WHERE addon_id LIKE 'ps-%' AND namespace = 'facts'",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut doomed = Vec::new();
    for (scope, file_path) in candidates {
        if !is_project_vector_scope(&scope) {
            continue;
        }
        tx.execute(
            "DELETE FROM addon_vector_namespaces WHERE addon_id = ?1 AND namespace = 'facts'",
            rusqlite::params![scope],
        )?;
        doomed.push(file_path);
    }
    tx.execute(
        "DELETE FROM agents WHERE id IN (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params_from_iter(RETIRED_PROJECT_GRAPH_AGENT_IDS),
    )?;
    tx.execute(
        "DELETE FROM flow_node_templates WHERE node_type IN (?1, ?2, ?3)",
        rusqlite::params_from_iter(RETIRED_PROJECT_GRAPH_NODE_TYPES),
    )?;
    tx.execute(
        "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
        rusqlite::params![version, name],
    )?;
    tx.commit()?;
    delete_retired_data_paths(version, doomed);
    Ok(())
}

/// Whether a vector scope is a project's: `ps-` and the project id, which the
/// dispatcher mints as a hyphenated UUID (`services::knowledge::
/// project_vector_scope`). An addon whose id merely starts with `ps-` keeps
/// its namespaces.
fn is_project_vector_scope(scope: &str) -> bool {
    scope.strip_prefix("ps-").is_some_and(|id| {
        id.len() == 36
            && uuid::Uuid::parse_str(id).is_ok()
            && id.bytes().all(|b| b == b'-' || b.is_ascii_digit() || b.is_ascii_lowercase())
    })
}

/// v220 - the embedded graph engine is gone from the build, so nothing reads
/// a graph collection any more: the registry table, the graph limits of
/// `addon_resource_limits` and the `graph.*` role permissions go, and so do
/// the collection files the registry named (after the commit, as in v219).
/// The rungs that created them (v85, v86, v134) stay, because the ladder must
/// still build a fresh database step by step.
fn drop_graph_collections(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let doomed: Vec<String> = if table_exists(&tx, "addon_graph_collections")? {
        tx.prepare("SELECT file_path FROM addon_graph_collections")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    } else {
        Vec::new()
    };
    tx.execute_batch(
        "DROP INDEX IF EXISTS idx_addon_graph_collections_addon;
         DROP TABLE IF EXISTS addon_graph_collections;",
    )?;
    for column in ["graph_nodes_max", "graph_edges_max"] {
        if column_exists(&tx, "addon_resource_limits", column)? {
            tx.execute_batch(&format!(
                "ALTER TABLE addon_resource_limits DROP COLUMN {column};"
            ))?;
        }
    }
    roles_remove_permissions(&tx, &["graph.read", "graph.write"])?;
    tx.execute(
        "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
        rusqlite::params![version, name],
    )?;
    tx.commit()?;
    delete_retired_data_paths(version, doomed);
    Ok(())
}

/// Deletes the files or directories a retiring rung took out of a registry.
/// Failures are logged, never fatal: the rows are already gone, so a leftover
/// is unreachable garbage. A `graph/` directory the deletion emptied has no
/// reader left and goes too.
fn delete_retired_data_paths(version: i64, paths: Vec<String>) {
    for path in paths.into_iter().map(std::path::PathBuf::from) {
        let removed = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match removed {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => warn!("v{version}: could not delete {}: {error}", path.display()),
        }
        if let Some(parent) = path.parent().filter(|p| p.ends_with("graph")) {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

/// Removes the given permissions from every role that holds them.
fn roles_remove_permissions(conn: &Connection, permissions: &[&str]) -> Result<()> {
    let roles: Vec<(String, String)> = conn
        .prepare("SELECT role_id, permissions_json FROM roles")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (role_id, perms_json) in roles {
        let Ok(existing) = serde_json::from_str::<Vec<String>>(&perms_json) else {
            warn!("role '{role_id}' holds unreadable permissions_json, left as it is");
            continue;
        };
        let kept: Vec<String> = existing
            .iter()
            .filter(|p| !permissions.contains(&p.as_str()))
            .cloned()
            .collect();
        if kept.len() != existing.len() {
            conn.execute(
                "UPDATE roles SET permissions_json = ?1 WHERE role_id = ?2",
                rusqlite::params![serde_json::to_string(&kept)?, role_id],
            )?;
        }
    }
    Ok(())
}

/// v218 - the knowledge tools, the flow tool target and the knowledge block
/// take the names of a source-neutral knowledge layer. One deterministic
/// rewrite on every node, with no Sync Ledger operation: each node arrives at
/// the same rows by itself, and `SCHEMA_VERSION` keeps a node with the old
/// names out of the mesh. Operations captured before the upgrade still carry
/// the old names, so the materializer runs the same rewrite on every
/// replicated flow, flow version and agent it applies.
fn rename_knowledge_tools(conn: &Connection) -> Result<()> {
    let agents: Vec<(String, String, String, Option<String>)> = conn
        .prepare("SELECT id, tools_json, params_json, system_prompt FROM agents")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, tools, params, prompt) in agents {
        let tools_new = knowledge_tool_list(&tools);
        let params_new = knowledge_answer_tool(&params);
        let prompt_new = prompt.as_deref().map(knowledge_tool_text);
        if tools_new.is_none() && params_new.is_none() && prompt_new.as_deref() == prompt.as_deref() {
            continue;
        }
        conn.execute(
            "UPDATE agents SET tools_json = ?2, params_json = ?3, system_prompt = ?4, \
                    updated_at = datetime('now') \
             WHERE id = ?1",
            rusqlite::params![
                id,
                tools_new.unwrap_or(tools),
                params_new.unwrap_or(params),
                prompt_new
            ],
        )?;
    }
    for (table, key) in [("flows", "id"), ("flow_versions", "id")] {
        let rows: Vec<(String, String)> = conn
            .prepare(&format!("SELECT {key}, flow_json FROM {table}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, flow_json) in rows {
            let mut flow: serde_json::Value = match serde_json::from_str(&flow_json) {
                Ok(flow) => flow,
                Err(error) => {
                    warn!("v218: {table} row {id} holds unreadable flow JSON, left as it is: {error}");
                    continue;
                }
            };
            if knowledge_flow(&mut flow) {
                conn.execute(
                    &format!("UPDATE {table} SET flow_json = ?2 WHERE {key} = ?1"),
                    rusqlite::params![id, serde_json::to_string(&flow)?],
                )?;
            }
        }
    }
    conn.execute(
        "UPDATE flow_node_templates SET node_type = 'knowledge_search' \
         WHERE node_type = 'project_knowledge' \
           AND NOT EXISTS (SELECT 1 FROM flow_node_templates WHERE node_type = 'knowledge_search')",
        [],
    )?;
    conn.execute(
        "DELETE FROM flow_node_templates WHERE node_type = 'project_knowledge'",
        [],
    )?;
    Ok(())
}

/// A stored flow graph (`flows` / `flow_versions`.flow_json) of the flow
/// `flow_id` under the v218 names and with the v221 rewiring of the factory
/// RAG flows (TentaGraf, the search's sub-query loop). Sync
/// applies it to every replicated flow and flow version, because an operation
/// captured before a peer ran those rungs can still be waiting in an outbox or
/// inbox and would otherwise write the old graph back after the upgrade.
/// Idempotent; JSON that does not parse, or needs no change, is returned
/// unchanged.
pub(crate) fn upgraded_flow_json(flow_id: &str, flow_json: String) -> String {
    let Ok(mut flow) = serde_json::from_str::<serde_json::Value>(&flow_json) else {
        return flow_json;
    };
    let renamed = knowledge_flow(&mut flow);
    let rewired = tentagraf_saved_flow(flow_id, &mut flow);
    if !renamed && !rewired {
        return flow_json;
    }
    serde_json::to_string(&flow).unwrap_or(flow_json)
}

/// An agent's tool list (`agents.tools_json`) under the v218 names, for the
/// same reason as [`upgraded_flow_json`]; unchanged when nothing is renamed.
pub(crate) fn knowledge_agent_tools(tools_json: String) -> String {
    knowledge_tool_list(&tools_json).unwrap_or(tools_json)
}

/// An agent's parameters (`agents.params_json`) with the v218 answer tool.
pub(crate) fn knowledge_agent_params(params_json: String) -> String {
    knowledge_answer_tool(&params_json).unwrap_or(params_json)
}

/// An agent's system prompt with the v218 tool names.
pub(crate) fn knowledge_agent_prompt(prompt: String) -> String {
    knowledge_tool_text(&prompt)
}

/// Old and new name of every renamed knowledge tool. A longer name comes
/// before the name it starts with, so text replacement never cuts one in half.
const KNOWLEDGE_TOOL_RENAMES: [(&str, &str); 6] = [
    ("core.project_list_sources", "core.knowledge_sources"),
    ("core.project_file_summaries", "core.knowledge_file_summaries"),
    ("core.project_search", "core.knowledge_search"),
    ("core.project_digest", "core.knowledge_digest"),
    ("core.project_list", "core.knowledge_list"),
    ("flow.project_knowledge", "flow.knowledge_ask"),
];

fn renamed_knowledge_tool(name: &str) -> Option<&'static str> {
    KNOWLEDGE_TOOL_RENAMES
        .iter()
        .find(|(old, _)| *old == name)
        .map(|(_, new)| *new)
}

/// An agent's tool list with the new names, repeats dropped in order; `None`
/// when nothing changes or the list is not a JSON array of names.
fn knowledge_tool_list(tools_json: &str) -> Option<String> {
    let tools: Vec<String> = serde_json::from_str(tools_json).ok()?;
    if !tools.iter().any(|name| renamed_knowledge_tool(name).is_some()) {
        return None;
    }
    let mut renamed: Vec<String> = Vec::with_capacity(tools.len());
    for name in tools {
        let name = renamed_knowledge_tool(&name).map(str::to_string).unwrap_or(name);
        if !renamed.contains(&name) {
            renamed.push(name);
        }
    }
    serde_json::to_string(&renamed).ok()
}

/// An agent's parameters with its answer tool renamed; `None` when unchanged.
fn knowledge_answer_tool(params_json: &str) -> Option<String> {
    let mut params: serde_json::Value = serde_json::from_str(params_json).ok()?;
    let tool = params.get("answer_with_tool")?.as_str()?;
    let renamed = renamed_knowledge_tool(tool)?;
    params["answer_with_tool"] = serde_json::Value::String(renamed.to_string());
    serde_json::to_string(&params).ok()
}

/// A prompt with the renamed tools and the two parameter phrases the seeded
/// prompts used. Only these exact strings change, so an operator's prose is
/// left as it was written.
fn knowledge_tool_text(text: &str) -> String {
    let mut out = text.to_string();
    for (old, new) in KNOWLEDGE_TOOL_RENAMES {
        out = out.replace(old, new);
    }
    out.replace("Parametru project_id nie podawaj.", "Parametru source nie podawaj.")
        .replace("`project_ids`", "`sources`")
}

/// Rewrites one stored flow graph; true when anything changed.
fn knowledge_flow(flow: &mut serde_json::Value) -> bool {
    let mut changed = false;
    if let Some(tool) = flow.get_mut("agent_tool").and_then(|t| t.as_object_mut()) {
        if tool.get("target").and_then(|v| v.as_str()) == Some("project") {
            tool.insert("target".into(), serde_json::json!("knowledge"));
            changed = true;
        }
        if tool.get("name").and_then(|v| v.as_str()) == Some("project_knowledge") {
            tool.insert("name".into(), serde_json::json!("knowledge_ask"));
            changed = true;
        }
    }
    let Some(nodes) = flow.get_mut("nodes").and_then(|n| n.as_array_mut()) else {
        return changed;
    };
    for node in nodes {
        let Some(node) = node.as_object_mut() else {
            continue;
        };
        let is_knowledge_block = node.get("type").and_then(|v| v.as_str()) == Some("project_knowledge");
        if is_knowledge_block {
            node.insert("type".into(), serde_json::json!("knowledge_search"));
            changed = true;
        }
        let Some(config) = node.get_mut("config").and_then(|c| c.as_object_mut()) else {
            continue;
        };
        if is_knowledge_block {
            if let Some(project) = config.remove("project_id") {
                let source = match project.as_str().map(str::trim) {
                    Some(id) if !id.is_empty() => format!("project:{id}"),
                    _ => String::new(),
                };
                config.insert("source".into(), serde_json::Value::String(source));
            }
        }
        // A block named the meta entry it read its model from; the one entry
        // any seeded flow named was the project's model, which now comes from
        // the run's knowledge source. Nothing reads the key any more.
        if let Some(key) = config.remove("model_meta_key") {
            if key.as_str() == Some("project_model") {
                config.insert("knowledge_model".into(), serde_json::Value::Bool(true));
            }
            changed = true;
        }
    }
    changed
}

/// The factory ingest flow (`core:rag-ingest`).
const RAG_INGEST_FLOW_ID: &str = "00000000-0000-4000-8000-000000000050";

/// The factory search flow (`core:rag-agentic`).
const RAG_AGENTIC_FLOW_ID: &str = "00000000-0000-4000-8000-000000000053";

/// The TentaGraf fact filter agent the factory search flow names.
const TENTAGRAF_FILTER_AGENT_ID: &str = "00000000-0000-4000-8000-00000000009d";

/// The two TentaGraf ingest blocks as the factory ingest flow had them when
/// v221 was written. Frozen here, not read from the factory file: a rung must
/// write the same graph whichever binary runs it.
fn tentagraf_ingest_nodes(openie_id: &str, build_id: &str, x: f64, y: f64) -> [serde_json::Value; 2] {
    [
        serde_json::json!({
            "id": openie_id,
            "type": "tentagraf_openie",
            "position": {"x": x + 360.0, "y": y + 200.0},
            "config": {
                "ner_agent_id": "00000000-0000-4000-8000-00000000009b",
                "triple_agent_id": "00000000-0000-4000-8000-00000000009c",
                "model": "",
                "knowledge_model": true,
                "model_fallback": "rag-llm",
                "concurrency": 2,
                "call_timeout_secs": 1000,
                "max_items": 128,
                "max_element_chars": 200,
                "unreadable_limit": 0.2
            }
        }),
        serde_json::json!({
            "id": build_id,
            "type": "tentagraf_build",
            "position": {"x": x + 720.0, "y": y + 200.0},
            "config": {
                "model": "rag-embeddings",
                "embed_batch": 64,
                "synonym_threshold": 0.8,
                "synonym_max": 100,
                "synonym_min_alnum": 3,
                "align_inflected_ends": true,
                "call_timeout_secs": 600
            }
        }),
    ]
}

/// v221 - saved copies of the factory RAG flows follow the TentaGraf rework
/// and the search's sub-query loop. A factory flow follows a new binary's
/// graph only while it is untouched, so an operator's edited ingest flow still
/// held the removed graph blocks (and failed to compile: project ingest
/// stopped), an edited search flow never learned the `tentagraf` setting (the
/// project switch did nothing), and it would never split a question or carry
/// a failed research run over. Every
/// `flows` and `flow_versions` row gets the same deterministic rewrite, the
/// `<id>-factory` rows included, so an untouched flow still equals its factory
/// row and the seed hands it the new graph. No Sync Ledger operation, as in
/// v218: each node arrives at the same rows itself, and the materializer runs
/// the rewrite on operations captured before the upgrade.
fn rewire_saved_rag_flows(conn: &Connection) -> Result<()> {
    for (table, owner) in [("flows", "id"), ("flow_versions", "flow_id")] {
        let rows: Vec<(String, String, String)> = conn
            .prepare(&format!("SELECT id, {owner}, flow_json FROM {table}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, flow_id, flow_json) in rows {
            let mut flow: serde_json::Value = match serde_json::from_str(&flow_json) {
                Ok(flow) => flow,
                Err(error) => {
                    warn!("v221: {table} row {id} holds unreadable flow JSON, left as it is: {error}");
                    continue;
                }
            };
            if tentagraf_saved_flow(&flow_id, &mut flow) {
                conn.execute(
                    &format!("UPDATE {table} SET flow_json = ?2 WHERE id = ?1"),
                    rusqlite::params![id, serde_json::to_string(&flow)?],
                )?;
            }
        }
    }
    Ok(())
}

/// The v221 rewrite of one stored graph of the flow `flow_id`; true when
/// anything changed. Only the two factory RAG flows (and their versions) are
/// rewritten: an operator's own flow holding a removed block is theirs to
/// change, and validation names the block.
fn tentagraf_saved_flow(flow_id: &str, flow: &mut serde_json::Value) -> bool {
    let rewired = flow_id == RAG_INGEST_FLOW_ID && tentagraf_ingest_flow(flow);
    let timed = flow_id == RAG_INGEST_FLOW_ID && tentagraf_openie_timeout(flow);
    let searched = flow_id == RAG_AGENTIC_FLOW_ID && tentagraf_search_flow(flow);
    let reserved = flow_id == RAG_AGENTIC_FLOW_ID && tentagraf_rerank_reserve(flow);
    let carried = flow_id == RAG_AGENTIC_FLOW_ID && research_failure_carried_over(flow);
    let split = flow_id == RAG_AGENTIC_FLOW_ID && subquery_search_loop(flow);
    rewired || timed || searched || reserved || carried || split
}

/// The research agent the factory search flow names.
const RAG_RESEARCH_AGENT_ID: &str = "00000000-0000-4000-8000-00000000009a";

/// The sub-query agent the factory search flow's loop entry names.
const RAG_SUBQUERIES_AGENT_ID: &str = "00000000-0000-4000-8000-00000000009f";

/// The one reranker of a saved search flow states the TentaGraf reserve the
/// factory graph states, each setting only where it is absent: a value the
/// operator set stays, and a graph with several rerankers is not guessed at.
fn tentagraf_rerank_reserve(flow: &mut serde_json::Value) -> bool {
    let Some(nodes) = flow.get_mut("nodes").and_then(|n| n.as_array_mut()) else {
        return false;
    };
    let mut rerankers = nodes.iter_mut().filter(|node| node_type(node) == Some("reranker"));
    let (Some(node), None) = (rerankers.next(), rerankers.next()) else {
        return false;
    };
    let Some(config) = node.get_mut("config").and_then(|c| c.as_object_mut()) else {
        return false;
    };
    let mut changed = false;
    for (key, value) in [("tentagraf_reserve", 2), ("tentagraf_reserve_rank", 5)] {
        if !config.contains_key(key) {
            config.insert(key.into(), serde_json::json!(value));
            changed = true;
        }
    }
    changed
}

/// The research agent's block carries a failed run over (`on_error =
/// continue`): the answer is written from the fragments found before it
/// instead of the turn failing. Only a block that has never carried the
/// setting changes.
fn research_failure_carried_over(flow: &mut serde_json::Value) -> bool {
    let Some(nodes) = flow.get_mut("nodes").and_then(|n| n.as_array_mut()) else {
        return false;
    };
    let mut changed = false;
    for node in nodes {
        if node_type(node) != Some("agent") {
            continue;
        }
        let Some(config) = node.get_mut("config").and_then(|c| c.as_object_mut()) else {
            continue;
        };
        if config.get("agent_id").and_then(|v| v.as_str()) == Some(RAG_RESEARCH_AGENT_ID)
            && !config.contains_key("on_error")
        {
            config.insert("on_error".into(), serde_json::json!("continue"));
            changed = true;
        }
    }
    changed
}

/// The search of a saved search flow becomes the factory's sub-query loop: a
/// `rag_subqueries` entry in front of `embeddings` → `vector` search →
/// `reranker` → `rag_accumulate`, the four joined into one loop region with
/// the back edge from `rag_accumulate` to the entry. Like the ingest rewiring
/// it happens only where it is plainly safe: no loop entry yet, exactly one
/// such chain, each link the only edge between its two blocks, nothing else
/// feeding or fed by the chain except one edge into `embeddings` (moved to
/// the entry) and the edges out of `rag_accumulate`, and none of the blocks
/// in a region. Anything else is left as the operator built it.
fn subquery_search_loop(flow: &mut serde_json::Value) -> bool {
    const FROM: [&str; 3] = ["from_node", "from", "source"];
    const TO: [&str; 3] = ["to_node", "to", "target"];
    let Some(nodes) = flow.get("nodes").and_then(|n| n.as_array()) else {
        return false;
    };
    if nodes.iter().any(|node| node_type(node) == Some("rag_subqueries")) {
        return false;
    }
    let edges: Vec<serde_json::Value> = flow
        .get("edges")
        .and_then(|e| e.as_array())
        .cloned()
        .unwrap_or_default();
    let is_back = |edge: &serde_json::Value| edge.get("kind").and_then(|v| v.as_str()) == Some("loop_back");
    fn only<'a>(nodes: &'a [serde_json::Value], kind: &str) -> Option<&'a serde_json::Value> {
        let mut found = nodes.iter().filter(|node| node_type(node) == Some(kind));
        match (found.next(), found.next()) {
            (Some(node), None) => Some(node),
            _ => None,
        }
    }
    // The block feeding `id`, when exactly one edge enters it.
    fn single_producer<'a>(
        nodes: &'a [serde_json::Value],
        edges: &[serde_json::Value],
        id: &str,
    ) -> Option<&'a serde_json::Value> {
        let mut into = edges.iter().filter(|edge| edge_end(edge, TO) == Some(id));
        let edge = match (into.next(), into.next()) {
            (Some(edge), None) => edge,
            _ => return None,
        };
        let from = edge_end(edge, FROM)?;
        nodes.iter().find(|node| node_id(node) == Some(from))
    }
    let Some(accumulate) = only(nodes, "rag_accumulate") else {
        return false;
    };
    let Some(accumulate_id) = node_id(accumulate) else {
        return false;
    };
    // The chain from `rag_accumulate` back to `embeddings`, each block the
    // single producer of the next.
    let producer_of = |id: &str| single_producer(nodes, &edges, id);
    let Some(rerank) = producer_of(accumulate_id).filter(|n| node_type(n) == Some("reranker")) else {
        return false;
    };
    let Some(rerank_id) = node_id(rerank) else {
        return false;
    };
    let Some(retrieve) = producer_of(rerank_id).filter(|node| {
        node_type(node) == Some("vector")
            && node
                .get("config")
                .and_then(|c| c.get("op"))
                .and_then(|v| v.as_str())
                == Some("search")
    }) else {
        return false;
    };
    let Some(retrieve_id) = node_id(retrieve) else {
        return false;
    };
    let Some(embed) = producer_of(retrieve_id).filter(|n| node_type(n) == Some("embeddings")) else {
        return false;
    };
    let Some(embed_id) = node_id(embed) else {
        return false;
    };
    let chain = [embed_id, retrieve_id, rerank_id, accumulate_id];
    let in_chain = |id: Option<&str>| id.is_some_and(|id| chain.contains(&id));
    let in_region = |node: &serde_json::Value| node.get("region").is_some_and(|r| !r.is_null());
    if nodes
        .iter()
        .any(|node| in_chain(node_id(node)) && in_region(node))
    {
        return false;
    }
    if edges.iter().any(|edge| {
        is_back(edge) && (in_chain(edge_end(edge, FROM)) || in_chain(edge_end(edge, TO)))
    }) {
        return false;
    }
    // Every edge out of the first three blocks is a link of the chain.
    let links_out = |id: &str| edges.iter().filter(|edge| edge_end(edge, FROM) == Some(id)).count();
    if [embed_id, retrieve_id, rerank_id].iter().any(|id| links_out(id) != 1) {
        return false;
    }
    let mut into_embed = edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| edge_end(edge, TO) == Some(embed_id));
    let feed = match (into_embed.next(), into_embed.next()) {
        (Some((at, edge)), None) if !in_chain(edge_end(edge, FROM)) => at,
        _ => return false,
    };

    let taken = |id: &str| nodes.iter().any(|node| node_id(node) == Some(id));
    let entry_id = std::iter::once("subqueries".to_string())
        .chain((2..).map(|n| format!("subqueries_{n}")))
        .find(|id| !taken(id))
        .unwrap_or_else(|| "subqueries".to_string());
    let region_taken = |region: &str| {
        nodes
            .iter()
            .any(|node| node.get("region").and_then(|r| r.as_str()) == Some(region))
    };
    let region = std::iter::once("search".to_string())
        .chain((2..).map(|n| format!("search_{n}")))
        .find(|region| !region_taken(region))
        .unwrap_or_else(|| "search".to_string());
    let position = embed.get("position");
    let coord = |axis: &str| {
        position
            .and_then(|p| p.get(axis))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
    };
    let entry = serde_json::json!({
        "id": entry_id,
        "type": "rag_subqueries",
        "label": "Rozbicie pytania (agent)",
        "region": region,
        "config": {"agent_id": RAG_SUBQUERIES_AGENT_ID, "loop_max_iterations": 4},
        "position": {"x": coord("x"), "y": coord("y") - 200.0}
    });
    let chain: Vec<String> = chain.iter().map(|id| id.to_string()).collect();
    let embed_id = embed_id.to_string();
    let accumulate_id = accumulate_id.to_string();

    let mut new_nodes = nodes.clone();
    for node in &mut new_nodes {
        if node_id(node).is_some_and(|id| chain.iter().any(|c| c == id)) {
            node["region"] = serde_json::json!(region);
        }
    }
    new_nodes.push(entry);
    let mut new_edges = edges;
    let feed_edge = &mut new_edges[feed];
    for key in TO {
        if feed_edge.get(key).is_some() {
            feed_edge[key] = serde_json::json!(entry_id);
        }
    }
    feed_edge["to_port"] = serde_json::json!("in");
    new_edges.push(serde_json::json!({
        "from_node": entry_id,
        "to_node": embed_id,
        "from_port": "full",
        "to_port": "in",
        "data_type": "text"
    }));
    new_edges.push(serde_json::json!({
        "from_node": accumulate_id,
        "to_node": entry_id,
        "from_port": "full",
        "to_port": "in",
        "data_type": "any",
        "kind": "loop_back"
    }));
    flow["nodes"] = serde_json::Value::Array(new_nodes);
    flow["edges"] = serde_json::Value::Array(new_edges);
    true
}

/// The call deadline the factory ingest flow gave `tentagraf_openie` before a
/// reasoning model needed longer, and the one it gives now.
const OPENIE_SEEDED_TIMEOUT_SECS: u64 = 600;
const OPENIE_TIMEOUT_SECS: u64 = 1000;

/// Every `tentagraf_openie` block still holding the deadline the factory flow
/// wrote gets the new one; a deadline the operator chose stays.
fn tentagraf_openie_timeout(flow: &mut serde_json::Value) -> bool {
    let Some(nodes) = flow.get_mut("nodes").and_then(|n| n.as_array_mut()) else {
        return false;
    };
    let mut changed = false;
    for node in nodes {
        if node_type(node) != Some("tentagraf_openie") {
            continue;
        }
        let Some(config) = node.get_mut("config").and_then(|c| c.as_object_mut()) else {
            continue;
        };
        if config.get("call_timeout_secs").and_then(|v| v.as_u64()) == Some(OPENIE_SEEDED_TIMEOUT_SECS) {
            config.insert("call_timeout_secs".into(), serde_json::json!(OPENIE_TIMEOUT_SECS));
            changed = true;
        }
    }
    changed
}

/// Endpoint of a stored edge under any of the names `FlowEdge` accepts.
fn edge_end<'a>(edge: &'a serde_json::Value, names: [&str; 3]) -> Option<&'a str> {
    names.iter().find_map(|name| edge.get(*name).and_then(|v| v.as_str()))
}

fn node_type(node: &serde_json::Value) -> Option<&str> {
    node.get("type").and_then(|v| v.as_str())
}

fn node_id(node: &serde_json::Value) -> Option<&str> {
    node.get("id").and_then(|v| v.as_str())
}

/// An ingest graph holding the removed graph blocks gets the TentaGraf chain
/// instead: the old blocks and their edges go, and `tentagraf_openie` →
/// `tentagraf_build` stand behind the one `store` block, as in the factory
/// flow. Everything else the operator changed stays. The rewrite happens only
/// where it is plainly safe - the removed blocks fed nothing but each other,
/// none sits in a loop region, and there is exactly one `store` outside a
/// region; otherwise the graph is left alone and validation names the removed
/// block and the way back to the factory version. A graph that already has
/// the TentaGraf blocks only loses the removed ones.
fn tentagraf_ingest_flow(flow: &mut serde_json::Value) -> bool {
    const FROM: [&str; 3] = ["from_node", "from", "source"];
    const TO: [&str; 3] = ["to_node", "to", "target"];
    let Some(nodes) = flow.get("nodes").and_then(|n| n.as_array()) else {
        return false;
    };
    let retired: Vec<String> = nodes
        .iter()
        .filter(|node| {
            node_type(node).is_some_and(|t| RETIRED_PROJECT_GRAPH_NODE_TYPES.contains(&t))
        })
        .filter_map(|node| node_id(node).map(str::to_string))
        .collect();
    if retired.is_empty() {
        return false;
    }
    let is_retired = |id: Option<&str>| id.is_some_and(|id| retired.iter().any(|r| r == id));
    let in_region = |node: &serde_json::Value| node.get("region").is_some_and(|r| !r.is_null());
    if nodes
        .iter()
        .any(|node| is_retired(node_id(node)) && in_region(node))
    {
        return false;
    }
    let edges: Vec<serde_json::Value> = flow
        .get("edges")
        .and_then(|e| e.as_array())
        .cloned()
        .unwrap_or_default();
    let feeds_a_live_block = edges
        .iter()
        .any(|edge| is_retired(edge_end(edge, FROM)) && !is_retired(edge_end(edge, TO)));
    if feeds_a_live_block {
        return false;
    }
    let has_tentagraf = nodes.iter().any(|node| {
        matches!(node_type(node), Some("tentagraf_openie" | "tentagraf_build"))
    });
    let stores: Vec<&serde_json::Value> = nodes
        .iter()
        .filter(|node| node_type(node) == Some("store") && !in_region(node))
        .collect();
    let store = match stores.as_slice() {
        [store] => Some(*store),
        _ => None,
    };
    if !has_tentagraf && store.is_none() {
        return false;
    }
    let chain = store.filter(|_| !has_tentagraf).and_then(|store| {
        let store_id = node_id(store)?.to_string();
        let taken = |id: &str| nodes.iter().any(|node| node_id(node) == Some(id));
        let free_id = |base: &str| {
            std::iter::once(base.to_string())
                .chain((2..).map(|n| format!("{base}_{n}")))
                .find(|id| !taken(id))
                .unwrap_or_else(|| base.to_string())
        };
        let position = store.get("position");
        let coord = |axis: &str| {
            position
                .and_then(|p| p.get(axis))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        };
        Some((
            store_id,
            free_id("tentagraf_openie"),
            free_id("tentagraf_build"),
            coord("x"),
            coord("y"),
        ))
    });

    let kept_nodes: Vec<serde_json::Value> = nodes
        .iter()
        .filter(|node| !is_retired(node_id(node)))
        .cloned()
        .collect();
    let mut kept_edges: Vec<serde_json::Value> = edges
        .into_iter()
        .filter(|edge| !is_retired(edge_end(edge, FROM)) && !is_retired(edge_end(edge, TO)))
        .collect();
    let mut new_nodes = kept_nodes;
    if let Some((store_id, openie_id, build_id, x, y)) = chain {
        new_nodes.extend(tentagraf_ingest_nodes(&openie_id, &build_id, x, y));
        for (from, to) in [(store_id.as_str(), openie_id.as_str()), (openie_id.as_str(), build_id.as_str())] {
            kept_edges.push(serde_json::json!({
                "from_node": from,
                "to_node": to,
                "from_port": "full",
                "to_port": "in",
                "data_type": "json"
            }));
        }
    }
    flow["nodes"] = serde_json::Value::Array(new_nodes);
    flow["edges"] = serde_json::Value::Array(kept_edges);
    true
}

/// The factory search flow's retrieval block takes part in the TentaGraf
/// search, as the factory graph's does. Only the one dense search over
/// `passages` that has never carried the `tentagraf` setting changes; an
/// operator who set it (even to false) decided, and a graph with several such
/// searches is not guessed at.
fn tentagraf_search_flow(flow: &mut serde_json::Value) -> bool {
    let Some(nodes) = flow.get_mut("nodes").and_then(|n| n.as_array_mut()) else {
        return false;
    };
    let mut retrieval = nodes.iter_mut().filter(|node| {
        node_type(node) == Some("vector")
            && node.get("config").is_some_and(|config| {
                config.get("op").and_then(|v| v.as_str()) == Some("search")
                    && config.get("namespace").and_then(|v| v.as_str()) == Some("passages")
                    && config.get("tentagraf").is_none()
            })
    });
    let (Some(node), None) = (retrieval.next(), retrieval.next()) else {
        return false;
    };
    let Some(config) = node.get_mut("config").and_then(|c| c.as_object_mut()) else {
        return false;
    };
    config.insert("tentagraf".into(), serde_json::Value::Bool(true));
    config
        .entry("tentagraf_filter_agent_id")
        .or_insert_with(|| serde_json::json!(TENTAGRAF_FILTER_AGENT_ID));
    config
        .entry("tentagraf_weight")
        .or_insert_with(|| serde_json::json!(0.5));
    true
}

/// v223 - "Magazyn danych", the S3 object storage app (SUM/lakehouse/
/// PLAN-LH01-TENTAFLOW-S3.md section 6.2). `s3_buckets` and `s3_access_keys`
/// replicate through the ledger (`core.s3_bucket`, `core.s3_access_key`, whole
/// row as JSON, kept only on nodes that host the instance); neither holds a
/// secret. `s3_access_key_secrets` is local and travels sealed per recipient
/// over `SharedSecretsSync`. Bucket ACLs are `resource_permissions` rows with
/// `resource_type = 's3_bucket'`. Times are milliseconds.
const S3_STORAGE: &str = r#"
CREATE TABLE IF NOT EXISTS s3_buckets (
    instance_id            TEXT NOT NULL,
    bucket                 TEXT NOT NULL CHECK(length(bucket) BETWEEN 3 AND 63),
    bucket_id              TEXT NOT NULL,
    org_id                 TEXT NOT NULL,
    owner_kind             TEXT NOT NULL CHECK(owner_kind IN ('user','key')),
    owner_id               TEXT NOT NULL,
    project_id             TEXT,
    created_at             INTEGER NOT NULL,
    versioning             TEXT NOT NULL DEFAULT 'off' CHECK(versioning IN ('off','enabled','suspended')),
    object_lock_enabled    INTEGER NOT NULL DEFAULT 0 CHECK(object_lock_enabled IN (0,1)),
    default_retention_json TEXT,
    lifecycle_json         TEXT,
    policy_json            TEXT,
    cors_json              TEXT,
    sse_default            TEXT NOT NULL DEFAULT 'none' CHECK(sse_default IN ('none','sse-s3')),
    quota_bytes            INTEGER,
    quota_objects          INTEGER,
    tags_json              TEXT,
    home_node              TEXT NOT NULL,
    replica_node           TEXT,
    generation             INTEGER NOT NULL DEFAULT 1,
    updated_at             INTEGER NOT NULL,
    PRIMARY KEY (instance_id, bucket)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_s3_buckets_bucket_id ON s3_buckets(bucket_id);

CREATE TABLE IF NOT EXISTS s3_access_keys (
    access_key_id TEXT PRIMARY KEY,
    instance_id   TEXT NOT NULL,
    org_id        TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK(kind IN ('user','project','service','console')),
    user_id       TEXT,
    project_id    TEXT,
    api_key_uid   TEXT,
    name          TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 64),
    scope_json    TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(scope_json) AND json_type(scope_json) = 'object'),
    status        TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','inactive')),
    created_at    INTEGER NOT NULL,
    created_by    TEXT NOT NULL,
    expires_at    INTEGER,
    last_used_at  INTEGER,
    updated_at    INTEGER NOT NULL,
    CHECK(kind = 'service' OR user_id IS NOT NULL),
    CHECK(kind <> 'service' OR api_key_uid IS NOT NULL),
    CHECK(kind <> 'project' OR project_id IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS idx_s3_access_keys_instance ON s3_access_keys(instance_id);

CREATE TABLE IF NOT EXISTS s3_access_key_secrets (
    access_key_id    TEXT PRIMARY KEY,
    instance_id      TEXT NOT NULL,
    org_id           TEXT NOT NULL,
    encrypted_secret TEXT NOT NULL,
    set_at_ms        INTEGER NOT NULL
);
"#;

/// v224 - plan decision P4 (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md): a
/// bucket may hold COMPLIANCE retention only when an administrator marked it
/// as an archive without personal data, since COMPLIANCE cannot be shortened
/// and would block erasure under GDPR art. 17. Replicated with the row.
const S3_BUCKET_COMPLIANCE_ARCHIVE: &str = r#"
ALTER TABLE s3_buckets ADD COLUMN compliance_archive INTEGER NOT NULL DEFAULT 0
    CHECK(compliance_archive IN (0,1));
"#;

/// v238 - what a publish to a TentaBus topic needs beyond its `acks` level
/// (owner decision R3, 17.12.2026). `majority`: success only once a majority
/// of every replica the topic is configured with holds the record, never
/// fewer because the in-sync set shrank - the default for every topic,
/// existing ones included. `available`: the earlier rule, where at two
/// replicas a lone leader may acknowledge (a write that can be lost when the
/// nodes reconnect after a network split).
const BUS_TOPIC_ACK_GUARANTEE: &str = r#"
ALTER TABLE bus_topics ADD COLUMN ack_guarantee TEXT NOT NULL DEFAULT 'majority'
    CHECK(ack_guarantee IN ('majority','available'));
"#;

/// v239 - what this node still has to erase (TB-08 F5). Every table is local
/// and never replicated: each node clears its own data and keeps its own
/// account of it.
///
/// `bus_topic_erasures`: deleted topic incarnations whose log, groups, keys and
/// statistics are still here. Written in the transaction that removes the topic
/// row, whoever removed it, and keyed by the removed generation, so a topic
/// created again under the name is never mistaken for the deleted one. `deleted_at_ms`
/// is when the topic was deleted, whenever this node heard of it: rows other
/// nodes counted later in the shared statistics may be of a newer topic.
/// `announce_json` is the removed row while the other nodes are still to be told
/// of the delete, so a node that stops between the two tells them later.
///
/// `org_erasures`: one row per deleted organization, written with the status
/// `deleted`. It stays after the work is done as the node's account of it.
/// `writes_ended`: nothing here writes rows of the organization any more.
/// `counting` is set while a step removes data (a `target_id` of the table below,
/// or empty for what the node keeps itself) and cleared with the count of it, so
/// a step cut off in between is known not to have been counted.
///
/// `org_erasure_databases`: the PostgreSQL databases this node may have written
/// rows of the organization to, copied (secrets still sealed) before the
/// bridges that name them are removed.
const ERASURE_JOBS: &str = r#"
CREATE TABLE IF NOT EXISTS bus_topic_erasures (
    instance_id        TEXT NOT NULL,
    org_id             TEXT NOT NULL,
    topic              TEXT NOT NULL,
    generation         INTEGER NOT NULL,
    deleted_at_ms      INTEGER NOT NULL,
    requested_at_ms    INTEGER NOT NULL,
    announce_json      TEXT,
    local_done         INTEGER NOT NULL DEFAULT 0,
    attempts           INTEGER NOT NULL DEFAULT 0,
    next_attempt_at_ms INTEGER NOT NULL DEFAULT 0,
    last_error         TEXT,
    PRIMARY KEY (instance_id, org_id, topic)
);
CREATE TABLE IF NOT EXISTS org_erasures (
    org_id             TEXT PRIMARY KEY NOT NULL,
    org_name           TEXT NOT NULL,
    request_id         TEXT NOT NULL,
    requested_by       TEXT,
    requested_on_node  TEXT NOT NULL,
    requested_at_ms    INTEGER NOT NULL,
    state              TEXT NOT NULL DEFAULT 'pending'
                       CHECK (state IN ('pending', 'done')),
    attempts           INTEGER NOT NULL DEFAULT 0,
    next_attempt_at_ms INTEGER NOT NULL DEFAULT 0,
    last_error         TEXT,
    removed_json       TEXT NOT NULL DEFAULT '{}',
    writes_ended       INTEGER NOT NULL DEFAULT 0,
    counting           TEXT,
    finished_at_ms     INTEGER
);
CREATE TABLE IF NOT EXISTS org_erasure_databases (
    org_id          TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    kind            TEXT NOT NULL CHECK (kind IN ('journal', 'statistics')),
    managed         INTEGER NOT NULL CHECK (managed IN (0, 1)),
    label           TEXT NOT NULL,
    bridge_json     TEXT NOT NULL,
    secrets_json    TEXT NOT NULL,
    state           TEXT NOT NULL DEFAULT 'pending'
                    CHECK (state IN ('pending', 'done', 'confirmed')),
    rows_deleted    INTEGER NOT NULL DEFAULT 0,
    rows_at_least   INTEGER NOT NULL DEFAULT 0,
    last_error      TEXT,
    confirmed_by    TEXT,
    confirmed_at_ms INTEGER,
    PRIMARY KEY (org_id, target_id)
);
"#;

/// v225 - keys of an S3 instance (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md
/// sections 7.5 and 7.6, S3-6): `kek` wraps the data keys of SSE-S3 objects,
/// `sts` signs the session credentials of STS AssumeRole. Local like
/// `s3_access_key_secrets`: the key is sealed with this node's settings cipher
/// and travels sealed per recipient over `SharedSecretsSync`, only to nodes
/// that host the instance. A rotated KEK gets `retired_at` and is kept (old
/// data keys are re-wrapped in the background, never deleted with it).
const S3_INSTANCE_KEYS: &str = r#"
CREATE TABLE IF NOT EXISTS s3_instance_keys (
    instance_id   TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK(kind IN ('kek','sts')),
    key_id        TEXT NOT NULL CHECK(length(key_id) BETWEEN 1 AND 64),
    encrypted_key TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    retired_at    INTEGER,
    PRIMARY KEY (instance_id, kind, key_id)
);
"#;

/// v232 - after the second and third audits of S3-6
/// (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md, owner decisions P13, P17 and
/// findings N4, N27, N29). All local, never replicated.
/// `s3_removed_instances`: an instance removed on this node; its keys stay in
/// `s3_instance_keys` ("keys of a removed instance") until an administrator of
/// that organization exports and purges them. `org_trusted` 1: the
/// organization is the one the instance was installed in, recorded when it
/// was removed; a row that does not vouch for it stays 0, and only platform
/// administrators see its keys. `s3_removed_instance_purges`: the removed
/// instances whose keys an administrator purged; each node sends the list to
/// its peers, which purge their copies too. `s3_host_announcements`: the
/// first time this node saw a node announce itself as a host of an instance
/// (a `__s3_node/<node>` settings row), so the console can warn. The hosts
/// known before this migration are recorded with `seen_at` 0: they are not
/// news, and a warning about each of them would bury a real one.
const S3_REMOVED_INSTANCES_AND_HOST_ANNOUNCEMENTS: &str = r#"
CREATE TABLE IF NOT EXISTS s3_removed_instances (
    instance_id TEXT PRIMARY KEY,
    org_id      TEXT NOT NULL,
    removed_at  INTEGER NOT NULL,
    org_trusted INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS s3_removed_instance_purges (
    instance_id TEXT PRIMARY KEY,
    purged_at   INTEGER NOT NULL,
    purged_by   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS s3_host_announcements (
    instance_id TEXT NOT NULL,
    node_id     TEXT NOT NULL,
    seen_at     INTEGER NOT NULL,
    PRIMARY KEY (instance_id, node_id)
);
INSERT OR IGNORE INTO s3_host_announcements (instance_id, node_id, seen_at)
    SELECT addon_id, substr(key, 11), 0 FROM addon_config
    WHERE substr(key, 1, 10) = '__s3_node/' AND length(key) > 10;
"#;

/// v240 - the cluster mode of an S3 instance (SUM/lakehouse/
/// PLAN-LH01-TENTAFLOW-S3.md, stage S3-8, findings N36, N39).
/// `token`: the listing token key, shared by the hosts of an instance.
/// `registered_at` orders two registrations of one bucket name made apart;
/// the losing row waits in `s3_bucket_contenders`. Bucket grants are bound to
/// the registration (`<instance>|id:<bucket id>`), not to the name, so a
/// bucket never inherits the grants of another one with its name; a grant on
/// a name nothing is registered under has no bucket to follow and goes.
/// `s3_pending_key_purges`: a purge of a removed instance's keys a peer
/// asked for, carried out after a grace period unless it is stopped.
/// `s3_outbox_audits`: the last audit entry each bucket's outbox delivered.
/// `s3_deleted_keys`: the ids of deleted access keys, which no row another node
/// still holds brings back; `status_version` orders the changes of a key's
/// status over all nodes.
fn s3_cluster(tx: &Connection) -> Result<()> {
    tx.execute_batch(S3_CLUSTER)?;
    s3_grants_by_bucket_id(tx)
}

/// The grants of a bucket named by its name go over to its id. A database may
/// hold one grant under both (review S3-8-1 B3): equal ones become one, and
/// where they differ the denial stays. What is merged that way, or goes
/// because nothing is registered under the name here, is audited.
fn s3_grants_by_bucket_id(tx: &Connection) -> Result<()> {
    use rusqlite::OptionalExtension;
    type Grant = (i64, String, String, String, String, String);
    let named: Vec<Grant> = tx
        .prepare(
            "SELECT id, resource_id, subject_type, subject_id, action, access_level \
             FROM resource_permissions \
             WHERE resource_type = 's3_bucket' AND instr(resource_id, '|id:') = 0 ORDER BY id",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (id, name, subject_type, subject_id, action, level) in named {
        let target: Option<(String, String)> = tx
            .query_row(
                "SELECT instance_id, bucket_id FROM s3_buckets \
                 WHERE instance_id || '|' || bucket = ?1",
                [&name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let audit = |what: &str, held: Option<&str>| {
            crate::db::repository::log_audit_conn(
                tx,
                None,
                name.split_once('|').map(|(instance, _)| instance),
                what,
                Some(&format!("s3_bucket:{name}")),
                Some(
                    &serde_json::json!({
                        "subject_type": subject_type,
                        "subject_id": subject_id,
                        "action": action,
                        "by_name": level,
                        "by_id": held,
                        "kept": held.map(|_| "deny"),
                    })
                    .to_string(),
                ),
                None,
                None,
            )
        };
        let Some((instance_id, bucket_id)) = target else {
            audit("s3.bucket.acl_dropped", None)?;
            tx.execute("DELETE FROM resource_permissions WHERE id = ?1", [id])?;
            continue;
        };
        let target = format!("{instance_id}|id:{bucket_id}");
        let held: Option<(i64, String)> = tx
            .query_row(
                "SELECT id, access_level FROM resource_permissions \
                 WHERE resource_type = 's3_bucket' AND resource_id = ?1 AND subject_type = ?2 \
                   AND subject_id = ?3 AND action = ?4",
                [&target, &subject_type, &subject_id, &action],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match held {
            None => {
                tx.execute(
                    "UPDATE resource_permissions SET resource_id = ?2 WHERE id = ?1",
                    rusqlite::params![id, target],
                )?;
            }
            Some((held_id, held_level)) => {
                if held_level != level {
                    audit("s3.bucket.acl_merged", Some(&held_level))?;
                    tx.execute(
                        "UPDATE resource_permissions SET access_level = 'deny' WHERE id = ?1",
                        [held_id],
                    )?;
                }
                tx.execute("DELETE FROM resource_permissions WHERE id = ?1", [id])?;
            }
        }
    }
    Ok(())
}

const S3_CLUSTER: &str = r#"
CREATE TABLE s3_instance_keys_new (
    instance_id   TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK(kind IN ('kek','sts','token')),
    key_id        TEXT NOT NULL CHECK(length(key_id) BETWEEN 1 AND 64),
    encrypted_key TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    retired_at    INTEGER,
    PRIMARY KEY (instance_id, kind, key_id)
);
INSERT INTO s3_instance_keys_new
    (instance_id, kind, key_id, encrypted_key, created_at, retired_at)
    SELECT instance_id, kind, key_id, encrypted_key, created_at, retired_at
    FROM s3_instance_keys;
DROP TABLE s3_instance_keys;
ALTER TABLE s3_instance_keys_new RENAME TO s3_instance_keys;

ALTER TABLE s3_buckets ADD COLUMN registered_at INTEGER NOT NULL DEFAULT 0;
UPDATE s3_buckets SET registered_at = created_at;
CREATE TABLE IF NOT EXISTS s3_bucket_contenders (
    bucket_id   TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL,
    bucket      TEXT NOT NULL,
    row_json    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_s3_bucket_contenders_name
    ON s3_bucket_contenders(instance_id, bucket);
DELETE FROM core_resource_versions WHERE resource_type = 'core.s3_bucket';

CREATE TABLE IF NOT EXISTS s3_pending_key_purges (
    instance_id  TEXT PRIMARY KEY,
    from_node    TEXT NOT NULL,
    requested_at INTEGER NOT NULL,
    delete_after INTEGER NOT NULL,
    stopped_at   INTEGER,
    stopped_by   TEXT
);
CREATE TABLE IF NOT EXISTS s3_outbox_audits (
    instance_id TEXT NOT NULL,
    bucket_id   TEXT NOT NULL,
    last_seq    INTEGER NOT NULL,
    last_seal   TEXT NOT NULL,
    PRIMARY KEY (instance_id, bucket_id)
);
ALTER TABLE s3_access_keys ADD COLUMN status_version TEXT NOT NULL DEFAULT '';
CREATE TABLE IF NOT EXISTS s3_deleted_keys (
    access_key_id TEXT PRIMARY KEY,
    instance_id   TEXT NOT NULL,
    org_id        TEXT NOT NULL,
    deleted_at    INTEGER NOT NULL
);
"#;

/// v216 - TentaBus bridges to external brokers (SUM/tentabus/PLAN-M5-MOSTKI.md
/// section 13). `bus_bridges` is the replicated configuration (never a secret);
/// `bus_bridge_secrets` is local only and travels sealed over
/// `SharedSecretsSync`, a NULL `encrypted_value` being a cleared tombstone.
/// `bus_field_policies` is rebuilt so a rule can name a general API key
/// (`subject_type = 'api_key'`); all twelve columns, including the two v206
/// columns with their JSON-array checks, are copied.
const BUS_BRIDGES: &str = r#"
CREATE TABLE IF NOT EXISTS bus_bridges (
    instance_id   TEXT NOT NULL,
    org_id        TEXT NOT NULL,
    bridge_id     TEXT NOT NULL,
    name          TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 48),
    kind          TEXT NOT NULL CHECK(kind IN ('kafka','mqtt','amqp')),
    enabled       INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0,1)),
    environment   TEXT NOT NULL CHECK(environment IN ('dev','test','prod')),
    endpoint_json TEXT NOT NULL CHECK(json_valid(endpoint_json) AND json_type(endpoint_json) = 'object'),
    tls_json      TEXT NOT NULL CHECK(json_valid(tls_json) AND json_type(tls_json) = 'object'),
    auth_json     TEXT NOT NULL CHECK(json_valid(auth_json) AND json_type(auth_json) = 'object'),
    limits_json   TEXT CHECK(limits_json IS NULL OR (json_valid(limits_json) AND json_type(limits_json) = 'object')),
    routes_json   TEXT NOT NULL CHECK(json_valid(routes_json) AND json_type(routes_json) = 'array'),
    key_uid       TEXT NOT NULL,
    created_by    TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    generation    INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (instance_id, org_id, bridge_id),
    UNIQUE (instance_id, org_id, name)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_bus_bridges_key ON bus_bridges(key_uid);

CREATE TABLE IF NOT EXISTS bus_bridge_secrets (
    instance_id     TEXT NOT NULL,
    org_id          TEXT NOT NULL,
    bridge_id       TEXT NOT NULL,
    name            TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 40),
    encrypted_value TEXT,
    hlc_wall_ms     INTEGER NOT NULL,
    hlc_logical     INTEGER NOT NULL,
    hlc_node        TEXT NOT NULL,
    updated_by      TEXT,
    PRIMARY KEY (instance_id, org_id, bridge_id, name)
);

DROP INDEX IF EXISTS idx_bus_field_policies_lookup;
DROP TABLE IF EXISTS bus_field_policies_new;
CREATE TABLE bus_field_policies_new (
    instance_id           TEXT NOT NULL,
    org_id                TEXT NOT NULL,
    topic                 TEXT NOT NULL,
    subject_type          TEXT NOT NULL CHECK(subject_type IN ('user','group','addon','api_key','any')),
    subject_id            TEXT NOT NULL,
    direction             TEXT NOT NULL CHECK(direction IN ('write','read')),
    fields_json           TEXT NOT NULL,
    required_fields_json  TEXT,
    created_at_ms         INTEGER NOT NULL,
    updated_at_ms         INTEGER NOT NULL,
    masked_fields_json    TEXT
        CHECK(masked_fields_json IS NULL OR (json_valid(masked_fields_json) AND json_type(masked_fields_json) = 'array')),
    hashed_fields_json    TEXT
        CHECK(hashed_fields_json IS NULL OR (json_valid(hashed_fields_json) AND json_type(hashed_fields_json) = 'array')),
    PRIMARY KEY (instance_id, org_id, topic, subject_type, subject_id, direction)
);
INSERT INTO bus_field_policies_new
    SELECT instance_id, org_id, topic, subject_type, subject_id, direction,
           fields_json, required_fields_json, created_at_ms, updated_at_ms,
           masked_fields_json, hashed_fields_json
    FROM bus_field_policies;
DROP TABLE bus_field_policies;
ALTER TABLE bus_field_policies_new RENAME TO bus_field_policies;
CREATE INDEX IF NOT EXISTS idx_bus_field_policies_lookup
    ON bus_field_policies(instance_id, org_id, topic, direction);
"#;

/// v222 - the message journal bridge (SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md
/// sections 3.9 and 3.18): `bus_bridges.kind` may also be `message_log` (one
/// kind, the backend `postgres` or `sqlite` is a setting of the bridge). SQLite
/// cannot change a CHECK, so the table is rebuilt: every row and the unique key
/// index come over unchanged, and `bus_bridge_secrets` (no reference to this
/// table) is not touched. Safe to run again after an attempt that died half way.
const BUS_BRIDGES_MESSAGE_LOG_KIND: &str = r#"
DROP TABLE IF EXISTS bus_bridges_new;
CREATE TABLE bus_bridges_new (
    instance_id   TEXT NOT NULL,
    org_id        TEXT NOT NULL,
    bridge_id     TEXT NOT NULL,
    name          TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 48),
    kind          TEXT NOT NULL CHECK(kind IN ('kafka','mqtt','amqp','message_log')),
    enabled       INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0,1)),
    environment   TEXT NOT NULL CHECK(environment IN ('dev','test','prod')),
    endpoint_json TEXT NOT NULL CHECK(json_valid(endpoint_json) AND json_type(endpoint_json) = 'object'),
    tls_json      TEXT NOT NULL CHECK(json_valid(tls_json) AND json_type(tls_json) = 'object'),
    auth_json     TEXT NOT NULL CHECK(json_valid(auth_json) AND json_type(auth_json) = 'object'),
    limits_json   TEXT CHECK(limits_json IS NULL OR (json_valid(limits_json) AND json_type(limits_json) = 'object')),
    routes_json   TEXT NOT NULL CHECK(json_valid(routes_json) AND json_type(routes_json) = 'array'),
    key_uid       TEXT NOT NULL,
    created_by    TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    generation    INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (instance_id, org_id, bridge_id),
    UNIQUE (instance_id, org_id, name)
);
INSERT INTO bus_bridges_new
    SELECT instance_id, org_id, bridge_id, name, kind, enabled, environment,
           endpoint_json, tls_json, auth_json, limits_json, routes_json,
           key_uid, created_by, created_at_ms, updated_at_ms, generation
    FROM bus_bridges;
DROP TABLE bus_bridges;
ALTER TABLE bus_bridges_new RENAME TO bus_bridges;
CREATE UNIQUE INDEX IF NOT EXISTS idx_bus_bridges_key ON bus_bridges(key_uid);
"#;

/// `bus_bridges.kind` may also be `mllp` (HL7 messages straight from or to a hospital
/// system). The table is rebuilt in the same way as for `message_log`.
const BUS_BRIDGES_MLLP_KIND: &str = r#"
DROP TABLE IF EXISTS bus_bridges_new;
CREATE TABLE bus_bridges_new (
    instance_id   TEXT NOT NULL,
    org_id        TEXT NOT NULL,
    bridge_id     TEXT NOT NULL,
    name          TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 48),
    kind          TEXT NOT NULL CHECK(kind IN ('kafka','mqtt','amqp','message_log','mllp')),
    enabled       INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0,1)),
    environment   TEXT NOT NULL CHECK(environment IN ('dev','test','prod')),
    endpoint_json TEXT NOT NULL CHECK(json_valid(endpoint_json) AND json_type(endpoint_json) = 'object'),
    tls_json      TEXT NOT NULL CHECK(json_valid(tls_json) AND json_type(tls_json) = 'object'),
    auth_json     TEXT NOT NULL CHECK(json_valid(auth_json) AND json_type(auth_json) = 'object'),
    limits_json   TEXT CHECK(limits_json IS NULL OR (json_valid(limits_json) AND json_type(limits_json) = 'object')),
    routes_json   TEXT NOT NULL CHECK(json_valid(routes_json) AND json_type(routes_json) = 'array'),
    key_uid       TEXT NOT NULL,
    created_by    TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    generation    INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (instance_id, org_id, bridge_id),
    UNIQUE (instance_id, org_id, name)
);
INSERT INTO bus_bridges_new
    SELECT instance_id, org_id, bridge_id, name, kind, enabled, environment,
           endpoint_json, tls_json, auth_json, limits_json, routes_json,
           key_uid, created_by, created_at_ms, updated_at_ms, generation
    FROM bus_bridges;
DROP TABLE bus_bridges;
ALTER TABLE bus_bridges_new RENAME TO bus_bridges;
CREATE UNIQUE INDEX IF NOT EXISTS idx_bus_bridges_key ON bus_bridges(key_uid);
"#;

/// The temperature the "Agent Run" harness used to seed on its `llm` node.
const AGENT_RUN_SEEDED_TEMPERATURE: f64 = 0.7;

/// v215 - takes the seeded temperature off the "Agent Run" `llm` node (`m1`).
/// A node value outranks the agent's own temperature, so every agent ran at
/// 0.7 whatever its definition said, and no model ever got the sampling its
/// author recommends. Only the seeded 0.7 on `m1` is removed: any other value
/// there is an operator's choice and stays. A missing row or node is a no-op.
fn unpin_agent_run_temperature(conn: &Connection) -> Result<()> {
    use rusqlite::OptionalExtension;

    let stored: Option<String> = conn
        .query_row(
            "SELECT flow_json FROM flows WHERE id = ?1",
            rusqlite::params![AGENT_RUN_FLOW_ID],
            |r| r.get(0),
        )
        .optional()?;
    let Some(stored) = stored else {
        return Ok(());
    };
    let mut flow: serde_json::Value = match serde_json::from_str(&stored) {
        Ok(flow) => flow,
        Err(_) => return Ok(()),
    };
    let unpinned = flow
        .get_mut("nodes")
        .and_then(|n| n.as_array_mut())
        .and_then(|nodes| {
            nodes.iter_mut().find(|n| {
                n.get("id").and_then(|v| v.as_str()) == Some("m1")
                    && n.get("type").and_then(|v| v.as_str()) == Some("llm")
            })
        })
        .and_then(|node| node.get_mut("config"))
        .and_then(|c| c.as_object_mut())
        .filter(|config| {
            config.get("temperature").and_then(|v| v.as_f64()) == Some(AGENT_RUN_SEEDED_TEMPERATURE)
        })
        .map(|config| config.remove("temperature"))
        .is_some();
    if unpinned {
        conn.execute(
            "UPDATE flows SET flow_json = ?1 WHERE id = ?2",
            rusqlite::params![serde_json::to_string(&flow)?, AGENT_RUN_FLOW_ID],
        )?;
    }
    Ok(())
}

/// v211 - TB-03 service SLA policies (ML 90, ML 91). A policy is a named set of
/// limits and thresholds of one organization; an assignment binds one policy to
/// one service (today only a flow). Both tables replicate through the Sync
/// Ledger as `Organization`-scoped resources, so the foreign key from an
/// assignment to its policy stays INSIDE the feature: the replication applier
/// defers an assignment that arrives before its policy.
///
/// `call_limit` and `call_window_secs` are set together or both NULL: a limit
/// without a window (or the reverse) has no meaning. `ON DELETE RESTRICT` is
/// the backstop of the repository's `policy_in_use` refusal. The target is not
/// a foreign key: a flow row may not have materialized on this node yet.
const SERVICE_SLA_POLICIES: &str = r#"
CREATE TABLE IF NOT EXISTS service_sla_policies (
    id                TEXT PRIMARY KEY,
    org_id            TEXT NOT NULL,
    name              TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 200),
    description       TEXT NOT NULL DEFAULT '' CHECK(length(description) <= 2000),
    max_concurrency   INTEGER CHECK(max_concurrency IS NULL
                          OR (typeof(max_concurrency)='integer' AND max_concurrency BETWEEN 1 AND 1024)),
    max_queue         INTEGER CHECK(max_queue IS NULL
                          OR (typeof(max_queue)='integer' AND max_queue BETWEEN 0 AND 10000)),
    queue_timeout_ms  INTEGER CHECK(queue_timeout_ms IS NULL
                          OR (typeof(queue_timeout_ms)='integer' AND queue_timeout_ms BETWEEN 1 AND 300000)),
    call_limit        INTEGER CHECK(call_limit IS NULL
                          OR (typeof(call_limit)='integer' AND call_limit >= 1)),
    call_window_secs  INTEGER CHECK(call_window_secs IS NULL
                          OR (typeof(call_window_secs)='integer' AND call_window_secs IN (1, 60, 3600, 86400))),
    timeout_ms        INTEGER CHECK(timeout_ms IS NULL
                          OR (typeof(timeout_ms)='integer' AND timeout_ms BETWEEN 100 AND 86400000)),
    latency_p95_ms    INTEGER CHECK(latency_p95_ms IS NULL
                          OR (typeof(latency_p95_ms)='integer' AND latency_p95_ms >= 1)),
    error_rate_pct    INTEGER CHECK(error_rate_pct IS NULL
                          OR (typeof(error_rate_pct)='integer' AND error_rate_pct BETWEEN 1 AND 100)),
    warn_at_pct       INTEGER CHECK(warn_at_pct IS NULL
                          OR (typeof(warn_at_pct)='integer' AND warn_at_pct BETWEEN 1 AND 99)),
    ordering          TEXT NOT NULL DEFAULT 'partition' CHECK(ordering IN ('partition', 'none')),
    created_at_ms     INTEGER NOT NULL,
    updated_at_ms     INTEGER NOT NULL,
    updated_by        TEXT NOT NULL DEFAULT '',
    UNIQUE(org_id, name),
    CHECK((call_limit IS NULL) = (call_window_secs IS NULL))
);

CREATE TABLE IF NOT EXISTS service_sla_assignments (
    target_kind    TEXT NOT NULL CHECK(target_kind IN ('flow')),
    target_id      TEXT NOT NULL CHECK(length(target_id) > 0),
    policy_id      TEXT NOT NULL REFERENCES service_sla_policies(id) ON DELETE RESTRICT,
    org_id         TEXT NOT NULL,
    assigned_at_ms INTEGER NOT NULL,
    assigned_by    TEXT NOT NULL DEFAULT '',
    PRIMARY KEY(target_kind, target_id)
);
CREATE INDEX IF NOT EXISTS idx_service_sla_assignments_policy ON service_sla_assignments(policy_id);
CREATE INDEX IF NOT EXISTS idx_service_sla_assignments_org ON service_sla_assignments(org_id);
"#;

/// v212 - TB-03 node-local SLA evidence. Neither table has a Sync Ledger
/// descriptor: what a node measured about a service is that node's own fact
/// (the limits are counted per node), like `bus_lag_samples` in `tentabus.db`.
///
/// `sla_breaches` holds one row per breach for as long as it lasts; the partial
/// unique index on `dedupe_key` is what keeps a breach that is still open from
/// being raised a second time, while a resolved one frees its key. `sla_samples`
/// is one row per minute and service, kept 7 days. `threshold` and `peak_value`
/// are REAL because they carry milliseconds, percentages and call counts alike.
const SLA_BREACHES_AND_SAMPLES: &str = r#"
CREATE TABLE IF NOT EXISTS sla_breaches (
    id             TEXT PRIMARY KEY,
    org_id         TEXT NOT NULL,
    target_id      TEXT NOT NULL,
    policy_id      TEXT NOT NULL,
    kind           TEXT NOT NULL CHECK(kind IN
                       ('calls_warn', 'calls_limit', 'concurrency_saturated', 'latency', 'errors', 'timeouts')),
    node_id        TEXT NOT NULL,
    threshold      REAL NOT NULL,
    peak_value     REAL NOT NULL,
    raised_at_ms   INTEGER NOT NULL,
    resolved_at_ms INTEGER,
    dedupe_key     TEXT NOT NULL CHECK(length(dedupe_key) > 0)
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_sla_breaches_open
    ON sla_breaches(dedupe_key) WHERE resolved_at_ms IS NULL;
CREATE INDEX IF NOT EXISTS idx_sla_breaches_org_raised ON sla_breaches(org_id, raised_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_sla_breaches_target ON sla_breaches(target_id, raised_at_ms DESC);

CREATE TABLE IF NOT EXISTS sla_samples (
    org_id               TEXT NOT NULL,
    target_id            TEXT NOT NULL,
    sampled_at_ms        INTEGER NOT NULL,
    accepted             INTEGER NOT NULL DEFAULT 0,
    rejected_concurrency INTEGER NOT NULL DEFAULT 0,
    rejected_calls       INTEGER NOT NULL DEFAULT 0,
    timeouts             INTEGER NOT NULL DEFAULT 0,
    errors               INTEGER NOT NULL DEFAULT 0,
    in_flight_peak       INTEGER NOT NULL DEFAULT 0,
    p95_ms               INTEGER,
    PRIMARY KEY(target_id, sampled_at_ms)
);
CREATE INDEX IF NOT EXISTS idx_sla_samples_at ON sla_samples(sampled_at_ms);
"#;

/// v210 - BPMN B4.6 retry policy per activity. One failure of a step is one
/// incident row for as long as it lasts, however many times it is repeated, so
/// the repeats are counted ON the row: `attempt_count` is how many repeats
/// (automatic or by a person) were made, `attempt_limit` what the step's policy
/// allows the engine to make (NULL: the step has none), `next_attempt_at_ms`
/// when the engine repeats it next (NULL: it will not). The deadline is on the
/// row, so a restart in the middle of a wait neither loses nor doubles the repeat.
///
/// An incident that is still waiting for its automatic repeat has not yet
/// failed for good, so the insert trigger leaves it alone; the person is told
/// once the engine gives up (the row is reopened, or disarmed, with no repeat
/// left). `INSERT OR IGNORE` on the notice key keeps that to one notice per
/// incident whatever happens later. The columns are added in place: nothing
/// references them and the table's foreign keys, indexes and triggers stay.
const BPMN_INCIDENT_RETRY_ATTEMPTS: &str = r#"
ALTER TABLE bpmn_incidents ADD COLUMN attempt_count INTEGER NOT NULL DEFAULT 0
    CHECK(typeof(attempt_count)='integer' AND attempt_count>=0);
ALTER TABLE bpmn_incidents ADD COLUMN attempt_limit INTEGER
    CHECK(attempt_limit IS NULL OR (typeof(attempt_limit)='integer' AND attempt_limit BETWEEN 1 AND 10));
ALTER TABLE bpmn_incidents ADD COLUMN next_attempt_at_ms INTEGER
    CHECK(next_attempt_at_ms IS NULL OR (typeof(next_attempt_at_ms)='integer' AND next_attempt_at_ms>0));
CREATE INDEX idx_bpmn_incidents_next_attempt ON bpmn_incidents(next_attempt_at_ms)
    WHERE next_attempt_at_ms IS NOT NULL AND resolved_at_ms IS NULL;
DROP TRIGGER bpmn_incidents_queue_notices;
CREATE TRIGGER bpmn_incidents_queue_notices
AFTER INSERT ON bpmn_incidents
WHEN NEW.resolved_at_ms IS NULL AND NEW.next_attempt_at_ms IS NULL
    AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='simulation_meta')
BEGIN
    INSERT OR IGNORE INTO bpmn_incident_notices(incident_id, user_id, queued_at_ms)
    SELECT NEW.incident_id, i.initiator_user_id, NEW.at_ms
    FROM bpmn_instances i WHERE i.instance_id = NEW.instance_id;
    INSERT OR IGNORE INTO bpmn_incident_notices(incident_id, user_id, queued_at_ms)
    SELECT NEW.incident_id, d.owner_user_id, NEW.at_ms
    FROM bpmn_instances i JOIN bpmn_definitions d ON d.definition_id = i.definition_id
    WHERE i.instance_id = NEW.instance_id;
END;
CREATE TRIGGER bpmn_incidents_queue_notices_when_retries_end
AFTER UPDATE OF next_attempt_at_ms, resolved_at_ms ON bpmn_incidents
WHEN NEW.resolved_at_ms IS NULL AND NEW.next_attempt_at_ms IS NULL
    AND NEW.attempt_limit IS NOT NULL
    AND (OLD.next_attempt_at_ms IS NOT NULL OR OLD.resolved_at_ms IS NOT NULL)
    AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='simulation_meta')
BEGIN
    INSERT OR IGNORE INTO bpmn_incident_notices(incident_id, user_id, queued_at_ms)
    SELECT NEW.incident_id, i.initiator_user_id, NEW.at_ms
    FROM bpmn_instances i WHERE i.instance_id = NEW.instance_id;
    INSERT OR IGNORE INTO bpmn_incident_notices(incident_id, user_id, queued_at_ms)
    SELECT NEW.incident_id, d.owner_user_id, NEW.at_ms
    FROM bpmn_instances i JOIN bpmn_definitions d ON d.definition_id = i.definition_id
    WHERE i.instance_id = NEW.instance_id;
END;
"#;

/// v209 - BPMN B4.5 output-mapping retry. An accepted Service result whose
/// mapping into variables failed (`output_blocked`) may be mapped again without
/// running the work again; each attempt is a new witness row of the same
/// activation, one generation after the blocked one, so every attempt stays as
/// evidence and none overwrites another. A new row starts at `result_accepted`
/// (its result is the previous generation's, byte for byte) instead of
/// `input_captured`, and the trigger only lets it exist while the previous
/// generation is `output_blocked` with the same input, the same accepted result
/// in every field the update trigger protects, and the same owner. The events a
/// generation points at are the first one's (the input capture and the
/// accepted result), so the event and incident unique indexes widen by the
/// generation; every other index and the evidence triggers stay as they were.
///
/// The table is changed in place, not rebuilt: it is referenced by no foreign
/// key, a column added with a default and a CHECK leaves every stored row and
/// every constraint byte for byte as it was, and an index and the two triggers
/// are replaced by name. At most five retries per activation (generation 5);
/// the repository answers with a stable code beyond it and the CHECK is the
/// backstop.
const BPMN_ACTIVITY_IO_GENERATIONS: &str = r#"
ALTER TABLE bpmn_activity_io_witnesses ADD COLUMN generation INTEGER NOT NULL DEFAULT 0
    CHECK(typeof(generation)='integer' AND generation BETWEEN 0 AND 5);
DROP INDEX uq_bpmn_io_activation;
CREATE UNIQUE INDEX uq_bpmn_io_activation
    ON bpmn_activity_io_witnesses(instance_id,scope_id,token_id,phase_owner,COALESCE(occurrence_id,''),generation);
DROP INDEX uq_bpmn_io_input_event;
CREATE UNIQUE INDEX uq_bpmn_io_input_event
    ON bpmn_activity_io_witnesses(input_event_id,generation) WHERE input_event_id IS NOT NULL;
DROP INDEX uq_bpmn_io_result_event;
CREATE UNIQUE INDEX uq_bpmn_io_result_event
    ON bpmn_activity_io_witnesses(result_event_id,generation) WHERE result_event_id IS NOT NULL;
DROP INDEX uq_bpmn_io_retained_route_event;
CREATE UNIQUE INDEX uq_bpmn_io_retained_route_event
    ON bpmn_activity_io_witnesses(retained_route_event_id,generation)
    WHERE retained_route_event_id IS NOT NULL;
DROP INDEX uq_bpmn_io_incident;
CREATE UNIQUE INDEX uq_bpmn_io_incident
    ON bpmn_activity_io_witnesses(incident_id,generation) WHERE incident_id IS NOT NULL;
DROP TRIGGER bpmn_activity_io_witnesses_initial_phase;
CREATE TRIGGER bpmn_activity_io_witnesses_initial_phase
BEFORE INSERT ON bpmn_activity_io_witnesses
FOR EACH ROW BEGIN
    SELECT RAISE(ABORT,'invalid initial activity IO phase') WHERE
        NEW.generation=0 AND
            (NEW.phase NOT IN ('input_failed','input_captured') OR NEW.revision<>1);
    SELECT RAISE(ABORT,'invalid activity IO retry generation') WHERE
        NEW.generation>0 AND
            (NEW.phase<>'result_accepted' OR NEW.revision<>1 OR NOT EXISTS(
                SELECT 1 FROM bpmn_activity_io_witnesses p
                WHERE p.instance_id=NEW.instance_id AND p.scope_id=NEW.scope_id
                    AND p.token_id=NEW.token_id AND p.phase_owner=NEW.phase_owner
                    AND COALESCE(p.occurrence_id,'')=COALESCE(NEW.occurrence_id,'')
                    AND p.generation=NEW.generation-1 AND p.phase='output_blocked'
                    AND p.node_id=NEW.node_id AND p.activity_kind=NEW.activity_kind
                    AND p.definition_id=NEW.definition_id AND p.version=NEW.version
                    AND p.model_sha256=NEW.model_sha256
                    AND p.io_spec_sha256=NEW.io_spec_sha256
                    AND p.input_event_id IS NEW.input_event_id
                    AND p.input_sha256 IS NEW.input_sha256
                    AND p.result_event_id IS NEW.result_event_id
                    AND p.result_sha256 IS NEW.result_sha256
                    AND p.result_json IS NEW.result_json
                    AND p.service_invocation_id IS NEW.service_invocation_id
                    AND p.group_id IS NEW.group_id AND p.ordinal IS NEW.ordinal
                    AND p.selected_process_id IS NEW.selected_process_id
                    AND p.body_path_json IS NEW.body_path_json
                    AND p.result_presence IS NEW.result_presence
                    AND p.result_sources_json IS NEW.result_sources_json
                    AND p.source_instance_id IS NEW.source_instance_id
                    AND p.source_event_id IS NEW.source_event_id
                    AND p.accepted_origin IS NEW.accepted_origin
                    AND p.retained_route_kind IS NEW.retained_route_kind
                    AND p.retained_route_event_id IS NEW.retained_route_event_id
                    AND p.retained_route_resource_id IS NEW.retained_route_resource_id
                    AND p.resource_id IS NEW.resource_id
                    AND p.resource_revision IS NEW.resource_revision
                    AND p.child_scope_id IS NEW.child_scope_id
                    AND p.call_id IS NEW.call_id
                    AND p.child_instance_id IS NEW.child_instance_id
                    AND p.child_expected_revision IS NEW.child_expected_revision
                    AND p.child_status IS NEW.child_status
                    AND p.parent_wait_token_id IS NEW.parent_wait_token_id));
END;
DROP TRIGGER bpmn_activity_io_witnesses_cas;
CREATE TRIGGER bpmn_activity_io_witnesses_cas
BEFORE UPDATE ON bpmn_activity_io_witnesses
FOR EACH ROW BEGIN
    SELECT RAISE(ABORT,'activity IO witness identity changed') WHERE
        NEW.witness_id IS NOT OLD.witness_id OR
        NEW.generation IS NOT OLD.generation OR
        NEW.instance_id IS NOT OLD.instance_id OR NEW.scope_id IS NOT OLD.scope_id OR
        NEW.token_id IS NOT OLD.token_id OR NEW.node_id IS NOT OLD.node_id OR
        NEW.activity_kind IS NOT OLD.activity_kind OR
        NEW.phase_owner IS NOT OLD.phase_owner OR NEW.group_id IS NOT OLD.group_id OR
        NEW.occurrence_id IS NOT OLD.occurrence_id OR NEW.ordinal IS NOT OLD.ordinal OR
        NEW.definition_id IS NOT OLD.definition_id OR NEW.version IS NOT OLD.version OR
        NEW.selected_process_id IS NOT OLD.selected_process_id OR
        NEW.body_path_json IS NOT OLD.body_path_json OR
        NEW.model_sha256 IS NOT OLD.model_sha256 OR
        NEW.io_spec_sha256 IS NOT OLD.io_spec_sha256 OR
        NEW.created_at_ms IS NOT OLD.created_at_ms;
    SELECT RAISE(ABORT,'activity IO input changed') WHERE
        NEW.input_event_id IS NOT OLD.input_event_id OR
        NEW.input_values_json IS NOT OLD.input_values_json OR
        NEW.input_sha256 IS NOT OLD.input_sha256 OR
        OLD.phase='input_failed' AND
            (NEW.failed_association_id IS NOT OLD.failed_association_id OR
             NEW.failed_position IS NOT OLD.failed_position);
    SELECT RAISE(ABORT,'activity IO accepted result changed') WHERE
        OLD.result_event_id IS NOT NULL AND
        (NEW.result_event_id IS NOT OLD.result_event_id OR
         NEW.source_instance_id IS NOT OLD.source_instance_id OR
         NEW.source_event_id IS NOT OLD.source_event_id OR
         NEW.result_sources_json IS NOT OLD.result_sources_json OR
         NEW.result_presence IS NOT OLD.result_presence OR
         NEW.result_json IS NOT OLD.result_json OR
         NEW.result_sha256 IS NOT OLD.result_sha256 OR
         NEW.retained_route_kind IS NOT OLD.retained_route_kind OR
         NEW.retained_route_event_id IS NOT OLD.retained_route_event_id OR
         NEW.retained_route_resource_id IS NOT OLD.retained_route_resource_id OR
         NEW.accepted_origin IS NOT OLD.accepted_origin OR
         NEW.resource_id IS NOT OLD.resource_id OR
         NEW.resource_revision IS NOT OLD.resource_revision OR
         NEW.service_invocation_id IS NOT OLD.service_invocation_id);
    SELECT RAISE(ABORT,'activity IO accepted child changed') WHERE
        OLD.result_event_id IS NOT NULL AND
        (NEW.child_scope_id IS NOT OLD.child_scope_id OR
         NEW.call_id IS NOT OLD.call_id OR
         NEW.child_instance_id IS NOT OLD.child_instance_id OR
         NEW.child_expected_revision IS NOT OLD.child_expected_revision OR
         NEW.child_status IS NOT OLD.child_status OR
         NEW.parent_wait_token_id IS NOT OLD.parent_wait_token_id);
    SELECT RAISE(ABORT,'activity IO output or incident changed') WHERE
        OLD.output_event_id IS NOT NULL AND
        (NEW.output_event_id IS NOT OLD.output_event_id OR
         NEW.output_values_json IS NOT OLD.output_values_json OR
         NEW.local_patch_json IS NOT OLD.local_patch_json) OR
        OLD.incident_id IS NOT NULL AND
        (NEW.incident_event_id IS NOT OLD.incident_event_id OR
         NEW.incident_id IS NOT OLD.incident_id);
    SELECT RAISE(ABORT,'invalid activity IO phase transition') WHERE
        NOT (OLD.phase='input_captured' AND NEW.phase='result_accepted' OR
             OLD.phase='result_accepted' AND NEW.phase IN ('output_applied','output_blocked')
                 AND OLD.retained_route_kind IN ('mapping','awaiting_verification'));
    SELECT RAISE(ABORT,'invalid activity IO revision') WHERE
        NEW.revision<>OLD.revision+1 OR NEW.updated_at_ms<OLD.updated_at_ms;
END;
"#;

/// v208 - BPMN B4.3 incident notices. A trigger queues one row per recipient
/// (the instance initiator and the definition owner) in the transaction that
/// inserts an open incident, so every raise path, present and future, is
/// covered and a crash leaves either both rows or neither. The primary key is
/// the dedup: an incident reaches a recipient once whatever raises it again.
/// An incident inserted already resolved queues nothing, and no row is queued
/// in a private simulation database (it holds `simulation_meta`), which must
/// not produce side effects. Incidents that predate this rung are not queued.
/// `notified_at_ms IS NULL` is the pending state; `suppressed = 1` marks a row
/// settled without a push (resolved before delivery, recipient without access).
/// The rows go with their incident (and with its instance) through the foreign
/// key. Any later rebuild of `bpmn_incidents`, `bpmn_instances` or
/// `bpmn_definitions` drops the triggers with the table and must recreate them
/// (this one and `bpmn_incidents_queue_notices_when_retries_end` of v210), and
/// must keep this table's foreign key valid; the ladder test asserts both
/// triggers exist at the head.
const BPMN_INCIDENT_NOTICES: &str = r#"
CREATE TABLE bpmn_incident_notices (
    incident_id TEXT NOT NULL REFERENCES bpmn_incidents(incident_id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    queued_at_ms INTEGER NOT NULL,
    notified_at_ms INTEGER,
    suppressed INTEGER NOT NULL DEFAULT 0 CHECK(suppressed IN (0, 1)),
    PRIMARY KEY(incident_id, user_id)
);
CREATE INDEX idx_bpmn_incident_notices_pending
    ON bpmn_incident_notices(queued_at_ms) WHERE notified_at_ms IS NULL;
CREATE TRIGGER bpmn_incidents_queue_notices
AFTER INSERT ON bpmn_incidents
WHEN NEW.resolved_at_ms IS NULL
    AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='simulation_meta')
BEGIN
    INSERT OR IGNORE INTO bpmn_incident_notices(incident_id, user_id, queued_at_ms)
    SELECT NEW.incident_id, i.initiator_user_id, NEW.at_ms
    FROM bpmn_instances i WHERE i.instance_id = NEW.instance_id;
    INSERT OR IGNORE INTO bpmn_incident_notices(incident_id, user_id, queued_at_ms)
    SELECT NEW.incident_id, d.owner_user_id, NEW.at_ms
    FROM bpmn_instances i JOIN bpmn_definitions d ON d.definition_id = i.definition_id
    WHERE i.instance_id = NEW.instance_id;
END;
"#;

/// v214 - a breach of the call limit keeps the numbers the UI words it with:
/// `call_limit` is the policy's limit of calls per window when the breach was
/// opened (carried over if the policy changes while it lasts) and `peak_calls`
/// the highest absolute count seen while it is open. Both are NULL for the
/// kinds that are not about calls and for rows written before this rung. The
/// table is node-local, so the columns are added in place with no replication
/// concern.
const SLA_BREACHES_CALL_COUNTS: &str = r#"
ALTER TABLE sla_breaches ADD COLUMN call_limit INTEGER
    CHECK(call_limit IS NULL OR (typeof(call_limit)='integer' AND call_limit>0));
ALTER TABLE sla_breaches ADD COLUMN peak_calls INTEGER
    CHECK(peak_calls IS NULL OR (typeof(peak_calls)='integer' AND peak_calls>=0));
"#;

/// v213 - `sla.manage` lets a role create, change and delete SLA policies and
/// assign them to flows (TB-03, PLAN-TB03-LIMITY-SLA.md §3.7). Only org_admin
/// holds it by default; assigning also needs the right to edit flows.
fn roles_add_sla_manage_permission(conn: &Connection) -> Result<()> {
    roles_add_permissions(conn, &["org_admin"], &["sla.manage"])
}

/// v207 - `processes.monitor` lets a role read every instance of the
/// organization in the process monitor, with variable values withheld (BPMN
/// B4.1). Only org_admin holds it by default; mutations stay with the
/// initiator and the definition owner.
fn roles_add_process_monitor_permission(conn: &Connection) -> Result<()> {
    roles_add_permissions(conn, &["org_admin"], &["processes.monitor"])
}

/// v206 - a read rule can mask or hash a field it shows (TentaBus F4 B7,
/// SUM/tentabus/DECYZJE-2026-09-22.md). `masked_fields_json` and
/// `hashed_fields_json` are JSON arrays of top-level field names, disjoint
/// from each other and from `fields_json`: the fields a rule shows as they
/// are stay in `fields_json`, so a node that predates this migration and
/// ignores the new columns hides a masked or hashed field instead of showing
/// it. `NULL` is today's behaviour (nothing masked, nothing hashed). A
/// non-NULL value must be a JSON array: the existing rows hold NULL, so the
/// check touches no stored data, and a row that is not an array - which would
/// fail every read of its topic - cannot be stored. (The names inside are
/// checked by `field_policies::decode` and by the materializer.)
///
/// `bus_field_hash_keys` holds the key of the hashed fields, one per
/// organization: the same hash of a value in every instance of the
/// organization. `encrypted_key` is `SettingsCipher::encrypt_bound` of the 32
/// key bytes in hex, bound to the org id. The table never replicates through
/// the sync ledger, whose operation bodies are stored in plaintext; the key
/// travels sealed per recipient over `SharedSecretsSync`. No FK to
/// `organizations`, like the other bus tables: a key can arrive before the
/// organization's own row.
const BUS_FIELD_POLICY_MASK_HASH: &str = r#"
ALTER TABLE bus_field_policies ADD COLUMN masked_fields_json TEXT
    CHECK(masked_fields_json IS NULL OR (json_valid(masked_fields_json) AND json_type(masked_fields_json) = 'array'));
ALTER TABLE bus_field_policies ADD COLUMN hashed_fields_json TEXT
    CHECK(hashed_fields_json IS NULL OR (json_valid(hashed_fields_json) AND json_type(hashed_fields_json) = 'array'));
CREATE TABLE IF NOT EXISTS bus_field_hash_keys (
    org_id         TEXT PRIMARY KEY,
    key_version    INTEGER NOT NULL CHECK(key_version >= 1),
    encrypted_key  TEXT NOT NULL,
    created_at_ms  INTEGER NOT NULL,
    rotated_at_ms  INTEGER NOT NULL
);
"#;

/// Marks the invocations whose step is verified by a critic agent. A critic is an
/// agent run of up to an hour, so such a job takes a slot of the agent class like
/// an agent step does, and the claim query has to tell the two classes apart from
/// the row itself: the verifier of a step is not part of the invocation identity.
/// A plain column with a CHECK, so no rebuild is needed; it is as immutable as
/// the other identity columns of the invocation. Invocations that exist already
/// are marked from the pins of the version they run (a node with a pinned agent
/// in the verification role has a critic), so a queued one is claimed into the
/// slot class its executor will take.
fn bpmn_service_invocation_critic_verified(conn: &Connection) -> Result<()> {
    use anyhow::{ensure, Context};

    const TRIGGER: &str = "bpmn_service_invocations_immutable";
    const ANCHOR: &str = "NEW.implementation_kind IS NOT OLD.implementation_kind OR";
    let trigger_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='trigger' AND name=?1",
            [TRIGGER],
            |row| row.get(0),
        )
        .context("bpmn_service_invocations_immutable trigger is missing")?;
    ensure!(
        trigger_sql.matches(ANCHOR).count() == 1,
        "bpmn_service_invocations_immutable has an unexpected kind clause"
    );
    let widened = trigger_sql.replace(
        ANCHOR,
        &format!("{ANCHOR}\n        NEW.critic_verified IS NOT OLD.critic_verified OR"),
    );
    // The mark is written while the trigger is gone: it also guards the phase
    // machine, which a backfill that changes no phase would otherwise violate.
    conn.execute_batch(&format!(
        "ALTER TABLE bpmn_service_invocations
             ADD COLUMN critic_verified INTEGER NOT NULL DEFAULT 0
             CHECK (critic_verified IN (0,1));
         DROP TRIGGER {TRIGGER};
         UPDATE bpmn_service_invocations SET critic_verified=1
             WHERE EXISTS (
                 SELECT 1 FROM bpmn_versions v, json_each(v.service_snapshots_json) pin
                 WHERE v.definition_id=bpmn_service_invocations.definition_id
                   AND v.version=bpmn_service_invocations.version
                   AND json_extract(pin.value,'$.info.node_id')=bpmn_service_invocations.node_id
                   AND json_extract(pin.value,'$.role')='verification'
                   AND json_extract(pin.value,'$.implementation_kind')='agent');
         {widened};"
    ))?;
    Ok(())
}

/// The verdict of a critic that verifies the result of a Service step: the second
/// report an invocation can have next to the work report of an agent step.
/// It is a table of its own, not a column or a second row of
/// `bpmn_agent_completions`, because that table is keyed by invocation (one work
/// report per invocation) and the work may not be an agent's at all. Same
/// guarantees: one final row per invocation, no updates, gone with its invocation.
fn bpmn_verification_completions(conn: &Connection) -> Result<()> {
    conn.execute_batch(BPMN_VERIFICATION_COMPLETIONS)?;
    Ok(())
}

const BPMN_VERIFICATION_COMPLETIONS: &str = r#"
CREATE TABLE bpmn_verification_completions (
    invocation_id TEXT PRIMARY KEY
        REFERENCES bpmn_service_invocations(invocation_id) ON DELETE CASCADE,
    run_id TEXT NOT NULL CHECK (length(run_id) > 0),
    result_json TEXT NOT NULL CHECK (
        json_valid(result_json) AND json_type(result_json) = 'object' AND
        length(CAST(result_json AS BLOB)) <= 393216),
    created_at_ms INTEGER NOT NULL CHECK (typeof(created_at_ms) = 'integer')
);
CREATE TRIGGER bpmn_verification_completions_immutable
BEFORE UPDATE ON bpmn_verification_completions
BEGIN SELECT RAISE(ABORT, 'verification completion is immutable'); END;
"#;

/// Agent steps and a proper `block` kind for Service invocations.
///
/// The CHECK of `implementation_kind` (v201) admitted only `flow` and
/// `addon_tool`, so a block was recorded as `flow` under a `block:` reference.
/// SQLite cannot alter a CHECK, so the table is rebuilt from its own stored
/// definition (the text v198 and v201 left in the schema, not a copy of it here)
/// with the widened rule, keeping every index and trigger, and rows that carry a
/// `block:` reference are re-read as `block`. Foreign keys are off for the
/// rebuild because `bpmn_result_recovery` cascades from this table and a plain
/// DROP would delete its rows.
///
/// `bpmn_agent_completions` is the durable sink of `core.task_complete`: one
/// final report per invocation, which the table itself enforces by refusing
/// both a second row and any update.
fn bpmn_agent_completions_and_invocation_kinds(
    conn: &Connection,
    version: i64,
    name: &str,
) -> Result<()> {
    let original_fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let fk_disabled: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        anyhow::ensure!(fk_disabled == 0, "agent migration requires foreign keys disabled");
        let tx = conn.unchecked_transaction()?;
        let existing = foreign_key_check(&tx)?;
        anyhow::ensure!(
            existing.is_empty(),
            "agent migration refuses an invalid existing foreign key: {}",
            existing.join("; ")
        );
        rebuild_service_invocations_with_widened_kinds(&tx)?;
        tx.execute_batch(BPMN_AGENT_COMPLETIONS)?;
        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(
            violations.is_empty(),
            "agent migration foreign key violations: {}",
            violations.join("; ")
        );
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(integrity == "ok", "agent migration integrity: {integrity}");
        tx.execute(
            "INSERT INTO _migrations (version,name) VALUES (?1,?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();
    let restore = if original_fk == 0 {
        "PRAGMA foreign_keys = OFF;"
    } else {
        "PRAGMA foreign_keys = ON;"
    };
    let restored = conn
        .execute_batch(restore)
        .and_then(|()| conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0)));
    match (result, restored) {
        (Ok(()), Ok(mode)) if mode == original_fk => Ok(()),
        (Ok(()), Ok(_)) => anyhow::bail!("agent migration could not restore foreign key mode"),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(error), Ok(mode)) if mode == original_fk => Err(error),
        (Err(error), Ok(_)) => {
            Err(error.context("agent migration could not restore foreign key mode"))
        }
        (Err(error), Err(restore)) => Err(error.context(format!(
            "agent migration could not restore foreign key mode: {restore}"
        ))),
    }
}

const BPMN_AGENT_COMPLETIONS: &str = r#"
CREATE TABLE bpmn_agent_completions (
    invocation_id TEXT PRIMARY KEY
        REFERENCES bpmn_service_invocations(invocation_id) ON DELETE CASCADE,
    run_id TEXT NOT NULL CHECK (length(run_id) > 0),
    result_json TEXT NOT NULL CHECK (
        json_valid(result_json) AND json_type(result_json) = 'object' AND
        length(CAST(result_json AS BLOB)) <= 393216),
    created_at_ms INTEGER NOT NULL CHECK (typeof(created_at_ms) = 'integer')
);
CREATE TRIGGER bpmn_agent_completions_immutable
BEFORE UPDATE ON bpmn_agent_completions
BEGIN SELECT RAISE(ABORT, 'agent completion is immutable'); END;
"#;

fn rebuild_service_invocations_with_widened_kinds(tx: &Connection) -> Result<()> {
    use anyhow::Context;

    const TABLE: &str = "bpmn_service_invocations";
    const REBUILT: &str = "bpmn_service_invocations_203";
    // The rule v201 added, whitespace-normalised: ALTER TABLE keeps the text
    // exactly as written, line breaks included.
    const OLD_RULE: &str = "CHECK (implementation_kind IN ('flow','addon_tool') AND \
        (implementation_kind='addon_tool') = (flow_id GLOB 'tool:*'))";
    const NEW_RULE: &str = "CHECK (implementation_kind IN ('flow','addon_tool','block','agent') AND \
        (implementation_kind='addon_tool') = (flow_id GLOB 'tool:*') AND \
        (implementation_kind='block') = (flow_id GLOB 'block:*') AND \
        (implementation_kind='agent') = (flow_id GLOB 'agent:*'))";
    let normalise = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");

    let table_sql: String = tx
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name=?1",
            [TABLE],
            |row| row.get(0),
        )
        .context("bpmn_service_invocations is missing")?;
    let table_sql = normalise(&table_sql);
    anyhow::ensure!(
        table_sql.matches(OLD_RULE).count() == 1,
        "bpmn_service_invocations has an unexpected implementation_kind rule"
    );
    let rebuilt_sql = table_sql
        .replacen(OLD_RULE, NEW_RULE, 1)
        .replacen(&format!("CREATE TABLE {TABLE} "), &format!("CREATE TABLE {REBUILT} "), 1);
    anyhow::ensure!(
        rebuilt_sql.contains(&format!("CREATE TABLE {REBUILT} ")),
        "bpmn_service_invocations has an unexpected definition header"
    );

    let dependents = tx
        .prepare(
            "SELECT sql FROM sqlite_master WHERE tbl_name=?1 AND sql IS NOT NULL \
             AND type IN ('index','trigger') ORDER BY type, name",
        )?
        .query_map([TABLE], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let columns = tx
        .prepare(&format!("PRAGMA table_info({TABLE})"))?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let column_list = columns.join(",");
    let select_list = columns
        .iter()
        .map(|column| {
            if column == "implementation_kind" {
                "CASE WHEN flow_id GLOB 'block:*' THEN 'block' ELSE implementation_kind END"
                    .to_owned()
            } else {
                column.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(",");

    let before: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM {TABLE}"), [], |row| row.get(0))?;
    tx.execute_batch(&rebuilt_sql)?;
    tx.execute_batch(&format!(
        "INSERT INTO {REBUILT}({column_list}) SELECT {select_list} FROM {TABLE};
         DROP TABLE {TABLE};
         ALTER TABLE {REBUILT} RENAME TO {TABLE};"
    ))?;
    for dependent in dependents {
        tx.execute_batch(&dependent)?;
    }
    let after: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM {TABLE}"), [], |row| row.get(0))?;
    anyhow::ensure!(before == after, "agent migration changed the invocation row count");
    Ok(())
}

/// Deferral and recovery bookkeeping for Service tasks that run addon tools.
///
/// A queued job may wait: a claim that finds its addon busy or not running
/// puts the job off with a backoff instead of failing it. `not_before_ms` is
/// when it may be claimed again (NULL, every existing job, means "now"),
/// `defer_count` drives the backoff and `first_deferred_at_ms` the bound after
/// which the wait becomes an incident; `last_defer_code` lets the history record
/// only the first deferral and a change of reason.
///
/// `bpmn_result_recovery` is the per-result state of the recovery pass over
/// observed tool results: when it first could not decide, whether that was
/// announced in the history, how many passes in a row failed, and the incident
/// raised for it. The partial index serves the periodic scan.
fn bpmn_deferred_jobs_and_result_recovery(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "ALTER TABLE bpmn_jobs ADD COLUMN not_before_ms INTEGER
             CHECK (not_before_ms IS NULL OR typeof(not_before_ms)='integer');
         ALTER TABLE bpmn_jobs ADD COLUMN defer_count INTEGER NOT NULL DEFAULT 0
             CHECK (typeof(defer_count)='integer' AND defer_count>=0);
         ALTER TABLE bpmn_jobs ADD COLUMN first_deferred_at_ms INTEGER;
         ALTER TABLE bpmn_jobs ADD COLUMN last_defer_code TEXT;
         CREATE INDEX idx_bpmn_jobs_ready ON bpmn_jobs(status, created_at_ms, job_id);
         CREATE INDEX idx_bpmn_invocations_observed_tool
             ON bpmn_service_invocations(job_id)
             WHERE phase='observed' AND implementation_kind='addon_tool';
         CREATE TABLE bpmn_result_recovery (
             invocation_id TEXT PRIMARY KEY
                 REFERENCES bpmn_service_invocations(invocation_id) ON DELETE CASCADE,
             first_undecided_at_ms INTEGER,
             last_checked_ms INTEGER NOT NULL DEFAULT 0,
             deferred_event_written INTEGER NOT NULL DEFAULT 0
                 CHECK (deferred_event_written IN (0,1)),
             failed_passes INTEGER NOT NULL DEFAULT 0 CHECK (failed_passes>=0),
             last_error_code TEXT,
             incident_id TEXT
         );",
    )?;
    Ok(())
}

/// A Service invocation now records WHAT it ran. `flow_id` stays the stable
/// reference of the implementation (`tool:<addon>/<tool>` for an addon tool),
/// so existing rows keep meaning and read back as `flow`. The immutability
/// trigger lists every identity column, so it is recreated with the new one;
/// its text is read from the schema rather than repeated here, which keeps the
/// rung exact for any database that already ran 198.
fn bpmn_service_invocation_implementation_kind(conn: &Connection) -> Result<()> {
    use anyhow::{ensure, Context};

    const TRIGGER: &str = "bpmn_service_invocations_immutable";
    const ANCHOR: &str = "NEW.flow_id IS NOT OLD.flow_id OR";
    let trigger_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='trigger' AND name=?1",
            [TRIGGER],
            |row| row.get(0),
        )
        .context("bpmn_service_invocations_immutable trigger is missing")?;
    ensure!(
        trigger_sql.matches(ANCHOR).count() == 1,
        "bpmn_service_invocations_immutable has an unexpected identity clause"
    );
    let widened = trigger_sql.replace(
        ANCHOR,
        &format!("{ANCHOR}\n        NEW.implementation_kind IS NOT OLD.implementation_kind OR"),
    );
    conn.execute_batch(&format!(
        "ALTER TABLE bpmn_service_invocations
             ADD COLUMN implementation_kind TEXT NOT NULL DEFAULT 'flow'
             CHECK (implementation_kind IN ('flow','addon_tool') AND
                    (implementation_kind='addon_tool') = (flow_id GLOB 'tool:*'));
         DROP TRIGGER {TRIGGER};
         {widened};"
    ))?;
    Ok(())
}

/// An absence has no reason (owner decision 2026-10-09): clears every stored
/// reason, drops the column and removes the capture journal rows of absences,
/// which hold the reason inside an opaque blob. With `secure_delete` the freed
/// pages are zeroed. The ledger half lives in Fjall and is not reachable from a
/// migration; `run` arms the baseline reset for it. In WAL mode the pre-purge page
/// images stay in the WAL until it is checkpointed, which cannot happen inside this
/// transaction; `run` truncates the WAL right after the ladder. Pages freed earlier,
/// backups and operations already on peers that have not upgraded still hold the values.
fn org_absences_drop_reason(conn: &Connection) -> Result<()> {
    // Decided here, in the migration's transaction, because the journal rows that prove an
    // absence reached the ledger are deleted below: a marker written after the ladder could be
    // lost by a crash between the commit and that write, leaving the ledger bodies in place.
    if ledger_may_hold_absences(conn)? {
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, '1')",
            rusqlite::params![CORE_BASELINE_RESET_PENDING_KEY],
        )?;
    }
    let secure_delete: i64 = conn.query_row("PRAGMA secure_delete", [], |row| row.get(0))?;
    conn.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;
    let outcome = (|| -> Result<()> {
        if column_exists(conn, "org_absences", "reason")? {
            conn.execute_batch(
                "UPDATE org_absences SET reason = NULL WHERE reason IS NOT NULL;
                 ALTER TABLE org_absences DROP COLUMN reason;",
            )?;
        }
        let journal_exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master \
             WHERE type = 'table' AND name = '__tentaflow_core_sync_captures')",
            [],
            |row| row.get(0),
        )?;
        if journal_exists {
            conn.execute(
                "DELETE FROM __tentaflow_core_sync_captures WHERE resource_type = 'core.org_absence'",
                [],
            )?;
        }
        Ok(())
    })();
    conn.query_row(&format!("PRAGMA secure_delete = {secure_delete}"), [], |_| Ok(()))?;
    outcome
}

const BPMN_MESSAGES_AND_EVENT_RACES: &str = r#"
CREATE TABLE bpmn_event_races (
    race_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    gateway_node_id TEXT NOT NULL,
    activation_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('open','won','cancelled')),
    winner_node_id TEXT,
    winner_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    winner_timer_id TEXT REFERENCES bpmn_timers(timer_id),
    won_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(instance_id,gateway_node_id,activation_id),
    CHECK((status='won' AND winner_node_id IS NOT NULL AND won_at_ms IS NOT NULL AND ((winner_subscription_id IS NOT NULL AND winner_timer_id IS NULL) OR (winner_subscription_id IS NULL AND winner_timer_id IS NOT NULL))) OR (status IN ('open','cancelled') AND winner_node_id IS NULL AND winner_subscription_id IS NULL AND winner_timer_id IS NULL AND won_at_ms IS NULL))
);
CREATE INDEX idx_bpmn_event_races_instance ON bpmn_event_races(instance_id,status,created_at_ms,race_id);
CREATE TABLE bpmn_event_subscriptions (
    subscription_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    kind TEXT NOT NULL CHECK(kind IN ('message_catch','boundary_message','boundary_error')),
    message_name TEXT,
    correlation_key TEXT,
    error_code TEXT,
    race_id TEXT REFERENCES bpmn_event_races(race_id),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('open','consumed','cancelled','error')),
    last_reason TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
    UNIQUE(instance_id,node_id,token_id),
    CHECK((kind='boundary_error' AND message_name IS NULL AND correlation_key IS NULL AND race_id IS NULL) OR (kind IN ('message_catch','boundary_message') AND error_code IS NULL AND ((status='error' AND correlation_key IS NULL) OR (message_name IS NOT NULL AND length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256 AND correlation_key IS NOT NULL AND length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256)))),
    CHECK(kind='message_catch' OR race_id IS NULL)
);
CREATE INDEX idx_bpmn_subscriptions_match ON bpmn_event_subscriptions(org_id,definition_id,message_name,correlation_key,status,instance_id,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_instance ON bpmn_event_subscriptions(instance_id,status,created_at_ms,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_race ON bpmn_event_subscriptions(race_id);
ALTER TABLE bpmn_timers ADD COLUMN race_id TEXT REFERENCES bpmn_event_races(race_id);
CREATE INDEX idx_bpmn_timers_race ON bpmn_timers(race_id);
ALTER TABLE bpmn_jobs ADD COLUMN result_origin TEXT CHECK(result_origin IS NULL OR result_origin IN ('envelope','contract','platform'));
CREATE TABLE bpmn_messages (
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    sender_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    message_id TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('api','process')),
    target_kind TEXT NOT NULL CHECK(target_kind IN ('start','catch')),
    definition_id TEXT NOT NULL REFERENCES bpmn_definitions(definition_id),
    target_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    target_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    message_name TEXT NOT NULL CHECK(length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256),
    correlation_key TEXT NOT NULL CHECK(length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256),
    payload_json TEXT,
    payload_sha256 TEXT NOT NULL,
    payload_bytes INTEGER NOT NULL CHECK(typeof(payload_bytes)='integer' AND payload_bytes BETWEEN 1 AND 262144),
    ttl_seconds INTEGER NOT NULL CHECK(typeof(ttl_seconds)='integer' AND ttl_seconds BETWEEN 1 AND 604800),
    received_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL CHECK(expires_at_ms>received_at_ms),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('pending','blocked','ambiguous','delivered','expired','cancelled','error')),
    last_reason TEXT,
    next_check_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    payload_pruned_at_ms INTEGER,
    resolved_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    resolved_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    resolved_token_id TEXT REFERENCES bpmn_tokens(token_id),
    matched_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    matched_version INTEGER CHECK(matched_version IS NULL OR (typeof(matched_version)='integer' AND matched_version>0)),
    matched_node_id TEXT,
    matched_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    delivered_at_ms INTEGER,
    source_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    source_definition_id TEXT,
    source_version INTEGER,
    source_node_id TEXT,
    source_activation_id TEXT,
    source_event_id TEXT REFERENCES bpmn_events(event_id),
    PRIMARY KEY(org_id,sender_user_id,message_id),
    UNIQUE(source_instance_id,source_activation_id,source_node_id),
    CHECK((origin='api' AND source_instance_id IS NULL AND source_definition_id IS NULL AND source_version IS NULL AND source_node_id IS NULL AND source_activation_id IS NULL AND source_event_id IS NULL) OR (origin='process' AND source_instance_id IS NOT NULL AND source_definition_id IS NOT NULL AND source_version IS NOT NULL AND source_node_id IS NOT NULL AND source_activation_id IS NOT NULL AND source_event_id IS NOT NULL)),
    CHECK((target_kind='start' AND target_instance_id IS NULL AND target_subscription_id IS NULL) OR (target_kind='catch' AND (target_subscription_id IS NULL OR target_instance_id IS NOT NULL))),
    CHECK((resolved_instance_id IS NULL AND resolved_subscription_id IS NULL AND resolved_token_id IS NULL) OR (target_kind='catch' AND resolved_instance_id IS NOT NULL AND resolved_subscription_id IS NOT NULL AND resolved_token_id IS NOT NULL)),
    CHECK((status='delivered' AND matched_instance_id IS NOT NULL AND matched_version IS NOT NULL AND matched_node_id IS NOT NULL AND delivered_at_ms IS NOT NULL) OR (status<>'delivered' AND matched_instance_id IS NULL AND matched_version IS NULL AND matched_node_id IS NULL AND matched_subscription_id IS NULL AND delivered_at_ms IS NULL)),
    CHECK((payload_json IS NOT NULL AND payload_pruned_at_ms IS NULL) OR (payload_json IS NULL AND payload_pruned_at_ms IS NOT NULL AND status IN ('delivered','expired','cancelled','error')))
);
CREATE INDEX idx_bpmn_messages_due ON bpmn_messages(status,next_check_at_ms,received_at_ms,sender_user_id,message_id);
CREATE INDEX idx_bpmn_messages_target ON bpmn_messages(org_id,definition_id,message_name,correlation_key,target_instance_id,status);
CREATE INDEX idx_bpmn_messages_source ON bpmn_messages(source_instance_id,status,received_at_ms);
CREATE INDEX idx_bpmn_messages_sender ON bpmn_messages(org_id,sender_user_id,received_at_ms,message_id);
CREATE INDEX idx_bpmn_messages_prune ON bpmn_messages(status,payload_pruned_at_ms,updated_at_ms);
CREATE TRIGGER bpmn_message_envelope_immutable BEFORE UPDATE ON bpmn_messages
WHEN NEW.org_id IS NOT OLD.org_id OR NEW.sender_user_id IS NOT OLD.sender_user_id OR NEW.message_id IS NOT OLD.message_id OR NEW.request_hash IS NOT OLD.request_hash OR NEW.origin IS NOT OLD.origin OR NEW.target_kind IS NOT OLD.target_kind OR NEW.definition_id IS NOT OLD.definition_id OR NEW.target_instance_id IS NOT OLD.target_instance_id OR NEW.target_subscription_id IS NOT OLD.target_subscription_id OR NEW.message_name IS NOT OLD.message_name OR NEW.correlation_key IS NOT OLD.correlation_key OR NEW.payload_sha256 IS NOT OLD.payload_sha256 OR NEW.payload_bytes IS NOT OLD.payload_bytes OR NEW.ttl_seconds IS NOT OLD.ttl_seconds OR NEW.received_at_ms IS NOT OLD.received_at_ms OR NEW.expires_at_ms IS NOT OLD.expires_at_ms OR NEW.source_instance_id IS NOT OLD.source_instance_id OR NEW.source_definition_id IS NOT OLD.source_definition_id OR NEW.source_version IS NOT OLD.source_version OR NEW.source_node_id IS NOT OLD.source_node_id OR NEW.source_activation_id IS NOT OLD.source_activation_id OR NEW.source_event_id IS NOT OLD.source_event_id OR (NEW.payload_json IS NOT OLD.payload_json AND NOT (OLD.payload_json IS NOT NULL AND NEW.payload_json IS NULL AND NEW.payload_pruned_at_ms IS NOT NULL AND NEW.status IN ('delivered','expired','cancelled','error')))
BEGIN SELECT RAISE(ABORT,'BPMN message envelope is immutable'); END;
"#;

const BPMN_PROCESSES: &str = r#"
CREATE TABLE bpmn_definitions (
    definition_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    owner_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    draft_revision INTEGER NOT NULL CHECK(typeof(draft_revision) = 'integer' AND draft_revision > 0),
    model_json TEXT NOT NULL,
    published_version INTEGER CHECK(published_version IS NULL OR (typeof(published_version) = 'integer' AND published_version > 0)),
    archived INTEGER NOT NULL DEFAULT 0 CHECK(archived IN (0, 1)),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_bpmn_definitions_owner ON bpmn_definitions(org_id, owner_user_id, updated_at_ms DESC);
CREATE TABLE bpmn_versions (
    definition_id TEXT NOT NULL REFERENCES bpmn_definitions(definition_id) ON DELETE CASCADE,
    version INTEGER NOT NULL CHECK(typeof(version) = 'integer' AND version > 0),
    model_json TEXT NOT NULL,
    model_sha256 TEXT NOT NULL,
    service_snapshots_json TEXT NOT NULL,
    published_at_ms INTEGER NOT NULL,
    published_by TEXT NOT NULL REFERENCES user_accounts(id),
    PRIMARY KEY(definition_id, version)
);
CREATE TABLE bpmn_instances (
    instance_id TEXT PRIMARY KEY,
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version) = 'integer' AND version > 0),
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    initiator_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    revision INTEGER NOT NULL CHECK(typeof(revision) = 'integer' AND revision > 0),
    status TEXT NOT NULL CHECK(status IN ('running','waiting','completed','incident','cancelled')),
    variables_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    FOREIGN KEY(definition_id, version) REFERENCES bpmn_versions(definition_id, version)
);
CREATE INDEX idx_bpmn_instances_initiator ON bpmn_instances(org_id, initiator_user_id, updated_at_ms DESC);
CREATE TABLE bpmn_tokens (
    token_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    arrival_edge_id TEXT,
    fork_stack_json TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('ready','waiting','joining','consumed','cancelled')),
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_bpmn_tokens_instance ON bpmn_tokens(instance_id, status);
CREATE TABLE bpmn_and_receipts (
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    join_node_id TEXT NOT NULL,
    activation_id TEXT NOT NULL,
    branch_edge_id TEXT NOT NULL,
    token_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY(instance_id, join_node_id, activation_id, branch_edge_id)
);
CREATE TABLE bpmn_user_tasks (
    user_task_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    name TEXT NOT NULL,
    assignee_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    kind TEXT NOT NULL CHECK(kind IN ('work','verification')),
    status TEXT NOT NULL CHECK(status IN ('open','completed','cancelled')),
    outputs_json TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(typeof(revision) = 'integer' AND revision > 0),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_bpmn_user_tasks_assignee ON bpmn_user_tasks(assignee_user_id, status, updated_at_ms DESC);
CREATE TABLE bpmn_jobs (
    job_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    input_json TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('queued','running','completed','error','cancelled')),
    attempt INTEGER NOT NULL DEFAULT 0 CHECK(typeof(attempt) = 'integer' AND attempt >= 0 AND attempt <= 4294967295),
    fence INTEGER NOT NULL DEFAULT 0 CHECK(typeof(fence) = 'integer' AND fence >= 0),
    worker_id TEXT,
    lease_until_ms INTEGER,
    result_json TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_bpmn_jobs_claim ON bpmn_jobs(status, lease_until_ms, created_at_ms);
CREATE TABLE bpmn_incidents (
    incident_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    node_id TEXT,
    job_id TEXT,
    code TEXT NOT NULL,
    message TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    resolved_at_ms INTEGER
);
CREATE INDEX idx_bpmn_incidents_instance ON bpmn_incidents(instance_id, resolved_at_ms);
CREATE TABLE bpmn_events (
    event_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL CHECK(typeof(seq) = 'integer' AND seq > 0),
    at_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    node_id TEXT,
    actor_user_id TEXT,
    data_json TEXT NOT NULL,
    UNIQUE(instance_id, seq)
);
CREATE TABLE bpmn_commands (
    org_id TEXT NOT NULL,
    actor_user_id TEXT NOT NULL,
    command_id TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    result_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY(org_id, actor_user_id, command_id)
);
"#;

const BPMN_TIMERS: &str = r#"
CREATE TABLE bpmn_timers (
    timer_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version) = 'integer' AND version > 0),
    node_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('start','catch')),
    instance_id TEXT REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    token_id TEXT REFERENCES bpmn_tokens(token_id),
    rule_json TEXT NOT NULL,
    timezone TEXT NOT NULL,
    anchor_at_ms INTEGER NOT NULL,
    due_at_ms INTEGER,
    occurrence INTEGER NOT NULL CHECK(typeof(occurrence) = 'integer' AND occurrence > 0),
    revision INTEGER NOT NULL CHECK(typeof(revision) = 'integer' AND revision > 0),
    status TEXT NOT NULL CHECK(status IN ('pending','fired','cancelled','archived','blocked','missed','error')),
    last_reason TEXT,
    next_check_at_ms INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK((kind='start' AND instance_id IS NULL AND token_id IS NULL) OR
          (kind='catch' AND instance_id IS NOT NULL AND token_id IS NOT NULL)),
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version)
);
CREATE UNIQUE INDEX uq_bpmn_timer_start ON bpmn_timers(definition_id,version,node_id) WHERE kind='start';
CREATE UNIQUE INDEX uq_bpmn_timer_catch ON bpmn_timers(instance_id,token_id,node_id) WHERE kind='catch';
CREATE INDEX idx_bpmn_timers_due ON bpmn_timers(status,next_check_at_ms,due_at_ms,timer_id);
CREATE INDEX idx_bpmn_timers_instance ON bpmn_timers(instance_id,status);
ALTER TABLE bpmn_instances ADD COLUMN start_timer_id TEXT REFERENCES bpmn_timers(timer_id);
ALTER TABLE bpmn_instances ADD COLUMN start_occurrence INTEGER CHECK(start_occurrence IS NULL OR (typeof(start_occurrence) = 'integer' AND start_occurrence > 0));
CREATE UNIQUE INDEX uq_bpmn_timer_start_slot ON bpmn_instances(start_timer_id,start_occurrence) WHERE start_timer_id IS NOT NULL;
CREATE TRIGGER bpmn_instance_timer_pair_insert BEFORE INSERT ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;
CREATE TRIGGER bpmn_instance_timer_pair_update BEFORE UPDATE OF start_timer_id,start_occurrence ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;
"#;

fn bpmn_boundary_timers(conn: &Connection, version: i64, name: &str) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let fk_disabled: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        anyhow::ensure!(fk_disabled == 0, "boundary timer migration requires foreign keys disabled");
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            r#"
CREATE TABLE bpmn_timers_183 (
    timer_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version) = 'integer' AND version > 0),
    node_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('start','catch','boundary')),
    instance_id TEXT REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    token_id TEXT REFERENCES bpmn_tokens(token_id),
    rule_json TEXT NOT NULL,
    timezone TEXT NOT NULL,
    anchor_at_ms INTEGER NOT NULL,
    due_at_ms INTEGER,
    occurrence INTEGER NOT NULL CHECK(typeof(occurrence) = 'integer' AND occurrence > 0),
    revision INTEGER NOT NULL CHECK(typeof(revision) = 'integer' AND revision > 0),
    status TEXT NOT NULL CHECK(status IN ('pending','fired','cancelled','archived','blocked','missed','error')),
    last_reason TEXT,
    next_check_at_ms INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    CHECK((kind='start' AND instance_id IS NULL AND token_id IS NULL) OR
          (kind IN ('catch','boundary') AND instance_id IS NOT NULL AND token_id IS NOT NULL)),
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version)
);
INSERT INTO bpmn_timers_183 SELECT * FROM bpmn_timers;
DROP TRIGGER bpmn_instance_timer_pair_insert;
DROP TRIGGER bpmn_instance_timer_pair_update;
DROP TABLE bpmn_timers;
ALTER TABLE bpmn_timers_183 RENAME TO bpmn_timers;
CREATE UNIQUE INDEX uq_bpmn_timer_start ON bpmn_timers(definition_id,version,node_id) WHERE kind='start';
CREATE UNIQUE INDEX uq_bpmn_timer_activation ON bpmn_timers(instance_id,token_id,node_id) WHERE kind IN ('catch','boundary');
CREATE INDEX idx_bpmn_timers_due ON bpmn_timers(status,next_check_at_ms,due_at_ms,timer_id);
CREATE INDEX idx_bpmn_timers_instance ON bpmn_timers(instance_id,status);
ALTER TABLE bpmn_user_tasks ADD COLUMN token_id TEXT REFERENCES bpmn_tokens(token_id);
CREATE TRIGGER bpmn_instance_timer_pair_insert BEFORE INSERT ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;
CREATE TRIGGER bpmn_instance_timer_pair_update BEFORE UPDATE OF start_timer_id,start_occurrence ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;
"#,
        )?;

        let mut statement = tx.prepare(
            "SELECT user_task_id,instance_id,node_id,kind FROM bpmn_user_tasks WHERE status='open' ORDER BY user_task_id",
        )?;
        let open_tasks = statement
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        for (task_id, instance_id, node_id, kind) in open_tasks {
            let mut tokens = tx.prepare(
                "SELECT token_id FROM bpmn_tokens WHERE instance_id=?1 AND node_id=?2 AND status='waiting' ORDER BY token_id",
            )?;
            let waiting = tokens
                .query_map(rusqlite::params![instance_id, node_id], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            anyhow::ensure!(
                waiting.len() == 1,
                "open process task {task_id} requires exactly one waiting activation, found {}",
                waiting.len()
            );
            if kind == "verification" {
                let mut jobs = tx.prepare(
                    "SELECT DISTINCT token_id FROM bpmn_jobs WHERE instance_id=?1 AND node_id=?2 ORDER BY token_id",
                )?;
                let job_tokens = jobs
                    .query_map(rusqlite::params![instance_id, node_id], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                anyhow::ensure!(
                    job_tokens.len() == 1 && job_tokens[0] == waiting[0],
                    "verification task {task_id} must match its single waiting job activation"
                );
            }
            tx.execute(
                "UPDATE bpmn_user_tasks SET token_id=?1 WHERE user_task_id=?2",
                rusqlite::params![waiting[0], task_id],
            )?;
        }

        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(
            violations.is_empty(),
            "boundary timer migration foreign key violations: {}",
            violations.join("; ")
        );
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(integrity == "ok", "boundary timer migration integrity: {integrity}");
        tx.execute(
            "INSERT INTO _migrations (version,name) VALUES (?1,?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    let fk_enabled: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    anyhow::ensure!(fk_enabled == 1, "boundary timer migration could not restore foreign keys");
    result
}

const BPMN_SCOPES: &str = r#"
-- File: bpmn-b2c-schema-185.sql - exact scoped table rebuild inside one RustSelfManaged transaction.

-- Caller disables foreign_keys before BEGIN and restores it after success/failure.

-- Caller runs ownership/root-bijection checks, foreign_key_check and integrity_check before schema-version commit.

DROP TRIGGER bpmn_instance_timer_pair_insert;

DROP TRIGGER bpmn_instance_timer_pair_update;

DROP TRIGGER bpmn_message_envelope_immutable;

CREATE TABLE bpmn_scopes (
    scope_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    parent_scope_id TEXT,
    subprocess_node_id TEXT,
    parent_token_id TEXT,
    revision INTEGER,
    status TEXT,
    local_variables_json TEXT,
    created_at_ms INTEGER,
    updated_at_ms INTEGER,
    UNIQUE(instance_id,scope_id),
    UNIQUE(instance_id,parent_token_id),
    FOREIGN KEY(instance_id,parent_scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,parent_scope_id,parent_token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    CHECK((scope_id=instance_id AND parent_scope_id IS NULL AND subprocess_node_id IS NULL AND parent_token_id IS NULL AND revision IS NULL AND status IS NULL AND local_variables_json IS NULL AND created_at_ms IS NULL AND updated_at_ms IS NULL) OR
          (scope_id<>instance_id AND parent_scope_id IS NOT NULL AND subprocess_node_id IS NOT NULL AND parent_token_id IS NOT NULL AND revision IS NOT NULL AND typeof(revision)='integer' AND revision>0 AND status IS NOT NULL AND status IN ('running','waiting','completed','incident','cancelled') AND local_variables_json IS NOT NULL AND json_valid(local_variables_json) AND json_type(local_variables_json)='object' AND length(CAST(local_variables_json AS BLOB))<=262144 AND created_at_ms IS NOT NULL AND typeof(created_at_ms)='integer' AND updated_at_ms IS NOT NULL AND typeof(updated_at_ms)='integer'))
);
CREATE UNIQUE INDEX uq_bpmn_scope_root ON bpmn_scopes(instance_id) WHERE parent_scope_id IS NULL;
CREATE INDEX idx_bpmn_scopes_instance ON bpmn_scopes(instance_id,status,scope_id);
CREATE INDEX idx_bpmn_scopes_parent ON bpmn_scopes(instance_id,parent_scope_id,scope_id);
INSERT INTO bpmn_scopes(scope_id,instance_id) SELECT instance_id,instance_id FROM bpmn_instances;

CREATE TABLE bpmn_tokens_185 (
    token_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    arrival_edge_id TEXT,
    fork_stack_json TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('ready','waiting','joining','consumed','cancelled')),
    created_at_ms INTEGER NOT NULL,
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,token_id)
);

INSERT INTO bpmn_tokens_185(token_id,instance_id,scope_id,node_id,arrival_edge_id,fork_stack_json,status,created_at_ms)
SELECT token_id,instance_id,instance_id,node_id,arrival_edge_id,fork_stack_json,status,created_at_ms FROM bpmn_tokens;

CREATE TABLE bpmn_and_receipts_185 (
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    join_node_id TEXT NOT NULL,
    activation_id TEXT NOT NULL,
    branch_edge_id TEXT NOT NULL,
    token_id TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY(instance_id,scope_id,join_node_id,activation_id,branch_edge_id),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_and_receipts_185(instance_id,scope_id,join_node_id,activation_id,branch_edge_id,token_id,created_at_ms)
SELECT instance_id,instance_id,join_node_id,activation_id,branch_edge_id,token_id,created_at_ms FROM bpmn_and_receipts;

CREATE TABLE bpmn_user_tasks_185 (
    user_task_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    name TEXT NOT NULL,
    assignee_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    kind TEXT NOT NULL CHECK(kind IN ('work','verification')),
    status TEXT NOT NULL CHECK(status IN ('open','completed','cancelled')),
    outputs_json TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(typeof(revision) = 'integer' AND revision > 0),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    token_id TEXT REFERENCES bpmn_tokens(token_id),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    CHECK(status<>'open' OR token_id IS NOT NULL)
);

INSERT INTO bpmn_user_tasks_185(user_task_id,instance_id,scope_id,node_id,name,assignee_user_id,kind,status,outputs_json,revision,created_at_ms,updated_at_ms,token_id)
SELECT user_task_id,instance_id,instance_id,node_id,name,assignee_user_id,kind,status,outputs_json,revision,created_at_ms,updated_at_ms,token_id FROM bpmn_user_tasks;

CREATE TABLE bpmn_jobs_185 (
    job_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    input_json TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('queued','running','completed','error','cancelled')),
    attempt INTEGER NOT NULL DEFAULT 0 CHECK(typeof(attempt) = 'integer' AND attempt >= 0 AND attempt <= 4294967295),
    fence INTEGER NOT NULL DEFAULT 0 CHECK(typeof(fence) = 'integer' AND fence >= 0),
    worker_id TEXT,
    lease_until_ms INTEGER,
    result_json TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    result_origin TEXT CHECK(result_origin IS NULL OR result_origin IN ('envelope','contract','platform')),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,job_id)
);

INSERT INTO bpmn_jobs_185(job_id,instance_id,scope_id,node_id,token_id,input_json,status,attempt,fence,worker_id,lease_until_ms,result_json,created_at_ms,updated_at_ms,result_origin)
SELECT job_id,instance_id,instance_id,node_id,token_id,input_json,status,attempt,fence,worker_id,lease_until_ms,result_json,created_at_ms,updated_at_ms,result_origin FROM bpmn_jobs;

CREATE TABLE bpmn_incidents_185 (
    incident_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    node_id TEXT,
    job_id TEXT,
    code TEXT NOT NULL,
    message TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    resolved_at_ms INTEGER,
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,job_id) REFERENCES bpmn_jobs(instance_id,scope_id,job_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_incidents_185(incident_id,instance_id,scope_id,node_id,job_id,code,message,at_ms,resolved_at_ms)
SELECT incident_id,instance_id,instance_id,node_id,job_id,code,message,at_ms,resolved_at_ms FROM bpmn_incidents;

CREATE TABLE bpmn_events_185 (
    event_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    seq INTEGER NOT NULL CHECK(typeof(seq) = 'integer' AND seq > 0),
    at_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    node_id TEXT,
    actor_user_id TEXT,
    data_json TEXT NOT NULL,
    UNIQUE(instance_id, seq),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,event_id)
);

INSERT INTO bpmn_events_185(event_id,instance_id,scope_id,seq,at_ms,kind,node_id,actor_user_id,data_json)
SELECT event_id,instance_id,instance_id,seq,at_ms,kind,node_id,actor_user_id,data_json FROM bpmn_events;

CREATE TABLE bpmn_timers_185 (
    timer_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version) = 'integer' AND version > 0),
    node_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('start','catch','boundary')),
    instance_id TEXT REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT,
    token_id TEXT REFERENCES bpmn_tokens(token_id),
    rule_json TEXT NOT NULL,
    timezone TEXT NOT NULL,
    anchor_at_ms INTEGER NOT NULL,
    due_at_ms INTEGER,
    occurrence INTEGER NOT NULL CHECK(typeof(occurrence) = 'integer' AND occurrence > 0),
    revision INTEGER NOT NULL CHECK(typeof(revision) = 'integer' AND revision > 0),
    status TEXT NOT NULL CHECK(status IN ('pending','fired','cancelled','archived','blocked','missed','error')),
    last_reason TEXT,
    next_check_at_ms INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    race_id TEXT REFERENCES bpmn_event_races(race_id),
    CHECK((kind='start' AND instance_id IS NULL AND scope_id IS NULL AND token_id IS NULL) OR
          (kind IN ('catch','boundary') AND instance_id IS NOT NULL AND scope_id IS NOT NULL AND token_id IS NOT NULL)),
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,timer_id),
    FOREIGN KEY(instance_id,scope_id,race_id) REFERENCES bpmn_event_races(instance_id,scope_id,race_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_timers_185(timer_id,org_id,definition_id,version,node_id,kind,instance_id,scope_id,token_id,rule_json,timezone,anchor_at_ms,due_at_ms,occurrence,revision,status,last_reason,next_check_at_ms,created_at_ms,updated_at_ms,race_id)
SELECT timer_id,org_id,definition_id,version,node_id,kind,instance_id,CASE WHEN kind='start' THEN NULL ELSE instance_id END,token_id,rule_json,timezone,anchor_at_ms,due_at_ms,occurrence,revision,status,last_reason,next_check_at_ms,created_at_ms,updated_at_ms,race_id FROM bpmn_timers;

CREATE TABLE bpmn_event_races_185 (
    race_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    gateway_node_id TEXT NOT NULL,
    activation_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('open','won','cancelled')),
    winner_node_id TEXT,
    winner_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    winner_timer_id TEXT REFERENCES bpmn_timers(timer_id),
    won_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(instance_id,gateway_node_id,activation_id),
    CHECK((status='won' AND winner_node_id IS NOT NULL AND won_at_ms IS NOT NULL AND ((winner_subscription_id IS NOT NULL AND winner_timer_id IS NULL) OR (winner_subscription_id IS NULL AND winner_timer_id IS NOT NULL))) OR (status IN ('open','cancelled') AND winner_node_id IS NULL AND winner_subscription_id IS NULL AND winner_timer_id IS NULL AND won_at_ms IS NULL)),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,race_id),
    FOREIGN KEY(instance_id,scope_id,winner_subscription_id) REFERENCES bpmn_event_subscriptions(instance_id,scope_id,subscription_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,winner_timer_id) REFERENCES bpmn_timers(instance_id,scope_id,timer_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_event_races_185(race_id,instance_id,scope_id,gateway_node_id,activation_id,revision,status,winner_node_id,winner_subscription_id,winner_timer_id,won_at_ms,created_at_ms,updated_at_ms)
SELECT race_id,instance_id,instance_id,gateway_node_id,activation_id,revision,status,winner_node_id,winner_subscription_id,winner_timer_id,won_at_ms,created_at_ms,updated_at_ms FROM bpmn_event_races;

CREATE TABLE bpmn_event_subscriptions_185 (
    subscription_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    kind TEXT NOT NULL CHECK(kind IN ('message_catch','boundary_message','boundary_error')),
    message_name TEXT,
    correlation_key TEXT,
    error_code TEXT,
    race_id TEXT REFERENCES bpmn_event_races(race_id),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('open','consumed','cancelled','error')),
    last_reason TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
    UNIQUE(instance_id,node_id,token_id),
    CHECK((kind='boundary_error' AND message_name IS NULL AND correlation_key IS NULL AND race_id IS NULL) OR (kind IN ('message_catch','boundary_message') AND error_code IS NULL AND ((status='error' AND correlation_key IS NULL) OR (message_name IS NOT NULL AND length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256 AND correlation_key IS NOT NULL AND length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256)))),
    CHECK(kind='message_catch' OR race_id IS NULL),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,subscription_id),
    FOREIGN KEY(instance_id,scope_id,race_id) REFERENCES bpmn_event_races(instance_id,scope_id,race_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_event_subscriptions_185(subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms)
SELECT subscription_id,instance_id,instance_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions;

CREATE TABLE bpmn_messages_185 (
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    sender_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    message_id TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('api','process')),
    target_kind TEXT NOT NULL CHECK(target_kind IN ('start','catch')),
    definition_id TEXT NOT NULL REFERENCES bpmn_definitions(definition_id),
    target_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    target_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    message_name TEXT NOT NULL CHECK(length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256),
    correlation_key TEXT NOT NULL CHECK(length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256),
    payload_json TEXT,
    payload_sha256 TEXT NOT NULL,
    payload_bytes INTEGER NOT NULL CHECK(typeof(payload_bytes)='integer' AND payload_bytes BETWEEN 1 AND 262144),
    ttl_seconds INTEGER NOT NULL CHECK(typeof(ttl_seconds)='integer' AND ttl_seconds BETWEEN 1 AND 604800),
    received_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL CHECK(expires_at_ms>received_at_ms),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('pending','blocked','ambiguous','delivered','expired','cancelled','error')),
    last_reason TEXT,
    next_check_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    payload_pruned_at_ms INTEGER,
    resolved_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    resolved_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    resolved_token_id TEXT REFERENCES bpmn_tokens(token_id),
    matched_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    matched_version INTEGER CHECK(matched_version IS NULL OR (typeof(matched_version)='integer' AND matched_version>0)),
    matched_node_id TEXT,
    matched_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    delivered_at_ms INTEGER,
    source_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    source_scope_id TEXT,
    source_definition_id TEXT,
    source_version INTEGER,
    source_node_id TEXT,
    source_activation_id TEXT,
    source_event_id TEXT REFERENCES bpmn_events(event_id),
    PRIMARY KEY(org_id,sender_user_id,message_id),
    UNIQUE(source_instance_id,source_activation_id,source_node_id),
    CHECK((origin='api' AND source_scope_id IS NULL AND source_instance_id IS NULL AND source_definition_id IS NULL AND source_version IS NULL AND source_node_id IS NULL AND source_activation_id IS NULL AND source_event_id IS NULL) OR (origin='process' AND source_scope_id IS NOT NULL AND source_instance_id IS NOT NULL AND source_definition_id IS NOT NULL AND source_version IS NOT NULL AND source_node_id IS NOT NULL AND source_activation_id IS NOT NULL AND source_event_id IS NOT NULL)),
    CHECK((target_kind='start' AND target_instance_id IS NULL AND target_subscription_id IS NULL) OR (target_kind='catch' AND (target_subscription_id IS NULL OR target_instance_id IS NOT NULL))),
    CHECK((resolved_instance_id IS NULL AND resolved_subscription_id IS NULL AND resolved_token_id IS NULL) OR (target_kind='catch' AND resolved_instance_id IS NOT NULL AND resolved_subscription_id IS NOT NULL AND resolved_token_id IS NOT NULL)),
    CHECK((status='delivered' AND matched_instance_id IS NOT NULL AND matched_version IS NOT NULL AND matched_node_id IS NOT NULL AND delivered_at_ms IS NOT NULL) OR (status<>'delivered' AND matched_instance_id IS NULL AND matched_version IS NULL AND matched_node_id IS NULL AND matched_subscription_id IS NULL AND delivered_at_ms IS NULL)),
    CHECK((payload_json IS NOT NULL AND payload_pruned_at_ms IS NULL) OR (payload_json IS NULL AND payload_pruned_at_ms IS NOT NULL AND status IN ('delivered','expired','cancelled','error'))),
    FOREIGN KEY(source_instance_id,source_scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(source_instance_id,source_scope_id,source_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_messages_185(org_id,sender_user_id,message_id,request_hash,origin,target_kind,definition_id,target_instance_id,target_subscription_id,message_name,correlation_key,payload_json,payload_sha256,payload_bytes,ttl_seconds,received_at_ms,expires_at_ms,revision,status,last_reason,next_check_at_ms,updated_at_ms,payload_pruned_at_ms,resolved_instance_id,resolved_subscription_id,resolved_token_id,matched_instance_id,matched_version,matched_node_id,matched_subscription_id,delivered_at_ms,source_instance_id,source_scope_id,source_definition_id,source_version,source_node_id,source_activation_id,source_event_id)
SELECT org_id,sender_user_id,message_id,request_hash,origin,target_kind,definition_id,target_instance_id,target_subscription_id,message_name,correlation_key,payload_json,payload_sha256,payload_bytes,ttl_seconds,received_at_ms,expires_at_ms,revision,status,last_reason,next_check_at_ms,updated_at_ms,payload_pruned_at_ms,resolved_instance_id,resolved_subscription_id,resolved_token_id,matched_instance_id,matched_version,matched_node_id,matched_subscription_id,delivered_at_ms,source_instance_id,CASE WHEN origin='process' THEN source_instance_id ELSE NULL END,source_definition_id,source_version,source_node_id,source_activation_id,source_event_id FROM bpmn_messages;

DROP TABLE bpmn_messages;

DROP TABLE bpmn_event_subscriptions;

DROP TABLE bpmn_event_races;

DROP TABLE bpmn_timers;

DROP TABLE bpmn_events;

DROP TABLE bpmn_incidents;

DROP TABLE bpmn_jobs;

DROP TABLE bpmn_user_tasks;

DROP TABLE bpmn_and_receipts;

DROP TABLE bpmn_tokens;

ALTER TABLE bpmn_tokens_185 RENAME TO bpmn_tokens;

ALTER TABLE bpmn_and_receipts_185 RENAME TO bpmn_and_receipts;

ALTER TABLE bpmn_user_tasks_185 RENAME TO bpmn_user_tasks;

ALTER TABLE bpmn_jobs_185 RENAME TO bpmn_jobs;

ALTER TABLE bpmn_incidents_185 RENAME TO bpmn_incidents;

ALTER TABLE bpmn_events_185 RENAME TO bpmn_events;

ALTER TABLE bpmn_timers_185 RENAME TO bpmn_timers;

ALTER TABLE bpmn_event_races_185 RENAME TO bpmn_event_races;

ALTER TABLE bpmn_event_subscriptions_185 RENAME TO bpmn_event_subscriptions;

ALTER TABLE bpmn_messages_185 RENAME TO bpmn_messages;

CREATE INDEX idx_bpmn_tokens_instance ON bpmn_tokens(instance_id,scope_id,status);

CREATE INDEX idx_bpmn_user_tasks_assignee ON bpmn_user_tasks(assignee_user_id, status, updated_at_ms DESC);

CREATE INDEX idx_bpmn_jobs_claim ON bpmn_jobs(status, lease_until_ms, created_at_ms);

CREATE INDEX idx_bpmn_incidents_instance ON bpmn_incidents(instance_id, resolved_at_ms);

CREATE INDEX idx_bpmn_event_races_instance ON bpmn_event_races(instance_id,status,created_at_ms,race_id);

CREATE INDEX idx_bpmn_subscriptions_match ON bpmn_event_subscriptions(org_id,definition_id,message_name,correlation_key,status,instance_id,subscription_id);

CREATE INDEX idx_bpmn_subscriptions_instance ON bpmn_event_subscriptions(instance_id,status,created_at_ms,subscription_id);

CREATE INDEX idx_bpmn_subscriptions_race ON bpmn_event_subscriptions(race_id);

CREATE INDEX idx_bpmn_timers_race ON bpmn_timers(race_id);

CREATE INDEX idx_bpmn_messages_due ON bpmn_messages(status,next_check_at_ms,received_at_ms,sender_user_id,message_id);

CREATE INDEX idx_bpmn_messages_target ON bpmn_messages(org_id,definition_id,message_name,correlation_key,target_instance_id,status);

CREATE INDEX idx_bpmn_messages_source ON bpmn_messages(source_instance_id,source_scope_id,status,received_at_ms);

CREATE INDEX idx_bpmn_messages_sender ON bpmn_messages(org_id,sender_user_id,received_at_ms,message_id);

CREATE INDEX idx_bpmn_messages_prune ON bpmn_messages(status,payload_pruned_at_ms,updated_at_ms);

CREATE UNIQUE INDEX uq_bpmn_timer_start ON bpmn_timers(definition_id,version,node_id) WHERE kind='start';

CREATE INDEX idx_bpmn_timers_due ON bpmn_timers(status,next_check_at_ms,due_at_ms,timer_id);

CREATE INDEX idx_bpmn_timers_instance ON bpmn_timers(instance_id,status);

CREATE UNIQUE INDEX uq_bpmn_timer_activation ON bpmn_timers(instance_id,token_id,node_id) WHERE kind IN ('catch','boundary');

CREATE TRIGGER bpmn_instance_timer_pair_insert BEFORE INSERT ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;

CREATE TRIGGER bpmn_instance_timer_pair_update BEFORE UPDATE OF start_timer_id,start_occurrence ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;

CREATE TRIGGER bpmn_message_envelope_immutable BEFORE UPDATE ON bpmn_messages
WHEN NEW.org_id IS NOT OLD.org_id OR NEW.sender_user_id IS NOT OLD.sender_user_id OR NEW.message_id IS NOT OLD.message_id OR NEW.request_hash IS NOT OLD.request_hash OR NEW.origin IS NOT OLD.origin OR NEW.target_kind IS NOT OLD.target_kind OR NEW.definition_id IS NOT OLD.definition_id OR NEW.target_instance_id IS NOT OLD.target_instance_id OR NEW.target_subscription_id IS NOT OLD.target_subscription_id OR NEW.message_name IS NOT OLD.message_name OR NEW.correlation_key IS NOT OLD.correlation_key OR NEW.payload_sha256 IS NOT OLD.payload_sha256 OR NEW.payload_bytes IS NOT OLD.payload_bytes OR NEW.ttl_seconds IS NOT OLD.ttl_seconds OR NEW.received_at_ms IS NOT OLD.received_at_ms OR NEW.expires_at_ms IS NOT OLD.expires_at_ms OR NEW.source_instance_id IS NOT OLD.source_instance_id OR NEW.source_scope_id IS NOT OLD.source_scope_id OR NEW.source_definition_id IS NOT OLD.source_definition_id OR NEW.source_version IS NOT OLD.source_version OR NEW.source_node_id IS NOT OLD.source_node_id OR NEW.source_activation_id IS NOT OLD.source_activation_id OR NEW.source_event_id IS NOT OLD.source_event_id OR (NEW.payload_json IS NOT OLD.payload_json AND NOT (OLD.payload_json IS NOT NULL AND NEW.payload_json IS NULL AND NEW.payload_pruned_at_ms IS NOT NULL AND NEW.status IN ('delivered','expired','cancelled','error')))
BEGIN SELECT RAISE(ABORT,'BPMN message envelope is immutable'); END;
"#;

fn bpmn_scopes(conn: &Connection, version: i64, name: &str) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let fk_disabled: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        anyhow::ensure!(fk_disabled == 0, "scope migration requires foreign keys disabled");
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(BPMN_SCOPES)?;
        let missing_roots: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bpmn_instances i WHERE NOT EXISTS (SELECT 1 FROM bpmn_scopes s WHERE s.instance_id=i.instance_id AND s.scope_id=i.instance_id AND s.parent_scope_id IS NULL)",
            [], |row| row.get(0),
        )?;
        let orphan_roots: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bpmn_scopes s WHERE s.parent_scope_id IS NULL AND NOT EXISTS (SELECT 1 FROM bpmn_instances i WHERE i.instance_id=s.instance_id AND i.instance_id=s.scope_id)",
            [], |row| row.get(0),
        )?;
        anyhow::ensure!(missing_roots == 0 && orphan_roots == 0,
            "scope migration root identity mismatch: {missing_roots} missing, {orphan_roots} orphaned");
        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(violations.is_empty(),
            "scope migration foreign key violations: {}", violations.join("; "));
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(integrity == "ok", "scope migration integrity: {integrity}");
        tx.execute("INSERT INTO _migrations (version,name) VALUES (?1,?2)", rusqlite::params![version,name])?;
        tx.commit()?;
        Ok(())
    })();
    let restored = conn.execute_batch("PRAGMA foreign_keys = ON;").and_then(|()| {
        conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0))
    });
    match result {
        Err(error) => Err(error),
        Ok(()) => {
            let enabled = restored?;
            anyhow::ensure!(enabled == 1, "scope migration could not restore foreign keys");
            Ok(())
        }
    }
}

const BPMN_CALLS_AND_TERMINAL_ERRORS: &str = r#"
-- File: bpmn-b2d-schema-186.sql - exact CallActivity and terminal Error rebuild.
-- RustSelfManaged: foreign_keys OFF before BEGIN, checks before COMMIT, restore ON on every exit.
DROP TRIGGER bpmn_instance_timer_pair_insert;
DROP TRIGGER bpmn_instance_timer_pair_update;
CREATE TABLE bpmn_instances_186 (
 instance_id TEXT PRIMARY KEY,
 definition_id TEXT NOT NULL,
 version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
 org_id TEXT NOT NULL REFERENCES organizations(org_id),
 initiator_user_id TEXT NOT NULL REFERENCES user_accounts(id),
 revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
 status TEXT NOT NULL CHECK(status IN ('running','waiting','completed','incident','cancelled','error')),
 variables_json TEXT NOT NULL,
 created_at_ms INTEGER NOT NULL,
 updated_at_ms INTEGER NOT NULL,
 start_timer_id TEXT REFERENCES bpmn_timers(timer_id),
 start_occurrence INTEGER CHECK(start_occurrence IS NULL OR (typeof(start_occurrence)='integer' AND start_occurrence>0)),
 terminal_error_json TEXT CHECK(terminal_error_json IS NULL OR (json_valid(terminal_error_json) AND json_type(terminal_error_json)='object' AND length(CAST(terminal_error_json AS BLOB))<=4096)),
 error_event_id TEXT,
 error_scope_id TEXT,
 CHECK((status='error' AND terminal_error_json IS NOT NULL AND error_event_id IS NOT NULL AND error_scope_id IS NOT NULL) OR (status<>'error' AND terminal_error_json IS NULL AND error_event_id IS NULL AND error_scope_id IS NULL)),
 FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
 FOREIGN KEY(instance_id,error_scope_id,error_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED
);
INSERT INTO bpmn_instances_186(instance_id,definition_id,version,org_id,initiator_user_id,revision,status,variables_json,created_at_ms,updated_at_ms,start_timer_id,start_occurrence)
 SELECT instance_id,definition_id,version,org_id,initiator_user_id,revision,status,variables_json,created_at_ms,updated_at_ms,start_timer_id,start_occurrence FROM bpmn_instances;
CREATE TABLE bpmn_scopes_186 (
 scope_id TEXT PRIMARY KEY,
 instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
 parent_scope_id TEXT,
 subprocess_node_id TEXT,
 parent_token_id TEXT,
 revision INTEGER,
 status TEXT,
 local_variables_json TEXT,
 created_at_ms INTEGER,
 updated_at_ms INTEGER,
 terminal_error_json TEXT CHECK(terminal_error_json IS NULL OR (json_valid(terminal_error_json) AND json_type(terminal_error_json)='object' AND length(CAST(terminal_error_json AS BLOB))<=4096)),
 error_event_id TEXT,
 error_scope_id TEXT,
 UNIQUE(instance_id,scope_id),
 UNIQUE(instance_id,parent_token_id),
 FOREIGN KEY(instance_id,parent_scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
 FOREIGN KEY(instance_id,parent_scope_id,parent_token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
 FOREIGN KEY(instance_id,error_scope_id,error_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
 CHECK((scope_id=instance_id AND parent_scope_id IS NULL AND subprocess_node_id IS NULL AND parent_token_id IS NULL AND revision IS NULL AND status IS NULL AND local_variables_json IS NULL AND created_at_ms IS NULL AND updated_at_ms IS NULL AND terminal_error_json IS NULL AND error_event_id IS NULL AND error_scope_id IS NULL) OR
 (scope_id<>instance_id AND parent_scope_id IS NOT NULL AND subprocess_node_id IS NOT NULL AND parent_token_id IS NOT NULL AND typeof(revision)='integer' AND revision>0 AND status IN ('running','waiting','completed','incident','cancelled','error') AND local_variables_json IS NOT NULL AND json_valid(local_variables_json) AND json_type(local_variables_json)='object' AND length(CAST(local_variables_json AS BLOB))<=262144 AND typeof(created_at_ms)='integer' AND typeof(updated_at_ms)='integer' AND
 ((status='error' AND terminal_error_json IS NOT NULL AND error_event_id IS NOT NULL AND error_scope_id IS NOT NULL) OR (status<>'error' AND terminal_error_json IS NULL AND error_event_id IS NULL AND error_scope_id IS NULL))))
);
INSERT INTO bpmn_scopes_186(scope_id,instance_id,parent_scope_id,subprocess_node_id,parent_token_id,revision,status,local_variables_json,created_at_ms,updated_at_ms)
 SELECT scope_id,instance_id,parent_scope_id,subprocess_node_id,parent_token_id,revision,status,local_variables_json,created_at_ms,updated_at_ms FROM bpmn_scopes;
DROP TABLE bpmn_scopes;
DROP TABLE bpmn_instances;
ALTER TABLE bpmn_instances_186 RENAME TO bpmn_instances;
ALTER TABLE bpmn_scopes_186 RENAME TO bpmn_scopes;
CREATE INDEX idx_bpmn_instances_initiator ON bpmn_instances(org_id,initiator_user_id,updated_at_ms DESC);
CREATE UNIQUE INDEX uq_bpmn_timer_start_slot ON bpmn_instances(start_timer_id,start_occurrence) WHERE start_timer_id IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_scope_root ON bpmn_scopes(instance_id) WHERE parent_scope_id IS NULL;
CREATE INDEX idx_bpmn_scopes_instance ON bpmn_scopes(instance_id,status,scope_id);
CREATE INDEX idx_bpmn_scopes_parent ON bpmn_scopes(instance_id,parent_scope_id,scope_id);
CREATE TABLE bpmn_call_pins (
 definition_id TEXT NOT NULL,
 version INTEGER NOT NULL,
 node_id TEXT NOT NULL,
 called_definition_id TEXT NOT NULL,
 called_version INTEGER NOT NULL CHECK(typeof(called_version)='integer' AND called_version>0),
 called_element_json TEXT NOT NULL CHECK(json_valid(called_element_json)),
 model_sha256 TEXT NOT NULL CHECK(length(model_sha256)=64),
 PRIMARY KEY(definition_id,version,node_id),
 FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT,
 FOREIGN KEY(called_definition_id,called_version) REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT
);
CREATE TABLE bpmn_call_dependencies (
 definition_id TEXT NOT NULL,
 version INTEGER NOT NULL,
 called_definition_id TEXT NOT NULL,
 called_version INTEGER NOT NULL,
 model_sha256 TEXT NOT NULL CHECK(length(model_sha256)=64),
 PRIMARY KEY(definition_id,version,called_definition_id,called_version),
 FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT,
 FOREIGN KEY(called_definition_id,called_version) REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT
);
CREATE TRIGGER bpmn_call_pin_immutable BEFORE UPDATE ON bpmn_call_pins BEGIN SELECT RAISE(ABORT,'process call pin is immutable'); END;
CREATE TRIGGER bpmn_call_dependency_immutable BEFORE UPDATE ON bpmn_call_dependencies BEGIN SELECT RAISE(ABORT,'process call dependency is immutable'); END;
CREATE TABLE bpmn_calls (
 call_id TEXT PRIMARY KEY,
 parent_instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
 parent_scope_id TEXT NOT NULL,
 parent_token_id TEXT NOT NULL,
 call_node_id TEXT NOT NULL,
 child_instance_id TEXT NOT NULL UNIQUE REFERENCES bpmn_instances(instance_id) DEFERRABLE INITIALLY DEFERRED,
 definition_id TEXT NOT NULL,
 version INTEGER NOT NULL,
 called_definition_id TEXT NOT NULL,
 called_version INTEGER NOT NULL,
 model_sha256 TEXT NOT NULL CHECK(length(model_sha256)=64),
 revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
 status TEXT NOT NULL CHECK(status IN ('waiting','returned','error','cancelled','return_incident')),
 created_at_ms INTEGER NOT NULL,
 updated_at_ms INTEGER NOT NULL,
 UNIQUE(parent_instance_id,parent_token_id),
 FOREIGN KEY(parent_instance_id,parent_scope_id,parent_token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
 FOREIGN KEY(definition_id,version,call_node_id) REFERENCES bpmn_call_pins(definition_id,version,node_id),
 FOREIGN KEY(called_definition_id,called_version) REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT
);
CREATE INDEX idx_bpmn_calls_parent ON bpmn_calls(parent_instance_id,status,created_at_ms,call_id);
CREATE INDEX idx_bpmn_calls_parent_scope ON bpmn_calls(parent_instance_id,parent_scope_id,status);
CREATE TRIGGER bpmn_call_identity_immutable BEFORE UPDATE ON bpmn_calls
 WHEN NEW.call_id IS NOT OLD.call_id OR NEW.parent_instance_id IS NOT OLD.parent_instance_id OR NEW.parent_scope_id IS NOT OLD.parent_scope_id OR NEW.parent_token_id IS NOT OLD.parent_token_id OR NEW.call_node_id IS NOT OLD.call_node_id OR NEW.child_instance_id IS NOT OLD.child_instance_id OR NEW.definition_id IS NOT OLD.definition_id OR NEW.version IS NOT OLD.version OR NEW.called_definition_id IS NOT OLD.called_definition_id OR NEW.called_version IS NOT OLD.called_version OR NEW.model_sha256 IS NOT OLD.model_sha256 OR NEW.created_at_ms IS NOT OLD.created_at_ms
 BEGIN SELECT RAISE(ABORT,'process call identity is immutable'); END;
CREATE TRIGGER bpmn_instance_timer_pair_insert BEFORE INSERT ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;

CREATE TRIGGER bpmn_instance_timer_pair_update BEFORE UPDATE OF start_timer_id,start_occurrence ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;

"#;

fn bpmn_calls_and_terminal_errors(conn: &Connection, version: i64, name: &str) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let fk_disabled: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        anyhow::ensure!(fk_disabled == 0, "call migration requires foreign keys disabled");
        let tx = conn.unchecked_transaction()?;
        let old_instances: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_instances", [], |row| row.get(0))?;
        let old_scopes: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_scopes", [], |row| row.get(0))?;
        tx.execute_batch(BPMN_CALLS_AND_TERMINAL_ERRORS)?;
        let new_instances: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_instances", [], |row| row.get(0))?;
        let new_scopes: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_scopes", [], |row| row.get(0))?;
        anyhow::ensure!(old_instances == new_instances && old_scopes == new_scopes,
            "call migration changed legacy instance or scope counts");
        let invalid_roots: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bpmn_instances i WHERE NOT EXISTS (SELECT 1 FROM bpmn_scopes s WHERE s.instance_id=i.instance_id AND s.scope_id=i.instance_id AND s.parent_scope_id IS NULL AND s.revision IS NULL AND s.status IS NULL AND s.local_variables_json IS NULL AND s.terminal_error_json IS NULL AND s.error_event_id IS NULL AND s.error_scope_id IS NULL)",
            [], |row| row.get(0),
        )?;
        let orphan_roots: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bpmn_scopes s WHERE s.parent_scope_id IS NULL AND NOT EXISTS (SELECT 1 FROM bpmn_instances i WHERE i.instance_id=s.instance_id AND i.instance_id=s.scope_id)",
            [], |row| row.get(0),
        )?;
        anyhow::ensure!(invalid_roots == 0 && orphan_roots == 0,
            "call migration root identity mismatch: {invalid_roots} invalid, {orphan_roots} orphaned");
        let invalid_waits: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bpmn_scopes s WHERE s.parent_scope_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM bpmn_tokens t WHERE t.instance_id=s.instance_id AND t.scope_id=s.parent_scope_id AND t.token_id=s.parent_token_id)",
            [], |row| row.get(0),
        )?;
        anyhow::ensure!(invalid_waits == 0, "call migration has {invalid_waits} invalid parent waits");
        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(violations.is_empty(),
            "call migration foreign key violations: {}", violations.join("; "));
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(integrity == "ok", "call migration integrity: {integrity}");
        tx.execute("INSERT INTO _migrations (version,name) VALUES (?1,?2)", rusqlite::params![version,name])?;
        tx.commit()?;
        Ok(())
    })();
    let restored = conn.execute_batch("PRAGMA foreign_keys = ON;").and_then(|()| {
        conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0))
    });
    match result {
        Err(error) => Err(error),
        Ok(()) => {
            let enabled = restored?;
            anyhow::ensure!(enabled == 1, "call migration could not restore foreign keys");
            Ok(())
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyForkFrame {
    activation_id: String,
    split_node_id: String,
    join_node_id: String,
    branch_edge_id: String,
}

const BPMN_BOUNDARY_ESCALATION_SUBSCRIPTIONS: &str = r#"
CREATE TABLE bpmn_event_subscriptions_188 (
    subscription_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    kind TEXT NOT NULL CHECK(kind IN ('message_catch','boundary_message','boundary_error','boundary_escalation')),
    message_name TEXT,
    correlation_key TEXT,
    error_code TEXT,
    escalation_code TEXT,
    race_id TEXT REFERENCES bpmn_event_races(race_id),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('open','consumed','cancelled','error')),
    last_reason TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
    UNIQUE(instance_id,node_id,token_id),
    CHECK(
        (kind='boundary_error' AND message_name IS NULL AND correlation_key IS NULL AND race_id IS NULL AND escalation_code IS NULL)
        OR (kind='boundary_escalation' AND message_name IS NULL AND correlation_key IS NULL AND error_code IS NULL AND race_id IS NULL
            AND (escalation_code IS NULL OR (typeof(escalation_code)='text' AND length(CAST(escalation_code AS BLOB)) BETWEEN 1 AND 64 AND escalation_code NOT GLOB '*[^A-Za-z0-9_.:-]*')))
        OR (kind IN ('message_catch','boundary_message') AND error_code IS NULL AND escalation_code IS NULL
            AND ((status='error' AND correlation_key IS NULL) OR (message_name IS NOT NULL AND length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256 AND correlation_key IS NOT NULL AND length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256)))
    ),
    CHECK(kind='message_catch' OR race_id IS NULL),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,subscription_id),
    FOREIGN KEY(instance_id,scope_id,race_id) REFERENCES bpmn_event_races(instance_id,scope_id,race_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_event_subscriptions_188(subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms)
SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,NULL,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions;
"#;

const BPMN_BOUNDARY_ESCALATION_SUBSCRIPTIONS_SWAP: &str = r#"
DROP TABLE bpmn_event_subscriptions;
ALTER TABLE bpmn_event_subscriptions_188 RENAME TO bpmn_event_subscriptions;
CREATE INDEX idx_bpmn_subscriptions_match ON bpmn_event_subscriptions(org_id,definition_id,message_name,correlation_key,status,instance_id,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_instance ON bpmn_event_subscriptions(instance_id,status,created_at_ms,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_race ON bpmn_event_subscriptions(race_id);
CREATE UNIQUE INDEX uq_bpmn_escalation_exact_open ON bpmn_event_subscriptions(instance_id,scope_id,token_id,escalation_code) WHERE kind='boundary_escalation' AND status='open' AND escalation_code IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_escalation_catchall_open ON bpmn_event_subscriptions(instance_id,scope_id,token_id) WHERE kind='boundary_escalation' AND status='open' AND escalation_code IS NULL;
"#;

fn bpmn_boundary_escalation_subscriptions(
    conn: &Connection,
    version: i64,
    name: &str,
) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let disabled: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        anyhow::ensure!(
            disabled == 0,
            "escalation migration requires foreign keys disabled"
        );
        let tx = conn.unchecked_transaction()?;
        let old_count: i64 =
            tx.query_row("SELECT COUNT(*) FROM bpmn_event_subscriptions", [], |row| {
                row.get(0)
            })?;
        tx.execute_batch(BPMN_BOUNDARY_ESCALATION_SUBSCRIPTIONS)?;
        let new_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bpmn_event_subscriptions_188",
            [],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            old_count == new_count,
            "escalation migration changed subscription count"
        );
        let changed: i64 = tx.query_row(
            "SELECT COUNT(*) FROM (SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions EXCEPT SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions_188)",
            [], |row| row.get(0),
        )?;
        anyhow::ensure!(
            changed == 0,
            "escalation migration changed an existing subscription row"
        );
        let filled: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bpmn_event_subscriptions_188 WHERE escalation_code IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            filled == 0,
            "escalation migration populated a legacy escalation code"
        );
        tx.execute_batch(BPMN_BOUNDARY_ESCALATION_SUBSCRIPTIONS_SWAP)?;
        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(
            violations.is_empty(),
            "escalation migration foreign key violations: {}",
            violations.join("; ")
        );
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(
            integrity == "ok",
            "escalation migration integrity: {integrity}"
        );
        tx.execute(
            "INSERT INTO _migrations (version,name) VALUES (?1,?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();
    let restored = conn
        .execute_batch("PRAGMA foreign_keys = ON;")
        .and_then(|()| conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0)));
    match (result, restored) {
        (Ok(()), Ok(1)) => Ok(()),
        (Ok(()), Ok(_)) => anyhow::bail!("escalation migration could not restore foreign keys"),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(error), Ok(1)) => Err(error),
        (Err(error), Ok(_)) => {
            Err(error.context("escalation migration could not restore foreign keys"))
        }
        (Err(error), Err(restore)) => Err(error.context(format!(
            "escalation migration could not restore foreign keys: {restore}"
        ))),
    }
}

const BPMN_PROCESS_ACTIVITY_REPETITION: &str = r#"
CREATE TABLE bpmn_repetition_groups (
    group_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
    node_id TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('mi_sequential','mi_parallel','structured_loop')),
    status TEXT NOT NULL CHECK(status IN ('open','incident','completed','cancelled')),
    source_token_id TEXT NOT NULL,
    parent_token_id TEXT NOT NULL,
    entry_source_event_id TEXT,
    output_collection_variable TEXT NOT NULL CHECK(length(CAST(output_collection_variable AS BLOB)) BETWEEN 1 AND 128),
    entry_variables_json TEXT NOT NULL CHECK(json_valid(entry_variables_json) AND json_type(entry_variables_json)='object' AND length(CAST(entry_variables_json AS BLOB))<=262144),
    frozen_collection_json TEXT CHECK(frozen_collection_json IS NULL OR (json_valid(frozen_collection_json) AND json_type(frozen_collection_json)='array' AND length(CAST(frozen_collection_json AS BLOB))<=262144)),
    total_count INTEGER CHECK(total_count IS NULL OR (typeof(total_count)='integer' AND total_count BETWEEN 0 AND 4294967295)),
    created_count INTEGER NOT NULL CHECK(typeof(created_count)='integer' AND created_count BETWEEN 0 AND 4294967295),
    completed_count INTEGER NOT NULL CHECK(typeof(completed_count)='integer' AND completed_count BETWEEN 0 AND 4294967295),
    max_iterations INTEGER CHECK(max_iterations IS NULL OR (typeof(max_iterations)='integer' AND max_iterations BETWEEN 1 AND 255)),
    loop_state_json TEXT CHECK(loop_state_json IS NULL OR (json_valid(loop_state_json) AND json_type(loop_state_json)='object' AND length(CAST(loop_state_json AS BLOB))<=262144)),
    loop_state_revision INTEGER NOT NULL CHECK(typeof(loop_state_revision)='integer' AND loop_state_revision>=0),
    next_ordinal INTEGER NOT NULL CHECK(typeof(next_ordinal)='integer' AND next_ordinal BETWEEN 0 AND 4294967295),
    retained_bytes INTEGER NOT NULL CHECK(typeof(retained_bytes)='integer' AND retained_bytes>=0),
    terminal_capacity INTEGER NOT NULL DEFAULT 0 CHECK(terminal_capacity IN (0,1)),
    terminal_incident_id TEXT REFERENCES bpmn_incidents(incident_id) DEFERRABLE INITIALLY DEFERRED,
    terminal_event_id TEXT,
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    created_at_ms INTEGER NOT NULL CHECK(typeof(created_at_ms)='integer'),
    updated_at_ms INTEGER NOT NULL CHECK(typeof(updated_at_ms)='integer'),
    UNIQUE(instance_id,scope_id,group_id),
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT,
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,source_token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,parent_token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,entry_source_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,terminal_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    CHECK(source_token_id<>parent_token_id),
    CHECK(completed_count<=created_count AND next_ordinal=created_count),
    CHECK((mode='structured_loop' AND max_iterations IS NOT NULL) OR (mode<>'structured_loop' AND max_iterations IS NULL AND loop_state_json IS NULL AND loop_state_revision=0)),
    CHECK(status<>'completed' OR (total_count IS NOT NULL AND total_count=completed_count)),
    CHECK(terminal_capacity=0 OR (status='incident' AND terminal_incident_id IS NOT NULL AND terminal_event_id IS NOT NULL))
);
CREATE UNIQUE INDEX uq_bpmn_repetition_terminal_instance
    ON bpmn_repetition_groups(instance_id) WHERE terminal_capacity=1;
CREATE INDEX idx_bpmn_repetition_groups_page
    ON bpmn_repetition_groups(instance_id,created_at_ms DESC,group_id ASC);
CREATE INDEX idx_bpmn_repetition_groups_status
    ON bpmn_repetition_groups(instance_id,status,updated_at_ms DESC,group_id DESC);

CREATE TABLE bpmn_repetition_occurrences (
    occurrence_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    group_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK(typeof(ordinal)='integer' AND ordinal BETWEEN 0 AND 4294967295),
    status TEXT NOT NULL CHECK(status IN ('pending','active','awaiting_verification','retryable_error','accepted_blocked','completed','cancelled')),
    token_id TEXT NOT NULL,
    user_task_id TEXT REFERENCES bpmn_user_tasks(user_task_id) DEFERRABLE INITIALLY DEFERRED,
    job_id TEXT,
    verification_user_task_id TEXT REFERENCES bpmn_user_tasks(user_task_id) DEFERRABLE INITIALLY DEFERRED,
    item_json TEXT NOT NULL CHECK(json_valid(item_json) AND length(CAST(item_json AS BLOB))<=262144),
    input_variables_json TEXT NOT NULL CHECK(json_valid(input_variables_json) AND json_type(input_variables_json)='object' AND length(CAST(input_variables_json AS BLOB))<=262144),
    accepted_source_event_id TEXT,
    approval_event_id TEXT,
    aggregate_item_json TEXT CHECK(aggregate_item_json IS NULL OR (json_valid(aggregate_item_json) AND length(CAST(aggregate_item_json AS BLOB))<=262144)),
    state_patch_json TEXT CHECK(state_patch_json IS NULL OR (json_valid(state_patch_json) AND json_type(state_patch_json)='object' AND length(CAST(state_patch_json AS BLOB))<=262144)),
    state_after_json TEXT CHECK(state_after_json IS NULL OR (json_valid(state_after_json) AND json_type(state_after_json)='object' AND length(CAST(state_after_json AS BLOB))<=262144)),
    accepted_origin TEXT CHECK(accepted_origin IS NULL OR accepted_origin IN ('envelope','contract','platform')),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    created_at_ms INTEGER NOT NULL CHECK(typeof(created_at_ms)='integer'),
    updated_at_ms INTEGER NOT NULL CHECK(typeof(updated_at_ms)='integer'),
    UNIQUE(group_id,ordinal),
    UNIQUE(instance_id,scope_id,token_id),
    FOREIGN KEY(instance_id,scope_id,group_id) REFERENCES bpmn_repetition_groups(instance_id,scope_id,group_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,job_id) REFERENCES bpmn_jobs(instance_id,scope_id,job_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,accepted_source_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,approval_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    CHECK(user_task_id IS NULL OR verification_user_task_id IS NULL OR user_task_id<>verification_user_task_id),
    CHECK((state_patch_json IS NULL AND state_after_json IS NULL) OR (state_patch_json IS NOT NULL AND state_after_json IS NOT NULL)),
    CHECK(approval_event_id IS NULL OR accepted_source_event_id IS NOT NULL)
);
CREATE INDEX idx_bpmn_repetition_occurrences_page
    ON bpmn_repetition_occurrences(instance_id,group_id,ordinal ASC);
CREATE INDEX idx_bpmn_repetition_occurrences_status
    ON bpmn_repetition_occurrences(instance_id,status,group_id,ordinal);
"#;

fn process_activity_repetition(conn: &rusqlite::Connection) -> anyhow::Result<()> {
    conn.execute_batch(BPMN_PROCESS_ACTIVITY_REPETITION)?;
    let group_count: i64 = conn.query_row("SELECT COUNT(*) FROM bpmn_repetition_groups", [], |row| row.get(0))?;
    let occurrence_count: i64 = conn.query_row("SELECT COUNT(*) FROM bpmn_repetition_occurrences", [], |row| row.get(0))?;
    anyhow::ensure!(group_count == 0 && occurrence_count == 0,
        "repetition migration unexpectedly contains rows");
    let violations = foreign_key_check(conn)?;
    anyhow::ensure!(violations.is_empty(), "repetition migration foreign key violations: {}",
        violations.join("; "));
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    anyhow::ensure!(integrity == "ok", "repetition migration integrity: {integrity}");
    Ok(())
}

const BPMN_SEND_RECEIVE_TASK_SUBSCRIPTIONS: &str = r#"
CREATE TABLE bpmn_event_subscriptions_191 (
    subscription_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    kind TEXT NOT NULL CHECK(kind IN ('message_catch','boundary_message','boundary_error','boundary_escalation','receive_task')),
    message_name TEXT,
    correlation_key TEXT,
    error_code TEXT,
    escalation_code TEXT,
    race_id TEXT REFERENCES bpmn_event_races(race_id),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('open','consumed','cancelled','error')),
    last_reason TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
    UNIQUE(instance_id,node_id,token_id),
    CHECK(
        (kind='boundary_error' AND message_name IS NULL AND correlation_key IS NULL AND race_id IS NULL AND escalation_code IS NULL)
        OR (kind='boundary_escalation' AND message_name IS NULL AND correlation_key IS NULL AND error_code IS NULL AND race_id IS NULL
            AND (escalation_code IS NULL OR (typeof(escalation_code)='text' AND length(CAST(escalation_code AS BLOB)) BETWEEN 1 AND 64 AND escalation_code NOT GLOB '*[^A-Za-z0-9_.:-]*')))
        OR (kind IN ('message_catch','boundary_message','receive_task') AND error_code IS NULL AND escalation_code IS NULL
            AND ((status='error' AND correlation_key IS NULL) OR (message_name IS NOT NULL AND length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256 AND correlation_key IS NOT NULL AND length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256)))
    ),
    CHECK(kind='message_catch' OR race_id IS NULL),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,subscription_id),
    FOREIGN KEY(instance_id,scope_id,race_id) REFERENCES bpmn_event_races(instance_id,scope_id,race_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_event_subscriptions_191(subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms)
SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions;
"#;

const BPMN_SEND_RECEIVE_TASK_SUBSCRIPTIONS_SWAP: &str = r#"
DROP TABLE bpmn_event_subscriptions;
ALTER TABLE bpmn_event_subscriptions_191 RENAME TO bpmn_event_subscriptions;
CREATE INDEX idx_bpmn_subscriptions_match ON bpmn_event_subscriptions(org_id,definition_id,message_name,correlation_key,status,instance_id,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_instance ON bpmn_event_subscriptions(instance_id,status,created_at_ms,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_race ON bpmn_event_subscriptions(race_id);
CREATE UNIQUE INDEX uq_bpmn_escalation_exact_open ON bpmn_event_subscriptions(instance_id,scope_id,token_id,escalation_code) WHERE kind='boundary_escalation' AND status='open' AND escalation_code IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_escalation_catchall_open ON bpmn_event_subscriptions(instance_id,scope_id,token_id) WHERE kind='boundary_escalation' AND status='open' AND escalation_code IS NULL;
"#;

fn bpmn_send_receive_task_subscriptions(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let original_fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        let old_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_event_subscriptions", [], |row| row.get(0))?;
        tx.execute_batch(BPMN_SEND_RECEIVE_TASK_SUBSCRIPTIONS)?;
        let new_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_event_subscriptions_191", [], |row| row.get(0))?;
        anyhow::ensure!(old_count == new_count, "send/receive migration changed subscription count");
        let changed: i64 = tx.query_row(
            "SELECT COUNT(*) FROM (SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions EXCEPT SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions_191)",
            [], |row| row.get(0))?;
        anyhow::ensure!(changed == 0, "send/receive migration changed an existing subscription row");
        tx.execute_batch(BPMN_SEND_RECEIVE_TASK_SUBSCRIPTIONS_SWAP)?;
        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(violations.is_empty(), "send/receive migration foreign key violations: {}", violations.join("; "));
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(integrity == "ok", "send/receive migration integrity: {integrity}");
        tx.execute("INSERT INTO _migrations (version,name) VALUES (?1,?2)", rusqlite::params![version,name])?;
        tx.commit()?;
        Ok(())
    })();
    let restore = if original_fk == 0 { "PRAGMA foreign_keys = OFF;" } else { "PRAGMA foreign_keys = ON;" };
    let restored = conn.execute_batch(restore).and_then(|()| conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0)));
    match (result, restored) {
        (Ok(()), Ok(mode)) if mode == original_fk => Ok(()),
        (Ok(()), Ok(_)) => anyhow::bail!("send/receive migration could not restore foreign key mode"),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(error), Ok(mode)) if mode == original_fk => Err(error),
        (Err(error), Ok(_)) => Err(error.context("send/receive migration could not restore foreign key mode")),
        (Err(error), Err(restore)) => Err(error.context(format!("send/receive migration could not restore foreign key mode: {restore}"))),
    }
}

const BPMN_SIGNAL_FANOUT_SUBSCRIPTIONS: &str = r#"
CREATE TABLE bpmn_event_subscriptions_192 (
    subscription_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    kind TEXT NOT NULL CHECK(kind IN ('message_catch','boundary_message','boundary_error','boundary_escalation','receive_task','signal_catch')),
    message_name TEXT,
    correlation_key TEXT,
    error_code TEXT,
    escalation_code TEXT,
    race_id TEXT REFERENCES bpmn_event_races(race_id),
    signal_namespace_uri TEXT,
    signal_declaration_id TEXT,
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('open','consumed','cancelled','error')),
    last_reason TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
    UNIQUE(instance_id,node_id,token_id),
    CHECK(
        (kind='boundary_error' AND message_name IS NULL AND correlation_key IS NULL AND race_id IS NULL AND escalation_code IS NULL)
        OR (kind='boundary_escalation' AND message_name IS NULL AND correlation_key IS NULL AND error_code IS NULL AND race_id IS NULL
            AND (escalation_code IS NULL OR (typeof(escalation_code)='text' AND length(CAST(escalation_code AS BLOB)) BETWEEN 1 AND 64 AND escalation_code NOT GLOB '*[^A-Za-z0-9_.:-]*')))
        OR (kind IN ('message_catch','boundary_message','receive_task') AND error_code IS NULL AND escalation_code IS NULL
            AND ((status='error' AND correlation_key IS NULL) OR (message_name IS NOT NULL AND length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256 AND correlation_key IS NOT NULL AND length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256)))
        OR (kind='signal_catch' AND message_name IS NULL AND correlation_key IS NULL AND error_code IS NULL AND escalation_code IS NULL AND race_id IS NULL)
    ),
    CHECK(kind='message_catch' OR race_id IS NULL),
    CHECK((kind='signal_catch' AND signal_namespace_uri IS NOT NULL AND length(CAST(signal_namespace_uri AS BLOB)) BETWEEN 1 AND 256
        AND signal_declaration_id IS NOT NULL AND length(CAST(signal_declaration_id AS BLOB)) BETWEEN 1 AND 256)
        OR (kind<>'signal_catch' AND signal_namespace_uri IS NULL AND signal_declaration_id IS NULL)),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,subscription_id),
    FOREIGN KEY(instance_id,scope_id,race_id) REFERENCES bpmn_event_races(instance_id,scope_id,race_id) DEFERRABLE INITIALLY DEFERRED
);
INSERT INTO bpmn_event_subscriptions_192(subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms)
SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions;
"#;

const BPMN_SIGNAL_FANOUT_SWAP: &str = r#"
DROP TABLE bpmn_event_subscriptions;
ALTER TABLE bpmn_event_subscriptions_192 RENAME TO bpmn_event_subscriptions;
CREATE INDEX idx_bpmn_subscriptions_match ON bpmn_event_subscriptions(org_id,definition_id,message_name,correlation_key,status,instance_id,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_instance ON bpmn_event_subscriptions(instance_id,status,created_at_ms,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_race ON bpmn_event_subscriptions(race_id);
CREATE INDEX idx_bpmn_subscriptions_signal ON bpmn_event_subscriptions(org_id,signal_namespace_uri,signal_declaration_id,status,subscription_id);
CREATE UNIQUE INDEX uq_bpmn_escalation_exact_open ON bpmn_event_subscriptions(instance_id,scope_id,token_id,escalation_code) WHERE kind='boundary_escalation' AND status='open' AND escalation_code IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_escalation_catchall_open ON bpmn_event_subscriptions(instance_id,scope_id,token_id) WHERE kind='boundary_escalation' AND status='open' AND escalation_code IS NULL;
CREATE TABLE bpmn_signal_emissions (
    signal_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    sender_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    source_instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id),
    source_scope_id TEXT NOT NULL,
    source_node_id TEXT NOT NULL,
    source_activation_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    source_definition_id TEXT NOT NULL,
    source_version INTEGER NOT NULL CHECK(source_version>0),
    source_model_sha256 TEXT NOT NULL,
    source_event_id TEXT NOT NULL UNIQUE REFERENCES bpmn_events(event_id),
    signal_namespace_uri TEXT NOT NULL,
    signal_declaration_id TEXT NOT NULL,
    payload_json TEXT,
    payload_sha256 TEXT NOT NULL,
    payload_bytes INTEGER NOT NULL CHECK(payload_bytes>=0 AND payload_bytes<=262144),
    admitted_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL CHECK(expires_at_ms>admitted_at_ms),
    status TEXT NOT NULL CHECK(status IN ('pending','settled')),
    revision INTEGER NOT NULL CHECK(revision>0),
    settled_at_ms INTEGER,
    payload_pruned_at_ms INTEGER,
    CHECK((payload_json IS NOT NULL AND payload_pruned_at_ms IS NULL) OR (payload_json IS NULL AND payload_pruned_at_ms IS NOT NULL AND status='settled')),
    CHECK((status='pending' AND settled_at_ms IS NULL) OR (status='settled' AND settled_at_ms IS NOT NULL)),
    FOREIGN KEY(source_definition_id,source_version) REFERENCES bpmn_versions(definition_id,version),
    FOREIGN KEY(source_instance_id,source_scope_id,source_activation_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id),
    UNIQUE(source_instance_id,source_activation_id,source_node_id)
);
CREATE INDEX idx_bpmn_signal_emissions_sender ON bpmn_signal_emissions(org_id,sender_user_id,status,signal_id);
CREATE INDEX idx_bpmn_signal_emissions_org ON bpmn_signal_emissions(org_id,status,signal_id);
CREATE INDEX idx_bpmn_signal_emissions_prune ON bpmn_signal_emissions(status,settled_at_ms,signal_id);
CREATE TABLE bpmn_signal_receipts (
    receipt_id TEXT PRIMARY KEY,
    signal_id TEXT NOT NULL REFERENCES bpmn_signal_emissions(signal_id),
    recipient_org_id TEXT NOT NULL REFERENCES organizations(org_id),
    recipient_instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id),
    recipient_definition_id TEXT NOT NULL,
    recipient_version INTEGER NOT NULL CHECK(recipient_version>0),
    recipient_model_sha256 TEXT NOT NULL,
    recipient_scope_id TEXT NOT NULL,
    recipient_node_id TEXT NOT NULL,
    recipient_token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    recipient_subscription_id TEXT NOT NULL REFERENCES bpmn_event_subscriptions(subscription_id),
    recipient_activation_id TEXT NOT NULL,
    recipient_ordinal INTEGER NOT NULL CHECK(recipient_ordinal>=0 AND recipient_ordinal<64),
    status TEXT NOT NULL CHECK(status IN ('pending','claimed','delivered','cancelled','expired','denied','error')),
    terminal_reason TEXT CHECK(terminal_reason IN ('recipient_closed','activation_consumed','activation_error','ttl_expired','recipient_access_revoked','recipient_mapping_failed','transient_retry_exhausted')),
    revision INTEGER NOT NULL CHECK(revision>0),
    attempt_count INTEGER NOT NULL CHECK(attempt_count BETWEEN 0 AND 5),
    claim_fence TEXT,
    claim_owner TEXT,
    lease_until_ms INTEGER,
    next_check_at_ms INTEGER,
    delivered_at_ms INTEGER,
    terminal_at_ms INTEGER,
    incident_id TEXT REFERENCES bpmn_incidents(incident_id),
    UNIQUE(signal_id,recipient_subscription_id),
    UNIQUE(signal_id,recipient_activation_id),
    UNIQUE(signal_id,recipient_ordinal),
    FOREIGN KEY(recipient_definition_id,recipient_version) REFERENCES bpmn_versions(definition_id,version),
    FOREIGN KEY(recipient_instance_id,recipient_scope_id,recipient_token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id),
    FOREIGN KEY(recipient_instance_id,recipient_scope_id,recipient_subscription_id) REFERENCES bpmn_event_subscriptions(instance_id,scope_id,subscription_id),
    CHECK((status IN ('pending','claimed','delivered') AND terminal_reason IS NULL) OR
        (status='cancelled' AND terminal_reason IN ('recipient_closed','activation_consumed','activation_error')) OR
        (status='expired' AND terminal_reason='ttl_expired') OR
        (status='denied' AND terminal_reason='recipient_access_revoked') OR
        (status='error' AND terminal_reason IN ('recipient_mapping_failed','transient_retry_exhausted'))),
    CHECK((status='delivered' AND delivered_at_ms IS NOT NULL) OR (status<>'delivered' AND delivered_at_ms IS NULL)),
    CHECK((status IN ('delivered','cancelled','expired','denied','error') AND terminal_at_ms IS NOT NULL) OR
        (status IN ('pending','claimed') AND terminal_at_ms IS NULL)),
    CHECK((status='claimed' AND claim_fence IS NOT NULL AND claim_owner IS NOT NULL AND lease_until_ms IS NOT NULL) OR
        (status<>'claimed' AND claim_fence IS NULL AND claim_owner IS NULL AND lease_until_ms IS NULL))
);
CREATE INDEX idx_bpmn_signal_receipts_due ON bpmn_signal_receipts(status,next_check_at_ms,receipt_id);
CREATE INDEX idx_bpmn_signal_receipts_recipient ON bpmn_signal_receipts(recipient_instance_id,recipient_subscription_id,status,receipt_id);
CREATE INDEX idx_bpmn_signal_receipts_emission ON bpmn_signal_receipts(signal_id,status,receipt_id);
CREATE INDEX idx_bpmn_signal_receipts_org ON bpmn_signal_receipts(recipient_org_id,status,receipt_id);
"#;

fn bpmn_signal_fanout(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let original_fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        let old_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_event_subscriptions", [], |row| row.get(0))?;
        tx.execute_batch(BPMN_SIGNAL_FANOUT_SUBSCRIPTIONS)?;
        let new_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_event_subscriptions_192", [], |row| row.get(0))?;
        anyhow::ensure!(old_count == new_count, "signal migration changed subscription count");
        let changed: i64 = tx.query_row("SELECT COUNT(*) FROM (SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions EXCEPT SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions_192)", [], |row| row.get(0))?;
        anyhow::ensure!(changed == 0, "signal migration changed an existing subscription row");
        tx.execute_batch(BPMN_SIGNAL_FANOUT_SWAP)?;
        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(violations.is_empty(), "signal migration foreign key violations: {}", violations.join("; "));
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(integrity == "ok", "signal migration integrity: {integrity}");
        tx.execute("INSERT INTO _migrations(version,name) VALUES(?1,?2)", rusqlite::params![version,name])?;
        tx.commit()?;
        Ok(())
    })();
    let restore = if original_fk == 0 { "PRAGMA foreign_keys = OFF;" } else { "PRAGMA foreign_keys = ON;" };
    let restored = conn.execute_batch(restore).and_then(|()| conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0)));
    match (result, restored) {
        (Ok(()), Ok(mode)) if mode == original_fk => Ok(()),
        (Ok(()), Ok(_)) => anyhow::bail!("signal migration could not restore foreign key mode"),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(error), Ok(mode)) if mode == original_fk => Err(error),
        (Err(error), Ok(_)) => Err(error.context("signal migration could not restore foreign key mode")),
        (Err(error), Err(restore)) => Err(error.context(format!("signal migration could not restore foreign key mode: {restore}"))),
    }
}

const BPMN_EVENT_GATEWAY_WAIT_SUBSCRIPTIONS: &str = r#"
CREATE TABLE bpmn_event_subscriptions_193 (
    subscription_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL REFERENCES bpmn_tokens(token_id),
    kind TEXT NOT NULL CHECK(kind IN ('message_catch','boundary_message','boundary_error','boundary_escalation','receive_task','signal_catch')),
    message_name TEXT,
    correlation_key TEXT,
    error_code TEXT,
    escalation_code TEXT,
    race_id TEXT REFERENCES bpmn_event_races(race_id),
    signal_namespace_uri TEXT,
    signal_declaration_id TEXT,
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('open','consumed','cancelled','error')),
    last_reason TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
    UNIQUE(instance_id,node_id,token_id),
    CHECK(
        (kind='boundary_error' AND message_name IS NULL AND correlation_key IS NULL AND race_id IS NULL AND escalation_code IS NULL)
        OR (kind='boundary_escalation' AND message_name IS NULL AND correlation_key IS NULL AND error_code IS NULL AND race_id IS NULL
            AND (escalation_code IS NULL OR (typeof(escalation_code)='text' AND length(CAST(escalation_code AS BLOB)) BETWEEN 1 AND 64 AND escalation_code NOT GLOB '*[^A-Za-z0-9_.:-]*')))
        OR (kind IN ('message_catch','boundary_message','receive_task') AND error_code IS NULL AND escalation_code IS NULL
            AND ((status='error' AND correlation_key IS NULL) OR (message_name IS NOT NULL AND length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256 AND correlation_key IS NOT NULL AND length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256)))
        OR (kind='signal_catch' AND message_name IS NULL AND correlation_key IS NULL AND error_code IS NULL AND escalation_code IS NULL)
    ),
    CHECK(kind IN ('message_catch','receive_task','signal_catch') OR race_id IS NULL),
    CHECK((kind='signal_catch' AND signal_namespace_uri IS NOT NULL AND length(CAST(signal_namespace_uri AS BLOB)) BETWEEN 1 AND 256
        AND signal_declaration_id IS NOT NULL AND length(CAST(signal_declaration_id AS BLOB)) BETWEEN 1 AND 256)
        OR (kind<>'signal_catch' AND signal_namespace_uri IS NULL AND signal_declaration_id IS NULL)),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,subscription_id),
    FOREIGN KEY(instance_id,scope_id,race_id) REFERENCES bpmn_event_races(instance_id,scope_id,race_id) DEFERRABLE INITIALLY DEFERRED
);
INSERT INTO bpmn_event_subscriptions_193(subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,signal_namespace_uri,signal_declaration_id,revision,status,last_reason,created_at_ms,updated_at_ms)
SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,signal_namespace_uri,signal_declaration_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions;
"#;

const BPMN_EVENT_GATEWAY_WAIT_SWAP: &str = r#"
DROP TABLE bpmn_event_subscriptions;
ALTER TABLE bpmn_event_subscriptions_193 RENAME TO bpmn_event_subscriptions;
CREATE INDEX idx_bpmn_subscriptions_match ON bpmn_event_subscriptions(org_id,definition_id,message_name,correlation_key,status,instance_id,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_instance ON bpmn_event_subscriptions(instance_id,status,created_at_ms,subscription_id);
CREATE INDEX idx_bpmn_subscriptions_race ON bpmn_event_subscriptions(race_id);
CREATE INDEX idx_bpmn_subscriptions_signal ON bpmn_event_subscriptions(org_id,signal_namespace_uri,signal_declaration_id,status,subscription_id);
CREATE UNIQUE INDEX uq_bpmn_escalation_exact_open ON bpmn_event_subscriptions(instance_id,scope_id,token_id,escalation_code) WHERE kind='boundary_escalation' AND status='open' AND escalation_code IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_escalation_catchall_open ON bpmn_event_subscriptions(instance_id,scope_id,token_id) WHERE kind='boundary_escalation' AND status='open' AND escalation_code IS NULL;
"#;

fn bpmn_event_gateway_wait_subscriptions(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let original_fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        let old_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_event_subscriptions", [], |row| row.get(0))?;
        tx.execute_batch(BPMN_EVENT_GATEWAY_WAIT_SUBSCRIPTIONS)?;
        let new_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_event_subscriptions_193", [], |row| row.get(0))?;
        anyhow::ensure!(old_count == new_count, "event gateway migration changed subscription count");
        let changed: i64 = tx.query_row("SELECT COUNT(*) FROM (SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,signal_namespace_uri,signal_declaration_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions EXCEPT SELECT subscription_id,instance_id,scope_id,org_id,definition_id,version,node_id,token_id,kind,message_name,correlation_key,error_code,escalation_code,race_id,signal_namespace_uri,signal_declaration_id,revision,status,last_reason,created_at_ms,updated_at_ms FROM bpmn_event_subscriptions_193)", [], |row| row.get(0))?;
        anyhow::ensure!(changed == 0, "event gateway migration changed an existing subscription row");
        tx.execute_batch(BPMN_EVENT_GATEWAY_WAIT_SWAP)?;
        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(violations.is_empty(), "event gateway migration foreign key violations: {}", violations.join("; "));
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(integrity == "ok", "event gateway migration integrity: {integrity}");
        tx.execute("INSERT INTO _migrations(version,name) VALUES(?1,?2)", rusqlite::params![version,name])?;
        tx.commit()?;
        Ok(())
    })();
    let restore = if original_fk == 0 { "PRAGMA foreign_keys = OFF;" } else { "PRAGMA foreign_keys = ON;" };
    let restored = conn.execute_batch(restore).and_then(|()| conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0)));
    match (result, restored) {
        (Ok(()), Ok(mode)) if mode == original_fk => Ok(()),
        (Ok(()), Ok(_)) => anyhow::bail!("event gateway migration could not restore foreign key mode"),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(error), Ok(mode)) if mode == original_fk => Err(error),
        (Err(error), Ok(_)) => Err(error.context("event gateway migration could not restore foreign key mode")),
        (Err(error), Err(restore)) => Err(error.context(format!("event gateway migration could not restore foreign key mode: {restore}"))),
    }
}

const BPMN_REPETITION_ACCEPTED_SOURCE_INSTANCE: &str = r#"
CREATE UNIQUE INDEX uq_bpmn_events_instance_event ON bpmn_events(instance_id,event_id);
CREATE TABLE bpmn_repetition_occurrences_194 (
    occurrence_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    group_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK(typeof(ordinal)='integer' AND ordinal BETWEEN 0 AND 4294967295),
    status TEXT NOT NULL CHECK(status IN ('pending','active','awaiting_verification','retryable_error','accepted_blocked','completed','cancelled')),
    token_id TEXT NOT NULL,
    user_task_id TEXT REFERENCES bpmn_user_tasks(user_task_id) DEFERRABLE INITIALLY DEFERRED,
    job_id TEXT,
    verification_user_task_id TEXT REFERENCES bpmn_user_tasks(user_task_id) DEFERRABLE INITIALLY DEFERRED,
    item_json TEXT NOT NULL CHECK(json_valid(item_json) AND length(CAST(item_json AS BLOB))<=262144),
    input_variables_json TEXT NOT NULL CHECK(json_valid(input_variables_json) AND json_type(input_variables_json)='object' AND length(CAST(input_variables_json AS BLOB))<=262144),
    accepted_source_event_id TEXT,
    approval_event_id TEXT,
    aggregate_item_json TEXT CHECK(aggregate_item_json IS NULL OR (json_valid(aggregate_item_json) AND length(CAST(aggregate_item_json AS BLOB))<=262144)),
    state_patch_json TEXT CHECK(state_patch_json IS NULL OR (json_valid(state_patch_json) AND json_type(state_patch_json)='object' AND length(CAST(state_patch_json AS BLOB))<=262144)),
    state_after_json TEXT CHECK(state_after_json IS NULL OR (json_valid(state_after_json) AND json_type(state_after_json)='object' AND length(CAST(state_after_json AS BLOB))<=262144)),
    accepted_origin TEXT CHECK(accepted_origin IS NULL OR accepted_origin IN ('envelope','contract','platform')),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    created_at_ms INTEGER NOT NULL CHECK(typeof(created_at_ms)='integer'),
    updated_at_ms INTEGER NOT NULL CHECK(typeof(updated_at_ms)='integer'),
    UNIQUE(group_id,ordinal),
    UNIQUE(instance_id,scope_id,token_id),
    FOREIGN KEY(instance_id,scope_id,group_id) REFERENCES bpmn_repetition_groups(instance_id,scope_id,group_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,job_id) REFERENCES bpmn_jobs(instance_id,scope_id,job_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,accepted_source_event_id) REFERENCES bpmn_events(instance_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,approval_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    CHECK(user_task_id IS NULL OR verification_user_task_id IS NULL OR user_task_id<>verification_user_task_id),
    CHECK((state_patch_json IS NULL AND state_after_json IS NULL) OR (state_patch_json IS NOT NULL AND state_after_json IS NOT NULL)),
    CHECK(approval_event_id IS NULL OR accepted_source_event_id IS NOT NULL)
);
INSERT INTO bpmn_repetition_occurrences_194(occurrence_id,instance_id,scope_id,group_id,ordinal,status,token_id,user_task_id,job_id,verification_user_task_id,item_json,input_variables_json,accepted_source_event_id,approval_event_id,aggregate_item_json,state_patch_json,state_after_json,accepted_origin,revision,created_at_ms,updated_at_ms)
SELECT occurrence_id,instance_id,scope_id,group_id,ordinal,status,token_id,user_task_id,job_id,verification_user_task_id,item_json,input_variables_json,accepted_source_event_id,approval_event_id,aggregate_item_json,state_patch_json,state_after_json,accepted_origin,revision,created_at_ms,updated_at_ms FROM bpmn_repetition_occurrences;
"#;

const BPMN_REPETITION_ACCEPTED_SOURCE_SWAP: &str = r#"
DROP TABLE bpmn_repetition_occurrences;
ALTER TABLE bpmn_repetition_occurrences_194 RENAME TO bpmn_repetition_occurrences;
CREATE INDEX idx_bpmn_repetition_occurrences_page
    ON bpmn_repetition_occurrences(instance_id,group_id,ordinal ASC);
CREATE INDEX idx_bpmn_repetition_occurrences_status
    ON bpmn_repetition_occurrences(instance_id,status,group_id,ordinal);
"#;

fn bpmn_repetition_accepted_source_instance(conn: &Connection) -> Result<()> {
    let old_count: i64 = conn.query_row("SELECT COUNT(*) FROM bpmn_repetition_occurrences", [], |row| row.get(0))?;
    conn.execute_batch(BPMN_REPETITION_ACCEPTED_SOURCE_INSTANCE)?;
    let new_count: i64 = conn.query_row("SELECT COUNT(*) FROM bpmn_repetition_occurrences_194", [], |row| row.get(0))?;
    anyhow::ensure!(old_count == new_count, "repetition accepted-source migration changed occurrence count");
    for (left, right) in [("bpmn_repetition_occurrences", "bpmn_repetition_occurrences_194"),
        ("bpmn_repetition_occurrences_194", "bpmn_repetition_occurrences")] {
        let sql = format!("SELECT COUNT(*) FROM (SELECT occurrence_id,instance_id,scope_id,group_id,ordinal,status,token_id,user_task_id,job_id,verification_user_task_id,item_json,input_variables_json,accepted_source_event_id,approval_event_id,aggregate_item_json,state_patch_json,state_after_json,accepted_origin,revision,created_at_ms,updated_at_ms FROM {left} EXCEPT SELECT occurrence_id,instance_id,scope_id,group_id,ordinal,status,token_id,user_task_id,job_id,verification_user_task_id,item_json,input_variables_json,accepted_source_event_id,approval_event_id,aggregate_item_json,state_patch_json,state_after_json,accepted_origin,revision,created_at_ms,updated_at_ms FROM {right})");
        let changed: i64 = conn.query_row(&sql, [], |row| row.get(0))?;
        anyhow::ensure!(changed == 0, "repetition accepted-source migration changed an occurrence row");
    }
    conn.execute_batch(BPMN_REPETITION_ACCEPTED_SOURCE_SWAP)?;
    let violations = foreign_key_check(conn)?;
    anyhow::ensure!(violations.is_empty(), "repetition accepted-source migration foreign key violations: {}", violations.join("; "));
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    anyhow::ensure!(integrity == "ok", "repetition accepted-source migration integrity: {integrity}");
    Ok(())
}

const BPMN_MANUAL_TASK_ACKNOWLEDGMENTS: &str = r#"
CREATE TABLE bpmn_user_tasks_190 (
    user_task_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    name TEXT NOT NULL,
    assignee_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    kind TEXT NOT NULL CHECK(kind IN ('work','verification','manual')),
    status TEXT NOT NULL CHECK(status IN ('open','completed','cancelled')),
    outputs_json TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(typeof(revision) = 'integer' AND revision > 0),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    token_id TEXT REFERENCES bpmn_tokens(token_id),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    CHECK(status<>'open' OR token_id IS NOT NULL),
    CHECK(kind<>'manual' OR outputs_json='null')
);
INSERT INTO bpmn_user_tasks_190(user_task_id,instance_id,scope_id,node_id,name,assignee_user_id,kind,status,outputs_json,revision,created_at_ms,updated_at_ms,token_id)
SELECT user_task_id,instance_id,scope_id,node_id,name,assignee_user_id,kind,status,outputs_json,revision,created_at_ms,updated_at_ms,token_id FROM bpmn_user_tasks;
"#;

fn bpmn_manual_task_acknowledgments(
    conn: &Connection,
    version: i64,
    name: &str,
) -> Result<()> {
    let original_fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let disabled: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        anyhow::ensure!(disabled == 0, "manual task migration requires foreign keys disabled");
        let tx = conn.unchecked_transaction()?;
        let old_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_user_tasks", [], |row| row.get(0))?;
        tx.execute_batch(BPMN_MANUAL_TASK_ACKNOWLEDGMENTS)?;
        let new_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_user_tasks_190", [], |row| row.get(0))?;
        anyhow::ensure!(old_count == new_count, "manual task migration changed task count");
        let changed: i64 = tx.query_row(
            "SELECT COUNT(*) FROM (SELECT user_task_id,instance_id,scope_id,node_id,name,assignee_user_id,kind,status,outputs_json,revision,created_at_ms,updated_at_ms,token_id FROM bpmn_user_tasks EXCEPT SELECT user_task_id,instance_id,scope_id,node_id,name,assignee_user_id,kind,status,outputs_json,revision,created_at_ms,updated_at_ms,token_id FROM bpmn_user_tasks_190)",
            [], |row| row.get(0))?;
        anyhow::ensure!(changed == 0, "manual task migration changed an existing task row");
        tx.execute_batch("DROP TABLE bpmn_user_tasks;
            ALTER TABLE bpmn_user_tasks_190 RENAME TO bpmn_user_tasks;
            CREATE INDEX idx_bpmn_user_tasks_assignee ON bpmn_user_tasks(assignee_user_id,status,updated_at_ms DESC);")?;
        let violations = foreign_key_check(&tx)?;
        anyhow::ensure!(violations.is_empty(),
            "manual task migration foreign key violations: {}", violations.join("; "));
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        anyhow::ensure!(integrity == "ok", "manual task migration integrity: {integrity}");
        tx.execute("INSERT INTO _migrations (version,name) VALUES (?1,?2)",
            rusqlite::params![version,name])?;
        tx.commit()?;
        Ok(())
    })();
    let restore = if original_fk == 0 { "PRAGMA foreign_keys = OFF;" }
        else { "PRAGMA foreign_keys = ON;" };
    let restored = conn.execute_batch(restore).and_then(|()|
        conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_,i64>(0)));
    match (result, restored) {
        (Ok(()), Ok(mode)) if mode == original_fk => Ok(()),
        (Ok(()), Ok(_)) => anyhow::bail!("manual task migration could not restore foreign key mode"),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(error), Ok(mode)) if mode == original_fk => Err(error),
        (Err(error), Ok(_)) => Err(error.context(
            "manual task migration could not restore foreign key mode")),
        (Err(error), Err(restore)) => Err(error.context(format!(
            "manual task migration could not restore foreign key mode: {restore}"))),
    }
}

fn bpmn_gateway_receipts(conn: &rusqlite::Connection) -> anyhow::Result<()> {
    use crate::processes::{model, repository};
    use anyhow::{ensure, Context};
    use model::GatewayKind;
    use std::collections::{HashMap, HashSet};
    use tentaflow_protocol::processes::ProcessModel;

    type TokenState = (String, String, String, Option<String>, String, Vec<repository::ForkFrame>);
    let mut tokens: HashMap<String, TokenState> = HashMap::new();
    let mut groups: HashMap<(String, String, String, String), Vec<String>> = HashMap::new();
    let mut converted: Vec<(String, String)> = Vec::new();
    let mut stmt = conn.prepare("SELECT t.token_id,t.instance_id,t.scope_id,t.node_id,t.arrival_edge_id,t.status,t.fork_stack_json,v.model_json FROM bpmn_tokens t JOIN bpmn_instances i ON i.instance_id=t.instance_id JOIN bpmn_versions v ON v.definition_id=i.definition_id AND v.version=i.version")?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?,row.get::<_, String>(1)?,row.get::<_, String>(2)?,row.get::<_, String>(3)?,row.get::<_, Option<String>>(4)?,row.get::<_, String>(5)?,row.get::<_, String>(6)?,row.get::<_, String>(7)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let old_token_count: i64 = conn.query_row("SELECT COUNT(*) FROM bpmn_tokens", [], |row| row.get(0))?;
    ensure!(rows.len() as i64 == old_token_count, "B2e migration: token lacks pinned published model");
    for (token_id, instance_id, scope_id, node_id, arrival_edge_id, status, stack_json, model_json) in rows {
        let old: Vec<LegacyForkFrame> = serde_json::from_str(&stack_json)
            .with_context(|| format!("B2e migration: malformed fork stack on token {token_id}"))?;
        let pinned: ProcessModel = serde_json::from_str(&model_json)
            .with_context(|| format!("B2e migration: malformed pinned model for token {token_id}"))?;
        let mut path = Vec::new();
        let mut current = scope_id.clone();
        let mut visited = HashSet::new();
        loop {
            ensure!(visited.insert(current.clone()), "B2e migration: cyclic scope ancestry for {token_id}");
            let scope: (Option<String>, Option<String>) = conn.query_row(
                "SELECT parent_scope_id,subprocess_node_id FROM bpmn_scopes WHERE instance_id=?1 AND scope_id=?2",
                rusqlite::params![instance_id,current], |row| Ok((row.get(0)?,row.get(1)?)))
                .with_context(|| format!("B2e migration: scope {current} missing for token {token_id}"))?;
            if current == instance_id {
                ensure!(scope.0.is_none() && scope.1.is_none(), "B2e migration: invalid root scope for {token_id}");
                break;
            }
            ensure!(path.len() < 3, "B2e migration: scope too deep for {token_id}");
            path.push(scope.1.context("B2e migration: child scope lacks subprocess node")?);
            current = scope.0.context("B2e migration: child scope lacks parent")?;
        }
        path.reverse();
        let (nodes, flows, _) = model::scope_body(&pinned, &path)?;
        let pairs = model::gateway_pairs(nodes, flows)?;
        ensure!(nodes.iter().any(|node| node.id == node_id), "B2e migration: token outside pinned scope body");
        let mut stack = Vec::with_capacity(old.len());
        for frame in old {
            ensure!(!frame.activation_id.is_empty() && !frame.split_node_id.is_empty()
                && !frame.join_node_id.is_empty() && !frame.branch_edge_id.is_empty(),
                "B2e migration: empty legacy fork identity on token {token_id}");
            let pair = pairs.get(&frame.split_node_id)
                .with_context(|| format!("B2e migration: fork {} missing on token {token_id}", frame.split_node_id))?;
            ensure!(pair.kind == GatewayKind::Parallel
                && pair.join_node_id.as_deref() == Some(frame.join_node_id.as_str())
                && pair.branches.contains_key(&frame.branch_edge_id)
                && pair.branches.values().all(|branch|
                    branch.join_incoming_edge_id.is_some() && branch.terminate_end_node_ids.is_empty()),
                "B2e migration: legacy fork does not match pinned parallel pair on token {token_id}");
            let selected: Vec<String> = pair.branches.keys().cloned().collect();
            let key = (instance_id.clone(),scope_id.clone(),frame.join_node_id.clone(),frame.activation_id.clone());
            if let Some(previous) = groups.get(&key) {
                ensure!(previous == &selected, "B2e migration: conflicting legacy fork activation");
            } else { groups.insert(key, selected.clone()); }
            stack.push(repository::ForkFrame { activation_id: frame.activation_id,
                split_node_id: frame.split_node_id, join_node_id: Some(frame.join_node_id),
                branch_edge_id: frame.branch_edge_id, gateway_kind: GatewayKind::Parallel,
                selected_branch_edge_ids: selected });
        }
        if !stack.is_empty() {
            converted.push((token_id.clone(), serde_json::to_string(&stack)?));
        } else {
            ensure!(stack_json == "[]", "B2e migration: empty fork stack is not canonical on token {token_id}");
        }
        tokens.insert(token_id, (instance_id, scope_id, node_id, arrival_edge_id, status, stack));
    }
    let old_receipt_count: i64 = conn.query_row("SELECT COUNT(*) FROM bpmn_and_receipts", [], |row| row.get(0))?;
    let mut stmt = conn.prepare("SELECT instance_id,scope_id,join_node_id,activation_id,branch_edge_id,token_id FROM bpmn_and_receipts")?;
    let receipts = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?,row.get::<_, String>(1)?,row.get::<_, String>(2)?,row.get::<_, String>(3)?,row.get::<_, String>(4)?,row.get::<_, String>(5)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    ensure!(receipts.len() as i64 == old_receipt_count, "B2e migration: receipt count changed while reading");
    let mut receipt_tokens = HashSet::new();
    for (instance_id,scope_id,join_id,activation_id,branch_id,token_id) in receipts {
        ensure!(receipt_tokens.insert(token_id.clone()), "B2e migration: token has duplicate gateway receipts");
        let (token_instance,token_scope,node_id,arrival_edge_id,status,stack) = tokens.get(&token_id)
            .with_context(|| format!("B2e migration: receipt token {token_id} missing"))?;
        let frame = stack.last().context("B2e migration: joining receipt has no top frame")?;
        ensure!(token_instance == &instance_id && token_scope == &scope_id
            && node_id == &join_id && status == "joining"
            && frame.gateway_kind == GatewayKind::Parallel
            && frame.join_node_id.as_deref() == Some(join_id.as_str()) && frame.activation_id == activation_id
            && frame.branch_edge_id == branch_id,
            "B2e migration: receipt differs from its joining token {token_id}");
        let selected = groups.get(&(instance_id.clone(),scope_id.clone(),join_id.clone(),activation_id.clone()))
            .context("B2e migration: receipt activation missing")?;
        ensure!(selected == &frame.selected_branch_edge_ids && selected.binary_search(&branch_id).is_ok(),
            "B2e migration: receipt branch is not selected");
        // The token's arrival must be the paired join incoming flow, not another route.
        let model_json: String = conn.query_row("SELECT v.model_json FROM bpmn_instances i JOIN bpmn_versions v ON v.definition_id=i.definition_id AND v.version=i.version WHERE i.instance_id=?1", [&instance_id], |row| row.get(0))?;
        let pinned: ProcessModel = serde_json::from_str(&model_json)?;
        let mut path = Vec::new(); let mut current = scope_id.clone(); let mut visited = HashSet::new();
        while current != instance_id {
            ensure!(visited.insert(current.clone()) && path.len() < 3, "B2e migration: invalid receipt scope ancestry");
            let (parent,node): (String,String) = conn.query_row("SELECT parent_scope_id,subprocess_node_id FROM bpmn_scopes WHERE instance_id=?1 AND scope_id=?2", rusqlite::params![instance_id,current], |row| Ok((row.get(0)?,row.get(1)?)))?;
            path.push(node); current=parent;
        }
        path.reverse();
        let (nodes,flows,_) = model::scope_body(&pinned,&path)?;
        let pairs=model::gateway_pairs(nodes,flows)?;
        ensure!(pairs.get(&frame.split_node_id)
            .and_then(|pair| pair.branches.get(&branch_id))
            .and_then(|branch| branch.join_incoming_edge_id.as_ref()) == arrival_edge_id.as_ref(),
            "B2e migration: receipt arrived through a wrong join edge");
    }
    for (token_id, (_, _, _, _, status, _)) in &tokens {
        ensure!(status != "joining" || receipt_tokens.contains(token_id),
            "B2e migration: joining token {token_id} lacks a gateway receipt");
    }
    for (token_id, json) in converted {
        ensure!(conn.execute("UPDATE bpmn_tokens SET fork_stack_json=?1 WHERE token_id=?2", rusqlite::params![json,token_id])? == 1,
            "B2e migration: token disappeared while converting");
    }
    conn.execute_batch("CREATE TABLE bpmn_gateway_receipts (
        instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
        scope_id TEXT NOT NULL,
        join_node_id TEXT NOT NULL,
        activation_id TEXT NOT NULL,
        branch_edge_id TEXT NOT NULL,
        token_id TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        gateway_kind TEXT NOT NULL CHECK(gateway_kind IN ('parallel','inclusive')),
        PRIMARY KEY(instance_id,scope_id,join_node_id,activation_id,branch_edge_id),
        FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
        FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED
    );
    INSERT INTO bpmn_gateway_receipts(instance_id,scope_id,join_node_id,activation_id,branch_edge_id,token_id,created_at_ms,gateway_kind)
    SELECT instance_id,scope_id,join_node_id,activation_id,branch_edge_id,token_id,created_at_ms,'parallel' FROM bpmn_and_receipts;
    DROP TABLE bpmn_and_receipts;")?;
    let new_receipt_count: i64 = conn.query_row("SELECT COUNT(*) FROM bpmn_gateway_receipts", [], |row| row.get(0))?;
    ensure!(new_receipt_count == old_receipt_count, "B2e migration: gateway receipt count differs");
    let foreign_key_violations: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| row.get(0))?;
    ensure!(foreign_key_violations == 0, "B2e migration: foreign key check failed");
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(integrity == "ok", "B2e migration: integrity check failed: {integrity}");
    Ok(())
}

// v180 - organizational structure (docs/ORG_STRUCTURE_PLAN.md §1).
//
// Dates are TEXT 'YYYY-MM-DD' and every interval is half-open,
// `[valid_from, valid_to)`, `valid_to IS NULL` meaning open-ended. The day is
// the ORGANIZATION's day (`org_structure_settings.timezone`), so no column
// stores an instant.
//
// `org_units` and `org_positions` rows are VERSIONS: `unit_id` / `position_id`
// is the stable identity that everything else points at, `id` names one row of
// its history. A change from date D (parent, head, name, role...) closes the
// row with `valid_to = D` and opens the next with `valid_from = D`, so "state
// on a day" shows the old name. Every other table's `id` is the identity itself
// and its intervals are the lifetime of the fact.
//
// No SQL foreign keys, on purpose: every table replicates, and a row may reach
// a peer before the row it names (same reason as the shared map, v169).
// References are enforced by `services::org_structure` inside the write
// transaction, together with what SQLite cannot express as a constraint
// (one primary reporting line per position per day, no cycles over any
// overlapping interval). For the same reason there is no UNIQUE constraint:
// two nodes creating the same type name at once must both materialize, and the
// duplicate is a visible data problem rather than a refused replication write.
//
// `org_positions.code` (and `org_units.code`) is the stable key the file
// import and export match on (docs §2.5); a position without one is addressed
// by a code derived from its id.
//
// User columns are TEXT UUIDs without REFERENCES and are listed in
// `child_remaps()`, like every other column that names a `user_accounts` row.
const ORG_STRUCTURE: &str = r#"
CREATE TABLE IF NOT EXISTS org_unit_types (
    id     TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    name   TEXT NOT NULL,
    color  TEXT,
    icon   TEXT
);
CREATE INDEX IF NOT EXISTS org_unit_types_org ON org_unit_types(org_id);

CREATE TABLE IF NOT EXISTS org_units (
    id               TEXT PRIMARY KEY,
    org_id           TEXT NOT NULL,
    unit_id          TEXT NOT NULL,
    name             TEXT NOT NULL,
    code             TEXT,
    type_id          TEXT,
    parent_unit_id   TEXT,
    color            TEXT,
    head_position_id TEXT,
    valid_from       TEXT NOT NULL,
    valid_to         TEXT,
    CHECK (valid_to IS NULL OR valid_from < valid_to)
);
CREATE INDEX IF NOT EXISTS org_units_identity ON org_units(org_id, unit_id, valid_from);
CREATE INDEX IF NOT EXISTS org_units_validity ON org_units(org_id, valid_from, valid_to);
CREATE INDEX IF NOT EXISTS org_units_parent   ON org_units(org_id, parent_unit_id);
CREATE INDEX IF NOT EXISTS org_units_head     ON org_units(org_id, head_position_id);

CREATE TABLE IF NOT EXISTS org_positions (
    id          TEXT PRIMARY KEY,
    org_id      TEXT NOT NULL,
    position_id TEXT NOT NULL,
    unit_id     TEXT NOT NULL,
    name       TEXT NOT NULL,
    code       TEXT,
    role_id    TEXT,
    is_manager INTEGER CHECK (is_manager IS NULL OR is_manager IN (0,1)),
    is_staff   INTEGER NOT NULL DEFAULT 0 CHECK (is_staff IN (0,1)),
    valid_from TEXT NOT NULL,
    valid_to   TEXT,
    CHECK (valid_to IS NULL OR valid_from < valid_to)
);
CREATE INDEX IF NOT EXISTS org_positions_identity ON org_positions(org_id, position_id, valid_from);
CREATE INDEX IF NOT EXISTS org_positions_unit     ON org_positions(org_id, unit_id);
CREATE INDEX IF NOT EXISTS org_positions_validity ON org_positions(org_id, valid_from, valid_to);
CREATE INDEX IF NOT EXISTS org_positions_code     ON org_positions(org_id, code);

CREATE TABLE IF NOT EXISTS org_unit_deputy_heads (
    id          TEXT PRIMARY KEY,
    org_id      TEXT NOT NULL,
    unit_id     TEXT NOT NULL,
    position_id TEXT NOT NULL,
    ord         INTEGER NOT NULL,
    valid_from  TEXT NOT NULL,
    valid_to    TEXT,
    CHECK (valid_to IS NULL OR valid_from < valid_to)
);
CREATE INDEX IF NOT EXISTS org_unit_deputy_heads_unit     ON org_unit_deputy_heads(org_id, unit_id, ord);
CREATE INDEX IF NOT EXISTS org_unit_deputy_heads_position ON org_unit_deputy_heads(org_id, position_id);

CREATE TABLE IF NOT EXISTS org_reporting_lines (
    id                 TEXT PRIMARY KEY,
    org_id             TEXT NOT NULL,
    position_id        TEXT NOT NULL,
    parent_position_id TEXT NOT NULL,
    kind               TEXT NOT NULL CHECK (kind IN ('primary','functional')),
    priority           INTEGER NOT NULL DEFAULT 0,
    valid_from         TEXT NOT NULL,
    valid_to           TEXT,
    CHECK (valid_to IS NULL OR valid_from < valid_to),
    CHECK (position_id <> parent_position_id)
);
CREATE INDEX IF NOT EXISTS org_reporting_lines_child    ON org_reporting_lines(org_id, position_id, kind, valid_from);
CREATE INDEX IF NOT EXISTS org_reporting_lines_parent   ON org_reporting_lines(org_id, parent_position_id);
CREATE INDEX IF NOT EXISTS org_reporting_lines_validity ON org_reporting_lines(org_id, valid_from, valid_to);

CREATE TABLE IF NOT EXISTS org_external_persons (
    id           TEXT PRIMARY KEY,
    org_id       TEXT NOT NULL,
    display_name TEXT NOT NULL,
    email        TEXT,
    note         TEXT
);
CREATE INDEX IF NOT EXISTS org_external_persons_org ON org_external_persons(org_id);

CREATE TABLE IF NOT EXISTS org_assignments (
    id                    TEXT PRIMARY KEY,
    org_id                TEXT NOT NULL,
    position_id           TEXT NOT NULL,
    user_id               TEXT,
    external_person_id    TEXT,
    type                  TEXT NOT NULL CHECK (type IN ('permanent','acting','contractor')),
    share                 REAL NOT NULL DEFAULT 1.0 CHECK (share > 0 AND share <= 1.0),
    is_primary            INTEGER NOT NULL DEFAULT 0 CHECK (is_primary IN (0,1)),
    valid_from            TEXT NOT NULL,
    valid_to              TEXT,
    CHECK (valid_to IS NULL OR valid_from < valid_to),
    CHECK ((user_id IS NULL) <> (external_person_id IS NULL))
);
CREATE INDEX IF NOT EXISTS org_assignments_position ON org_assignments(org_id, position_id, valid_from);
CREATE INDEX IF NOT EXISTS org_assignments_user     ON org_assignments(org_id, user_id, valid_from);
CREATE INDEX IF NOT EXISTS org_assignments_external ON org_assignments(org_id, external_person_id);
CREATE INDEX IF NOT EXISTS org_assignments_validity ON org_assignments(org_id, valid_from, valid_to);

CREATE TABLE IF NOT EXISTS org_structure_settings (
    org_id   TEXT PRIMARY KEY,
    timezone TEXT NOT NULL DEFAULT 'Europe/Warsaw'
);

CREATE TABLE IF NOT EXISTS org_change_sets (
    id               TEXT PRIMARY KEY,
    org_id           TEXT NOT NULL,
    name             TEXT NOT NULL,
    effective_date   TEXT NOT NULL,
    state            TEXT NOT NULL CHECK (state IN ('draft','pending','approved','withdrawn','applied')),
    author_user_id   TEXT NOT NULL,
    approver_user_id TEXT,
    created_at_ms    INTEGER NOT NULL,
    payload          TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(payload))
);
CREATE INDEX IF NOT EXISTS org_change_sets_org ON org_change_sets(org_id, state, effective_date);
"#;

// v181 - deputies and absences of the organizational structure
// (docs/ORG_STRUCTURE_PLAN.md §1, §2.1a, §6.3). Same conventions as v180: TEXT
// days, half-open `[valid_from, valid_to)`, no foreign keys (both tables
// replicate), references and overlaps enforced by `services::org_structure`.
//
// `org_deputies` is a TEMPORARY or standing cover of one person by another,
// for a `scope`: `all`, `approvals`, `escalations` or `project:<id>`. It is not
// the deputy head of a unit (`org_unit_deputy_heads`, a position of the
// structure). `org_absences.reason` is private: the read side hands it only to
// the person, the manager on the primary line and administrators (§6.3), but
// the column replicates like the rest, so it is protected by the API, not by
// the table.
const ORG_DEPUTIES_ABSENCES: &str = r#"
CREATE TABLE IF NOT EXISTS org_deputies (
    id             TEXT PRIMARY KEY,
    org_id         TEXT NOT NULL,
    user_id        TEXT NOT NULL,
    deputy_user_id TEXT NOT NULL,
    scope          TEXT NOT NULL DEFAULT 'all',
    valid_from     TEXT NOT NULL,
    valid_to       TEXT,
    created_by     TEXT,
    CHECK (valid_to IS NULL OR valid_from < valid_to),
    CHECK (user_id <> deputy_user_id),
    CHECK (scope IN ('all','approvals','escalations') OR (scope LIKE 'project:%' AND length(scope) > 8))
);
CREATE INDEX IF NOT EXISTS org_deputies_user   ON org_deputies(org_id, user_id, valid_from);
CREATE INDEX IF NOT EXISTS org_deputies_deputy ON org_deputies(org_id, deputy_user_id, valid_from);

CREATE TABLE IF NOT EXISTS org_absences (
    id         TEXT PRIMARY KEY,
    org_id     TEXT NOT NULL,
    user_id    TEXT NOT NULL,
    valid_from TEXT NOT NULL,
    valid_to   TEXT,
    kind       TEXT NOT NULL DEFAULT 'other' CHECK (kind IN ('leave','training','other')),
    reason     TEXT,
    source     TEXT NOT NULL DEFAULT 'manual',
    created_by TEXT,
    CHECK (valid_to IS NULL OR valid_from < valid_to)
);
CREATE INDEX IF NOT EXISTS org_absences_user     ON org_absences(org_id, user_id, valid_from);
CREATE INDEX IF NOT EXISTS org_absences_validity ON org_absences(org_id, valid_from, valid_to);
"#;

// v182 - handovers of the work a person holds (docs/ORG_STRUCTURE_PLAN.md §2.6,
// docs/PROJECT_STUDIO_WORKFLOW_PLAN.md §4.5). NODE-LOCAL, unlike every other
// org table and on purpose: a handover moves rows of Project Studio, whose
// databases (`projects.db`, one `project.db` per project) are not replicated, so
// the record of what was moved, to whom and what still has to come back lives
// on the node that moved it. The org-side effects of a handover (ended
// assignments, deputies) are ordinary org writes and replicate as such.
//
// `org_handover_items.status` is the resumable state of one item: `pending`
// (recorded before the write), `done`, `scheduled` (waits for the departure
// date), `failed` (`reason` names the rule), `skipped` (nothing
// to do any more), and for a temporary handover `returned` or `kept` (the taker
// closed or changed it). `detail` is what the item's provider needs to put the
// work back. No foreign keys, like the rest of the org tables.
const ORG_HANDOVERS: &str = r#"
CREATE TABLE IF NOT EXISTS org_handovers (
    id            TEXT PRIMARY KEY,
    org_id        TEXT NOT NULL,
    user_id       TEXT NOT NULL,
    reason        TEXT NOT NULL CHECK (reason IN ('departure','absence','project_removal')),
    project_id    TEXT,
    effective_on  TEXT NOT NULL,
    return_on     TEXT,
    note          TEXT NOT NULL,
    created_by    TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    CHECK (reason <> 'absence' OR return_on IS NOT NULL),
    CHECK (reason <> 'project_removal' OR project_id IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS org_handovers_user ON org_handovers(org_id, user_id, created_at_ms);
CREATE INDEX IF NOT EXISTS org_handovers_return ON org_handovers(org_id, return_on);

CREATE TABLE IF NOT EXISTS org_handover_items (
    id             TEXT PRIMARY KEY,
    handover_id    TEXT NOT NULL,
    item_key       TEXT NOT NULL,
    category       TEXT NOT NULL CHECK (category IN ('task','test_item','membership','position','deputy')),
    project_id     TEXT,
    title          TEXT NOT NULL,
    from_user_id   TEXT NOT NULL,
    taker_user_id  TEXT,
    status         TEXT NOT NULL CHECK (status IN ('pending','done','scheduled','failed','skipped','returned','kept')),
    reason         TEXT,
    detail         TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(detail)),
    updated_at_ms  INTEGER NOT NULL,
    UNIQUE (handover_id, item_key)
);
CREATE INDEX IF NOT EXISTS org_handover_items_status ON org_handover_items(status, handover_id);
CREATE INDEX IF NOT EXISTS org_handover_items_person ON org_handover_items(from_user_id, status);
"#;

/// Tombstones written before `set_status` released the slug on delete still
/// hold `UNIQUE(org_id, owner_user_id, slug)`, so their owner could never reuse
/// the name. The id is unique, which makes the freed slug unique too.
const CODE_WORKSPACES_RELEASE_DELETED_SLUGS: &str = r#"
UPDATE code_workspaces SET slug = 'deleted-' || id
    WHERE status = 'deleted' AND slug <> 'deleted-' || id;
"#;

/// Fleet secrets (`hf_token`, `ngc_api_key`, `api_key_pepper`) used to replicate
/// through the sync ledger, which kept their plaintext in the capture journal and
/// in ledger operation bodies. This removes the journal rows while SQLite zeroes
/// the freed pages. The ledger half is not reachable from a migration - it lives
/// in Fjall - so `run` arms the baseline reset for it.
///
/// Pages freed by earlier deletes, database backups and support bundles taken
/// before the upgrade still hold the values; only rotating the secrets fixes that.
fn purge_shared_secrets_from_sync_journal(conn: &Connection) -> Result<()> {
    let journal_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type = 'table' AND name = '__tentaflow_core_sync_captures')",
        [],
        |row| row.get(0),
    )?;
    if !journal_exists {
        return Ok(());
    }
    let secure_delete: i64 = conn.query_row("PRAGMA secure_delete", [], |row| row.get(0))?;
    conn.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;
    let deleted = conn.execute(
        "DELETE FROM __tentaflow_core_sync_captures \
         WHERE resource_type = 'core.shared_setting_secret' \
           AND resource_id IN ('hf_token', 'ngc_api_key', 'api_key_pepper')",
        [],
    );
    conn.query_row(&format!("PRAGMA secure_delete = {secure_delete}"), [], |_| Ok(()))?;
    deleted?;
    Ok(())
}

/// Whether a fleet secret ever went through the ledger on this node. Both minting
/// and materializing a secret operation stamped `core_resource_versions`, so a
/// row there means the local ledger may hold the plaintext body.
fn ledger_may_hold_shared_secrets(conn: &Connection) -> Result<bool> {
    let versions_exist: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type = 'table' AND name = 'core_resource_versions')",
        [],
        |row| row.get(0),
    )?;
    if !versions_exist {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM core_resource_versions \
         WHERE resource_type = 'core.shared_setting_secret' \
           AND resource_id IN ('hf_token', 'ngc_api_key', 'api_key_pepper'))",
        [],
        |row| row.get(0),
    )?)
}

// Mesh commands that change a node (deploys, containers, certificates) are
// accepted only from operator nodes. A pairing an administrator confirmed makes
// the peer an operator from now on; this gives fleets paired before that rule
// the same result, so they keep managing each other after the upgrade. Trust
// that arrived through `TrustedKeysSync` ('mesh-sync') was never confirmed by
// anyone on this node and stays a plain peer until an administrator promotes it.
const OPERATORS_FROM_DIRECT_PAIRING: &str = r#"
UPDATE sync_nodes SET operator = 1
WHERE operator = 0
  AND node_id IN (
      SELECT node_id FROM trusted_nodes
      WHERE is_active = 1 AND approved_by <> 'mesh-sync'
  );
"#;

// v156 - agent provider accounts (docs/agent-accounts-technical-design.md §A.1).
//
// An account stops being a `services` row. A `services` row is node-local and
// never replicates, so an account written into one could only ever exist on one
// node; these tables are org-scoped sync resources
// (`sync/core_registry.rs`), which is what lets the same account run on every
// node of the mesh.
//
// NO foreign key points at `user_accounts`, `organizations` or `sync_nodes`,
// and the omission is deliberate - the same decision migration 125 took for
// `code_workspaces`. A replicated row may name a user, an org or a node the
// receiving node has not materialized yet, and an enforced FK would turn that
// ordinary ordering into a refused write. The FKs that remain are the ones
// INSIDE this feature, where both rows travel in one partition and the
// materializer already orders a satellite after its account.
//
// `provider_account_node_state` is the one table here that must never be added
// to the registry: `applied_revision` and `runtime_state` are what THIS node
// measured about its own copy of a credential, so a replicated value would
// claim a materialization that never happened locally.
//
// `agents.runtime_json` rides along because an agent is what NAMES an account:
// `{"kind":"llm"}` (the historical agent, and the default every existing row
// gets) or `{"kind":"cli","engine":…,"account":{"mode":"global"|"user",…}}`.
// Precedent for the shape of the step: `agents_add_delegation_roster` (v132).
const PROVIDER_ACCOUNTS: &str = r#"
CREATE TABLE provider_accounts (
    account_id      TEXT PRIMARY KEY,
    org_id          TEXT NOT NULL,
    engine_id       TEXT NOT NULL,
    display_name    TEXT NOT NULL,
    scope           TEXT NOT NULL CHECK(scope IN ('global','user')),
    owner_user_id   TEXT NULL,
    credential_kind TEXT NOT NULL CHECK(credential_kind IN ('api_key','provider_login')),
    provider_subject TEXT NULL,
    plan_label      TEXT NULL,
    home_node_id    TEXT NULL,
    status          TEXT NOT NULL DEFAULT 'pending'
                      CHECK(status IN ('pending','active','needs_login','disabled')),
    created_by      TEXT NOT NULL,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    CHECK ((scope = 'user') = (owner_user_id IS NOT NULL))
);
CREATE UNIQUE INDEX idx_provider_accounts_subject
    ON provider_accounts(org_id, engine_id, provider_subject)
    WHERE provider_subject IS NOT NULL;
CREATE INDEX idx_provider_accounts_owner ON provider_accounts(owner_user_id, engine_id);

CREATE TABLE provider_account_grants (
    account_id   TEXT NOT NULL REFERENCES provider_accounts(account_id) ON DELETE CASCADE,
    subject_type TEXT NOT NULL CHECK(subject_type IN ('user','group','org')),
    subject_id   TEXT NOT NULL,
    granted_by   TEXT NOT NULL,
    granted_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    PRIMARY KEY (account_id, subject_type, subject_id)
);
CREATE INDEX idx_provider_account_grants_subject
    ON provider_account_grants(subject_type, subject_id);

CREATE TABLE provider_account_credentials (
    account_id        TEXT PRIMARY KEY REFERENCES provider_accounts(account_id) ON DELETE CASCADE,
    revision          INTEGER NOT NULL DEFAULT 1,
    material_enc      TEXT NOT NULL,
    material_sha256   TEXT NOT NULL,
    provider_subject  TEXT NULL,
    expires_at        TEXT NULL,
    refreshed_at      TEXT NOT NULL,
    refreshed_by_node TEXT NULL
);

CREATE TABLE provider_account_sessions (
    account_id        TEXT NOT NULL REFERENCES provider_accounts(account_id) ON DELETE CASCADE,
    session_id        TEXT NOT NULL,
    user_id           TEXT NOT NULL,
    agent_id          TEXT NULL,
    workspace_id      TEXT NULL,
    node_id           TEXT NOT NULL,
    vendor_session_id TEXT NULL,
    started_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    last_used_at      TEXT NULL,
    PRIMARY KEY (account_id, session_id)
);
-- Replaced by v161, which is the rung that can fire: this shape does not name
-- the conversation it claims to bind. Left as written because a migration that
-- has run elsewhere is immutable.
CREATE UNIQUE INDEX idx_provider_account_sessions_vendor
    ON provider_account_sessions(account_id, user_id, agent_id, workspace_id)
    WHERE vendor_session_id IS NOT NULL;
CREATE INDEX idx_provider_account_sessions_user
    ON provider_account_sessions(account_id, user_id);

CREATE TABLE provider_account_node_state (
    account_id       TEXT NOT NULL REFERENCES provider_accounts(account_id) ON DELETE CASCADE,
    node_id          TEXT NOT NULL,
    applied_revision INTEGER NOT NULL DEFAULT 0,
    runtime_state    TEXT NOT NULL DEFAULT 'absent'
                       CHECK(runtime_state IN ('absent','materializing','ready','error')),
    last_error       TEXT NULL,
    updated_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
    PRIMARY KEY (account_id, node_id)
);

CREATE TABLE agent_runtime_nodes (
    node_id           TEXT PRIMARY KEY,
    receives_accounts INTEGER NOT NULL DEFAULT 0 CHECK(receives_accounts IN (0,1)),
    updated_by        TEXT NULL,
    updated_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);

CREATE TABLE agent_runtime_engines (
    node_id       TEXT NOT NULL REFERENCES agent_runtime_nodes(node_id) ON DELETE CASCADE,
    engine_id     TEXT NOT NULL,
    install_state TEXT NOT NULL CHECK(install_state IN ('absent','installing','installed','error')),
    version       TEXT NULL,
    installed_at  TEXT NULL,
    last_error    TEXT NULL,
    PRIMARY KEY (node_id, engine_id)
);

ALTER TABLE agents ADD COLUMN runtime_json TEXT NOT NULL DEFAULT '{"kind":"llm"}';
"#;

// v159 - how a cleared agent-account credential reaches the nodes that hold a
// copy of it.
//
// The material never travels through the ledger (it is sealed per recipient on
// the mesh, see `mesh/provider_credentials.rs`), so a node that already holds a
// credential cannot learn about its removal from the absence of a frame: the
// node that cleared it simply stops sending, which is indistinguishable from
// being offline. The revocation therefore travels as durable METADATA on the
// account row - a high-water mark of the last revision that must not be used
// anywhere - and every node purges its own material when it sees one that
// covers what it holds. `0` means "nothing revoked", which is what every
// existing row means.
const PROVIDER_ACCOUNT_CREDENTIAL_REVOCATION: &str = r#"
ALTER TABLE provider_accounts
    ADD COLUMN credential_revoked_revision INTEGER NOT NULL DEFAULT 0;
"#;

const CODING_AGENT_ACCOUNT_MOVES: &str = r#"
CREATE TABLE coding_agent_account_moves (
    transfer_id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL,
    service_id INTEGER NOT NULL,
    direction TEXT NOT NULL CHECK(direction IN ('source','target')),
    phase TEXT NOT NULL CHECK(phase IN ('source_frozen','source_retired','source_complete','target_staged','target_active')),
    manifest_json TEXT NOT NULL,
    target_service_id INTEGER,
    activation_complete INTEGER NOT NULL DEFAULT 0 CHECK(activation_complete IN (0,1)),
    last_error TEXT,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX coding_agent_account_moves_service ON coding_agent_account_moves(service_id);
"#;

// v163 - the relocation state machine's table goes.
//
// `coding_agent_account_moves` recorded a persistent, exclusive relocation of a
// coding agent's credential between services, and every service mutation read
// its newest row to refuse work while a move was in flight. That mechanism is
// gone: an account's credential is refreshed by the `home_node_id` that minted
// it and reaches other nodes as fanned-out revisions, so nothing reads or
// writes this table any more. Its index goes with it.
//
// Rung 149 and its DDL const stay exactly as they are. A database that already
// ran 149 has it recorded as applied, so editing that history would desynchronise
// the ladder instead of removing anything; a fresh database creates the table at
// 149 and drops it here. Retiring a table in a rung of its own is how this file
// does it.
//
// Dropped and NOT re-created: `DROP TABLE IF EXISTS` also tolerates a database
// where an operator removed the table by hand.
const DROP_CODING_AGENT_ACCOUNT_MOVES: &str = "
DROP INDEX IF EXISTS coding_agent_account_moves_service;
DROP TABLE IF EXISTS coding_agent_account_moves;
";

// v164 - why an account has no home, told apart from an account that never had
// one.
//
// `forget_node_tx` NULLs the `home_node_id` of every account homed on a node
// deleted from the registry, and that NULL is right: the node is gone. But it
// also erases the only evidence that a home ever existed, and the node was
// pruned for expired TRUST, not because the machine stopped - the account's
// sessions may still be running on it. The dashboard then renders "Brak
// aktywnych sesji." over a list it cannot see, which is the exact claim the A03
// window exists to refuse (§H.4 of `docs/agent-accounts-technical-design.md`
// requires "no data" wherever the empty cell would state something about a
// machine this node cannot read).
//
// `home_node_id IS NULL` cannot carry this: it is the answer for an account that
// was never homed (created, adopted at 160) and for one whose home was lost, and
// those two need opposite wording. Neither can `status`: its CHECK is the
// credential lifecycle ('pending', 'active', 'needs_login', 'disabled'), and a
// lost home is not a state of the credential. `audit_log` is not an option
// either - it does not replicate, and the card has to say the same thing on
// every node.
//
// So the marker is account METADATA and it travels with the row:
// `sync_capture::capture_account` reads it, the core materializer writes it. It
// is written in the SAME UPDATE that NULLs the home, before that capture, so the
// record of the loss cannot be a second write that gets lost.
//
// INVARIANT: non-NULL only while `home_node_id` IS NULL. `forget_node_tx` sets
// both halves together and `claim_home_tx` clears the marker when it (re)claims
// a home, so a re-homed account stops reading as lost. Nothing ever sets it at
// creation.
//
// `update_account` can also write a `home_node_id`, and it clears the marker in
// the same statement when it does (`CASE WHEN ?5 IS NOT NULL THEN NULL`), so the
// invariant belongs to the store rather than to the order its callers happen to
// follow. Only one production caller names a home - the sign-in path
// (`provider_accounts/login.rs::adopt_credential`), which reaches this after
// `mint_credential` already claimed it; the wire edit handler hard-codes
// `home_node_id: None` (`dispatch/provider_account.rs`), in the account update
// it builds. An edit that names NO home leaves the record alone: it is the
// account's history and a rename or a new session limit must not erase it.
//
// WHICH node was the home, never its name: the node is gone from the registry,
// so no node can resolve a display name for it, and a name column would be NULL
// everywhere the marker matters. Each screen shortens the id the way it shortens
// every other id it cannot name.
const PROVIDER_ACCOUNT_HOME_LOST: &str = r#"
ALTER TABLE provider_accounts
    ADD COLUMN home_lost_node_id TEXT NULL;
"#;

// v165 - the per-service grant table retires.
//
// v160 copied every row into `provider_account_grants`, and since then the
// account screen has written only there, so the two tables drifted apart: a
// grant revoked on the screen stayed live here, and a grant given on the screen
// never reached here. `coding_agent::account_permission` now asks the account
// registry, which leaves nothing that reads this table. Keeping it would only
// keep a second answer to "who may use this account" on disk.
//
// Rungs that create and adopt it stay as they are (the ladder is append-only);
// `child_remaps` keeps its entries because the remap skips a table that does
// not exist.
const DROP_CODING_AGENT_ACCOUNT_GRANTS: &str = "
DROP TABLE IF EXISTS coding_agent_account_grants;
";

// v166 - the old "agent account = services row" path is gone; the node-local
// session table and the services rows it bound retire with it.
//
// `coding_agent_session_owners` bound an open agent session to a service row
// so `execute_authorized` could ask "does this user own the session on this
// service". Nothing calls it any more: a session lives in
// `provider_account_sessions` (v160 already adopted every row this table
// held; v161 replaced the binding this table never actually enforced), so
// keeping it would only keep a second, stale answer to the same question.
//
// A `services` row with `deploy_method = 'native_managed_cli'` WAS the agent
// itself - `codex`/`claude-code`/`grok-build`/`muse-code` deployed as a
// service and driven over `Transport::AgentRpc`. The new model never writes
// one: every coding agent runs through a provider account and an on-demand
// bridge instead. A surviving row is either something v160 already adopted
// into `provider_accounts` (its credential and sessions are safe there) or a
// row that predates the account model and adopted nothing either way. Either
// way nothing may read it past this rung: `DeployMethod::NativeManagedCli`
// and `Transport::AgentRpc` lose their variants in the same change that adds
// this rung, so an undeleted row would fail to deserialize instead of
// running - this DELETE is what keeps that removal safe.
//
// `model_registry` and `service_aliases` cascade on `service_id`, so their
// rows for a deleted service go with it. `deployments` carries no FK to
// `services` - `deploy_id` has always been its own key, never a foreign one -
// so its rows for a removed deploy stay as dead history, exactly the way a
// normal redeploy or service delete has always left them.
const DROP_CODING_AGENT_LEGACY_SERVICE_PATH: &str = "
DROP INDEX IF EXISTS coding_agent_sessions_user;
DROP TABLE IF EXISTS coding_agent_session_owners;
DELETE FROM services WHERE deploy_method = 'native_managed_cli';
";

// v168 - per-topic bus ACL grows an `action` dimension and starts honouring
// `subject_type = 'group'` rows. `resource_permissions` is shared platform-
// wide (models/flows/addons/model bundles/API keys all key off it), so this
// widens the existing table in place instead of forking a topic-only one.
//
// MAPPING for rows recorded before this rung: every one of them acted on
// EVERY action alike - the old bus authorizer's `topic_acl_allows` took no
// action parameter at all (a `topic` deny row blocked produce, consume AND
// admin together), and for every OTHER `resource_type` the concept of an
// "action" never existed to begin with. Both are preserved exactly by
// pinning every pre-existing row's `action` to `'*'`: the authorizer's new
// action-aware lookup treats a `'*'` row as matching every action it is
// asked about, so a deny recorded yesterday still denies produce/consume/
// admin today, and a model/flow/addon/API-key ACL row keeps meaning "this
// subject, this resource, full stop" - nothing downstream of THOSE resource
// types reads the new column, so they are untouched in behaviour.
//
// The UNIQUE constraint widens from (resource_type, resource_id,
// subject_type, subject_id) to include `action`, so a topic can now carry
// independent read/write/admin rows per subject instead of one overwriting
// another - while every pre-existing row, pinned at `action = '*'`, keeps
// colliding with itself exactly as it did before (still exactly one row per
// (type, id, subject) pair for anything that never asked for an
// action-scoped grant). No FK touches this table (`subject_id` names a row
// in a different table depending on `subject_type`), so no
// `foreign_key_check` follow-up is needed, unlike the CHECK-widening rung
// that last rebuilt this table (`api_keys_access_v2`).
const TOPIC_ACL_ACTIONS_AND_GROUPS: &str = "
DROP INDEX IF EXISTS idx_resperm_subject;
DROP INDEX IF EXISTS idx_resperm_resource;
CREATE TABLE resource_permissions_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    resource_type TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    subject_type TEXT NOT NULL
        CHECK(subject_type IN ('user','group','api_key')),
    subject_id TEXT NOT NULL,
    action TEXT NOT NULL DEFAULT '*' CHECK(action IN ('read','write','admin','*')),
    access_level TEXT NOT NULL CHECK(access_level IN ('allow','deny')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(resource_type, resource_id, subject_type, subject_id, action)
);
INSERT INTO resource_permissions_new
    (id, resource_type, resource_id, subject_type, subject_id, action, access_level, created_at)
    SELECT id, resource_type, resource_id, subject_type, subject_id, '*', access_level, created_at
    FROM resource_permissions;
DROP TABLE resource_permissions;
ALTER TABLE resource_permissions_new RENAME TO resource_permissions;
CREATE INDEX idx_resperm_subject ON resource_permissions(subject_type, subject_id);
CREATE INDEX idx_resperm_resource ON resource_permissions(resource_type, resource_id);
";

// v169 - the shared map: places, reconstructions and which device writes into
// which one.
//
// Today a robot's map is the last frame it sent (`services/slam_scene.rs`), so
// it dies with the session and cannot be shared. These tables hold the METADATA
// of a persistent map; the geometry itself never enters SQLite (chunks are
// immutable snapshots under `paths::maps_dir()`, indexed by `map_chunks` - see
// `docs/SHARED_MAP_PLAN.md` §1.2). Putting voxels in rows would make every scan
// a write amplification the WAL cannot absorb.
//
// `map_scenes.owner_node_id` is load-bearing: exactly one node owns a scene and
// is the only writer of its chunks and placements, which is what keeps LWW from
// ever having to decide between a human's placement and a drift correction.
//
// Foreign keys point only INSIDE the feature (`scene → site`). Nothing points at
// `sync_nodes`, `user_accounts` or `organizations`: a replicated row may name a
// peer row that has not materialized yet, and an enforced FK would turn arrival
// order into a refused write (same reason as `provider_accounts`, v156).
//
// `map_device_sessions` is deliberately NODE-LOCAL and absent from the sync
// registry: a session is the period one machine's odometry stayed continuous,
// and `clock_offset_us` is measured against THIS node's clock. Replicating
// either would state something about a machine the receiver cannot read.
//
// Deletion is a hard DELETE replicated as an operation, like every other core
// table - there is no `deleted_at_ms` column anywhere in this schema, and adding
// one here would invent a second deletion mechanism for one feature.
const SHARED_MAPS: &str = r#"
CREATE TABLE IF NOT EXISTS map_sites (
    site_id       TEXT PRIMARY KEY,
    org_id        TEXT NOT NULL,
    name          TEXT NOT NULL,
    description   TEXT NOT NULL DEFAULT '',
    address       TEXT NOT NULL DEFAULT '',
    lat           REAL,
    lon           REAL,
    alt           REAL,
    created_by    TEXT NOT NULL DEFAULT '',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS map_sites_org ON map_sites(org_id);

CREATE TABLE IF NOT EXISTS map_scenes (
    scene_id      TEXT PRIMARY KEY,
    site_id       TEXT NOT NULL REFERENCES map_sites(site_id) ON DELETE CASCADE,
    org_id        TEXT NOT NULL,
    name          TEXT NOT NULL,
    voxel_res_m   REAL NOT NULL DEFAULT 0.05,
    owner_node_id TEXT NOT NULL,
    owner_epoch   INTEGER NOT NULL DEFAULT 1,
    geo_lat       REAL,
    geo_lon       REAL,
    geo_alt       REAL,
    geo_heading   REAL,
    max_voxels    INTEGER NOT NULL DEFAULT 50000000,
    tfmc_version  INTEGER NOT NULL DEFAULT 1,
    created_by    TEXT NOT NULL DEFAULT '',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS map_scenes_site ON map_scenes(site_id);
CREATE INDEX IF NOT EXISTS map_scenes_owner ON map_scenes(owner_node_id);

CREATE TABLE IF NOT EXISTS map_device_placements (
    scene_id      TEXT NOT NULL REFERENCES map_scenes(scene_id) ON DELETE CASCADE,
    node_id       TEXT NOT NULL,
    device_id     TEXT NOT NULL,
    session_epoch INTEGER NOT NULL,
    tx            REAL NOT NULL,
    ty            REAL NOT NULL,
    tz            REAL NOT NULL,
    qx            REAL NOT NULL,
    qy            REAL NOT NULL,
    qz            REAL NOT NULL,
    qw            REAL NOT NULL,
    method        TEXT NOT NULL CHECK (method IN ('identity','manual','icp')),
    locked        INTEGER NOT NULL DEFAULT 0,
    confidence    REAL NOT NULL DEFAULT 0,
    set_by        TEXT NOT NULL DEFAULT '',
    set_at_ms     INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (scene_id, node_id, device_id, session_epoch)
);
CREATE INDEX IF NOT EXISTS map_device_placements_device
    ON map_device_placements(node_id, device_id);

CREATE TABLE IF NOT EXISTS map_chunks (
    scene_id    TEXT NOT NULL REFERENCES map_scenes(scene_id) ON DELETE CASCADE,
    chunk_key   TEXT NOT NULL,
    revision    INTEGER NOT NULL,
    owner_epoch INTEGER NOT NULL,
    sha256      TEXT NOT NULL,
    size_bytes  INTEGER NOT NULL,
    occupied    INTEGER NOT NULL,
    updated_hlc TEXT NOT NULL,
    PRIMARY KEY (scene_id, chunk_key)
);

CREATE TABLE IF NOT EXISTS map_device_sessions (
    node_id              TEXT NOT NULL,
    device_id            TEXT NOT NULL,
    session_epoch        INTEGER NOT NULL,
    scene_id             TEXT,
    started_at_ms        INTEGER NOT NULL,
    last_frame_ms        INTEGER,
    state                TEXT NOT NULL
        CHECK (state IN ('unplaced','relocalizing','placed','lost')),
    clock_offset_us      INTEGER,
    clock_offset_samples INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (node_id, device_id, session_epoch)
);
CREATE INDEX IF NOT EXISTS map_device_sessions_scene ON map_device_sessions(scene_id);
"#;

// v173 - placements whose topic is gone. Before v172 a topic delete that
// reached a node through the ledger removed only the topic row: its
// placements stayed, kept electing leaders for a topic that no longer
// existed and outranked the next incarnation's epoch-1 placement. The
// materializer now removes them with the topic; this clears what earlier
// builds left behind. Placements of topics whose row exists are untouched.
fn bus_delete_orphan_assignments(conn: &Connection) -> Result<()> {
    let removed = conn.execute(
        "DELETE FROM bus_partition_assignments \
         WHERE NOT EXISTS (SELECT 1 FROM bus_topics t \
                           WHERE t.instance_id = bus_partition_assignments.instance_id \
                             AND t.org_id = bus_partition_assignments.org_id \
                             AND t.name = bus_partition_assignments.topic)",
        [],
    )?;
    if removed > 0 {
        tracing::info!(
            removed,
            "migration: removed partition placements of deleted TentaBus topics"
        );
    }
    Ok(())
}

// v170 - who may see and change the map.
//
// Reading a map is reading the building, so every role that can look at the
// fleet gets `map.read`. Placing a device rewrites where its scans land, which
// is an operator decision (`map.write`), and creating a place, handing a scene
// to another node or georeferencing it changes what the whole organization
// sees, so it stays with the administrator (`map.admin`).
fn roles_add_map_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &["org_admin", "org_operator", "org_viewer", "dpo", "supervisor"],
        &["map.read"],
    )?;
    roles_add_permissions(conn, &["org_admin", "org_operator"], &["map.write"])?;
    roles_add_permissions(conn, &["org_admin"], &["map.admin"])
}

// v160 - the accounts this node already runs, adopted into the replicated
// registry.
//
// A `services` row is node-local, so an account written into one can only ever
// exist on the node that holds it. Every row whose configuration names an
// `account_id` therefore becomes a `provider_accounts` row, and the node-local
// tables that carry its grants and its sessions are copied across, so an upgrade
// loses no access decision and no session binding.
//
// Purely additive. The three node-local tables and the `account_id` key in
// `config_json` are left exactly as they are, because their readers are still
// running: `account_permission` resolves an account through `account_directory`,
// which is derived from that key, and an upgrade that stripped it here would
// break delegation on every adopted account before the switch that replaces the
// lookup lands. The strip and the table drops belong to the package that moves
// those readers.
//
// Idempotent by construction: every statement is `INSERT OR IGNORE` against the
// destination primary key, so a database handed to this rung twice - a restored
// backup, a retried open - neither duplicates a row nor fails.
//
// CREDENTIALS ARE NOT MIGRATED. `code_agent_credentials` is sealed with the
// node's own SettingsCipher key under a per-(org, node, engine) context, and the
// account identity it was written for is not the identity the new registry
// knows. An adopted account therefore starts at `needs_login` - the operator
// signs in again, and the credential that comes back lives in
// `provider_account_credentials`, where the ledger can carry it to another node.
const ADOPT_CODING_AGENT_ACCOUNTS: &str = r#"
-- The provider identity of every deployed coding-agent account. `account_id` is
-- kept verbatim: it is the directory name under `keys/coding-agents/accounts/`
-- that the account's logins and sessions already sit in, so a fresh id here
-- would orphan every one of them.
INSERT OR IGNORE INTO provider_accounts
    (account_id, org_id, engine_id, display_name, scope, credential_kind,
     home_node_id, status, created_by)
SELECT
    json_extract(s.config_json, '$.account_id'),
    'org-default',
    s.engine_id,
    s.display_name,
    'global',
    'provider_login',
    -- The node that deployed the service. `services` carries no node of its own
    -- (a row IS local to the node that holds it) and a migration cannot read
    -- the running process's node id, so the deployment that put the service
    -- there is the only record of it. Empty means the row predates the deploy
    -- bookkeeping, and NULL is the honest answer for that: `home_node_id` means
    -- "the node responsible for refreshing the credential", and an account
    -- without one is refreshed wherever it is first used.
    NULLIF(COALESCE(
        (SELECT d.node_id FROM deployments d WHERE d.deploy_id = s.active_deploy_id),
        (SELECT d.node_id FROM deployments d WHERE d.deploy_id = s.last_deploy_id),
        ''), ''),
    'needs_login',
    COALESCE(
        (SELECT u.id FROM user_accounts u
          WHERE u.role = 'org_admin' AND u.is_active = 1
          ORDER BY u.created_at, u.id LIMIT 1),
        'system')
FROM services s
WHERE s.engine_id IN ('claude-code', 'codex', 'grok-build', 'muse-code')
  AND json_extract(s.config_json, '$.account_id') IS NOT NULL
  AND trim(json_extract(s.config_json, '$.account_id')) <> '';

-- Who could use the account. The old table grants one service to one user; the
-- new one grants the ACCOUNT to the user, which is the same decision stated
-- against the identity that survives the node.
INSERT OR IGNORE INTO provider_account_grants
    (account_id, subject_type, subject_id, granted_by)
SELECT
    json_extract(s.config_json, '$.account_id'),
    'user',
    g.user_id,
    g.granted_by
FROM coding_agent_account_grants g
JOIN services s ON s.id = g.service_id
WHERE json_extract(s.config_json, '$.account_id') IS NOT NULL
  AND trim(json_extract(s.config_json, '$.account_id')) <> '';

-- Sessions already opened on the account. `agent_id` and `workspace_id` stay
-- NULL: the old row recorded neither, and inventing one would make the unique
-- binding look like it had been checked when it had not.
INSERT OR IGNORE INTO provider_account_sessions
    (account_id, session_id, user_id, agent_id, workspace_id, node_id, vendor_session_id)
SELECT
    json_extract(s.config_json, '$.account_id'),
    o.session_id,
    o.user_id,
    NULL,
    NULL,
    COALESCE(
        (SELECT d.node_id FROM deployments d WHERE d.deploy_id = s.active_deploy_id),
        (SELECT d.node_id FROM deployments d WHERE d.deploy_id = s.last_deploy_id),
        ''),
    o.vendor_session_id
FROM coding_agent_session_owners o
JOIN services s ON s.id = o.service_id
WHERE json_extract(s.config_json, '$.account_id') IS NOT NULL
  AND trim(json_extract(s.config_json, '$.account_id')) <> '';
"#;

// v161 - what an open agent session can promise about a provider conversation,
// and the optional per-account session limit (A03).
//
// The index this replaces was written as `(account_id, user_id, agent_id,
// workspace_id) WHERE vendor_session_id IS NOT NULL`, which binds nothing: the
// vendor conversation is not among its columns, so two rows naming the SAME
// conversation never collide, and `agent_id` was NULL for every row the session
// recorder wrote - in SQLite NULLs are distinct, so the index could not fire
// even for the tuple it does name. The obvious repair (adding the vendor id to
// the keys) would be worse than useless: it would forbid two sessions of one
// account in one workspace at the same time, which is the concurrency the shared
// credential directory exists for (§2.5).
//
// What is true is the other direction: one vendor conversation is driven by one
// recorded session, so the vendor id is what must be unique. `upsert_session`
// clears the row a conversation was recorded under before recording it for the
// session that has it now, so the index binds the live session instead of
// refusing it over a row whose process is gone (a session's row is deleted when
// its CLI closes).
//
// Rows already sharing a vendor id are collapsed to the last one written: these
// rows are runtime state - A03 lists what is OPEN - and two rows for one
// conversation is one conversation listed twice, not two sessions.
//
// `max_sessions` is 0 by default, and 0 means "no limit": every account that
// existed before this rung runs exactly as it did, and the check only exists
// where an operator set a number.
const PROVIDER_ACCOUNT_SESSION_BINDING_AND_LIMIT: &str = r#"
DELETE FROM provider_account_sessions
 WHERE vendor_session_id IS NOT NULL
   AND rowid NOT IN (
       SELECT max(rowid) FROM provider_account_sessions
        WHERE vendor_session_id IS NOT NULL
        GROUP BY vendor_session_id);
DROP INDEX IF EXISTS idx_provider_account_sessions_vendor;
CREATE UNIQUE INDEX idx_provider_account_sessions_vendor
    ON provider_account_sessions(vendor_session_id)
    WHERE vendor_session_id IS NOT NULL;
ALTER TABLE provider_accounts
    ADD COLUMN max_sessions INTEGER NOT NULL DEFAULT 0 CHECK(max_sessions >= 0);
"#;

fn code_studio_process_and_local(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let original: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name='code_workspaces'",
        [],
        |row| row.get(0),
    )?;
    let rebuilt = original
        .replacen("code_workspaces", "code_workspaces_rebuild", 1)
        .replace(
            "('container','trusted_native')",
            "('container','trusted_native','process_sandbox')",
        )
        .replace("('empty','git')", "('empty','git','local')")
        .replace("('namespace','firewall','unrestricted')", "('namespace','firewall','unrestricted','process_sandbox')")
        .replace("DEFAULT 'trusted_native'", "DEFAULT 'process_sandbox'");
    let objects: Vec<String> = conn.prepare("SELECT sql FROM sqlite_master WHERE tbl_name='code_workspaces' AND type IN ('index','trigger') AND sql IS NOT NULL")?
        .query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(&rebuilt)?;
        tx.execute_batch("INSERT INTO code_workspaces_rebuild SELECT * FROM code_workspaces; DROP TABLE code_workspaces; ALTER TABLE code_workspaces_rebuild RENAME TO code_workspaces;")?;
        for sql in &objects {
            tx.execute_batch(sql)?;
        }
        let violations: i64 =
            tx.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })?;
        anyhow::ensure!(violations == 0, "workspace migration violates foreign keys");
        tx.execute(
            "INSERT INTO _migrations(version,name) VALUES (?1,?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    result
}

const CODING_AGENT_ACCOUNT_ACCESS: &str = r#"
CREATE TABLE coding_agent_account_grants (
    service_id INTEGER NOT NULL REFERENCES services(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    granted_by TEXT NOT NULL,
    PRIMARY KEY(service_id, user_id)
);
CREATE TABLE coding_agent_session_owners (
    service_id INTEGER NOT NULL REFERENCES services(id) ON DELETE CASCADE,
    session_id TEXT NOT NULL,
    vendor_session_id TEXT,
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    PRIMARY KEY(service_id, session_id)
);
CREATE INDEX coding_agent_sessions_user ON coding_agent_session_owners(service_id, user_id);
"#;

/// Benchmark Studio keeps its content in the app INSTANCE database
/// (`benchmark/db.rs`, opened through `addon::app_db`), so the v107/v124
/// tables leave the platform layer. No data migration: nothing was ever
/// deployed on these tables (plan-01 D3). Children go first so the FK cascade
/// never runs. Access is gated by the addon permission matrix of the instance,
/// so the v108 org-RBAC grants are dead strings and leave `roles` too.
const BENCHMARK_STUDIO_INSTANCE_DB: &str = r#"
DROP TABLE IF EXISTS benchmark_results;
DROP TABLE IF EXISTS benchmark_runs;
DROP TABLE IF EXISTS benchmark_targets;
DROP TABLE IF EXISTS benchmarks;
UPDATE roles SET permissions_json = (
    SELECT json_group_array(value) FROM json_each(roles.permissions_json)
    WHERE value NOT IN ('benchmark.read', 'benchmark.write')
)
WHERE json_valid(permissions_json)
  AND EXISTS (
    SELECT 1 FROM json_each(roles.permissions_json)
    WHERE value IN ('benchmark.read', 'benchmark.write')
  );
"#;

/// Rows deployed before the deploy pipeline reconciled the persisted config with
/// the runtime carry two fictions: the wizard's suggested `container_name`
/// (nothing is ever named after it - the real name is derived from the engine id
/// and the host port) and the requested `port` instead of the granted one. Both
/// are rewritten from the runtime columns, which have always been the truth.
const SERVICES_CONFIG_RUNTIME_TRUTH: &str = r#"
UPDATE services
   SET config_json = json_remove(config_json, '$.container_name')
 WHERE json_valid(config_json)
   AND json_type(config_json, '$.container_name') IS NOT NULL;

UPDATE services
   SET config_json = json_set(config_json, '$.port', runtime_port)
 WHERE json_valid(config_json)
   AND runtime_port IS NOT NULL
   AND json_extract(config_json, '$.port') IS NOT runtime_port;

UPDATE services
   SET config_json = json_remove(config_json, '$.port')
 WHERE json_valid(config_json)
   AND runtime_port IS NULL
   AND json_type(config_json, '$.port') IS NOT NULL;
"#;

/// The bot no longer receives STT/LLM/TTS aliases or a flow through env -
/// every FlowInvoke turn resolves them from the session row, so the effective
/// pipeline has to be persisted at spawn. NULL on legacy rows: the reader
/// falls back to the teams-* defaults and the factory Meeting Bot flow.
fn meeting_sessions_add_pipeline_columns(conn: &Connection) -> Result<()> {
    for column in ["stt_alias", "llm_alias", "tts_alias", "flow_id"] {
        if !column_exists(conn, "meeting_sessions", column)? {
            conn.execute_batch(&format!(
                "ALTER TABLE meeting_sessions ADD COLUMN {column} TEXT;"
            ))?;
        }
    }
    Ok(())
}

/// Embedding requests were counted (`embedding_tokens`) but never priced, so
/// every embedding model looked free. Separate rate because embedding tokens
/// are not prompt tokens (different models, different price lists).
fn model_pricing_add_embedding_rate(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "model_pricing", "embedding_per_1k")? {
        conn.execute_batch(
            "ALTER TABLE model_pricing ADD COLUMN embedding_per_1k REAL NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

/// Successful requests whose backend returned no `usage` landed in the rollup
/// with zero tokens and a silently zero cost. The counter makes that gap
/// visible (cost is a lower bound when it is non-zero). Errors never count.
fn model_metrics_rollup_add_usage_missing(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "model_metrics_rollup", "usage_missing_count")? {
        conn.execute_batch(
            "ALTER TABLE model_metrics_rollup ADD COLUMN usage_missing_count INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

/// Which provider account a bucket was spent on, so Analytics can break usage
/// down per account as well as per user (§2 of the global-user plan). The
/// column is a DIMENSION and part of the hashed `id`: a row written before this
/// migration keeps its old id and stays the no-account bucket at the `''`
/// default, while the next bump for the same dimensions mints a new id that
/// also hashes the (empty) account. The two are separate rows but the SAME
/// logical bucket, and the summary SUMS rows, so no total moves - only the
/// hour bucket fragments once, at upgrade, instead of double counting.
fn model_metrics_rollup_add_account_id(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "model_metrics_rollup", "account_id")? {
        conn.execute_batch(
            "ALTER TABLE model_metrics_rollup ADD COLUMN account_id TEXT NOT NULL DEFAULT '';",
        )?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_model_metrics_account \
         ON model_metrics_rollup(org_id, account_id, hour_bucket);",
    )?;
    Ok(())
}

// =============================================================================
// v167 - TentaBus field policies distinguish subject kind (user / group /
// addon), and a stored `cleanup_policy = 'compact'` is rewritten to 'delete'.
// =============================================================================
//
// SUM/tentabus/DECYZJE-2026-09-22.md, `FP-subject-type`: `bus_field_policies`
// could only target `subject_type IN ('user','any')`, so a group- or
// addon-scoped rule was indistinguishable from a user row (an addon actor and
// a user actor are both raw strings in `BusCallContext.actor`, per
// `bus::field_policies::resolve`'s doc). Widens the CHECK to also accept
// `'group'` and `'addon'`; no existing row uses either value yet (the DB
// constraint blocked writing one), so the rebuild's `INSERT ... SELECT`
// preserves every row unchanged. Neither `bus_field_policies` nor anything
// referencing it carries a foreign key (see `BUS_FIELD_POLICIES`'s own doc
// comment), so the rebuild runs as a plain `MigrationStep::Sql` batch inside
// the runner's own transaction - no `PRAGMA foreign_keys` dance needed.
//
// SUM/tentabus/DECYZJE-2026-09-22.md, `C9-cleanup-policy-compact`: real
// per-key compaction is deferred to M5; until then a topic whose stored
// `cleanup_policy` is 'compact' behaves exactly like 'delete' at the engine
// level (`bus::retention::sweep_partition` never branches on the value), so
// rewriting the stored value to 'delete' changes nothing about how such a
// topic is swept - it only stops the wizard/API from re-offering a choice
// that was never actually implemented. `create_topic`/`update_topic` reject
// `compact` outright from this version on (`bus::topics::reject_cleanup_compact`),
// so no new row can reintroduce the value this statement clears.
const BUS_FIELD_POLICY_SUBJECT_KIND_AND_COMPACT_CLEANUP: &str = r#"
DROP INDEX IF EXISTS idx_bus_field_policies_lookup;
CREATE TABLE bus_field_policies_new (
    instance_id           TEXT NOT NULL,
    org_id                TEXT NOT NULL,
    topic                 TEXT NOT NULL,
    subject_type          TEXT NOT NULL CHECK(subject_type IN ('user','group','addon','any')),
    subject_id            TEXT NOT NULL,
    direction             TEXT NOT NULL CHECK(direction IN ('write','read')),
    fields_json           TEXT NOT NULL,
    required_fields_json  TEXT,
    created_at_ms         INTEGER NOT NULL,
    updated_at_ms         INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id, topic, subject_type, subject_id, direction)
);
INSERT INTO bus_field_policies_new
    SELECT instance_id, org_id, topic, subject_type, subject_id, direction,
           fields_json, required_fields_json, created_at_ms, updated_at_ms
    FROM bus_field_policies;
DROP TABLE bus_field_policies;
ALTER TABLE bus_field_policies_new RENAME TO bus_field_policies;
CREATE INDEX IF NOT EXISTS idx_bus_field_policies_lookup
    ON bus_field_policies(instance_id, org_id, topic, direction);

UPDATE bus_topics SET cleanup_policy = 'delete' WHERE cleanup_policy = 'compact';
"#;

/// Which agents an agent may delegate to.
///
/// `core.agent_spawn` resolved any name at all, so holding the tool meant
/// holding the whole roster: the only bounds were numeric (depth, width, the
/// session run budget). A "team" was therefore a convention in a prompt rather
/// than a contract anything enforced.
///
/// Three states, each meaningful - which is why the column is nullable rather
/// than defaulting to an empty array:
///   * `NULL`      - no roster configured; any agent, i.e. what every existing
///                   agent does today,
///   * `'[]'`      - explicitly may delegate to nobody,
///   * `'["a"]'`   - only the names listed.
///
/// Idempotent - guarded by a column probe.
fn agents_add_delegation_roster(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "agents", "allowed_agents_json")? {
        conn.execute_batch("ALTER TABLE agents ADD COLUMN allowed_agents_json TEXT")?;
    }
    Ok(())
}

// =============================================================================
// v133 - main-database groundwork for the event-tracking subsystem
// =============================================================================
//
// The timeline itself lives in a side database (`<data>/events.db`, own version
// table, outside the Sync Ledger like `flow_executions` and `audit_log`). Three
// things cannot live there, and they arrive together because each is useless
// alone:
//
//   (a) `audit_log.correlation_id` - the deep link from an accountability entry
//       to the point on the timeline that produced it. `request_id` is NOT
//       reusable for this: `code_studio/audit_outbox.rs` already stores an event
//       id there, and `compliance_ai_events` forces a distinct `request_id` per
//       row via `UNIQUE(org_id, request_id)`. `correlation_id` is the orthogonal
//       key tying ONE logical turn across `audit_log`, `compliance_ai_events`
//       and `run_events` - hence the same column name and the same
//       `(correlation_id, <time> DESC)` index shape as
//       `idx_compliance_ai_events_correlation`.
//
//   (b) `events.read` / `events.read_all` - reading one's own runs is an
//       ordinary user capability, reading every run on the node is not. Two
//       permissions rather than one, so the split is expressible without a
//       role-name check at the dispatch layer.
//
//   (c) retention scope `events` - §2.9: retention ships WITH the log, never
//       later. `compliance_retention_policies.scope_kind` carries a hardcoded
//       CHECK list, so widening it means rebuilding the table; and
//       `compliance_data_subject_retention` holds an FK to it, so the rebuild
//       needs `PRAGMA foreign_keys = OFF` OUTSIDE a transaction (SQLite ignores
//       that pragma inside one) - hence `RustSelfManaged`, following v65.
//
// The 30-day default is deliberately far below the >=183 days AI audit is bound
// to: the timeline is a diagnostic tool, the audit trail is a commitment. They
// are separate rows, so seeding one cannot shorten the other.
//
// Fully idempotent: a column probe for (a), `roles_add_permissions` skips
// permissions already present for (b), and (c) short-circuits the rebuild once
// the CHECK carries the new scope while the seed is `INSERT OR IGNORE` on a
// stable id.
fn create_events_tracking_foundation(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let scope_already_widened: bool = conn
        .query_row(
            "SELECT instr(sql, '''events''') > 0 FROM sqlite_master \
             WHERE type = 'table' AND name = 'compliance_retention_policies'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value != 0)
        .unwrap_or(false);

    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;

    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;

        if !column_exists(&tx, "audit_log", "correlation_id")? {
            tx.execute_batch("ALTER TABLE audit_log ADD COLUMN correlation_id TEXT NULL;")?;
        }
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_audit_log_correlation \
                 ON audit_log(correlation_id, timestamp DESC);",
        )?;

        roles_add_permissions(
            &tx,
            &[
                "org_admin",
                "org_operator",
                "org_viewer",
                "dpo",
                "supervisor",
            ],
            &["events.read"],
        )?;
        roles_add_permissions(&tx, &["org_admin"], &["events.read_all"])?;

        // The rebuild preserves every other column definition, constraint,
        // default, index and trigger exactly as v65 left them.
        if !scope_already_widened {
            tx.execute_batch(
                "
                CREATE TABLE compliance_retention_policies_new (
                    retention_policy_id TEXT PRIMARY KEY,
                    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
                    slug TEXT NOT NULL,
                    name_translations TEXT NOT NULL DEFAULT '{}',
                    scope_kind TEXT NOT NULL CHECK(scope_kind IN \
                        ('audit','ai_audit','data_category','document','dsar','breach','general','agent_runs','events')),
                    category_id TEXT NULL REFERENCES compliance_data_categories(category_id) ON DELETE SET NULL,
                    retention_days INTEGER NOT NULL,
                    minimum_days INTEGER NOT NULL DEFAULT 0,
                    action_after_retention TEXT NOT NULL DEFAULT 'delete'
                        CHECK(action_after_retention IN ('delete','anonymize','archive')),
                    is_default INTEGER NOT NULL DEFAULT 0 CHECK(is_default IN (0,1)),
                    is_active INTEGER NOT NULL DEFAULT 1 CHECK(is_active IN (0,1)),
                    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                    CHECK(retention_days >= minimum_days),
                    UNIQUE(org_id, slug),
                    CHECK(json_valid(name_translations))
                );
                INSERT INTO compliance_retention_policies_new
                    SELECT retention_policy_id, org_id, slug, name_translations, scope_kind, \
                           category_id, retention_days, minimum_days, action_after_retention, \
                           is_default, is_active, created_at, updated_at \
                    FROM compliance_retention_policies;
                DROP TABLE compliance_retention_policies;
                ALTER TABLE compliance_retention_policies_new RENAME TO compliance_retention_policies;
                CREATE INDEX IF NOT EXISTS idx_compliance_retention_policies_lookup
                    ON compliance_retention_policies(org_id, scope_kind, category_id, is_active);
                CREATE UNIQUE INDEX IF NOT EXISTS idx_compliance_retention_one_default
                    ON compliance_retention_policies(org_id, scope_kind)
                    WHERE is_default = 1 AND category_id IS NULL AND is_active = 1;
                CREATE TRIGGER IF NOT EXISTS compliance_retention_policies_updated_at
                AFTER UPDATE ON compliance_retention_policies
                FOR EACH ROW
                BEGIN
                    UPDATE compliance_retention_policies
                    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
                    WHERE retention_policy_id = NEW.retention_policy_id;
                END;
                ",
            )?;
        }

        // Backfill every existing org: `ensure_org_defaults` runs at org creation
        // only, so an upgraded fleet would otherwise never see the new scope. The
        // id matches `default_record_id` (bare base id for the default org,
        // '{org}:{base}' otherwise), so a later org re-seed is a no-op.
        tx.execute(
            "INSERT OR IGNORE INTO compliance_retention_policies \
                (retention_policy_id, org_id, slug, name_translations, scope_kind, category_id, \
                 retention_days, minimum_days, action_after_retention, is_default, is_active) \
             SELECT CASE WHEN org_id = ?1 THEN ?2 ELSE printf('%s:%s', org_id, ?2) END, \
                    org_id, 'events_default', ?3, 'events', NULL, ?4, 0, 'delete', 1, 1 \
             FROM organizations WHERE status <> 'deleted'",
            rusqlite::params![
                crate::services::org::DEFAULT_ORG_ID,
                crate::compliance::EVENTS_RETENTION_POLICY_BASE_ID,
                crate::compliance::EVENTS_RETENTION_NAME_TRANSLATIONS,
                crate::compliance::EVENTS_RETENTION_DAYS,
            ],
        )?;

        let fk_violations = foreign_key_check(&tx)?;
        if !fk_violations.is_empty() {
            anyhow::bail!(
                "create_events_tracking_foundation: foreign_key_check found {} violation(s): {}",
                fk_violations.len(),
                fk_violations.join("; ")
            );
        }

        tx.execute(
            "INSERT OR IGNORE INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();

    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result
}

// =============================================================================
// v134 - repair `addon_graph_collections.file_path` after a data-directory move
// =============================================================================
//
// `GraphManager` now treats the stored `file_path` as the SOURCE OF TRUTH for an
// existing collection; it used to re-derive the path from the collection key on
// every open. The live "Ustawienia -> Magazyn danych" migration
// (`services/storage_admin.rs::run_live_migration`) moved the files and rewrote
// `addon_vector_namespaces.file_path`, but left the graph registry pointing at
// the OLD prefix. That was harmless while the path was re-derived; with the row
// as the source of truth it is silent data loss - such an installation opens a
// BRAND-NEW empty graph at the stale location, and `delete_collection` would
// then delete those empty files and drop the row, orphaning the real data for
// good. `run_live_migration` rewrites both tables now; this repairs the
// installations that already moved under the old code.
//
// WHAT THE CURRENT ORGANIZATIONS DIRECTORY IS, AT MIGRATION TIME.
// `paths::orgs_dir()` cannot be asked here and would answer wrongly: `main.rs`
// calls `load_path_overrides(|_| None)` BEFORE `db::init` and only re-loads the
// live `*_dir` keys from the database AFTER it returns, so while migrations run
// the process-wide override table still reads "default" no matter what the
// operator configured - a repair driven by it would rewrite CORRECT rows into
// wrong ones. The value is nonetheless knowable, from the same persistent source
// `load_path_overrides` consults a moment later: the `addons_data_dir` row of
// THIS connection's `settings` table, which `run_live_migration` writes with
// `set_setting` in the step that moves the files. `current_orgs_dir` therefore
// reproduces `paths::category_dir(AddonData)` - override, else default - which
// is the accessor's entire definition, not a fallback chain.
//
// WHICH ROWS ARE REWRITTEN. Exactly those whose stored path ends with the tail
// `GraphManager::file_path_for` derives from the row's own primary key
// (`<org_id>/addons/<addon_id>/graph/<collection>.cozo`) and does not already
// sit under the current root. For such a row, prefix replacement (what
// `run_live_migration` does to the vector table) and re-deriving from the key
// produce the same string, because a category move preserves every path
// component below the category root - but re-deriving does not need the old
// root, which no longer exists anywhere by the time this runs. A row that does
// NOT end with that tail was created through `GraphManager::ensure_collection_at`
// with an explicit directory and legitimately lives outside the organizations
// tree; it is left untouched.
//
// `updated_at` is deliberately not bumped: it records graph activity, and this
// migration corrects bookkeeping without the collection having changed.
//
// Idempotent: a second run finds every repairable row already equal to its
// expected path and issues no UPDATE at all.
fn repair_graph_collection_paths(conn: &Connection) -> Result<()> {
    let orgs_root = current_orgs_dir(conn)?;

    let rows: Vec<(String, String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT org_id, addon_id, collection, file_path FROM addon_graph_collections",
        )?;
        let mut collected = Vec::new();
        let mut cursor = stmt.query([])?;
        while let Some(row) = cursor.next()? {
            collected.push((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
        }
        collected
    };

    let mut repaired = 0usize;
    for (org_id, addon_id, collection, file_path) in rows {
        let tail = std::path::PathBuf::from(&org_id)
            .join("addons")
            .join(&addon_id)
            .join("graph")
            .join(format!("{collection}.cozo"));
        let tail = format!("{}{}", std::path::MAIN_SEPARATOR, tail.to_string_lossy());
        if !file_path.ends_with(&tail) {
            continue;
        }
        let expected = orgs_root
            .join(&org_id)
            .join("addons")
            .join(&addon_id)
            .join("graph")
            .join(format!("{collection}.cozo"))
            .to_string_lossy()
            .to_string();
        if expected == file_path {
            continue;
        }
        conn.execute(
            "UPDATE addon_graph_collections SET file_path = ?4 \
             WHERE org_id = ?1 AND addon_id = ?2 AND collection = ?3",
            rusqlite::params![org_id, addon_id, collection, expected],
        )?;
        repaired += 1;
    }

    if repaired > 0 {
        info!(
            "v134: rewrote {} stale graph collection path(s) under {}",
            repaired,
            orgs_root.display()
        );
    }
    Ok(())
}

/// The organizations directory as the runtime resolves it, read from the
/// database rather than from `paths` - the process-wide override table is not
/// populated yet while migrations run (see the v134 header). Mirrors
/// `paths::category_dir(StorageCategory::AddonData)`: the operator override when
/// one is set to a non-blank value, otherwise the category default.
fn current_orgs_dir(conn: &Connection) -> Result<std::path::PathBuf> {
    use rusqlite::OptionalExtension;

    let category = crate::paths::StorageCategory::AddonData;
    let configured: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            rusqlite::params![category.setting_key()],
            |row| row.get(0),
        )
        .optional()?;
    // `paths::override_path` reads a blank setting as "no override".
    match configured.filter(|value| !value.trim().is_empty()) {
        Some(dir) => Ok(std::path::PathBuf::from(dir)),
        None => Ok(category.default_dir()),
    }
}

// =============================================================================
// v135 - provenance columns on `flow_executions` and `agent_runs`
// =============================================================================
//
// Stage 1 of the event-tracking plan (`docs/DOKONCZENIE_RAG_I_ZDARZENIA.md`
// §2.5, acceptance row §2.11) requires `flow_executions` to answer "from where
// and who" without a new table, and the same question is asked of an agent run,
// so both tables get the same five columns and the same index shapes.
//
// All five are NULLABLE with no default, and existing rows are NOT backfilled.
// An `ALTER TABLE ... ADD COLUMN ... NOT NULL` needs a default, and any default
// here would stamp a provenance the node never observed - spec invariant 6
// ("origin and actor* NEVER come from anywhere but the entry point"). A NULL
// origin on a historical run is the honest statement "this predates the stamp";
// a guessed one is fabrication that no later query can distinguish from a real
// observation. New rows always carry non-NULL `origin` and `actor_kind`:
// `NewAgentRun` and `NewFlowExecution` type both as `&str`, not `Option`, and
// the writers (`AgentRunManager::spawn`, `create_execution_record`) fill them
// from the principal / `ExecutionContext`. So the NULLs mark exactly the
// pre-migration population. `actor_id`, `actor_user_id` and `correlation_id`
// stay legitimately NULLABLE on new rows too - a system run has no actor id and
// a service API key has no user behind it.
//
// Index shapes follow the log they will be joined against:
//   * `(origin, <time> DESC)` and `(actor_id, <time> DESC)` mirror
//     `ix_run_events_origin` / `ix_run_events_actor` in §2.3 - both browse
//     queries filter on one value and order by time, so the time column belongs
//     in the index. `actor_kind` is deliberately NOT the leading column: it has
//     a handful of distinct values and would only cost a level of B-tree.
//   * `(correlation_id, <time> DESC)` matches `idx_audit_log_correlation` from
//     v133 and `idx_compliance_ai_events_correlation`, so the audit deep link
//     reads the same shape from every table it merges.
//
// The columns are NOT folded into `INITIAL_SCHEMA` / `AGENTS_REGISTRY`. v133 set
// the precedent both ways and the distinguishing factor is cost: it inlined the
// widened `scope_kind` CHECK because reaching it otherwise means a full table
// rebuild, and left `audit_log.correlation_id` as a plain migration because
// `ADD COLUMN` is O(1) metadata. These five are the second kind. For
// `flow_executions` inlining would additionally be WRONG: migration v2
// (`FLOW_EXECUTIONS_ALLOW_COMPLETED`) rebuilds that table from a fixed column
// list and runs on a fresh install too, so anything added to `INITIAL_SCHEMA`
// would be dropped again three migrations later.
//
// Idempotent - every column is guarded by a probe and every index by
// `IF NOT EXISTS`.
const RUN_PROVENANCE_COLUMNS: [&str; 5] = [
    "origin",
    "actor_kind",
    "actor_id",
    "actor_user_id",
    "correlation_id",
];

fn add_run_provenance_columns(conn: &Connection) -> Result<()> {
    for table in ["flow_executions", "agent_runs"] {
        for column in RUN_PROVENANCE_COLUMNS {
            if !column_exists(conn, table, column)? {
                conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT;"))?;
            }
        }
    }

    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_flow_executions_origin
             ON flow_executions(origin, started_at DESC);
         CREATE INDEX IF NOT EXISTS idx_flow_executions_actor
             ON flow_executions(actor_id, started_at DESC);
         CREATE INDEX IF NOT EXISTS idx_flow_executions_correlation
             ON flow_executions(correlation_id, started_at DESC);
         CREATE INDEX IF NOT EXISTS idx_agent_runs_origin
             ON agent_runs(origin, created_at DESC);
         CREATE INDEX IF NOT EXISTS idx_agent_runs_actor
             ON agent_runs(actor_id, created_at DESC);
         CREATE INDEX IF NOT EXISTS idx_agent_runs_correlation
             ON agent_runs(correlation_id, created_at DESC);",
    )?;
    Ok(())
}

/// Domain-specific metadata about what a flow run analyzed - exam type,
/// patient pseudonym, and whatever else CMC SILESIA needs, none of it fixed
/// yet. The column is deliberately schema-less JSON rather than dedicated
/// columns so the medical team can settle the field set without a follow-up
/// migration; written at finalization from the run's `result_metadata`
/// envelope variable (`flow_engine::executor::RESULT_METADATA_VARIABLE`),
/// never at insert time, since the value only exists once the flow produced
/// it. No expression index yet: which field will actually be filtered on is
/// still undecided (Z6 soft blocker) - indexing now would guess at a query
/// shape and index the wrong thing. Idempotent - guarded by a column probe,
/// same pattern as `add_run_provenance_columns`.
fn add_flow_executions_result_metadata_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "flow_executions", "result_metadata_json")? {
        conn.execute_batch("ALTER TABLE flow_executions ADD COLUMN result_metadata_json TEXT;")?;
    }
    Ok(())
}

/// Persists the node environment (`dev`/`test`/`prod`) declared by a peer at
/// mesh-pairing handshake time (Z12). Every row that predates this column (or
/// was written before a peer ever declared one) is backfilled to `prod` - the
/// only reachable default for an upgrade, matching the Prod-default already
/// applied to the per-operation admission fence (`SyncOperationBody::environment`'s
/// `#[serde(default)]`, ROADMAP Z12 P1-2). NULL is otherwise fail-closed
/// everywhere (`get_trusted_node_environment`, the outbox filter, the catalog
/// builder, the baseline/config-bundle donor checks) - this backfill exists so
/// an already-trusted pre-v140 peer does not silently lose sync/catalog access
/// the moment it upgrades. Idempotent - guarded by a column probe, same
/// pattern as `add_flow_executions_result_metadata_column`; the backfill's
/// `WHERE environment IS NULL` is naturally a no-op on a second run.
fn add_trusted_nodes_environment_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "trusted_nodes", "environment")? {
        conn.execute_batch("ALTER TABLE trusted_nodes ADD COLUMN environment TEXT;")?;
    }
    conn.execute_batch("UPDATE trusted_nodes SET environment = 'prod' WHERE environment IS NULL;")?;
    Ok(())
}

/// Completes the accounting of an agent run: the model it spent tokens on and
/// the prompt/completion split next to the `total_tokens` column that was there
/// from the start. A run settled with a total alone cannot be billed, compared
/// across models, or copied into a Code Studio turn - which is why those three
/// columns stayed empty downstream. Idempotent - guarded by column probes.
fn agent_runs_add_token_accounting_columns(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "agent_runs", "prompt_tokens")? {
        conn.execute_batch(
            "ALTER TABLE agent_runs ADD COLUMN prompt_tokens INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !column_exists(conn, "agent_runs", "completion_tokens")? {
        conn.execute_batch(
            "ALTER TABLE agent_runs ADD COLUMN completion_tokens INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !column_exists(conn, "agent_runs", "model")? {
        conn.execute_batch("ALTER TABLE agent_runs ADD COLUMN model TEXT;")?;
    }
    Ok(())
}

// Code Studio - registry of workspaces (org scope, synchronized) plus, at the
// time of this migration, the node-local secret vault. The split is
// deliberate: `code_workspaces` and its satellites describe WHAT exists and
// who may touch it, and travel through the Sync Ledger; the vault holds key
// material encrypted with the per-node SettingsCipher key and must never be
// added to `sync/core_registry.rs`. Migration 138 takes the vault and the saga
// state out of this database altogether (see `code_studio::db`).
const CODE_STUDIO_REGISTRY: &str = r#"
CREATE TABLE IF NOT EXISTS code_workspaces (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    node_id TEXT NOT NULL,
    exec_mode TEXT NOT NULL DEFAULT 'trusted_native'
        CHECK(exec_mode IN ('container','trusted_native')),
    container_image TEXT,
    egress_enforcement TEXT NOT NULL
        CHECK(egress_enforcement IN ('namespace','firewall','unrestricted')),
    repo_kind TEXT NOT NULL CHECK(repo_kind IN ('empty','git')),
    repo_url TEXT,
    repo_auth_kind TEXT CHECK(repo_auth_kind IN ('none','token','ssh_key')),
    secret_ref TEXT,
    ssh_host_fingerprint TEXT,
    default_branch TEXT,
    target_branch TEXT,
    autonomy_ceiling TEXT NOT NULL DEFAULT 'normal'
        CHECK(autonomy_ceiling IN ('plan','normal','auto_edit','autonomous')),
    egress_policy TEXT NOT NULL DEFAULT 'org_approved'
        CHECK(egress_policy IN ('local_only','org_approved','any')),
    index_enabled INTEGER NOT NULL DEFAULT 0,
    quota_disk_bytes INTEGER,
    quota_sessions INTEGER,
    status TEXT NOT NULL
        CHECK(status IN ('provisioning','active','error','archived','deleted')),
    status_detail TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(org_id, owner_user_id, slug)
);
CREATE INDEX IF NOT EXISTS idx_code_workspaces_org ON code_workspaces(org_id, status);
CREATE INDEX IF NOT EXISTS idx_code_workspaces_node ON code_workspaces(node_id, status);

CREATE TABLE IF NOT EXISTS code_workspace_members (
    workspace_id TEXT NOT NULL REFERENCES code_workspaces(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('owner','editor','viewer')),
    added_by TEXT NOT NULL,
    added_at TEXT NOT NULL,
    PRIMARY KEY (workspace_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_code_workspace_members_user ON code_workspace_members(user_id);

CREATE TABLE IF NOT EXISTS code_workspace_project_links (
    workspace_id TEXT NOT NULL REFERENCES code_workspaces(id) ON DELETE CASCADE,
    project_id TEXT NOT NULL,
    linked_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (workspace_id, project_id)
);

CREATE TABLE IF NOT EXISTS code_workspace_creator_grants (
    org_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    granted_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (org_id, user_id)
);

CREATE TABLE IF NOT EXISTS code_workspace_allowlist (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace_id TEXT NOT NULL REFERENCES code_workspaces(id) ON DELETE CASCADE,
    capability TEXT NOT NULL,
    pattern TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(workspace_id, capability, pattern)
);

CREATE TABLE IF NOT EXISTS code_workspace_saga_steps (
    workspace_id TEXT NOT NULL,
    step TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','done','failed','compensated')),
    detail TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (workspace_id, step)
);

CREATE TABLE IF NOT EXISTS code_workspace_secrets (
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
CREATE INDEX IF NOT EXISTS idx_code_workspace_secrets_ws
    ON code_workspace_secrets(workspace_id);

CREATE TABLE IF NOT EXISTS code_agent_credentials (
    org_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    engine_id TEXT NOT NULL,
    material_enc BLOB NOT NULL,
    provider_base_url TEXT NOT NULL,
    fingerprint TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    rotated_at TEXT,
    last_used_at TEXT,
    PRIMARY KEY (org_id, node_id, engine_id)
);

CREATE TABLE IF NOT EXISTS session_assertion_jti (
    jti TEXT PRIMARY KEY,
    expires_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_assertion_jti_exp ON session_assertion_jti(expires_at);
"#;

/// Reading the workspace catalog is available to every role that can see the
/// dashboard; administering someone else's workspace is not. Creating one needs
/// a per-user grant on top (`code_workspace_creator_grants`), the same shape
/// Project Studio uses, because a workspace consumes disk and can execute code.
fn roles_add_code_studio_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &[
            "org_admin",
            "org_operator",
            "org_viewer",
            "dpo",
            "supervisor",
        ],
        &["code_studio.read"],
    )?;
    roles_add_permissions(conn, &["org_admin"], &["code_studio.admin"])
}

const SERVICE_USAGE_SNAPSHOT: &str = r#"
ALTER TABLE services ADD COLUMN usage_json TEXT;
ALTER TABLE services ADD COLUMN usage_updated_at TEXT;
"#;

const CONVERSATION_MESSAGES_REASONING_CONTENT: &str = r#"
ALTER TABLE conversation_messages ADD COLUMN reasoning_content TEXT;
"#;

/// v124 - a benchmark target may now be measured IN-PROCESS (`api_type='local'`),
/// which is the only way to reach a backend without a dialable chat endpoint:
/// embedded llama.cpp / MLX, a QUIC sidecar, a coding-agent bridge. SQLite cannot
/// alter a CHECK constraint, so the table is rebuilt. `kind` keeps its two values
/// - it records WHERE the target came from (picked from the service list vs typed
/// by hand), while `api_type` says how we talk to it.
fn benchmark_targets_allow_local_api_type(
    conn: &Connection,
    version: i64,
    name: &str,
) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            r#"
CREATE TABLE benchmark_targets_local_new (
    id            TEXT PRIMARY KEY,
    benchmark_id  TEXT NOT NULL REFERENCES benchmarks(id) ON DELETE CASCADE,
    kind          TEXT NOT NULL CHECK (kind IN ('service','external')),
    service_ref   TEXT,
    api_type      TEXT NOT NULL DEFAULT 'openai'
                  CHECK (api_type IN ('openai','anthropic','local')),
    host          TEXT NOT NULL,
    port          INTEGER NOT NULL DEFAULT 0,
    api_key_enc   TEXT,
    model         TEXT NOT NULL,
    label         TEXT NOT NULL
);
INSERT INTO benchmark_targets_local_new SELECT
    id, benchmark_id, kind, service_ref, api_type, host, port, api_key_enc, model, label
FROM benchmark_targets;
DROP TABLE benchmark_targets;
ALTER TABLE benchmark_targets_local_new RENAME TO benchmark_targets;
CREATE INDEX idx_benchmark_targets_benchmark ON benchmark_targets(benchmark_id);
"#,
        )?;
        let violations = foreign_key_check(&tx)?;
        if !violations.is_empty() {
            anyhow::bail!(
                "benchmark_targets_local_api_type: {}",
                violations.join("; ")
            );
        }
        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result
}

fn managed_cli_service_tags(conn: &Connection, version: i64, name: &str) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
        r#"
CREATE TABLE services_coding_agent_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    engine_id TEXT NOT NULL,
    category TEXT NOT NULL,
    display_name TEXT NOT NULL,
    deploy_method TEXT NOT NULL CHECK(deploy_method IN ('docker','native_embedded','native_binary','native_python_bundle','native_managed_cli','external')),
    transport TEXT NOT NULL CHECK(transport IN ('embedded','http_direct','sidecar_quic','external_http','agent_rpc')),
    status TEXT NOT NULL CHECK(status IN ('deploying','starting','running','degraded','failed','stopped','interrupted')) DEFAULT 'starting',
    pinned INTEGER NOT NULL DEFAULT 0,
    paused INTEGER NOT NULL DEFAULT 0,
    runtime_pid INTEGER,
    runtime_port INTEGER,
    sidecar_quic_port INTEGER,
    endpoint_url TEXT,
    config_json TEXT NOT NULL DEFAULT '{}',
    active_deploy_id TEXT NOT NULL DEFAULT '',
    last_deploy_id TEXT NOT NULL DEFAULT '',
    deployment_progress_pct INTEGER NOT NULL DEFAULT 0,
    deployed_source_hash TEXT NOT NULL DEFAULT '',
    health_last_ok TIMESTAMP,
    health_last_err TEXT,
    progress_message TEXT,
    restart_count INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO services_coding_agent_new SELECT
    id, engine_id, category, display_name, deploy_method, transport, status,
    pinned, paused, runtime_pid, runtime_port, sidecar_quic_port, endpoint_url,
    config_json, active_deploy_id, last_deploy_id, deployment_progress_pct, deployed_source_hash,
    health_last_ok, health_last_err, progress_message, restart_count, created_at, updated_at
FROM services;
DROP TABLE services;
ALTER TABLE services_coding_agent_new RENAME TO services;
CREATE INDEX idx_services_status ON services(status);
CREATE INDEX idx_services_engine ON services(engine_id);
CREATE INDEX idx_services_category ON services(category);
CREATE INDEX idx_services_active_deploy ON services(active_deploy_id);
"#,
        )?;
        let violations = foreign_key_check(&tx)?;
        if !violations.is_empty() {
            anyhow::bail!("managed_cli_service_tags: {}", violations.join("; "));
        }
        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result
}

// v112 - the built-in Notes screen was removed in favor of the notes addon
// (which keeps its data in its own addon SQLite). The platform `notes` table
// and its indexes are dead storage, so drop them.
const DROP_NOTES_TABLE: &str = r#"
DROP INDEX IF EXISTS idx_notes_user;
DROP INDEX IF EXISTS idx_notes_user_updated;
DROP TABLE IF EXISTS notes;
"#;

/// v111 - vision model registry for the configurable camera-CV pipeline.
/// Rows describe dynamic ONNX models (trained in ML Studio or imported) that
/// the generic `onnx-cv` embedded engine serves without recompiling. Bundled
/// fixed engines (rfdetr-adr / nalepka-stan / plate-ocr / onnx-ocr / apple-ocr)
/// are NOT seeded here - they keep resolving through their fixed engine ids.
/// The CHECK admits op='embed' so a future op does not need a schema change,
/// but registration rejects it until `CameraCvOp` grows an Embed variant.
/// Idempotent (IF NOT EXISTS).
fn create_vision_models(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS vision_models (
            model_name TEXT PRIMARY KEY,
            op TEXT NOT NULL CHECK(op IN ('detect','classify','ocr','embed')),
            file_name TEXT NOT NULL,
            sha256 TEXT NOT NULL,
            classes_json TEXT NOT NULL DEFAULT '[]',
            preprocess_json TEXT NOT NULL DEFAULT '{}',
            output_contract TEXT NOT NULL CHECK(output_contract IN ('rfdetr','softmax')),
            source TEXT NOT NULL CHECK(source IN ('bundled','trained','imported')),
            default_threshold REAL,
            org_id TEXT NOT NULL DEFAULT 'org-default',
            project_id TEXT,
            source_model_id TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
    )?;
    Ok(())
}

/// v110 - org scoping for camera CV pipelines. Adds `org_id` (defaulting
/// existing rows to the single default org, same convention as other
/// org-scoped tables) and replaces the global "one default pipeline" unique
/// index with a per-org one, so every org resolves its own `is_default=1`
/// row. Idempotent (column probe + IF NOT EXISTS).
fn camera_cv_pipelines_add_org_scope(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "camera_cv_pipelines", "org_id")? {
        conn.execute_batch(
            "ALTER TABLE camera_cv_pipelines \
             ADD COLUMN org_id TEXT NOT NULL DEFAULT 'org-default';",
        )?;
    }
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_camera_cv_pipelines_default;
        CREATE UNIQUE INDEX IF NOT EXISTS idx_camera_cv_pipelines_default_org
            ON camera_cv_pipelines(org_id) WHERE is_default = 1;",
    )?;
    Ok(())
}

/// v109 - configurable camera CV pipelines. `camera_cv_pipelines` stores the
/// stage graph as JSON (validated by `cv_pipeline::validate` on save);
/// `is_default=1` marks the seed-owned fallback used by cameras without an
/// explicit assignment. `cameras.cv_pipeline_id` is the per-camera pointer
/// (NULL = default pipeline). Idempotent (IF NOT EXISTS + column probe).
fn create_camera_cv_pipelines(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS camera_cv_pipelines (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            pipeline_json TEXT NOT NULL,
            is_default INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_camera_cv_pipelines_default
            ON camera_cv_pipelines(is_default) WHERE is_default = 1;",
    )?;
    if !column_exists(conn, "cameras", "cv_pipeline_id")? {
        conn.execute_batch("ALTER TABLE cameras ADD COLUMN cv_pipeline_id TEXT NULL;")?;
    }
    Ok(())
}

// v108 - RBAC dla Benchmark Studio. Admin/DPO dostają odczyt i zapis (edycja
// definicji, start i anulowanie runów), operator oraz viewer tylko odczyt.
// Idempotentne przez `roles_add_permissions` (wzorzec jak `model_metrics_add_permissions`).
fn benchmark_add_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &["org_admin", "dpo"],
        &["benchmark.read", "benchmark.write"],
    )?;
    roles_add_permissions(conn, &["org_operator", "org_viewer"], &["benchmark.read"])?;
    Ok(())
}

// v105 - backfill `tokens.*` grants. v87 (`token_metrics_add_permissions`) was added
// after some databases had already migrated past version 87, so it never ran there and
// admins ended up without `tokens.read` (PolicyDenied on the token usage screen). Re-run
// the same grants at a fresh version; `roles_add_permissions` is idempotent, so fresh
// installs (which already got v87) are a no-op.
fn ensure_token_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &["org_admin", "dpo"],
        &["tokens.read", "tokens.write"],
    )?;
    roles_add_permissions(conn, &["org_operator", "org_viewer"], &["tokens.read"])?;
    Ok(())
}

// v106 - dodaje vendor 'mjpeg' (kamery MJPEG po HTTP, multipart/x-mixed-replace)
// do CHECK-a `cameras.vendor`. SQLite nie umie zmienić CHECK-a w miejscu, więc
// tabela jest przebudowywana. W odróżnieniu od wcześniejszych rebuildów
// (v48/v80 z zaszytym schematem) schemat bierzemy DYNAMICZNIE z sqlite_master -
// po v80 kolejne migracje dokładały kolumny (analysis_*, depth_*) przez ALTER
// TABLE, więc zaszyta lista kolumn groziłaby ich utratą. Podmieniamy wyłącznie
// listę vendorów w CHECK-u, kopiujemy wiersze 1:1 (`INSERT ... SELECT *` -
// identyczna kolejność kolumn po rebuildzie z tego samego SQL) i odtwarzamy
// indeksy. Idempotentna: gdy CHECK zawiera już 'mjpeg', nic nie robi. Żadna
// tabela nie ma FK na `cameras`, więc rebuild w transakcji runnera jest
// bezpieczny bez żonglowania `PRAGMA foreign_keys`.
fn cameras_vendor_check_add_mjpeg(conn: &Connection) -> Result<()> {
    let sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'cameras'",
        [],
        |row| row.get(0),
    )?;
    if sql.contains("'mjpeg'") {
        return Ok(());
    }
    let old_list = "'fake_file', 'rtsp', 'onvif', 'local_camera', 'v4l2', 'webrtc'";
    let new_list = "'fake_file', 'rtsp', 'onvif', 'local_camera', 'v4l2', 'webrtc', 'mjpeg'";
    let patched = sql.replace(old_list, new_list);
    if patched == sql {
        anyhow::bail!(
            "cameras_vendor_check_add_mjpeg: nie znaleziono oczekiwanej listy vendorów w CHECK - \
             schemat tabeli cameras odbiega od v80"
        );
    }
    // Pierwsze wystąpienie 'cameras' w SQL to nazwa tabeli (goła lub w
    // cudzysłowie) - podmiana na 'cameras_new' daje poprawny CREATE w obu
    // wariantach zapisu.
    let create_new = patched.replacen("cameras", "cameras_new", 1);

    conn.execute_batch("DROP TABLE IF EXISTS cameras_new;")?;
    conn.execute_batch(&create_new)?;
    conn.execute_batch(
        r#"
INSERT INTO cameras_new SELECT * FROM cameras;
DROP TABLE cameras;
ALTER TABLE cameras_new RENAME TO cameras;

CREATE UNIQUE INDEX idx_cameras_camera_id_active ON cameras(camera_id) WHERE removed_at IS NULL;
CREATE INDEX idx_cameras_owner ON cameras(owner_addon_id, removed_at);
CREATE INDEX idx_cameras_status ON cameras(status, removed_at);
CREATE INDEX idx_cameras_org_id ON cameras(org_id);
"#,
    )?;
    Ok(())
}

// v104 - RBAC dla metryk modeli. Admin/DPO dostają odczyt i zapis cennika,
// operator oraz viewer tylko odczyt. Idempotentne przez `roles_add_permissions`
// (wzorzec jak `token_metrics_add_permissions`).
fn model_metrics_add_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &["org_admin", "dpo"],
        &["metrics.read", "metrics.write"],
    )?;
    roles_add_permissions(conn, &["org_operator", "org_viewer"], &["metrics.read"])?;
    Ok(())
}

// v102 - mesh-wide hourly rollup of model performance and usage metrics. Like
// `token_usage_daily` it is single-writer-per-row (the owning node accumulates
// only its own `id` rows; a mesh-wide figure is the SUM across all node rows) yet
// replicates so any node can render fleet metrics. `id` is a deterministic hash of
// all dimensions + node_id so the same logical bucket minted on different nodes
// never collides. Latency/throughput distributions are captured as fixed-edge
// histograms with a per-histogram `sample_count` so a bucket sum of 0 (no samples)
// is distinguishable from a genuine measured 0. `histogram_version` lets a future
// edge change re-key rows instead of silently mixing incompatible bucketings.
const MODEL_METRICS_ROLLUP_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS model_metrics_rollup (
    id                     TEXT PRIMARY KEY,
    node_id                TEXT NOT NULL,
    org_id                 TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    user_id                TEXT NOT NULL,
    model_id               TEXT NOT NULL,
    service_key            TEXT NOT NULL,
    backend                TEXT NOT NULL,
    modality               TEXT NOT NULL,
    hour_bucket            TEXT NOT NULL,
    -- Provider account the usage was spent on, '' for gateway traffic that
    -- carries no account (see `provider_accounts`). Part of the hashed id.
    account_id             TEXT NOT NULL DEFAULT '',
    histogram_version      INTEGER NOT NULL DEFAULT 1,
    request_count          INTEGER NOT NULL DEFAULT 0,
    success_count          INTEGER NOT NULL DEFAULT 0,
    error_count            INTEGER NOT NULL DEFAULT 0,
    prompt_tokens          INTEGER NOT NULL DEFAULT 0,
    completion_tokens      INTEGER NOT NULL DEFAULT 0,
    total_tokens           INTEGER NOT NULL DEFAULT 0,
    embedding_tokens       INTEGER NOT NULL DEFAULT 0,
    audio_ms               INTEGER NOT NULL DEFAULT 0,
    images                 INTEGER NOT NULL DEFAULT 0,
    prefill_secs_sum       REAL NOT NULL DEFAULT 0,
    decode_secs_sum        REAL NOT NULL DEFAULT 0,
    e2e_latency_ms_sum     INTEGER NOT NULL DEFAULT 0,
    queue_ms_sum           INTEGER NOT NULL DEFAULT 0,
    ttft_b0                INTEGER NOT NULL DEFAULT 0,
    ttft_b1                INTEGER NOT NULL DEFAULT 0,
    ttft_b2                INTEGER NOT NULL DEFAULT 0,
    ttft_b3                INTEGER NOT NULL DEFAULT 0,
    ttft_b4                INTEGER NOT NULL DEFAULT 0,
    ttft_b5                INTEGER NOT NULL DEFAULT 0,
    ttft_b6                INTEGER NOT NULL DEFAULT 0,
    ttft_b7                INTEGER NOT NULL DEFAULT 0,
    ttft_b8                INTEGER NOT NULL DEFAULT 0,
    ttft_b9                INTEGER NOT NULL DEFAULT 0,
    ttft_sample_count      INTEGER NOT NULL DEFAULT 0,
    decode_tps_b0          INTEGER NOT NULL DEFAULT 0,
    decode_tps_b1          INTEGER NOT NULL DEFAULT 0,
    decode_tps_b2          INTEGER NOT NULL DEFAULT 0,
    decode_tps_b3          INTEGER NOT NULL DEFAULT 0,
    decode_tps_b4          INTEGER NOT NULL DEFAULT 0,
    decode_tps_b5          INTEGER NOT NULL DEFAULT 0,
    decode_tps_b6          INTEGER NOT NULL DEFAULT 0,
    decode_tps_b7          INTEGER NOT NULL DEFAULT 0,
    decode_tps_sample_count INTEGER NOT NULL DEFAULT 0,
    e2e_b0                 INTEGER NOT NULL DEFAULT 0,
    e2e_b1                 INTEGER NOT NULL DEFAULT 0,
    e2e_b2                 INTEGER NOT NULL DEFAULT 0,
    e2e_b3                 INTEGER NOT NULL DEFAULT 0,
    e2e_b4                 INTEGER NOT NULL DEFAULT 0,
    e2e_b5                 INTEGER NOT NULL DEFAULT 0,
    e2e_b6                 INTEGER NOT NULL DEFAULT 0,
    e2e_b7                 INTEGER NOT NULL DEFAULT 0,
    e2e_b8                 INTEGER NOT NULL DEFAULT 0,
    e2e_b9                 INTEGER NOT NULL DEFAULT 0,
    e2e_sample_count       INTEGER NOT NULL DEFAULT 0,
    updated_at             TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_model_metrics_model ON model_metrics_rollup(org_id, model_id, hour_bucket);
CREATE INDEX IF NOT EXISTS idx_model_metrics_user ON model_metrics_rollup(org_id, user_id, hour_bucket);
CREATE INDEX IF NOT EXISTS idx_model_metrics_node ON model_metrics_rollup(node_id);
CREATE INDEX IF NOT EXISTS idx_model_metrics_account ON model_metrics_rollup(org_id, account_id, hour_bucket);
CREATE INDEX IF NOT EXISTS idx_model_metrics_updated ON model_metrics_rollup(updated_at);
"#;

// v103 - per-model pricing, admin edited and LWW replicated (like `token_quota`).
// The primary key is a deterministic synthetic `id` (hash of org_id+model_id) so
// the same logical row minted on different nodes never collides and, crucially,
// two organizations pricing the same `model_id` stay isolated. `updated_at` is the
// node-local watermark and is NOT synced; the HLC on the sync operation drives
// last-writer-wins, so a stale concurrent edit never clobbers a newer one.
const MODEL_PRICING_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS model_pricing (
    id                 TEXT PRIMARY KEY,
    org_id             TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    model_id           TEXT NOT NULL,
    prompt_per_1k      REAL NOT NULL DEFAULT 0,
    completion_per_1k  REAL NOT NULL DEFAULT 0,
    audio_per_min      REAL NOT NULL DEFAULT 0,
    image_each         REAL NOT NULL DEFAULT 0,
    updated_at         TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(org_id, model_id)
);
CREATE INDEX IF NOT EXISTS idx_model_pricing_org ON model_pricing(org_id);
"#;

// v107 - Benchmark Studio: user-defined API benchmarks (llama-bench-style) for
// mesh services and external LLM APIs. `benchmark_results.target_id` has NO FK
// on purpose: targets may be edited/replaced between runs while historical
// results must stay intact, hence the `target_label` snapshot on each row.
// External API keys land in `api_key_enc` encrypted with the settings cipher.
const BENCHMARK_STUDIO_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS benchmarks (
    id           TEXT PRIMARY KEY,
    org_id       TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    config_json  TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_benchmarks_org ON benchmarks(org_id);

CREATE TABLE IF NOT EXISTS benchmark_targets (
    id            TEXT PRIMARY KEY,
    benchmark_id  TEXT NOT NULL REFERENCES benchmarks(id) ON DELETE CASCADE,
    kind          TEXT NOT NULL CHECK (kind IN ('service','external')),
    service_ref   TEXT,
    api_type      TEXT NOT NULL DEFAULT 'openai' CHECK (api_type IN ('openai','anthropic')),
    host          TEXT NOT NULL,
    port          INTEGER NOT NULL DEFAULT 0,
    api_key_enc   TEXT,
    model         TEXT NOT NULL,
    label         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_benchmark_targets_benchmark ON benchmark_targets(benchmark_id);

CREATE TABLE IF NOT EXISTS benchmark_runs (
    id                TEXT PRIMARY KEY,
    benchmark_id      TEXT NOT NULL REFERENCES benchmarks(id) ON DELETE CASCADE,
    started_at        TEXT NOT NULL DEFAULT (datetime('now')),
    finished_at       TEXT,
    status            TEXT NOT NULL DEFAULT 'running'
                      CHECK (status IN ('running','success','failed','cancelled')),
    error             TEXT,
    engine_meta_json  TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_benchmark_runs_benchmark ON benchmark_runs(benchmark_id, started_at DESC);

CREATE TABLE IF NOT EXISTS benchmark_results (
    id                TEXT PRIMARY KEY,
    run_id            TEXT NOT NULL REFERENCES benchmark_runs(id) ON DELETE CASCADE,
    target_id         TEXT NOT NULL,
    target_label      TEXT NOT NULL,
    scenario          TEXT NOT NULL CHECK (scenario IN ('latency','throughput','context','sustained')),
    variant_json      TEXT NOT NULL DEFAULT '{}',
    ttft_ms_mean      REAL,
    ttft_ms_sigma     REAL,
    prefill_tps_mean  REAL,
    prefill_tps_sigma REAL,
    decode_tps_mean   REAL,
    decode_tps_sigma  REAL,
    total_ms_mean     REAL,
    total_ms_sigma    REAL,
    p50_ms            REAL,
    p90_ms            REAL,
    p99_ms            REAL,
    requests          INTEGER NOT NULL DEFAULT 0,
    errors            INTEGER NOT NULL DEFAULT 0,
    samples_json      TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX IF NOT EXISTS idx_benchmark_results_run ON benchmark_results(run_id);
"#;

/// Persist the torch.distributed TCPStore master port (`VLLM_PORT`) leased from
/// the coordinator's `PortAllocator` alongside the serve port, so a clean stop
/// can release BOTH leases (serve `port` was already persisted; `dist_port` was
/// not, leaking that lease on every successful teardown). Idempotent (column
/// probe). Default 0 = legacy row predating allocation; stop skips releasing 0.
fn cluster_deployments_add_dist_port(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cluster_deployments", "dist_port")? {
        conn.execute_batch(
            "ALTER TABLE cluster_deployments ADD COLUMN dist_port INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

/// Per-member RoCEv2 GID index for `NCCL_IB_GID_INDEX` (D3). Default 3 - the
/// verified RoCEv2-IPv4 GID on the ConnectX-7 twins of the DGX Spark; carried
/// per member so a future RoCE probe can persist a detected value without a
/// code change (no hardcode in the deploy path). Idempotent (column probe).
fn cluster_members_add_gid_index(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cluster_members", "rdma_gid_index")? {
        conn.execute_batch(
            "ALTER TABLE cluster_members ADD COLUMN rdma_gid_index INTEGER NOT NULL DEFAULT 3;",
        )?;
    }
    Ok(())
}

/// Distributed deploy persistence (D3) - one row per multi-node tensor-parallel
/// deployment (`cluster_deployments`) plus its head/worker membership
/// (`cluster_deployment_members`). Survives restart so a running cluster-service
/// can be listed, stopped (head + all workers) and redeployed. Idempotent
/// (`CREATE TABLE IF NOT EXISTS`).
fn create_cluster_deployments_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS cluster_deployments (
            deployment_cluster_id TEXT PRIMARY KEY,
            cluster_id            TEXT NOT NULL,
            engine_id             TEXT NOT NULL,
            model                 TEXT NOT NULL,
            served_model_name     TEXT NOT NULL DEFAULT '',
            tp_size               INTEGER NOT NULL,
            head_node_id          TEXT NOT NULL,
            port                  INTEGER NOT NULL,
            endpoint_url          TEXT,
            status                TEXT NOT NULL DEFAULT 'deploying',
            created_at            TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at            TEXT NOT NULL DEFAULT (datetime('now'))
        );
        CREATE TABLE IF NOT EXISTS cluster_deployment_members (
            deployment_cluster_id TEXT NOT NULL,
            node_id               TEXT NOT NULL,
            role                  TEXT NOT NULL,
            container_name        TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (deployment_cluster_id, node_id),
            FOREIGN KEY (deployment_cluster_id)
                REFERENCES cluster_deployments(deployment_cluster_id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_cluster_deployments_cluster
            ON cluster_deployments(cluster_id);",
    )?;
    Ok(())
}

/// Cluster RDMA auto-config (D1) - persist per-member the RoCE devices to use
/// for distributed deploy (`NCCL_IB_HCA`, BOTH QSFP twins), the QSFP socket
/// netdev and the primary RDMA IP. The downstream distributed-deploy step (D3)
/// reads these to build the correct NCCL environment without re-probing.
/// Idempotent (PRAGMA table_info probe per column).
fn cluster_members_add_rdma_columns(conn: &Connection) -> Result<()> {
    let mut existing = std::collections::HashSet::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(cluster_members)")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            existing.insert(name);
        }
    }
    if !existing.contains("rdma_devices") {
        conn.execute_batch(
            "ALTER TABLE cluster_members ADD COLUMN rdma_devices TEXT NOT NULL DEFAULT '';",
        )?;
    }
    if !existing.contains("rdma_ip") {
        conn.execute_batch(
            "ALTER TABLE cluster_members ADD COLUMN rdma_ip TEXT NOT NULL DEFAULT '';",
        )?;
    }
    if !existing.contains("rdma_socket_ifname") {
        conn.execute_batch(
            "ALTER TABLE cluster_members ADD COLUMN rdma_socket_ifname TEXT NOT NULL DEFAULT '';",
        )?;
    }
    Ok(())
}

/// Adds camera extrinsic-calibration columns for depth mapping: `depth_camera_pitch_deg`
/// (mount tilt of the camera vs the body forward axis - the Go2 front camera is angled
/// down, which a 0-pitch model places wrong vs the lidar) and `depth_scale` (metric
/// scale correction for the monocular depth - ZoeDepth's absolute scale is approximate).
/// Both live-tunable so the camera cloud can be aligned to the lidar without a rebuild.
/// Idempotent (column probes).
fn cameras_add_depth_extrinsics_columns(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cameras", "depth_camera_pitch_deg")? {
        conn.execute_batch(
            "ALTER TABLE cameras ADD COLUMN depth_camera_pitch_deg REAL NOT NULL DEFAULT 0.0;",
        )?;
    }
    if !column_exists(conn, "cameras", "depth_scale")? {
        conn.execute_batch(
            "ALTER TABLE cameras ADD COLUMN depth_scale REAL NOT NULL DEFAULT 1.0;",
        )?;
    }
    Ok(())
}

/// Adds `depth_camera_fov_v_deg` - the camera's VERTICAL field of view. The depth
/// model runs on a square 518² frame STRETCHED from the camera's wide 16:9 stream, so
/// the vertical FOV differs sharply from the horizontal (Go2: 100° H, 56° V). The old
/// back-projection assumed square pixels (`fy = fx`), over-spreading the cloud
/// vertically off the floor. `0.0` keeps that legacy square behaviour; a positive
/// value sets the true vertical FOV. Idempotent (column probe).
fn cameras_add_depth_fov_v_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cameras", "depth_camera_fov_v_deg")? {
        conn.execute_batch(
            "ALTER TABLE cameras ADD COLUMN depth_camera_fov_v_deg REAL NOT NULL DEFAULT 0.0;",
        )?;
    }
    Ok(())
}

/// Adds the camera mount offset (optical centre vs the robot body origin, metres,
/// body frame x fwd / y left / z up). The depth cloud was projected from the body
/// origin, so a head-mounted camera like the Go2's (0.33 m ahead of the body
/// centre) landed that far behind the lidar map. `0.0` keeps a camera at the
/// origin; the robot addon supplies its real mount at camera registration.
/// Idempotent (column probes).
fn cameras_add_depth_offset_columns(conn: &Connection) -> Result<()> {
    for col in [
        "depth_camera_offset_x_m",
        "depth_camera_offset_y_m",
        "depth_camera_offset_z_m",
    ] {
        if !column_exists(conn, "cameras", col)? {
            conn.execute_batch(&format!(
                "ALTER TABLE cameras ADD COLUMN {col} REAL NOT NULL DEFAULT 0.0;"
            ))?;
        }
    }
    Ok(())
}

/// v89 - `org_id` na scheduled_jobs (MemGraphRAG D3 / R4). Scheduled job musi niesc
/// org_id instancji addona, by `execute_job` przekazal go do `start_addon` i host-fns
/// (graf/SQL) trafialy w dane WLASCIWEGO najemcy zamiast default org (luka multi-tenant
/// - `start_addon(..., None)`). Kolumna NULLABLE: istniejace joby maja org_id=NULL =>
/// zachowuja dotychczasowe zachowanie (default org), wiec migracja nie lamie ich biegu.
fn scheduled_jobs_add_org_id_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "scheduled_jobs", "org_id")? {
        conn.execute_batch("ALTER TABLE scheduled_jobs ADD COLUMN org_id TEXT;")?;
    }
    Ok(())
}

/// v87 - kolumna limitu document/blob store (RAG E1.3) w `addon_resource_limits`.
/// Per-instancja addon przechowuje wgrane pliki (PDF/obraz > limit KV 1MB) w
/// osobnym per-instance `FileBlobStore`; `document_storage_mb` ogranicza łączny
/// rozmiar tych plików. `0` = brak limitu (spójne z `storage_limit_mb`). Dodawana
/// idempotentnie, bo wcześniejsze slice'y (codex pkt 9) świadomie zostawiły tę
/// kolumnę na slice document.
fn create_addon_document_store_limits(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "addon_resource_limits", "document_storage_mb")? {
        conn.execute_batch(
            "ALTER TABLE addon_resource_limits ADD COLUMN document_storage_mb INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

/// v88 - uprawnienia `document.read`/`document.write` dla ról, które mają już
/// odpowiedniki wektorowe/grafowe (RAG E1.3). Admin/operator dostają zapis i
/// odczyt, viewer tylko odczyt - lustro `vector.read`/`vector.write`.
fn roles_add_document_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &["org_admin", "org_operator"],
        &["document.read", "document.write"],
    )?;
    roles_add_permissions(conn, &["org_viewer"], &["document.read"])?;
    Ok(())
}

/// v86 - udostępnia uprawnienia `graph.read`/`graph.write` rolom, które już mają
/// odpowiedniki wektorowe (RAG 0.2). Admin/operator dostają zapis i odczyt,
/// viewer tylko odczyt - lustro `vector.read`/`vector.write`.
fn roles_add_graph_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &["org_admin", "org_operator"],
        &["graph.read", "graph.write"],
    )?;
    roles_add_permissions(conn, &["org_viewer"], &["graph.read"])
}

/// v85 - rejestr kolekcji grafowych CozoDB (services/graph) + kolumny limitów
/// grafu w `addon_resource_limits`. Tabela `addon_graph_collections` lustro
/// `addon_vector_namespaces`, ale PK MUSI zawierać `org_id` (poprawka codex
/// pkt 3): ten sam `addon_id` w dwóch organizacjach to fizycznie osobne grafy.
/// Kolumny limitów (`graph_nodes_max`/`graph_edges_max`, poprawka codex pkt 9)
/// dodawane idempotentnie - `document_storage_mb` zostaje na slice document.
/// CHECK na `engine` dopuszcza `('mem','sled','rocksdb')`: wasm32 wstawia
/// `engine='mem'` (sled nie kompiluje się w przeglądarce), więc 'mem' musi być
/// legalny (runda 2 codex bug #2).
fn create_addon_graph_collections(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS addon_graph_collections (
    org_id TEXT NOT NULL,
    addon_id TEXT NOT NULL,
    collection TEXT NOT NULL,
    file_path TEXT NOT NULL,
    engine TEXT NOT NULL CHECK(engine IN ('mem', 'sled', 'rocksdb')),
    node_count INTEGER NOT NULL DEFAULT 0,
    edge_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (org_id, addon_id, collection)
);
CREATE INDEX IF NOT EXISTS idx_addon_graph_collections_addon
    ON addon_graph_collections(org_id, addon_id);
"#,
    )?;

    if !column_exists(conn, "addon_resource_limits", "graph_nodes_max")? {
        conn.execute_batch(
            "ALTER TABLE addon_resource_limits ADD COLUMN graph_nodes_max INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !column_exists(conn, "addon_resource_limits", "graph_edges_max")? {
        conn.execute_batch(
            "ALTER TABLE addon_resource_limits ADD COLUMN graph_edges_max INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

// v88 - rozszerza per-dzienny licznik o pozostale modalnosci poza chatem LLM:
// STT (milisekundy audio), generacja obrazow (sztuki) i embeddingi (tokeny).
// Liczniki kumulatywne w zakresie i64 (audio_ms moze byc bardzo duze).
const TOKEN_METRICS_MODALITIES: &str = r#"
ALTER TABLE token_usage_daily ADD COLUMN audio_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE token_usage_daily ADD COLUMN images INTEGER NOT NULL DEFAULT 0;
ALTER TABLE token_usage_daily ADD COLUMN embedding_tokens INTEGER NOT NULL DEFAULT 0;
"#;

// v87 - RBAC dla metryk tokenów. Admin/DPO dostają odczyt i zapis, operator
// oraz viewer tylko odczyt. Idempotentne przez `roles_add_permissions`.
fn token_metrics_add_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &["org_admin", "dpo"],
        &["tokens.read", "tokens.write"],
    )?;
    roles_add_permissions(conn, &["org_operator", "org_viewer"], &["tokens.read"])?;
    Ok(())
}

// v86 - per-model/per-user/per-group token accounting that rides the Sync Ledger.
// All three tables use TEXT primary keys (deterministic synthetic or UUID) so the
// same logical row minted on different nodes never collides under an autoincrement
// INTEGER. `token_usage_daily` is single-writer-per-row (only the owning node
// mutates its own rows; the sum across all node rows is the global usage), while
// quotas and leases are admin/coordinator edited and replicate LWW.
const TOKEN_METRICS_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS token_usage_daily (
    id                TEXT PRIMARY KEY,
    node_id           TEXT NOT NULL,
    org_id            TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    user_id           TEXT NOT NULL,
    model_id          TEXT NOT NULL,
    usage_day         TEXT NOT NULL,
    prompt_tokens     INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    total_tokens      INTEGER NOT NULL DEFAULT 0,
    request_count     INTEGER NOT NULL DEFAULT 0,
    updated_at        TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_token_usage_user ON token_usage_daily(org_id, user_id, usage_day);
CREATE INDEX IF NOT EXISTS idx_token_usage_model ON token_usage_daily(org_id, model_id, usage_day);
CREATE INDEX IF NOT EXISTS idx_token_usage_updated ON token_usage_daily(updated_at);

CREATE TABLE IF NOT EXISTS token_quota (
    id               TEXT PRIMARY KEY,
    org_id           TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    scope_type       TEXT NOT NULL,
    subject_id       TEXT,
    model_id         TEXT,
    period           TEXT NOT NULL,
    max_total_tokens INTEGER NOT NULL,
    is_active        INTEGER NOT NULL DEFAULT 1,
    created_at       TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(org_id, scope_type, subject_id, model_id, period)
);

CREATE TABLE IF NOT EXISTS token_lease (
    id                  TEXT PRIMARY KEY,
    org_id              TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    quota_id            TEXT NOT NULL,
    node_id             TEXT NOT NULL,
    period_key          TEXT NOT NULL,
    base_used           INTEGER NOT NULL,
    granted_tokens      INTEGER NOT NULL,
    coordinator_node_id TEXT NOT NULL,
    expires_at          TEXT NOT NULL,
    created_at          TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(org_id, quota_id, node_id, period_key)
);
"#;

// v85 - rebuild pii_rules with a TEXT UUID primary key and an org_id column so
// it can replicate as a per-org core sync resource. Existing INTEGER rows get a
// fresh UUID and default to DEFAULT_ORG_ID; the name-unique index becomes a
// (org_id, name)-unique index. Modeled on `api_keys_access_v2`.
fn pii_rules_uuid_org_v2(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let already_done: bool = conn
        .query_row(
            "SELECT instr(sql, 'org_id') > 0 FROM sqlite_master \
             WHERE type = 'table' AND name = 'pii_rules'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false);
    if already_done {
        conn.execute(
            "INSERT OR IGNORE INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        return Ok(());
    }

    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;

    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;

        tx.execute_batch(
            "
            DROP INDEX IF EXISTS idx_pii_rules_active;
            DROP INDEX IF EXISTS idx_pii_rules_name_unique;
            CREATE TABLE pii_rules_new (
                id TEXT PRIMARY KEY,
                org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                category TEXT NOT NULL,
                pattern TEXT NOT NULL,
                replacement TEXT NOT NULL DEFAULT '[UKRYTY]',
                is_active INTEGER NOT NULL DEFAULT 1,
                priority INTEGER DEFAULT 0,
                description TEXT,
                test_examples TEXT,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                UNIQUE(org_id, name)
            );
            ",
        )?;

        // Carry over every existing row with a fresh UUID id and the default org.
        let legacy: Vec<(
            String,
            String,
            String,
            String,
            i64,
            i64,
            Option<String>,
            Option<String>,
            String,
        )> = {
            let mut stmt = tx.prepare(
                "SELECT name, category, pattern, replacement, is_active, priority, \
                        description, test_examples, created_at FROM pii_rules",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, String>(8)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        for (
            rule_name,
            category,
            pattern,
            replacement,
            is_active,
            priority,
            description,
            test_examples,
            created_at,
        ) in legacy
        {
            tx.execute(
                "INSERT INTO pii_rules_new \
                 (id, org_id, name, category, pattern, replacement, is_active, priority, description, test_examples, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    crate::services::org::DEFAULT_ORG_ID,
                    rule_name,
                    category,
                    pattern,
                    replacement,
                    is_active,
                    priority,
                    description,
                    test_examples,
                    created_at,
                ],
            )?;
        }

        tx.execute_batch(
            "
            DROP TABLE pii_rules;
            ALTER TABLE pii_rules_new RENAME TO pii_rules;
            CREATE INDEX idx_pii_rules_active ON pii_rules(is_active, priority);
            ",
        )?;

        let fk_violations = foreign_key_check(&tx)?;
        if !fk_violations.is_empty() {
            anyhow::bail!(
                "pii_rules_uuid_org_v2: foreign_key_check found {} violation(s): {}",
                fk_violations.len(),
                fk_violations.join("; ")
            );
        }

        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();

    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result
}

// Write-behind backing store for the in-RAM `AddonStateStore` Durable tier
// (A2). The store serves Durable entries from RAM and the periodic flusher
// persists them here so a restart recovers them; Ephemeral entries are never
// written. `value` is the opaque addon-owned blob. `updated_at` is the
// host-side last-write millis used as the last-write-wins marker. Node-local
// (not sync-replicated): each node owns its addons' state. The PK already
// indexes `addon_id` as a prefix, so per-addon load/purge scans are covered
// without a separate index.
const ADDON_STATE_TABLE: &str = r#"
CREATE TABLE IF NOT EXISTS addon_state (
    addon_id   TEXT NOT NULL,
    state_key  TEXT NOT NULL,
    value      BLOB NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (addon_id, state_key)
);
"#;

// Cross-addon camera access grants. A camera is owned by one addon
// (`cameras.owner_addon_id`); a grant lets ANOTHER addon read/view it without
// relaxing the per-owner isolation everywhere else. `grantee_addon_id = '*'`
// means org-wide. `level` is an allowlist (only 'read' today). Node-local like
// `cameras` (not sync-replicated). Authorization to CREATE a grant (owner/admin)
// is enforced at the host-fn layer, not here.
const CAMERA_GRANTS_TABLE: &str = r#"
CREATE TABLE IF NOT EXISTS camera_grants (
    camera_id        TEXT NOT NULL,
    grantee_addon_id TEXT NOT NULL,
    level            TEXT NOT NULL DEFAULT 'read' CHECK(level IN ('read')),
    org_id           TEXT NOT NULL,
    created_at       INTEGER NOT NULL,
    created_by       TEXT NOT NULL,
    PRIMARY KEY (camera_id, grantee_addon_id, level)
);
CREATE INDEX IF NOT EXISTS idx_camera_grants_grantee ON camera_grants(grantee_addon_id, org_id);
CREATE INDEX IF NOT EXISTS idx_camera_grants_camera ON camera_grants(camera_id);
"#;

/// Adds `analysis_flow_id` to `cameras` - the per-camera analysis Flow run by the
/// cold path on a detection event. NULL/empty = no flow (cold path enriches with
/// the default hardcoded pipeline). Idempotent (column probe).
fn cameras_add_analysis_flow_id_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cameras", "analysis_flow_id")? {
        conn.execute_batch("ALTER TABLE cameras ADD COLUMN analysis_flow_id TEXT;")?;
    }
    Ok(())
}

/// Adds the depth-mapping columns to `cameras`. When `depth_mapping_enabled`,
/// the always-on depth loop pulls RGB frames, runs a metric depth model, and
/// back-projects to a world point cloud fed into the shared SLAM map under
/// `depth_robot_id`. `depth_camera_fov_deg` is the horizontal field of view used
/// to derive pinhole intrinsics (no per-camera calibration table yet);
/// `depth_fps` paces the loop (depth inference is far heavier than detection).
/// Idempotent - each column guarded by a probe.
fn cameras_add_depth_mapping_columns(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cameras", "depth_mapping_enabled")? {
        conn.execute_batch(
            "ALTER TABLE cameras ADD COLUMN depth_mapping_enabled INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !column_exists(conn, "cameras", "depth_robot_id")? {
        conn.execute_batch("ALTER TABLE cameras ADD COLUMN depth_robot_id TEXT NULL;")?;
    }
    if !column_exists(conn, "cameras", "depth_camera_fov_deg")? {
        conn.execute_batch(
            "ALTER TABLE cameras ADD COLUMN depth_camera_fov_deg REAL NOT NULL DEFAULT 60.0;",
        )?;
    }
    if !column_exists(conn, "cameras", "depth_fps")? {
        conn.execute_batch("ALTER TABLE cameras ADD COLUMN depth_fps INTEGER NOT NULL DEFAULT 2;")?;
    }
    Ok(())
}

/// Adds `depth_pose_robot_id` to `cameras` - the robot whose POSE places the depth
/// cloud, decoupled from `depth_robot_id` (where the cloud is STORED). They differ
/// for calibration: a Go2 camera reuses the lidar robot's pose (`go2`) but stores
/// its depth cloud under a separate id (`go2-depth`) so the two clouds can be
/// overlaid and measured against each other. NULL ⇒ falls back to `depth_robot_id`
/// (the merged case - a phone places and stores under its own id). Idempotent.
fn cameras_add_depth_pose_source_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cameras", "depth_pose_robot_id")? {
        conn.execute_batch("ALTER TABLE cameras ADD COLUMN depth_pose_robot_id TEXT NULL;")?;
    }
    Ok(())
}

/// Adds `analysis_fps` to `cameras` - the per-camera AI analysis frame rate
/// honored by the always-on vision analysis loop. `0` means unlimited (run at
/// the native frame cadence); the default of `10` matches
/// `CAMERA_DEFAULT_ANALYSIS_FPS`. Idempotent - guarded by a column probe so a
/// re-run on an already-migrated database is a no-op.
/// Adds `vision_worker_slot` to `cameras` - the vision-worker sharding slot
/// (docs/VISION_WORKER_SHARDING.md Stage B). NULL = the camera runs in-process
/// on the core; a non-NULL slot means the camera is owned by that vision
/// worker. The core is the ONLY writer of this column (assignment authority);
/// workers act solely on AssignCamera/RemoveCamera link commands and never
/// read it. Idempotent - guarded by a column probe.
fn cameras_add_vision_worker_slot_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cameras", "vision_worker_slot")? {
        conn.execute_batch("ALTER TABLE cameras ADD COLUMN vision_worker_slot INTEGER NULL;")?;
    }
    Ok(())
}

/// Adds `event_meta` to `recordings` - a nullable JSON blob written by the
/// per-vehicle event recorder (`services/event_recorder.rs`): trigger classes,
/// plate/ADR OCR votes, condition flags and the event's start/stop wall-clock
/// range. NULL for every addon-saved snapshot/segment. `json_valid` is enforced
/// at write time by the recorder (single writer), not by a CHECK, so the ALTER
/// stays a cheap in-place column add. Idempotent - guarded by a column probe.
fn recordings_add_event_meta_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "recordings", "event_meta")? {
        conn.execute_batch("ALTER TABLE recordings ADD COLUMN event_meta TEXT NULL;")?;
    }
    Ok(())
}

/// Adds the four search/thumbnail columns to `recordings`, all nullable and
/// written only by the per-vehicle event recorder at finalize:
///   * `plate_text` / `adr_text` - the gated OCR winner strings for the event
///     (NULL when unreadable), used by the recordings-browser LIKE search.
///   * `plate_thumb_ref` / `adr_thumb_ref` - snapshot refs of the FULL downscaled
///     camera frame captured at the highest-confidence plate/ADR read of the
///     event (whole scene, not a crop), rendered as list thumbnails.
/// `created_at` already carries `idx_recordings_owner`/`idx_recordings_camera`
/// (both begin with a purged-scan column, not `created_at`), so an explicit
/// `created_at` index backs the date-range filter's `ORDER BY`/range scan.
/// A `%plate%` LIKE cannot use an index, but the per-addon row count is small
/// (event clips, not raw frames) so a scan of the owner-scoped subset is fine.
/// Idempotent - every add is guarded by a column probe.
fn recordings_add_search_columns(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "recordings", "plate_text")? {
        conn.execute_batch("ALTER TABLE recordings ADD COLUMN plate_text TEXT NULL;")?;
    }
    if !column_exists(conn, "recordings", "adr_text")? {
        conn.execute_batch("ALTER TABLE recordings ADD COLUMN adr_text TEXT NULL;")?;
    }
    if !column_exists(conn, "recordings", "plate_thumb_ref")? {
        conn.execute_batch("ALTER TABLE recordings ADD COLUMN plate_thumb_ref TEXT NULL;")?;
    }
    if !column_exists(conn, "recordings", "adr_thumb_ref")? {
        conn.execute_batch("ALTER TABLE recordings ADD COLUMN adr_thumb_ref TEXT NULL;")?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_recordings_created_at ON recordings(created_at);",
    )?;
    Ok(())
}

/// Detection zones drawn on a camera: JSON array of polygons, each polygon a
/// JSON array of `[x, y]` points in NORMALIZED frame coordinates (0.0-1.0), so
/// a zone survives any resolution change. Empty array = no zones = the whole
/// frame stays live (backward compatible for every existing camera).
///
/// The vision engine drops every detection whose box centre falls outside ALL
/// zones BEFORE enrichment - an operator watching a wide scene then spends no
/// OCR/classify budget on positions they do not care about.
fn cameras_add_zones_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cameras", "zones_json")? {
        conn.execute_batch(
            "ALTER TABLE cameras ADD COLUMN zones_json TEXT NOT NULL DEFAULT '[]';",
        )?;
    }
    Ok(())
}

fn cameras_add_analysis_fps_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "cameras", "analysis_fps")? {
        conn.execute_batch(
            "ALTER TABLE cameras ADD COLUMN analysis_fps INTEGER NOT NULL DEFAULT 10;",
        )?;
    }
    Ok(())
}

/// Adds `is_system` to `flows`. Marks platform-seeded flows that user-facing
/// handlers must refuse to edit, delete or change status on - the flag is only
/// ever set by platform seeding, never through the user create/update paths.
fn flows_add_is_system_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "flows", "is_system")? {
        conn.execute_batch("ALTER TABLE flows ADD COLUMN is_system INTEGER NOT NULL DEFAULT 0;")?;
    }
    Ok(())
}

/// Adds `citations_json` to `conversation_messages`. Project-chat (ps-chat)
/// assistant replies persist their RAG citations next to the content, so
/// `ChatHistoryResponse` can rebuild the sources panel after a reload. NULL /
/// empty = message without citations (every non-ps-chat writer leaves it NULL).
/// Idempotent - guarded by a column probe.
fn conversation_messages_add_citations_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "conversation_messages", "citations_json")? {
        conn.execute_batch("ALTER TABLE conversation_messages ADD COLUMN citations_json TEXT;")?;
    }
    Ok(())
}

/// Adds `installed_bundle_hash` to `addons` (the instance table). It records the
/// `addon_packages.bundle_hash` the instance was materialized from, so update
/// detection can fire on a CONTENT change (manifest/wasm/migrations) even when
/// the version string is unchanged - bundled addons routinely ship edits under
/// the same version. Existing rows default to '' which reads as "older than any
/// catalogued hash", so an instance correctly surfaces an available update after
/// the next rebuild. Idempotent - guarded by a column probe.
fn addons_add_installed_bundle_hash_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "addons", "installed_bundle_hash")? {
        conn.execute_batch(
            "ALTER TABLE addons ADD COLUMN installed_bundle_hash TEXT NOT NULL DEFAULT '';",
        )?;
    }
    Ok(())
}

/// Adds the `methods` column to `model_aliases`. Methods are declared in the
/// owner addon's `[[alias]].methods` manifest list and were previously parsed
/// but never persisted, so a consumer addon had no way to learn which capability
/// (detect/recognize/embed/...) an alias serves. The column stores the methods
/// as a JSON array string; an empty list is the default for manual aliases and
/// addons that declare no methods. Idempotent - guarded by a column probe so a
/// re-run on an already-migrated database is a no-op.
fn model_aliases_add_methods_column(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "model_aliases", "methods")? {
        conn.execute_batch(
            "ALTER TABLE model_aliases ADD COLUMN methods TEXT NOT NULL DEFAULT '[]';",
        )?;
    }
    Ok(())
}

/// Removes the legacy sub-flow harness rows (`…011` TentaFlow Harness, `…013`
/// Agent Iteration) from already-provisioned databases. The harness is now the
/// single "Agent Run" graph (`…012`) with an inline loop region, so these rows
/// are dead weight that would otherwise keep showing up as separate flows in the
/// builder. The agent block resolves only `AGENT_RUN_FLOW_ID` (`…012`).
fn drop_legacy_harness_flows(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM flows WHERE id IN \
         ('00000000-0000-4000-8000-000000000011', \
          '00000000-0000-4000-8000-000000000013')",
        [],
    )?;
    Ok(())
}

/// Code Studio pins every session to one harness (`seed::CODE_HARNESS_FLOW_ID`),
/// yet the Flow Builder listed two more seeded variants that nothing ran - so
/// editing them looked like configuring Code Studio and changed nothing. Their
/// executions go first: `flow_executions.flow_id` references `flows` without a
/// cascade. The pinned flow takes over the plain "Code Harness" name only while
/// it still carries the seeded variant name, so an admin rename survives.
fn keep_only_the_pinned_code_harness(conn: &Connection) -> Result<()> {
    const UNUSED: &str = "('cs-harness', 'cs-harness-team')";
    conn.execute(
        &format!("DELETE FROM flow_executions WHERE flow_id IN {UNUSED}"),
        [],
    )?;
    conn.execute(&format!("DELETE FROM flows WHERE id IN {UNUSED}"), [])?;
    conn.execute(
        "UPDATE flows SET name = ?1, description = ?2, updated_at = datetime('now') \
         WHERE id = ?3 AND name = 'Code Harness - wymuszony potok z krytykiem'",
        rusqlite::params![
            crate::db::seed::CODE_HARNESS_FLOW_NAME,
            crate::db::seed::CODE_HARNESS_FLOW_DESCRIPTION,
            crate::db::seed::CODE_HARNESS_FLOW_ID,
        ],
    )?;
    Ok(())
}

/// Stable id of the seeded "Agent Run" harness flow (mirrors `seed::AGENT_RUN_FLOW_ID`
/// and `agent_block::AGENT_RUN_FLOW_ID`). The migration rewrites this row in place.
const AGENT_RUN_FLOW_ID: &str = "00000000-0000-4000-8000-000000000012";

/// Installs the current "Agent Run" flow (`…012`) JSON in place. Used by v71
/// (legacy three-graph → single-graph inline `agent_turn` region) and v72
/// (region exit becomes the stream producer for codex-style live token
/// streaming). Both target `agent_run_flow_json()`, so v72 rewrites a v71 row to
/// the streaming shape. Idempotent: the UPDATE only fires when the stored
/// `flow_json` differs from the target, so a re-run is a no-op. The legacy
/// …011/…013 flows are left untouched (read-only legacy). A database without the
/// row (the seed inserts it on fresh installs) is also a no-op.
fn rewrite_agent_run_to_inline_region(conn: &Connection) -> Result<()> {
    let target = crate::db::seed::agent_run_flow_json();
    conn.execute(
        "UPDATE flows SET flow_json = ?1 WHERE id = ?2 AND flow_json != ?1",
        rusqlite::params![target, AGENT_RUN_FLOW_ID],
    )?;
    Ok(())
}

/// Stable id of the seeded "Default Chat" flow (mirrors `seed::DEFAULT_CHAT_FLOW_ID`).
const DEFAULT_CHAT_FLOW_ID: &str = "00000000-0000-4000-8000-000000000010";

/// Exact JSON of the previously-seeded "Default Chat" flow that carried a hidden
/// `pii_filter` node (`trigger -> llm -> pii_filter -> output(stream)`). This is
/// the byte-for-byte shape shipped to every already-seeded DB. Matched verbatim
/// so the migration only rewrites the untouched seeded row - any admin edit
/// (reordering, added node, whitespace) changes the string and is left alone.
const DEFAULT_CHAT_FLOW_JSON_WITH_PII: &str = r#"{"nodes":[{"id":"t1","type":"trigger","position":{"x":0,"y":0},"config":{}},{"id":"l1","type":"llm","position":{"x":200,"y":0},"config":{}},{"id":"p1","type":"pii_filter","position":{"x":400,"y":0},"config":{}},{"id":"o1","type":"output","position":{"x":600,"y":0},"config":{"mode":"stream"}}],"edges":[{"from_node":"t1","to_node":"l1","from_port":"text","data_type":"text"},{"from_node":"l1","to_node":"p1","from_port":"stream"},{"from_node":"p1","to_node":"o1","from_port":"stream","to_port":"text","data_type":"text"}]}"#;

/// Removes the hidden `pii_filter` from the seeded default chat flow. The default
/// flow resolves for every model without its own flow (like the removed synthetic
/// flow), so silently redacting the query/context/response was a hidden default a
/// user never configured. Rewrites the seeded `…010` row (is_default=1) to the
/// clean `trigger -> llm -> output(stream)` pipeline IN PLACE, but ONLY when its
/// stored JSON is exactly the seeded pii shape. Admin-edited flows and flows that
/// deliberately include pii_filter differ from that literal and are untouched.
/// Fresh installs already seed the clean shape, so this is a no-op there.
/// `pii_filter` stays a first-class node users can add themselves in Flow Builder.
fn strip_pii_from_default_chat_flow(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE flows SET flow_json = ?1, \
         description = 'Streaming chat pipeline: trigger -> LLM -> output(stream).' \
         WHERE id = ?2 AND is_default = 1 AND flow_json = ?3",
        rusqlite::params![
            crate::db::seed::LEGACY_DEFAULT_CHAT_FLOW_JSON,
            DEFAULT_CHAT_FLOW_ID,
            DEFAULT_CHAT_FLOW_JSON_WITH_PII,
        ],
    )?;
    Ok(())
}

// Durable conversation history (source of truth; the in-memory cache is only a
// read-through buffer). One row per chat turn message keeps the full structure
// the cache used to drop - `tool_calls` (assistant), `tool_call_id`/`name`
// (tool results) round-trip via JSON, and multimodal payloads live in the blob
// store referenced by `payload_ref`/`payload_kind` instead of being flattened
// to text. `seq` is a per-session monotonic counter; UNIQUE(session_id, seq)
// makes the per-turn batch insert idempotent on retry (v247 counts both per
// owner). Runtime-only table: it is not replicated through the sync ledger.
const CONVERSATION_MESSAGES: &str = "
CREATE TABLE conversation_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('system','user','assistant','tool')),
    content TEXT,
    tool_calls TEXT,
    tool_call_id TEXT,
    name TEXT,
    payload_ref TEXT,
    payload_kind TEXT,
    node_id TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(session_id, seq)
);
CREATE INDEX idx_conv_msgs_session ON conversation_messages(session_id, seq);
";

// Sub Flow (Harness §3.5 block 8): a nested flow run gets its own
// `flow_executions` row whose `parent_execution_id` points at the parent run,
// so the execution tree (parent → subflow / loop body / map element) is
// reconstructable from the audit table. NULL = top-level run. No FK on self
// because synthetic/light runs use id 0 and never insert a row.
const FLOW_EXECUTIONS_PARENT_EXECUTION_ID: &str = "
ALTER TABLE flow_executions ADD COLUMN parent_execution_id INTEGER;
CREATE INDEX idx_flow_executions_parent ON flow_executions(parent_execution_id);
";

// Skills registry (Harness plan §3.2): instruction-only skills (markdown +
// text references, never scripts). `name` is deliberately NOT UNIQUE - the
// table replicates fleet-wide (like `flows`) and a UNIQUE constraint would
// break sync apply when two nodes mint same-named skills concurrently;
// soft uniqueness is enforced at the handler/UI layer. `use_count` /
// `last_used_at` are node-local usage stats and never travel through sync.
const SKILLS_REGISTRY: &str = "
CREATE TABLE skills (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    display_name TEXT,
    description TEXT NOT NULL,
    content TEXT NOT NULL,
    tags_json TEXT NOT NULL DEFAULT '[]',
    category TEXT,
    source TEXT NOT NULL CHECK(source IN ('user','addon','hub')),
    source_ref TEXT,
    status TEXT NOT NULL DEFAULT 'active'
        CHECK(status IN ('active','disabled','quarantine','archived')),
    use_count INTEGER NOT NULL DEFAULT 0,
    last_used_at TEXT,
    created_by TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE skill_files (
    skill_id TEXT NOT NULL REFERENCES skills(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    content TEXT NOT NULL,
    PRIMARY KEY (skill_id, path)
);

CREATE INDEX idx_skills_source ON skills(source);
CREATE INDEX idx_skills_status ON skills(status);
";

// Agents registry (Harness plan §3.3). `agents` replicates fleet-wide like
// `flows`/`skills` (replicated_by_permission), so `name` is deliberately NOT
// UNIQUE - a UNIQUE constraint would break sync apply when two nodes mint a
// same-named agent concurrently; soft uniqueness is enforced in the handler/UI.
// Seeded agents (phase 5) carry stable UUIDs so every fleet node mints an
// identical row and sync apply is idempotent.
//
// `agent_runs` is RUNTIME state (one row per harness execution) and is NOT a
// sync resource - exactly like `flow_executions`. It carries the run principal
// (user_id/org_id) inherited by spawned children and a `run_log` whose PII is
// governed by a dedicated retention policy (see migration 65). The status set
// matches the lifecycle in §3.3 (queued → running → waiting/waiting_user →
// terminal).
const AGENTS_REGISTRY: &str = "
CREATE TABLE agents (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    display_name TEXT,
    description TEXT NOT NULL,
    system_prompt TEXT,
    model TEXT,
    tools_json TEXT NOT NULL DEFAULT '[]',
    skills_json TEXT NOT NULL DEFAULT '{}',
    params_json TEXT NOT NULL DEFAULT '{}',
    max_iterations INTEGER NOT NULL DEFAULT 25,
    timeout_secs INTEGER NOT NULL DEFAULT 600,
    max_subagents INTEGER NOT NULL DEFAULT 0,
    max_spawn_depth INTEGER NOT NULL DEFAULT 1,
    flow_id TEXT,
    routable INTEGER NOT NULL DEFAULT 1,
    is_enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE agent_runs (
    id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL,
    parent_run_id TEXT,
    flow_execution_id INTEGER,
    user_id TEXT,
    org_id TEXT,
    status TEXT NOT NULL CHECK(status IN \
        ('queued','running','waiting','waiting_user','completed','failed','cancelled','interrupted')),
    prompt TEXT NOT NULL,
    result TEXT,
    exit_reason TEXT,
    iterations INTEGER NOT NULL DEFAULT 0,
    total_tokens INTEGER NOT NULL DEFAULT 0,
    run_log TEXT,
    last_heartbeat_at TEXT,
    started_at TEXT,
    finished_at TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX idx_agents_enabled ON agents(is_enabled);
CREATE INDEX idx_agent_runs_agent ON agent_runs(agent_id);
CREATE INDEX idx_agent_runs_status ON agent_runs(status);
CREATE INDEX idx_agent_runs_parent ON agent_runs(parent_run_id);
";

// Mailbox + auto-continuation (Harness §3.6 levels 2 & 3, Codex V2 pattern).
//
// `agent_mailbox`: when a background CHILD run settles and it knows the context
// that spawned it (a chat session and/or a parent agent), the manager enqueues
// the child's final answer here. The next time `agent_context` primes a run for
// that session/agent it drains the undelivered rows into the model context
// ("a delegated task finished with result: ...") and stamps `delivered_at`.
// `run_id` is the finished child run. Undelivered rows survive a restart
// (SQLite) - that is the whole point of the mailbox over the transient event.
// Runtime state, never synced (like `agent_runs`); retention rides the existing
// `agent_runs` retention scope (the periodic purge redacts both past term).
//
// `agents.on_child_complete`: opt-in autonomous continuation. `notify` (default)
// = phase-6 behavior (enqueue mailbox + emit event). `continue` = the child's
// completion starts a NEW parent run with the child result as input (Ralph
// style); it counts toward concurrency + depth caps like any run, so a mutual
// continuation loop dies on the limits. Admin-only to set (the agents upsert
// handler is already #[policy(Admin)]); the CHECK keeps the column to the two
// known values fleet-wide.
const AGENT_MAILBOX_AND_AUTO_CONTINUATION: &str = "
ALTER TABLE agents ADD COLUMN on_child_complete TEXT NOT NULL DEFAULT 'notify'
    CHECK(on_child_complete IN ('notify','continue'));

CREATE TABLE agent_mailbox (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    target_session_id TEXT,
    target_agent_id TEXT,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    delivered_at TEXT
);
CREATE INDEX idx_agent_mailbox_session ON agent_mailbox(target_session_id, delivered_at);
CREATE INDEX idx_agent_mailbox_agent ON agent_mailbox(target_agent_id, delivered_at);
";

// Skills curator (Harness plan §3.2 - grouping/umbrella mechanism). The curator
// is a report-then-apply maintenance pass: an LLM proposes merge/umbrella/archive
// actions over the skill index, an admin approves a subset, and apply mutates the
// `skills` table. Apply is reversible: before any mutation we snapshot the exact
// pre-apply rows of every skill the proposal touches into `skill_curator_snapshots`.
// Rollback restores those rows verbatim. Both tables are node-local runtime state
// (a maintenance audit trail, not synced) - the resulting skill mutations replicate
// fleet-wide through the normal `skills` sync capture, the snapshot rows do not.
const SKILLS_CURATOR_SNAPSHOTS: &str = "
CREATE TABLE skill_curator_snapshots (
    id TEXT PRIMARY KEY,
    proposal_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open'
        CHECK(status IN ('open','applied','rolled_back')),
    created_by TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    applied_at TEXT,
    rolled_back_at TEXT
);

CREATE TABLE skill_curator_snapshot_rows (
    snapshot_id TEXT NOT NULL REFERENCES skill_curator_snapshots(id) ON DELETE CASCADE,
    skill_id TEXT NOT NULL,
    existed INTEGER NOT NULL,
    name TEXT,
    display_name TEXT,
    description TEXT,
    content TEXT,
    tags_json TEXT,
    category TEXT,
    source TEXT,
    source_ref TEXT,
    status TEXT,
    files_json TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (snapshot_id, skill_id)
);

CREATE INDEX idx_skill_curator_snapshots_status ON skill_curator_snapshots(status, created_at);
";

// Multi-instance addons: split the single `addons.addon_id` identity into a
// versioned PACKAGE (the template - wasm + manifest + migrations, catalogued in
// `addon_packages`) and an INSTANCE (a row in `addons`, the durable scoping key
// for storage/config/permissions/flow-blocks/sync). Each instance pins one
// package version so instances update independently (test before prod).
//
// Backfill keeps existing single installs working: every addon becomes an
// instance of a same-named package at its current version, display_name = name.
const ADDON_PACKAGES_AND_INSTANCE_VERSIONING: &str = "
CREATE TABLE addon_packages (
    package_id TEXT NOT NULL,
    version TEXT NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    manifest_json TEXT NOT NULL DEFAULT '{}',
    bundle_hash TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT 'bundled' CHECK(source IN ('bundled','uploaded')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (package_id, version)
);

ALTER TABLE addons ADD COLUMN package_id TEXT NOT NULL DEFAULT '';
ALTER TABLE addons ADD COLUMN package_version TEXT NOT NULL DEFAULT '';
ALTER TABLE addons ADD COLUMN display_name TEXT NOT NULL DEFAULT '';

UPDATE addons SET package_id = addon_id WHERE package_id = '';
UPDATE addons SET package_version = version WHERE package_version = '';
UPDATE addons SET display_name = name WHERE display_name = '';
";

// App-platform: native core applications (TentaNas, the Studios, Chat) enter
// the same package catalog as WASM addons, discriminated by source='native'.
// SQLite cannot alter a CHECK constraint in place, so the table is rebuilt -
// the copy keeps every existing row byte-identical (same column order).
const ADDON_PACKAGES_NATIVE_SOURCE: &str = "
ALTER TABLE addon_packages RENAME TO addon_packages_old;
CREATE TABLE addon_packages (
    package_id TEXT NOT NULL,
    version TEXT NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    manifest_json TEXT NOT NULL DEFAULT '{}',
    bundle_hash TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT 'bundled' CHECK(source IN ('bundled','uploaded','native')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (package_id, version)
);
INSERT INTO addon_packages
    SELECT package_id, version, name, manifest_json, bundle_hash, source, created_at
    FROM addon_packages_old;
DROP TABLE addon_packages_old;
";

// Code Studio's node-local content - the vault and the provisioning saga
// state - moves into the app instance's own database (`code_studio::db`,
// plan-01 §6): what the sync engine must never see is no longer in the file it
// reads. No data is carried over: the tables were created by 125 and nothing
// deployed wrote to them before this move.
const CODE_STUDIO_CONTENT_TABLES_TO_INSTANCE_DB: &str = "
DROP INDEX IF EXISTS idx_code_workspace_secrets_ws;
DROP TABLE IF EXISTS code_workspace_secrets;
DROP TABLE IF EXISTS code_agent_credentials;
DROP TABLE IF EXISTS code_workspace_saga_steps;
";

// TentaVM - the registry of the virtualization app (plan §4.1). Two scopes in
// one schema, and the split is the product rule, not a technicality: HOSTS and
// their resources are ORGANIZATIONAL (no `instance_id`) because every mesh node
// is a host of every environment, while MACHINES and the policies over them
// carry `instance_id` because that is what one environment owns. Every row also
// carries `org_id`, `created_at`, `updated_at` and `updated_by_node` - the
// shape the Sync Ledger materializer needs.
//
// No column is a BLOB anywhere in this registry: the materializer has no
// `FieldValue::Bytes`, so ciphertext travels as base64 TEXT (the sealed
// envelopes of `vm_connector_secret_grants`). The plaintext secrets themselves
// never enter this database at all - they stay in the node-local `tentavm.db`.
//
// There are no foreign keys between these tables. Rows arrive from the ledger
// per table and in an order the sender does not control, so an FK would turn a
// legitimate out-of-order apply into a permanent failure; the handlers resolve
// the references and clean up after a delete.
//
// The sync descriptors, the `apply` arms and the reseed arms are NOT part of
// this migration - replication is its own step, and a table that replicates
// before ownership is enforced would accept a machine from any node.
const TENTAVM_REGISTRY: &str = r#"
CREATE TABLE IF NOT EXISTS vm_hosts (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('node','connector_host')),
    node_id TEXT,
    connector_id TEXT,
    external_ref TEXT,
    display_name TEXT NOT NULL,
    engines_json TEXT NOT NULL DEFAULT '[]',
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL,
    owner_node_id TEXT NOT NULL,
    owner_epoch INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    -- `kind` alone would not make the partial unique index below bite: SQLite
    -- treats NULLs as distinct, so a 'node' row with a NULL node_id would slip
    -- past "one node is one host row". The discriminator must therefore be
    -- filled for the kind that uses it, and empty for the other one.
    CHECK ((kind = 'node' AND node_id IS NOT NULL AND connector_id IS NULL)
        OR (kind = 'connector_host' AND connector_id IS NOT NULL AND node_id IS NULL))
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_vm_hosts_node
    ON vm_hosts(org_id, node_id) WHERE kind = 'node';
CREATE INDEX IF NOT EXISTS idx_vm_hosts_connector ON vm_hosts(org_id, connector_id);

CREATE TABLE IF NOT EXISTS vm_connectors (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    endpoint TEXT NOT NULL,
    display_name TEXT NOT NULL,
    tls_mode TEXT NOT NULL,
    auth_kind TEXT NOT NULL,
    status TEXT NOT NULL,
    last_probe_at TEXT,
    owner_node_id TEXT NOT NULL,
    owner_epoch INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_connectors_org ON vm_connectors(org_id, status);

-- One sealed envelope per recipient node: the ciphertext is readable only by
-- `node_id`, so the row may travel through the ledger like any other.
CREATE TABLE IF NOT EXISTS vm_connector_secret_grants (
    connector_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    ciphertext_b64 TEXT NOT NULL,
    wrapped_dek_b64 TEXT NOT NULL,
    ephemeral_pub_b64 TEXT NOT NULL,
    kid TEXT NOT NULL,
    owner_epoch INTEGER NOT NULL DEFAULT 0,
    granted_by TEXT NOT NULL,
    granted_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    PRIMARY KEY (connector_id, node_id)
);
CREATE INDEX IF NOT EXISTS idx_vm_connector_secret_grants_node
    ON vm_connector_secret_grants(org_id, node_id);

CREATE TABLE IF NOT EXISTS vm_host_gpus (
    host_id TEXT NOT NULL,
    pci_addr TEXT NOT NULL,
    org_id TEXT NOT NULL,
    vendor TEXT NOT NULL,
    model TEXT NOT NULL,
    driver TEXT NOT NULL DEFAULT '',
    iommu_group TEXT,
    assigned_guest_id TEXT,
    preflight_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    PRIMARY KEY (host_id, pci_addr)
);
CREATE INDEX IF NOT EXISTS idx_vm_host_gpus_org ON vm_host_gpus(org_id, host_id);

-- `host_id IS NULL` marks a pool reachable from several hosts (nfs/iscsi/ceph);
-- `shared_key` is what makes two hosts agree they see the SAME storage, which
-- is the precondition of a live migration without storage transfer.
CREATE TABLE IF NOT EXISTS vm_storage_pools (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    host_id TEXT,
    kind TEXT NOT NULL,
    display_name TEXT NOT NULL,
    config_json TEXT NOT NULL DEFAULT '{}',
    shared_key TEXT,
    mount_path TEXT,
    tentanas_share_id TEXT,
    capacity_bytes INTEGER,
    free_bytes INTEGER,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_storage_pools_host ON vm_storage_pools(org_id, host_id);
CREATE INDEX IF NOT EXISTS idx_vm_storage_pools_shared ON vm_storage_pools(org_id, shared_key);

CREATE TABLE IF NOT EXISTS vm_networks (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    host_id TEXT,
    kind TEXT NOT NULL,
    display_name TEXT NOT NULL,
    config_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_networks_host ON vm_networks(org_id, host_id);

CREATE TABLE IF NOT EXISTS vm_images (
    id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    display_name TEXT NOT NULL,
    os_family TEXT NOT NULL DEFAULT '',
    os_variant TEXT NOT NULL DEFAULT '',
    arch TEXT NOT NULL DEFAULT '',
    source_url TEXT,
    sha256 TEXT,
    size_bytes INTEGER,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_images_org ON vm_images(org_id, kind);

-- Where a catalog image actually sits on a given host; the download itself is
-- a job on the owner node.
CREATE TABLE IF NOT EXISTS vm_image_locations (
    image_id TEXT NOT NULL,
    host_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    pool_id TEXT,
    volume_ref TEXT,
    state TEXT NOT NULL,
    size_bytes INTEGER,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    PRIMARY KEY (image_id, host_id)
);
CREATE INDEX IF NOT EXISTS idx_vm_image_locations_host ON vm_image_locations(org_id, host_id);

-- Per environment from here down: every query of these tables is
-- `WHERE instance_id = ? AND org_id = ?`, and the indexes are built for it.
CREATE TABLE IF NOT EXISTS vm_host_grants (
    instance_id TEXT NOT NULL,
    host_id TEXT NOT NULL,
    subject_kind TEXT NOT NULL CHECK(subject_kind IN ('user','group')),
    subject_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('view','deploy','manage')),
    granted_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    PRIMARY KEY (instance_id, host_id, subject_kind, subject_id)
);
CREATE INDEX IF NOT EXISTS idx_vm_host_grants_subject
    ON vm_host_grants(instance_id, org_id, subject_kind, subject_id);

CREATE TABLE IF NOT EXISTS vm_instance_settings (
    instance_id TEXT NOT NULL,
    key TEXT NOT NULL,
    org_id TEXT NOT NULL,
    value TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    PRIMARY KEY (instance_id, key)
);
CREATE INDEX IF NOT EXISTS idx_vm_instance_settings_org
    ON vm_instance_settings(instance_id, org_id);

CREATE TABLE IF NOT EXISTS vm_guests (
    id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    host_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('vm','container','system_container')),
    engine TEXT NOT NULL,
    name TEXT NOT NULL,
    external_ref TEXT,
    spec_json TEXT NOT NULL DEFAULT '{}',
    desired_state TEXT NOT NULL,
    observed_state TEXT NOT NULL,
    observed_at TEXT,
    is_template INTEGER NOT NULL DEFAULT 0,
    template_of TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    owner_user_id TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    autostart_order INTEGER,
    autostart_delay_s INTEGER,
    deleted_at TEXT,
    delete_expires_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_guests_instance ON vm_guests(instance_id, org_id, host_id);
CREATE INDEX IF NOT EXISTS idx_vm_guests_name ON vm_guests(instance_id, org_id, name);
CREATE INDEX IF NOT EXISTS idx_vm_guests_deleted ON vm_guests(instance_id, org_id, delete_expires_at);

CREATE TABLE IF NOT EXISTS vm_guest_members (
    guest_id TEXT NOT NULL,
    subject_kind TEXT NOT NULL CHECK(subject_kind IN ('user','group')),
    subject_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('owner','operator','viewer')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    PRIMARY KEY (guest_id, subject_kind, subject_id)
);
CREATE INDEX IF NOT EXISTS idx_vm_guest_members_subject
    ON vm_guest_members(instance_id, org_id, subject_kind, subject_id);

CREATE TABLE IF NOT EXISTS vm_guest_disks (
    id TEXT PRIMARY KEY,
    guest_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    pool_id TEXT NOT NULL,
    volume_ref TEXT NOT NULL,
    bus TEXT NOT NULL,
    format TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    boot_order INTEGER,
    readonly INTEGER NOT NULL DEFAULT 0,
    base_image_id TEXT,
    retained_until TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_guest_disks_guest
    ON vm_guest_disks(instance_id, org_id, guest_id);

CREATE TABLE IF NOT EXISTS vm_guest_nics (
    id TEXT PRIMARY KEY,
    guest_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    network_id TEXT NOT NULL,
    model TEXT NOT NULL,
    mac TEXT,
    bandwidth_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_guest_nics_guest
    ON vm_guest_nics(instance_id, org_id, guest_id);

CREATE TABLE IF NOT EXISTS vm_guest_devices (
    id TEXT PRIMARY KEY,
    guest_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    address TEXT NOT NULL,
    config_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_guest_devices_guest
    ON vm_guest_devices(instance_id, org_id, guest_id);

CREATE TABLE IF NOT EXISTS vm_snapshots (
    id TEXT PRIMARY KEY,
    guest_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    name TEXT NOT NULL,
    parent_id TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('external_disk','internal','storage_clone')),
    has_memory INTEGER NOT NULL DEFAULT 0,
    consistency TEXT NOT NULL,
    safety TEXT NOT NULL,
    expires_at TEXT,
    size_bytes INTEGER,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_snapshots_guest
    ON vm_snapshots(instance_id, org_id, guest_id);

CREATE TABLE IF NOT EXISTS vm_jobs (
    id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    guest_id TEXT,
    source_host_id TEXT,
    target_host_id TEXT,
    owner_node_id TEXT NOT NULL,
    state TEXT NOT NULL,
    progress_pct INTEGER,
    phase TEXT NOT NULL DEFAULT '',
    steps_json TEXT NOT NULL DEFAULT '[]',
    cancel_semantics TEXT NOT NULL,
    resume_after_restart INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    started_at TEXT,
    finished_at TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vm_jobs_state ON vm_jobs(instance_id, org_id, state);
CREATE INDEX IF NOT EXISTS idx_vm_jobs_guest ON vm_jobs(instance_id, org_id, guest_id);

CREATE TABLE IF NOT EXISTS vm_tags (
    instance_id TEXT NOT NULL,
    name TEXT NOT NULL,
    org_id TEXT NOT NULL,
    color TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    PRIMARY KEY (instance_id, name)
);
CREATE INDEX IF NOT EXISTS idx_vm_tags_org ON vm_tags(instance_id, org_id);
"#;

// Hardware CAPACITY of a host: how many cores, how much memory, how much disk.
// It belongs in the REPLICATED registry because it is the shape of the machine
// - it changes when somebody opens the case - and every node has to size a
// guest against a host it does not own. Asking the owner over the mesh for a
// number that moves twice a year would be a round trip per rendered host card.
//
// USAGE (`cpu_used_pct`, `ram_used_bytes`, `storage_used_bytes`) is deliberately
// NOT here and never will be: it moves every second, so a ledger row per sample
// would replicate a number that is already stale when it lands. It rides the
// heartbeat instead (`PeerVirtInfo`, plan §18).
//
// NULL means "not probed yet", which is not the same as zero: a host whose probe
// has not run must not render as a machine with no memory at all.
const TENTAVM_HOST_CAPACITY: &str = r#"
ALTER TABLE vm_hosts ADD COLUMN cpu_cores INTEGER;
ALTER TABLE vm_hosts ADD COLUMN ram_bytes INTEGER;
ALTER TABLE vm_hosts ADD COLUMN storage_bytes INTEGER;
"#;

// "Poproś administratora" (P00, plan §17.4), and the shape is the whole design.
//
// TWO tables, both APPEND-ONLY, because the alternative does not converge. A
// single mutable row with a `state` column loses under LWW the moment two
// administrators decide at once: one node ends `approved` with a grant written,
// the other `rejected` with none, and no ledger ever reconciles them. That is a
// split of the authorization itself, not a cosmetic difference.
//
//   vm_access_requests   written once, never updated. It has no `state`, no
//                        `decided_by`, no `decided_at`, no `decision_note`:
//                        there is nothing on it for a later write to rewrite,
//                        so the audit cannot be edited and the request text an
//                        administrator read cannot change under them.
//   vm_access_decisions  one row per administrator per request, never updated.
//
// The state is a FUNCTION of the decision set: `rejected` if any decision
// rejects, else `approved` if any approves, else `expired` past the term, else
// `pending`. That is a join-semilattice - order-independent, clock-independent,
// and never regressing - so every node folds the same answer whatever order the
// operations arrive in. Rejection wins over approval deliberately: the two
// alternatives ("earliest decision wins", "highest HLC wins") both read a clock,
// and the HLC skew ceiling is an open problem (step 17), so a node with a clock
// from the past would win every decision it ever minted.
//
// `requested_at` is in the primary key, and `attempt` - a counter derived from
// local state - deliberately is not: two nodes would compute the same counter
// for two different re-requests and collide, and retention pruning decided rows
// would make the counter go DOWN. Every click is a new row with its own key.
//
// `vm_host_grants` gains `source` and `request_id` because an approved
// `host_role` request PRODUCES a grant, and that grant is computed from the
// decision set rather than written by whoever clicked. A computed row has to be
// distinguishable from one an administrator typed into the H06 matrix: the
// matrix may not edit a computed row, and a rejection arriving later must be
// able to take one away.
const TENTAVM_ACCESS_REQUESTS: &str = r#"
CREATE TABLE IF NOT EXISTS vm_access_requests (
    id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    scope TEXT NOT NULL CHECK(scope IN ('instance_create','host_role')),
    host_id TEXT,
    -- Nullable AND constrained by one clause. A NULL membership test yields
    -- NULL, and SQLite fails a CHECK only when it evaluates to FALSE, so this
    -- accepts NULL for an 'instance_create' request and rejects any word
    -- outside the set. Measured, not assumed.
    --
    -- Spelling it with an explicit `role IS NULL OR ...` would mean the same
    -- and would break `declared_enums_match_the_schema`, which recognises a
    -- declared set by its exact rendering and counts the membership tests of
    -- the whole table. That test is what keeps `RegistryTable.enum_columns` and
    -- this DDL from drifting apart, so the DDL is written the way it reads it.
    -- (For the same reason this comment avoids writing a membership test out:
    -- `sqlite_master.sql` keeps comments, and the counter would count them.)
    role TEXT CHECK(role IN ('view','deploy','manage')),
    reason TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    requested_at TEXT NOT NULL,
    -- The key component, and NOT `requested_at`. Both were tried and the
    -- difference is a measured bug, not a preference: `requested_at` is RFC 3339
    -- with seconds precision, so a second request in the same second as the
    -- first collided on the primary key -- and after a decision, filing again
    -- IS the documented flow. This is the sync HLC as `<wall>.<logical>.<node>`,
    -- which is unique per write on any node and independent of anything the
    -- node counts locally (the `attempt` counter W5 rejects). `requested_at`
    -- stays for display and ordering, where seconds are the right resolution.
    requested_seq TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    owner_node_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL,
    CHECK ((scope = 'host_role'       AND host_id IS NOT NULL AND role IS NOT NULL)
        OR (scope = 'instance_create' AND host_id IS NULL     AND role IS NULL))
);

-- The inbox asks for "open requests", which after the design above is
-- `expires_at > ?` with no decision row -- so the term is what the index has to
-- order by. The `(state, requested_at)` index of the original sketch indexed a
-- column that no longer exists.
CREATE INDEX IF NOT EXISTS idx_vm_access_requests_open
    ON vm_access_requests(instance_id, org_id, expires_at DESC);
CREATE INDEX IF NOT EXISTS idx_vm_access_requests_subject
    ON vm_access_requests(instance_id, org_id, requested_by, requested_at DESC);

CREATE TABLE IF NOT EXISTS vm_access_decisions (
    id TEXT PRIMARY KEY,
    request_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    org_id TEXT NOT NULL,
    decision TEXT NOT NULL CHECK(decision IN ('approve','reject')),
    note TEXT NOT NULL DEFAULT '',
    decided_by TEXT NOT NULL,
    decided_at TEXT NOT NULL,
    -- Same reason as `requested_seq`: two administrators deciding within one
    -- second must produce two rows, not a primary-key collision.
    decided_seq TEXT NOT NULL,
    owner_node_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_node TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_vm_access_decisions_request
    ON vm_access_decisions(request_id);

ALTER TABLE vm_host_grants ADD COLUMN source TEXT NOT NULL DEFAULT 'grant_editor'
    CHECK(source IN ('grant_editor','access_request'));
ALTER TABLE vm_host_grants ADD COLUMN request_id TEXT;
"#;

// `node_kind` is a self-declared device hint and nothing more: every node writes
// its own row, so it can never carry authority. Which nodes may act for the
// organization is therefore a separate, explicit flag that only an already-
// operator node (or the local admin, on this node) can move - one replicated
// list instead of a guess derived from a device type.
const SYNC_NODES_OPERATOR: &str = r#"
ALTER TABLE sync_nodes ADD COLUMN operator INTEGER NOT NULL DEFAULT 0
    CHECK(operator IN (0, 1));
CREATE INDEX IF NOT EXISTS idx_sync_nodes_operator ON sync_nodes(operator)
    WHERE operator = 1;
"#;

// The legacy `users` table (F1a auth) is dead weight: dashboard login,
// session identity and every FK go through `user_accounts` (F2). v38/v56
// still read `users` to backfill memberships / flip identity on upgrading
// installs, so it must survive those migrations - this final step drops it
// once they have run. Fresh installs create it in INITIAL_SCHEMA, exercise
// the historical migrations, then drop it here. No runtime code references
// it after this point.
const DROP_LEGACY_USERS_TABLE: &str = "DROP TABLE IF EXISTS users;";

// =============================================================================
// v56 - core identity INTEGER -> TEXT UUID migration
// =============================================================================
//
// The five core identity tables (`flows`, `flow_model_bindings`,
// `flow_versions`, `user_accounts`, `user_groups`) historically used INTEGER
// AUTOINCREMENT primary keys. Decentralized sync requires globally-unique,
// collision-free identifiers, so this migration rewrites each PK to a TEXT
// UUIDv4 and remaps EVERY dependent FK / identity column accordingly.
//
// The remap is driven by `child_remaps()` - the single source of truth shared
// with the schema guard test, so a forgotten child column cannot silently drift.
// Each child column is rewritten through the same old_int -> new_uuid map that
// was applied to its parent's PK, keeping referential integrity intact.

/// One child column that references a core identity table by its old INTEGER id
/// and must be rewritten to the parent's new UUID.
struct ChildRemap {
    /// Child table holding the FK / identity column.
    table: &'static str,
    /// FK / identity column inside `table`.
    column: &'static str,
    /// Identity table whose PK map drives the rewrite.
    parent: IdentityTable,
}

/// Parent identity tables that appear as a remap target for a child column.
/// `flow_model_bindings` and `flow_versions` also flip to UUID PKs but no other
/// table references them, so they are not selectable parents here - their PK
/// rebuild is invoked directly.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IdentityTable {
    Flows,
    UserAccounts,
    UserGroups,
}

impl IdentityTable {
    fn table_name(self) -> &'static str {
        match self {
            Self::Flows => "flows",
            Self::UserAccounts => "user_accounts",
            Self::UserGroups => "user_groups",
        }
    }
}

/// Exhaustive FK closure: every child column that references one of the five
/// core identity tables. Source of truth for both the migration remap and the
/// `INITIAL_SCHEMA` allowlist guard. A column referencing `user_accounts` or
/// `user_groups` is included even when no SQL-level `REFERENCES` clause exists
/// (several user-attribution columns were declared without a constraint).
fn child_remaps() -> Vec<ChildRemap> {
    use IdentityTable::*;
    let f = |table, column, parent| ChildRemap {
        table,
        column,
        parent,
    };
    vec![
        // -- references to flows(id) --
        f("flow_versions", "flow_id", Flows),
        f("flow_model_bindings", "flow_id", Flows),
        f("flow_executions", "flow_id", Flows),
        f("flow_invocations", "flow_id", Flows),
        f("compliance_ai_events", "flow_id", Flows),
        // -- references to user_accounts(id) --
        f("coding_agent_account_grants", "user_id", UserAccounts),
        f("coding_agent_account_grants", "granted_by", UserAccounts),
        f("coding_agent_session_owners", "user_id", UserAccounts),
        f("api_keys", "owner_user_id", UserAccounts),
        f("addon_secrets", "user_id", UserAccounts),
        f("audit_log", "user_id", UserAccounts),
        f("addon_config", "updated_by", UserAccounts),
        f("addon_permissions", "updated_by", UserAccounts),
        f("addon_permission_defaults", "updated_by", UserAccounts),
        f("addon_visibility", "updated_by", UserAccounts),
        f("addon_oauth_config", "updated_by", UserAccounts),
        f("addon_network_config", "updated_by", UserAccounts),
        f("addon_instances", "created_by", UserAccounts),
        f("addon_network_rules", "approved_by", UserAccounts),
        f("oauth_pending_states", "user_id", UserAccounts),
        f("user_oauth_accounts", "user_id", UserAccounts),
        f("meeting_settings", "user_id", UserAccounts),
        f("meeting_sessions", "owner_user_id", UserAccounts),
        f("deployments", "user_id", UserAccounts),
        f("scheduled_jobs", "created_by_user_id", UserAccounts),
        f("sync_nodes", "owner_user_id", UserAccounts),
        f("user_identity_keys", "user_id", UserAccounts),
        f("node_user_assignments", "user_id", UserAccounts),
        f("node_user_assignments", "created_by", UserAccounts),
        f("sync_user_org_profiles", "user_id", UserAccounts),
        f("sync_user_org_profiles", "manager_user_id", UserAccounts),
        f("sync_resource_acl", "owner_user_id", UserAccounts),
        f("sync_resource_acl", "assigned_user_id", UserAccounts),
        f("sync_resource_acl", "manager_user_id", UserAccounts),
        // -- shared map (169): who created the place / the reconstruction --
        f("map_sites", "created_by", UserAccounts),
        f("map_scenes", "created_by", UserAccounts),
        f("map_device_placements", "set_by", UserAccounts),
        // -- org structure (180): who holds a position, who proposed and who approved a reorganization --
        f("org_assignments", "user_id", UserAccounts),
        f("org_change_sets", "author_user_id", UserAccounts),
        f("org_change_sets", "approver_user_id", UserAccounts),
        // -- org structure (181): who is covered, who covers, who was away --
        f("org_deputies", "user_id", UserAccounts),
        f("org_deputies", "deputy_user_id", UserAccounts),
        f("org_deputies", "created_by", UserAccounts),
        f("org_absences", "user_id", UserAccounts),
        f("org_absences", "created_by", UserAccounts),
        // -- org structure (251): whose photo, who set it, whose unsaved draft --
        f("org_person_photos", "user_id", UserAccounts),
        f("org_person_photos", "updated_by", UserAccounts),
        f("meeting_note_attendees", "user_id", UserAccounts),
        f("org_structure_drafts", "user_id", UserAccounts),
        // -- org structure (182): who handed work over, from whom, to whom --
        f("org_handovers", "user_id", UserAccounts),
        f("org_handovers", "created_by", UserAccounts),
        f("org_handover_items", "from_user_id", UserAccounts),
        f("org_handover_items", "taker_user_id", UserAccounts),
        f("sync_explicit_shares", "granted_by", UserAccounts),
        f(
            "__tentaflow_core_sync_captures",
            "actor_user_id",
            UserAccounts,
        ),
        f(
            "__tentaflow_kv_sync_captures",
            "actor_user_id",
            UserAccounts,
        ),
        f(
            "__tentaflow_blob_sync_captures",
            "actor_user_id",
            UserAccounts,
        ),
        f(
            "compliance_processing_activities",
            "owner_user_id",
            UserAccounts,
        ),
        f("compliance_breach_incidents", "owner_user_id", UserAccounts),
        f("meeting_note_attendees", "user_id", UserAccounts),
        f("compliance_legal_holds", "created_by_user_id", UserAccounts),
        f(
            "compliance_legal_holds",
            "released_by_user_id",
            UserAccounts,
        ),
        f("compliance_documents", "created_by_user_id", UserAccounts),
        f("compliance_ai_events", "user_id", UserAccounts),
        f(
            "compliance_dsar_requests",
            "handled_by_user_id",
            UserAccounts,
        ),
        f("compliance_dpia_records", "owner_user_id", UserAccounts),
        f(
            "compliance_breach_incidents",
            "created_by_user_id",
            UserAccounts,
        ),
        // -- references to user_groups(id) --
        f("sso_providers", "default_group_id", UserGroups),
        f("addon_visibility", "group_id", UserGroups),
        f("sync_exclusions", "group_id", UserGroups),
        // -- polymorphic subject columns (user OR group, by subject_type) --
        // One remap per subject kind: the user-typed rows resolve against the
        // user map, the group-typed rows against the group map.
        f("addon_permissions", "subject_id", UserAccounts),
        f("addon_permissions", "subject_id", UserGroups),
        f("resource_permissions", "subject_id", UserAccounts),
        f("resource_permissions", "subject_id", UserGroups),
        // -- composite member table: both columns flip --
        f("group_members", "group_id", UserGroups),
        f("group_members", "user_id", UserAccounts),
    ]
}

/// INTEGER columns that match the FK naming pattern but intentionally stay
/// INTEGER because they reference a table whose PK is NOT migrated in this step
/// (services, voice_profiles, meeting_sessions, model_aliases) or are a local
/// surrogate / payload value, not a core-identity FK.
#[cfg(test)]
struct IntentionalLocalInteger {
    table: &'static str,
    column: &'static str,
    /// WHY this column is exempt.
    reason: &'static str,
}

#[cfg(test)]
fn intentionally_local_integers() -> Vec<IntentionalLocalInteger> {
    let l = |table, column, reason| IntentionalLocalInteger {
        table,
        column,
        reason,
    };
    vec![
        l(
            "meeting_transcripts",
            "profile_id",
            "references voice_profiles(id), which stays INTEGER",
        ),
        l(
            "model_alias_visibility",
            "updated_by_user_id",
            "model_aliases subtree retains legacy INTEGER user attribution; no FK, audit-only",
        ),
        l(
            "model_alias_consumers",
            "granted_by_user_id",
            "model_aliases subtree audit-only user attribution, no FK constraint",
        ),
        l(
            "model_visibility",
            "updated_by_user_id",
            "model_aliases subtree audit-only user attribution, no FK constraint",
        ),
        l(
            "model_consumers",
            "granted_by_user_id",
            "model_aliases subtree audit-only user attribution, no FK constraint",
        ),
        l(
            "addon_uses_alias",
            "grant_decided_by_user_id",
            "model_aliases subtree audit-only user attribution, no FK constraint",
        ),
        l(
            "addon_uses_model",
            "grant_decided_by_user_id",
            "model_aliases subtree audit-only user attribution, no FK constraint",
        ),
        l(
            "alias_calls",
            "caller_user_id",
            "model_aliases call-log user attribution, no FK constraint",
        ),
        l(
            "model_alias_changes",
            "changed_by_user_id",
            "model_aliases change-log user attribution, no FK constraint",
        ),
        l(
            "model_visibility_changes",
            "changed_by_user_id",
            "model access change-log user attribution, no FK constraint",
        ),
        l(
            "deployments",
            "target_service_id",
            "references services(id), which stays INTEGER",
        ),
        l(
            "service_aliases",
            "target_service_id",
            "references services(id), which stays INTEGER",
        ),
        l(
            "model_registry",
            "service_id",
            "references services(id), which stays INTEGER",
        ),
    ]
}

/// Columns matching the FK naming pattern that are already TEXT but are NOT a
/// core-identity (user/group/flow) FK: free-text attribution, composite-FK user
/// references, or FKs to other TEXT-PK tables. Listed so the guard does not flag
/// them. Each entry documents WHY it is not a core-identity remap target.
#[cfg(test)]
struct IntentionalTextNonIdentity {
    table: &'static str,
    column: &'static str,
    reason: &'static str,
}

#[cfg(test)]
fn intentionally_text_non_identity() -> Vec<IntentionalTextNonIdentity> {
    let t = |table, column, reason| IntentionalTextNonIdentity {
        table,
        column,
        reason,
    };
    vec![
        t(
            "tables_collections",
            "created_by",
            "created by v267, long after the v56 identity flip: TEXT user_accounts(id) of whoever \
             made the collection, never an integer id",
        ),
        t(
            "tables_saved_queries",
            "user_id",
            "created by v267, long after the v56 identity flip: TEXT user_accounts(id) FK from \
             the start, never an integer id",
        ),
        t(
            "login_sessions",
            "user_id",
            "created by v262, long after the v56 identity flip: TEXT user_accounts(id) FK from \
             the start, never an integer id",
        ),
        t(
            "meeting_note_attendees",
            "user_id",
            "created by v244, long after the v56 identity flip: TEXT user_accounts(id) FK from \
             the start, never an integer id",
        ),
        t(
            "external_services",
            "created_by",
            "created long after the v56 identity flip: free-text audit attribution \
             of the creating user, no FK, never an integer id",
        ),
        t(
            "external_service_secrets",
            "updated_by",
            "created long after the v56 identity flip: free-text audit attribution \
             of the editing user, no FK, never an integer id",
        ),
        t(
            "service_sla_policies",
            "updated_by",
            "created by v211, long after the v56 identity flip: free-text audit attribution \
             of the editing user, no FK, never an integer id",
        ),
        t(
            "flow_invocations",
            "actor_user_id",
            "TEXT user_accounts(id) FK (enforced by foreign_key_check); legacy rows \
             held stringified-INTEGER session ids, value-remapped in place by v56 \
             (remap_text_int_column) - resolvable ids -> UUID, unknown -> NULL so \
             the enforced FK stays satisfied; not a rebuilt table",
        ),
        t(
            "org_memberships",
            "user_id",
            "already TEXT (CAST(id AS TEXT)); remapped in place by v56, not a rebuilt table",
        ),
        t(
            "org_memberships",
            "granted_by",
            "free-text grantor marker ('system' / admin id), not a user_accounts FK",
        ),
        t(
            "trusted_nodes",
            "approved_by",
            "free-text approver label, no user_accounts FK",
        ),
        t(
            "role_catalog",
            "created_by",
            "free-text creator marker, no user_accounts FK",
        ),
        t(
            "flow_versions",
            "created_by",
            "free-text author marker on the version snapshot, no user_accounts FK",
        ),
        t(
            "prompts",
            "updated_by",
            "last author of the text, synced with the prompt to servers that may not hold the \
             account, and kept when the account is removed, so no user_accounts FK",
        ),
        t(
            "prompt_versions",
            "created_by",
            "author of a version, synced and kept like prompts.updated_by",
        ),
        t(
            "model_events",
            "actor_id",
            "person in the history of a model, synced with it and kept when the account is \
             removed, so no user_accounts FK",
        ),
        t(
            "bus_topics",
            "created_by",
            "author marker (user id or `api_key:<uid>`), synced with the topic to nodes \
             that may not hold the account, so no user_accounts FK",
        ),
        t(
            "bpmn_incident_notices",
            "user_id",
            "TEXT recipient born in v208 (the instance initiator or the definition owner); no \
             user_accounts FK, so a purged account never blocks the notice, and an inactive \
             one is settled without a push",
        ),
        t(
            "bpmn_task_people",
            "user_id",
            "TEXT person of a task (v252); what they answered is part of the case and outlives \
             the account, and a closed account holds no place",
        ),
        t(
            "bpmn_task_people",
            "covering_user_id",
            "TEXT id of the person a deputy stood in for (v252), kept with the answer",
        ),
        t(
            "bpmn_task_log",
            "user_id",
            "TEXT id of who did what with a task (v252); the history outlives the account",
        ),
        t(
            "bpmn_task_notices",
            "user_id",
            "TEXT recipient born in v252; no user_accounts FK, so a purged account never blocks \
             the notice, and an inactive one is settled without a push",
        ),
        t(
            "app_form_records",
            "author_user_id",
            "TEXT author of an application record (v253); the record belongs to the organization \
             and outlives the account",
        ),
        t(
            "app_form_comments",
            "user_id",
            "TEXT author of a comment (v253); part of the record, outlives the account",
        ),
        t(
            "app_form_log",
            "user_id",
            "TEXT id of who did what with a record (v253); the history outlives the account",
        ),
        t(
            "legal_documents",
            "generated_by_user_id",
            "author kept as plain TEXT: a document outlives the account and the membership \
             of who generated it (v237 dropped the FK to org_memberships)",
        ),
        t(
            "sync_explicit_shares",
            "subject_id",
            "polymorphic user|node id stored as free TEXT (subject_type discriminator)",
        ),
        t(
            "skills",
            "created_by",
            "creator provenance marker born TEXT in v63 (post-flip, never held an \
             INTEGER id); nullable, no declared user_accounts FK - synced rows may \
             reference an account the receiving node has not materialized yet",
        ),
        t(
            "skill_curator_snapshots",
            "created_by",
            "creator provenance marker born TEXT (post-flip, never held an INTEGER \
             id); nullable, no user_accounts FK. Node-local maintenance audit trail, \
             not synced, so it never needs the identity remap",
        ),
        t(
            "camera_grants",
            "created_by",
            "granting ADDON id (e.g. 'go2'), not a user_accounts FK; born TEXT in \
             v81 (post-flip), never held an INTEGER id",
        ),
        t(
            "api_keys",
            "subject_id",
            "polymorphic user|group id discriminated by key_type (NULL for 'general'), \
             not a single-table FK; born TEXT in v82 (rows wiped on the rebuild, \
             never held an INTEGER id)",
        ),
        t(
            "model_metrics_rollup",
            "user_id",
            "metrics-rollup key born TEXT in v102 (post-flip, never held an INTEGER id); \
             no declared user_accounts FK - synced rollup rows may reference an account \
             a receiving node has not materialized yet (same rationale as token_usage_daily)",
        ),
        t(
            "token_usage_daily",
            "user_id",
            "usage-counter key born TEXT in v86 (post-flip, never held an INTEGER id); \
             no declared user_accounts FK - synced metric rows may reference an account \
             a receiving node has not materialized yet",
        ),
        t(
            "token_quota",
            "subject_id",
            "polymorphic quota subject discriminated by scope_type (NULL for org-wide), \
             not a single-table FK; born TEXT in v86 (post-flip, never held an INTEGER id)",
        ),
        t(
            "agents",
            "flow_id",
            "agent harness flow id (flows.id is TEXT UUID); born TEXT in v64, no declared \
             FK so the agent row can sync ahead of (or independently of) the flow row",
        ),
        t(
            "meeting_sessions",
            "flow_id",
            "meeting pipeline flow id (flows.id is TEXT UUID); born TEXT in v131 \
             (post-flip, never held an INTEGER id), no declared FK so a session row \
             keeps its recorded pipeline even if the flow is later deleted",
        ),
        t(
            "agent_runs",
            "user_id",
            "run principal born TEXT in v64; runtime row, no declared user_accounts FK - \
             the run survives the account's deletion for audit, and a NULL principal is \
             the unattended-call case (§3.3)",
        ),
        t(
            "agent_runs",
            "actor_user_id",
            "provenance stamp born TEXT in v135 (post-flip, never held an INTEGER id); \
             runtime row, no declared user_accounts FK - like the run principal above, \
             the record of who caused a run outlives the account, and NULL is the \
             meaningful 'service API key with no user behind it' case (§2.5)",
        ),
        t(
            "flow_executions",
            "actor_user_id",
            "provenance stamp born TEXT in v135 (post-flip, never held an INTEGER id); \
             runtime log row, no declared user_accounts FK - the execution history must \
             not be cascaded away with an account, and NULL is the 'service API key with \
             no user behind it' case (§2.5)",
        ),
        t(
            "compliance_data_subjects",
            "subject_id",
            "PK of compliance_data_subjects (TEXT UUID), a data-subject, not a platform user",
        ),
        t(
            "compliance_data_subject_links",
            "subject_id",
            "FK to compliance_data_subjects(subject_id), not user_accounts",
        ),
        t(
            "compliance_consent_records",
            "subject_id",
            "FK to compliance_data_subjects(subject_id), not user_accounts",
        ),
        t(
            "compliance_dsar_requests",
            "subject_id",
            "FK to compliance_data_subjects(subject_id), not user_accounts",
        ),
        // Code Studio (v125). Every column below was born TEXT long after the
        // identity flip and carries no declared user_accounts FK ON PURPOSE:
        // the registry is synchronized across the org, so a workspace row can
        // reach a node that has not materialized the referenced account yet -
        // the same rationale as token_usage_daily.
        t(
            "code_workspaces",
            "owner_user_id",
            "workspace owner born TEXT in v125 (post-flip); no declared user_accounts FK \
             because the registry syncs across nodes that may not hold the account yet",
        ),
        t(
            "code_workspace_members",
            "user_id",
            "membership principal born TEXT in v125 (post-flip); no declared FK for the \
             same cross-node reason as the owner column",
        ),
        t(
            "code_workspace_creator_grants",
            "user_id",
            "grantee of the create-workspace right, born TEXT in v125 (post-flip); \
             org-scoped and synchronized, so no declared user_accounts FK",
        ),
        t(
            "code_workspace_creator_grants",
            "granted_by",
            "attribution of who granted the right; kept for audit even after the \
             granting account is deleted, so it is free text rather than an FK",
        ),
        t(
            "code_workspace_allowlist",
            "created_by",
            "attribution of the standing permission; kept for audit after the account \
             is gone, so it is deliberately not an FK",
        ),
        // TentaVM registry (v139). Born TEXT after the identity flip and, like
        // the Code Studio registry, deliberately without declared
        // user_accounts FKs: these rows replicate to nodes that may not hold
        // the referenced account yet, and the attribution columns must survive
        // the deletion of the account they name.
        t(
            "vm_connector_secret_grants",
            "granted_by",
            "attribution of who handed a node the sealed connector secret; kept for \
             audit after the granting account is gone",
        ),
        t(
            "vm_host_grants",
            "subject_id",
            "user OR group id, discriminated by subject_kind, so it cannot be an FK to \
             either table; the registry also syncs ahead of the principal",
        ),
        t(
            "vm_host_grants",
            "granted_by",
            "attribution of who granted the host role; kept for audit after the \
             granting account is gone",
        ),
        t(
            "vm_guest_members",
            "subject_id",
            "user OR group id, discriminated by subject_kind, so it cannot be an FK to \
             either table",
        ),
        t(
            "vm_guests",
            "owner_user_id",
            "machine owner born TEXT in v139; no declared user_accounts FK because the \
             registry syncs across nodes that may not hold the account yet",
        ),
        t(
            "vm_jobs",
            "created_by",
            "attribution of who started the job; a job history must outlive the account \
             that started it",
        ),
        // Still in this list because `bus_groups` is still in this database:
        // the table's destination is the per-instance `tentabus.db`
        // (`bus::db`), but until W4 gives the bus a handle on it, migration
        // v146 keeps the table here - see `BUS_GROUPS_UNTIL_INSTANCE_DB`.
        // W4 deletes that step and this entry together.
        t(
            "bus_groups",
            "group_id",
            "TentaBus consumer-group identifier (PLAN.md §7.1); own-generated PK on \
             this table, matches the `group_id` naming pattern used for the unrelated \
             user_groups(id) FK by coincidence, born TEXT in v141 (post-flip), no \
             user_groups FK",
        ),
        t(
            "bus_field_policies",
            "subject_id",
            "polymorphic user id | the '*' wildcard sentinel, discriminated by \
             subject_type ('user'|'group'|'addon'|'api_key'|'any'); no declared user_accounts FK - like \
             token_quota.subject_id, born TEXT in v143 (post-flip, never held an \
             INTEGER id), and the '*' sentinel could never satisfy a real FK anyway \
             (see SUM/tentabus/POLITYKI-POL.md)",
        ),
        t(
            "s3_access_keys",
            "user_id",
            "the user an S3 key acts as, born TEXT in v223; no declared user_accounts FK - \
             mesh-materialized rows must tolerate arriving before their account \
             (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md section 6.2)",
        ),
        t(
            "s3_access_keys",
            "created_by",
            "attribution of who created the S3 key, born TEXT in v223; no declared \
             user_accounts FK, same reason as s3_access_keys.user_id",
        ),
        t(
            "bus_bridges",
            "created_by",
            "attribution of who created the bridge, born TEXT in v216; no declared \
             user_accounts FK - mesh-materialized rows must tolerate arriving before \
             their org bookkeeping (SUM/tentabus/PLAN-M5-MOSTKI.md section 13)",
        ),
        t(
            "bus_bridge_secrets",
            "updated_by",
            "attribution of who set the secret, born TEXT in v216; local-only row kept \
             for audit after the account is gone, so it is not an FK",
        ),
        t(
            "bus_schema_subjects",
            "created_by",
            "registration attribution, born TEXT in v144 (post-flip, never held an \
             INTEGER id); no declared user_accounts FK - mesh-materialized rows must \
             tolerate arriving before their org bookkeeping (SUM/tentabus/PLAN-F3.md §2)",
        ),
        t(
            "bus_schema_versions",
            "created_by",
            "registration attribution, born TEXT in v144 (post-flip, never held an \
             INTEGER id); no declared user_accounts FK, same rationale as \
             bus_schema_subjects.created_by",
        ),
        // Agent provider accounts (v156). All five born TEXT, post-flip, and
        // none carries a declared FK for the reason spelled out above
        // `PROVIDER_ACCOUNTS`: these tables replicate, and a row may name a
        // user or a node the receiving node has not materialized yet.
        t(
            "provider_accounts",
            "owner_user_id",
            "owner of a scope='user' account, NULL for a global one; born TEXT in \
             v156, no declared user_accounts FK because the account replicates ahead \
             of the account bookkeeping on a receiving node",
        ),
        t(
            "provider_accounts",
            "created_by",
            "attribution of who added the account; an account must outlive the \
             administrator who created it",
        ),
        t(
            "provider_account_grants",
            "subject_id",
            "polymorphic user id | group id | '' for the whole organisation, \
             discriminated by subject_type; born TEXT in v156, so it could never be a \
             single-table FK",
        ),
        t(
            "provider_account_grants",
            "granted_by",
            "attribution of who granted the access; the grant outlives the grantor's \
             account, same rationale as vm_host_grants.granted_by",
        ),
        t(
            "provider_account_sessions",
            "user_id",
            "whose session this is; born TEXT in v156, no user_accounts FK - the row \
             is written on the node running the session, which may not hold the \
             account row yet",
        ),
        t(
            "agent_runtime_nodes",
            "updated_by",
            "attribution of the administrator who flipped 'receives accounts'; free \
             text, born TEXT in v156, no user_accounts FK",
        ),
        t(
            "bpmn_definitions",
            "owner_user_id",
            "process owner; the BPMN tables are born TEXT (v183, post-flip) and the owner is checked against user_accounts by the repository, never held an INTEGER id",
        ),
        t(
            "bpmn_instances",
            "initiator_user_id",
            "user who started the instance; born TEXT in v183 and checked by the repository, never held an INTEGER id",
        ),
        t(
            "bpmn_user_tasks",
            "assignee_user_id",
            "user the task is assigned to; born TEXT in v183, never held an INTEGER id",
        ),
        t(
            "bpmn_events",
            "actor_user_id",
            "attribution of the user behind an event; born TEXT in v183, kept after the account row is gone",
        ),
        t(
            "addon_idempotency",
            "user_id",
            "mutation owner stored as TEXT since v234, independent of account deletion",
        ),
        t(
            "bpmn_commands",
            "actor_user_id",
            "idempotency-key owner; born TEXT in v183, never held an INTEGER id",
        ),
        t(
            "bpmn_messages",
            "sender_user_id",
            "message sender that scopes the correlation key; born TEXT in v186, never held an INTEGER id",
        ),
        t(
            "bpmn_signal_emissions",
            "sender_user_id",
            "signal sender recorded with the emission; born TEXT in v194, never held an INTEGER id",
        ),
        t(
            "bpmn_repetition_groups",
            "group_id",
            "repetition group UUID, not a user_groups id; born TEXT in v191",
        ),
        t(
            "bpmn_repetition_occurrences",
            "group_id",
            "repetition group UUID, not a user_groups id; born TEXT in v191",
        ),
        t(
            "bpmn_activity_io_witnesses",
            "group_id",
            "repetition group UUID, not a user_groups id; born TEXT in v199",
        ),
        t(
            "bpmn_service_invocations",
            "flow_id",
            "pinned Flow UUID of the invocation; born TEXT in v198, never held an INTEGER id",
        ),
        t(
            "data_watch_runs",
            "flow_id",
            "flow UUID whose data was measured (flows.id is TEXT UUID); born TEXT in \
             v272, never held an INTEGER id",
        ),
        t(
            "document_files",
            "created_by",
            "born TEXT in v233 (user_accounts UUID of the uploader, audit only, no FK): \
             the row replicates and the uploader may not exist on every node",
        ),
        t(
            "document_brand_kits",
            "updated_by",
            "born TEXT in v233: free-text audit attribution of the editing user, no FK",
        ),
        t(
            "document_purposes",
            "updated_by",
            "born TEXT in v233: free-text audit attribution of the editing user, no FK",
        ),
        t(
            "generated_documents",
            "user_id",
            "born TEXT in v233: user_accounts UUID of the requester, no FK - a file made \
             by a flow run has no user, and the row outlives a deleted account",
        ),
    ]
}

/// Identity columns (the rewritten PKs) for the allowlist guard. Their parent
/// PK becomes TEXT; the guard treats them as migrated.
#[cfg(test)]
fn identity_pk_columns() -> &'static [(&'static str, &'static str)] {
    &[
        ("flows", "id"),
        ("flow_model_bindings", "id"),
        ("flow_versions", "id"),
        ("user_accounts", "id"),
        ("user_groups", "id"),
    ]
}

/// Rewrites the five core identity tables to TEXT UUID PKs and remaps every
/// dependent column. Self-managed: owns the `foreign_keys` pragma and the
/// transaction because the pragma flip is a no-op inside an open transaction.
fn core_identity_int_to_uuid(conn: &Connection, version: i64, name: &str) -> Result<()> {
    // A re-run after a successful prior attempt would find the PKs already TEXT;
    // the version guard in `run` prevents that, but stay defensive: if `flows.id`
    // is already TEXT, this DB was migrated - record the version and return.
    if column_is_text(conn, "flows", "id")? {
        conn.execute(
            "INSERT OR IGNORE INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        return Ok(());
    }

    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;

    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;

        // Phase 1: build the old_int -> new_uuid map for each identity table.
        let flows_map = build_id_map(&tx, "flows")?;
        let bindings_map = build_id_map(&tx, "flow_model_bindings")?;
        let versions_map = build_id_map(&tx, "flow_versions")?;
        let users_map = build_id_map(&tx, "user_accounts")?;
        let groups_map = build_id_map(&tx, "user_groups")?;

        let map_for = |parent: IdentityTable| -> &std::collections::HashMap<i64, String> {
            match parent {
                IdentityTable::Flows => &flows_map,
                IdentityTable::UserAccounts => &users_map,
                IdentityTable::UserGroups => &groups_map,
            }
        };

        // Phase 2: rebuild every child column FIRST while parents still hold
        // their old INTEGER ids (so a child value can still be matched against
        // the parent's pre-rewrite id space via the map). For polymorphic
        // subject_id columns the remap is conditioned on subject_type.
        for remap in child_remaps() {
            // The same allowlist covers user references introduced after this migration.
            if !table_exists(&tx, remap.table)? || !column_exists(&tx, remap.table, remap.column)? {
                continue;
            }
            remap_child_column(&tx, &remap, map_for(remap.parent))?;
        }

        // Phase 3: rewrite each identity table's own PK to TEXT.
        rebuild_flows(&tx, &flows_map)?;
        rebuild_flow_model_bindings(&tx, &bindings_map)?;
        rebuild_flow_versions(&tx, &versions_map)?;
        rebuild_user_accounts(&tx, &users_map)?;
        rebuild_user_groups(&tx, &groups_map)?;

        // org_memberships.user_id is already TEXT (backfilled as CAST(id AS TEXT)
        // by v32/v38). Remap those textual integer values through the same map
        // so memberships keep pointing at the right user.
        if table_exists(&tx, "org_memberships")? {
            remap_text_int_column(
                &tx,
                "org_memberships",
                "user_id",
                &users_map,
                UnresolvedTextInt::Keep,
            )?;
        }

        // flow_invocations.actor_user_id is declared TEXT REFERENCES
        // user_accounts(id), and that FK is enforced by the Phase 4
        // `foreign_key_check` gate. Legacy rows stored the session user id as a
        // stringified INTEGER (the pre-UUID account id). It is a runtime log, so
        // an actor whose account was deleted before the migration cannot abort
        // it: resolvable ids are rewritten to the new UUID, and an id missing
        // from the user map is set to NULL (the column is nullable). Dropping the
        // attribution of an already-deleted actor in a log keeps the enforced FK
        // satisfied - the alternative (a dangling stringified-int) would make
        // foreign_key_check fail.
        if table_exists(&tx, "flow_invocations")? {
            remap_text_int_column(
                &tx,
                "flow_invocations",
                "actor_user_id",
                &users_map,
                UnresolvedTextInt::SetNull,
            )?;
        }

        // On an upgraded DB a value-remapped child column keeps its declared
        // INTEGER affinity even though it now stores UUID text. We deliberately
        // do NOT rebuild it to TEXT: SQLite has dynamic typing, and an INTEGER
        // affinity column stores a UUID string (hex with hyphens) verbatim - the
        // affinity rule only coerces strings that are valid integer literals, and
        // a UUID never is. Rebuilding the table to flip the declared type was
        // over-engineering that risked dropping CHECK / UNIQUE constraints and
        // indexes. The remapped values are correct and FKs resolve, so the
        // INTEGER-affinity-holding-UUID column is left in place. A fresh install
        // declares these columns TEXT (INITIAL_SCHEMA); the resulting asymmetry
        // (fresh=TEXT, upgraded=INTEGER-affinity-holding-UUID) is intentional and
        // safe because affinity does not change the stored bytes.

        // Drop AUTOINCREMENT bookkeeping for the rebuilt tables.
        if table_exists(&tx, "sqlite_sequence")? {
            tx.execute(
                "DELETE FROM sqlite_sequence WHERE name IN \
                 ('flows','flow_model_bindings','flow_versions','user_accounts','user_groups')",
                [],
            )?;
        }

        // Phase 4: referential integrity gate. `foreign_key_check` catches every
        // declared FK; untyped attribution columns (no REFERENCES clause) are
        // scanned manually for orphans.
        let fk_violations = foreign_key_check(&tx)?;
        if !fk_violations.is_empty() {
            anyhow::bail!(
                "core_identity_int_to_uuid: foreign_key_check found {} violation(s): {}",
                fk_violations.len(),
                fk_violations.join("; ")
            );
        }
        scan_untyped_orphans(&tx, &users_map, &groups_map, &flows_map)?;

        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;
            Ok(())
        }
        Err(e) => {
            // Leave a recovery marker. The transaction already rolled back on
            // drop; a later recovery step can detect the half state.
            let _ = conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES \
                 ('migration_phase', ?1)",
                rusqlite::params![format!("core_identity_int_to_uuid:failed:{e}")],
            );
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;
            Err(e)
        }
    }
}

// =============================================================================
// v65 - poszerzenie CHECK scope_kind o 'agent_runs' (Harness §3.3)
// =============================================================================
//
// `compliance_retention_policies.scope_kind` ma zaszyty CHECK z listy 7 zakresow
// (v50). `agent_runs.run_log` bywa danymi osobowymi (wyniki narzedzi CRM/memory),
// wiec dostaje wlasny zakres retencji. Dodanie nowej wartosci do CHECK wymaga
// przebudowy tabeli - `compliance_data_subject_retention` ma do niej FK, wiec
// rebuild idzie z `foreign_keys=OFF` POZA transakcja (jak rebuildy v56), z
// `foreign_key_check` przed commitem. Domyslna polityka 30 dni dla zakresu
// 'agent_runs' jest seedowana przez `compliance::seed_org_compliance_defaults`
// (idempotentnie, na kazdym starcie, ze stalym `retention_policy_id`). Sam job
// czyszczacy (purge `run_log`/`prompt`/`result` po terminie) to faza 6/7.
fn widen_retention_scope_for_agent_runs(conn: &Connection, version: i64, name: &str) -> Result<()> {
    // Defensive idempotency: a re-run after success would find the widened CHECK
    // already in place. Detect it by attempting a no-op insert of the new value
    // into a probe and rolling back; simpler: read the table SQL and short-circuit.
    let already_widened: bool = conn
        .query_row(
            "SELECT instr(sql, 'agent_runs') > 0 FROM sqlite_master \
             WHERE type = 'table' AND name = 'compliance_retention_policies'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false);
    if already_widened {
        conn.execute(
            "INSERT OR IGNORE INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        return Ok(());
    }

    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;

    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;

        // Rebuild the table with the widened CHECK, preserving every other column
        // definition, constraint, default, trigger and index exactly as v50.
        tx.execute_batch(
            "
            CREATE TABLE compliance_retention_policies_new (
                retention_policy_id TEXT PRIMARY KEY,
                org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
                slug TEXT NOT NULL,
                name_translations TEXT NOT NULL DEFAULT '{}',
                scope_kind TEXT NOT NULL CHECK(scope_kind IN \
                    ('audit','ai_audit','data_category','document','dsar','breach','general','agent_runs')),
                category_id TEXT NULL REFERENCES compliance_data_categories(category_id) ON DELETE SET NULL,
                retention_days INTEGER NOT NULL,
                minimum_days INTEGER NOT NULL DEFAULT 0,
                action_after_retention TEXT NOT NULL DEFAULT 'delete'
                    CHECK(action_after_retention IN ('delete','anonymize','archive')),
                is_default INTEGER NOT NULL DEFAULT 0 CHECK(is_default IN (0,1)),
                is_active INTEGER NOT NULL DEFAULT 1 CHECK(is_active IN (0,1)),
                created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                CHECK(retention_days >= minimum_days),
                UNIQUE(org_id, slug),
                CHECK(json_valid(name_translations))
            );
            INSERT INTO compliance_retention_policies_new
                SELECT retention_policy_id, org_id, slug, name_translations, scope_kind, \
                       category_id, retention_days, minimum_days, action_after_retention, \
                       is_default, is_active, created_at, updated_at \
                FROM compliance_retention_policies;
            DROP TABLE compliance_retention_policies;
            ALTER TABLE compliance_retention_policies_new RENAME TO compliance_retention_policies;
            CREATE INDEX IF NOT EXISTS idx_compliance_retention_policies_lookup
                ON compliance_retention_policies(org_id, scope_kind, category_id, is_active);
            CREATE UNIQUE INDEX IF NOT EXISTS idx_compliance_retention_one_default
                ON compliance_retention_policies(org_id, scope_kind)
                WHERE is_default = 1 AND category_id IS NULL AND is_active = 1;
            CREATE TRIGGER IF NOT EXISTS compliance_retention_policies_updated_at
            AFTER UPDATE ON compliance_retention_policies
            FOR EACH ROW
            BEGIN
                UPDATE compliance_retention_policies
                SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
                WHERE retention_policy_id = NEW.retention_policy_id;
            END;
            ",
        )?;

        // Seed the default 30-day agent_runs policy for every existing org. Fresh
        // installs get this via `ensure_org_defaults` at migration v50; upgrade
        // DBs already ran v50 (without this entry) and never re-run it, so this
        // migration is the one chance to backfill the policy on upgraded fleets.
        // The retention_policy_id matches `default_record_id` (bare base_id for the
        // default org, '{org}:{base}' otherwise) so the row stays stable and an
        // org-creation re-seed is an INSERT OR IGNORE no-op.
        tx.execute(
            "INSERT OR IGNORE INTO compliance_retention_policies \
                (retention_policy_id, org_id, slug, name_translations, scope_kind, category_id, \
                 retention_days, minimum_days, action_after_retention, is_default, is_active) \
             SELECT CASE WHEN org_id = ?1 THEN ?2 ELSE printf('%s:%s', org_id, ?2) END, \
                    org_id, 'agent_runs_default', \
                    json_object('pl','Przebiegi agentów', 'en','Agent runs'), \
                    'agent_runs', NULL, 30, 0, 'delete', 1, 1 \
             FROM organizations WHERE status <> 'deleted'",
            rusqlite::params![
                crate::services::org::DEFAULT_ORG_ID,
                "ret-core-agent-runs-default",
            ],
        )?;

        let fk_violations = foreign_key_check(&tx)?;
        if !fk_violations.is_empty() {
            anyhow::bail!(
                "widen_retention_scope_for_agent_runs: foreign_key_check found {} violation(s): {}",
                fk_violations.len(),
                fk_violations.join("; ")
            );
        }

        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();

    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result
}

// =============================================================================
// v82 - rebuild api_keys (HMAC verifier + key_type/subject + stable uid) and
// widen resource_permissions.subject_type to allow 'api_key'. Self-managed
// because the table rebuild needs `PRAGMA foreign_keys=OFF` outside a
// transaction. All legacy api_keys rows are dropped (decision: never used).
// =============================================================================
fn api_keys_access_v2(conn: &Connection, version: i64, name: &str) -> Result<()> {
    // Defensive idempotency: detect the new schema by the presence of the
    // `key_verifier` column on api_keys; if it is already there this DB ran the
    // migration (version guard in `run` normally prevents a re-run anyway).
    let already_done: bool = conn
        .query_row(
            "SELECT instr(sql, 'key_verifier') > 0 FROM sqlite_master \
             WHERE type = 'table' AND name = 'api_keys'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false);
    if already_done {
        conn.execute(
            "INSERT OR IGNORE INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        return Ok(());
    }

    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;

    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;

        // api_keys: drop every legacy row (never used in production) and rebuild
        // with the new column set. `key_hash` and `owner_user_id` are gone;
        // `key_verifier` (HMAC-SHA256), `uid`, `key_type` and `subject_id`
        // replace them.
        tx.execute_batch(
            "
            DELETE FROM api_keys;
            DROP INDEX IF EXISTS idx_api_keys_prefix;
            DROP INDEX IF EXISTS idx_apikeys_owner;
            CREATE TABLE api_keys_new (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                uid TEXT NOT NULL UNIQUE,
                key_verifier TEXT NOT NULL UNIQUE,
                key_prefix TEXT NOT NULL,
                name TEXT NOT NULL,
                key_type TEXT NOT NULL DEFAULT 'user'
                    CHECK(key_type IN ('user','group','general')),
                subject_id TEXT NULL,
                rate_limit_rps INTEGER NOT NULL DEFAULT 100,
                is_active INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                last_used_at TEXT
            );
            DROP TABLE api_keys;
            ALTER TABLE api_keys_new RENAME TO api_keys;
            CREATE INDEX idx_api_keys_prefix ON api_keys(key_prefix);
            CREATE INDEX idx_api_keys_subject ON api_keys(key_type, subject_id);
            ",
        )?;

        // resource_permissions: widen subject_type CHECK to include 'api_key',
        // preserving existing rows and all other columns/constraints/indexes.
        // The base schema had no CHECK on subject_type, so a row with a value
        // outside the new allowlist would fail the INSERT...SELECT rebuild and
        // lose data silently. Preflight first and bail with a readable error.
        let bad_subject_types: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT subject_type FROM resource_permissions \
                 WHERE subject_type NOT IN ('user','group','api_key')",
            )?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if !bad_subject_types.is_empty() {
            anyhow::bail!(
                "api_keys_access_v2: resource_permissions has rows with subject_type \
                 outside ('user','group','api_key'): {}. Resolve these rows before \
                 migrating; refusing to drop them.",
                bad_subject_types.join(", ")
            );
        }

        tx.execute_batch(
            "
            DROP INDEX IF EXISTS idx_resperm_subject;
            DROP INDEX IF EXISTS idx_resperm_resource;
            CREATE TABLE resource_permissions_new (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                resource_type TEXT NOT NULL,
                resource_id TEXT NOT NULL,
                subject_type TEXT NOT NULL
                    CHECK(subject_type IN ('user','group','api_key')),
                subject_id TEXT NOT NULL,
                access_level TEXT NOT NULL CHECK(access_level IN ('allow','deny')),
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                UNIQUE(resource_type, resource_id, subject_type, subject_id)
            );
            INSERT INTO resource_permissions_new
                SELECT id, resource_type, resource_id, subject_type, subject_id, \
                       access_level, created_at
                FROM resource_permissions;
            DROP TABLE resource_permissions;
            ALTER TABLE resource_permissions_new RENAME TO resource_permissions;
            CREATE INDEX idx_resperm_subject ON resource_permissions(subject_type, subject_id);
            CREATE INDEX idx_resperm_resource ON resource_permissions(resource_type, resource_id);
            ",
        )?;

        let fk_violations = foreign_key_check(&tx)?;
        if !fk_violations.is_empty() {
            anyhow::bail!(
                "api_keys_access_v2: foreign_key_check found {} violation(s): {}",
                fk_violations.len(),
                fk_violations.join("; ")
            );
        }

        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();

    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result
}

// =============================================================================
// v58 - naprawa admina zaseedowanego z nie-UUID id ('1')
// =============================================================================
//
// Seed domyslnego admina historycznie wstawial literal id '1' do user_accounts.id
// (TEXT, ma trzymac UUID). Login pakuje id do 16-bajtowej formy wire i odrzuca
// wszystko co nie jest UUID-em ("user id is not a valid UUID"). Remapujemy stray
// '1' na staly UUID admina, kaskadujac kazda kolumne-dziecko user_accounts.
// '1' nie jest poprawnym UUID, wiec WHERE col = '1' trafia wylacznie w zepsute
// referencje admina (grupy/node'y uzywaja UUID).
const REPAIRED_ADMIN_ID: &str = "00000000-0000-4000-8000-000000000002";

/// Canonical id of the seeded "Default Chat" flow. Must match
/// `crate::db::seed::DEFAULT_CHAT_FLOW_ID` (kept as a sibling literal, like
/// `REPAIRED_ADMIN_ID` mirrors `DEFAULT_ADMIN_ID`).
const REPAIRED_DEFAULT_FLOW_ID: &str = "00000000-0000-4000-8000-000000000010";

fn repair_admin_non_uuid_id(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let needs_repair: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM user_accounts WHERE id = '1'",
        [],
        |row| row.get(0),
    )?;
    if !needs_repair {
        conn.execute(
            "INSERT OR IGNORE INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        return Ok(());
    }

    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;

    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;

        // Najpierw kolumny-dzieci (dopoki rodzic dalej trzyma '1'), potem PK rodzica.
        for remap in child_remaps() {
            if remap.parent != IdentityTable::UserAccounts {
                continue;
            }
            if !table_exists(&tx, remap.table)? {
                continue;
            }
            // A later table rebuild may have dropped a still-listed child column
            // (e.g. v82 rebuilt `api_keys` without `owner_user_id`). Nothing to
            // remap then - skip rather than fail on a missing column.
            if !column_exists(&tx, remap.table, remap.column)? {
                continue;
            }
            tx.execute(
                &format!(
                    "UPDATE {} SET {} = ?1 WHERE {} = '1'",
                    remap.table, remap.column, remap.column
                ),
                rusqlite::params![REPAIRED_ADMIN_ID],
            )?;
        }

        tx.execute(
            "UPDATE user_accounts SET id = ?1 WHERE id = '1'",
            rusqlite::params![REPAIRED_ADMIN_ID],
        )?;

        let fk_violations = foreign_key_check(&tx)?;
        if !fk_violations.is_empty() {
            anyhow::bail!(
                "repair_admin_non_uuid_id: foreign_key_check found {} violation(s): {}",
                fk_violations.len(),
                fk_violations.join("; ")
            );
        }

        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('migration_phase', ?1)",
                rusqlite::params![format!("repair_admin_non_uuid_id:failed:{e}")],
            );
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;
            Err(e)
        }
    }
}

/// Fresh DBs historically seeded "Default Chat" with a random `Uuid::new_v4()`,
/// so the same logical flow held a different id on every node. Core sync targets
/// rows by id (`UPDATE flows ... WHERE id = ?`), so editing the flow on one node
/// produced ops the others could not apply ("target row not found") and the flow
/// never converged. Re-key the existing default flow to the shared canonical id
/// (the value fresh seeds now use), remapping every child FK through the same
/// `child_remaps()` closure the v56 identity flip uses. Once every node has run
/// this, the default flow shares one id across the mesh and edits sync; LWW then
/// converges content. Mirrors `repair_admin_non_uuid_id` (FK pragma toggled
/// outside the transaction, so it must be `RustSelfManaged`).
fn repair_default_flow_random_id(conn: &Connection, version: i64, name: &str) -> Result<()> {
    let needs_repair: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM flows WHERE name = 'Default Chat' AND id != ?1",
        rusqlite::params![REPAIRED_DEFAULT_FLOW_ID],
        |row| row.get(0),
    )?;
    if !needs_repair {
        conn.execute(
            "INSERT OR IGNORE INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        return Ok(());
    }

    let old_id: String = conn.query_row(
        "SELECT id FROM flows WHERE name = 'Default Chat' AND id != ?1 LIMIT 1",
        rusqlite::params![REPAIRED_DEFAULT_FLOW_ID],
        |row| row.get(0),
    )?;

    // A row already on the canonical id alongside a legacy one would mean two
    // distinct "Default Chat" flows. Re-keying would collide on the PK; merging
    // them is out of scope. Fail loudly rather than silently fuse two flows.
    let canonical_exists: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM flows WHERE id = ?1",
        rusqlite::params![REPAIRED_DEFAULT_FLOW_ID],
        |row| row.get(0),
    )?;
    if canonical_exists {
        anyhow::bail!(
            "repair_default_flow_random_id: legacy '{old_id}' and the canonical default \
             flow both exist; manual reconciliation needed"
        );
    }

    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;

    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;

        // Children first (while the parent still holds the old id), then the PK.
        for remap in child_remaps() {
            if remap.parent != IdentityTable::Flows {
                continue;
            }
            if !table_exists(&tx, remap.table)? {
                continue;
            }
            // Skip a still-listed child column dropped by a later table rebuild.
            if !column_exists(&tx, remap.table, remap.column)? {
                continue;
            }
            tx.execute(
                &format!(
                    "UPDATE {} SET {} = ?1 WHERE {} = ?2",
                    remap.table, remap.column, remap.column
                ),
                rusqlite::params![REPAIRED_DEFAULT_FLOW_ID, old_id],
            )?;
        }

        tx.execute(
            "UPDATE flows SET id = ?1 WHERE id = ?2",
            rusqlite::params![REPAIRED_DEFAULT_FLOW_ID, old_id],
        )?;

        let fk_violations = foreign_key_check(&tx)?;
        if !fk_violations.is_empty() {
            anyhow::bail!(
                "repair_default_flow_random_id: foreign_key_check found {} violation(s): {}",
                fk_violations.len(),
                fk_violations.join("; ")
            );
        }

        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('migration_phase', ?1)",
                rusqlite::params![format!("repair_default_flow_random_id:failed:{e}")],
            );
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;
            Err(e)
        }
    }
}

/// True when `table` has a column named `column` (per PRAGMA table_info).
fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// True when `table.column` has declared type affinity TEXT (per PRAGMA).
fn column_is_text(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            let ty: String = row.get(2)?;
            return Ok(ty.eq_ignore_ascii_case("TEXT"));
        }
    }
    Ok(false)
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        rusqlite::params![table],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Builds the old INTEGER id -> new UUIDv4 map for one identity table.
fn build_id_map(conn: &Connection, table: &str) -> Result<std::collections::HashMap<i64, String>> {
    let mut map = std::collections::HashMap::new();
    let mut stmt = conn.prepare(&format!("SELECT id FROM {table}"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let old_id: i64 = row.get(0)?;
        map.insert(old_id, uuid::Uuid::new_v4().to_string());
    }
    Ok(map)
}

/// Rewrites a child INTEGER FK column to the parent's new UUID. Rows whose
/// value is NULL stay NULL; rows whose value is missing from the map are
/// orphans and abort the migration (they would dangle after the PK flip).
/// `addon_permissions.subject_id` / `resource_permissions.subject_id` are
/// polymorphic: only rows with the matching `subject_type` are rewritten here,
/// the call site enqueues one remap per subject kind.
fn remap_child_column(
    conn: &Connection,
    remap: &ChildRemap,
    map: &std::collections::HashMap<i64, String>,
) -> Result<()> {
    let polymorphic = remap.column == "subject_id"
        && matches!(remap.table, "addon_permissions" | "resource_permissions");

    let select_sql = if polymorphic {
        let want = match remap.parent {
            IdentityTable::UserGroups => "group",
            _ => "user",
        };
        format!(
            "SELECT rowid, {col} FROM {tbl} \
             WHERE {col} IS NOT NULL AND subject_type = '{want}'",
            col = remap.column,
            tbl = remap.table,
        )
    } else {
        format!(
            "SELECT rowid, {col} FROM {tbl} WHERE {col} IS NOT NULL",
            col = remap.column,
            tbl = remap.table,
        )
    };

    let mut to_update: Vec<(i64, String)> = Vec::new();
    {
        let mut stmt = conn.prepare(&select_sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let rowid: i64 = row.get(0)?;
            // Value may already be TEXT (e.g. polymorphic group rows pointing at
            // the legacy textual group id). Read as i64 first; fall back to TEXT
            // parse so a partially-textual column does not abort.
            let old_int: Option<i64> = match row.get::<_, i64>(1) {
                Ok(v) => Some(v),
                Err(_) => row
                    .get::<_, String>(1)
                    .ok()
                    .and_then(|s| s.parse::<i64>().ok()),
            };
            let Some(old_int) = old_int else {
                continue;
            };
            let Some(new_uuid) = map.get(&old_int) else {
                anyhow::bail!(
                    "core_identity_int_to_uuid: orphan {}.{} = {} has no parent in {}",
                    remap.table,
                    remap.column,
                    old_int,
                    remap.parent.table_name()
                );
            };
            to_update.push((rowid, new_uuid.clone()));
        }
    }

    let update_sql = format!(
        "UPDATE {tbl} SET {col} = ?1 WHERE rowid = ?2",
        tbl = remap.table,
        col = remap.column
    );
    for (rowid, new_uuid) in to_update {
        conn.execute(&update_sql, rusqlite::params![new_uuid, rowid])?;
    }
    Ok(())
}

/// What to do with a legacy stringified-INTEGER value that has no entry in the
/// id map (its parent row was deleted before the migration).
#[derive(Clone, Copy)]
enum UnresolvedTextInt {
    /// Leave the value as-is. Used for columns without an enforced FK, where a
    /// stale id is an audit artifact rather than corruption (`org_memberships`).
    Keep,
    /// Set the value to NULL. Required for columns with a `REFERENCES` clause:
    /// `foreign_key_check` would otherwise abort the migration on the dangling
    /// id. The column must be nullable (`flow_invocations.actor_user_id`).
    SetNull,
}

/// Remaps a column that already stores the old integer id as TEXT
/// (`CAST(id AS TEXT)`), e.g. `org_memberships.user_id`. Values that are already
/// UUIDs are left untouched (idempotent). Legacy integer values missing from the
/// map are handled per `unresolved`.
fn remap_text_int_column(
    conn: &Connection,
    table: &str,
    column: &str,
    map: &std::collections::HashMap<i64, String>,
    unresolved: UnresolvedTextInt,
) -> Result<()> {
    let mut to_set_uuid: Vec<(i64, String)> = Vec::new();
    let mut to_null: Vec<i64> = Vec::new();
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT rowid, {column} FROM {table} WHERE {column} IS NOT NULL"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let rowid: i64 = row.get(0)?;
            let cur: String = row.get(1)?;
            // Only legacy integers are candidates; UUIDs stay untouched.
            if let Ok(old_int) = cur.parse::<i64>() {
                match map.get(&old_int) {
                    Some(new_uuid) => to_set_uuid.push((rowid, new_uuid.clone())),
                    None => {
                        if matches!(unresolved, UnresolvedTextInt::SetNull) {
                            to_null.push(rowid);
                        }
                    }
                }
            }
        }
    }
    for (rowid, new_uuid) in to_set_uuid {
        conn.execute(
            &format!("UPDATE {table} SET {column} = ?1 WHERE rowid = ?2"),
            rusqlite::params![new_uuid, rowid],
        )?;
    }
    for rowid in to_null {
        conn.execute(
            &format!("UPDATE {table} SET {column} = NULL WHERE rowid = ?1"),
            rusqlite::params![rowid],
        )?;
    }
    Ok(())
}

/// Returns one human-readable line per `foreign_key_check` violation.
fn foreign_key_check(conn: &Connection) -> Result<Vec<String>> {
    foreign_key_violations(conn, "PRAGMA foreign_key_check")
}

/// Child-side check of one table only. `table` is always a literal from this
/// file, so interpolating it into the pragma is safe.
fn foreign_key_check_table(conn: &Connection, table: &str) -> Result<Vec<String>> {
    foreign_key_violations(conn, &format!("PRAGMA foreign_key_check({table})"))
}

fn foreign_key_violations(conn: &Connection, pragma: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(pragma)?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let table: String = row.get(0)?;
        let rowid: Option<i64> = row.get(1).ok();
        let parent: String = row.get(2)?;
        out.push(format!("{table} rowid={rowid:?} -> {parent}",));
    }
    Ok(out)
}

/// True when `table.column` is the child side of a declared foreign key, i.e.
/// `foreign_key_check` already validates it. Such columns are skipped by the
/// untyped-orphan scan to avoid duplicating the engine's own check.
fn column_has_declared_fk(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA foreign_key_list({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        // column index 3 of foreign_key_list is the child ("from") column.
        let from: String = row.get(3)?;
        if from.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Scans every remapped column that carries NO declared foreign key for values
/// that no longer resolve to a parent UUID after the flip. `foreign_key_check`
/// already validates the FK-constrained children, so this covers exactly the
/// gap it leaves: untyped attribution columns (e.g. `audit_log.user_id`). A
/// dangling value here is still a data-integrity bug, so it aborts the
/// migration. Polymorphic `subject_id` rows are validated against the parent
/// selected by their `subject_type` discriminator.
fn scan_untyped_orphans(
    conn: &Connection,
    users_map: &std::collections::HashMap<i64, String>,
    groups_map: &std::collections::HashMap<i64, String>,
    flows_map: &std::collections::HashMap<i64, String>,
) -> Result<()> {
    let user_uuids: std::collections::HashSet<&String> = users_map.values().collect();
    let group_uuids: std::collections::HashSet<&String> = groups_map.values().collect();
    let flow_uuids: std::collections::HashSet<&String> = flows_map.values().collect();

    for remap in child_remaps() {
        if !table_exists(conn, remap.table)? {
            continue;
        }
        // Skip a still-listed child column dropped by a later table rebuild.
        if !column_exists(conn, remap.table, remap.column)? {
            continue;
        }
        // Skip children the engine already checks via their REFERENCES clause.
        if column_has_declared_fk(conn, remap.table, remap.column)? {
            continue;
        }

        let valid: &std::collections::HashSet<&String> = match remap.parent {
            IdentityTable::UserAccounts => &user_uuids,
            IdentityTable::UserGroups => &group_uuids,
            IdentityTable::Flows => &flow_uuids,
        };

        let polymorphic = remap.column == "subject_id"
            && matches!(remap.table, "addon_permissions" | "resource_permissions");
        let select_sql = if polymorphic {
            let want = match remap.parent {
                IdentityTable::UserGroups => "group",
                _ => "user",
            };
            format!(
                "SELECT {col} FROM {tbl} WHERE {col} IS NOT NULL AND subject_type = '{want}'",
                col = remap.column,
                tbl = remap.table,
            )
        } else {
            format!(
                "SELECT {col} FROM {tbl} WHERE {col} IS NOT NULL",
                col = remap.column,
                tbl = remap.table,
            )
        };

        let mut stmt = conn.prepare(&select_sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let value: String = row.get(0)?;
            if !valid.contains(&value) {
                anyhow::bail!(
                    "core_identity_int_to_uuid: {}.{}={} is orphaned after remap",
                    remap.table,
                    remap.column,
                    value
                );
            }
        }
    }
    Ok(())
}

fn rebuild_flows(conn: &Connection, map: &std::collections::HashMap<i64, String>) -> Result<()> {
    conn.execute_batch(
        r#"
        DROP TABLE IF EXISTS flows_uuid_new;
        CREATE TABLE flows_uuid_new (
            id TEXT PRIMARY KEY NOT NULL,
            name TEXT NOT NULL,
            description TEXT,
            version INTEGER DEFAULT 1,
            is_default INTEGER NOT NULL DEFAULT 0,
            service_type TEXT,
            flow_json TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','active','decoded')),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            published_model_name TEXT NULL
        );
        "#,
    )?;
    {
        let mut sel = conn.prepare(
            "SELECT id, name, description, version, is_default, service_type, flow_json, \
             status, created_at, updated_at, published_model_name FROM flows",
        )?;
        let mut rows = sel.query([])?;
        while let Some(row) = rows.next()? {
            let old_id: i64 = row.get(0)?;
            let new_id = map.get(&old_id).expect("flows id in map");
            conn.execute(
                "INSERT INTO flows_uuid_new (id, name, description, version, is_default, \
                 service_type, flow_json, status, created_at, updated_at, published_model_name) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                rusqlite::params![
                    new_id,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, Option<String>>(10)?,
                ],
            )?;
        }
    }
    conn.execute_batch(
        r#"
        DROP TABLE flows;
        ALTER TABLE flows_uuid_new RENAME TO flows;
        CREATE INDEX idx_flows_status ON flows(status);
        CREATE INDEX idx_flows_service_type ON flows(service_type);
        CREATE INDEX idx_flows_default_lookup ON flows(is_default, service_type, status);
        CREATE UNIQUE INDEX idx_flows_published_model_name
            ON flows(published_model_name)
            WHERE published_model_name IS NOT NULL;
        "#,
    )?;
    Ok(())
}

fn rebuild_flow_model_bindings(
    conn: &Connection,
    map: &std::collections::HashMap<i64, String>,
) -> Result<()> {
    conn.execute_batch(
        r#"
        DROP TABLE IF EXISTS flow_model_bindings_uuid_new;
        CREATE TABLE flow_model_bindings_uuid_new (
            id TEXT PRIMARY KEY NOT NULL,
            flow_id TEXT NOT NULL REFERENCES flows(id) ON DELETE CASCADE,
            model_pattern TEXT NOT NULL UNIQUE,
            priority INTEGER DEFAULT 0
        );
        "#,
    )?;
    {
        let mut sel =
            conn.prepare("SELECT id, flow_id, model_pattern, priority FROM flow_model_bindings")?;
        let mut rows = sel.query([])?;
        while let Some(row) = rows.next()? {
            let old_id: i64 = row.get(0)?;
            let new_id = map.get(&old_id).expect("binding id in map");
            // flow_id was already rewritten to TEXT UUID in Phase 2.
            let flow_id: String = row.get(1)?;
            conn.execute(
                "INSERT INTO flow_model_bindings_uuid_new (id, flow_id, model_pattern, priority) \
                 VALUES (?1,?2,?3,?4)",
                rusqlite::params![
                    new_id,
                    flow_id,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ],
            )?;
        }
    }
    conn.execute_batch(
        r#"
        DROP TABLE flow_model_bindings;
        ALTER TABLE flow_model_bindings_uuid_new RENAME TO flow_model_bindings;
        CREATE INDEX idx_flow_model_bindings_flow ON flow_model_bindings(flow_id);
        CREATE INDEX idx_flow_model_bindings_priority ON flow_model_bindings(flow_id, priority);
        "#,
    )?;
    Ok(())
}

fn rebuild_flow_versions(
    conn: &Connection,
    map: &std::collections::HashMap<i64, String>,
) -> Result<()> {
    conn.execute_batch(
        r#"
        DROP TABLE IF EXISTS flow_versions_uuid_new;
        CREATE TABLE flow_versions_uuid_new (
            id TEXT PRIMARY KEY NOT NULL,
            flow_id TEXT NOT NULL REFERENCES flows(id) ON DELETE CASCADE,
            version_num INTEGER NOT NULL,
            flow_json TEXT NOT NULL,
            name TEXT NOT NULL,
            description TEXT,
            status TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            created_by TEXT,
            UNIQUE(flow_id, version_num)
        );
        "#,
    )?;
    {
        let mut sel = conn.prepare(
            "SELECT id, flow_id, version_num, flow_json, name, description, status, \
             created_at, created_by FROM flow_versions",
        )?;
        let mut rows = sel.query([])?;
        while let Some(row) = rows.next()? {
            let old_id: i64 = row.get(0)?;
            let new_id = map.get(&old_id).expect("flow_version id in map");
            let flow_id: String = row.get(1)?;
            conn.execute(
                "INSERT INTO flow_versions_uuid_new (id, flow_id, version_num, flow_json, name, \
                 description, status, created_at, created_by) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                rusqlite::params![
                    new_id,
                    flow_id,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<String>>(8)?,
                ],
            )?;
        }
    }
    conn.execute_batch(
        r#"
        DROP TABLE flow_versions;
        ALTER TABLE flow_versions_uuid_new RENAME TO flow_versions;
        CREATE INDEX idx_flow_versions_flow_id ON flow_versions(flow_id, version_num DESC);
        "#,
    )?;
    Ok(())
}

fn rebuild_user_accounts(
    conn: &Connection,
    map: &std::collections::HashMap<i64, String>,
) -> Result<()> {
    conn.execute_batch(
        r#"
        DROP TABLE IF EXISTS user_accounts_uuid_new;
        CREATE TABLE user_accounts_uuid_new (
            id TEXT PRIMARY KEY NOT NULL,
            username TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            display_name TEXT NOT NULL DEFAULT '',
            email TEXT DEFAULT '',
            is_active INTEGER NOT NULL DEFAULT 1,
            is_admin INTEGER NOT NULL DEFAULT 0,
            sso_provider TEXT DEFAULT NULL,
            sso_subject TEXT DEFAULT NULL,
            last_login_at TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            must_change_password INTEGER NOT NULL DEFAULT 0,
            role TEXT NOT NULL DEFAULT 'user',
            preferred_language TEXT
        );
        "#,
    )?;
    {
        let mut sel = conn.prepare(
            "SELECT id, username, password_hash, display_name, email, is_active, is_admin, \
             sso_provider, sso_subject, last_login_at, created_at, updated_at, \
             must_change_password, role FROM user_accounts",
        )?;
        let mut rows = sel.query([])?;
        while let Some(row) = rows.next()? {
            let old_id: i64 = row.get(0)?;
            let new_id = map.get(&old_id).expect("user id in map");
            conn.execute(
                "INSERT INTO user_accounts_uuid_new (id, username, password_hash, display_name, \
                 email, is_active, is_admin, sso_provider, sso_subject, last_login_at, created_at, \
                 updated_at, must_change_password, role) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                rusqlite::params![
                    new_id,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, i64>(12)?,
                    row.get::<_, String>(13)?,
                ],
            )?;
        }
    }
    // Carry over an existing `user_accounts.preferred_language` when the legacy
    // table already had the column (some upgraded DBs added it ad hoc). The
    // SELECT above omits it because the canonical legacy shape has no such
    // column, so copy it here keyed by the freshly-minted UUID's source row.
    if column_exists(conn, "user_accounts", "preferred_language")? {
        let mut sel = conn.prepare("SELECT id, preferred_language FROM user_accounts")?;
        let mut rows = sel.query([])?;
        while let Some(row) = rows.next()? {
            let old_id: i64 = row.get(0)?;
            let lang: Option<String> = row.get(1)?;
            if let (Some(new_id), Some(lang)) = (map.get(&old_id), lang) {
                conn.execute(
                    "UPDATE user_accounts_uuid_new SET preferred_language = ?1 WHERE id = ?2",
                    rusqlite::params![lang, new_id],
                )?;
            }
        }
    }
    conn.execute_batch(
        r#"
        DROP TABLE user_accounts;
        ALTER TABLE user_accounts_uuid_new RENAME TO user_accounts;
        "#,
    )?;

    // Backfill the per-user language preference from the legacy `users` table.
    // `users` (F1a auth) and `user_accounts` (F2 user mgmt) are distinct
    // populations joined by their unique `username`; `users.preferred_language`
    // is the only place the setting lived before user mgmt existed, so without
    // this copy every legacy operator silently loses their UI language on the
    // UUID flip. Only fills rows still missing a preference.
    if table_exists(conn, "users")? && column_exists(conn, "users", "preferred_language")? {
        conn.execute(
            "UPDATE user_accounts \
             SET preferred_language = ( \
                 SELECT u.preferred_language FROM users u \
                 WHERE u.username = user_accounts.username \
                   AND u.preferred_language IS NOT NULL \
             ) \
             WHERE preferred_language IS NULL \
               AND EXISTS ( \
                 SELECT 1 FROM users u \
                 WHERE u.username = user_accounts.username \
                   AND u.preferred_language IS NOT NULL \
               )",
            [],
        )?;
    }
    Ok(())
}

fn rebuild_user_groups(
    conn: &Connection,
    map: &std::collections::HashMap<i64, String>,
) -> Result<()> {
    conn.execute_batch(
        r#"
        DROP TABLE IF EXISTS user_groups_uuid_new;
        CREATE TABLE user_groups_uuid_new (
            id TEXT PRIMARY KEY NOT NULL,
            name TEXT NOT NULL UNIQUE,
            description TEXT DEFAULT '',
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
        "#,
    )?;
    {
        let mut sel = conn.prepare("SELECT id, name, description, created_at FROM user_groups")?;
        let mut rows = sel.query([])?;
        while let Some(row) = rows.next()? {
            let old_id: i64 = row.get(0)?;
            let new_id = map.get(&old_id).expect("group id in map");
            conn.execute(
                "INSERT INTO user_groups_uuid_new (id, name, description, created_at) \
                 VALUES (?1,?2,?3,?4)",
                rusqlite::params![
                    new_id,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                ],
            )?;
        }
    }
    conn.execute_batch(
        r#"
        DROP TABLE user_groups;
        ALTER TABLE user_groups_uuid_new RENAME TO user_groups;
        "#,
    )?;
    Ok(())
}

// The v48 `cameras` rebuild (CAMERAS_VENDOR_CHECK_LOCAL_SOURCES) recreated the
// table without the `org_id` column that v32 (setup_multi_tenant) had added,
// so every database that ran v48 lost tenant scoping on `cameras` and every
// camera_list/insert_camera query failed with "no such column: org_id". The
// v48 rebuild is fixed in place for fresh installs; this migration repairs
// databases already past v48. Idempotent: a fresh install (org_id present from
// the fixed v48) finds the column and skips the ALTER, only enforcing the
// backfill and index.
fn cameras_restore_org_id_column(conn: &Connection) -> Result<()> {
    add_org_id_column_if_missing(conn, "cameras")?;
    conn.execute(
        "UPDATE cameras SET org_id = 'org-default' WHERE org_id IS NULL",
        [],
    )?;
    conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_cameras_org_id ON cameras(org_id)")?;
    Ok(())
}

fn create_compliance_core_foundation(conn: &Connection) -> Result<()> {
    conn.execute_batch(COMPLIANCE_CORE_FOUNDATION)?;
    roles_add_permissions(
        conn,
        &["org_admin", "dpo"],
        &["compliance.read", "compliance.write"],
    )?;

    let mut stmt = conn.prepare("SELECT org_id FROM organizations WHERE status <> 'deleted'")?;
    let org_ids = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    for org_id in org_ids {
        crate::compliance::repository::ensure_org_defaults(conn, &org_id)?;
    }

    Ok(())
}

fn roles_add_permissions(
    conn: &Connection,
    role_names: &[&str],
    permissions: &[&str],
) -> Result<()> {
    for role_name in role_names {
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT role_id, permissions_json FROM roles WHERE name = ?1",
                rusqlite::params![role_name],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .ok();
        let Some((role_id, perms_json)) = row else {
            continue;
        };
        let mut existing: Vec<String> = match serde_json::from_str(&perms_json) {
            Ok(value) => value,
            Err(_) => {
                tracing::warn!("rola '{role_name}' ma niepoprawne permissions_json");
                continue;
            }
        };
        let mut changed = false;
        for permission in permissions {
            if !existing.iter().any(|value| value == permission) {
                existing.push((*permission).to_string());
                changed = true;
            }
        }
        if changed {
            let updated = serde_json::to_string(&existing).unwrap_or(perms_json);
            conn.execute(
                "UPDATE roles SET permissions_json = ?1 WHERE role_id = ?2",
                rusqlite::params![updated, role_id],
            )?;
        }
    }
    Ok(())
}

// F2 P1.a follow-up - v32 (setup_multi_tenant) created the org_memberships
// table but did not seed entries for pre-existing admin users. As a result
// every legacy admin login resolves to `org_context=None` and every
// dispatch path requiring OrgContext (cameras, recordings, frame_url, ...)
// rejects the call. This step backfills every admin user from both legacy
// `users` (F1a auth) and `user_accounts` (F2 user mgmt) into `org-default`
// with role `role-org-admin`. Idempotent via `NOT EXISTS` guards.
fn backfill_admin_org_memberships(conn: &Connection) -> Result<()> {
    // Source 1: legacy `users` table (F1a). `role='admin'` is the only path
    // by which someone can mint a JWT pre-F2.
    conn.execute(
        "INSERT INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
         SELECT 'org-default', CAST(u.id AS TEXT), 'role-org-admin', \
                strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), 'system' \
         FROM users u \
         WHERE u.role = 'admin' \
           AND NOT EXISTS ( \
               SELECT 1 FROM org_memberships m WHERE m.user_id = CAST(u.id AS TEXT) \
           )",
        [],
    )?;

    // Source 2: `user_accounts` table (F2 user mgmt). is_admin OR role='admin'.
    // Guarded by table-existence probe - F1a installs that never ran user
    // mgmt migrations skip this step cleanly.
    let user_accounts_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='user_accounts'",
        [],
        |r| r.get(0),
    )?;
    if user_accounts_exists > 0 {
        conn.execute(
            "INSERT INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
             SELECT 'org-default', CAST(u.id AS TEXT), 'role-org-admin', \
                    strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), 'system' \
             FROM user_accounts u \
             WHERE (u.is_admin = 1 OR u.role = 'admin') \
               AND NOT EXISTS ( \
                   SELECT 1 FROM org_memberships m WHERE m.user_id = CAST(u.id AS TEXT) \
               )",
            [],
        )?;
    }

    Ok(())
}

// F2 P8.a - RODO/GDPR document registry. Stores PDF artifacts generated per
// organization (short / standard / full variant). The `legal.read` and
// `legal.write` permission keys are already part of the v32 roles preseed
// (`org_admin`, `dpo`: read+write; `org_operator`, `org_viewer`: read only),
// so this migration adds storage only and does not touch `roles.permissions_json`.
//
// Row identity:
//   * `id`                       UUIDv4 minted by the repo (CHECK on shape)
//   * `org_id`                   tenant scope; ON DELETE RESTRICT - compliance
//                                retention forbids cascading on org delete
//                                (orgs are soft-deleted at the application layer)
//   * `variant`                  one of short|standard|full (CHECK)
//   * `generated_at`             unix epoch milliseconds
//   * `generated_by_user_id`     composite FK to org_memberships(org_id,user_id),
//                                ON DELETE RESTRICT - losing a membership must
//                                not erase the audit trail of generated documents
//   * `content_hash`             blake3 hex of the PDF bytes (64 lowercase hex, CHECK)
//   * `pdf_path`                 absolute path on disk
//   * `signed_url_ref`           HMAC ref published to the recording_url tier
//                                (NULL until the URL is minted)
//   * `revoked_at`               soft-delete timestamp; NULL = active
//
// The composite index supports the dominant query: list-by-org with newest
// rows first.
fn create_legal_documents_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS legal_documents (
            id TEXT NOT NULL PRIMARY KEY
                CHECK (length(id) = 36 AND id LIKE '________-____-____-____-____________'),
            org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE RESTRICT,
            variant TEXT NOT NULL CHECK (variant IN ('short','standard','full')),
            generated_at INTEGER NOT NULL,
            generated_by_user_id TEXT NOT NULL,
            content_hash TEXT NOT NULL
                CHECK (length(content_hash) = 64 AND content_hash GLOB '[0-9a-f]*'),
            pdf_path TEXT NOT NULL,
            signed_url_ref TEXT NULL,
            revoked_at INTEGER NULL,
            FOREIGN KEY (org_id, generated_by_user_id)
                REFERENCES org_memberships(org_id, user_id) ON DELETE RESTRICT
        );
        CREATE INDEX IF NOT EXISTS idx_legal_documents_org_id_generated_at
            ON legal_documents(org_id, generated_at DESC);
        "#,
    )?;
    Ok(())
}

// F2 P6.b - grant `camera.metadata` to operators so they can subscribe to
// ONVIF analytics streams. Admin already received this permission as part of
// the v32 seed; operator did not. Viewer is intentionally left alone - the
// subscription host fn mutates supervisor state (refcount + spawn pull task)
// and is therefore not a pure read operation.
//
// Idempotent: re-reads the permissions JSON, only appends when the entry is
// missing. Safe to run on a fresh DB (`org_operator` already exists from v32)
// and on an old DB where an admin manually edited the row.
fn roles_add_camera_metadata_permission(conn: &Connection) -> Result<()> {
    roles_add_permissions(conn, &["org_admin", "org_operator"], &["camera.metadata"])
}

// Grant robot control permissions to the operational roles. The robot
// dispatch path (`PermissionMatrix::has_permission`) enforces
// `robot.command` / `robot.estop` / `robot.telemetry` on the acting user;
// without this, even an org admin gets `permission_denied` when driving a
// robot. Viewer stays read-only (no robot control). Idempotent via
// `roles_add_permissions` - safe on fresh DBs (the v32 seed already carries
// these) and on existing DBs created before robots existed.
fn roles_add_robot_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &["org_admin", "org_operator"],
        &["robot.command", "robot.estop", "robot.telemetry"],
    )
}

// v119 - Project Studio ("Projekty"). Every org role may enter the module
// (`project_studio.read` - per-project access is then gated by project
// membership roles), while `project_studio.admin` (creator grants, viewing
// projects outside membership, orphaned-project takeover) stays with
// org_admin. Idempotent via `roles_add_permissions`.
fn roles_add_project_studio_permissions(conn: &Connection) -> Result<()> {
    roles_add_permissions(
        conn,
        &[
            "org_admin",
            "org_operator",
            "org_viewer",
            "dpo",
            "supervisor",
        ],
        &["project_studio.read"],
    )?;
    roles_add_permissions(conn, &["org_admin"], &["project_studio.admin"])
}

// F2 P6.a - ONVIF metadata (Media2 + PullPoint events). The `cameras` table
// gains a boolean flag indicating whether the device exposes a metadata
// configuration that produces analytics events. Filled by the wizard when
// `GetMetadataConfigurations` returns a non-empty list; consumed by the
// upcoming event-pull supervisor to decide whether to subscribe.
fn cameras_add_metadata_supported_column(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(cameras)")?;
    let mut rows = stmt.query([])?;
    let mut has_col = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == "metadata_supported" {
            has_col = true;
            break;
        }
    }
    drop(rows);
    drop(stmt);

    if !has_col {
        conn.execute_batch(
            "ALTER TABLE cameras ADD COLUMN metadata_supported INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

// F2 P3 - reserved persistence table for gate_check decisions. The F2
// runtime keeps the cache purely in-memory (`services::policy::cache`); F3
// will gate-flip a feature flag that wires reads/writes through this table
// so cache state survives restarts. Shipping the schema now means the F3
// switch is a code change, not a migration.
const GATE_CHECK_CACHE: &str = r#"
CREATE TABLE IF NOT EXISTS gate_check_cache (
    claim_id TEXT NOT NULL,
    ctx_hash TEXT NOT NULL,
    result TEXT NOT NULL,
    cached_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    PRIMARY KEY (claim_id, ctx_hash)
);
CREATE INDEX IF NOT EXISTS idx_gate_cache_expires ON gate_check_cache(expires_at);
"#;

// v42 - Identity Registry dla Sync Ledger. `sync_nodes` opisuje techniczna
// tozsamosc node/device, `user_identity_keys` przechowuje kryptograficzne
// klucze uzytkownika, a `node_user_assignments` mapuje kto moze uzywac danego
// noda. `trusted_nodes` zostaje aktywnym store mesh trust; nowa tabela dostaje
// backfill jako warstwa administracyjna pod permissions/sync policy.
const SYNC_IDENTITY_REGISTRY: &str = r#"
CREATE TABLE IF NOT EXISTS sync_nodes (
    node_id TEXT PRIMARY KEY,
    public_key TEXT NOT NULL,
    public_key_type TEXT NOT NULL DEFAULT 'ed25519'
        CHECK(public_key_type IN ('ed25519','secp256k1')),
    display_name TEXT NOT NULL DEFAULT '',
    node_kind TEXT NOT NULL DEFAULT 'unknown'
        CHECK(node_kind IN ('unknown','phone','tablet','laptop','desktop','server','shared','authority')),
    trust_status TEXT NOT NULL DEFAULT 'untrusted'
        CHECK(trust_status IN ('untrusted','pending','trusted','revoked')),
    owner_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    sync_profile TEXT NOT NULL DEFAULT 'standard'
        CHECK(sync_profile IN ('standard','limited','authority','storage_only','ephemeral')),
    last_seen_at TEXT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_sync_nodes_owner ON sync_nodes(owner_user_id);
CREATE INDEX IF NOT EXISTS idx_sync_nodes_trust ON sync_nodes(trust_status);
CREATE INDEX IF NOT EXISTS idx_sync_nodes_kind ON sync_nodes(node_kind);

CREATE TRIGGER IF NOT EXISTS sync_nodes_updated_at
AFTER UPDATE ON sync_nodes
FOR EACH ROW
BEGIN
    UPDATE sync_nodes
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE node_id = NEW.node_id;
END;

CREATE TABLE IF NOT EXISTS user_identity_keys (
    key_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    key_type TEXT NOT NULL CHECK(key_type IN ('ed25519','secp256k1')),
    public_key TEXT NOT NULL,
    purpose TEXT NOT NULL DEFAULT 'sync'
        CHECK(purpose IN ('auth','sync','admin','recovery')),
    status TEXT NOT NULL DEFAULT 'active'
        CHECK(status IN ('active','revoked')),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    revoked_at TEXT NULL,
    UNIQUE(user_id, key_type, public_key)
);

CREATE INDEX IF NOT EXISTS idx_user_identity_keys_user ON user_identity_keys(user_id, status);
CREATE INDEX IF NOT EXISTS idx_user_identity_keys_public ON user_identity_keys(key_type, public_key);

CREATE TABLE IF NOT EXISTS node_user_assignments (
    node_id TEXT NOT NULL REFERENCES sync_nodes(node_id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    assignment_mode TEXT NOT NULL
        CHECK(assignment_mode IN ('primary','allowed','shared_session','authority_operator')),
    valid_from TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    valid_until TEXT NULL,
    created_by TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    PRIMARY KEY(node_id, user_id, assignment_mode)
);

CREATE INDEX IF NOT EXISTS idx_node_user_assignments_user ON node_user_assignments(user_id, valid_until);
CREATE INDEX IF NOT EXISTS idx_node_user_assignments_node ON node_user_assignments(node_id, valid_until);

INSERT OR IGNORE INTO sync_nodes (node_id, public_key, display_name, trust_status, created_at, updated_at)
SELECT node_id,
       public_key,
       COALESCE(NULLIF(hostname, ''), node_id),
       CASE WHEN is_active = 1 THEN 'trusted' ELSE 'untrusted' END,
       approved_at,
       approved_at
FROM trusted_nodes;
"#;

// v43 - fundament Permission Engine dla Sync Ledger. Tabele trzymaja
// minimalny, domenowo-neutralny opis zasobu i relacje dostepu, na ktorych
// pozniej opieraja sie polityki per addon oraz filtr outbox.
const SYNC_PERMISSION_ENGINE: &str = r#"
CREATE TABLE IF NOT EXISTS sync_user_org_profiles (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    department_id TEXT NULL,
    manager_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    is_department_manager INTEGER NOT NULL DEFAULT 0 CHECK(is_department_manager IN (0,1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    PRIMARY KEY(org_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_sync_user_org_profiles_department
    ON sync_user_org_profiles(org_id, department_id);
CREATE INDEX IF NOT EXISTS idx_sync_user_org_profiles_manager
    ON sync_user_org_profiles(org_id, manager_user_id);

CREATE TRIGGER IF NOT EXISTS sync_user_org_profiles_updated_at
AFTER UPDATE ON sync_user_org_profiles
FOR EACH ROW
BEGIN
    UPDATE sync_user_org_profiles
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE org_id = NEW.org_id AND user_id = NEW.user_id;
END;

CREATE TABLE IF NOT EXISTS sync_resource_acl (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    addon_id TEXT NOT NULL,
    resource_type TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    owner_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    assigned_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    department_id TEXT NULL,
    manager_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    visibility_scope TEXT NOT NULL DEFAULT 'assigned'
        CHECK(visibility_scope IN ('private','own','assigned','department','manager_subtree','explicit_share','all')),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    PRIMARY KEY(org_id, addon_id, resource_type, resource_id)
);

CREATE INDEX IF NOT EXISTS idx_sync_resource_acl_owner
    ON sync_resource_acl(org_id, owner_user_id);
CREATE INDEX IF NOT EXISTS idx_sync_resource_acl_assigned
    ON sync_resource_acl(org_id, assigned_user_id);
CREATE INDEX IF NOT EXISTS idx_sync_resource_acl_department
    ON sync_resource_acl(org_id, department_id);
CREATE INDEX IF NOT EXISTS idx_sync_resource_acl_manager
    ON sync_resource_acl(org_id, manager_user_id);

CREATE TRIGGER IF NOT EXISTS sync_resource_acl_updated_at
AFTER UPDATE ON sync_resource_acl
FOR EACH ROW
BEGIN
    UPDATE sync_resource_acl
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE org_id = NEW.org_id
      AND addon_id = NEW.addon_id
      AND resource_type = NEW.resource_type
      AND resource_id = NEW.resource_id;
END;

CREATE TABLE IF NOT EXISTS sync_explicit_shares (
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    addon_id TEXT NOT NULL,
    resource_type TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    subject_type TEXT NOT NULL CHECK(subject_type IN ('user','node')),
    subject_id TEXT NOT NULL,
    action TEXT NOT NULL CHECK(action IN ('read','write','sync_receive','admin')),
    granted_by TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    granted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    revoked_at TEXT NULL,
    PRIMARY KEY(org_id, addon_id, resource_type, resource_id, subject_type, subject_id, action)
);

CREATE INDEX IF NOT EXISTS idx_sync_explicit_shares_subject
    ON sync_explicit_shares(org_id, subject_type, subject_id, action, revoked_at);
CREATE INDEX IF NOT EXISTS idx_sync_explicit_shares_resource
    ON sync_explicit_shares(org_id, addon_id, resource_type, resource_id, revoked_at);
"#;

// v44 - Sync Policy. Polityka jest konfigurowana przez TentaFlow, nie przez
// addon. Najbardziej szczegolny wpis wygrywa: resource > resource_type > addon.
const SYNC_POLICY: &str = r#"
CREATE TABLE IF NOT EXISTS sync_policies (
    policy_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    addon_id TEXT NOT NULL,
    resource_type TEXT NOT NULL DEFAULT '',
    resource_id TEXT NOT NULL DEFAULT '',
    mode TEXT NOT NULL
        CHECK(mode IN ('local_only','replicated_by_permission','authority_readthrough','authority_write','sharded','ephemeral')),
    authority_node_id TEXT NULL REFERENCES sync_nodes(node_id) ON DELETE SET NULL,
    retention_days INTEGER NULL CHECK(retention_days IS NULL OR retention_days >= 0),
    is_enabled INTEGER NOT NULL DEFAULT 1 CHECK(is_enabled IN (0,1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    CHECK (
        (mode IN ('authority_readthrough','authority_write') AND authority_node_id IS NOT NULL)
        OR (mode NOT IN ('authority_readthrough','authority_write'))
    ),
    CHECK (
        (resource_id = '')
        OR (resource_type <> '')
    ),
    UNIQUE(org_id, addon_id, resource_type, resource_id)
);

CREATE INDEX IF NOT EXISTS idx_sync_policies_lookup
    ON sync_policies(org_id, addon_id, resource_type, resource_id, is_enabled);
CREATE INDEX IF NOT EXISTS idx_sync_policies_authority
    ON sync_policies(authority_node_id, is_enabled);

CREATE TRIGGER IF NOT EXISTS sync_policies_updated_at
AFTER UPDATE ON sync_policies
FOR EACH ROW
BEGIN
    UPDATE sync_policies
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE policy_id = NEW.policy_id;
END;
"#;

const CORE_SYNC_CAPTURES: &str = r#"
CREATE TABLE IF NOT EXISTS __tentaflow_core_sync_captures (
    capture_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    table_name TEXT NOT NULL,
    resource_type TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    primary_key TEXT NOT NULL,
    action TEXT NOT NULL CHECK(action IN ('insert','update','delete')),
    changed_fields_blob BLOB NOT NULL,
    actor_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','ledgered','error')),
    operation_id TEXT NULL,
    error_message TEXT NULL,
    created_at_ms INTEGER NOT NULL,
    ledgered_at_ms INTEGER NULL
);

CREATE INDEX IF NOT EXISTS idx_core_sync_captures_status
    ON __tentaflow_core_sync_captures(status, created_at_ms);
CREATE INDEX IF NOT EXISTS idx_core_sync_captures_resource
    ON __tentaflow_core_sync_captures(org_id, resource_type, resource_id);
CREATE INDEX IF NOT EXISTS idx_core_sync_captures_operation
    ON __tentaflow_core_sync_captures(operation_id);
"#;

// v57 - carry the pre-commit HLC stamp on each core capture row so the ledger
// operation drained later reuses the exact timestamp recorded inside the write
// transaction (not a fresh clock read at drain time), and so the materializer's
// HLC-LWW comparison sees the originating order.
const CORE_SYNC_CAPTURES_HLC: &str = r#"
ALTER TABLE __tentaflow_core_sync_captures ADD COLUMN hlc_wall INTEGER NOT NULL DEFAULT 0;
ALTER TABLE __tentaflow_core_sync_captures ADD COLUMN hlc_logical INTEGER NOT NULL DEFAULT 0;
ALTER TABLE __tentaflow_core_sync_captures ADD COLUMN hlc_node TEXT NOT NULL DEFAULT '';
"#;

const KV_SYNC_CAPTURES: &str = r#"
CREATE TABLE IF NOT EXISTS __tentaflow_kv_sync_captures (
    capture_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    addon_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    storage_key TEXT NOT NULL,
    action TEXT NOT NULL CHECK(action IN ('set','delete')),
    storage_value BLOB NULL,
    actor_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','ledgered','error')),
    operation_id TEXT NULL,
    error_message TEXT NULL,
    created_at_ms INTEGER NOT NULL,
    ledgered_at_ms INTEGER NULL
);

CREATE INDEX IF NOT EXISTS idx_kv_sync_captures_status
    ON __tentaflow_kv_sync_captures(status, created_at_ms);
CREATE INDEX IF NOT EXISTS idx_kv_sync_captures_resource
    ON __tentaflow_kv_sync_captures(org_id, addon_id, instance_id, storage_key);
CREATE INDEX IF NOT EXISTS idx_kv_sync_captures_operation
    ON __tentaflow_kv_sync_captures(operation_id);
"#;

const BLOB_SYNC_CAPTURES: &str = r#"
CREATE TABLE IF NOT EXISTS __tentaflow_blob_sync_captures (
    capture_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    blob_id TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    mime TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0),
    file_path TEXT NOT NULL,
    actor_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','ledgered','error')),
    operation_id TEXT NULL,
    error_message TEXT NULL,
    created_at_ms INTEGER NOT NULL,
    ledgered_at_ms INTEGER NULL
);

CREATE INDEX IF NOT EXISTS idx_blob_sync_captures_status
    ON __tentaflow_blob_sync_captures(status, created_at_ms);
CREATE INDEX IF NOT EXISTS idx_blob_sync_captures_sha
    ON __tentaflow_blob_sync_captures(org_id, sha256);
CREATE INDEX IF NOT EXISTS idx_blob_sync_captures_operation
    ON __tentaflow_blob_sync_captures(operation_id);
"#;

// v55 - last-writer HLC bookmark per synced resource. Phase B will write the
// HLC of the most recently applied operation here so conflict resolution can
// compare an incoming operation against the resource's current version without
// replaying the ledger. Additive in phase A: no write path touches it yet.
const CORE_RESOURCE_VERSIONS: &str = r#"
CREATE TABLE IF NOT EXISTS core_resource_versions (
    resource_type TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    hlc_wall INTEGER NOT NULL,
    hlc_logical INTEGER NOT NULL,
    hlc_node TEXT NOT NULL,
    PRIMARY KEY(resource_type, resource_id)
);
"#;

// F2 P2.a - formalise the legal value set for `model_aliases.strategy`.
// The initial schema declared the column without a CHECK constraint, so
// `round_robin` was already accepted by the storage layer (and the runtime
// `Strategy::from_db` parser maps the literal to `Strategy::RoundRobin`).
// This migration pins the contract: only `first_available` and `round_robin`
// are valid going forward. Any future strategy must edit both this CHECK
// and `services::catalog::Strategy::from_db`.
//
// SQLite cannot ALTER a CHECK constraint in place; we rebuild the table
// using the canonical pattern (CREATE new + INSERT SELECT + DROP old +
// RENAME + recreate index). Idempotent at three levels:
//   * If the live `model_aliases` already has a CHECK that accepts both
//     values (re-run after success), the rebuild repeats but produces an
//     equivalent schema - wasted work, never incorrect.
//   * `model_aliases_new` is dropped at the start so a half-run from a
//     previous attempt cannot collide on the staging table name.
//   * `DROP TABLE IF EXISTS` on the post-rename leftover keeps a partial
//     rerun (process killed between RENAME and index creation) recoverable.
fn model_aliases_strategy_round_robin(conn: &Connection) -> Result<()> {
    // Drop any leftover staging table from a previous interrupted run.
    conn.execute_batch("DROP TABLE IF EXISTS model_aliases_new;")?;

    // Create the rebuilt table with an explicit CHECK constraint. Column
    // order, types and defaults mirror the v1 schema (line 1174) so the
    // INSERT SELECT below is a straight column-for-column copy.
    conn.execute_batch(
        r#"
        CREATE TABLE model_aliases_new (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            alias TEXT UNIQUE NOT NULL,
            target_model TEXT NOT NULL,
            is_active INTEGER NOT NULL DEFAULT 1,
            fallback_targets TEXT DEFAULT NULL,
            strategy TEXT DEFAULT 'first_available'
                CHECK(strategy IN ('first_available','round_robin'))
        );
        INSERT INTO model_aliases_new (id, alias, target_model, is_active, fallback_targets, strategy)
            SELECT id, alias, target_model, is_active, fallback_targets,
                   COALESCE(strategy, 'first_available')
              FROM model_aliases;
        DROP TABLE model_aliases;
        ALTER TABLE model_aliases_new RENAME TO model_aliases;
        CREATE INDEX IF NOT EXISTS idx_model_aliases_alias ON model_aliases(alias);
        "#,
    )?;
    Ok(())
}

// F2 P1.a - multi-tenant foundation. Creates the three control tables
// (organizations, roles, org_memberships), seeds the `org-default` row + the
// five standard roles, then PRAGMA-guards eight existing tables to grow a
// nullable `org_id` column and backfills every pre-existing row to
// `org-default`. Idempotent at every step:
//   * CREATE TABLE / CREATE INDEX use IF NOT EXISTS.
//   * Seeds use INSERT OR IGNORE so a second run leaves the rows untouched.
//   * ADD COLUMN is gated by a PRAGMA table_info probe.
//   * Backfill UPDATE only touches rows where org_id IS NULL - a second run
//     finds zero such rows and is a no-op.
// Backfill is small enough (single SQLite UPDATE per table) to run inline;
// no batching is required because the migration runs inside the per-version
// transaction opened by `db::migrations::run`.
fn setup_multi_tenant(conn: &Connection) -> Result<()> {
    // Step 1: control tables.
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS organizations (
            org_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            slug TEXT NOT NULL UNIQUE,
            contact_email TEXT NULL,
            dpo_contact TEXT NULL,
            retention_policy_json TEXT NULL,
            status TEXT NOT NULL DEFAULT 'active'
                CHECK(status IN ('active','suspended','deleted')),
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_organizations_status ON organizations(status);
        CREATE INDEX IF NOT EXISTS idx_organizations_slug ON organizations(slug);

        CREATE TABLE IF NOT EXISTS roles (
            role_id TEXT PRIMARY KEY,
            name TEXT NOT NULL UNIQUE,
            permissions_json TEXT NOT NULL,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS org_memberships (
            org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
            user_id TEXT NOT NULL,
            role_id TEXT NOT NULL REFERENCES roles(role_id),
            granted_at TEXT NOT NULL,
            granted_by TEXT NOT NULL,
            PRIMARY KEY (org_id, user_id)
        );
        CREATE INDEX IF NOT EXISTS idx_org_memberships_user ON org_memberships(user_id);
        CREATE INDEX IF NOT EXISTS idx_org_memberships_role ON org_memberships(role_id);
        "#,
    )?;

    // Step 2: seed `org-default`. INSERT OR IGNORE keeps the migration
    // idempotent across re-runs and across operators who created the row by
    // hand before re-applying the migration.
    conn.execute(
        "INSERT OR IGNORE INTO organizations \
            (org_id, name, slug, contact_email, dpo_contact, retention_policy_json, status, created_at) \
         VALUES ('org-default', 'Default Organization', 'default', NULL, NULL, NULL, 'active', \
                 strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
        [],
    )?;

    // Step 3: seed five preseed roles. Permission keys chosen to align with
    // the host-fn permission checks already in flight across the codebase
    // (camera.*, service.*, sql.*, vector.*, policy.*, gate.check, flow.invoke,
    // legal.*) plus the new RBAC-specific keys (org.*, user.*, addon.*,
    // rbac.elevate).
    let role_seeds: &[(&str, &str, &[&str])] = &[
        (
            "role-org-admin",
            "org_admin",
            &[
                "org.read",
                "org.write",
                "org.admin",
                "user.read",
                "user.write",
                "user.assign_role",
                "addon.install",
                "addon.upgrade",
                "addon.uninstall",
                "camera.read",
                "camera.write",
                "camera.discover",
                "camera.metadata",
                "service.read",
                "service.call",
                "sql.read",
                "sql.write",
                "vector.read",
                "vector.write",
                "policy.read",
                "policy.write",
                "gate.check",
                "flow.invoke",
                "legal.read",
                "legal.write",
                "rbac.elevate",
                "robot.command",
                "robot.estop",
                "robot.telemetry",
            ],
        ),
        (
            "role-org-operator",
            "org_operator",
            &[
                "org.read",
                "camera.read",
                "camera.write",
                "camera.discover",
                "service.read",
                "service.call",
                "sql.read",
                "vector.read",
                "policy.read",
                "gate.check",
                "flow.invoke",
                "legal.read",
                "robot.command",
                "robot.estop",
                "robot.telemetry",
            ],
        ),
        (
            "role-org-viewer",
            "org_viewer",
            &[
                "org.read",
                "camera.read",
                "service.read",
                "sql.read",
                "vector.read",
                "policy.read",
                "legal.read",
            ],
        ),
        (
            "role-dpo",
            "dpo",
            &[
                "org.read",
                "policy.read",
                "policy.write",
                "gate.check",
                "legal.read",
                "legal.write",
                "rbac.elevate",
            ],
        ),
        (
            "role-supervisor",
            "supervisor",
            &["org.read", "policy.read", "gate.check", "rbac.elevate"],
        ),
    ];
    for (role_id, name, perms) in role_seeds {
        let perms_json = serialize_perms_json(perms);
        conn.execute(
            "INSERT OR IGNORE INTO roles (role_id, name, permissions_json, created_at) \
             VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
            rusqlite::params![role_id, name, perms_json],
        )?;
    }

    // Step 4 + 5 + 6: per-table ADD COLUMN (PRAGMA-guarded) + backfill +
    // index. The eight target tables hold every row that must scope to a
    // tenant from F2 onward. `addon_installations` lives under the name
    // `addons` in this schema (sole canonical addon registry - there is no
    // separate `addon_installations` table); we use the real name to avoid
    // creating a phantom column on a non-existent table.
    let tables: &[&str] = &[
        "users",
        "addons",
        "policy_claims",
        "cameras",
        "recordings",
        "addon_vector_namespaces",
        "audit_log",
        "frame_pickup_log",
    ];
    for table in tables {
        add_org_id_column_if_missing(conn, table)?;
        let sql_backfill = format!(
            "UPDATE {} SET org_id = 'org-default' WHERE org_id IS NULL",
            table
        );
        conn.execute(&sql_backfill, [])?;
        let sql_index = format!(
            "CREATE INDEX IF NOT EXISTS idx_{tbl}_org_id ON {tbl}(org_id)",
            tbl = table
        );
        conn.execute_batch(&sql_index)?;
    }

    Ok(())
}

// PRAGMA-guarded `ALTER TABLE <tbl> ADD COLUMN org_id TEXT NULL`. Idempotent:
// a second run finds the column already present and skips. The column is
// intentionally NULLABLE so the backfill UPDATE that follows is the single
// source of truth for the default-org assignment (an `NOT NULL DEFAULT
// 'org-default'` would silently mask a partial-fail backfill).
fn add_org_id_column_if_missing(conn: &Connection, table: &str) -> Result<()> {
    let pragma_sql = format!("PRAGMA table_info({})", table);
    let mut stmt = conn.prepare(&pragma_sql)?;
    let mut rows = stmt.query([])?;
    let mut has_col = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == "org_id" {
            has_col = true;
            break;
        }
    }
    drop(rows);
    drop(stmt);

    if !has_col {
        let alter_sql = format!("ALTER TABLE {} ADD COLUMN org_id TEXT NULL", table);
        conn.execute_batch(&alter_sql)?;
    }
    Ok(())
}

// Serialize a permission list to canonical JSON without pulling in
// serde_json's value tree. Permission keys never contain `"` or `\` (they
// are dot-delimited ASCII identifiers, validated implicitly by the host-fn
// permission checks elsewhere in the codebase), so a hand-rolled writer is
// safe and avoids the serde_json dependency at the migrations layer.
fn serialize_perms_json(perms: &[&str]) -> String {
    let mut out = String::from("[");
    for (i, p) in perms.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(p);
        out.push('"');
    }
    out.push(']');
    out
}

// F1c P7 - per-user audit attribution. Existing rows pre-dating this migration
// stay with NULL (system / unknown actor); WASM-driven flow invokes from this
// point forward carry `state.user_id` so DoD-9 / DoD-10 reports can join the
// row back to a concrete operator account. NULL remains valid for boot
// recovery, scheduled tasks, and mesh-originated invocations.
//
// SQLite has no `ADD COLUMN IF NOT EXISTS`. We probe PRAGMA table_info first
// so a partial reopen does not redo the ALTER.
fn flow_invocations_add_actor_user_id(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(flow_invocations)")?;
    let mut rows = stmt.query([])?;
    let mut has_col = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == "actor_user_id" {
            has_col = true;
            break;
        }
    }
    drop(rows);
    drop(stmt);

    if !has_col {
        conn.execute_batch(
            "ALTER TABLE flow_invocations ADD COLUMN actor_user_id TEXT NULL \
                 REFERENCES user_accounts(id);",
        )?;
    }
    Ok(())
}

// F1c P6 - persist the ONVIF device-service URL and the profile token chosen
// at `camera_add_v1` time so the credentials-rotation path can re-derive the
// RTSP URI without forcing the operator to re-run discovery. Both columns
// are nullable: rows added under `vendor='rtsp'` (or pre-P6 ONVIF rows added
// by hand) keep NULL.
//
// SQLite has no `ADD COLUMN IF NOT EXISTS`. We read PRAGMA table_info first
// and skip the ALTER when the column already exists so the migration is
// idempotent across partial-run reopens.
fn cameras_add_onvif_metadata_columns(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(cameras)")?;
    let mut rows = stmt.query([])?;
    let mut has_url = false;
    let mut has_token = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == "onvif_url" {
            has_url = true;
        } else if name == "onvif_profile_token" {
            has_token = true;
        }
    }
    drop(rows);
    drop(stmt);

    if !has_url {
        conn.execute_batch("ALTER TABLE cameras ADD COLUMN onvif_url TEXT NULL;")?;
    }
    if !has_token {
        conn.execute_batch("ALTER TABLE cameras ADD COLUMN onvif_profile_token TEXT NULL;")?;
    }
    Ok(())
}

// F1c P5 - runtime tracking of in-flight and historical flow invocations
// issued via flow_invoke_v1.
const FLOW_INVOCATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS flow_invocations (
    id TEXT PRIMARY KEY,
    addon_id TEXT NOT NULL,
    flow_id TEXT NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    status TEXT NOT NULL,
    error TEXT,
    result_toml TEXT,
    operators_completed INTEGER NOT NULL DEFAULT 0,
    operators_total INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_flow_invocations_addon ON flow_invocations(addon_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_flow_invocations_running ON flow_invocations(status) WHERE status='running';
"#;

// F1c P4 - policy/claims engine tables. `policy_claims` records DPIA / FRIA
// approvals or legal grants issued by an administrator (via CLI). Each claim
// can be scoped globally (addon NULL) or narrowed to a specific addon and
// optionally a single namespace / alias id. Claims expire automatically
// (`valid_until`) and can be revoked at any time (`revoked_at` set non-NULL).
// `policy_claim_signatures` carries the multi-signer requirement - at least
// one signer per required role (typically DPO + supervisor) is enforced by
// the engine when verifying. `signature_b64` is optional: NULL means manual
// admin acknowledgment recorded via CLI; populated means a cryptographic
// Ed25519 signature exists alongside the manual approval (verified
// opportunistically - manual ack is the contract today, the signature is a
// future-proofed audit anchor).
const POLICY_CLAIMS: &str = r#"
CREATE TABLE IF NOT EXISTS policy_claims (
    claim_id TEXT PRIMARY KEY,
    claim_type TEXT NOT NULL,
    label TEXT NOT NULL,
    subject TEXT NULL,
    scope TEXT NULL,
    document_uri TEXT NULL,
    scope_addon_id TEXT NULL,
    scope_namespace TEXT NULL,
    valid_from TEXT NOT NULL,
    valid_until TEXT NOT NULL,
    revoked_at TEXT NULL,
    revoked_reason TEXT NULL,
    issued_by_user TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_policy_claims_type ON policy_claims(claim_type);
CREATE INDEX IF NOT EXISTS idx_policy_claims_scope ON policy_claims(scope_addon_id, scope_namespace);

CREATE TABLE IF NOT EXISTS policy_claim_signatures (
    claim_id TEXT NOT NULL REFERENCES policy_claims(claim_id) ON DELETE CASCADE,
    signer_role TEXT NOT NULL,
    signer_user TEXT NOT NULL,
    signed_at TEXT NOT NULL,
    signature_b64 TEXT NULL,
    PRIMARY KEY (claim_id, signer_role, signer_user)
);
CREATE INDEX IF NOT EXISTS idx_policy_claim_sig_claim ON policy_claim_signatures(claim_id);
"#;

// F1c P3 - per-addon per-namespace HNSW vector index registry. The on-disk
// HNSW file lives at `file_path` (`<HOME>/.tentaflow/addons/<addon_id>/vectors/
// <namespace>.usearch`); this table mirrors the (addon_id, namespace) pair to
// the on-disk file plus the index geometry (`dim`, `metric`) so the namespace
// can be reopened after process restart without consulting the manifest.
// `count` is a best-effort cache updated on each upsert/delete - the
// authoritative size lives inside usearch.
const ADDON_VECTOR_NAMESPACES: &str = r#"
CREATE TABLE IF NOT EXISTS addon_vector_namespaces (
    addon_id TEXT NOT NULL,
    namespace TEXT NOT NULL,
    dim INTEGER NOT NULL CHECK(dim >= 1 AND dim <= 4096),
    metric TEXT NOT NULL CHECK(metric IN ('cosine', 'euclidean', 'dot')),
    count INTEGER NOT NULL DEFAULT 0,
    file_path TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (addon_id, namespace)
);
CREATE INDEX IF NOT EXISTS idx_addon_vector_ns_addon ON addon_vector_namespaces(addon_id);
"#;

// v52 - declared metadata field schema for a vector namespace, stored as a JSON
// array of {name, type, indexed} (the universal FieldSpec). Persisting it lets
// any access path (get / get_or_create) reconstruct the backend with the right
// column types, and lets reconciliation diff the manifest against the live
// collection on addon update. Default '[]' = no metadata fields (back-compat).
const ADDON_VECTOR_NAMESPACES_FIELDS: &str = r#"
ALTER TABLE addon_vector_namespaces ADD COLUMN fields_json TEXT NOT NULL DEFAULT '[]';
"#;

// v53 - whether the namespace carries a sparse vector field (hybrid search).
// Fixed at namespace creation: the backend collection gets a sparse column only
// when this is 1. 0 = dense-only (default, back-compat).
const ADDON_VECTOR_NAMESPACES_SPARSE: &str = r#"
ALTER TABLE addon_vector_namespaces ADD COLUMN sparse INTEGER NOT NULL DEFAULT 0;
"#;

// F1c P2 - admin-managed allowlist of Ed25519 public keys that may sign
// addon UI bundles. `key_b64` is the canonical 44-char base64 form (32 raw
// bytes). The table is intentionally NOT seeded: an empty trust store means
// no externally-published UI addon installs until an operator explicitly
// runs `tentaflow-cli addon trust-key`. `added_by_user` is reserved for the
// future RBAC subject (F1c P7); NULL for keys added pre-RBAC or via CLI
// without an authenticated session.
const TRUSTED_PUBLISHERS: &str = r#"
CREATE TABLE IF NOT EXISTS trusted_publishers (
    key_b64 TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    added_at TEXT NOT NULL,
    added_by_user TEXT NULL,
    contact TEXT NULL
);
CREATE INDEX IF NOT EXISTS idx_trusted_publishers_label ON trusted_publishers(label);
"#;

// F1b P4 - Merkle hash chain for `audit_log` (DoD-15). Adds two BLOB columns:
//   - `prev_hash` (32 B) - copy of the previous row's `hash`, or NULL when
//     the chain has not started yet (pre-P4 legacy rows).
//   - `hash` (32 B) - `SHA256(canonical(row) || prev_hash)`.
//
// Existing F1a / pre-P4 rows keep NULL in both columns - `audit/verify.rs`
// counts them as `legacy_unchained` so a verify-after-upgrade run does not
// flag the entire pre-upgrade history as tampered. Every new row written
// through `audit_log_with_risk` after this migration MUST populate both
// columns.
//
// Idempotent via PRAGMA table_info - re-running the migration on a DB that
// already has the columns (e.g. partial earlier run that committed the
// _migrations row separately) is a no-op.
fn audit_log_add_merkle_chain_columns(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(audit_log)")?;
    let mut rows = stmt.query([])?;
    let mut has_prev_hash = false;
    let mut has_hash = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == "prev_hash" {
            has_prev_hash = true;
        } else if name == "hash" {
            has_hash = true;
        }
    }
    drop(rows);
    drop(stmt);

    if !has_prev_hash {
        conn.execute_batch("ALTER TABLE audit_log ADD COLUMN prev_hash BLOB NULL;")?;
    }
    if !has_hash {
        conn.execute_batch("ALTER TABLE audit_log ADD COLUMN hash BLOB NULL;")?;
    }
    Ok(())
}

// F1b P3.C-2 - add a nullable `source_node_id` column to `frame_pickup_log`
// so the pickup handler can record which peer's HMAC key validated the
// token (NULL when the token verified locally). The audit query
// "from which node was this frame fetched?" needs the column even though
// SQLite has no easy `ADD COLUMN IF NOT EXISTS` - we read PRAGMA
// table_info first and skip the ALTER when the column already exists so
// the migration is idempotent if a partial earlier run committed the
// _migrations row separately from the ALTER (or if an operator added
// the column out of band).
fn frame_pickup_log_add_source_node_id(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(frame_pickup_log)")?;
    let mut rows = stmt.query([])?;
    let mut has_col = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == "source_node_id" {
            has_col = true;
            break;
        }
    }
    drop(rows);
    drop(stmt);
    if !has_col {
        conn.execute_batch("ALTER TABLE frame_pickup_log ADD COLUMN source_node_id TEXT NULL;")?;
    }
    Ok(())
}

// F1a M1.W8 - TentaVision recording manager registry. One row per artifact
// (snapshot PNG or segment MP4) saved by an addon via `recording_save_*_v1`
// host functions. `ref` is the public addon-facing identifier
// (`snap_<uuid>` / `clip_<uuid>`). `file_path` is the absolute on-disk
// location under `~/.tentaflow/recordings/<camera_id>/{snapshots,segments}/`.
// `hash_sha256` is content hash for integrity / dedup, `retention_class` is
// copied from `cameras.retention_class` at save time (audit chain). F1a does
// no automatic purge - `purged_at` is set by `recording_purge_v1`.
const RECORDINGS_TABLE: &str = r#"
CREATE TABLE recordings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ref TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('snapshot','segment')),
    owner_addon_id TEXT NOT NULL,
    camera_id TEXT NOT NULL,
    file_path TEXT NOT NULL,
    file_size_bytes INTEGER NOT NULL,
    duration_ms INTEGER NULL,
    width INTEGER NULL,
    height INTEGER NULL,
    pixel_format TEXT NULL,
    hash_sha256 TEXT NOT NULL,
    retention_class TEXT NOT NULL CHECK(retention_class IN ('A','B','C','Unclassified')),
    created_at INTEGER NOT NULL,
    purged_at INTEGER NULL
);
CREATE UNIQUE INDEX idx_recordings_ref_active ON recordings(ref) WHERE purged_at IS NULL;
CREATE INDEX idx_recordings_owner ON recordings(owner_addon_id, purged_at);
CREATE INDEX idx_recordings_camera ON recordings(camera_id, purged_at);
"#;

// F1a M1.W6 - TentaVision camera ingest registry. One row per camera owned
// by an addon. F1a only supports `fake_file` vendor (mp4 loop via GStreamer
// filesrc). `credentials_encrypted` carries opaque AES-GCM blob for vendors
// that need auth (unused for fake_file). `fps_actual` + `last_frame_at`
// expose health snapshot without a separate timeseries table.
const CAMERAS_TABLE: &str = r#"
CREATE TABLE cameras (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    camera_id TEXT NOT NULL,
    owner_addon_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    vendor TEXT NOT NULL CHECK(vendor IN ('fake_file')),
    url TEXT NOT NULL,
    credentials_encrypted BLOB NULL,
    profile TEXT NOT NULL DEFAULT 'default',
    target_fps INTEGER NOT NULL DEFAULT 30 CHECK(target_fps > 0 AND target_fps <= 60),
    resolution_width INTEGER NULL,
    resolution_height INTEGER NULL,
    retention_class TEXT NOT NULL DEFAULT 'C' CHECK(retention_class IN ('A','B','C','Unclassified')),
    status TEXT NOT NULL DEFAULT 'offline' CHECK(status IN ('offline','online','error','starting','stopping')),
    status_message TEXT NULL,
    fps_actual REAL NULL,
    last_frame_at INTEGER NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    removed_at INTEGER NULL
);
CREATE UNIQUE INDEX idx_cameras_camera_id_active ON cameras(camera_id) WHERE removed_at IS NULL;
CREATE INDEX idx_cameras_owner ON cameras(owner_addon_id, removed_at);
CREATE INDEX idx_cameras_status ON cameras(status, removed_at);
"#;

// F1b P1.A - extend `cameras.vendor` CHECK to allow `rtsp` and `onvif` next to
// the existing `fake_file`. SQLite cannot ALTER a CHECK constraint in-place,
// so we rebuild the table: create `cameras_new` with the new CHECK, copy rows
// 1:1, drop the old table, rename, recreate indexes. Foreign keys are turned
// off during the rebuild (SQLite requirement for safe table swap) and
// re-enabled at the end. `DROP TABLE IF EXISTS cameras_new` guards against a
// partial earlier run leaving the scratch table behind.
const CAMERAS_VENDOR_CHECK_RTSP_ONVIF: &str = r#"
PRAGMA foreign_keys = OFF;

DROP TABLE IF EXISTS cameras_new;

CREATE TABLE cameras_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    camera_id TEXT NOT NULL,
    owner_addon_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    vendor TEXT NOT NULL CHECK(vendor IN ('fake_file', 'rtsp', 'onvif')),
    url TEXT NOT NULL,
    credentials_encrypted BLOB NULL,
    profile TEXT NOT NULL DEFAULT 'default',
    target_fps INTEGER NOT NULL DEFAULT 30 CHECK(target_fps > 0 AND target_fps <= 60),
    resolution_width INTEGER NULL,
    resolution_height INTEGER NULL,
    retention_class TEXT NOT NULL DEFAULT 'C' CHECK(retention_class IN ('A','B','C','Unclassified')),
    status TEXT NOT NULL DEFAULT 'offline' CHECK(status IN ('offline','online','error','starting','stopping')),
    status_message TEXT NULL,
    fps_actual REAL NULL,
    last_frame_at INTEGER NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    removed_at INTEGER NULL
);

INSERT INTO cameras_new (
    id, camera_id, owner_addon_id, display_name, vendor, url,
    credentials_encrypted, profile, target_fps, resolution_width,
    resolution_height, retention_class, status, status_message,
    fps_actual, last_frame_at, created_at, updated_at, removed_at
)
SELECT
    id, camera_id, owner_addon_id, display_name, vendor, url,
    credentials_encrypted, profile, target_fps, resolution_width,
    resolution_height, retention_class, status, status_message,
    fps_actual, last_frame_at, created_at, updated_at, removed_at
FROM cameras;

DROP TABLE cameras;
ALTER TABLE cameras_new RENAME TO cameras;

CREATE UNIQUE INDEX idx_cameras_camera_id_active ON cameras(camera_id) WHERE removed_at IS NULL;
CREATE INDEX idx_cameras_owner ON cameras(owner_addon_id, removed_at);
CREATE INDEX idx_cameras_status ON cameras(status, removed_at);

PRAGMA foreign_keys = ON;
"#;

const CAMERAS_VENDOR_CHECK_LOCAL_SOURCES: &str = r#"
PRAGMA foreign_keys = OFF;

DROP TABLE IF EXISTS cameras_new;

CREATE TABLE cameras_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    camera_id TEXT NOT NULL,
    owner_addon_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    vendor TEXT NOT NULL CHECK(vendor IN ('fake_file', 'rtsp', 'onvif', 'local_camera', 'v4l2')),
    url TEXT NOT NULL,
    credentials_encrypted BLOB NULL,
    profile TEXT NOT NULL DEFAULT 'default',
    target_fps INTEGER NOT NULL DEFAULT 30 CHECK(target_fps > 0 AND target_fps <= 60),
    resolution_width INTEGER NULL,
    resolution_height INTEGER NULL,
    retention_class TEXT NOT NULL DEFAULT 'C' CHECK(retention_class IN ('A','B','C','Unclassified')),
    status TEXT NOT NULL DEFAULT 'offline' CHECK(status IN ('offline','online','error','starting','stopping')),
    status_message TEXT NULL,
    fps_actual REAL NULL,
    last_frame_at INTEGER NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    removed_at INTEGER NULL,
    onvif_url TEXT NULL,
    onvif_profile_token TEXT NULL,
    metadata_supported INTEGER NOT NULL DEFAULT 0 CHECK(metadata_supported IN (0,1)),
    org_id TEXT NOT NULL DEFAULT 'org-default'
);

INSERT INTO cameras_new (
    id, camera_id, owner_addon_id, display_name, vendor, url,
    credentials_encrypted, profile, target_fps, resolution_width,
    resolution_height, retention_class, status, status_message,
    fps_actual, last_frame_at, created_at, updated_at, removed_at,
    onvif_url, onvif_profile_token, metadata_supported, org_id
)
SELECT
    id, camera_id, owner_addon_id, display_name, vendor, url,
    credentials_encrypted, profile, target_fps, resolution_width,
    resolution_height, retention_class, status, status_message,
    fps_actual, last_frame_at, created_at, updated_at, removed_at,
    onvif_url, onvif_profile_token, metadata_supported,
    COALESCE(org_id, 'org-default')
FROM cameras;

DROP TABLE cameras;
ALTER TABLE cameras_new RENAME TO cameras;

CREATE UNIQUE INDEX idx_cameras_camera_id_active ON cameras(camera_id) WHERE removed_at IS NULL;
CREATE INDEX idx_cameras_owner ON cameras(owner_addon_id, removed_at);
CREATE INDEX idx_cameras_status ON cameras(status, removed_at);
CREATE INDEX idx_cameras_org_id ON cameras(org_id);

PRAGMA foreign_keys = ON;
"#;

// Adds the 'webrtc' vendor (robot/device backed cameras) to the CHECK. Rebuilds
// the table because SQLite cannot alter a CHECK in place. Schema mirrors the
// CURRENT cameras table: CAMERAS_VENDOR_CHECK_LOCAL_SOURCES + the later
// analysis_fps (v78) and analysis_flow_id (v79) columns. Ungated by feature -
// the schema must be identical regardless of build features.
const CAMERAS_VENDOR_CHECK_WEBRTC: &str = r#"
PRAGMA foreign_keys = OFF;

DROP TABLE IF EXISTS cameras_new;

CREATE TABLE cameras_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    camera_id TEXT NOT NULL,
    owner_addon_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    vendor TEXT NOT NULL CHECK(vendor IN ('fake_file', 'rtsp', 'onvif', 'local_camera', 'v4l2', 'webrtc')),
    url TEXT NOT NULL,
    credentials_encrypted BLOB NULL,
    profile TEXT NOT NULL DEFAULT 'default',
    target_fps INTEGER NOT NULL DEFAULT 30 CHECK(target_fps > 0 AND target_fps <= 60),
    resolution_width INTEGER NULL,
    resolution_height INTEGER NULL,
    retention_class TEXT NOT NULL DEFAULT 'C' CHECK(retention_class IN ('A','B','C','Unclassified')),
    status TEXT NOT NULL DEFAULT 'offline' CHECK(status IN ('offline','online','error','starting','stopping')),
    status_message TEXT NULL,
    fps_actual REAL NULL,
    last_frame_at INTEGER NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    removed_at INTEGER NULL,
    onvif_url TEXT NULL,
    onvif_profile_token TEXT NULL,
    metadata_supported INTEGER NOT NULL DEFAULT 0 CHECK(metadata_supported IN (0,1)),
    org_id TEXT NOT NULL DEFAULT 'org-default',
    analysis_fps INTEGER NOT NULL DEFAULT 10,
    analysis_flow_id TEXT NULL
);

INSERT INTO cameras_new (
    id, camera_id, owner_addon_id, display_name, vendor, url,
    credentials_encrypted, profile, target_fps, resolution_width,
    resolution_height, retention_class, status, status_message,
    fps_actual, last_frame_at, created_at, updated_at, removed_at,
    onvif_url, onvif_profile_token, metadata_supported, org_id,
    analysis_fps, analysis_flow_id
)
SELECT
    id, camera_id, owner_addon_id, display_name, vendor, url,
    credentials_encrypted, profile, target_fps, resolution_width,
    resolution_height, retention_class, status, status_message,
    fps_actual, last_frame_at, created_at, updated_at, removed_at,
    onvif_url, onvif_profile_token, metadata_supported,
    COALESCE(org_id, 'org-default'), analysis_fps, analysis_flow_id
FROM cameras;

DROP TABLE cameras;
ALTER TABLE cameras_new RENAME TO cameras;

CREATE UNIQUE INDEX idx_cameras_camera_id_active ON cameras(camera_id) WHERE removed_at IS NULL;
CREATE INDEX idx_cameras_owner ON cameras(owner_addon_id, removed_at);
CREATE INDEX idx_cameras_status ON cameras(status, removed_at);
CREATE INDEX idx_cameras_org_id ON cameras(org_id);

PRAGMA foreign_keys = ON;
"#;

// F1a §6.6 v0.6.0 - readonly aliases per Chunk C decision. Permission was
// renamed from `alias.manage` (rollback removed CRUD ABI) to `alias.read`.
// Idempotent UPDATEs touch only rows whose string column literally stores
// `alias.manage`; `addon_declared_permissions.permission_type` uses the
// same string semantics as the other catalogs (manifest [[permission]].id).
const RENAME_ALIAS_MANAGE_TO_READ: &str = r#"
UPDATE addon_permissions
   SET permission_id = 'alias.read'
 WHERE permission_id = 'alias.manage';
UPDATE addon_permission_defaults
   SET permission_id = 'alias.read'
 WHERE permission_id = 'alias.manage';
UPDATE addon_permission_catalog
   SET permission_id = 'alias.read'
 WHERE permission_id = 'alias.manage';
UPDATE addon_declared_permissions
   SET permission_type = 'alias.read'
 WHERE permission_type = 'alias.manage';
"#;

// F1a §6.6 v0.6.0 Chunk C - per-alias visibility scope.
// Three levels: `private` (only owner addon may resolve), `restricted`
// (whitelist in `model_alias_consumers`), `public` (any addon may resolve).
// PK = alias_id (1:1 with model_aliases). Default `private` from manifest
// is set explicitly at install time; this CHECK has no DEFAULT so writes
// must declare visibility.
const MODEL_ALIAS_VISIBILITY: &str = r#"
CREATE TABLE model_alias_visibility (
    alias_id INTEGER PRIMARY KEY REFERENCES model_aliases(id) ON DELETE CASCADE,
    visibility TEXT NOT NULL CHECK(visibility IN ('private','restricted','public')),
    updated_at INTEGER NOT NULL,
    updated_by_user_id INTEGER NULL
);
"#;

// F1a §6.6 v0.6.0 Chunk C - explicit consumer whitelist for `restricted`
// aliases. Owner declares `allowed_consumers = [...]` in manifest; install
// writes one row per consumer with `granted_by_user_id = NULL` (auto from
// manifest). Admin can later add/remove rows via M16b. PK guarantees one
// row per (alias, consumer) pair.
const MODEL_ALIAS_CONSUMERS: &str = r#"
CREATE TABLE model_alias_consumers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alias_id INTEGER NOT NULL REFERENCES model_aliases(id) ON DELETE CASCADE,
    consumer_addon_id TEXT NOT NULL,
    granted_by_user_id INTEGER NULL,
    granted_at INTEGER NOT NULL,
    revoked_at INTEGER NULL,
    UNIQUE(alias_id, consumer_addon_id)
);
CREATE INDEX idx_alias_consumers_lookup ON model_alias_consumers(consumer_addon_id, alias_id);
"#;

// F1a §6.6 v0.6.0 Chunk C - per-model visibility. Two levels only
// (`restricted` default, `public`). `model_id` is a free-form TEXT key -
// no FK because there is no `models` table in v0.6.0; the registry of
// "known model ids" lives in services + manual config. `restricted` is
// the default at the SQL layer so unknown models cannot be reached by
// addons without explicit grant.
const MODEL_VISIBILITY: &str = r#"
CREATE TABLE model_visibility (
    model_id TEXT PRIMARY KEY,
    visibility TEXT NOT NULL CHECK(visibility IN ('restricted','public')) DEFAULT 'restricted',
    updated_at INTEGER NOT NULL,
    updated_by_user_id INTEGER NULL
);
"#;

// F1a §6.6 v0.6.0 Chunk C - model consumer whitelist (symmetric to
// `model_alias_consumers`). `model_id` TEXT free-form (no FK).
const MODEL_CONSUMERS: &str = r#"
CREATE TABLE model_consumers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    model_id TEXT NOT NULL,
    consumer_addon_id TEXT NOT NULL,
    granted_by_user_id INTEGER NULL,
    granted_at INTEGER NOT NULL,
    revoked_at INTEGER NULL,
    UNIQUE(model_id, consumer_addon_id)
);
CREATE INDEX idx_model_consumers_lookup ON model_consumers(consumer_addon_id, model_id);
"#;

// F1a §6.6 v0.6.0 Chunk C - consumer-side declaration `[[uses_alias]]`.
// `alias_target_name` stores the alias name (not id) because a consumer
// can declare its intent to use an alias BEFORE that alias' owner addon
// is installed; the row then stays `pending` until reconciliation runs
// at owner install time. Index `(alias_target_name, grant_status)` is
// hit by reconcile lookups; `(addon_id, grant_status)` by the resolver
// permission gate.
const ADDON_USES_ALIAS: &str = r#"
CREATE TABLE addon_uses_alias (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    alias_target_name TEXT NOT NULL,
    required INTEGER NOT NULL CHECK(required IN (0,1)),
    reason TEXT NOT NULL,
    grant_status TEXT NOT NULL CHECK(grant_status IN ('pending','granted','denied','auto_granted')),
    grant_decided_at INTEGER NULL,
    grant_decided_by_user_id INTEGER NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(addon_id, alias_target_name)
);
CREATE INDEX idx_addon_uses_alias_target ON addon_uses_alias(alias_target_name, grant_status);
CREATE INDEX idx_addon_uses_alias_addon ON addon_uses_alias(addon_id, grant_status);
"#;

// F1a §6.6 v0.6.0 Chunk C - consumer-side declaration `[[uses_model]]`.
// Same pending/reconcile pattern as `addon_uses_alias` but keyed on the
// free-form `model_id` string. `model_visibility` defaults to
// `restricted`, so unknown-model declarations stay `pending` until an
// admin explicitly grants (no auto-grant by absence of policy).
const ADDON_USES_MODEL: &str = r#"
CREATE TABLE addon_uses_model (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    model_target_name TEXT NOT NULL,
    required INTEGER NOT NULL CHECK(required IN (0,1)),
    reason TEXT NOT NULL,
    grant_status TEXT NOT NULL CHECK(grant_status IN ('pending','granted','denied','auto_granted')),
    grant_decided_at INTEGER NULL,
    grant_decided_by_user_id INTEGER NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(addon_id, model_target_name)
);
CREATE INDEX idx_addon_uses_model_target ON addon_uses_model(model_target_name, grant_status);
CREATE INDEX idx_addon_uses_model_addon ON addon_uses_model(addon_id, grant_status);
"#;

// After M1.W5: teams-bot declares aliases via [[alias]] manifest section.
// Hard-coded TEAMS_BOT_ALIASES const and activate/deactivate helpers were
// removed from addon/mod.rs. This migration backfills owner records for
// existing teams-bot aliases on already-deployed databases so the new
// owner-aware code path treats them correctly (start/stop activate/
// deactivate, uninstall preserves owner row for audit trail).
const TEAMS_BOT_ALIASES_OWNERSHIP_BACKFILL: &str = r#"
INSERT OR IGNORE INTO model_alias_owners (alias_id, owner_type, owner_id, created_at)
SELECT id, 'addon', 'teams-bot', datetime('now')
FROM model_aliases
WHERE alias IN ('teams-stt', 'teams-tts', 'teams-summary', 'teams-vision-face', 'teams-vision-emotion');
"#;

// F1a §6.5 - tabela powiazania aliasu z wlascicielem (addon lub manual).
// Pozwala odroznic aliasy stworzone automatycznie przez install addonu od
// tych wpisanych recznie przez admina (M1.W5 zacznie ja zasilac).
const MODEL_ALIAS_OWNERS: &str = r#"
CREATE TABLE model_alias_owners (
    alias_id INTEGER PRIMARY KEY REFERENCES model_aliases(id) ON DELETE CASCADE,
    owner_type TEXT NOT NULL CHECK(owner_type IN ('addon', 'manual')),
    owner_id TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_alias_owners_addon ON model_alias_owners(owner_type, owner_id);
"#;

// F1a §6.5 - log wywolan aliasow AI. Kazdy alias_call (M1.W6) zapisuje
// rekord z target_used, request_id, fallback_chain_position; pozwala na
// debug fallback chain w UI M16 i metryki per alias.
const ALIAS_CALLS: &str = r#"
CREATE TABLE alias_calls (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alias_id INTEGER NOT NULL REFERENCES model_aliases(id) ON DELETE CASCADE,
    alias_name TEXT NOT NULL,
    method TEXT,
    target_used TEXT NOT NULL,
    target_node_id TEXT,
    service_id TEXT,
    caller_addon_id TEXT,
    caller_user_id INTEGER,
    request_id TEXT,
    duration_ms INTEGER,
    payload_bytes INTEGER,
    response_bytes INTEGER,
    fallback_used INTEGER DEFAULT 0,
    fallback_chain_position INTEGER,
    result TEXT NOT NULL CHECK(result IN ('ok','error','no_target','timeout','permission_denied','gate_denied')),
    error_code TEXT,
    ts INTEGER NOT NULL
);
CREATE INDEX idx_alias_calls_alias_ts ON alias_calls(alias_id, ts);
CREATE INDEX idx_alias_calls_addon_ts ON alias_calls(caller_addon_id, ts);
CREATE INDEX idx_alias_calls_request_id ON alias_calls(request_id);
CREATE INDEX idx_alias_calls_fallback ON alias_calls(alias_id, fallback_used) WHERE fallback_used=1;
"#;

// F1a §6.5 - historia zmian aliasu (before/after snapshot, change_type,
// reason). UI M16 (alias detail panel) pokazuje audit trail; admin moze
// rollback przez wstawienie nowego rekordu z before_snapshot.
// Brak FK na model_aliases - alias mogl byc juz usuniety, ale historia
// musi pozostac (compliance F1a §6.2.Y).
const MODEL_ALIAS_CHANGES: &str = r#"
CREATE TABLE model_alias_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alias_id INTEGER NOT NULL,
    alias_name TEXT NOT NULL,
    changed_by_user_id INTEGER,
    changed_by_addon_id TEXT,
    before_snapshot TEXT,
    after_snapshot TEXT,
    change_type TEXT NOT NULL CHECK(change_type IN
        ('create','target_change','fallback_change','strategy_change',
         'activate','deactivate','delete','suggested_default_change')),
    reason TEXT,
    ts INTEGER NOT NULL
);
CREATE INDEX idx_alias_changes_alias ON model_alias_changes(alias_id);
CREATE INDEX idx_alias_changes_user_ts ON model_alias_changes(changed_by_user_id, ts);
"#;

// F1a §6.6 - change history for direct model access control, mirroring
// `model_alias_changes` for the model subtree. Records visibility flips and
// consumer grant/revoke events as before/after JSON snapshots so the admin
// Access panel can render an audit trail (compliance F1a §6.2.Y).
// `model_id` is free-form TEXT (no `models` table to FK against); no FK on
// the changer either (audit row must survive addon/user deletion).
const MODEL_VISIBILITY_CHANGES: &str = r#"
CREATE TABLE model_visibility_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    model_id TEXT NOT NULL,
    changed_by_user_id INTEGER,
    changed_by_addon_id TEXT,
    before_snapshot TEXT,
    after_snapshot TEXT,
    change_type TEXT NOT NULL CHECK(change_type IN
        ('visibility_change','consumer_grant','consumer_revoke')),
    reason TEXT,
    ts INTEGER NOT NULL
);
CREATE INDEX idx_model_visibility_changes_model ON model_visibility_changes(model_id);
CREATE INDEX idx_model_visibility_changes_user_ts ON model_visibility_changes(changed_by_user_id, ts);
"#;

// F1a §6.5 - wykonanie migracji per-addon SQL storage. PRIMARY KEY
// (addon_id, migration_name) zapewnia idempotencje. Hash chroni przed
// "podmiana" tresci migracji po jej aplikacji.
const ADDON_MIGRATIONS_APPLIED: &str = r#"
CREATE TABLE addon_migrations_applied (
    addon_id TEXT NOT NULL,
    migration_name TEXT NOT NULL,
    migration_hash TEXT NOT NULL,
    applied_at TEXT NOT NULL DEFAULT (datetime('now')),
    applied_in_addon_version TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('success', 'failed', 'partial')),
    error_message TEXT,
    duration_ms INTEGER,
    PRIMARY KEY (addon_id, migration_name)
);
CREATE INDEX idx_addon_migrations_status ON addon_migrations_applied(addon_id, status);
"#;

// F1a §6.5 - log pickupow surowych ramek (frame_ref) przez serwisy AI.
// Token zawarty w frame_ref ma TTL; rdzen weryfikuje go przy pickupie
// i loguje wynik (ok / token_invalid / token_expired / frame_purged /
// unauthorized). UI compliance M22 pokazuje time-to-pickup.
const FRAME_PICKUP_LOG: &str = r#"
CREATE TABLE frame_pickup_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    raw_frame_ref TEXT NOT NULL,
    service_id TEXT NOT NULL,
    caller_addon_id TEXT,
    request_id TEXT NOT NULL,
    picked_up_at INTEGER NOT NULL,
    result TEXT NOT NULL CHECK(result IN ('ok','token_invalid','token_expired','frame_purged','unauthorized'))
);
CREATE INDEX idx_frame_pickup_ref ON frame_pickup_log(raw_frame_ref);
CREATE INDEX idx_frame_pickup_request ON frame_pickup_log(request_id);
CREATE INDEX idx_frame_pickup_service_ts ON frame_pickup_log(service_id, picked_up_at);
"#;

// Rozszerzenie audit_log o pola wymagane przez F1a §6.2.Y:
// - risk_class - klasyfikacja RODO (A/B/C/unclassified); wpisy klasy B/C maja
//   indeks partial dla szybkich kwerend zgodnosciowych.
// - related_claim_id - powiazanie wpisu z claim (gate evaluation, F2).
// - request_id - korelacja wielu wpisow w obrebie jednego wywolania service_call
//   lub spans flow execution.
// SQLite nie wspiera CHECK przy ALTER TABLE - walidacja po stronie Rust w
// audit/mod.rs (RiskClass enum).
const AUDIT_LOG_RISK_CLASS: &str = r#"
ALTER TABLE audit_log ADD COLUMN risk_class TEXT NOT NULL DEFAULT 'unclassified';
ALTER TABLE audit_log ADD COLUMN related_claim_id TEXT;
ALTER TABLE audit_log ADD COLUMN request_id TEXT;
CREATE INDEX idx_audit_risk_class ON audit_log(risk_class) WHERE risk_class IN ('B','C');
CREATE INDEX idx_audit_claim ON audit_log(related_claim_id) WHERE related_claim_id IS NOT NULL;
CREATE INDEX idx_audit_request_id ON audit_log(request_id);
"#;

// params_schema: JSON-Schema-like opis pol konfiguracyjnych per node type.
// GUI flow builder rendere dynamic form z tej deklaracji (typ string z enum
// → select, number z range → slider, boolean → toggle, format=textarea →
// textarea, type=model_picker z `category` → dynamic dropdown z
// model_registry filtrowane po category). Bez tej kolumny config tab w
// builderze byl pusty bo wczytywal `template.params_schema` ktore byl
// undefined.
const FLOW_NODE_TEMPLATES_PARAMS_SCHEMA: &str = r#"
ALTER TABLE flow_node_templates ADD COLUMN params_schema TEXT;
"#;

// progress_message: krotki status text aktualizowany przez supervisor /
// detached deploy task podczas Starting (np. "warming up - alive 30s,
// waiting for /v1/models"). GUI snapshot pokazuje obok statusu, zeby
// user widzial PROGRES startu serwisu (vLLM cold start ~3 min, klient
// inaczej widzi tylko "Starting" przez kilka minut bez feedbacku).
//
// Health_last_err zostaje DEDYKOWANE dla bledow zdrowia (failed probe).
// Progress_message jest informacyjne, NULL gdy nic do powiedzenia.
const SERVICES_PROGRESS_MESSAGE: &str = r#"
ALTER TABLE services ADD COLUMN progress_message TEXT;
"#;

// deployed_source_hash: sha256 drzewa zrodel bundla (docker/native) z momentu
// deployu. build.rs liczy aktualny hash do manifestu; snapshot porownuje oba i
// wystawia flage update_available. Pusty = serwis embedded/external lub deploy
// sprzed tej kolumny (brak danych, brak falszywego alarmu o aktualizacji).
const SERVICES_DEPLOYED_SOURCE_HASH: &str = r#"
ALTER TABLE services ADD COLUMN deployed_source_hash TEXT NOT NULL DEFAULT '';
"#;

// Rename edge fieldow w flow_json: `from`/`to` -> `from_node`/`to_node`.
// GUI canvas (flows-builder/canvas.js) oczekuje `from_node`/`to_node`, seed
// historycznie pisal `from`/`to`. Bez tego edytor flow pokazuje nodes bez
// polaczen i flow zachowuje sie jakby byl pojedynczym blokiem.
// `replace()` w SQLite jest binarnie bezpieczny i podmienia substring;
// ograniczamy do flows.flow_json + flow_versions.flow_json zeby nie tknac
// settings/config z innymi `"from":` (np. mail, oauth).
const FLOW_JSON_RENAME_EDGE_FIELDS: &str = r#"
UPDATE flows
   SET flow_json = replace(replace(flow_json, '{"from":', '{"from_node":'), ',"to":', ',"to_node":')
 WHERE flow_json LIKE '%"edges"%';
UPDATE flow_versions
   SET flow_json = replace(replace(flow_json, '{"from":', '{"from_node":'), ',"to":', ',"to_node":')
 WHERE flow_json LIKE '%"edges"%';
"#;

// Squashed v1 mial uproszczona schema deployments (brak: deploy_id unique,
// node_id, phase, progress_pct, image_tag, container_name, user_id; pole
// `error_text` zamiast `error_message`). Repository i log_bus pisza do
// pelnego zestawu kolumn - bez tego startup czysci stale rows wybucha
// "no such column: error_message" i kazdy deploy progress update padl
// niewidocznie. deployments to log historii - drop+recreate akceptowalne.
const DEPLOYMENTS_FULL_COLUMNS: &str = r#"
DROP INDEX IF EXISTS idx_deployments_slug;
DROP TABLE IF EXISTS deployments;
CREATE TABLE deployments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    deploy_id TEXT NOT NULL UNIQUE,
    engine_id TEXT NOT NULL,
    deploy_method TEXT NOT NULL,
    node_id TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'deploying',
    phase TEXT NOT NULL DEFAULT '',
    progress_pct INTEGER NOT NULL DEFAULT 0,
    image_tag TEXT NOT NULL DEFAULT '',
    container_name TEXT NOT NULL DEFAULT '',
    config_json TEXT NOT NULL DEFAULT '{}',
    user_id TEXT,
    started_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    finished_at TIMESTAMP,
    error_message TEXT,
    log_tail TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_deployments_deploy_id ON deployments(deploy_id);
CREATE INDEX idx_deployments_engine ON deployments(engine_id);
"#;

const DEPLOYMENT_JOBS_AS_SERVICES: &str = r#"
CREATE TABLE services_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    engine_id TEXT NOT NULL,
    category TEXT NOT NULL,
    display_name TEXT NOT NULL,
    deploy_method TEXT NOT NULL CHECK(deploy_method IN ('docker','native_embedded','native_binary','native_python_bundle','external')),
    transport TEXT NOT NULL CHECK(transport IN ('embedded','http_direct','sidecar_quic','external_http')),
    status TEXT NOT NULL CHECK(status IN ('deploying','starting','running','degraded','failed','stopped','interrupted')) DEFAULT 'starting',
    pinned INTEGER NOT NULL DEFAULT 0,
    paused INTEGER NOT NULL DEFAULT 0,
    runtime_pid INTEGER,
    runtime_port INTEGER,
    sidecar_quic_port INTEGER,
    endpoint_url TEXT,
    config_json TEXT NOT NULL DEFAULT '{}',
    active_deploy_id TEXT NOT NULL DEFAULT '',
    last_deploy_id TEXT NOT NULL DEFAULT '',
    deployment_progress_pct INTEGER NOT NULL DEFAULT 0,
    health_last_ok TIMESTAMP,
    health_last_err TEXT,
    progress_message TEXT,
    restart_count INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);

INSERT INTO services_new (
    id, engine_id, category, display_name, deploy_method, transport, status,
    pinned, paused, runtime_pid, runtime_port, sidecar_quic_port, endpoint_url,
    config_json, active_deploy_id, last_deploy_id, deployment_progress_pct,
    health_last_ok, health_last_err, progress_message,
    restart_count, created_at, updated_at
)
SELECT
    id, engine_id, category, display_name, deploy_method, transport, status,
    pinned, paused, runtime_pid, runtime_port, sidecar_quic_port, endpoint_url,
    config_json, '', '', 0, health_last_ok, health_last_err, progress_message,
    restart_count, created_at, updated_at
FROM services;

DROP TABLE services;
ALTER TABLE services_new RENAME TO services;
CREATE INDEX idx_services_status ON services(status);
CREATE INDEX idx_services_engine ON services(engine_id);
CREATE INDEX idx_services_category ON services(category);
CREATE INDEX idx_services_active_deploy ON services(active_deploy_id);

ALTER TABLE deployments ADD COLUMN target_service_id INTEGER;
ALTER TABLE deployments ADD COLUMN resume_policy TEXT NOT NULL DEFAULT 'manual';
ALTER TABLE deployments ADD COLUMN resume_attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE deployments ADD COLUMN updated_at TIMESTAMP NOT NULL DEFAULT '';

UPDATE deployments
   SET status = CASE status
       WHEN 'queued' THEN 'deploying'
       WHEN 'building' THEN 'deploying'
       WHEN 'running' THEN 'deploying'
       WHEN 'failure' THEN 'failed'
       ELSE status
   END,
       updated_at = COALESCE(finished_at, started_at, datetime('now'));

CREATE INDEX IF NOT EXISTS idx_deployments_status ON deployments(status);
CREATE INDEX IF NOT EXISTS idx_deployments_node ON deployments(node_id);
CREATE INDEX IF NOT EXISTS idx_deployments_target_service ON deployments(target_service_id);
"#;

// SQLite nie pozwala na ALTER TABLE dla CHECK constraintu - robimy klasyczne
// rebuild-via-temp-table. flow_executions to log historii, mozna stracic
// rzedy ktore i tak juz padly na CHECK (status='completed' nigdy do bazy
// nie trafil).
const FLOW_EXECUTIONS_ALLOW_COMPLETED: &str = r#"
CREATE TABLE flow_executions_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL REFERENCES flows(id),
    request_id TEXT,
    model TEXT,
    started_at TEXT,
    finished_at TEXT,
    status TEXT CHECK(status IN ('running','success','completed','error','cancelled')),
    execution_log TEXT,
    total_latency_ms INTEGER,
    total_tokens INTEGER
);
INSERT INTO flow_executions_new (id, flow_id, request_id, model, started_at, finished_at, status, execution_log, total_latency_ms, total_tokens)
    SELECT id, flow_id, request_id, model, started_at, finished_at, status, execution_log, total_latency_ms, total_tokens FROM flow_executions;
DROP TABLE flow_executions;
ALTER TABLE flow_executions_new RENAME TO flow_executions;
CREATE INDEX idx_flow_executions_flow ON flow_executions(flow_id);
CREATE INDEX idx_flow_executions_status ON flow_executions(status);
"#;

const INITIAL_SCHEMA: &str = r#"
CREATE TABLE api_keys (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key_hash TEXT NOT NULL UNIQUE,
    key_prefix TEXT NOT NULL,
    name TEXT NOT NULL,
    rate_limit_rps INTEGER NOT NULL DEFAULT 100,
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    last_used_at TEXT,
    owner_user_id TEXT
);
CREATE INDEX idx_api_keys_prefix ON api_keys(key_prefix);
CREATE INDEX idx_apikeys_owner ON api_keys(owner_user_id);

CREATE TABLE service_aliases (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alias TEXT NOT NULL UNIQUE,
    target_service_id INTEGER NOT NULL REFERENCES services(id) ON DELETE CASCADE
);
CREATE INDEX idx_service_aliases_target ON service_aliases(target_service_id);

CREATE TABLE settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'admin' CHECK(role IN ('admin','viewer')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    last_login_at TEXT,
    must_change_password INTEGER NOT NULL DEFAULT 1,
    preferred_language TEXT
);

CREATE TABLE model_aliases (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    alias TEXT UNIQUE NOT NULL,
    target_model TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1,
    fallback_targets TEXT DEFAULT NULL,
    strategy TEXT DEFAULT 'first_available'
);
CREATE INDEX idx_model_aliases_alias ON model_aliases(alias);

CREATE TABLE flows (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    version INTEGER DEFAULT 1,
    is_default INTEGER NOT NULL DEFAULT 0,
    service_type TEXT,
    flow_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','active','decoded')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    published_model_name TEXT NULL
);
CREATE INDEX idx_flows_status ON flows(status);
CREATE INDEX idx_flows_service_type ON flows(service_type);
CREATE INDEX idx_flows_default_lookup ON flows(is_default, service_type, status);
CREATE UNIQUE INDEX idx_flows_published_model_name
    ON flows(published_model_name)
    WHERE published_model_name IS NOT NULL;

CREATE TABLE flow_model_bindings (
    id TEXT PRIMARY KEY NOT NULL,
    flow_id TEXT NOT NULL REFERENCES flows(id) ON DELETE CASCADE,
    model_pattern TEXT NOT NULL UNIQUE,
    priority INTEGER DEFAULT 0
);
CREATE INDEX idx_flow_model_bindings_flow ON flow_model_bindings(flow_id);
CREATE INDEX idx_flow_model_bindings_priority ON flow_model_bindings(flow_id, priority);

CREATE TABLE flow_node_templates (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_type TEXT NOT NULL,
    category TEXT NOT NULL CHECK(category IN ('trigger','service','transform','logic','output')),
    label TEXT NOT NULL,
    description TEXT,
    default_config TEXT NOT NULL DEFAULT '{}',
    icon TEXT
);
CREATE INDEX idx_flow_node_templates_category ON flow_node_templates(category);
CREATE UNIQUE INDEX idx_flow_node_templates_type_unique ON flow_node_templates(node_type);

CREATE TABLE pii_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    category TEXT NOT NULL,
    pattern TEXT NOT NULL,
    replacement TEXT NOT NULL DEFAULT '[UKRYTY]',
    is_active INTEGER NOT NULL DEFAULT 1,
    priority INTEGER DEFAULT 0,
    description TEXT,
    test_examples TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_pii_rules_active ON pii_rules(is_active, priority);
CREATE UNIQUE INDEX idx_pii_rules_name_unique ON pii_rules(name);

CREATE TABLE fast_path_patterns (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    module TEXT NOT NULL,
    pattern_type TEXT NOT NULL,
    pattern TEXT NOT NULL,
    match_type TEXT NOT NULL DEFAULT 'exact' CHECK(match_type IN ('exact','starts_with','contains','regex','length')),
    result_json TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1,
    priority INTEGER DEFAULT 0
);
CREATE INDEX idx_fast_path_module ON fast_path_patterns(module, pattern_type);
CREATE INDEX idx_fast_path_active_module ON fast_path_patterns(module, is_active, priority);
CREATE UNIQUE INDEX idx_fast_path_module_pattern_unique ON fast_path_patterns(module, pattern_type, pattern);

CREATE TABLE tts_cleaning_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_type TEXT NOT NULL CHECK(rule_type IN ('abbreviation','phonetic','emoji_range','regex_remove')),
    pattern TEXT NOT NULL,
    replacement TEXT,
    language TEXT NOT NULL DEFAULT 'pl',
    is_active INTEGER NOT NULL DEFAULT 1,
    priority INTEGER DEFAULT 0
);
CREATE INDEX idx_tts_rules_active ON tts_cleaning_rules(is_active, priority);
CREATE UNIQUE INDEX idx_tts_rules_type_pattern_unique ON tts_cleaning_rules(rule_type, pattern);

CREATE TABLE flow_executions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL REFERENCES flows(id),
    request_id TEXT,
    model TEXT,
    started_at TEXT,
    finished_at TEXT,
    status TEXT CHECK(status IN ('running','success','completed','error','cancelled')),
    execution_log TEXT,
    total_latency_ms INTEGER,
    total_tokens INTEGER
);
CREATE INDEX idx_flow_executions_flow ON flow_executions(flow_id);
CREATE INDEX idx_flow_executions_status ON flow_executions(status);

CREATE TABLE registries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    registry_type TEXT NOT NULL DEFAULT 'custom',
    url TEXT NOT NULL,
    username TEXT NOT NULL DEFAULT '',
    password_encrypted TEXT NOT NULL DEFAULT '',
    is_active INTEGER NOT NULL DEFAULT 1,
    skip_tls_verify INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_registries_name ON registries(name);

CREATE TABLE user_accounts (
    id TEXT PRIMARY KEY NOT NULL,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    email TEXT DEFAULT '',
    is_active INTEGER NOT NULL DEFAULT 1,
    is_admin INTEGER NOT NULL DEFAULT 0,
    sso_provider TEXT DEFAULT NULL,
    sso_subject TEXT DEFAULT NULL,
    last_login_at TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    must_change_password INTEGER NOT NULL DEFAULT 0,
    role TEXT NOT NULL DEFAULT 'user',
    preferred_language TEXT
);

CREATE TABLE user_groups (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE,
    description TEXT DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE group_members (
    group_id TEXT NOT NULL REFERENCES user_groups(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, user_id)
);

CREATE TABLE sso_providers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    provider_type TEXT NOT NULL CHECK(provider_type IN ('oidc','azure_ad','google','adfs','authentik')),
    client_id TEXT NOT NULL,
    client_secret_encrypted TEXT NOT NULL,
    discovery_url TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    auto_create_users INTEGER NOT NULL DEFAULT 0,
    default_group_id TEXT REFERENCES user_groups(id),
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE addons (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    description TEXT DEFAULT '',
    author TEXT DEFAULT '',
    platforms TEXT NOT NULL DEFAULT 'all',
    manifest_json TEXT NOT NULL DEFAULT '{}',
    is_enabled INTEGER NOT NULL DEFAULT 1,
    is_system INTEGER NOT NULL DEFAULT 0,
    installed_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    skill_md TEXT,
    keywords_json TEXT NOT NULL DEFAULT '[]',
    category TEXT NOT NULL DEFAULT '',
    disambiguation_json TEXT NOT NULL DEFAULT '[]',
    admin_only INTEGER NOT NULL DEFAULT 0,
    icon TEXT,
    runtime TEXT NOT NULL DEFAULT 'wasmtime',
    wasm_size_bytes INTEGER NOT NULL DEFAULT 0,
    license TEXT NOT NULL DEFAULT '',
    show_in_catalog INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE addon_secrets (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    user_id TEXT,
    key TEXT NOT NULL,
    value_encrypted TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(addon_id, user_id, key)
);

CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    timestamp TEXT NOT NULL DEFAULT (datetime('now')),
    user_id TEXT,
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
    severity TEXT NOT NULL DEFAULT 'info'
);
CREATE INDEX idx_audit_log_timestamp ON audit_log(timestamp);
CREATE INDEX idx_audit_log_user ON audit_log(user_id);
CREATE INDEX idx_audit_log_addon ON audit_log(addon_id);
CREATE INDEX idx_audit_log_severity ON audit_log(severity);

CREATE TABLE sync_exclusions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    group_id TEXT REFERENCES user_groups(id) ON DELETE CASCADE,
    resource_type TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(group_id, resource_type)
);

CREATE TABLE trusted_nodes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id TEXT NOT NULL UNIQUE,
    public_key TEXT NOT NULL,
    hostname TEXT DEFAULT '',
    approved_by TEXT DEFAULT '',
    approved_at TEXT NOT NULL DEFAULT (datetime('now')),
    is_active INTEGER NOT NULL DEFAULT 1,
    last_addresses TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_trusted_nodes_node_id ON trusted_nodes(node_id);

CREATE TABLE pending_pairings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    remote_node_id TEXT NOT NULL,
    pin_code TEXT NOT NULL,
    direction TEXT NOT NULL CHECK(direction IN ('outgoing','incoming')),
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_pending_pairings_node ON pending_pairings(remote_node_id);

CREATE TABLE addon_resource_limits (
    addon_id TEXT NOT NULL UNIQUE,
    max_instances INTEGER NOT NULL DEFAULT 0,
    cpu_limit_ms_per_min INTEGER NOT NULL DEFAULT 0,
    ram_limit_mb INTEGER NOT NULL DEFAULT 0,
    gpu_enabled INTEGER NOT NULL DEFAULT 1,
    vram_limit_mb INTEGER NOT NULL DEFAULT 0,
    storage_limit_mb INTEGER NOT NULL DEFAULT 0,
    http_requests_per_min INTEGER NOT NULL DEFAULT 0,
    llm_tokens_per_min INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    fuel_limit INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_addon_resource_limits_addon ON addon_resource_limits(addon_id);

CREATE TABLE addon_config (
    addon_id TEXT NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    is_secret INTEGER NOT NULL DEFAULT 0,
    updated_by TEXT,
    PRIMARY KEY (addon_id, key)
);

CREATE TABLE addon_permissions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    subject_type TEXT NOT NULL CHECK(subject_type IN ('user','group')),
    subject_id TEXT NOT NULL,
    permission_id TEXT NOT NULL,
    granted INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    grant_mode TEXT NOT NULL DEFAULT 'inherit'
        CHECK(grant_mode IN ('allow','deny','inherit')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_by TEXT REFERENCES user_accounts(id) ON DELETE SET NULL,
    UNIQUE(addon_id, subject_type, subject_id, permission_id)
);

CREATE TABLE addon_storage (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    instance_id TEXT NOT NULL,
    storage_key TEXT NOT NULL,
    storage_value BLOB,
    value_size_bytes INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(addon_id, instance_id, storage_key)
);
CREATE INDEX idx_addon_storage_addon ON addon_storage(addon_id);

CREATE TABLE addon_instances (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    instance_id TEXT NOT NULL UNIQUE,
    instance_name TEXT,
    status TEXT NOT NULL DEFAULT 'stopped',
    created_by TEXT,
    started_at TEXT,
    stopped_at TEXT
);
CREATE INDEX idx_addon_instances_addon ON addon_instances(addon_id);

CREATE TABLE addon_wasm (
    addon_id TEXT NOT NULL UNIQUE,
    wasm_bytes BLOB NOT NULL
);

CREATE TABLE addon_tools (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    description TEXT DEFAULT '',
    parameters_schema_json TEXT DEFAULT '{}',
    return_schema_json TEXT,
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    keywords_json TEXT NOT NULL DEFAULT '[]',
    UNIQUE(addon_id, tool_name)
);
CREATE INDEX idx_addon_tools_addon ON addon_tools(addon_id);

CREATE TABLE addon_declared_permissions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    permission_type TEXT NOT NULL,
    UNIQUE(addon_id, permission_type)
);
CREATE INDEX idx_addon_declared_perms_addon ON addon_declared_permissions(addon_id);

CREATE TABLE addon_network_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    rule_id TEXT NOT NULL,
    protocol TEXT NOT NULL CHECK(protocol IN ('tcp','udp')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    description TEXT DEFAULT '',
    required INTEGER NOT NULL DEFAULT 0,
    approved INTEGER NOT NULL DEFAULT 0,
    approved_by TEXT,
    approved_at TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(addon_id, rule_id)
);
CREATE INDEX idx_addon_network_rules_addon ON addon_network_rules(addon_id);

CREATE TABLE clusters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cluster_id TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    description TEXT DEFAULT '',
    strategy TEXT NOT NULL DEFAULT 'distributed',
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    total_vram_mb INTEGER DEFAULT 0,
    total_ram_mb INTEGER DEFAULT 0,
    total_cpu_cores INTEGER DEFAULT 0,
    bottleneck_speed_mbps INTEGER DEFAULT 0,
    interconnect_type TEXT DEFAULT '',
    failover_enabled INTEGER NOT NULL DEFAULT 0,
    failover_target TEXT,
    health_check_interval_ms INTEGER NOT NULL DEFAULT 5000,
    timeout_ms INTEGER NOT NULL DEFAULT 10000
);
CREATE INDEX idx_clusters_cluster_id ON clusters(cluster_id);

CREATE TABLE cluster_members (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cluster_id TEXT NOT NULL REFERENCES clusters(cluster_id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'worker',
    joined_at TEXT NOT NULL DEFAULT (datetime('now')),
    interface_name TEXT DEFAULT '',
    interface_ip TEXT DEFAULT '',
    interface_speed_mbps INTEGER DEFAULT 0,
    interface_type TEXT DEFAULT '',
    UNIQUE(cluster_id, node_id)
);
CREATE INDEX idx_cluster_members_cluster ON cluster_members(cluster_id);
CREATE INDEX idx_cluster_members_node ON cluster_members(node_id);

CREATE TABLE revoked_nodes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id TEXT NOT NULL UNIQUE,
    revoked_at TEXT NOT NULL DEFAULT (datetime('now')),
    revoked_by TEXT
);
CREATE INDEX idx_revoked_nodes_node_id ON revoked_nodes(node_id);

CREATE TABLE voice_profiles (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    centroid BLOB NOT NULL,
    sample_count INTEGER NOT NULL DEFAULT 0,
    reliability_score REAL NOT NULL DEFAULT 0.0,
    source TEXT NOT NULL DEFAULT 'manual',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    enrolled_at TEXT NOT NULL DEFAULT (datetime('now')),
    last_seen_at TEXT,
    total_utterances INTEGER NOT NULL DEFAULT 0,
    first_name TEXT NOT NULL DEFAULT '',
    last_name TEXT,
    nickname TEXT
);
CREATE INDEX idx_voice_profiles_name ON voice_profiles(name);
CREATE INDEX idx_voice_profiles_last_seen ON voice_profiles(last_seen_at);
CREATE INDEX idx_voice_profiles_first_last ON voice_profiles(first_name, last_name);
CREATE INDEX idx_voice_profiles_nickname ON voice_profiles(nickname);

CREATE TABLE voice_profile_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    profile_id INTEGER NOT NULL REFERENCES voice_profiles(id) ON DELETE CASCADE,
    embedding BLOB NOT NULL,
    duration_ms INTEGER NOT NULL,
    snr_db REAL NOT NULL DEFAULT 0.0,
    intra_similarity REAL NOT NULL DEFAULT 0.0,
    meeting_id TEXT,
    source TEXT NOT NULL DEFAULT 'enrollment',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_voice_samples_profile ON voice_profile_samples(profile_id);
CREATE INDEX idx_voice_samples_created ON voice_profile_samples(created_at);

CREATE TABLE voice_temp_speakers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    meeting_id TEXT NOT NULL,
    temp_label TEXT NOT NULL,
    embeddings_blob BLOB NOT NULL,
    sample_count INTEGER NOT NULL DEFAULT 0,
    total_duration_ms INTEGER NOT NULL DEFAULT 0,
    assigned_profile_id INTEGER REFERENCES voice_profiles(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(meeting_id, temp_label)
);
CREATE INDEX idx_voice_temp_meeting ON voice_temp_speakers(meeting_id);
CREATE INDEX idx_voice_temp_assigned ON voice_temp_speakers(assigned_profile_id);

CREATE TABLE meeting_sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    meeting_key TEXT NOT NULL UNIQUE,
    meeting_url TEXT,
    title TEXT,
    started_at TEXT NOT NULL DEFAULT (datetime('now')),
    last_activity_at TEXT NOT NULL DEFAULT (datetime('now')),
    status TEXT NOT NULL DEFAULT 'ended',
    ended_at TEXT,
    container_id TEXT,
    container_name TEXT,
    quic_port INTEGER,
    vnc_port INTEGER,
    novnc_port INTEGER,
    bot_endpoint_id TEXT,
    bot_secret_key_hex TEXT,
    platform TEXT,
    owner_user_id TEXT,
    lifecycle_stage TEXT DEFAULT 'idle',
    lifecycle_details TEXT,
    lifecycle_updated_at TEXT,
    backend_stt_model TEXT,
    backend_tts_model TEXT,
    backend_summarization_model TEXT,
    backend_diarization_model TEXT,
    backend_streaming_latency_ms INTEGER,
    backend_enrolled_speakers INTEGER,
    backend_total_participants INTEGER
);
CREATE INDEX idx_meeting_sessions_started ON meeting_sessions(started_at DESC);
CREATE INDEX idx_meeting_sessions_last_activity ON meeting_sessions(last_activity_at DESC);
CREATE INDEX idx_meeting_sessions_status ON meeting_sessions(status);
CREATE INDEX idx_meeting_sessions_owner ON meeting_sessions(owner_user_id);

CREATE TABLE meeting_transcripts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id INTEGER NOT NULL REFERENCES meeting_sessions(id) ON DELETE CASCADE,
    timestamp_ms INTEGER NOT NULL,
    speaker TEXT NOT NULL,
    profile_id INTEGER,
    confidence REAL,
    is_enrolled INTEGER NOT NULL DEFAULT 0,
    text TEXT NOT NULL,
    model TEXT NOT NULL
);
CREATE INDEX idx_meeting_transcripts_session ON meeting_transcripts(session_id, timestamp_ms);

CREATE TABLE flow_versions (
    id TEXT PRIMARY KEY NOT NULL,
    flow_id TEXT NOT NULL REFERENCES flows(id) ON DELETE CASCADE,
    version_num INTEGER NOT NULL,
    flow_json TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    status TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    created_by TEXT,
    UNIQUE(flow_id, version_num)
);
CREATE INDEX idx_flow_versions_flow_id ON flow_versions(flow_id, version_num DESC);

CREATE TABLE addon_permission_defaults (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    permission_id TEXT NOT NULL,
    grant_mode TEXT NOT NULL CHECK(grant_mode IN ('allow','deny')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_by TEXT REFERENCES user_accounts(id) ON DELETE SET NULL,
    UNIQUE(addon_id, permission_id)
);
CREATE INDEX idx_addon_perm_defaults_addon ON addon_permission_defaults(addon_id);

CREATE TABLE addon_visibility (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    group_id TEXT NOT NULL REFERENCES user_groups(id) ON DELETE CASCADE,
    visible INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_by TEXT REFERENCES user_accounts(id) ON DELETE SET NULL,
    UNIQUE(addon_id, group_id)
);
CREATE INDEX idx_addon_visibility_addon ON addon_visibility(addon_id);
CREATE INDEX idx_addon_visibility_group ON addon_visibility(group_id);

CREATE TABLE addon_permission_catalog (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    permission_id TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    risk TEXT NOT NULL DEFAULT 'low' CHECK(risk IN ('low','medium','high','critical')),
    sort_order INTEGER NOT NULL DEFAULT 0,
    UNIQUE(addon_id, permission_id)
);
CREATE INDEX idx_addon_perm_catalog_addon ON addon_permission_catalog(addon_id);

CREATE TABLE addon_oauth_providers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    authorize_url TEXT NOT NULL,
    token_url TEXT NOT NULL,
    revoke_url TEXT,
    scopes TEXT NOT NULL DEFAULT '',
    mode TEXT NOT NULL DEFAULT 'individual'
        CHECK(mode IN ('global','individual','none')),
    pkce INTEGER NOT NULL DEFAULT 1,
    UNIQUE(addon_id, provider_id)
);
CREATE INDEX idx_addon_oauth_providers_addon ON addon_oauth_providers(addon_id);

CREATE TABLE addon_oauth_config (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    addon_id TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    client_id TEXT NOT NULL DEFAULT '',
    client_secret_encrypted BLOB,
    redirect_uri TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_by TEXT REFERENCES user_accounts(id) ON DELETE SET NULL,
    oauth_mode TEXT NOT NULL DEFAULT 'individual'
        CHECK(oauth_mode IN ('global','individual','none')),
    UNIQUE(addon_id, provider_id)
);
CREATE INDEX idx_addon_oauth_config_addon ON addon_oauth_config(addon_id);

CREATE TABLE oauth_pending_states (
    state TEXT PRIMARY KEY,
    user_id TEXT REFERENCES user_accounts(id) ON DELETE CASCADE,
    addon_id TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('global','individual')),
    code_verifier TEXT NOT NULL DEFAULT '',
    redirect_after TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    expires_at TEXT NOT NULL
);
CREATE INDEX idx_oauth_pending_states_expires ON oauth_pending_states(expires_at);

CREATE TABLE addon_network_config (
    addon_id TEXT NOT NULL PRIMARY KEY,
    allowed_hosts TEXT NOT NULL DEFAULT '[]',
    blocked_hosts TEXT NOT NULL DEFAULT '[]',
    mode TEXT NOT NULL DEFAULT 'strict' CHECK(mode IN ('strict','permissive')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_by TEXT
);

CREATE TABLE user_oauth_accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT REFERENCES user_accounts(id) ON DELETE CASCADE,
    addon_id TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    external_account_id TEXT NOT NULL DEFAULT '',
    display_name TEXT NOT NULL DEFAULT '',
    access_token_encrypted BLOB,
    refresh_token_encrypted BLOB,
    token_type TEXT NOT NULL DEFAULT 'Bearer',
    scopes TEXT NOT NULL DEFAULT '',
    expires_at TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    last_used_at TEXT,
    revoked INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX uq_user_oauth_individual
    ON user_oauth_accounts(user_id, addon_id, provider_id)
    WHERE user_id IS NOT NULL;
CREATE UNIQUE INDEX uq_user_oauth_global
    ON user_oauth_accounts(addon_id, provider_id)
    WHERE user_id IS NULL;
CREATE INDEX idx_user_oauth_accounts_user ON user_oauth_accounts(user_id);
CREATE INDEX idx_user_oauth_accounts_addon ON user_oauth_accounts(addon_id);
CREATE INDEX idx_user_oauth_accounts_addon_provider ON user_oauth_accounts(addon_id, provider_id);

CREATE TABLE notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    title TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT '',
    pinned INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_notes_user ON notes(user_id);
CREATE INDEX idx_notes_user_updated ON notes(user_id, updated_at DESC);

CREATE TABLE meeting_port_allocations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    port INTEGER NOT NULL,
    kind TEXT NOT NULL,
    session_id INTEGER NOT NULL REFERENCES meeting_sessions(id) ON DELETE CASCADE,
    allocated_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(port, kind)
);
CREATE INDEX idx_meeting_port_allocations_session ON meeting_port_allocations(session_id);

CREATE TABLE meeting_settings (
    user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (user_id, key)
);

CREATE TABLE mesh_topology (
    node_id TEXT PRIMARY KEY,
    hostname TEXT NOT NULL DEFAULT '',
    platform TEXT NOT NULL DEFAULT '',
    os_info TEXT NOT NULL DEFAULT '',
    connected_to TEXT NOT NULL DEFAULT '[]',
    direct_addrs TEXT NOT NULL DEFAULT '[]',
    port INTEGER NOT NULL DEFAULT 0,
    services_json TEXT NOT NULL DEFAULT '[]',
    models_json TEXT NOT NULL DEFAULT '[]',
    last_epoch INTEGER NOT NULL DEFAULT 0,
    last_seen_ms INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_mesh_topology_last_seen ON mesh_topology(last_seen_ms DESC);

CREATE TABLE resource_permissions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    resource_type TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    subject_type TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    access_level TEXT NOT NULL CHECK(access_level IN ('allow','deny')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(resource_type, resource_id, subject_type, subject_id)
);
CREATE INDEX idx_resperm_subject ON resource_permissions(subject_type, subject_id);
CREATE INDEX idx_resperm_resource ON resource_permissions(resource_type, resource_id);

CREATE TABLE prompts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    prompt_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    content TEXT NOT NULL,
    prompt_type TEXT NOT NULL CHECK(prompt_type IN ('system','suffix','template','user')),
    default_model TEXT,
    variables TEXT,
    cache_priority INTEGER DEFAULT 50,
    is_active INTEGER NOT NULL DEFAULT 1,
    version INTEGER DEFAULT 1,
    language TEXT NOT NULL DEFAULT 'pl',
    is_system INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(prompt_id, language)
);
CREATE INDEX idx_prompts_prompt_id ON prompts(prompt_id);
CREATE INDEX idx_prompts_language ON prompts(language);

CREATE TABLE meeting_summaries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    decisions_text TEXT NOT NULL DEFAULT '',
    summary_text TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    FOREIGN KEY (session_id) REFERENCES meeting_sessions(id) ON DELETE CASCADE
);
CREATE INDEX idx_meeting_summaries_session ON meeting_summaries(session_id, created_at DESC);

CREATE TABLE meeting_action_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id INTEGER NOT NULL,
    owner TEXT NOT NULL,
    task TEXT NOT NULL,
    deadline TEXT,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK(status IN ('pending','done','cancelled')),
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    FOREIGN KEY (session_id) REFERENCES meeting_sessions(id) ON DELETE CASCADE,
    UNIQUE(session_id, content_hash)
);
CREATE INDEX idx_meeting_action_items_session ON meeting_action_items(session_id, status, created_at DESC);

CREATE TABLE teams_bot_wake_words (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    word TEXT NOT NULL UNIQUE COLLATE NOCASE,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE services (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    engine_id TEXT NOT NULL,
    category TEXT NOT NULL,
    display_name TEXT NOT NULL,
    deploy_method TEXT NOT NULL CHECK(deploy_method IN ('docker','native_embedded','native_binary','native_python_bundle','external')),
    transport TEXT NOT NULL CHECK(transport IN ('embedded','http_direct','sidecar_quic','external_http')),
    status TEXT NOT NULL CHECK(status IN ('deploying','starting','running','degraded','failed','stopped','interrupted')) DEFAULT 'starting',
    pinned INTEGER NOT NULL DEFAULT 0,
    paused INTEGER NOT NULL DEFAULT 0,
    runtime_pid INTEGER,
    runtime_port INTEGER,
    sidecar_quic_port INTEGER,
    endpoint_url TEXT,
    config_json TEXT NOT NULL DEFAULT '{}',
    active_deploy_id TEXT NOT NULL DEFAULT '',
    last_deploy_id TEXT NOT NULL DEFAULT '',
    deployment_progress_pct INTEGER NOT NULL DEFAULT 0,
    health_last_ok TIMESTAMP,
    health_last_err TEXT,
    -- progress_message dodawany przez migration 5 (services_progress_message).
    -- Nie dodajemy tu zeby ALTER TABLE w migracji nie zwalil "duplicate column"
    -- na fresh DB.
    restart_count INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX idx_services_status ON services(status);
CREATE INDEX idx_services_engine ON services(engine_id);
CREATE INDEX idx_services_category ON services(category);

CREATE TABLE model_registry (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    service_id INTEGER NOT NULL REFERENCES services(id) ON DELETE CASCADE,
    model_name TEXT NOT NULL,
    display_name TEXT,
    capabilities TEXT NOT NULL DEFAULT '[]',
    context_length INTEGER,
    quantization TEXT,
    is_default INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(service_id, model_name)
);
CREATE INDEX idx_models_service ON model_registry(service_id);
CREATE INDEX idx_models_name ON model_registry(model_name);

CREATE TABLE deployments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    deploy_id TEXT NOT NULL UNIQUE,
    engine_id TEXT NOT NULL,
    deploy_method TEXT NOT NULL,
    node_id TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'deploying',
    phase TEXT NOT NULL DEFAULT '',
    progress_pct INTEGER NOT NULL DEFAULT 0,
    image_tag TEXT NOT NULL DEFAULT '',
    container_name TEXT NOT NULL DEFAULT '',
    config_json TEXT NOT NULL DEFAULT '{}',
    user_id TEXT,
    started_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    finished_at TIMESTAMP,
    error_message TEXT,
    log_tail TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_deployments_deploy_id ON deployments(deploy_id);
CREATE INDEX idx_deployments_engine ON deployments(engine_id);

CREATE TABLE peer_persisted (
    node_id        BLOB PRIMARY KEY,
    pubkey         BLOB NOT NULL,
    trust_state    INTEGER NOT NULL DEFAULT 0,
    hostname       TEXT,
    platform       TEXT,
    role           INTEGER NOT NULL DEFAULT 0,
    last_seen_ms   INTEGER NOT NULL DEFAULT 0,
    persisted_ver  INTEGER NOT NULL DEFAULT 0,
    updated_at_ms  INTEGER NOT NULL
);

CREATE TABLE peer_hints (
    node_id     BLOB NOT NULL,
    hint_kind   INTEGER NOT NULL,
    payload     TEXT NOT NULL,
    last_ok_ms  INTEGER,
    fail_count  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (node_id, hint_kind, payload),
    FOREIGN KEY (node_id) REFERENCES peer_persisted(node_id) ON DELETE CASCADE
);
CREATE INDEX idx_peer_hints_node ON peer_hints(node_id);

INSERT INTO user_groups (id, name, description) VALUES
    ('00000000-0000-4000-8000-000000000001', 'admins', 'Administratorzy systemu');

INSERT INTO settings(key, value) VALUES
    ('mesh.bind_mode', 'auto'),
    ('mesh.bind_ipv4', ''),
    ('mesh.advertise_hide_docker', '1'),
    ('mesh.advertise_hide_link_local', '1'),
    ('mesh.advertise_hide_loopback', '1'),
    ('mesh.advertise_hide_cgnat', '0'),
    ('mesh.advertise_prefer_same_subnet', '1');
"#;

const SCHEDULED_JOBS: &str = r#"
CREATE TABLE IF NOT EXISTS scheduled_jobs (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    target_type TEXT NOT NULL,
    target_addon_id TEXT NOT NULL DEFAULT '',
    target_action_id TEXT NOT NULL DEFAULT '',
    payload_json TEXT NOT NULL DEFAULT '{}',
    schedule_kind TEXT NOT NULL,
    schedule_expr TEXT NOT NULL,
    timezone TEXT NOT NULL DEFAULT 'UTC',
    next_run_at TEXT,
    max_runtime_seconds INTEGER NOT NULL DEFAULT 1800,
    retry_policy_json TEXT NOT NULL DEFAULT '{"max_attempts":1,"backoff_seconds":60}',
    concurrency_policy TEXT NOT NULL DEFAULT 'skip',
    created_by_user_id TEXT,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_scheduled_jobs_due
    ON scheduled_jobs(enabled, next_run_at);
CREATE INDEX IF NOT EXISTS idx_scheduled_jobs_target
    ON scheduled_jobs(target_type, target_addon_id, target_action_id);

CREATE TABLE IF NOT EXISTS scheduled_runs (
    id TEXT PRIMARY KEY,
    job_id TEXT NOT NULL REFERENCES scheduled_jobs(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    scheduled_for TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    result_json TEXT,
    error TEXT
);
CREATE INDEX IF NOT EXISTS idx_scheduled_runs_job
    ON scheduled_runs(job_id, scheduled_for DESC);
CREATE INDEX IF NOT EXISTS idx_scheduled_runs_status
    ON scheduled_runs(status);
"#;

const COMPLIANCE_CORE_FOUNDATION: &str = r#"
CREATE TABLE IF NOT EXISTS compliance_data_categories (
    category_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    name_translations TEXT NOT NULL DEFAULT '{}',
    description_translations TEXT NOT NULL DEFAULT '{}',
    personal_data INTEGER NOT NULL DEFAULT 1 CHECK(personal_data IN (0,1)),
    sensitive_data INTEGER NOT NULL DEFAULT 0 CHECK(sensitive_data IN (0,1)),
    risk_class TEXT NOT NULL DEFAULT 'standard' CHECK(risk_class IN ('low','standard','high','critical')),
    source_scope TEXT NOT NULL DEFAULT 'core' CHECK(source_scope IN ('core','addon','external')),
    addon_id TEXT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(org_id, slug),
    CHECK(json_valid(name_translations)),
    CHECK(json_valid(description_translations))
);
CREATE INDEX IF NOT EXISTS idx_compliance_data_categories_org
    ON compliance_data_categories(org_id, risk_class, personal_data);

CREATE TRIGGER IF NOT EXISTS compliance_data_categories_updated_at
AFTER UPDATE ON compliance_data_categories
FOR EACH ROW
BEGIN
    UPDATE compliance_data_categories
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE category_id = NEW.category_id;
END;

CREATE TABLE IF NOT EXISTS compliance_processing_activities (
    activity_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    name_translations TEXT NOT NULL DEFAULT '{}',
    purpose_translations TEXT NOT NULL DEFAULT '{}',
    controller_role TEXT NOT NULL DEFAULT 'controller'
        CHECK(controller_role IN ('controller','processor','joint_controller')),
    owner_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    system_scope TEXT NOT NULL DEFAULT 'core' CHECK(system_scope IN ('core','addon','external')),
    addon_id TEXT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('draft','active','retired')),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(org_id, slug),
    CHECK(json_valid(name_translations)),
    CHECK(json_valid(purpose_translations))
);
CREATE INDEX IF NOT EXISTS idx_compliance_processing_activities_org
    ON compliance_processing_activities(org_id, status, system_scope);

CREATE TRIGGER IF NOT EXISTS compliance_processing_activities_updated_at
AFTER UPDATE ON compliance_processing_activities
FOR EACH ROW
BEGIN
    UPDATE compliance_processing_activities
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE activity_id = NEW.activity_id;
END;

CREATE TABLE IF NOT EXISTS compliance_activity_categories (
    activity_id TEXT NOT NULL REFERENCES compliance_processing_activities(activity_id) ON DELETE CASCADE,
    category_id TEXT NOT NULL REFERENCES compliance_data_categories(category_id) ON DELETE CASCADE,
    PRIMARY KEY(activity_id, category_id)
);
CREATE INDEX IF NOT EXISTS idx_compliance_activity_categories_category
    ON compliance_activity_categories(category_id);

CREATE TABLE IF NOT EXISTS compliance_legal_basis (
    legal_basis_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    activity_id TEXT NULL REFERENCES compliance_processing_activities(activity_id) ON DELETE CASCADE,
    category_id TEXT NULL REFERENCES compliance_data_categories(category_id) ON DELETE CASCADE,
    basis_kind TEXT NOT NULL
        CHECK(basis_kind IN ('consent','contract','legal_obligation','vital_interests','public_task','legitimate_interest')),
    basis_reference TEXT NOT NULL DEFAULT '',
    description_translations TEXT NOT NULL DEFAULT '{}',
    is_active INTEGER NOT NULL DEFAULT 1 CHECK(is_active IN (0,1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    CHECK(activity_id IS NOT NULL OR category_id IS NOT NULL),
    CHECK(json_valid(description_translations))
);
CREATE INDEX IF NOT EXISTS idx_compliance_legal_basis_lookup
    ON compliance_legal_basis(org_id, activity_id, category_id, is_active);

CREATE TRIGGER IF NOT EXISTS compliance_legal_basis_updated_at
AFTER UPDATE ON compliance_legal_basis
FOR EACH ROW
BEGIN
    UPDATE compliance_legal_basis
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE legal_basis_id = NEW.legal_basis_id;
END;

CREATE TABLE IF NOT EXISTS compliance_retention_policies (
    retention_policy_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    name_translations TEXT NOT NULL DEFAULT '{}',
    scope_kind TEXT NOT NULL CHECK(scope_kind IN ('audit','ai_audit','data_category','document','dsar','breach','general','agent_runs','events')),
    category_id TEXT NULL REFERENCES compliance_data_categories(category_id) ON DELETE SET NULL,
    retention_days INTEGER NOT NULL,
    minimum_days INTEGER NOT NULL DEFAULT 0,
    action_after_retention TEXT NOT NULL DEFAULT 'delete'
        CHECK(action_after_retention IN ('delete','anonymize','archive')),
    is_default INTEGER NOT NULL DEFAULT 0 CHECK(is_default IN (0,1)),
    is_active INTEGER NOT NULL DEFAULT 1 CHECK(is_active IN (0,1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    CHECK(retention_days >= minimum_days),
    UNIQUE(org_id, slug),
    CHECK(json_valid(name_translations))
);
CREATE INDEX IF NOT EXISTS idx_compliance_retention_policies_lookup
    ON compliance_retention_policies(org_id, scope_kind, category_id, is_active);
CREATE UNIQUE INDEX IF NOT EXISTS idx_compliance_retention_one_default
    ON compliance_retention_policies(org_id, scope_kind)
    WHERE is_default = 1 AND category_id IS NULL AND is_active = 1;

CREATE TRIGGER IF NOT EXISTS compliance_retention_policies_updated_at
AFTER UPDATE ON compliance_retention_policies
FOR EACH ROW
BEGIN
    UPDATE compliance_retention_policies
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE retention_policy_id = NEW.retention_policy_id;
END;

CREATE TABLE IF NOT EXISTS compliance_legal_holds (
    legal_hold_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    scope_kind TEXT NOT NULL CHECK(scope_kind IN ('audit','ai_audit','data_category','document','dsar','breach','resource','general')),
    scope_id TEXT NOT NULL DEFAULT '',
    reason TEXT NOT NULL,
    created_by_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    released_at TEXT NULL,
    released_by_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    release_reason TEXT NULL
);
CREATE INDEX IF NOT EXISTS idx_compliance_legal_holds_active
    ON compliance_legal_holds(org_id, scope_kind, scope_id, released_at);

CREATE TABLE IF NOT EXISTS compliance_documents (
    compliance_document_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    source_legal_document_id TEXT NULL REFERENCES legal_documents(id) ON DELETE SET NULL,
    document_type TEXT NOT NULL,
    title_translations TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','active','archived')),
    version INTEGER NOT NULL DEFAULT 1,
    artifact_path TEXT NOT NULL DEFAULT '',
    artifact_hash TEXT NOT NULL DEFAULT '',
    created_by_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(org_id, document_type, version),
    CHECK(json_valid(title_translations))
);
CREATE INDEX IF NOT EXISTS idx_compliance_documents_org
    ON compliance_documents(org_id, document_type, status);

CREATE TRIGGER IF NOT EXISTS compliance_documents_updated_at
AFTER UPDATE ON compliance_documents
FOR EACH ROW
BEGIN
    UPDATE compliance_documents
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE compliance_document_id = NEW.compliance_document_id;
END;

CREATE TABLE IF NOT EXISTS compliance_ai_events (
    event_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    node_id TEXT NOT NULL DEFAULT '',
    addon_id TEXT NULL,
    instance_id TEXT NULL,
    flow_id TEXT NULL REFERENCES flows(id) ON DELETE SET NULL,
    flow_node_id TEXT NULL,
    agent_id TEXT NULL,
    agent_run_id TEXT NULL,
    request_id TEXT NOT NULL,
    correlation_id TEXT NULL,
    model_id TEXT NOT NULL DEFAULT '',
    backend TEXT NOT NULL DEFAULT '',
    started_at TEXT NOT NULL,
    finished_at TEXT NULL,
    status TEXT NOT NULL CHECK(status IN ('running','success','failed','cancelled')),
    risk_class TEXT NOT NULL DEFAULT 'standard' CHECK(risk_class IN ('low','standard','high','critical')),
    legal_basis_id TEXT NULL REFERENCES compliance_legal_basis(legal_basis_id) ON DELETE SET NULL,
    retention_policy_id TEXT NOT NULL REFERENCES compliance_retention_policies(retention_policy_id) ON DELETE RESTRICT,
    prompt_hash TEXT NOT NULL DEFAULT '',
    response_hash TEXT NOT NULL DEFAULT '',
    audit_log_id INTEGER NULL REFERENCES audit_log(id) ON DELETE SET NULL,
    error_message TEXT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(org_id, request_id)
);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_events_org_started
    ON compliance_ai_events(org_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_events_user
    ON compliance_ai_events(org_id, user_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_events_addon
    ON compliance_ai_events(org_id, addon_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_events_status
    ON compliance_ai_events(org_id, status, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_events_agent_run
    ON compliance_ai_events(agent_run_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_events_correlation
    ON compliance_ai_events(correlation_id, started_at DESC);

CREATE TRIGGER IF NOT EXISTS compliance_ai_events_updated_at
AFTER UPDATE ON compliance_ai_events
FOR EACH ROW
BEGIN
    UPDATE compliance_ai_events
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE event_id = NEW.event_id;
END;

CREATE TABLE IF NOT EXISTS compliance_ai_payloads (
    payload_id TEXT PRIMARY KEY,
    event_id TEXT NOT NULL REFERENCES compliance_ai_events(event_id) ON DELETE CASCADE,
    payload_kind TEXT NOT NULL CHECK(payload_kind IN ('prompt','response','system','tool_input','tool_output')),
    content_hash TEXT NOT NULL,
    content_text TEXT NOT NULL,
    content_redacted INTEGER NOT NULL DEFAULT 0 CHECK(content_redacted IN (0,1)),
    token_count INTEGER NULL CHECK(token_count IS NULL OR token_count >= 0),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_payloads_event
    ON compliance_ai_payloads(event_id, payload_kind);

CREATE TABLE IF NOT EXISTS compliance_ai_sources (
    source_id TEXT PRIMARY KEY,
    event_id TEXT NOT NULL REFERENCES compliance_ai_events(event_id) ON DELETE CASCADE,
    source_kind TEXT NOT NULL CHECK(source_kind IN ('rag','file','url','database','addon','memory','vector','other')),
    source_ref TEXT NOT NULL,
    source_hash TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    excerpt_hash TEXT NOT NULL DEFAULT '',
    excerpt_text TEXT NOT NULL DEFAULT '',
    score REAL NULL,
    metadata_cbor BLOB NOT NULL DEFAULT X'',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_sources_event
    ON compliance_ai_sources(event_id, source_kind);

CREATE TABLE IF NOT EXISTS compliance_ai_tool_calls (
    tool_call_id TEXT PRIMARY KEY,
    event_id TEXT NOT NULL REFERENCES compliance_ai_events(event_id) ON DELETE CASCADE,
    addon_id TEXT NULL,
    tool_name TEXT NOT NULL,
    input_hash TEXT NOT NULL DEFAULT '',
    output_hash TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK(status IN ('running','success','failed')),
    started_at TEXT NOT NULL,
    finished_at TEXT NULL,
    error_message TEXT NULL
);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_tool_calls_event
    ON compliance_ai_tool_calls(event_id, status);

CREATE TABLE IF NOT EXISTS compliance_ai_policy_decisions (
    decision_id TEXT PRIMARY KEY,
    event_id TEXT NOT NULL REFERENCES compliance_ai_events(event_id) ON DELETE CASCADE,
    decision_kind TEXT NOT NULL CHECK(decision_kind IN ('allow','deny','redact','retain','legal_hold','risk_class')),
    decision_value TEXT NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_compliance_ai_policy_decisions_event
    ON compliance_ai_policy_decisions(event_id, decision_kind);

CREATE TABLE IF NOT EXISTS compliance_data_subjects (
    subject_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    subject_type TEXT NOT NULL CHECK(subject_type IN ('user','contact','customer','employee','external_person','unknown')),
    display_name_translations TEXT NOT NULL DEFAULT '{}',
    email_hash TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    CHECK(json_valid(display_name_translations))
);
CREATE INDEX IF NOT EXISTS idx_compliance_data_subjects_org
    ON compliance_data_subjects(org_id, subject_type, email_hash);

CREATE TRIGGER IF NOT EXISTS compliance_data_subjects_updated_at
AFTER UPDATE ON compliance_data_subjects
FOR EACH ROW
BEGIN
    UPDATE compliance_data_subjects
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE subject_id = NEW.subject_id;
END;

CREATE TABLE IF NOT EXISTS compliance_data_subject_links (
    link_id TEXT PRIMARY KEY,
    subject_id TEXT NOT NULL REFERENCES compliance_data_subjects(subject_id) ON DELETE CASCADE,
    resource_kind TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    addon_id TEXT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_compliance_data_subject_links_unique
    ON compliance_data_subject_links(subject_id, resource_kind, resource_id, COALESCE(addon_id, ''));
CREATE INDEX IF NOT EXISTS idx_compliance_data_subject_links_resource
    ON compliance_data_subject_links(resource_kind, resource_id, addon_id);

CREATE TABLE IF NOT EXISTS compliance_dsar_requests (
    dsar_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    subject_id TEXT NOT NULL REFERENCES compliance_data_subjects(subject_id) ON DELETE CASCADE,
    request_type TEXT NOT NULL CHECK(request_type IN ('access','rectification','erasure','restriction','portability','objection')),
    status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','in_progress','completed','rejected','cancelled')),
    requested_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    due_at TEXT NOT NULL,
    completed_at TEXT NULL,
    handled_by_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    notes TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_compliance_dsar_requests_org
    ON compliance_dsar_requests(org_id, status, due_at);

CREATE TABLE IF NOT EXISTS compliance_dsar_exports (
    export_id TEXT PRIMARY KEY,
    dsar_id TEXT NOT NULL REFERENCES compliance_dsar_requests(dsar_id) ON DELETE CASCADE,
    artifact_path TEXT NOT NULL,
    artifact_hash TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE TABLE IF NOT EXISTS compliance_consent_records (
    consent_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    subject_id TEXT NOT NULL REFERENCES compliance_data_subjects(subject_id) ON DELETE CASCADE,
    activity_id TEXT NOT NULL REFERENCES compliance_processing_activities(activity_id) ON DELETE CASCADE,
    consent_version TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('granted','withdrawn','expired')),
    granted_at TEXT NULL,
    withdrawn_at TEXT NULL,
    evidence_hash TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_compliance_consent_records_subject
    ON compliance_consent_records(org_id, subject_id, activity_id, status);

CREATE TABLE IF NOT EXISTS compliance_dpia_records (
    dpia_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    activity_id TEXT NOT NULL REFERENCES compliance_processing_activities(activity_id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','review','approved','rejected','retired')),
    risk_class TEXT NOT NULL DEFAULT 'standard' CHECK(risk_class IN ('low','standard','high','critical')),
    owner_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    summary TEXT NOT NULL DEFAULT '',
    reviewed_at TEXT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE INDEX IF NOT EXISTS idx_compliance_dpia_records_org
    ON compliance_dpia_records(org_id, status, risk_class);

CREATE TRIGGER IF NOT EXISTS compliance_dpia_records_updated_at
AFTER UPDATE ON compliance_dpia_records
FOR EACH ROW
BEGIN
    UPDATE compliance_dpia_records
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE dpia_id = NEW.dpia_id;
END;

CREATE TABLE IF NOT EXISTS compliance_breach_incidents (
    breach_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    detected_at TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','investigating','notified','closed')),
    severity TEXT NOT NULL DEFAULT 'medium' CHECK(severity IN ('low','medium','high','critical')),
    title_translations TEXT NOT NULL DEFAULT '{}',
    summary_translations TEXT NOT NULL DEFAULT '{}',
    dpa_notified_at TEXT NULL,
    subjects_notified_at TEXT NULL,
    created_by_user_id TEXT NULL REFERENCES user_accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    CHECK(json_valid(title_translations)),
    CHECK(json_valid(summary_translations))
);
CREATE INDEX IF NOT EXISTS idx_compliance_breach_incidents_org
    ON compliance_breach_incidents(org_id, status, detected_at DESC);

CREATE TRIGGER IF NOT EXISTS compliance_breach_incidents_updated_at
AFTER UPDATE ON compliance_breach_incidents
FOR EACH ROW
BEGIN
    UPDATE compliance_breach_incidents
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE breach_id = NEW.breach_id;
END;

CREATE TABLE IF NOT EXISTS compliance_processors (
    processor_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    role TEXT NOT NULL CHECK(role IN ('processor','subprocessor','joint_controller')),
    country TEXT NOT NULL DEFAULT '',
    transfer_mechanism TEXT NOT NULL DEFAULT '',
    dpa_reference TEXT NOT NULL DEFAULT '',
    is_active INTEGER NOT NULL DEFAULT 1 CHECK(is_active IN (0,1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(org_id, name)
);
CREATE INDEX IF NOT EXISTS idx_compliance_processors_org
    ON compliance_processors(org_id, is_active);

CREATE TRIGGER IF NOT EXISTS compliance_processors_updated_at
AFTER UPDATE ON compliance_processors
FOR EACH ROW
BEGIN
    UPDATE compliance_processors
    SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
    WHERE processor_id = NEW.processor_id;
END;
"#;

// v62 - `compliance_ai_tool_calls.llm_tool_call_id`: model-issued call id
// (`LlmToolCall.id`) recorded next to the execution result. Kept apart from
// the UUID primary key because prompt-mode ids are deterministic content
// hashes and may repeat across events.
const COMPLIANCE_AI_TOOL_CALLS_LLM_CALL_ID: &str = r#"
ALTER TABLE compliance_ai_tool_calls ADD COLUMN llm_tool_call_id TEXT NULL;
"#;

// v66 - agent + cross-event correlation on AI audit events (Harness §3.1 /
// §3.4): the gateway-aware LlmDispatcherImpl opens one compliance_ai_events row
// per `execute_chat`, so a single agent run that loops the model N times
// stitches all N events together by `agent_run_id`. For the common (non-agent)
// chat path there is no agent_run_id, yet routing still writes a session event
// AND the flow's `llm` node writes a per-call event for the same user turn. The
// `correlation_id` column links those: routing seeds it with the session
// event's own `request_id`, and every per-call event copies that value, so one
// user turn's rows share a correlation key even though `UNIQUE(org_id,
// request_id)` forces each row a distinct `request_id`. All plain TEXT (no FK):
// the event must survive an agent definition edit/delete and may be written
// before the agent row syncs in from another node. Indexes on `agent_run_id`
// and `correlation_id` so the dashboard can fetch one run's / one turn's AI-call
// timeline cheaply.
//
// Fresh installs get the columns from the inlined v50 foundation DDL, so the
// ADD COLUMN must be idempotent (a plain SQL migration would fail with
// "duplicate column name" on a fresh DB where v50 already added them). Each
// ALTER is gated by a PRAGMA table_info probe; the indexes use IF NOT EXISTS.
fn add_ai_events_agent_context(conn: &Connection, version: i64, name: &str) -> Result<()> {
    if !column_exists(conn, "compliance_ai_events", "agent_id")? {
        conn.execute_batch("ALTER TABLE compliance_ai_events ADD COLUMN agent_id TEXT NULL;")?;
    }
    if !column_exists(conn, "compliance_ai_events", "agent_run_id")? {
        conn.execute_batch("ALTER TABLE compliance_ai_events ADD COLUMN agent_run_id TEXT NULL;")?;
    }
    if !column_exists(conn, "compliance_ai_events", "correlation_id")? {
        conn.execute_batch(
            "ALTER TABLE compliance_ai_events ADD COLUMN correlation_id TEXT NULL;",
        )?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_compliance_ai_events_agent_run \
             ON compliance_ai_events(agent_run_id, started_at DESC);
         CREATE INDEX IF NOT EXISTS idx_compliance_ai_events_correlation \
             ON compliance_ai_events(correlation_id, started_at DESC);",
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO _migrations (version, name) VALUES (?1, ?2)",
        rusqlite::params![version, name],
    )?;
    Ok(())
}

// v40 - `platform_locales`: katalog jezykow interfejsu per organizacja.
// Tabela trzyma kody ISO 639-1 dostepne dla danej organizacji oraz wskazuje
// jezyk domyslny. Dane sluza warstwie aplikacyjnej do walidacji kompletnosci
// tlumaczen w `role_catalog.name_translations` i pozniej w innych tabelach
// platformy (stanowiska, etykiety addonow). SQLite nie wymusza obecnosci
// kluczy JSON dla wszystkich locale - kontrolka jest po stronie Rust
// (services/role_catalog), tu seedujemy startowy zestaw pl + en.
//
// Czesciowy unikalny indeks `idx_platform_locales_one_default_per_org`
// gwarantuje ze w danej organizacji jest dokladnie jeden jezyk z
// `is_default = 1` - bez tego UI mialby ambiwalentny fallback.
const PLATFORM_LOCALES_SCHEMA: &str = r#"
CREATE TABLE platform_locales (
  id            TEXT PRIMARY KEY,
  org_id        TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
  code          TEXT NOT NULL,
  display_name  TEXT NOT NULL,
  is_default    INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
  is_active     INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
  created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
  UNIQUE (org_id, code)
);

CREATE INDEX idx_platform_locales_org ON platform_locales(org_id);
CREATE UNIQUE INDEX idx_platform_locales_one_default_per_org
  ON platform_locales(org_id) WHERE is_default = 1;

INSERT INTO platform_locales (id, org_id, code, display_name, is_default, is_active)
VALUES
  (lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
   'org-default', 'pl', 'Polski', 1, 1),
  (lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
   'org-default', 'en', 'English', 0, 1);
"#;

// v41 - `role_catalog`: globalny, administrowalny katalog rol funkcjonalnych
// w organizacji. Rola opisuje *funkcje* osoby (np. handlowiec, PM techniczny,
// architekt) niezaleznie od stanowiska w drzewie organizacyjnym. Stanowiska
// i tabele typu `responsible_persons` w CRM bedaca referencja do wpisu z tego
// katalogu.
//
// `name_translations` i `description_translations` trzymane jako JSON
// (`{"pl":"...","en":"..."}`) - SQLite nie ma JSONB, walidujemy `json_valid`,
// pelna walidacja kompletnosci kluczy wzgledem `platform_locales` zyje w
// `services/role_catalog/repo.rs`. Seed zapewnia komplet pl + en dla wszystkich
// 14 rol z dokumentu `00-platform-roles-catalog.md`.
//
// `default_visibility_scope` dziedziczy sie do reguly P2 (permissions) jako
// startowa propozycja - admin moze zmienic w UI bez modyfikacji katalogu.
// `is_manager` jest uzywane przez O1 do layoutu drzewa stanowisk; nie wplywa
// bezposrednio na uprawnienia (te zyja w P2 jako reguly `flag:is_manager`).
const ROLE_CATALOG_SCHEMA: &str = r#"
CREATE TABLE role_catalog (
  id                          TEXT PRIMARY KEY,
  org_id                      TEXT NOT NULL REFERENCES organizations(org_id) ON DELETE CASCADE,
  slug                        TEXT NOT NULL CHECK (slug GLOB '[a-z][a-z0-9_]*' AND length(slug) <= 50),
  kind                        TEXT NOT NULL CHECK (kind IN ('sales','technical','management','external','other')),
  name_translations           TEXT NOT NULL DEFAULT '{}',
  description_translations    TEXT NOT NULL DEFAULT '{}',
  icon                        TEXT,
  color_hint                  TEXT,
  is_manager                  INTEGER NOT NULL DEFAULT 0 CHECK (is_manager IN (0,1)),
  default_visibility_scope    TEXT NOT NULL DEFAULT 'assigned'
    CHECK (default_visibility_scope IN ('assigned','own','section','department','all')),
  is_active                   INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0,1)),
  created_at                  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
  updated_at                  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
  created_by                  TEXT,
  UNIQUE (org_id, slug),
  CHECK (json_valid(name_translations)),
  CHECK (json_valid(description_translations))
);

CREATE INDEX idx_role_catalog_org_active ON role_catalog(org_id, is_active);
CREATE INDEX idx_role_catalog_org_kind   ON role_catalog(org_id, kind);

CREATE TRIGGER role_catalog_updated_at
AFTER UPDATE ON role_catalog
FOR EACH ROW
BEGIN
  UPDATE role_catalog SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE id = NEW.id;
END;

INSERT INTO role_catalog (id, org_id, slug, kind, name_translations, description_translations, icon, is_manager, default_visibility_scope) VALUES
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','handlowiec_l1','sales',
 json_object('pl','Handlowiec L1','en','Sales Rep L1'),
 json_object('pl','Junior - podstawowa rola sprzedażowa, prowadzi własne dealy','en','Junior - entry-level sales role, owns their own deals'),
 'i-briefcase', 0, 'assigned'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','handlowiec_l2','sales',
 json_object('pl','Handlowiec L2','en','Sales Rep L2'),
 json_object('pl','Mid - samodzielnie prowadzi dealy oraz wspiera juniorów','en','Mid-level - runs deals independently and supports juniors'),
 'i-briefcase', 0, 'own'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','sales_lead','sales',
 json_object('pl','Lider sprzedaży','en','Sales Lead'),
 json_object('pl','Kierownik sekcji sprzedażowej, prowadzi zespół handlowców','en','Manages a sales section and a team of sales reps'),
 'i-users', 1, 'section'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','pm_technical','technical',
 json_object('pl','PM techniczny','en','Technical PM'),
 json_object('pl','Project Manager po stronie technicznej dealu/projektu','en','Project Manager on the technical side of a deal or project'),
 'i-clipboard', 0, 'assigned'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','architect_senior','technical',
 json_object('pl','Architekt senior','en','Senior Architect'),
 json_object('pl','Architekt rozwiązań, odpowiada za design techniczny','en','Solutions architect responsible for technical design'),
 'i-cube', 0, 'assigned'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','consultant_technical','technical',
 json_object('pl','Konsultant techniczny','en','Technical Consultant'),
 json_object('pl','Konsultant doradzający klientowi w obszarze technicznym','en','Consultant advising the client on technical matters'),
 'i-headset', 0, 'assigned'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','developer','technical',
 json_object('pl','Programista','en','Developer'),
 json_object('pl','Programista realizujący implementację na projekcie','en','Developer implementing project work'),
 'i-code', 0, 'assigned'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','qa','technical',
 json_object('pl','Tester QA','en','QA Engineer'),
 json_object('pl','Odpowiada za testy i jakość dostarczanych rozwiązań','en','Responsible for testing and quality of delivered solutions'),
 'i-bug', 0, 'assigned'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','section_director','management',
 json_object('pl','Dyrektor sekcji','en','Section Director'),
 json_object('pl','Dyrektor odpowiedzialny za sekcję organizacyjną','en','Director responsible for an organizational section'),
 'i-building', 1, 'section'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','sales_director','management',
 json_object('pl','Dyrektor sprzedaży','en','Sales Director'),
 json_object('pl','Dyrektor pionu sprzedaży, nadzoruje wiele sekcji','en','Sales department director, oversees multiple sections'),
 'i-chart', 1, 'department'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','ceo','management',
 json_object('pl','Prezes','en','CEO'),
 json_object('pl','Prezes zarządu, najwyższy poziom decyzyjny','en','Chief Executive Officer, top decision-making level'),
 'i-crown', 1, 'all'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','decision_maker','external',
 json_object('pl','Decydent klienta','en','Client Decision Maker'),
 json_object('pl','Osoba po stronie klienta podejmująca decyzje zakupowe','en','Person on the client side making purchasing decisions'),
 'i-user-check', 0, 'assigned'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','influencer','external',
 json_object('pl','Influencer po stronie klienta','en','Client Influencer'),
 json_object('pl','Osoba wpływająca na decyzje klienta, bez bezpośredniej decyzyjności','en','Person influencing client decisions without direct authority'),
 'i-user', 0, 'assigned'),
(lower(hex(randomblob(4))) || '-' || lower(hex(randomblob(2))) || '-4' || substr(lower(hex(randomblob(2))),2) || '-' || substr('89ab',abs(random()) % 4 + 1, 1) || substr(lower(hex(randomblob(2))),2) || '-' || lower(hex(randomblob(6))),
 'org-default','power_user_sponsor','external',
 json_object('pl','Sponsor wewnętrzny u klienta','en','Internal Sponsor at Client'),
 json_object('pl','Kluczowy użytkownik i sponsor wdrożenia po stronie klienta','en','Key user and rollout sponsor on the client side'),
 'i-user-cog', 0, 'assigned');
"#;

// v141 - TentaBus core plane, rewritten for plan-app-platform §1.4/W3:
// TentaBus becomes a multi-instance native app, so every row of this
// administrative table must be attributed to the instance that owns it -
// `instance_id` (the addon instance id, `tentabus-<8hex>`) leads the PRIMARY
// KEY. `bus_groups` is GONE from this table/database: consumer-group
// bookkeeping (commit mode, pause flag) is node-local by construction and
// now lives in the per-instance `tentabus.db` (`bus::db::migrate`,
// `bus::db::STEPS` v1) instead - see plan-app-platform §1.4 "Moves to the
// per-instance tentabus.db". Idempotent via `CREATE TABLE/INDEX IF NOT
// EXISTS` - safe to re-run against an already-migrated database.
//
// The `durability_class` column is folded into this CREATE rather than
// added by a follow-up ALTER: the separate step (formerly migration v143,
// `bus_topics_add_durability_class_column`) is deleted from the ladder
// (plan-app-platform amendments item 2) because the bus ladder never
// shipped and every dev database is being reset (§5.3), so there is no
// deployed table to ALTER. Deleting the step is not the same as deleting
// the column, and the column carries information nothing else does:
// `durability_class` NULL vs set is the only record of whether an admin
// pinned `durability` by hand or let the class resolve it
// (`TopicConfig::durability_explicit`). Drop it and every topic read back
// after a restart reports itself as an explicit override.
//
// COORDINATION: shape (column names/types/PK) is a byte-for-byte match of
// `db/repository.rs`'s `DbBusTopic` + `BUS_TOPIC_COLUMNS` raw-SQL column
// list (runtime-built SQL strings - a rename here is a silent "no such
// column" at runtime, not a compile error). Deliberately no CHECK
// constraints beyond PK/NOT NULL and no FK to `organizations`: `bus::topics`
// already validates ranges and enum strings in Rust before an INSERT/UPDATE
// reaches here (partitions 1-256, replication_factor 1-7 clamped, enum
// fields via `as_str()`), and `bus/mod.rs` tests exercise topics under
// `org_id = "org-1"`, which never exists in `organizations` - an FK would
// reject every one of them. Replica node assignment (PLAN §4.1
// `replicas: [node_id]`) is NOT a column here: it lives in the Sync Ledger
// (`CoreSyncResourceKind::BusPartitionAssignment`, M2 scope), not in this
// administrative table.
const BUS_TOPICS: &str = r#"
CREATE TABLE IF NOT EXISTS bus_topics (
    instance_id            TEXT NOT NULL,
    org_id                 TEXT NOT NULL,
    name                   TEXT NOT NULL,
    partitions             INTEGER NOT NULL,
    retention_ms           INTEGER NOT NULL,
    retention_bytes        INTEGER NOT NULL,
    cleanup_policy         TEXT NOT NULL,
    delivery               TEXT NOT NULL,
    idempotency_key        TEXT,
    dedup_window_ms        INTEGER NOT NULL,
    max_delivery_attempts  INTEGER NOT NULL,
    retry_backoff_ms       INTEGER NOT NULL,
    schema_id              TEXT,
    validation             TEXT NOT NULL,
    content_type           TEXT NOT NULL,
    replication_factor     INTEGER NOT NULL,
    acks                   TEXT NOT NULL,
    durability             TEXT NOT NULL,
    -- NULL means `durability` is an explicit admin override that bypassed
    -- class resolution; a value means `durability` was derived from that
    -- class. The distinction cannot be recomputed from `durability` alone -
    -- `TopicConfig::durability_explicit` reports it, and without the column
    -- every row read back after a restart claims to be an explicit override.
    durability_class       TEXT,
    max_inline_bytes       INTEGER NOT NULL,
    compression            TEXT NOT NULL,
    environment            TEXT NOT NULL,
    created_at_ms          INTEGER NOT NULL,
    updated_at_ms          INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id, name)
);
-- Retention sweep and the topic list both scan (instance, org); the
-- environment column narrows the replica-candidate filter in create_topic.
CREATE INDEX IF NOT EXISTS idx_bus_topics_scope
    ON bus_topics(instance_id, org_id, environment);
"#;

/// v174 - which generation a topic delete removed. `core.bus_topic` ops are
/// ordered by (generation concerned, HLC); for a deleted name the stored
/// side of that key is the removed generation, which the delete's own HLC
/// cannot stand in for (a re-creation stamped before a concurrent delete of
/// the old incarnation would lose to it). A delete recorded before this
/// table removed a topic from before incarnations: generation `0`
/// (`core_materializer::topic_incarnation`).
const BUS_TOPIC_TOMBSTONES: &str = r#"
CREATE TABLE IF NOT EXISTS bus_topic_tombstones (
    instance_id TEXT NOT NULL,
    org_id      TEXT NOT NULL,
    name        TEXT NOT NULL,
    generation  INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id, name)
);
"#;

/// A deleted and re-created topic is a new incarnation whose placements
/// restart at epoch 1, so epochs alone cannot order them against the
/// deleted incarnation's. `bus_topics.generation` names the incarnation:
/// the packed HLC of its creation (`repository::bus_topic_generation_at`),
/// stamped once on the row and replicated with it; the row's ops are ordered
/// by it first and by the ledger's LWW stamp only within one incarnation
/// (`core_materializer::bus_topic_op_wins`). Every placement records
/// the incarnation it was proposed for (`topic_generation`). `0` on both is
/// the incarnation of every topic created before this migration.
/// v175 - each replica's epoch slot per partition
/// (`bus::replication::assignment::PartitionAssignment::epoch_slots`), a JSON
/// object. Existing rows start empty: the replication layer derives their
/// slots from the row itself and stores them with the next change it mints.
const BUS_ASSIGNMENT_EPOCH_SLOTS: &str = r#"
ALTER TABLE bus_partition_assignments ADD COLUMN epoch_slots TEXT NOT NULL DEFAULT '{}';
"#;

/// v176 - a topic's free-text description and its author, and which
/// versions of a schema subject are deprecated. Both tables replicate as
/// whole LWW rows (`core.bus_topic`, `core.bus_schema_subject`), so the new
/// columns ride inside the existing `row_json` payloads. The deprecated
/// versions live on the SUBJECT row because `bus_schema_versions` replicates
/// insert-if-absent: a mutable column there would never converge.
/// `deprecated_versions_json` is a JSON array of
/// entries `bus::schema_registry::registry::DeprecatedVersion` defines, and
/// `bus_schema_subjects.generation` names the subject's incarnation like
/// `bus_topics.generation` does a topic's (`0` for every subject from before
/// this migration) and `bus_schema_versions.subject_generation` the
/// incarnation each version was registered under; `bus_schema_subject_tombstones` records the newest
/// deleted incarnation of a subject name, like `bus_topic_tombstones` does
/// for topics. `created_by` is NULL for every topic created before this
/// migration: its author was never recorded.
const BUS_TOPIC_DESCRIPTION_AND_SCHEMA_VERSION_DEPRECATION: &str = r#"
ALTER TABLE bus_topics ADD COLUMN description TEXT NOT NULL DEFAULT '';
ALTER TABLE bus_topics ADD COLUMN created_by TEXT;
ALTER TABLE bus_schema_subjects ADD COLUMN deprecated_versions_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE bus_schema_subjects ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE bus_schema_versions ADD COLUMN subject_generation INTEGER NOT NULL DEFAULT 0;
CREATE TABLE IF NOT EXISTS bus_schema_subject_tombstones (
    instance_id TEXT NOT NULL,
    org_id      TEXT NOT NULL,
    subject     TEXT NOT NULL,
    generation  INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id, subject)
);
"#;

/// v177 - an addon is its own kind of subject in a topic's access list
/// (owner decision P6, SUM/tentabus/DECYZJE-2026-09-22.md). Until now the bus
/// authorizer looked an addon's calls up as `subject_type = 'user'` with the
/// addon id, so the only way to restrict an addon was a row pretending to be
/// a user of that id. The authorizer now asks with the actor's kind, so the
/// CHECK widens to accept `'addon'` (the table is rebuilt; SQLite cannot
/// alter a CHECK). Every row is copied unchanged.
///
/// The old stand-in rows are deliberately NOT rewritten to `'addon'`: a
/// rewrite here would happen on each node apart from the sync ledger, which
/// still carries the `'user'` operation and replays it - on a node joining
/// later, rebuilt from the ledger, or installing the addon later - so an
/// addon deny would silently turn into default allow there. Instead
/// `resource_permissions::check_action` keeps applying a `'user'` DENY row
/// to the addon with that id (fail closed), and only an `'addon'` row can
/// allow one; that holds identically on every node and in every replay.
///
/// SYNC: a node that has not taken this rung rejects a replicated `'addon'`
/// row at the CHECK - the inbox records the operation as a conflict and that
/// node keeps evaluating addons as users - so the nodes of a mesh must be
/// upgraded together for an addon rule to hold everywhere.
const TOPIC_ACL_ADDON_SUBJECTS: &str = "
DROP INDEX IF EXISTS idx_resperm_subject;
DROP INDEX IF EXISTS idx_resperm_resource;
CREATE TABLE resource_permissions_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    resource_type TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    subject_type TEXT NOT NULL
        CHECK(subject_type IN ('user','group','api_key','addon')),
    subject_id TEXT NOT NULL,
    action TEXT NOT NULL DEFAULT '*' CHECK(action IN ('read','write','admin','*')),
    access_level TEXT NOT NULL CHECK(access_level IN ('allow','deny')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(resource_type, resource_id, subject_type, subject_id, action)
);
INSERT INTO resource_permissions_new
    (id, resource_type, resource_id, subject_type, subject_id, action, access_level, created_at)
    SELECT id, resource_type, resource_id, subject_type, subject_id, action, access_level, created_at
    FROM resource_permissions;
DROP TABLE resource_permissions;
ALTER TABLE resource_permissions_new RENAME TO resource_permissions;
CREATE INDEX idx_resperm_subject ON resource_permissions(subject_type, subject_id);
CREATE INDEX idx_resperm_resource ON resource_permissions(resource_type, resource_id);
";

/// v179 - `bus_schema_subjects.schema_type` also accepts `'xsd'` and
/// `'hl7v2_profile'` (TentaBus F4 B0). SQLite cannot alter a CHECK, so the
/// table is rebuilt; every row and column (176's `deprecated_versions_json`
/// and `generation` included) is copied unchanged. `bus_schema_versions`
/// references the subjects table with `ON DELETE CASCADE`, so the rebuild
/// runs with `foreign_keys = OFF` outside a transaction (`DROP TABLE` of the
/// parent would otherwise cascade-delete every version) and is
/// `RustSelfManaged`. Neither `bus_schema_versions` nor the tombstones carry
/// a type CHECK, and the parent has no secondary index or trigger.
///
/// SYNC: a node that has not taken this rung rejects a replicated subject of
/// the new types at the CHECK. The inbox records that op as a conflict and
/// the subject's version ops, which defer until it exists, escalate to
/// conflicts after their retry budget; nothing crashes or blocks the inbox.
/// The subject row reaches such a node when it is next written after the
/// node upgraded (rows replicate whole), but the versions registered
/// meanwhile do not arrive without a baseline reset
/// (`reseed_core_state_from_current_rows`). So every node of a mesh must be
/// upgraded before an XSD or HL7 profile subject is registered; B4/B5 treat
/// that as a prerequisite.
///
/// Rare case: an old node that holds a pre-incarnation subject of the same
/// name (generation 0) can attach the new type's versions under its old-type
/// row, and can change the `content_type` of a topic bound to that subject,
/// because its content-type guard needs the subject locally. Same remedy:
/// upgrade the nodes together.
fn bus_schema_registry_widen_types(conn: &Connection, version: i64, name: &str) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;

    let result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "
            CREATE TABLE bus_schema_subjects_new (
                instance_id               TEXT NOT NULL,
                org_id                    TEXT NOT NULL,
                subject                   TEXT NOT NULL,
                schema_type               TEXT NOT NULL CHECK(schema_type IN
                    ('json_schema','avro','protobuf','thrift','xsd','hl7v2_profile')),
                compatibility             TEXT NOT NULL DEFAULT 'backward'
                    CHECK(compatibility IN ('none','backward','forward','full')),
                deprecated_at_ms          INTEGER,
                created_by                TEXT,
                created_at_ms             INTEGER NOT NULL,
                updated_at_ms             INTEGER NOT NULL,
                deprecated_versions_json  TEXT NOT NULL DEFAULT '[]',
                generation                INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (instance_id, org_id, subject)
            );
            INSERT INTO bus_schema_subjects_new
                (instance_id, org_id, subject, schema_type, compatibility, deprecated_at_ms,
                 created_by, created_at_ms, updated_at_ms, deprecated_versions_json, generation)
                SELECT instance_id, org_id, subject, schema_type, compatibility, deprecated_at_ms,
                       created_by, created_at_ms, updated_at_ms, deprecated_versions_json,
                       generation
                FROM bus_schema_subjects;
            DROP TABLE bus_schema_subjects;
            ALTER TABLE bus_schema_subjects_new RENAME TO bus_schema_subjects;
            ",
        )?;

        // `bus_schema_subjects` declares no foreign key of its own; the only
        // FK touching the rebuilt parent is `bus_schema_versions`' child side.
        let fk_violations = foreign_key_check_table(&tx, "bus_schema_versions")?;
        if !fk_violations.is_empty() {
            anyhow::bail!(
                "bus_schema_registry_widen_types: foreign_key_check found {} violation(s): {}",
                fk_violations.len(),
                fk_violations.join("; ")
            );
        }

        tx.execute(
            "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![version, name],
        )?;
        tx.commit()?;
        Ok(())
    })();

    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result
}

const BUS_TOPIC_INCARNATIONS: &str = r#"
ALTER TABLE bus_topics ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE bus_partition_assignments ADD COLUMN topic_generation INTEGER NOT NULL DEFAULT 0;
"#;

/// v142 - TentaBus M2 replication (`SUM/tentabus/PLAN-M2.md` §1c/§2,
/// K-M2-4): `bus_partition_assignments` is a MATERIALIZATION of the sync
/// ledger's `CoreSyncResourceKind::BusPartitionAssignment` resource, not a
/// second source of truth - every write to this table goes through
/// capture -> ledger -> `core_materializer::apply_bus_partition_assignment`
/// (wave 1, agent L), never a direct `INSERT`/`UPDATE` from `bus/mod.rs` or
/// `bus::replication`. `isr` is a fast-changing snapshot kept here for the
/// M06 UI and for "candidate must be in the last assignment's ISR"
/// (PLAN-M2 §0 K-M2-3) - it is pushed to the ledger only alongside a
/// leader or replica-set change, never on every shrink/expand (PLAN-M2 §2:
/// pushing it on every ISR change would turn the ledger into a streaming
/// channel, exactly what PLAN §1.2 warns against).
///
/// `replicas`/`isr` are JSON arrays (stable order for `replicas`) rather
/// than a satellite table, matching `bus_topics`' own precedent of storing
/// small structured config as a single column instead of normalizing it -
/// nothing here needs to filter/join on individual replica node ids in
/// SQL, only read the whole set for one partition at a time (UI, election
/// candidate check).
///
/// No `environment` FK/CHECK: `bus_topics.environment` already fences
/// which nodes may be assigned (`create_topic` filters replica candidates
/// to the topic's own environment, PLAN-M2 §1b's "Fencing środowisk" point
/// 1) - this table trusts that upstream decision the same way it trusts
/// `bus_topics` for every other per-topic config.
///
/// `instance_id` leads the PK (plan-app-platform §1.4/W3): each TentaBus
/// instance replicates its own assignments independently, and
/// `idx_bus_assign_node` (below) keys on `(instance_id, leader_node_id)` so
/// one instance starting up does not force a full-table scan of every other
/// instance's assignment registry (`bus_assignment_list_for_node`).
const BUS_PARTITION_ASSIGNMENTS: &str = r#"
CREATE TABLE IF NOT EXISTS bus_partition_assignments (
    instance_id     TEXT NOT NULL,
    org_id          TEXT NOT NULL,
    topic           TEXT NOT NULL,
    partition       INTEGER NOT NULL,
    leader_node_id  TEXT NOT NULL,
    replicas        TEXT NOT NULL,
    isr             TEXT NOT NULL,
    leader_epoch    INTEGER NOT NULL,
    environment     TEXT NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id, topic, partition)
);
CREATE INDEX IF NOT EXISTS idx_bus_assign_node
    ON bus_partition_assignments(instance_id, leader_node_id);
"#;

/// SUM/tentabus/POLITYKI-POL.md (field-level bus access policies, decided
/// 01.09.2026): one row = "this subject may write/read only these top-level
/// JSON fields on this topic". `subject_type='any'` + `subject_id='*'` is the
/// topic-wide wildcard row (a real user_id - always a generated id in this
/// codebase - can never literally equal `'*'`, so the sentinel cannot
/// collide with a real subject). No row for a given (topic, subject,
/// direction) means unrestricted - this feature is opt-in per topic/subject,
/// not a new default-deny (mirrors `resource_permissions`' default-allow
/// philosophy). `fields_json`/`required_fields_json` are JSON arrays of
/// plain top-level field names (owner decision: no nested-path support in
/// v1). See `bus::field_policies` for the enforcement/matching logic.
///
/// `instance_id` leads the PK (plan-app-platform §1.4/W3): a field policy is
/// scoped to one TentaBus instance's topic, never shared across instances.
const BUS_FIELD_POLICIES: &str = r#"
CREATE TABLE IF NOT EXISTS bus_field_policies (
    instance_id           TEXT NOT NULL,
    org_id                TEXT NOT NULL,
    topic                 TEXT NOT NULL,
    subject_type          TEXT NOT NULL CHECK(subject_type IN ('user','any')),
    subject_id            TEXT NOT NULL,
    direction             TEXT NOT NULL CHECK(direction IN ('write','read')),
    fields_json           TEXT NOT NULL,
    required_fields_json  TEXT,
    created_at_ms         INTEGER NOT NULL,
    updated_at_ms         INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id, topic, subject_type, subject_id, direction)
);
CREATE INDEX IF NOT EXISTS idx_bus_field_policies_lookup
    ON bus_field_policies(instance_id, org_id, topic, direction);
"#;

/// SUM/tentabus/PLAN-F3.md §2 (schema registry, decided 02.09.2026): two
/// tables - `bus_schema_subjects` (mutable per-subject config: type,
/// compatibility mode, soft-delete via `deprecated_at_ms`) and
/// `bus_schema_versions` (immutable version rows, monotonic per subject
/// starting at 1). Same rationale as `bus_field_policies` for the missing
/// `bus_topics`/`organizations` FK (`repository.rs` doc comment near the
/// `DbBusFieldPolicy` impl): mesh-materialized ledger resources must tolerate
/// arriving before their org bookkeeping. `created_by` is free-text
/// attribution, deliberately not an FK, matching every other ledger table's
/// precedent. `content_hash` (blake3 hex of `schema_text`) is unique per
/// subject so re-registering identical content returns the existing version
/// instead of growing a duplicate; `schema_ref_id` is unique per
/// `(instance_id, org_id)` across all subjects because it is the value
/// stamped into the wire record's `schema_id: u32` field and must be
/// disambiguating within the instance's own org, not across instances
/// (plan-app-platform §1.4/W3, R5: a record only ever lives in the
/// partition of the instance that produced it, and validation resolves
/// `schema_ref_id` through that instance's own registry - two instances
/// minting the same `schema_ref_id` for different content is safe by
/// design).
const BUS_SCHEMA_REGISTRY: &str = r#"
CREATE TABLE IF NOT EXISTS bus_schema_subjects (
    instance_id       TEXT NOT NULL,
    org_id            TEXT NOT NULL,
    subject           TEXT NOT NULL,
    schema_type       TEXT NOT NULL CHECK(schema_type IN ('json_schema','avro','protobuf','thrift')),
    compatibility     TEXT NOT NULL DEFAULT 'backward' CHECK(compatibility IN ('none','backward','forward','full')),
    deprecated_at_ms  INTEGER,
    created_by        TEXT,
    created_at_ms     INTEGER NOT NULL,
    updated_at_ms     INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id, subject)
);
CREATE TABLE IF NOT EXISTS bus_schema_versions (
    instance_id       TEXT NOT NULL,
    org_id            TEXT NOT NULL,
    subject           TEXT NOT NULL,
    version           INTEGER NOT NULL,
    schema_text       TEXT NOT NULL,
    content_hash      TEXT NOT NULL,
    schema_ref_id     INTEGER NOT NULL,
    created_by        TEXT,
    created_at_ms     INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id, subject, version),
    FOREIGN KEY (instance_id, org_id, subject)
        REFERENCES bus_schema_subjects(instance_id, org_id, subject) ON DELETE CASCADE,
    UNIQUE (instance_id, org_id, subject, content_hash),
    UNIQUE (instance_id, org_id, schema_ref_id)
);
CREATE INDEX IF NOT EXISTS idx_bus_schema_versions_subject
    ON bus_schema_versions(instance_id, org_id, subject, version DESC);
"#;

/// v154 - PLAN §7.1 per-org quotas. `bus::quota::QuotaManager` is pure
/// in-memory state (`DashMap<org_id, OrgBuckets>` plus its token buckets),
/// so before this table every `QuotaSet` an operator issued was lost on the
/// next restart and the org silently fell back to `QuotaConfig::default()`
/// - the configured ceiling reverting to the default without any signal is
/// worse than never having accepted the setting. `bus::quota::
/// load_persisted_quotas` reads this table back into the manager at
/// `BusService::new` time; `bus::quota::persist_org_quota` writes it.
///
/// `instance_id` leads the PK for the same reason it does in `bus_topics`
/// (plan-app-platform §1.4/W3): each TentaBus instance carries its own
/// quota for the same org, and instance teardown removes exactly its own
/// rows (`bus_quotas_delete_by_instance`). No separate index - the PK
/// prefix already serves both the per-instance startup scan and the
/// per-(instance, org) lookup.
///
/// Node-local, deliberately NOT a sync-ledger materialization like
/// `bus_topics`/`bus_field_policies`: a quota is a ceiling on what THIS
/// node's engine admits (its token buckets, its disk), and the mesh has no
/// `CoreSyncResourceKind` for it. An operator who wants the same ceiling on
/// every node sets it on every node, exactly as they did before this table
/// existed - the change here is durability, not replication.
///
/// Byte columns are `INTEGER` (SQLite has no u64): `bus::quota` clamps at
/// `i64::MAX` on the way in rather than wrapping, see `quota_bytes_to_i64`.
/// No FK to `organizations`, same rationale as `bus_topics`' own DDL
/// comment above (`bus/mod.rs` tests run under an `org_id` that never
/// exists in that table).
const BUS_ORG_QUOTAS: &str = r#"
CREATE TABLE IF NOT EXISTS bus_org_quotas (
    instance_id            TEXT NOT NULL,
    org_id                 TEXT NOT NULL,
    max_topics             INTEGER NOT NULL,
    max_partitions         INTEGER NOT NULL,
    max_bytes_total        INTEGER NOT NULL,
    produce_msgs_per_sec   INTEGER NOT NULL,
    produce_bytes_per_sec  INTEGER NOT NULL,
    max_groups             INTEGER NOT NULL,
    updated_at_ms          INTEGER NOT NULL,
    PRIMARY KEY (instance_id, org_id)
);
"#;

/// v144 (SUM/tentabus/PLAN-F3.md, second review pass, finding #1): creates
/// the two schema-registry tables above, then normalizes any PRE-EXISTING
/// `bus_topics` row whose `validation` is not `'off'`.
///
/// `bus_topics.schema_id`/`.validation` have been wire-settable since M1
/// (`dispatch/bus.rs::topic_options_from_wire`, the UI's free-text
/// `schema_id` field next to the `validation` dropdown) - long before this
/// migration's two tables gave `schema_id` anything to actually resolve
/// against. `bus_schema_subjects` is created a few statements above, IN THE
/// SAME TRANSACTION, and is therefore still empty at the point this UPDATE
/// runs: any `bus_topics` row that already carries `validation <> 'off'`
/// necessarily names a subject that cannot possibly be registered yet. Once
/// `bus::mod::publish`'s F3 enforcement lands (`cfg.validation != Off`
/// requires the bound subject to resolve, else `SchemaNotFound`), such a row
/// would turn EVERY publish to that topic into a hard failure instead of the
/// warn/dlq behavior the operator actually configured - this UPDATE resets
/// it to `off` here so upgrading past v144 can never silently break a
/// producer. `bus::topics::update_topic` still lets an admin re-enable
/// validation once a real subject is registered.
///
/// LOCAL normalization only, not a mesh event: `bus_topics` rows are
/// mesh-synced via capture -> ledger -> `core_materializer::apply_bus_topic`,
/// never via raw migration SQL, so this UPDATE emits no sync capture and
/// stays purely local to this node's SQLite file. That is safe because every
/// node in the mesh runs its own migrations independently on its own
/// upgrade: every node normalizes its own copy of any pre-v144 row the same
/// way, and a `bus_topics` row replicated AFTER a node reaches v144 already
/// carries whatever the origin node captured for `validation` at write time,
/// which by then can only be a legitimate F3-era value (the origin node
/// itself cannot write `validation != 'off'` without a resolvable subject,
/// per the same `publish`/`update_topic` guards).
fn bus_schema_registry_create_tables_and_normalize_legacy_validation(
    conn: &Connection,
) -> Result<()> {
    conn.execute_batch(BUS_SCHEMA_REGISTRY)?;
    let reset = normalize_legacy_bus_topics_validation(conn)?;
    if reset > 0 {
        info!(
            "v144: reset {reset} pre-existing bus_topics row(s) with validation != 'off' to \
             'off' (no schema subject could have been registered for them yet)"
        );
    }
    Ok(())
}

/// The data-fix half of v144, split out so a test can drive it directly
/// against a `bus_topics` row seeded to look like a pre-v144 install
/// (`db::init`'s full migration ladder already leaves every fresh database
/// at v144, so there is no way to observe a genuinely PRE-migration
/// `bus_topics` row through the public `run()` entry point). Returns how
/// many rows were reset, for the caller's own logging.
pub(crate) fn normalize_legacy_bus_topics_validation(conn: &Connection) -> Result<usize> {
    let reset = conn.execute(
        "UPDATE bus_topics SET validation = 'off' WHERE validation <> 'off'",
        [],
    )?;
    Ok(reset)
}

/// Walks the real ladder to `version` so an upgrade fixture runs each rung once.
#[cfg(test)]
pub(crate) fn run_ladder_up_to(conn: &Connection, version: i64) {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )
    .unwrap();
    let current_version: i64 = conn
        .query_row("SELECT COALESCE(MAX(version), 0) FROM _migrations", [], |row| row.get(0))
        .unwrap();
    for (rung, name, step) in get_migrations() {
        if rung > version {
            break;
        }
        if rung <= current_version {
            continue;
        }
        apply_migration(conn, rung, name, &step)
            .unwrap_or_else(|error| panic!("the ladder must reach {version}: {error}"));
    }
    assert_eq!(
        conn.query_row("SELECT MAX(version) FROM _migrations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        version,
        "the ladder must stop exactly at {version}"
    );
}

#[cfg(test)]
pub(crate) fn bpmn_boundary_migration_fixture(conn: &Connection) -> (String, String) {
    use tentaflow_protocol::processes::{
        ActivityVerification, ProcessNode, ProcessNodeKind, ProcessSequenceFlow,
    };

    run_ladder_up_to(conn, 184);
    conn.execute("INSERT INTO user_accounts(id,username,password_hash,is_active) VALUES('boundary-owner','Boundary owner','x',1)", []).unwrap();
    let mut model = crate::processes::model::starter_model();
    model.timer_timezone = Some("UTC".into());
    model.nodes.push(ProcessNode { activity_io: None, repeat: None,
        id: "Review_1".into(), name: "Review".into(),
        kind: ProcessNodeKind::UserTask {
            assignee_user_id: Some("boundary-owner".into()),
            output_mapping: Default::default(),
            work: None,
        },
    });
    model.nodes.push(ProcessNode { activity_io: None, repeat: None,
        id: "Service_1".into(), name: "Service".into(),
        kind: ProcessNodeKind::ServiceTask {
            retry: None,
            flow_id: "flow-pinned".into(), input_mapping: Default::default(),
            output_mapping: Default::default(), verification: ActivityVerification::Human,
            timeout_seconds: 60,
            result_expression: None,
            implementation: Default::default(),
        },
    });
    model.nodes.push(ProcessNode { activity_io: None, repeat: None,
        id: "Catch_1".into(), name: "Wait".into(),
        kind: ProcessNodeKind::TimerCatch {
            timer: tentaflow_protocol::processes::ProcessTimerSpec::Duration { seconds: 90 },
        },
    });
    model.sequence_flows[0].target_id = "Review_1".into();
    for (id, source, target) in [
        ("Flow_2", "Review_1", "Service_1"),
        ("Flow_3", "Service_1", "Catch_1"),
        ("Flow_4", "Catch_1", "End_1"),
    ] {
        model.sequence_flows.push(ProcessSequenceFlow { call_start_node_id: None,
            id: id.into(), source_id: source.into(), target_id: target.into(), condition: None,
        });
    }
    crate::processes::model::validate_model(&model).unwrap();
    let bytes = serde_json::to_string(&model).unwrap();
    let hash = crate::processes::repository::request_hash(&model).unwrap();
    conn.execute("INSERT INTO bpmn_definitions(definition_id,org_id,owner_user_id,name,description,draft_revision,model_json,published_version,archived,created_at_ms,updated_at_ms) VALUES('boundary-process','org-default','boundary-owner','Boundary','',1,?1,1,0,1,1)", [&bytes]).unwrap();
    conn.execute("INSERT INTO bpmn_versions(definition_id,version,model_json,model_sha256,service_snapshots_json,published_at_ms,published_by) VALUES('boundary-process',1,?1,?2,'[]',1,'boundary-owner')", rusqlite::params![&bytes, &hash]).unwrap();
    conn.execute("INSERT INTO bpmn_instances(instance_id,definition_id,version,org_id,initiator_user_id,revision,status,variables_json,created_at_ms,updated_at_ms) VALUES('boundary-instance','boundary-process',1,'org-default','boundary-owner',1,'running','{}',1,1)", []).unwrap();
    for (id, node, status) in [
        ("waiting-review", "Review_1", "waiting"),
        ("waiting-service", "Service_1", "waiting"),
        ("waiting-catch", "Catch_1", "waiting"),
        ("historical-token", "Review_1", "consumed"),
    ] {
        conn.execute("INSERT INTO bpmn_tokens(token_id,instance_id,node_id,fork_stack_json,status,created_at_ms) VALUES(?1,'boundary-instance',?2,'[]',?3,1)", rusqlite::params![id,node,status]).unwrap();
    }
    for (id, node, kind, status) in [
        ("task-review", "Review_1", "work", "open"),
        ("task-verification", "Service_1", "verification", "open"),
        ("task-history", "Review_1", "work", "completed"),
    ] {
        conn.execute("INSERT INTO bpmn_user_tasks(user_task_id,instance_id,node_id,name,assignee_user_id,kind,status,outputs_json,revision,created_at_ms,updated_at_ms) VALUES(?1,'boundary-instance',?2,?2,'boundary-owner',?3,?4,'{}',1,1,1)", rusqlite::params![id,node,kind,status]).unwrap();
    }
    conn.execute("INSERT INTO bpmn_jobs(job_id,instance_id,node_id,token_id,input_json,status,created_at_ms,updated_at_ms) VALUES('job-verification','boundary-instance','Service_1','waiting-service','{}','completed',1,1)", []).unwrap();
    conn.execute("INSERT INTO bpmn_timers(timer_id,org_id,definition_id,version,node_id,kind,instance_id,token_id,rule_json,timezone,anchor_at_ms,due_at_ms,occurrence,revision,status,next_check_at_ms,created_at_ms,updated_at_ms) VALUES('timer-catch','org-default','boundary-process',1,'Catch_1','catch','boundary-instance','waiting-catch','{\"Duration\":{\"seconds\":90}}','UTC',1,90001,1,1,'pending',90001,1,1)", []).unwrap();
    conn.execute("INSERT INTO bpmn_events(event_id,instance_id,seq,at_ms,kind,node_id,actor_user_id,data_json) VALUES('boundary-event','boundary-instance',1,1,'instance_started',NULL,'boundary-owner','{\"business_key\":\"v_1\"}')", []).unwrap();
    (bytes, hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    /// Regex-free heuristic: does a column name look like a core-identity FK?
    /// Matches the discovery pattern from FAZA B krok 1A.
    fn looks_like_identity_fk(table: &str, column: &str) -> bool {
        if column == "id"
            && matches!(
                table,
                "flows" | "flow_model_bindings" | "flow_versions" | "user_accounts" | "user_groups"
            )
        {
            return true;
        }
        const SUFFIXES: &[&str] = &["_user_id", "_group_id"];
        const EXACT: &[&str] = &[
            "user_id",
            "group_id",
            "flow_id",
            "subject_id",
            "granted_by",
            "approved_by",
            "created_by",
            "updated_by",
            "owner_user_id",
            "actor_user_id",
            "manager_user_id",
            "assigned_user_id",
            "default_group_id",
            "created_by_user_id",
            "handled_by_user_id",
            "released_by_user_id",
            "generated_by_user_id",
            "changed_by_user_id",
            "caller_user_id",
            "grant_decided_by_user_id",
        ];
        EXACT.contains(&column) || SUFFIXES.iter().any(|s| column.ends_with(s))
    }

    /// PRAGMA-introspect a live DB: returns (table, column, declared_type) for
    /// every column whose name matches the identity-FK pattern.
    fn pattern_integer_columns(conn: &Connection) -> Vec<(String, String, String)> {
        let mut tables: Vec<String> = Vec::new();
        {
            let mut stmt = conn
                .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
                .unwrap();
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
            for r in rows {
                tables.push(r.unwrap());
            }
        }
        let mut out = Vec::new();
        for table in tables {
            let mut stmt = conn
                .prepare(&format!("PRAGMA table_info({table})"))
                .unwrap();
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
                .unwrap();
            for r in rows {
                let (col, ty) = r.unwrap();
                if looks_like_identity_fk(&table, &col) {
                    out.push((table.clone(), col, ty));
                }
            }
        }
        out
    }

    /// Fresh install: run all migrations, then assert every identity-FK-pattern
    /// column is either migrated to TEXT (per the allowlist) or explicitly
    /// flagged intentionally-local INTEGER. A column matching the pattern that
    /// is neither TEXT-allowlisted nor exempt fails the build - this is the
    /// guard that stops a future column from silently keeping an INTEGER id.
    ///
    /// This guard runs on a FRESH install, where INITIAL_SCHEMA declares the
    /// remapped child columns TEXT. An UPGRADED DB intentionally differs: v56
    /// value-remaps those columns (INTEGER id -> UUID text) but does NOT rebuild
    /// the table to flip the declared type, so they keep INTEGER affinity while
    /// holding UUID text. That asymmetry is safe (SQLite affinity never coerces a
    /// UUID string) and is verified separately by
    /// `migration_remaps_integer_ids_to_uuid`.
    #[test]
    fn allowlist_guard_no_unaccounted_identity_integer() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();

        // Build the migrated-to-text set: identity PKs + every child remap.
        let mut migrated: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        for (t, c) in identity_pk_columns() {
            migrated.insert((t.to_string(), c.to_string()));
        }
        for r in child_remaps() {
            migrated.insert((r.table.to_string(), r.column.to_string()));
        }
        // Every exemption must carry a WHY reason; an empty one is a doc gap.
        let exempt: std::collections::HashSet<(String, String)> = intentionally_local_integers()
            .into_iter()
            .map(|e| {
                assert!(
                    !e.reason.is_empty(),
                    "intentionally-local {}.{} needs a WHY reason",
                    e.table,
                    e.column
                );
                (e.table.to_string(), e.column.to_string())
            })
            .collect();
        let text_non_identity: std::collections::HashSet<(String, String)> =
            intentionally_text_non_identity()
                .into_iter()
                .map(|e| {
                    assert!(
                        !e.reason.is_empty(),
                        "intentionally-text {}.{} needs a WHY reason",
                        e.table,
                        e.column
                    );
                    (e.table.to_string(), e.column.to_string())
                })
                .collect();

        let mut unaccounted = Vec::new();
        for (table, column, ty) in pattern_integer_columns(&conn) {
            let key = (table.clone(), column.clone());
            if migrated.contains(&key) {
                assert!(
                    ty.eq_ignore_ascii_case("TEXT"),
                    "{table}.{column} is on the migrated allowlist but is declared {ty}, not TEXT"
                );
                continue;
            }
            if exempt.contains(&key) {
                assert!(
                    ty.eq_ignore_ascii_case("INTEGER"),
                    "{table}.{column} is flagged intentionally-local INTEGER but is declared {ty}"
                );
                continue;
            }
            if text_non_identity.contains(&key) {
                assert!(
                    ty.eq_ignore_ascii_case("TEXT"),
                    "{table}.{column} is flagged intentionally-text-non-identity but is declared {ty}"
                );
                continue;
            }
            unaccounted.push(format!("{table}.{column} ({ty})"));
        }
        assert!(
            unaccounted.is_empty(),
            "{} match the identity-FK pattern but are on neither the migrated-to-text \
             allowlist nor the intentionally-local-integer list. Add each to child_remaps() \
             (and flip its schema to TEXT) or to intentionally_local_integers() with a WHY \
             comment.",
            unaccounted.join(", ")
        );
    }

    /// Seeds a DB at the pre-UUID schema (INTEGER ids) by running migrations up
    /// to the flip, then exercises the flip and verifies PK rewrite + referential
    /// integrity.
    #[test]
    fn migration_remaps_integer_ids_to_uuid() {
        let conn = Connection::open_in_memory().unwrap();
        // Run the historical migrations only up to (excluding) the flip so identity
        // tables still hold INTEGER ids when we seed.
        seed_pre_uuid_schema(&conn);

        // Seed users, groups, flows and dependent children with INTEGER ids.
        conn.execute_batch(
            r#"
            INSERT INTO user_accounts (id, username, password_hash) VALUES
                (10, 'alice', 'h'), (11, 'bob', 'h');
            INSERT INTO user_groups (id, name) VALUES (100, 'eng'), (101, 'ops');
            INSERT INTO group_members (group_id, user_id) VALUES (100, 10), (101, 11);
            INSERT INTO flows (id, name, flow_json) VALUES
                (5, 'f1', '{}'), (6, 'f2', '{}');
            INSERT INTO flow_model_bindings (id, flow_id, model_pattern) VALUES
                (1, 5, 'gpt-*');
            INSERT INTO flow_versions (id, flow_id, version_num, flow_json, name) VALUES
                (1, 5, 1, '{}', 'v1');
            INSERT INTO flow_executions (flow_id, status) VALUES (5, 'success');
            INSERT INTO api_keys (key_hash, key_prefix, name, owner_user_id)
                VALUES ('kh', 'kp', 'k', 11);
            INSERT INTO addon_permissions (addon_id, subject_type, subject_id, permission_id)
                VALUES ('a', 'user', 10, 'p1'), ('a', 'group', 100, 'p2');
            INSERT INTO audit_log (action, user_id) VALUES ('login', 10);
            INSERT INTO sso_providers
                (name, provider_type, client_id, client_secret_encrypted, discovery_url, default_group_id)
                VALUES ('idp', 'oidc', 'cid', 'sec', 'http://x', 101);
            INSERT INTO flow_invocations
                (id, addon_id, flow_id, started_at, status, operators_total, actor_user_id)
                VALUES ('inv-1', 'a', '5', 'now', 'running', 1, '10'),
                       ('inv-2', 'a', '5', 'now', 'running', 1, NULL);
            "#,
        )
        .unwrap();

        // inv-3 models a row whose actor account ('999') was hard-deleted before
        // the migration: a dangling stringified-int the legacy schema never
        // enforced. Seed it with FK enforcement off (the migration itself runs
        // with `foreign_keys = OFF`) so the dangling value can exist pre-flip.
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute(
            "INSERT INTO flow_invocations \
             (id, addon_id, flow_id, started_at, status, operators_total, actor_user_id) \
             VALUES ('inv-3', 'a', '5', 'now', 'running', 1, '999')",
            [],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();

        // Legacy `users` carries the only pre-mgmt language preference. Match by
        // username so the flip backfill can copy it into user_accounts.
        conn.execute_batch(
            r#"
            INSERT INTO users (username, password_hash, role, preferred_language)
            VALUES ('alice', 'h', 'admin', 'pl');
            "#,
        )
        .unwrap();

        // org_memberships.user_id is TEXT (CAST(id AS TEXT)). Seed legacy ints.
        conn.execute_batch(
            r#"
            INSERT INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by)
            VALUES ('org-default', '10', 'role-org-admin', 'now', 'system');
            "#,
        )
        .unwrap();

        let users_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM user_accounts", [], |r| r.get(0))
            .unwrap();
        let flows_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM flows", [], |r| r.get(0))
            .unwrap();

        // Run the identity flip.
        core_identity_int_to_uuid(
            &conn,
            CORE_IDENTITY_FLIP_VERSION,
            "core_identity_int_to_uuid",
        )
        .unwrap();

        // (a) PKs are now TEXT UUIDs.
        for table in [
            "flows",
            "flow_model_bindings",
            "flow_versions",
            "user_accounts",
            "user_groups",
        ] {
            assert!(
                column_is_text(&conn, table, "id").unwrap(),
                "{table}.id should be TEXT after migration"
            );
        }
        let alice_id: String = conn
            .query_row(
                "SELECT id FROM user_accounts WHERE username='alice'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(alice_id.len(), 36, "user id should be a UUID");

        // (b) foreign_key_check is empty.
        let violations = foreign_key_check(&conn).unwrap();
        assert!(violations.is_empty(), "FK violations: {violations:?}");

        // (c) row counts preserved.
        let users_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM user_accounts", [], |r| r.get(0))
            .unwrap();
        let flows_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM flows", [], |r| r.get(0))
            .unwrap();
        assert_eq!(users_before, users_after);
        assert_eq!(flows_before, flows_after);

        // (d) child FKs point at existing parent UUIDs.
        let dangling_bindings: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM flow_model_bindings b \
                 LEFT JOIN flows f ON f.id = b.flow_id WHERE f.id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dangling_bindings, 0, "binding.flow_id must resolve");
        // group_members both columns resolve.
        let dangling_members: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM group_members m \
                 LEFT JOIN user_accounts u ON u.id = m.user_id \
                 LEFT JOIN user_groups g ON g.id = m.group_id \
                 WHERE u.id IS NULL OR g.id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dangling_members, 0, "group_members must resolve both sides");

        // polymorphic subject_id: user row -> alice uuid, group row -> eng uuid.
        let perm_user: String = conn
            .query_row(
                "SELECT subject_id FROM addon_permissions WHERE permission_id='p1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(perm_user, alice_id);
        let eng_id: String = conn
            .query_row("SELECT id FROM user_groups WHERE name='eng'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let perm_group: String = conn
            .query_row(
                "SELECT subject_id FROM addon_permissions WHERE permission_id='p2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(perm_group, eng_id);

        // org_memberships.user_id remapped from '10' to alice uuid.
        let membership_user: String = conn
            .query_row(
                "SELECT user_id FROM org_memberships WHERE org_id='org-default'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(membership_user, alice_id);

        // audit_log.user_id remapped.
        let audit_user: String = conn
            .query_row(
                "SELECT user_id FROM audit_log WHERE action='login'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(audit_user, alice_id);

        // flow_invocations.actor_user_id remapped from legacy '10' to alice uuid;
        // the NULL-actor row stays NULL.
        let inv_actor: String = conn
            .query_row(
                "SELECT actor_user_id FROM flow_invocations WHERE id='inv-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(inv_actor, alice_id);
        let inv_null: Option<String> = conn
            .query_row(
                "SELECT actor_user_id FROM flow_invocations WHERE id='inv-2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(inv_null.is_none(), "NULL-actor invocation stays NULL");
        // inv-3 referenced a deleted actor ('999', no matching user_accounts row):
        // its enforced FK forces the unresolved id to NULL, not a dangling string.
        let inv_unresolved: Option<String> = conn
            .query_row(
                "SELECT actor_user_id FROM flow_invocations WHERE id='inv-3'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            inv_unresolved.is_none(),
            "unresolved actor id must be set to NULL to satisfy the enforced FK"
        );

        // preferred_language backfilled from legacy users (matched by username).
        let alice_lang: Option<String> = conn
            .query_row(
                "SELECT preferred_language FROM user_accounts WHERE username='alice'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            alice_lang.as_deref(),
            Some("pl"),
            "alice's language preference must survive the UUID flip"
        );

        // Upgrade path keeps a value-remapped child column at its declared
        // INTEGER affinity (we no longer rebuild the table to flip the type).
        // Assert the VALUES are correct, not the declared type: the remapped
        // value is a parent UUID and a JOIN over the column resolves even though
        // the column affinity is still INTEGER. flow_executions is NOT a rebuilt
        // identity table, so its `flow_id` (INTEGER REFERENCES flows(id) in the
        // pre-UUID schema) is the canonical INTEGER-affinity-holding-UUID case.
        assert!(
            !column_is_text(&conn, "flow_executions", "flow_id").unwrap(),
            "upgrade path leaves flow_executions.flow_id at INTEGER affinity"
        );
        let f1_id: String = conn
            .query_row("SELECT id FROM flows WHERE name='f1'", [], |r| r.get(0))
            .unwrap();
        let exec_flow: String = conn
            .query_row(
                "SELECT f.id FROM flow_executions e JOIN flows f ON f.id = e.flow_id \
                 WHERE e.status='success'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            exec_flow, f1_id,
            "JOIN over an INTEGER-affinity column holding UUID text must resolve"
        );

        // Writing a fresh UUID into the INTEGER-affinity column and reading it
        // back must round-trip losslessly (no integer coercion), and a JOIN over
        // the new value must find the parent (its enforced FK must accept it).
        let f2_id: String = conn
            .query_row("SELECT id FROM flows WHERE name='f2'", [], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO flow_executions (flow_id, status) VALUES (?1, 'completed')",
            rusqlite::params![f2_id],
        )
        .unwrap();
        let roundtrip: String = conn
            .query_row(
                "SELECT flow_id FROM flow_executions WHERE status='completed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            roundtrip, f2_id,
            "UUID text written to an INTEGER-affinity column must read back verbatim"
        );
        let joined_new: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM flow_executions e JOIN flows f ON f.id = e.flow_id \
                 WHERE e.status='completed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            joined_new, 1,
            "JOIN over the freshly written UUID must match"
        );
    }

    /// Builds a DB at exactly the pre-flip schema state (INTEGER identity ids) by
    /// running every migration except the v56 UUID flip and anything after it.
    /// Mirrors `run` but stops before the flip so the migration test can seed
    /// legacy integer rows.
    fn seed_pre_uuid_schema(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS _migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at TEXT NOT NULL DEFAULT (datetime('now'))
            );",
        )
        .unwrap();
        for (version, name, step) in get_migrations() {
            if version >= CORE_IDENTITY_FLIP_VERSION {
                break;
            }
            let tx = conn.unchecked_transaction().unwrap();
            match step {
                MigrationStep::Sql(sql) => tx.execute_batch(sql).unwrap(),
                MigrationStep::Rust(f) => f(&tx).unwrap(),
                MigrationStep::RustSelfManaged(_) => {
                    unreachable!("no self-managed step below the identity flip")
                }
            }
            tx.execute(
                "INSERT INTO _migrations (version, name) VALUES (?1, ?2)",
                rusqlite::params![version, name],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        // Re-stamp identity tables back to INTEGER PKs: the squashed v1 now
        // declares them TEXT, so for the migration test we must recreate the
        // pre-UUID INTEGER shape that real legacy databases carry.
        rebuild_identity_tables_as_integer(conn);
    }

    /// Drops the TEXT-PK identity tables created by the (already-flipped) v1
    /// schema and recreates them with the historical INTEGER AUTOINCREMENT PKs,
    /// so the migration test reproduces a genuine legacy database.
    fn rebuild_identity_tables_as_integer(conn: &Connection) {
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute_batch(
            r#"
            DROP TABLE IF EXISTS group_members;
            DROP TABLE IF EXISTS flow_versions;
            DROP TABLE IF EXISTS flow_model_bindings;
            DROP TABLE IF EXISTS flow_executions;
            DROP TABLE IF EXISTS flows;
            DROP TABLE IF EXISTS user_groups;
            DROP TABLE IF EXISTS user_accounts;

            CREATE TABLE user_accounts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                username TEXT NOT NULL UNIQUE,
                password_hash TEXT NOT NULL,
                display_name TEXT NOT NULL DEFAULT '',
                email TEXT DEFAULT '',
                is_active INTEGER NOT NULL DEFAULT 1,
                is_admin INTEGER NOT NULL DEFAULT 0,
                sso_provider TEXT DEFAULT NULL,
                sso_subject TEXT DEFAULT NULL,
                last_login_at TEXT,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT NOT NULL DEFAULT (datetime('now')),
                must_change_password INTEGER NOT NULL DEFAULT 0,
                role TEXT NOT NULL DEFAULT 'user'
            );
            CREATE TABLE user_groups (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                description TEXT DEFAULT '',
                created_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE TABLE group_members (
                group_id INTEGER NOT NULL REFERENCES user_groups(id) ON DELETE CASCADE,
                user_id INTEGER NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
                PRIMARY KEY (group_id, user_id)
            );
            CREATE TABLE flows (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                description TEXT,
                version INTEGER DEFAULT 1,
                is_default INTEGER NOT NULL DEFAULT 0,
                service_type TEXT,
                flow_json TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft','active','decoded')),
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT NOT NULL DEFAULT (datetime('now')),
                published_model_name TEXT NULL
            );
            CREATE TABLE flow_model_bindings (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                flow_id INTEGER NOT NULL REFERENCES flows(id) ON DELETE CASCADE,
                model_pattern TEXT NOT NULL UNIQUE,
                priority INTEGER DEFAULT 0
            );
            CREATE TABLE flow_versions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                flow_id INTEGER NOT NULL REFERENCES flows(id) ON DELETE CASCADE,
                version_num INTEGER NOT NULL,
                flow_json TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT,
                status TEXT,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                created_by TEXT,
                UNIQUE(flow_id, version_num)
            );
            CREATE TABLE flow_executions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                flow_id INTEGER NOT NULL REFERENCES flows(id),
                request_id TEXT,
                model TEXT,
                started_at TEXT,
                finished_at TEXT,
                status TEXT CHECK(status IN ('running','success','completed','error','cancelled')),
                execution_log TEXT,
                total_latency_ms INTEGER,
                total_tokens INTEGER
            );
            "#,
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    }

    fn index_exists(conn: &Connection, name: &str) -> bool {
        let found: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                rusqlite::params![name],
                |r| r.get(0),
            )
            .unwrap();
        found == 1
    }

    /// A database whose bus tables were built by a pre-multi-instance build
    /// must be refused, not silently half-upgraded: versions 141-144 were
    /// rewritten in place, so `run`'s `version > current_version` test skips
    /// the entire rewritten range and leaves `bus_topics` without
    /// `instance_id`. Simulated by recording the OLD name under 141, which is
    /// exactly what such a database carries.
    #[test]
    fn a_pre_multi_instance_bus_database_is_refused_rather_than_half_upgraded() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS _migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            INSERT INTO _migrations (version, name) VALUES (141, 'bus_topics_and_groups');",
        )
        .unwrap();

        let err = run(&conn).expect_err("a pre-rewrite bus database must not be upgraded");
        let msg = err.to_string();
        assert!(msg.contains("bus_topics_and_groups"), "{msg}");
        assert!(msg.contains("reset this database"), "{msg}");
    }

    /// plan-app-platform §7 W4 finding 7: the SECOND guard direction - a
    /// database recorded at a version NEWER than this build's own ladder head
    /// must be refused outright. Without this, `run()`'s own
    /// `version > current_version` loop would just never apply anything and
    /// start serving requests against a schema this build never produced.
    ///
    /// The fixture version is `head + 1`, computed from the ladder, and NOT a
    /// literal: a rung added at the top moves the head, and a fixture written
    /// against the old head would sit exactly AT the new one - where the guard
    /// is documented to pass - leaving the refusal asserted by a test that
    /// exercises nothing at all.
    #[test]
    fn a_database_ahead_of_this_builds_ladder_head_is_refused() {
        let head = migration_ladder_head();
        let ahead = head + 1;
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS _migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            INSERT INTO _migrations (version, name) VALUES ({ahead}, 'from_a_newer_build');",
        ))
        .unwrap();

        let err =
            run(&conn).expect_err("a database ahead of this build's ladder head must be refused");
        let msg = err.to_string();
        assert!(msg.contains(&ahead.to_string()), "{msg}");
        assert!(msg.contains(&format!("head {head}")), "{msg}");
    }

    #[test]
    fn fresh_database_migrates_to_head_with_clean_foreign_keys() {
        let expected = migration_ladder_head();
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();

        let head: i64 = conn
            .query_row("SELECT MAX(version) FROM _migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            head, expected,
            "{expected} must be the highest applied migration"
        );
        assert!(foreign_key_check(&conn).unwrap().is_empty());

        // Running the whole ladder twice must be a no-op.
        run(&conn).unwrap();
        let head_again: i64 = conn
            .query_row("SELECT MAX(version) FROM _migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(head_again, expected);
    }

    /// plan-app-platform §5.1/W3: the ladder must apply every version exactly
    /// once, in order, with no gap and no duplicate - `get_migrations()` is
    /// the single source of truth `run()` iterates, so this is a property of
    /// the list itself, not of any one database.
    #[test]
    fn migration_ladder_is_contiguous_and_applies_each_version_once() {
        let versions: Vec<i64> = get_migrations().into_iter().map(|(v, _, _)| v).collect();
        let mut sorted = versions.clone();
        sorted.sort_unstable();
        assert_eq!(
            versions, sorted,
            "get_migrations() must be listed in version order"
        );
        for pair in sorted.windows(2) {
            assert_eq!(
                pair[1],
                pair[0] + 1,
                "migration ladder has a gap or duplicate between {} and {}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(*sorted.first().unwrap(), 1);
        // A literal here would be a second place the head is written down, and
        // the first one to go stale when a rung is added - the ladder itself is
        // the source, and `migration_ladder_head` reads the same list.
        assert_eq!(*sorted.last().unwrap(), migration_ladder_head());
        // plan-app-platform §7 W4 deleted the two bridge steps -
        // `bus_rbac_permissions_until_instance_matrix` (v145) and
        // `bus_groups_until_instance_db` (v146) - together with the
        // authorizer rewrite and the instance-db handle that made them dead.
        // Their NUMBERS stay occupied by `retired_migration` so the rungs
        // above them keep the versions databases already recorded.

        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();
        let applied_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM _migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            applied_count,
            sorted.len() as i64,
            "each version must be recorded in _migrations exactly once"
        );
    }

    /// The upgrade keeps every stored message under its id and shows none of
    /// them until a register proves whose they are. An owner two registers
    /// disagree on, a run without an organization, a grant of somebody else and
    /// an id a browser chose prove nothing.
    #[test]
    fn conversations_from_v246_keep_their_rows_and_only_proven_owners() {
        use crate::db::models::ConversationOwner;
        use crate::db::repository;

        let conn = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&conn, 246);
        conn.execute_batch(
            r#"INSERT INTO agent_runs (id, agent_id, user_id, org_id, status, prompt) VALUES
                ('run', 'helper', 'anna', 'org', 'completed', ''),
                ('orgless', 'helper', 'anna', NULL, 'completed', '');
             INSERT INTO conversation_messages
                (id, session_id, seq, role, content, citations_json, document_access) VALUES
                (5, 'run', 0, 'user', 'task', NULL, NULL),
                (6, 'project', 0, 'user', 'question', NULL, NULL),
                (8, 'project', 1, 'assistant', 'answer', '[1]', NULL),
                (9, 'browser', 0, 'user', 'whose', NULL, NULL),
                (11, 'orgless', 0, 'user', 'task', NULL, NULL),
                (12, 'disputed', 0, 'user', 'task', NULL, NULL),
                (14, 'granted', 0, 'assistant', 'secret', NULL, '{"org":"org","user":"bartek"}');"#,
        )
        .unwrap();
        run(&conn).unwrap();

        let pool: crate::db::DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let anna = ConversationOwner::user("org", "anna");
        let bartek = ConversationOwner::user("org", "bartek");
        let read = |owner: &ConversationOwner, session: &str| -> Vec<(i64, String)> {
            repository::recent_conversation_messages(&pool, owner, session, 10, None)
                .unwrap()
                .into_iter()
                .map(|row| (row.id, row.content.unwrap_or_default()))
                .collect()
        };
        for session in [
            "run", "project", "browser", "orgless", "disputed", "granted",
        ] {
            assert!(read(&anna, session).is_empty(), "{session}");
        }

        // A turn stored before the registers could be read stays the last one.
        repository::append_project_chat_message(
            &pool,
            &anna,
            "project",
            "user",
            "and then?",
            None,
            "[]",
        )
        .unwrap();
        let mut named = repository::run_conversation_owners(&pool).unwrap();
        assert_eq!(named, [("run".to_string(), anna.clone())]);
        named.extend([
            ("project".to_string(), anna.clone()),
            ("disputed".to_string(), anna.clone()),
            ("disputed".to_string(), bartek.clone()),
            ("disputed".to_string(), anna.clone()),
            ("granted".to_string(), anna.clone()),
        ]);
        let settled = crate::flow_engine::dispatchers_impl::settle_owners(&pool, named).unwrap();
        assert_eq!(settled, (2, 1));

        assert_eq!(read(&anna, "run"), [(5, "task".to_string())]);
        let project = read(&anna, "project");
        assert_eq!(
            project
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>(),
            ["question", "answer", "and then?"]
        );
        assert_eq!((project[0].0, project[1].0), (6, 8));
        for session in ["browser", "orgless", "disputed", "granted"] {
            assert!(read(&anna, session).is_empty(), "{session}");
            assert!(read(&bartek, session).is_empty(), "{session}");
        }
        let kept: (i64, i64, String) = pool
            .read()
            .unwrap()
            .query_row(
                "SELECT COUNT(*), SUM(owner IS NULL), \
                        (SELECT citations_json FROM conversation_messages WHERE id = 8) \
                 FROM conversation_messages",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(kept, (8, 4, "[1]".to_string()));
    }

    /// The upgrade gives out no result whose sources were not recorded, also when it names some
    /// documents, and keeps every one of them as it was.
    #[tokio::test]
    async fn agent_results_from_v249_are_kept_and_given_to_nobody() {
        use crate::db::repository;
        use crate::project_studio::citations::{DocumentAccess, Withheld};

        let conn = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&conn, 249);
        let documents =
            r#"{"org":"org","user":"anna","shared":false,"documents":[["addon:a/b","1"]]}"#;
        conn.execute(
            r#"INSERT INTO agent_runs
                (id, agent_id, user_id, org_id, status, prompt, result, document_access) VALUES
                ('plain', 'helper', 'anna', 'org', 'completed', '', 'old answer', NULL),
                ('documents', 'helper', 'anna', 'org', 'completed', '', 'old answer', ?1),
                ('empty', 'helper', 'anna', 'org', 'completed', '', '', NULL),
                ('failed', 'helper', 'anna', 'org', 'failed', '', NULL, NULL)"#,
            [documents],
        )
        .unwrap();
        // Tasks without a result: a person's own, a sub-agent's, one redacted by the retention
        // and one that hands over what a sub-agent found.
        conn.execute(
            "INSERT INTO agent_runs (id, agent_id, parent_run_id, user_id, org_id, status, prompt)
             VALUES ('own', 'helper', NULL, 'anna', 'org', 'failed', 'my question'),
                ('task', 'helper', 'plain', 'anna', 'org', 'failed', 'old task'),
                ('redacted', 'helper', 'plain', 'anna', 'org', 'failed', ''),
                ('continued', 'helper', NULL, 'anna', 'org', 'failed', ?1 || ' old answer')",
            [crate::project_studio::citations::CONTINUATION],
        )
        .unwrap();
        run(&conn).unwrap();
        run(&conn).unwrap();

        let pool: crate::db::DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        for (id, refused) in [
            ("plain", Some(Err(Withheld::Unrecorded))),
            ("documents", Some(Err(Withheld::Unrecorded))),
            ("empty", None),
            ("failed", None),
        ] {
            let row = repository::get_agent_run(&pool, id).unwrap().unwrap();
            assert_eq!(row.result.is_some(), id == "empty", "{id}");
            let given = DocumentAccess::agent_result(&pool, id, "org", "anna", None).await;
            assert_eq!(given, refused, "{id}");
        }
        let runs = repository::list_agent_runs(&pool, &Default::default()).unwrap();
        let closed = DocumentAccess::closed_tasks(&pool, &runs, "org", "anna").await;
        let unrecorded = ["continued", "task"].map(|id| (id.to_owned(), Withheld::Unrecorded));
        assert_eq!(closed, std::collections::BTreeMap::from(unrecorded));
        let (kept, named): (i64, i64) = pool
            .read()
            .unwrap()
            .query_row(
                "SELECT SUM(result = 'old answer'), SUM(document_access = ?1) FROM agent_runs",
                [documents],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((kept, named), (2, 1));
    }

    /// A database at v225 with S3 data upgrades to the head with it (review
    /// S3-6-3 D7), through the per-organization addon rungs 226-229 and the
    /// speech rungs 230-231 first: the instance keys stay, a host known
    /// before v232 becomes an announcement seen at 0, the bucket
    /// grants move from the name to the bucket id, and a removal recorded
    /// without vouching for its organization reads as untrusted (owner
    /// decision P17).
    #[test]
    fn s3_rows_upgrade_from_v225_with_their_data() {
        let conn = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&conn, 225);
        conn.execute_batch(
            "INSERT INTO addon_config (addon_id, key, value) VALUES \
                ('s3-0000aaaa', '__s3_node/node-a', '{}'), ('s3-0000aaaa', 'other', 'x'); \
             INSERT INTO s3_instance_keys \
                (instance_id, kind, key_id, encrypted_key, created_at, retired_at) VALUES \
                ('s3-0000aaaa', 'kek', 'k1', 'sealed-1', 1, NULL), \
                ('s3-0000aaaa', 'sts', 's1', 'sealed-2', 2, 3); \
             INSERT INTO s3_buckets \
                (instance_id, bucket, bucket_id, org_id, owner_kind, owner_id, created_at, \
                 home_node, updated_at) VALUES \
                ('s3-0000aaaa', 'wyniki', 'b1', 'org-default', 'user', 'u-1', 7, 'node-a', 7); \
             INSERT INTO resource_permissions \
                (resource_type, resource_id, subject_type, subject_id, action, access_level) VALUES \
                ('s3_bucket', 's3-0000aaaa|wyniki', 'user', 'u-2', 'read', 'allow'), \
                ('s3_bucket', 's3-0000aaaa|wyniki', 'user', 'u-3', 'write', 'deny'), \
                ('s3_bucket', 's3-0000aaaa|usuniety', 'user', 'u-2', 'admin', 'allow');",
        )
        .unwrap();
        run(&conn).unwrap();
        // The grants follow the bucket's id; one on a name nobody holds is
        // gone.
        let grants: Vec<(String, String, String)> = conn
            .prepare(
                "SELECT resource_id, subject_id, access_level FROM resource_permissions \
                 WHERE resource_type = 's3_bucket' ORDER BY subject_id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            grants,
            vec![
                ("s3-0000aaaa|id:b1".into(), "u-2".into(), "allow".into()),
                ("s3-0000aaaa|id:b1".into(), "u-3".into(), "deny".into()),
            ]
        );
        let registered: i64 = conn
            .query_row("SELECT registered_at FROM s3_buckets", [], |r| r.get(0))
            .unwrap();
        assert_eq!(registered, 7);
        let upgraded: Vec<(i64, String)> = conn
            .prepare("SELECT version, name FROM _migrations WHERE version > 225 ORDER BY version")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            upgraded,
            vec![
                (226, "addon_migrations_applied_per_org".into()),
                (227, "addon_state_per_org".into()),
                (228, "addon_service_orgs".into()),
                (229, "bundled_addon_names".into()),
                (230, "speech_text_rules".into()),
                (231, "speech_text_rules_sync".into()),
                (232, "s3_removed_instances_and_host_announcements".into()),
                (233, "document_generation".into()),
                (234, "addon_idempotency".into()),
                (235, "addon_reply_erasure".into()),
                (236, "org_membership_backfill".into()),
                (237, "legal_documents_author_as_text".into()),
                (238, "bus_topic_ack_guarantee".into()),
                (239, "erasure_jobs".into()),
                (240, "s3_cluster".into()),
                (241, "private_document_access".into()),
                (242, "knowledge_extraction_usage".into()),
                (243, "assistant_and_minutes".into()),
                (244, "meeting_note_exports".into()),
                (245, "data_governance".into()),
                (246, "member_compliance_access".into()),
                (247, "conversation_owners".into()),
                (248, "model_call_performers".into()),
                (249, "conversation_turns".into()),
                (250, "agent_result_sources".into()),
                (251, "org_structure_editor".into()),
                (252, "bpmn_task_people".into()),
                (253, "app_form_records".into()),
                (254, "relay_from_config_file".into()),
                (255, "drop_unused_tls_settings".into()),
                (256, "previous_access".into()),
                (257, "audit_log_logins".into()),
                (258, "ready_roles".into()),
                (259, "external_services".into()),
                (260, "external_service_releases".into()),
                (261, "scheduled_jobs_node".into()),
                (262, "login_sessions".into()),
                (263, "prompt_library".into()),
                (264, "model_history".into()),
                (265, "bridge_secret_place".into()),
                (266, "external_service_files".into()),
                (267, "tables_collections".into()),
                (268, "bus_bridges_mllp_kind".into()),
                (269, "system_alerts".into()),
                (270, "mail_outbox".into()),
                (271, "audit_data_switch".into()),
                (272, "data_watch_runs_and_files_of_letters".into()),
                (SOAP_LOGINS_MIGRATION, "soap_logins".into()),
            ]
        );
        conn.execute(
            "INSERT INTO s3_removed_instances (instance_id, org_id, removed_at) \
             VALUES ('s3-0000bbbb', 'org-default', 5)",
            [],
        )
        .unwrap();
        let seen: Vec<(String, String, i64)> = conn
            .prepare("SELECT instance_id, node_id, seen_at FROM s3_host_announcements")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(seen, vec![("s3-0000aaaa".into(), "node-a".into(), 0)]);
        let keys: Vec<(String, String, Option<i64>)> = conn
            .prepare("SELECT key_id, encrypted_key, retired_at FROM s3_instance_keys ORDER BY key_id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            keys,
            vec![
                ("k1".into(), "sealed-1".into(), None),
                ("s1".into(), "sealed-2".into(), Some(3)),
            ]
        );
        let removed: (String, i64, i64) = conn
            .query_row(
                "SELECT org_id, removed_at, org_trusted FROM s3_removed_instances",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(removed, ("org-default".into(), 5, 0));
        let purges: i64 = conn
            .query_row("SELECT COUNT(*) FROM s3_removed_instance_purges", [], |r| r.get(0))
            .unwrap();
        assert_eq!(purges, 0);
    }

    /// Review S3-8-1 B3: a database may hold one grant under both names of a
    /// bucket (its name and its id). Both become one, the denial wins where
    /// they differ, and no grant goes without an audit entry.
    #[test]
    fn s3_grants_held_under_both_bucket_names_become_one() {
        let conn = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&conn, 233);
        conn.execute_batch(
            "INSERT INTO s3_buckets \
                (instance_id, bucket, bucket_id, org_id, owner_kind, owner_id, created_at, \
                 home_node, updated_at) VALUES \
                ('s3-0000aaaa', 'wyniki', 'b1', 'org-default', 'user', 'u-1', 7, 'node-a', 7); \
             INSERT INTO resource_permissions \
                (resource_type, resource_id, subject_type, subject_id, action, access_level) VALUES \
                ('s3_bucket', 's3-0000aaaa|wyniki', 'user', 'equal', 'read', 'allow'), \
                ('s3_bucket', 's3-0000aaaa|id:b1', 'user', 'equal', 'read', 'allow'), \
                ('s3_bucket', 's3-0000aaaa|wyniki', 'user', 'name-denies', 'read', 'deny'), \
                ('s3_bucket', 's3-0000aaaa|id:b1', 'user', 'name-denies', 'read', 'allow'), \
                ('s3_bucket', 's3-0000aaaa|wyniki', 'user', 'id-denies', 'write', 'allow'), \
                ('s3_bucket', 's3-0000aaaa|id:b1', 'user', 'id-denies', 'write', 'deny'), \
                ('s3_bucket', 's3-0000aaaa|wyniki', 'user', 'name-only', 'admin', 'allow'), \
                ('s3_bucket', 's3-0000aaaa|id:b1', 'user', 'id-only', 'read', 'allow'), \
                ('s3_bucket', 's3-0000aaaa|nothing', 'user', 'no-bucket', 'read', 'deny');",
        )
        .unwrap();
        run(&conn).unwrap();
        let grants = || -> Vec<(String, String, String, String)> {
            conn.prepare(
                "SELECT resource_id, subject_id, action, access_level FROM resource_permissions \
                 WHERE resource_type = 's3_bucket' ORDER BY subject_id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        let want = [
            ("equal", "read", "allow"),
            ("id-denies", "write", "deny"),
            ("id-only", "read", "allow"),
            ("name-denies", "read", "deny"),
            ("name-only", "admin", "allow"),
        ]
        .map(|(s, a, l)| ("s3-0000aaaa|id:b1".into(), s.into(), a.into(), l.into()))
        .to_vec();
        assert_eq!(grants(), want);
        let audited = || -> Vec<(String, String)> {
            conn.prepare(
                "SELECT action, details FROM audit_log WHERE action LIKE 's3.bucket.acl_%' \
                 ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        let first = audited();
        for (action, subject) in [
            ("s3.bucket.acl_merged", "name-denies"),
            ("s3.bucket.acl_merged", "id-denies"),
            ("s3.bucket.acl_dropped", "no-bucket"),
        ] {
            assert!(
                first
                    .iter()
                    .any(|(a, d)| a == action && d.contains(subject)),
                "{action} {subject}: {first:?}"
            );
        }
        assert_eq!(first.len(), 3, "{first:?}");
        // A second start changes nothing.
        run(&conn).unwrap();
        assert_eq!(grants(), want);
        assert_eq!(audited(), first);
    }

    #[test]
    fn a_service_becomes_a_destination_and_the_former_rules_stay() {
        let conn = Connection::open_in_memory().unwrap();
        let widening = get_migrations()
            .into_iter()
            .find(|(_, name, _)| *name == "external_service_releases")
            .unwrap()
            .0;
        run_ladder_up_to(&conn, widening - 1);
        let add = |destination: &str| {
            conn.execute(
                "INSERT INTO compliance_releases(org_id,destination,scope,target,profile,revision,actor_id,updated_at)
                 VALUES ('org-default',?1,'s','t','{\"enabled\":true}',4,'u','2026-01-01')",
                [destination],
            )
        };
        add("bus").unwrap();
        add("external_service").unwrap_err();
        run(&conn).unwrap();
        add("external_service").unwrap();
        add("elsewhere").unwrap_err();
        let rules: Vec<(String, String, i64)> = conn
            .prepare("SELECT destination,profile,revision FROM compliance_releases ORDER BY destination")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let profile = "{\"enabled\":true}".to_string();
        assert_eq!(
            rules,
            [("bus".to_string(), profile.clone(), 4), ("external_service".to_string(), profile, 4)]
        );
    }

    /// The ladder has no gaps and a database at main's v179 upgrades to the head,
    /// applying exactly the org-structure and BPMN rungs after it.
    #[test]
    fn ladder_is_contiguous_and_upgrades_from_v179_to_the_head() {
        let ladder = get_migrations();
        for (index, (version, _, _)) in ladder.iter().enumerate() {
            assert_eq!(*version, index as i64 + 1, "the ladder must stay contiguous");
        }
        let head = ladder.last().unwrap().0;
        assert_eq!(head, SOAP_LOGINS_MIGRATION);

        let fresh = Connection::open_in_memory().unwrap();
        run(&fresh).unwrap();
        let fresh_max: i64 = fresh
            .query_row("SELECT MAX(version) FROM _migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fresh_max, head);

        let upgraded = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&upgraded, 179);
        run(&upgraded).unwrap();
        let applied_after_179: Vec<String> = upgraded
            .prepare("SELECT name FROM _migrations WHERE version > 179 ORDER BY version")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        // Rung 216 (`bus_bridges`) comes from parallel work; the rungs of the
        // knowledge rewrite follow it.
        assert_eq!(applied_after_179.len(), 94);
        assert_eq!(applied_after_179[0], "org_structure");
        assert_eq!(applied_after_179[19], "bpmn_activity_io_witnesses");
        assert_eq!(applied_after_179[20], "org_absences_drop_reason");
        assert_eq!(
            applied_after_179[21],
            "bpmn_service_invocation_implementation_kind"
        );
        assert_eq!(applied_after_179[22], "bpmn_deferred_jobs_and_result_recovery");
        assert_eq!(applied_after_179[23], "bpmn_agent_completions_and_invocation_kinds");
        assert_eq!(applied_after_179[24], "bpmn_verification_completions");
        assert_eq!(
            applied_after_179[25],
            "bpmn_service_invocation_critic_verified"
        );
        assert_eq!(applied_after_179[26], "bus_field_policy_mask_hash");
        assert_eq!(applied_after_179[27], "bpmn_monitor_permission");
        assert_eq!(applied_after_179[28], "bpmn_incident_notices");
        assert_eq!(applied_after_179[29], "bpmn_activity_io_generations");
        assert_eq!(applied_after_179[30], "bpmn_incident_retry_attempts");
        assert_eq!(applied_after_179[31], "service_sla_policies");
        assert_eq!(applied_after_179[32], "sla_breaches_and_samples");
        assert_eq!(applied_after_179[33], "sla_manage_permission");
        assert_eq!(applied_after_179[34], "sla_breaches_call_counts");
        assert_eq!(applied_after_179[35], "agent_run_unpinned_temperature");
        assert_eq!(applied_after_179[36], "bus_bridges");
        assert_eq!(applied_after_179[37], "retire_rag_query_flow");
        assert_eq!(applied_after_179[38], "knowledge_tool_names");
        assert_eq!(applied_after_179[39], "drop_project_cozo_graph");
        assert_eq!(applied_after_179[40], "drop_graph_collections");
        assert_eq!(applied_after_179[41], "tentagraf_saved_rag_flows");
        assert_eq!(applied_after_179[42], "bus_bridges_message_log_kind");
        assert_eq!(applied_after_179[43], "s3_storage");
        assert_eq!(applied_after_179[44], "s3_bucket_compliance_archive");
        assert_eq!(applied_after_179[45], "s3_instance_keys");
        assert_eq!(applied_after_179[46], "addon_migrations_applied_per_org");
        assert_eq!(applied_after_179[47], "addon_state_per_org");
        assert_eq!(applied_after_179[48], "addon_service_orgs");
        assert_eq!(applied_after_179[49], "bundled_addon_names");
        assert_eq!(applied_after_179[50], "speech_text_rules");
        assert_eq!(applied_after_179[51], "speech_text_rules_sync");
        assert_eq!(
            applied_after_179[52],
            "s3_removed_instances_and_host_announcements"
        );
        assert_eq!(applied_after_179[53], "document_generation");
        assert_eq!(applied_after_179[54], "addon_idempotency");
        assert_eq!(applied_after_179[55], "addon_reply_erasure");
        assert_eq!(applied_after_179[56], "org_membership_backfill");
        assert_eq!(applied_after_179[57], "legal_documents_author_as_text");
        assert_eq!(applied_after_179[58], "bus_topic_ack_guarantee");
        assert_eq!(applied_after_179[59], "erasure_jobs");
        assert_eq!(applied_after_179[60], "s3_cluster");
        assert_eq!(applied_after_179[61], "private_document_access");
        assert_eq!(applied_after_179[62], "knowledge_extraction_usage");
        assert_eq!(applied_after_179[63], "assistant_and_minutes");
        assert_eq!(applied_after_179[64], "meeting_note_exports");
        assert_eq!(applied_after_179[65], "data_governance");
        assert_eq!(applied_after_179[66], "member_compliance_access");
        assert_eq!(applied_after_179[67], "conversation_owners");
        assert_eq!(applied_after_179[68], "model_call_performers");
        assert_eq!(applied_after_179[69], "conversation_turns");
        assert_eq!(applied_after_179[70], "agent_result_sources");
        assert_eq!(applied_after_179[71], "org_structure_editor");
        assert_eq!(applied_after_179[72], "bpmn_task_people");
        assert_eq!(applied_after_179[73], "app_form_records");
        assert_eq!(applied_after_179[74], "relay_from_config_file");
        assert_eq!(applied_after_179[75], "drop_unused_tls_settings");
        assert_eq!(applied_after_179[76], "previous_access");
        assert_eq!(applied_after_179[77], "audit_log_logins");
        assert_eq!(applied_after_179[78], "ready_roles");
        assert_eq!(applied_after_179[79], "external_services");
        assert_eq!(applied_after_179[80], "external_service_releases");
        assert_eq!(applied_after_179[81], "scheduled_jobs_node");
        assert_eq!(applied_after_179[82], "login_sessions");
        assert_eq!(applied_after_179[83], "prompt_library");
        assert_eq!(applied_after_179[84], "model_history");
        assert_eq!(applied_after_179[85], "bridge_secret_place");
        assert_eq!(applied_after_179[86], "external_service_files");
        let tables = |conn: &Connection| -> Vec<String> {
            conn.prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(tables(&fresh), tables(&upgraded));
        for conn in [&fresh, &upgraded] {
            let queue_trigger: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name='bpmn_incidents_queue_notices' AND tbl_name='bpmn_incidents'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(queue_trigger, 1, "a rebuild of bpmn_incidents must recreate the notice trigger");
            let retry_end_trigger: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name='bpmn_incidents_queue_notices_when_retries_end' AND tbl_name='bpmn_incidents'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                retry_end_trigger, 1,
                "a rebuild of bpmn_incidents must recreate the notice trigger for incidents whose retries end"
            );
        }
    }

    /// A database at v202 with one real instance and a token to hang invocations on.
    fn agent_invocation_fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        selected_body_history_fixture(&conn);
        run_ladder_up_to(&conn, 202);
        conn.execute(
            "INSERT INTO bpmn_tokens(token_id,instance_id,scope_id,node_id,fork_stack_json,status,created_at_ms) \
             VALUES('t1','selected-instance','selected-instance','Service','[]','waiting',1)",
            [],
        )
        .unwrap();
        conn
    }

    fn insert_invocation(
        conn: &Connection,
        id: &str,
        flow_id: &str,
        kind: &str,
    ) -> rusqlite::Result<usize> {
        let digest = "a".repeat(64);
        conn.execute(
            "INSERT OR IGNORE INTO bpmn_jobs(job_id,instance_id,scope_id,node_id,token_id,input_json,status,\
             created_at_ms,updated_at_ms) \
             VALUES(?1,'selected-instance','selected-instance','Service','t1','{}','queued',1,1)",
            [id],
        )?;
        conn.execute(
            "INSERT INTO bpmn_service_invocations(invocation_id,job_id,instance_id,scope_id,node_id,\
             token_id,definition_id,version,selected_process_id,whole_document_sha256,flow_id,\
             pinned_flow_digest,input_sha256,stable_request_id,phase,dispatch_evidence,created_at_ms,\
             updated_at_ms,implementation_kind) \
             VALUES(?1,?1,'selected-instance','selected-instance','Service','t1','selected-definition',1,\
             'p',?4,?2,?4,?4,?1,'prepared','no_boundary',1,1,?3)",
            rusqlite::params![id, flow_id, kind, digest],
        )
    }

    fn invocation_schema_objects(conn: &Connection) -> Vec<(String, String)> {
        conn.prepare(
            "SELECT name,sql FROM sqlite_master WHERE tbl_name='bpmn_service_invocations' \
             AND type IN ('index','trigger') AND sql IS NOT NULL ORDER BY name",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }

    /// A reference the new rule cannot hold aborts the whole rung: the old table, the
    /// ladder position and the foreign key mode are exactly what they were.
    #[test]
    fn migration_203_rolls_back_atomically_and_restores_foreign_keys() {
        let conn = agent_invocation_fixture();
        insert_invocation(&conn, "inv-flow", "flow-1", "flow").unwrap();
        // The v201 rule lets a flow named like an agent in; the v203 rule cannot.
        insert_invocation(&conn, "inv-odd", "agent:zzz", "flow").unwrap();
        let before = invocation_schema_objects(&conn);
        let table_before: String = conn
            .query_row("SELECT sql FROM sqlite_master WHERE name='bpmn_service_invocations'", [], |r| r.get(0))
            .unwrap();

        assert!(run(&conn).is_err());

        assert_eq!(
            conn.query_row("SELECT MAX(version) FROM _migrations", [], |r| r.get::<_, i64>(0)).unwrap(),
            202
        );
        let table_after: String = conn
            .query_row("SELECT sql FROM sqlite_master WHERE name='bpmn_service_invocations'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(table_after, table_before);
        assert!(!table_exists(&conn, "bpmn_service_invocations_203").unwrap());
        assert!(!table_exists(&conn, "bpmn_agent_completions").unwrap());
        assert_eq!(invocation_schema_objects(&conn), before);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM bpmn_service_invocations", [], |r| r.get::<_, i64>(0)).unwrap(),
            2
        );
        assert_eq!(conn.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }

    /// The v216 SQL can be applied again to a database that already holds its
    /// result, or that holds the half-made table of an interrupted attempt, and
    /// loses no rule either time.
    #[test]
    fn migration_v216_sql_is_rerunnable_on_a_database_at_215() {
        let conn = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&conn, 215);
        conn.execute(
            "INSERT INTO bus_field_policies \
                (instance_id, org_id, topic, subject_type, subject_id, direction, \
                 fields_json, created_at_ms, updated_at_ms, hashed_fields_json) \
             VALUES ('tentabus-00000001', 'org-1', 'orders', 'user', 'u1', 'read', \
                     '[\"a\"]', 1, 2, '[\"h\"]')",
            [],
        )
        .unwrap();
        // An attempt that died after making the new table.
        conn.execute_batch("CREATE TABLE bus_field_policies_new (x INTEGER);").unwrap();
        let rules = |conn: &Connection| -> i64 {
            conn.query_row("SELECT COUNT(*) FROM bus_field_policies", [], |r| r.get(0)).unwrap()
        };
        conn.execute_batch(BUS_BRIDGES).expect("first application");
        assert_eq!(rules(&conn), 1);
        conn.execute_batch(BUS_BRIDGES).expect("second application");
        assert_eq!(rules(&conn), 1);
        let hashed: String = conn
            .query_row("SELECT hashed_fields_json FROM bus_field_policies", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hashed, "[\"h\"]");
        assert!(index_exists(&conn, "idx_bus_field_policies_lookup"));
        assert!(index_exists(&conn, "idx_bus_bridges_key"));
    }

    #[test]
    fn message_log_kind_migration_keeps_bridges_and_secrets() {
        let conn = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&conn, 221);
        conn.execute(
            "INSERT INTO bus_bridges (instance_id, org_id, bridge_id, name, kind, enabled, environment, \
             endpoint_json, tls_json, auth_json, limits_json, routes_json, key_uid, created_by, \
             created_at_ms, updated_at_ms, generation) \
             VALUES ('i1','o1','b1','plant','mqtt',1,'dev','{\"hosts\":[\"h\"]}','{}','{}',NULL,'[]','k1','u1',10,20,3)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bus_bridge_secrets (instance_id, org_id, bridge_id, name, encrypted_value, \
             hlc_wall_ms, hlc_logical, hlc_node, updated_by) \
             VALUES ('i1','o1','b1','password','sealed',1,0,'n1','u1')",
            [],
        )
        .unwrap();
        run(&conn).unwrap();
        let (kind, generation, key_uid, updated): (String, i64, String, i64) = conn
            .query_row(
                "SELECT kind, generation, key_uid, updated_at_ms FROM bus_bridges WHERE bridge_id = 'b1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((kind.as_str(), generation, key_uid.as_str(), updated), ("mqtt", 3, "k1", 20));
        let sealed: String = conn
            .query_row("SELECT encrypted_value FROM bus_bridge_secrets WHERE name = 'password'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sealed, "sealed");
        assert!(index_exists(&conn, "idx_bus_bridges_key"));
        let insert = |kind: &str, id: &str| {
            conn.execute(
                "INSERT INTO bus_bridges (instance_id, org_id, bridge_id, name, kind, enabled, environment, \
                 endpoint_json, tls_json, auth_json, routes_json, key_uid, created_at_ms, updated_at_ms) \
                 VALUES ('i1','o1',?1,?1,?2,0,'dev','{}','{}','{}','[]',?1,1,1)",
                rusqlite::params![id, kind],
            )
        };
        insert("message_log", "b2").expect("the journal kind is accepted");
        assert!(insert("postgres", "b3").is_err(), "any other kind is still refused");
    }

    #[test]
    fn mllp_kind_migration_keeps_bridges() {
        let conn = Connection::open_in_memory().unwrap();
        let ladder = get_migrations();
        let rung = ladder
            .iter()
            .position(|(_, name, _)| *name == "bus_bridges_mllp_kind")
            .unwrap();
        run_ladder_up_to(&conn, ladder[rung - 1].0);
        let insert = |kind: &str, id: &str| {
            conn.execute(
                "INSERT INTO bus_bridges (instance_id, org_id, bridge_id, name, kind, enabled, environment, \
                 endpoint_json, tls_json, auth_json, routes_json, key_uid, created_at_ms, updated_at_ms, \
                 generation) \
                 VALUES ('i1','o1',?1,?1,?2,1,'dev','{}','{}','{}','[]',?1,1,20,3)",
                rusqlite::params![id, kind],
            )
        };
        insert("message_log", "b1").unwrap();
        assert!(insert("mllp", "b2").is_err());
        run(&conn).unwrap();
        let kept: (String, i64, i64) = conn
            .query_row(
                "SELECT kind, generation, updated_at_ms FROM bus_bridges WHERE bridge_id = 'b1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(kept, ("message_log".to_string(), 3, 20));
        assert!(index_exists(&conn, "idx_bus_bridges_key"));
        insert("mllp", "b2").expect("the kind of the hospital messages is accepted");
        assert!(insert("postgres", "b3").is_err(), "any other kind is still refused");
    }

    /// The backfill of v236 must find everyone who may sign in but those an
    /// administrator took out; an inactive account gets its membership when it is
    /// activated.
    #[test]
    fn v236_gives_accounts_without_a_membership_one_unless_it_was_removed() {
        let conn = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&conn, 235);
        conn.execute_batch(
            "INSERT INTO user_accounts (id, username, password_hash, is_active, is_admin, role) \
             VALUES ('u-admin', 'a', '', 1, 1, 'admin'), ('u-power', 'p', '', 1, 0, 'power_user'), \
                    ('u-user', 'u', '', 1, 0, 'user'), ('u-removed', 'r', '', 1, 0, 'user'), \
                    ('u-member', 'm', '', 1, 0, 'user'), ('u-inactive', 'i', '', 0, 0, 'user'); \
             INSERT INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
             VALUES ('org-default', 'u-member', 'role-org-operator', '', 'system'); \
             INSERT INTO core_resource_versions \
             (resource_type, resource_id, hlc_wall, hlc_logical, hlc_node) \
             VALUES ('core.org_membership', 'org-default:u-removed', 1, 0, 'n')",
        )
        .unwrap();
        run(&conn).unwrap();
        let mut stmt = conn
            .prepare("SELECT user_id || ' ' || role_id FROM org_memberships ORDER BY user_id")
            .unwrap();
        let members: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            members,
            [
                "u-admin role-org-admin",
                "u-member role-org-operator",
                "u-power role-org-operator",
                "u-user role-org-viewer"
            ]
        );
    }

    /// A text a person wrote becomes the first version of its prompt; a text
    /// TentaFlow ships is left for the seed, which writes the current one.
    #[test]
    fn prompt_library_gives_a_prompt_from_before_its_first_version() {
        let conn = Connection::open_in_memory().unwrap();
        let ladder = get_migrations();
        let rung = ladder.iter().position(|(_, name, _)| *name == "prompt_library").unwrap();
        run_ladder_up_to(&conn, ladder[rung - 1].0);
        conn.execute_batch(
            "DELETE FROM prompts; \
             INSERT INTO prompts (prompt_id, name, content, prompt_type, version, is_system) \
             VALUES ('ours', 'Nasz', 'Odpowiadaj krótko', 'system', 4, 0), \
                    ('shipped', 'Dawny', 'x', 'system', 1, 1);",
        )
        .unwrap();
        run(&conn).unwrap();
        let held: (String, String, String, i64, i64) = conn
            .query_row(
                "SELECT p.id, p.description, v.content, v.version, (SELECT COUNT(*) FROM prompts) \
                 FROM prompts p JOIN prompt_versions v ON v.id = p.version_id AND v.prompt_id = p.id",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(held, ("ours:pl".into(), String::new(), "Odpowiadaj krótko".into(), 4, 1));
    }

    /// A legal document outlives the membership of its author, and the rebuild of
    /// its table that allows this keeps the document and what refers to it.
    #[test]
    fn v237_keeps_legal_documents_and_frees_the_membership_of_their_author() {
        let conn = Connection::open_in_memory().unwrap();
        run_ladder_up_to(&conn, 236);
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; \
             INSERT INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
             VALUES ('org-default', 'author', 'role-org-admin', '', 'system');",
        )
        .unwrap();
        let id = "00000000-0000-4000-8000-000000000001";
        conn.execute(
            "INSERT INTO legal_documents VALUES (?1, 'org-default', 'full', 5, 'author', ?2, \
             '/d.pdf', 'ref', 7)",
            [id, &"a".repeat(64)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO compliance_documents \
             (compliance_document_id, org_id, source_legal_document_id, document_type) \
             VALUES ('c1', 'org-default', ?1, 'rodo')",
            [id],
        )
        .unwrap();
        run(&conn).unwrap();
        conn.execute("DELETE FROM org_memberships WHERE user_id = 'author'", [])
            .expect("the membership of an author can be removed");
        let kept: String = conn
            .query_row(
                "SELECT d.org_id || variant || generated_at || generated_by_user_id || \
                        length(content_hash) || pdf_path || signed_url_ref || revoked_at || \
                        c.compliance_document_id \
                 FROM legal_documents d \
                 JOIN compliance_documents c ON c.source_legal_document_id = d.id",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kept, "org-defaultfull5author64/d.pdfref7c1");
        assert!(index_exists(
            &conn,
            "idx_legal_documents_org_id_generated_at"
        ));
        let mut stmt = conn
            .prepare(
                "SELECT \"table\" || on_delete FROM pragma_foreign_key_list('legal_documents') \
                 UNION ALL SELECT CAST(foreign_keys AS TEXT) FROM pragma_foreign_keys",
            )
            .unwrap();
        let references: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(references, ["organizationsRESTRICT", "1"]);
    }

    #[test]
    fn scope_migration_rolls_back_malformed_legacy_reference_and_restores_fk_mode() {
        let directory = tempfile::tempdir().unwrap();
        let conn = Connection::open(directory.path().join("malformed-v186.db")).unwrap();
        bpmn_boundary_migration_fixture(&conn);
        run_ladder_up_to(&conn, 186);
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute("UPDATE bpmn_jobs SET token_id='missing-token' WHERE job_id='job-verification'", []).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        let original: String = conn.query_row("SELECT token_id FROM bpmn_jobs WHERE job_id='job-verification'", [], |row| row.get(0)).unwrap();
        assert!(run(&conn).is_err());
        let version: i64 = conn.query_row("SELECT MAX(version) FROM _migrations", [], |row| row.get(0)).unwrap();
        assert_eq!(version, 186);
        assert!(!table_exists(&conn, "bpmn_scopes").unwrap());
        assert_eq!(conn.query_row("SELECT token_id FROM bpmn_jobs WHERE job_id='job-verification'", [], |row| row.get::<_, String>(0)).unwrap(), original);
        assert_eq!(conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
        let trigger: String = conn.query_row("SELECT name FROM sqlite_master WHERE type='trigger' AND name='bpmn_message_envelope_immutable'", [], |row| row.get(0)).unwrap();
        assert_eq!(trigger, "bpmn_message_envelope_immutable");
    }

    fn gateway_migration_fixture(conn: &Connection) -> (String, String) {
        use tentaflow_protocol::processes::{ProcessNode, ProcessNodeKind, ProcessSequenceFlow};

        run_ladder_up_to(conn, 188);
        let mut model = crate::processes::model::starter_model();
        model.nodes.extend([
            ProcessNode { activity_io: None, repeat: None, id: "Split".into(), name: String::new(), kind: ProcessNodeKind::ParallelGateway },
            ProcessNode { activity_io: None, repeat: None, id: "Join".into(), name: String::new(), kind: ProcessNodeKind::ParallelGateway },
        ]);
        model.sequence_flows[0].target_id = "Split".into();
        for branch in 0..9 {
            let node_id = format!("Branch_{branch}");
            model.nodes.push(ProcessNode { activity_io: None, repeat: None, id: node_id.clone(), name: node_id.clone(),
                kind: ProcessNodeKind::UserTask { assignee_user_id: None, output_mapping: Default::default(), work: None } });
            model.sequence_flows.push(ProcessSequenceFlow { call_start_node_id: None,
                id: format!("To_{branch}"), source_id: "Split".into(), target_id: node_id.clone(), condition: None,
            });
            model.sequence_flows.push(ProcessSequenceFlow { call_start_node_id: None,
                id: format!("From_{branch}"), source_id: node_id, target_id: "Join".into(), condition: None,
            });
        }
        model.sequence_flows.push(ProcessSequenceFlow { call_start_node_id: None,
            id: "After_Join".into(), source_id: "Join".into(), target_id: "End_1".into(), condition: None,
        });
        crate::processes::model::validate_model(&model).unwrap();
        let model_json = serde_json::to_string(&model).unwrap();
        let model_hash = crate::processes::repository::request_hash(&model).unwrap();
        conn.execute("INSERT INTO user_accounts(id,username,password_hash,is_active) VALUES('and-owner','AND owner','x',1)", []).unwrap();
        conn.execute("INSERT INTO bpmn_definitions(definition_id,org_id,owner_user_id,name,description,draft_revision,model_json,published_version,archived,created_at_ms,updated_at_ms) VALUES('and-nine','org-default','and-owner','Nine','',1,?1,1,0,1,1)", [&model_json]).unwrap();
        conn.execute("INSERT INTO bpmn_versions(definition_id,version,model_json,model_sha256,service_snapshots_json,published_at_ms,published_by) VALUES('and-nine',1,?1,?2,'[]',1,'and-owner')", rusqlite::params![&model_json, &model_hash]).unwrap();
        conn.execute("INSERT INTO bpmn_instances(instance_id,definition_id,version,org_id,initiator_user_id,revision,status,variables_json,created_at_ms,updated_at_ms) VALUES('and-instance','and-nine',1,'org-default','and-owner',1,'waiting','{\"business_key\":\"retained\"}',1,1)", []).unwrap();
        conn.execute("INSERT INTO bpmn_scopes(scope_id,instance_id) VALUES('and-instance','and-instance')", []).unwrap();
        for branch in 0..9 {
            let frame = serde_json::json!([{ "activation_id": "and-activation", "split_node_id": "Split",
                "join_node_id": "Join", "branch_edge_id": format!("To_{branch}") }]).to_string();
            let (node_id, status) = match branch {
                0 => ("Join".to_string(), "joining"),
                1 => (format!("Branch_{branch}"), "cancelled"),
                _ => (format!("Branch_{branch}"), "consumed"),
            };
            conn.execute("INSERT INTO bpmn_tokens(token_id,instance_id,scope_id,node_id,arrival_edge_id,fork_stack_json,status,created_at_ms) VALUES(?1,'and-instance','and-instance',?2,?3,?4,?5,1)",
                rusqlite::params![format!("token-{branch}"),node_id,format!("From_{branch}"),frame,status]).unwrap();
        }
        conn.execute("INSERT INTO bpmn_and_receipts(instance_id,scope_id,join_node_id,activation_id,branch_edge_id,token_id,created_at_ms) VALUES('and-instance','and-instance','Join','and-activation','To_0','token-0',1)", []).unwrap();
        conn.execute("INSERT INTO bpmn_events(event_id,instance_id,scope_id,seq,at_ms,kind,node_id,actor_user_id,data_json) VALUES('and-event','and-instance','and-instance',1,1,'parallel_split','Split','and-owner','{\"opaque_ID\":true}')", []).unwrap();
        conn.execute("INSERT INTO bpmn_commands(org_id,actor_user_id,command_id,request_hash,result_json,created_at_ms) VALUES('org-default','and-owner','and-command','hash','{\"business_key\":\"unchanged\"}',1)", []).unwrap();
        (model_json, model_hash)
    }

    #[test]
    fn gateway_migration_rejects_corrupt_retained_frame_without_partial_schema_or_data() {
        let directory = tempfile::tempdir().unwrap();
        let conn = Connection::open(directory.path().join("gateway-corrupt.db")).unwrap();
        let (model_json, model_hash) = gateway_migration_fixture(&conn);
        let corrupt = "[{\"activation_id\":\"and-activation\",\"split_node_id\":\"Split\",\"join_node_id\":\"Join\",\"branch_edge_id\":\"To_1\",\"unknown\":true}]";
        conn.execute("UPDATE bpmn_tokens SET fork_stack_json=?1 WHERE token_id='token-1'", [corrupt]).unwrap();
        assert!(run(&conn).is_err());
        assert_eq!(conn.query_row("SELECT MAX(version) FROM _migrations", [], |row| row.get::<_, i64>(0)).unwrap(), 188);
        assert!(table_exists(&conn, "bpmn_and_receipts").unwrap());
        assert!(!table_exists(&conn, "bpmn_gateway_receipts").unwrap());
        assert_eq!(conn.query_row("SELECT fork_stack_json FROM bpmn_tokens WHERE token_id='token-1'", [], |row| row.get::<_, String>(0)).unwrap(), corrupt);
        let retained: (String,String,String) = conn.query_row("SELECT model_json,model_sha256,(SELECT data_json FROM bpmn_events WHERE event_id='and-event') FROM bpmn_versions WHERE definition_id='and-nine'", [],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
        assert_eq!(retained, (model_json,model_hash,"{\"opaque_ID\":true}".into()));
        assert!(foreign_key_check(&conn).unwrap().is_empty());
    }

    fn selected_body_history_fixture(conn: &Connection) -> (String, String) {
        use tentaflow_protocol::processes::ProcessNodeKind;

        run_ladder_up_to(conn, 196);
        let model = crate::processes::model::starter_model();
        let start = model.nodes.iter().find(|node| matches!(node.kind, ProcessNodeKind::Start)).unwrap();
        let model_json = serde_json::to_string(&model).unwrap();
        let model_hash = crate::processes::repository::request_hash(&model).unwrap();
        conn.execute("INSERT INTO user_accounts(id,username,password_hash,is_active) VALUES('selected-owner','Selected owner','x',1)", []).unwrap();
        conn.execute("INSERT INTO bpmn_definitions(definition_id,org_id,owner_user_id,name,description,draft_revision,model_json,published_version,archived,created_at_ms,updated_at_ms) VALUES('selected-definition','org-default','selected-owner','Selected','',1,?1,1,0,1,1)", [&model_json]).unwrap();
        conn.execute("INSERT INTO bpmn_versions(definition_id,version,model_json,model_sha256,service_snapshots_json,published_at_ms,published_by) VALUES('selected-definition',1,?1,?2,'[]',1,'selected-owner')", rusqlite::params![model_json, model_hash]).unwrap();
        conn.execute("INSERT INTO bpmn_instances(instance_id,definition_id,version,org_id,initiator_user_id,revision,status,variables_json,created_at_ms,updated_at_ms) VALUES('selected-instance','selected-definition',1,'org-default','selected-owner',1,'waiting','{\"retained\":null}',1,1)", []).unwrap();
        conn.execute("INSERT INTO bpmn_scopes(scope_id,instance_id) VALUES('selected-instance','selected-instance')", []).unwrap();
        conn.execute("INSERT INTO bpmn_events(event_id,instance_id,scope_id,seq,at_ms,kind,actor_user_id,data_json) VALUES('selected-started','selected-instance','selected-instance',1,1,'instance_started','selected-owner','{\"initiator_user_id\":\"selected-owner\"}')", []).unwrap();
        conn.execute("INSERT INTO bpmn_events(event_id,instance_id,scope_id,seq,at_ms,kind,node_id,actor_user_id,data_json) VALUES('selected-start-completed','selected-instance','selected-instance',2,1,'node_completed',?1,'selected-owner','{}')", [&start.id]).unwrap();
        (model.process_id, start.id.clone())
    }

    fn service_invocation_history_fixture(conn: &Connection) {
        use sha2::{Digest, Sha256};
        use tentaflow_protocol::processes::{ActivityVerification, ProcessNode, ProcessNodeKind, ProcessSequenceFlow};

        selected_body_history_fixture(conn);
        let model_json: String = conn.query_row(
            "SELECT model_json FROM bpmn_versions WHERE definition_id='selected-definition'",
            [], |row| row.get(0)).unwrap();
        let mut model: tentaflow_protocol::processes::ProcessModel = serde_json::from_str(&model_json).unwrap();
        model.nodes.push(ProcessNode {
            id: "Service_1".into(), name: "Historical service".into(),
            kind: ProcessNodeKind::ServiceTask {
                retry: None,
                flow_id: "historical-flow".into(), input_mapping: Default::default(),
                output_mapping: Default::default(), verification: ActivityVerification::Human,
                timeout_seconds: 30, result_expression: None,
                implementation: Default::default(),
            },
            repeat: None, activity_io: None,
        });
        model.sequence_flows = vec![
            ProcessSequenceFlow { id: "Start_Service".into(), source_id: "Start_1".into(),
                target_id: "Service_1".into(), condition: None, call_start_node_id: None },
            ProcessSequenceFlow { id: "Service_End".into(), source_id: "Service_1".into(),
                target_id: "End_1".into(), condition: None, call_start_node_id: None },
        ];
        let graph_json = "{}";
        let graph_sha = hex::encode(Sha256::digest(graph_json.as_bytes()));
        let snapshots = serde_json::json!([{
            "info": {"node_id":"Service_1","flow_id":"historical-flow",
                "source_version":1,"graph_sha256":graph_sha},
            "graph_json":graph_json
        }]).to_string();
        let new_json = serde_json::to_string(&model).unwrap();
        let model_sha = crate::processes::repository::request_hash(&model).unwrap();
        conn.execute("UPDATE bpmn_versions SET model_json=?1,model_sha256=?2,service_snapshots_json=?3 WHERE definition_id='selected-definition'",
            rusqlite::params![new_json,model_sha,snapshots]).unwrap();
        run_ladder_up_to(conn, 197);
        for (token_id, job_id, status) in [
            ("queued-token", "queued-job", "queued"),
            ("failed-token", "failed-job", "error"),
        ] {
            conn.execute("INSERT INTO bpmn_tokens(token_id,instance_id,scope_id,node_id,arrival_edge_id,fork_stack_json,status,created_at_ms) VALUES(?1,'selected-instance','selected-instance','Service_1','Start_Service','[]','waiting',1)",
                [token_id]).unwrap();
            conn.execute("INSERT INTO bpmn_jobs(job_id,instance_id,scope_id,node_id,token_id,input_json,status,created_at_ms,updated_at_ms) VALUES(?1,'selected-instance','selected-instance','Service_1',?2,'{}',?3,1,1)",
                rusqlite::params![job_id,token_id,status]).unwrap();
        }
    }

    #[test]
    fn service_invocation_migration_converts_a_crashed_running_job_into_a_visible_incident() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("crashed-running.db");
        let conn = Connection::open(&path).unwrap();
        service_invocation_history_fixture(&conn);
        conn.execute("UPDATE bpmn_jobs SET status='running',attempt=1,fence=1,worker_id='dead-worker',lease_until_ms=?1 WHERE job_id='failed-job'",
            [i64::MAX]).unwrap();
        conn.execute("UPDATE bpmn_instances SET status='running' WHERE instance_id='selected-instance'", []).unwrap();
        run(&conn).unwrap();
        let job: (String,Option<String>,Option<i64>,i64) = conn.query_row(
            "SELECT status,worker_id,lease_until_ms,fence FROM bpmn_jobs WHERE job_id='failed-job'",
            [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).unwrap();
        assert_eq!(job, ("error".into(),None,None,2), "the old lease must be unusable");
        let invocation: (String,String) = conn.query_row(
            "SELECT phase,dispatch_evidence FROM bpmn_service_invocations WHERE job_id='failed-job'",
            [], |row| Ok((row.get(0)?,row.get(1)?))).unwrap();
        assert_eq!(invocation, ("uncertain".into(),"boundary_unknown".into()));
        let codes: Vec<String> = conn.prepare(
            "SELECT code FROM bpmn_incidents WHERE job_id='failed-job' AND resolved_at_ms IS NULL ORDER BY code").unwrap()
            .query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(codes, vec!["EXTERNAL_OUTCOME_UNCERTAIN"],
            "one fact must produce exactly one incident, like fail_job");
        let event: String = conn.query_row(
            "SELECT data_json FROM bpmn_events WHERE kind='incident' AND json_extract(data_json,'$.job_id')='failed-job'",
            [], |row| row.get(0)).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&event).unwrap()["reason"], "INTERRUPTED");
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM bpmn_events WHERE kind='job_interrupted'", [],
            |row| row.get::<_,i64>(0)).unwrap(), 0);
        assert_eq!(conn.query_row("SELECT status FROM bpmn_instances WHERE instance_id='selected-instance'", [],
            |row| row.get::<_,String>(0)).unwrap(), "incident");
        assert!(foreign_key_check(&conn).unwrap().is_empty());
        drop(conn);
        let pool = crate::db::init(&path).unwrap();
        let actor = crate::processes::repository::ProcessActor {
            org_id: "org-default".into(), user_id: "selected-owner".into(),
        };
        let snapshot = crate::processes::repository::runtime_snapshot(
            &pool, &actor, "selected-instance").unwrap();
        assert!(snapshot.incidents.iter().any(|incident|
            incident.job_id.as_deref() == Some("failed-job")
                && incident.code == "EXTERNAL_OUTCOME_UNCERTAIN" && !incident.can_retry));
        assert_eq!(crate::processes::repository::recover_jobs(&pool, None, i64::MAX / 2, &crate::processes::repository::no_tool_authority).unwrap(), 0,
            "a migrated job must not be picked up as a running lease");
    }
}
const BPMN_SELECTED_BODY_PINS: &str = r#"
CREATE TABLE bpmn_instances_195 (
 instance_id TEXT PRIMARY KEY,
 definition_id TEXT NOT NULL,
 version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
 org_id TEXT NOT NULL REFERENCES organizations(org_id),
 initiator_user_id TEXT NOT NULL REFERENCES user_accounts(id),
 revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
 status TEXT NOT NULL CHECK(status IN ('running','waiting','completed','incident','cancelled','error')),
 variables_json TEXT NOT NULL,
 created_at_ms INTEGER NOT NULL,
 updated_at_ms INTEGER NOT NULL,
 start_timer_id TEXT REFERENCES bpmn_timers(timer_id),
 start_occurrence INTEGER CHECK(start_occurrence IS NULL OR (typeof(start_occurrence)='integer' AND start_occurrence>0)),
 terminal_error_json TEXT CHECK(terminal_error_json IS NULL OR (json_valid(terminal_error_json) AND json_type(terminal_error_json)='object' AND length(CAST(terminal_error_json AS BLOB))<=4096)),
 error_event_id TEXT,
 error_scope_id TEXT,
 selected_process_id TEXT NOT NULL CHECK(length(selected_process_id)>0),
 start_node_id TEXT NOT NULL CHECK(length(start_node_id)>0),
 CHECK((status='error' AND terminal_error_json IS NOT NULL AND error_event_id IS NOT NULL AND error_scope_id IS NOT NULL) OR (status<>'error' AND terminal_error_json IS NULL AND error_event_id IS NULL AND error_scope_id IS NULL)),
 FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
 FOREIGN KEY(instance_id,error_scope_id,error_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE bpmn_calls_195 (
 call_id TEXT PRIMARY KEY,
 parent_instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
 parent_scope_id TEXT NOT NULL,
 parent_token_id TEXT NOT NULL,
 parent_arrival_edge_id TEXT NOT NULL CHECK(length(parent_arrival_edge_id)>0),
 call_node_id TEXT NOT NULL,
 child_instance_id TEXT NOT NULL UNIQUE REFERENCES bpmn_instances(instance_id) DEFERRABLE INITIALLY DEFERRED,
 definition_id TEXT NOT NULL,
 version INTEGER NOT NULL,
 called_definition_id TEXT NOT NULL,
 called_version INTEGER NOT NULL,
 called_process_id TEXT NOT NULL CHECK(length(called_process_id)>0),
 child_start_node_id TEXT NOT NULL CHECK(length(child_start_node_id)>0),
 model_sha256 TEXT NOT NULL CHECK(length(model_sha256)=64),
 revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
 status TEXT NOT NULL CHECK(status IN ('waiting','returned','error','cancelled','return_incident')),
 created_at_ms INTEGER NOT NULL,
 updated_at_ms INTEGER NOT NULL,
 UNIQUE(parent_instance_id,parent_token_id),
 FOREIGN KEY(parent_instance_id,parent_scope_id,parent_token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
 FOREIGN KEY(definition_id,version,call_node_id) REFERENCES bpmn_call_pins(definition_id,version,node_id),
 FOREIGN KEY(called_definition_id,called_version) REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT
);

CREATE TABLE bpmn_timers_195 (
    timer_id TEXT PRIMARY KEY,
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version) = 'integer' AND version > 0),
    node_id TEXT NOT NULL,
    start_process_id TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('start','catch','boundary')),
    instance_id TEXT REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT,
    token_id TEXT REFERENCES bpmn_tokens(token_id),
    rule_json TEXT NOT NULL,
    timezone TEXT NOT NULL,
    anchor_at_ms INTEGER NOT NULL,
    due_at_ms INTEGER,
    occurrence INTEGER NOT NULL CHECK(typeof(occurrence) = 'integer' AND occurrence > 0),
    revision INTEGER NOT NULL CHECK(typeof(revision) = 'integer' AND revision > 0),
    status TEXT NOT NULL CHECK(status IN ('pending','fired','cancelled','archived','blocked','missed','error')),
    last_reason TEXT,
    next_check_at_ms INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    race_id TEXT REFERENCES bpmn_event_races(race_id),
    CHECK((kind='start' AND start_process_id IS NOT NULL AND instance_id IS NULL AND scope_id IS NULL AND token_id IS NULL) OR
          (kind IN ('catch','boundary') AND start_process_id IS NULL AND instance_id IS NOT NULL AND scope_id IS NOT NULL AND token_id IS NOT NULL)),
    FOREIGN KEY(definition_id,version) REFERENCES bpmn_versions(definition_id,version),
    FOREIGN KEY(instance_id,scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id) REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE(instance_id,scope_id,timer_id),
    FOREIGN KEY(instance_id,scope_id,race_id) REFERENCES bpmn_event_races(instance_id,scope_id,race_id) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE bpmn_messages_195 (
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    sender_user_id TEXT NOT NULL REFERENCES user_accounts(id),
    message_id TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('api','process')),
    target_kind TEXT NOT NULL CHECK(target_kind IN ('start','catch')),
    definition_id TEXT NOT NULL REFERENCES bpmn_definitions(definition_id),
    target_process_id TEXT,
    target_start_node_id TEXT,
    target_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    target_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    message_name TEXT NOT NULL CHECK(length(CAST(message_name AS BLOB)) BETWEEN 1 AND 256),
    correlation_key TEXT NOT NULL CHECK(length(CAST(correlation_key AS BLOB)) BETWEEN 1 AND 256),
    payload_json TEXT,
    payload_sha256 TEXT NOT NULL,
    payload_bytes INTEGER NOT NULL CHECK(typeof(payload_bytes)='integer' AND payload_bytes BETWEEN 1 AND 262144),
    ttl_seconds INTEGER NOT NULL CHECK(typeof(ttl_seconds)='integer' AND ttl_seconds BETWEEN 1 AND 604800),
    received_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL CHECK(expires_at_ms>received_at_ms),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    status TEXT NOT NULL CHECK(status IN ('pending','blocked','ambiguous','delivered','expired','cancelled','error')),
    last_reason TEXT,
    next_check_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    payload_pruned_at_ms INTEGER,
    resolved_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    resolved_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    resolved_token_id TEXT REFERENCES bpmn_tokens(token_id),
    matched_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    matched_version INTEGER CHECK(matched_version IS NULL OR (typeof(matched_version)='integer' AND matched_version>0)),
    matched_node_id TEXT,
    matched_subscription_id TEXT REFERENCES bpmn_event_subscriptions(subscription_id),
    delivered_at_ms INTEGER,
    source_instance_id TEXT REFERENCES bpmn_instances(instance_id),
    source_scope_id TEXT,
    source_definition_id TEXT,
    source_version INTEGER,
    source_node_id TEXT,
    source_activation_id TEXT,
    source_event_id TEXT REFERENCES bpmn_events(event_id),
    PRIMARY KEY(org_id,sender_user_id,message_id),
    UNIQUE(source_instance_id,source_activation_id,source_node_id),
    CHECK((origin='api' AND source_scope_id IS NULL AND source_instance_id IS NULL AND source_definition_id IS NULL AND source_version IS NULL AND source_node_id IS NULL AND source_activation_id IS NULL AND source_event_id IS NULL) OR (origin='process' AND source_scope_id IS NOT NULL AND source_instance_id IS NOT NULL AND source_definition_id IS NOT NULL AND source_version IS NOT NULL AND source_node_id IS NOT NULL AND source_activation_id IS NOT NULL AND source_event_id IS NOT NULL)),
    CHECK((target_process_id IS NULL) = (target_start_node_id IS NULL)),
    CHECK((target_kind='start' AND target_instance_id IS NULL AND target_subscription_id IS NULL) OR (target_kind='catch' AND target_process_id IS NULL AND target_start_node_id IS NULL AND (target_subscription_id IS NULL OR target_instance_id IS NOT NULL))),
    CHECK((resolved_instance_id IS NULL AND resolved_subscription_id IS NULL AND resolved_token_id IS NULL) OR (target_kind='catch' AND resolved_instance_id IS NOT NULL AND resolved_subscription_id IS NOT NULL AND resolved_token_id IS NOT NULL)),
    CHECK((status='delivered' AND matched_instance_id IS NOT NULL AND matched_version IS NOT NULL AND matched_node_id IS NOT NULL AND delivered_at_ms IS NOT NULL) OR (status<>'delivered' AND matched_instance_id IS NULL AND matched_version IS NULL AND matched_node_id IS NULL AND matched_subscription_id IS NULL AND delivered_at_ms IS NULL)),
    CHECK((payload_json IS NOT NULL AND payload_pruned_at_ms IS NULL) OR (payload_json IS NULL AND payload_pruned_at_ms IS NOT NULL AND status IN ('delivered','expired','cancelled','error'))),
    FOREIGN KEY(source_instance_id,source_scope_id) REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(source_instance_id,source_scope_id,source_event_id) REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED
);

INSERT INTO bpmn_instances_195(instance_id,definition_id,version,org_id,initiator_user_id,revision,status,variables_json,created_at_ms,updated_at_ms,start_timer_id,start_occurrence,terminal_error_json,error_event_id,error_scope_id,selected_process_id,start_node_id)
SELECT o.instance_id,o.definition_id,o.version,o.org_id,o.initiator_user_id,o.revision,o.status,o.variables_json,o.created_at_ms,o.updated_at_ms,o.start_timer_id,o.start_occurrence,o.terminal_error_json,o.error_event_id,o.error_scope_id,p.process_id,p.start_node_id FROM bpmn_instances o JOIN temp.bpmn_instance_pins_195 p ON p.instance_id=o.instance_id;

INSERT INTO bpmn_calls_195(call_id,parent_instance_id,parent_scope_id,parent_token_id,call_node_id,child_instance_id,definition_id,version,called_definition_id,called_version,model_sha256,revision,status,created_at_ms,updated_at_ms,parent_arrival_edge_id,called_process_id,child_start_node_id)
SELECT o.call_id,o.parent_instance_id,o.parent_scope_id,o.parent_token_id,o.call_node_id,o.child_instance_id,o.definition_id,o.version,o.called_definition_id,o.called_version,o.model_sha256,o.revision,o.status,o.created_at_ms,o.updated_at_ms,p.parent_arrival_edge_id,p.called_process_id,p.child_start_node_id FROM bpmn_calls o JOIN temp.bpmn_call_history_pins_195 p ON p.call_id=o.call_id;

INSERT INTO bpmn_timers_195(timer_id,org_id,definition_id,version,node_id,kind,instance_id,scope_id,token_id,rule_json,timezone,anchor_at_ms,due_at_ms,occurrence,revision,status,last_reason,next_check_at_ms,created_at_ms,updated_at_ms,race_id,start_process_id)
SELECT o.timer_id,o.org_id,o.definition_id,o.version,o.node_id,o.kind,o.instance_id,o.scope_id,o.token_id,o.rule_json,o.timezone,o.anchor_at_ms,o.due_at_ms,o.occurrence,o.revision,o.status,o.last_reason,o.next_check_at_ms,o.created_at_ms,o.updated_at_ms,o.race_id,p.process_id FROM bpmn_timers o LEFT JOIN temp.bpmn_timer_pins_195 p ON p.timer_id=o.timer_id;

INSERT INTO bpmn_messages_195(org_id,sender_user_id,message_id,request_hash,origin,target_kind,definition_id,target_instance_id,target_subscription_id,message_name,correlation_key,payload_json,payload_sha256,payload_bytes,ttl_seconds,received_at_ms,expires_at_ms,revision,status,last_reason,next_check_at_ms,updated_at_ms,payload_pruned_at_ms,resolved_instance_id,resolved_subscription_id,resolved_token_id,matched_instance_id,matched_version,matched_node_id,matched_subscription_id,delivered_at_ms,source_instance_id,source_scope_id,source_definition_id,source_version,source_node_id,source_activation_id,source_event_id,target_process_id,target_start_node_id)
SELECT o.org_id,o.sender_user_id,o.message_id,o.request_hash,o.origin,o.target_kind,o.definition_id,o.target_instance_id,o.target_subscription_id,o.message_name,o.correlation_key,o.payload_json,o.payload_sha256,o.payload_bytes,o.ttl_seconds,o.received_at_ms,o.expires_at_ms,o.revision,o.status,o.last_reason,o.next_check_at_ms,o.updated_at_ms,o.payload_pruned_at_ms,o.resolved_instance_id,o.resolved_subscription_id,o.resolved_token_id,o.matched_instance_id,o.matched_version,o.matched_node_id,o.matched_subscription_id,o.delivered_at_ms,o.source_instance_id,o.source_scope_id,o.source_definition_id,o.source_version,o.source_node_id,o.source_activation_id,o.source_event_id,p.process_id,p.start_node_id FROM bpmn_messages o LEFT JOIN temp.bpmn_message_pins_195 p ON p.org_id=o.org_id AND p.sender_user_id=o.sender_user_id AND p.message_id=o.message_id;
DROP TABLE bpmn_messages;
DROP TABLE bpmn_timers;
DROP TABLE bpmn_calls;
DROP TABLE bpmn_instances;
ALTER TABLE bpmn_instances_195 RENAME TO bpmn_instances;
ALTER TABLE bpmn_calls_195 RENAME TO bpmn_calls;
ALTER TABLE bpmn_timers_195 RENAME TO bpmn_timers;
ALTER TABLE bpmn_messages_195 RENAME TO bpmn_messages;
CREATE INDEX idx_bpmn_instances_initiator ON bpmn_instances(org_id,initiator_user_id,updated_at_ms DESC);
CREATE UNIQUE INDEX uq_bpmn_timer_start_slot ON bpmn_instances(start_timer_id,start_occurrence) WHERE start_timer_id IS NOT NULL;
CREATE INDEX idx_bpmn_calls_parent ON bpmn_calls(parent_instance_id,status,created_at_ms,call_id);
CREATE INDEX idx_bpmn_calls_parent_scope ON bpmn_calls(parent_instance_id,parent_scope_id,status);
CREATE INDEX idx_bpmn_timers_race ON bpmn_timers(race_id);
CREATE UNIQUE INDEX uq_bpmn_timer_start ON bpmn_timers(definition_id,version,start_process_id,node_id) WHERE kind='start';
CREATE INDEX idx_bpmn_timers_due ON bpmn_timers(status,next_check_at_ms,due_at_ms,timer_id);
CREATE INDEX idx_bpmn_timers_instance ON bpmn_timers(instance_id,status);
CREATE UNIQUE INDEX uq_bpmn_timer_activation ON bpmn_timers(instance_id,token_id,node_id) WHERE kind IN ('catch','boundary');
CREATE INDEX idx_bpmn_messages_due ON bpmn_messages(status,next_check_at_ms,received_at_ms,sender_user_id,message_id);
CREATE INDEX idx_bpmn_messages_target ON bpmn_messages(org_id,definition_id,message_name,correlation_key,target_instance_id,status);
CREATE INDEX idx_bpmn_messages_source ON bpmn_messages(source_instance_id,source_scope_id,status,received_at_ms);
CREATE INDEX idx_bpmn_messages_sender ON bpmn_messages(org_id,sender_user_id,received_at_ms,message_id);
CREATE INDEX idx_bpmn_messages_prune ON bpmn_messages(status,payload_pruned_at_ms,updated_at_ms);
CREATE TRIGGER bpmn_call_identity_immutable BEFORE UPDATE ON bpmn_calls
 WHEN NEW.call_id IS NOT OLD.call_id OR NEW.parent_instance_id IS NOT OLD.parent_instance_id OR NEW.parent_scope_id IS NOT OLD.parent_scope_id OR NEW.parent_token_id IS NOT OLD.parent_token_id OR NEW.parent_arrival_edge_id IS NOT OLD.parent_arrival_edge_id OR NEW.call_node_id IS NOT OLD.call_node_id OR NEW.child_instance_id IS NOT OLD.child_instance_id OR NEW.definition_id IS NOT OLD.definition_id OR NEW.version IS NOT OLD.version OR NEW.called_definition_id IS NOT OLD.called_definition_id OR NEW.called_version IS NOT OLD.called_version OR NEW.called_process_id IS NOT OLD.called_process_id OR NEW.child_start_node_id IS NOT OLD.child_start_node_id OR NEW.model_sha256 IS NOT OLD.model_sha256 OR NEW.created_at_ms IS NOT OLD.created_at_ms
 BEGIN SELECT RAISE(ABORT,'process call identity is immutable'); END;
CREATE TRIGGER bpmn_instance_start_identity_immutable BEFORE UPDATE ON bpmn_instances
WHEN NEW.selected_process_id IS NOT OLD.selected_process_id OR NEW.start_node_id IS NOT OLD.start_node_id
BEGIN SELECT RAISE(ABORT,'process start identity is immutable'); END;
CREATE TRIGGER bpmn_timer_start_identity_immutable BEFORE UPDATE ON bpmn_timers
WHEN NEW.start_process_id IS NOT OLD.start_process_id
BEGIN SELECT RAISE(ABORT,'process timer start identity is immutable'); END;
CREATE TRIGGER bpmn_instance_timer_pair_insert BEFORE INSERT ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
           AND t.start_process_id=NEW.selected_process_id AND t.node_id=NEW.start_node_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;
CREATE TRIGGER bpmn_instance_timer_pair_update BEFORE UPDATE OF start_timer_id,start_occurrence,selected_process_id,start_node_id ON bpmn_instances
WHEN (NEW.start_timer_id IS NULL) != (NEW.start_occurrence IS NULL) OR
     (NEW.start_timer_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM bpmn_timers t WHERE t.timer_id=NEW.start_timer_id AND t.kind='start'
           AND t.definition_id=NEW.definition_id AND t.version=NEW.version AND t.org_id=NEW.org_id
           AND t.start_process_id=NEW.selected_process_id AND t.node_id=NEW.start_node_id
     ))
BEGIN SELECT RAISE(ABORT,'invalid process start timer identity'); END;
CREATE TRIGGER bpmn_message_envelope_immutable BEFORE UPDATE ON bpmn_messages
WHEN NEW.org_id IS NOT OLD.org_id OR NEW.sender_user_id IS NOT OLD.sender_user_id OR NEW.message_id IS NOT OLD.message_id OR NEW.request_hash IS NOT OLD.request_hash OR NEW.origin IS NOT OLD.origin OR NEW.target_kind IS NOT OLD.target_kind OR NEW.definition_id IS NOT OLD.definition_id OR NEW.target_process_id IS NOT OLD.target_process_id OR NEW.target_start_node_id IS NOT OLD.target_start_node_id OR NEW.target_instance_id IS NOT OLD.target_instance_id OR NEW.target_subscription_id IS NOT OLD.target_subscription_id OR NEW.message_name IS NOT OLD.message_name OR NEW.correlation_key IS NOT OLD.correlation_key OR NEW.payload_sha256 IS NOT OLD.payload_sha256 OR NEW.payload_bytes IS NOT OLD.payload_bytes OR NEW.ttl_seconds IS NOT OLD.ttl_seconds OR NEW.received_at_ms IS NOT OLD.received_at_ms OR NEW.expires_at_ms IS NOT OLD.expires_at_ms OR NEW.source_instance_id IS NOT OLD.source_instance_id OR NEW.source_scope_id IS NOT OLD.source_scope_id OR NEW.source_definition_id IS NOT OLD.source_definition_id OR NEW.source_version IS NOT OLD.source_version OR NEW.source_node_id IS NOT OLD.source_node_id OR NEW.source_activation_id IS NOT OLD.source_activation_id OR NEW.source_event_id IS NOT OLD.source_event_id OR (NEW.payload_json IS NOT OLD.payload_json AND NOT (OLD.payload_json IS NOT NULL AND NEW.payload_json IS NULL AND NEW.payload_pruned_at_ms IS NOT NULL AND NEW.status IN ('delivered','expired','cancelled','error')))
BEGIN SELECT RAISE(ABORT,'BPMN message envelope is immutable'); END;
CREATE TRIGGER bpmn_message_start_selection_insert BEFORE INSERT ON bpmn_messages
WHEN NEW.target_kind='start' AND (NEW.target_process_id IS NULL OR NEW.target_start_node_id IS NULL)
BEGIN SELECT RAISE(ABORT,'new Message Start requires exact selected body and Start'); END;
"#;

fn bpmn_selected_body_pins(conn: &Connection, version: i64, name: &str) -> Result<()> {
    use anyhow::{ensure, Context};
    use sha2::{Digest, Sha256};
    use std::collections::HashSet;
    use tentaflow_protocol::processes::{ProcessCallTarget, ProcessModel, ProcessNodeKind};

    let original_fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let result = (|| -> Result<()> {
        ensure!(conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0))? == 0,
            "selected-body migration requires foreign keys disabled outside its transaction");
        let tx = conn.unchecked_transaction()?;
        ensure!(foreign_key_check(&tx)?.is_empty(),
            "selected-body migration refuses an invalid existing foreign key");
        tx.execute_batch("CREATE TEMP TABLE bpmn_instance_pins_195(instance_id TEXT PRIMARY KEY,process_id TEXT NOT NULL,start_node_id TEXT NOT NULL);
            CREATE TEMP TABLE bpmn_timer_pins_195(timer_id TEXT PRIMARY KEY,process_id TEXT NOT NULL);
            CREATE TEMP TABLE bpmn_call_history_pins_195(call_id TEXT PRIMARY KEY,parent_arrival_edge_id TEXT NOT NULL,called_process_id TEXT NOT NULL,child_start_node_id TEXT NOT NULL);
            CREATE TEMP TABLE bpmn_message_pins_195(org_id TEXT NOT NULL,sender_user_id TEXT NOT NULL,message_id TEXT NOT NULL,process_id TEXT NOT NULL,start_node_id TEXT NOT NULL,PRIMARY KEY(org_id,sender_user_id,message_id));
            CREATE TEMP TABLE bpmn_instances_old_195 AS SELECT * FROM bpmn_instances;
            CREATE TEMP TABLE bpmn_calls_old_195 AS SELECT * FROM bpmn_calls;
            CREATE TEMP TABLE bpmn_timers_old_195 AS SELECT * FROM bpmn_timers;
            CREATE TEMP TABLE bpmn_messages_old_195 AS SELECT * FROM bpmn_messages;")?;

        let mut instances = tx.prepare("SELECT i.instance_id,i.definition_id,i.version,v.model_json,v.model_sha256,i.start_timer_id FROM bpmn_instances i JOIN bpmn_versions v ON v.definition_id=i.definition_id AND v.version=i.version ORDER BY i.instance_id")?;
        let rows = instances.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, u32>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, Option<String>>(5)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(instances);
        let old_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_instances", [], |row| row.get(0))?;
        ensure!(i64::try_from(rows.len())? == old_count,
            "selected-body migration refuses an instance without its immutable version");
        for (instance_id, _, _, model_json, model_sha256, timer_id) in rows {
            ensure!(hex::encode(Sha256::digest(model_json.as_bytes())) == model_sha256,
                "selected-body migration refuses a changed pinned process model");
            let model: ProcessModel = serde_json::from_str(&model_json)
                .context("selected-body migration cannot parse an immutable process model")?;
            ensure!(model.additional_processes.is_empty() && !model.process_id.is_empty(),
                "historical instance has no uniquely selected single body");
            let starts = model.nodes.iter().filter(|node| matches!(node.kind,
                ProcessNodeKind::Start | ProcessNodeKind::TimerStart { .. }
                    | ProcessNodeKind::MessageStart { .. })).collect::<Vec<_>>();
            ensure!(starts.len() == 1,
                "historical instance has no unique pinned Start event");
            let start = starts[0];
            match &start.kind {
                ProcessNodeKind::Start | ProcessNodeKind::MessageStart { .. } =>
                    ensure!(timer_id.is_none(), "historical Start has a mismatched timer identity"),
                ProcessNodeKind::TimerStart { .. } => ensure!(timer_id.is_some(),
                    "historical timer Start lacks its timer identity"),
                _ => unreachable!(),
            }
            tx.execute("INSERT INTO temp.bpmn_instance_pins_195(instance_id,process_id,start_node_id) VALUES(?1,?2,?3)", rusqlite::params![instance_id,model.process_id,start.id])?;
        }

        let mut timers = tx.prepare("SELECT t.timer_id,t.definition_id,t.version,t.node_id,v.model_json,v.model_sha256 FROM bpmn_timers t JOIN bpmn_versions v ON v.definition_id=t.definition_id AND v.version=t.version WHERE t.kind='start' ORDER BY t.timer_id")?;
        let rows = timers.query_map([], |row| Ok((row.get::<_, String>(0)?,row.get::<_, String>(1)?,row.get::<_, u32>(2)?,row.get::<_, String>(3)?,row.get::<_, String>(4)?,row.get::<_, String>(5)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(timers);
        let total: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_timers WHERE kind='start'", [], |row| row.get(0))?;
        ensure!(i64::try_from(rows.len())? == total,
            "historical start timer lacks its immutable version");
        for (timer_id, _, _, node_id, model_json, model_sha256) in rows {
            ensure!(hex::encode(Sha256::digest(model_json.as_bytes())) == model_sha256,
                "historical timer model hash differs from immutable bytes");
            let model: ProcessModel = serde_json::from_str(&model_json)?;
            ensure!(model.additional_processes.is_empty()
                && model.nodes.iter().filter(|node| node.id == node_id
                    && matches!(node.kind, ProcessNodeKind::TimerStart { .. })).count() == 1,
                "historical start timer has no unique pinned body and node");
            tx.execute("INSERT INTO temp.bpmn_timer_pins_195(timer_id,process_id) VALUES(?1,?2)", rusqlite::params![timer_id,model.process_id])?;
        }

        let mut calls = tx.prepare("SELECT c.call_id,c.parent_instance_id,c.parent_scope_id,c.parent_token_id,c.call_node_id,c.child_instance_id,c.definition_id,c.version,c.called_definition_id,c.called_version,c.model_sha256,p.arrival_edge_id,p.node_id,v.model_json,v.model_sha256 FROM bpmn_calls c JOIN bpmn_tokens p ON p.instance_id=c.parent_instance_id AND p.scope_id=c.parent_scope_id AND p.token_id=c.parent_token_id JOIN bpmn_instances i ON i.instance_id=c.parent_instance_id AND i.definition_id=c.definition_id AND i.version=c.version JOIN bpmn_versions v ON v.definition_id=i.definition_id AND v.version=i.version ORDER BY c.call_id")?;
        let rows = calls.query_map([], |row| Ok((row.get::<_, String>(0)?,row.get::<_, String>(1)?,row.get::<_, String>(2)?,row.get::<_, String>(3)?,row.get::<_, String>(4)?,row.get::<_, String>(5)?,row.get::<_, String>(6)?,row.get::<_, u32>(7)?,row.get::<_, String>(8)?,row.get::<_, u32>(9)?,row.get::<_, String>(10)?,row.get::<_, Option<String>>(11)?,row.get::<_, String>(12)?,row.get::<_, String>(13)?,row.get::<_, String>(14)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(calls);
        let total: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_calls", [], |row| row.get(0))?;
        ensure!(i64::try_from(rows.len())? == total,
            "historical Call lacks its factual parent token or pinned version");
        for (call_id,parent_id,parent_scope,_parent_token,node_id,child_id,parent_definition,parent_version,called_definition,called_version,called_hash,arrival,parent_token_node,model_json,model_sha256) in rows {
            ensure!(hex::encode(Sha256::digest(model_json.as_bytes())) == model_sha256,
                "historical Call parent model hash differs from immutable bytes");
            ensure!(parent_token_node == node_id,
                "historical Call parent token differs from its pinned node");
            let arrival = arrival.context("historical Call has no factual incoming edge")?;
            let model: ProcessModel = serde_json::from_str(&model_json)?;
            ensure!(model.additional_processes.is_empty(),
                "historical Call parent has no uniquely selected body");
            let mut path = Vec::new();
            let mut scope = parent_scope.clone();
            let mut seen = HashSet::new();
            while scope != parent_id {
                ensure!(seen.insert(scope.clone()) && path.len() < 3,
                    "historical Call scope ancestry is cyclic or too deep");
                let (parent,subprocess): (String,String) = tx.query_row("SELECT parent_scope_id,subprocess_node_id FROM bpmn_scopes WHERE instance_id=?1 AND scope_id=?2", rusqlite::params![parent_id,scope], |row| Ok((row.get(0)?,row.get(1)?)))?;
                path.push(subprocess);
                scope = parent;
            }
            path.reverse();
            let (nodes, flows, _) = crate::processes::model::scope_body(&model, &path)?;
            ensure!(flows.iter().filter(|flow| flow.id == arrival
                && flow.target_id == node_id).count() == 1,
                "historical Call arrival differs from its pinned incoming flow");
            let node = nodes.iter().find(|node| node.id == node_id)
                .context("historical Call node is outside its pinned scope")?;
            let ProcessNodeKind::CallActivity(call) = &node.kind else {
                anyhow::bail!("historical Call node is not a CallActivity")
            };
            let ProcessCallTarget::PublishedBody { definition_id, version, called_element } = &call.target else {
                anyhow::bail!("historical Call has no published target")
            };
            let (child_process,child_start): (String,String) = tx.query_row("SELECT process_id,start_node_id FROM temp.bpmn_instance_pins_195 WHERE instance_id=?1", [&child_id], |row| Ok((row.get(0)?,row.get(1)?)))
                .context("historical Call child lacks its factual Start")?;
            let (child_definition, child_version): (String, u32) = tx.query_row(
                "SELECT definition_id,version FROM bpmn_instances WHERE instance_id=?1",
                [&child_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).context("historical Call child instance is missing")?;
            ensure!(definition_id == &called_definition && *version == called_version
                && child_definition == called_definition && child_version == called_version
                && called_element.process_id == child_process,
                "historical Call child body differs from its immutable target");
            let pin: (String,u32,String,String) = tx.query_row("SELECT called_definition_id,called_version,called_element_json,model_sha256 FROM bpmn_call_pins WHERE definition_id=?1 AND version=?2 AND node_id=?3", rusqlite::params![parent_definition,parent_version,node_id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)))
                .context("historical Call has no immutable direct pin")?;
            let child_hash: String = tx.query_row("SELECT model_sha256 FROM bpmn_versions WHERE definition_id=?1 AND version=?2", rusqlite::params![called_definition,called_version], |row| row.get(0))?;
            ensure!(pin.0 == called_definition && pin.1 == called_version
                && serde_json::from_str::<tentaflow_protocol::processes::ProcessCallableReference>(&pin.2)? == *called_element
                && pin.3 == called_hash && called_hash == child_hash,
                "historical Call direct pin differs from its retained target");
            tx.execute("INSERT INTO temp.bpmn_call_history_pins_195(call_id,parent_arrival_edge_id,called_process_id,child_start_node_id) VALUES(?1,?2,?3,?4)", rusqlite::params![call_id,arrival,child_process,child_start])?;
        }

        let mut messages = tx.prepare("SELECT m.org_id,m.sender_user_id,m.message_id,m.definition_id,m.message_name,m.matched_version,m.matched_node_id,i.org_id,i.definition_id,i.version,p.process_id,p.start_node_id,v.model_json FROM bpmn_messages m JOIN bpmn_instances i ON i.instance_id=m.matched_instance_id JOIN temp.bpmn_instance_pins_195 p ON p.instance_id=i.instance_id JOIN bpmn_versions v ON v.definition_id=i.definition_id AND v.version=i.version WHERE m.target_kind='start' AND m.status='delivered' ORDER BY m.org_id,m.sender_user_id,m.message_id")?;
        let delivered = messages.query_map([], |row| Ok((row.get::<_, String>(0)?,row.get::<_, String>(1)?,row.get::<_, String>(2)?,row.get::<_, String>(3)?,row.get::<_, String>(4)?,row.get::<_, Option<u32>>(5)?,row.get::<_, Option<String>>(6)?,row.get::<_, String>(7)?,row.get::<_, String>(8)?,row.get::<_, u32>(9)?,row.get::<_, String>(10)?,row.get::<_, String>(11)?,row.get::<_, String>(12)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(messages);
        let delivered_count: i64 = tx.query_row("SELECT COUNT(*) FROM bpmn_messages WHERE target_kind='start' AND status='delivered'", [], |row| row.get(0))?;
        ensure!(i64::try_from(delivered.len())? == delivered_count,
            "historical delivered Message Start lacks its factual instance pin");
        for (org_id,sender_user_id,message_id,definition_id,message_name,matched_version,matched_node_id,instance_org,instance_definition,instance_version,process_id,start_node_id,model_json) in delivered {
            ensure!(org_id == instance_org && definition_id == instance_definition
                && matched_version == Some(instance_version)
                && matched_node_id.as_deref() == Some(start_node_id.as_str()),
                "historical delivered Message Start differs from its selected instance");
            let model: ProcessModel = serde_json::from_str(&model_json)?;
            let node = model.nodes.iter().find(|node| node.id == start_node_id)
                .context("historical delivered Message Start is absent from its pinned body")?;
            let ProcessNodeKind::MessageStart { message_ref, .. } = &node.kind else {
                anyhow::bail!("historical delivered Message Start has the wrong node kind")
            };
            ensure!(model.messages.iter().any(|decl| decl.message_id.as_str() == message_ref.as_str()
                && decl.name.as_str() == message_name.as_str()),
                "historical delivered Message Start has the wrong message declaration");
            tx.execute("INSERT INTO temp.bpmn_message_pins_195(org_id,sender_user_id,message_id,process_id,start_node_id) VALUES(?1,?2,?3,?4,?5)", rusqlite::params![org_id,sender_user_id,message_id,process_id,start_node_id])?;
        }

        tx.execute_batch(BPMN_SELECTED_BODY_PINS)?;
        for (table,old,columns) in [
            ("bpmn_instances","bpmn_instances_old_195","instance_id,definition_id,version,org_id,initiator_user_id,revision,status,variables_json,created_at_ms,updated_at_ms,start_timer_id,start_occurrence,terminal_error_json,error_event_id,error_scope_id"),
            ("bpmn_calls","bpmn_calls_old_195","call_id,parent_instance_id,parent_scope_id,parent_token_id,call_node_id,child_instance_id,definition_id,version,called_definition_id,called_version,model_sha256,revision,status,created_at_ms,updated_at_ms"),
            ("bpmn_timers","bpmn_timers_old_195","timer_id,org_id,definition_id,version,node_id,kind,instance_id,scope_id,token_id,rule_json,timezone,anchor_at_ms,due_at_ms,occurrence,revision,status,last_reason,next_check_at_ms,created_at_ms,updated_at_ms,race_id"),
            ("bpmn_messages","bpmn_messages_old_195","org_id,sender_user_id,message_id,request_hash,origin,target_kind,definition_id,target_instance_id,target_subscription_id,message_name,correlation_key,payload_json,payload_sha256,payload_bytes,ttl_seconds,received_at_ms,expires_at_ms,revision,status,last_reason,next_check_at_ms,updated_at_ms,payload_pruned_at_ms,resolved_instance_id,resolved_subscription_id,resolved_token_id,matched_instance_id,matched_version,matched_node_id,matched_subscription_id,delivered_at_ms,source_instance_id,source_scope_id,source_definition_id,source_version,source_node_id,source_activation_id,source_event_id"),
        ] {
            let current: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))?;
            let prior: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM temp.{old}"), [], |row| row.get(0))?;
            ensure!(current == prior, "selected-body migration changed historical {table} row count");
            for (left,right) in [(table,old),(old,table)] {
                let changed: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM (SELECT {columns} FROM {left} EXCEPT SELECT {columns} FROM {right})"), [], |row| row.get(0))?;
                ensure!(changed == 0, "selected-body migration changed historical {table} column bytes");
            }
        }
        let violations = foreign_key_check(&tx)?;
        ensure!(violations.is_empty(),
            "selected-body migration foreign key violations: {}", violations.join("; "));
        let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        ensure!(integrity == "ok", "selected-body migration integrity: {integrity}");
        tx.execute("INSERT INTO _migrations(version,name) VALUES(?1,?2)", rusqlite::params![version,name])?;
        tx.execute_batch("DROP TABLE temp.bpmn_instance_pins_195; DROP TABLE temp.bpmn_timer_pins_195;
            DROP TABLE temp.bpmn_call_history_pins_195; DROP TABLE temp.bpmn_instances_old_195;
            DROP TABLE temp.bpmn_message_pins_195;
            DROP TABLE temp.bpmn_calls_old_195; DROP TABLE temp.bpmn_timers_old_195;
            DROP TABLE temp.bpmn_messages_old_195;")?;
        tx.commit()?;
        Ok(())
    })();
    let restore = if original_fk == 0 { "PRAGMA foreign_keys=OFF;" }
        else { "PRAGMA foreign_keys=ON;" };
    let restored = conn.execute_batch(restore).and_then(|()|
        conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_,i64>(0)));
    match (result, restored) {
        (Ok(()), Ok(mode)) if mode == original_fk => Ok(()),
        (Ok(()), Ok(_)) => anyhow::bail!("selected-body migration did not restore foreign key mode"),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(error), Ok(mode)) if mode == original_fk => Err(error),
        (Err(error), Ok(_)) => Err(error.context("selected-body migration did not restore foreign key mode")),
        (Err(error), Err(restore)) => Err(error.context(format!("selected-body migration could not restore foreign key mode: {restore}"))),
    }
}

const BPMN_SERVICE_INVOCATIONS: &str = r#"
CREATE UNIQUE INDEX uq_bpmn_incidents_invocation_link ON bpmn_incidents(instance_id,scope_id,job_id,incident_id);
CREATE TABLE bpmn_service_invocations (
    invocation_id TEXT PRIMARY KEY,
    job_id TEXT NOT NULL UNIQUE,
    instance_id TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    token_id TEXT NOT NULL,
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    selected_process_id TEXT NOT NULL,
    whole_document_sha256 TEXT NOT NULL,
    flow_id TEXT NOT NULL,
    pinned_flow_digest TEXT NOT NULL,
    input_sha256 TEXT NOT NULL,
    stable_request_id TEXT UNIQUE,
    phase TEXT NOT NULL,
    dispatch_evidence TEXT NOT NULL,
    phase_revision INTEGER NOT NULL DEFAULT 1,
    acceptance_revision INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    dispatch_attempt INTEGER,
    dispatch_fence INTEGER,
    dispatch_worker_id TEXT,
    dispatch_committed_at_ms INTEGER,
    observed_result_json TEXT,
    observed_result_origin TEXT,
    observed_result_sha256 TEXT,
    reserved_result_event_id TEXT UNIQUE,
    observed_at_ms INTEGER,
    acceptance_owner_id TEXT,
    acceptance_lease_until_ms INTEGER,
    uncertainty_incident_id TEXT UNIQUE,
    blocked_incident_id TEXT UNIQUE,
    blocked_reason TEXT,
    CHECK (phase IN ('prepared','may_have_executed','uncertain','observed',
                    'observed_blocked','accepted','proved_no_effect')),
    CHECK (dispatch_evidence IN ('no_boundary','committed_boundary','boundary_unknown')),
    CHECK (stable_request_id IS NULL OR stable_request_id=invocation_id),
    CHECK (typeof(version)='integer' AND version>0 AND
           typeof(phase_revision)='integer' AND phase_revision>0 AND
           typeof(acceptance_revision)='integer' AND acceptance_revision>=0),
    CHECK (length(whole_document_sha256)=64 AND
           whole_document_sha256 NOT GLOB '*[^0-9a-f]*' AND
           length(pinned_flow_digest)=64 AND
           pinned_flow_digest NOT GLOB '*[^0-9a-f]*' AND
           length(input_sha256)=64 AND input_sha256 NOT GLOB '*[^0-9a-f]*'),
    CHECK ((dispatch_evidence='no_boundary' AND
            phase IN ('prepared','proved_no_effect') AND
            stable_request_id IS NOT NULL AND
            dispatch_attempt IS NULL AND dispatch_fence IS NULL AND
            dispatch_worker_id IS NULL AND dispatch_committed_at_ms IS NULL) OR
           (dispatch_evidence='committed_boundary' AND
            phase IN ('may_have_executed','uncertain','observed',
                      'observed_blocked','accepted') AND
            stable_request_id IS NOT NULL AND
            dispatch_attempt IS NOT NULL AND dispatch_attempt>0 AND
            dispatch_fence IS NOT NULL AND dispatch_fence>=0 AND
            dispatch_worker_id IS NOT NULL AND
            dispatch_committed_at_ms IS NOT NULL) OR
           (dispatch_evidence='boundary_unknown' AND
            phase IN ('uncertain','accepted') AND
            stable_request_id IS NULL AND
            dispatch_attempt IS NULL AND dispatch_fence IS NULL AND
            dispatch_worker_id IS NULL AND dispatch_committed_at_ms IS NULL)),
    CHECK ((phase IN ('prepared','may_have_executed','uncertain','proved_no_effect') AND
            observed_result_json IS NULL AND observed_result_origin IS NULL AND
            observed_result_sha256 IS NULL AND reserved_result_event_id IS NULL AND
            observed_at_ms IS NULL) OR
           (phase IN ('observed','observed_blocked','accepted') AND
            observed_result_json IS NOT NULL AND json_valid(observed_result_json) AND
            observed_result_origin IS NOT NULL AND
            observed_result_sha256 IS NOT NULL AND
            length(observed_result_sha256)=64 AND
            observed_result_sha256 NOT GLOB '*[^0-9a-f]*' AND
            reserved_result_event_id IS NOT NULL AND observed_at_ms IS NOT NULL)),
    CHECK ((acceptance_owner_id IS NULL AND acceptance_lease_until_ms IS NULL) OR
           (phase='observed' AND dispatch_evidence='committed_boundary' AND
            acceptance_owner_id IS NOT NULL AND acceptance_lease_until_ms IS NOT NULL)),
    CHECK ((phase='uncertain' AND uncertainty_incident_id IS NOT NULL) OR
           (phase IN ('prepared','may_have_executed','proved_no_effect') AND
            uncertainty_incident_id IS NULL) OR
           phase IN ('observed','observed_blocked','accepted')),
    CHECK ((phase='observed_blocked' AND blocked_incident_id IS NOT NULL AND
            blocked_reason IN ('activation_closed','execution_authority_revoked')) OR
           (phase<>'observed_blocked' AND blocked_incident_id IS NULL AND
            blocked_reason IS NULL)),
    CHECK (dispatch_evidence<>'boundary_unknown' OR phase<>'accepted' OR
           reserved_result_event_id IS NOT NULL),
    FOREIGN KEY (instance_id,scope_id,job_id)
        REFERENCES bpmn_jobs(instance_id,scope_id,job_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (instance_id,scope_id,token_id)
        REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (definition_id,version)
        REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT,
    FOREIGN KEY (instance_id,scope_id,job_id,uncertainty_incident_id)
        REFERENCES bpmn_incidents(instance_id,scope_id,job_id,incident_id)
        DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (instance_id,scope_id,job_id,blocked_incident_id)
        REFERENCES bpmn_incidents(instance_id,scope_id,job_id,incident_id)
        DEFERRABLE INITIALLY DEFERRED
);
CREATE TRIGGER bpmn_service_invocations_immutable
BEFORE UPDATE ON bpmn_service_invocations
FOR EACH ROW BEGIN
    SELECT RAISE(ABORT,'invocation identity changed') WHERE
        NEW.invocation_id IS NOT OLD.invocation_id OR
        NEW.job_id IS NOT OLD.job_id OR NEW.instance_id IS NOT OLD.instance_id OR
        NEW.scope_id IS NOT OLD.scope_id OR NEW.node_id IS NOT OLD.node_id OR
        NEW.token_id IS NOT OLD.token_id OR NEW.definition_id IS NOT OLD.definition_id OR
        NEW.version IS NOT OLD.version OR
        NEW.selected_process_id IS NOT OLD.selected_process_id OR
        NEW.whole_document_sha256 IS NOT OLD.whole_document_sha256 OR
        NEW.flow_id IS NOT OLD.flow_id OR
        NEW.pinned_flow_digest IS NOT OLD.pinned_flow_digest OR
        NEW.input_sha256 IS NOT OLD.input_sha256 OR
        NEW.stable_request_id IS NOT OLD.stable_request_id OR
        NEW.created_at_ms IS NOT OLD.created_at_ms;
    SELECT RAISE(ABORT,'dispatch evidence changed') WHERE
        NOT ((OLD.phase='prepared' AND OLD.dispatch_evidence='no_boundary' AND
              NEW.phase='may_have_executed' AND
              NEW.dispatch_evidence='committed_boundary') OR
             NEW.dispatch_evidence IS OLD.dispatch_evidence);
    SELECT RAISE(ABORT,'dispatch tuple changed') WHERE
        OLD.dispatch_evidence='committed_boundary' AND
        (NEW.dispatch_attempt IS NOT OLD.dispatch_attempt OR
         NEW.dispatch_fence IS NOT OLD.dispatch_fence OR
         NEW.dispatch_worker_id IS NOT OLD.dispatch_worker_id OR
         NEW.dispatch_committed_at_ms IS NOT OLD.dispatch_committed_at_ms);
    SELECT RAISE(ABORT,'observed result changed') WHERE
        OLD.observed_result_json IS NOT NULL AND
        (NEW.observed_result_json IS NOT OLD.observed_result_json OR
         NEW.observed_result_origin IS NOT OLD.observed_result_origin OR
         NEW.observed_result_sha256 IS NOT OLD.observed_result_sha256 OR
         NEW.reserved_result_event_id IS NOT OLD.reserved_result_event_id OR
         NEW.observed_at_ms IS NOT OLD.observed_at_ms);
    SELECT RAISE(ABORT,'incident link changed') WHERE
        (OLD.uncertainty_incident_id IS NOT NULL AND
         NEW.uncertainty_incident_id IS NOT OLD.uncertainty_incident_id) OR
        (OLD.blocked_incident_id IS NOT NULL AND
         NEW.blocked_incident_id IS NOT OLD.blocked_incident_id);
    SELECT RAISE(ABORT,'invalid phase transition') WHERE
        NOT ((OLD.phase='prepared' AND NEW.phase IN ('may_have_executed','proved_no_effect')) OR
             (OLD.phase='may_have_executed' AND NEW.phase IN ('uncertain','observed')) OR
             (OLD.phase='uncertain' AND OLD.dispatch_evidence='committed_boundary' AND
              NEW.phase='observed') OR
             (OLD.phase='observed' AND NEW.phase IN ('observed','accepted','observed_blocked')));
    SELECT RAISE(ABORT,'invalid phase revision') WHERE
        NEW.phase_revision<>OLD.phase_revision+1 OR
        NEW.updated_at_ms<OLD.updated_at_ms OR
        (NEW.acceptance_owner_id IS OLD.acceptance_owner_id AND
         NEW.acceptance_lease_until_ms IS OLD.acceptance_lease_until_ms AND
         NEW.acceptance_revision<>OLD.acceptance_revision) OR
        ((NEW.acceptance_owner_id IS NOT OLD.acceptance_owner_id OR
          NEW.acceptance_lease_until_ms IS NOT OLD.acceptance_lease_until_ms) AND
         NEW.acceptance_revision<>OLD.acceptance_revision+1);
END;
"#;

struct HistoricalIncident<'a> {
    instance_id: &'a str,
    scope_id: &'a str,
    node_id: &'a str,
    job_id: Option<&'a str>,
    code: &'a str,
    message: &'a str,
    event_kind: &'a str,
    resolved: bool,
    at_ms: i64,
    extra: serde_json::Value,
}

/// Records an incident and its history event for a job converted by the Service
/// invocation migration. An open incident also moves the instance (and a child
/// scope) to `incident`, exactly like runtime recovery does.
fn historical_incident(conn: &Connection, incident: &HistoricalIncident<'_>) -> Result<String> {
    use rusqlite::params;
    use uuid::Uuid;

    let id = Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO bpmn_incidents(incident_id,instance_id,scope_id,node_id,job_id,code,message,at_ms,resolved_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![id, incident.instance_id, incident.scope_id, incident.node_id,
            incident.job_id, incident.code, incident.message, incident.at_ms,
            incident.resolved.then_some(incident.at_ms)])?;
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM bpmn_events WHERE instance_id=?1",
        [incident.instance_id], |row| row.get(0))?;
    let mut data = serde_json::json!({
        "incident_id": id, "job_id": incident.job_id,
        "code": incident.code, "message": incident.message,
    });
    if let (Some(data), Some(extra)) = (data.as_object_mut(), incident.extra.as_object()) {
        data.extend(extra.clone());
    }
    conn.execute(
        "INSERT INTO bpmn_events(event_id,instance_id,scope_id,seq,at_ms,kind,node_id,actor_user_id,data_json) VALUES(?1,?2,?3,?4,?5,?6,?7,NULL,?8)",
        params![Uuid::new_v4().to_string(), incident.instance_id, incident.scope_id,
            seq, incident.at_ms, incident.event_kind, incident.node_id, data.to_string()])?;
    if !incident.resolved {
        conn.execute(
            "UPDATE bpmn_instances SET status='incident',revision=revision+1,updated_at_ms=?1 WHERE instance_id=?2 AND status NOT IN ('completed','cancelled','error','incident')",
            params![incident.at_ms, incident.instance_id])?;
        conn.execute(
            "UPDATE bpmn_scopes SET status='incident',revision=revision+1,updated_at_ms=?1 WHERE instance_id=?2 AND scope_id=?3 AND parent_scope_id IS NOT NULL AND status NOT IN ('completed','cancelled','error','incident')",
            params![incident.at_ms, incident.instance_id, incident.scope_id])?;
    }
    Ok(id)
}

/// A job carries at most one open incident. The upgrade's own incident states the
/// full uncertainty of the job, so an incident the previous binary left open for it
/// (for example `SERVICE_FAILED`) is resolved with a recorded fact instead of
/// standing beside it.
fn supersede_open_job_incidents(
    conn: &Connection, instance_id: &str, job_id: &str, at_ms: i64,
) -> Result<()> {
    use rusqlite::params;
    use uuid::Uuid;

    let open = conn.prepare(
        "SELECT incident_id,scope_id,node_id,code FROM bpmn_incidents
         WHERE instance_id=?1 AND job_id=?2 AND resolved_at_ms IS NULL ORDER BY incident_id")?
        .query_map(params![instance_id, job_id], |row| Ok((row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?, row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (incident_id, scope_id, node_id, code) in open {
        conn.execute("UPDATE bpmn_incidents SET resolved_at_ms=?1 WHERE incident_id=?2",
            params![at_ms, incident_id])?;
        let seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq),0)+1 FROM bpmn_events WHERE instance_id=?1",
            [instance_id], |row| row.get(0))?;
        conn.execute(
            "INSERT INTO bpmn_events(event_id,instance_id,scope_id,seq,at_ms,kind,node_id,actor_user_id,data_json) VALUES(?1,?2,?3,?4,?5,'incident_resolved',?6,NULL,?7)",
            params![Uuid::new_v4().to_string(), instance_id,
                scope_id.as_deref().unwrap_or(instance_id), seq, at_ms, node_id,
                serde_json::json!({"incident_id":incident_id,"job_id":job_id,"code":code,
                    "reason":"superseded_by_upgrade"}).to_string()])?;
    }
    Ok(())
}

/// The previous binary could keep a live instance's repeated activities above the
/// retained-byte limit that the Service invocation reservations now enforce. The
/// runtime answers that overrun by latching the group (open `REPETITION_LIMIT`
/// incident, `repetition_group_blocked` fact, `terminal_capacity`) and cancelling
/// the whole instance, so the migration does the same: after the latch the
/// instance is closed by the capacity path of `cancel_instance_on` and no later
/// transition meets a latched group on a live instance. When no open group is
/// left to latch (its activity already completed) there is nothing the runtime
/// would have latched, so the overrun is only recorded as an open incident.
fn resolve_historical_repetition_capacity(
    conn: &Connection, instance_id: &str, at_ms: i64,
) -> Result<()> {
    use anyhow::Context;
    use rusqlite::{params, OptionalExtension};
    use uuid::Uuid;

    // An earlier capacity cancel in this migration may have closed this instance
    // already (a call child of a cancelled parent), and a closed instance must
    // not receive a new incident.
    let status: String = conn.query_row(
        "SELECT status FROM bpmn_instances WHERE instance_id=?1",
        [instance_id], |row| row.get(0))?;
    if matches!(status.as_str(), "completed" | "cancelled" | "error") {
        return Ok(());
    }
    let open_group: Option<(String, String, String, i64)> = conn.query_row(
        "SELECT group_id,scope_id,node_id,completed_count FROM bpmn_repetition_groups
         WHERE instance_id=?1 AND status='open' AND terminal_capacity=0
         ORDER BY retained_bytes DESC,group_id LIMIT 1",
        [instance_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .optional()?;
    let Some((group_id, scope_id, node_id, completed)) = open_group else {
        let (scope_id, node_id): (String, String) = conn.query_row(
            "SELECT scope_id,node_id FROM bpmn_repetition_groups
             WHERE instance_id=?1 AND terminal_capacity=0
             ORDER BY retained_bytes DESC,group_id LIMIT 1",
            [instance_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .context("historical repetition capacity is exceeded without any group to report")?;
        historical_incident(conn, &HistoricalIncident {
            instance_id, scope_id: &scope_id, node_id: &node_id, job_id: None,
            code: "REPETITION_LIMIT", message: "repetition_bytes", event_kind: "incident",
            resolved: false, at_ms, extra: serde_json::json!({}),
        })?;
        return Ok(());
    };
    let last_source: Option<String> = conn.query_row(
        "SELECT accepted_source_event_id FROM bpmn_repetition_occurrences
         WHERE instance_id=?1 AND group_id=?2 AND accepted_source_event_id IS NOT NULL
         ORDER BY ordinal DESC LIMIT 1",
        params![instance_id, group_id], |row| row.get(0)).ok();
    let incident_id = historical_incident(conn, &HistoricalIncident {
        instance_id, scope_id: &scope_id, node_id: &node_id, job_id: None,
        code: "REPETITION_LIMIT", message: "repetition_bytes", event_kind: "incident",
        resolved: false, at_ms, extra: serde_json::json!({}),
    })?;
    let event_id = Uuid::new_v4().to_string();
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM bpmn_events WHERE instance_id=?1",
        [instance_id], |row| row.get(0))?;
    conn.execute(
        "INSERT INTO bpmn_events(event_id,instance_id,scope_id,seq,at_ms,kind,node_id,actor_user_id,data_json) VALUES(?1,?2,?3,?4,?5,'repetition_group_blocked',?6,NULL,?7)",
        params![event_id, instance_id, scope_id, seq, at_ms, node_id,
            serde_json::json!({
                "group_id":group_id,
                "last_completed_ordinal":completed.checked_sub(1).filter(|ordinal| *ordinal >= 0),
                "last_source_event_id":last_source,
                "incident_id":incident_id,
                "phase":"capacity","code":"REPETITION_LIMIT","reason":"repetition_bytes",
            }).to_string()])?;
    let changed = conn.execute(
        "UPDATE bpmn_repetition_groups SET status='incident',terminal_capacity=1,terminal_incident_id=?1,terminal_event_id=?2,revision=revision+1,updated_at_ms=?3 WHERE instance_id=?4 AND group_id=?5",
        params![incident_id, event_id, at_ms, instance_id, group_id])?;
    anyhow::ensure!(changed == 1, "historical repetition capacity latch lost its group");
    let (org_id, user_id, revision): (String, String, i64) = conn.query_row(
        "SELECT org_id,initiator_user_id,revision FROM bpmn_instances WHERE instance_id=?1",
        [instance_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    // Migration 198 runs before the activity I/O witness table exists.
    crate::processes::repository::cancel_instance_on(
        conn, &crate::processes::repository::ProcessActor { org_id, user_id },
        instance_id, u64::try_from(revision)?, at_ms, None,
        Some(crate::processes::repository::CapacityCause {
            instance_id, event_id: &event_id }),
        false)?;
    Ok(())
}

fn bpmn_service_invocations(conn: &Connection) -> Result<()> {
    use anyhow::{bail, ensure, Context};
    use rusqlite::{params, OptionalExtension};
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use tentaflow_protocol::processes::{ProcessModel, ProcessNodeKind};
    use uuid::Uuid;

    ensure!(foreign_key_check(conn)?.is_empty(),
        "service invocation migration refuses invalid historical foreign keys");
    conn.execute_batch(BPMN_SERVICE_INVOCATIONS)?;
    let old_groups = conn.prepare(
        "SELECT DISTINCT g.instance_id,g.group_id,g.retained_bytes
         FROM bpmn_repetition_groups g
         JOIN bpmn_repetition_occurrences o ON o.group_id=g.group_id
             AND o.instance_id=g.instance_id AND o.scope_id=g.scope_id
         JOIN bpmn_jobs j ON j.job_id=o.job_id
             AND j.instance_id=o.instance_id AND j.scope_id=o.scope_id")?
        .query_map([], |row| Ok((row.get::<_, String>(0)?,
            row.get::<_, String>(1)?, row.get::<_, i64>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (instance_id, group_id, retained) in old_groups {
        let physical = crate::processes::repository::measured_repetition_retained_bytes_before_witnesses_on(
            conn, &instance_id, &group_id)?;
        ensure!(u64::try_from(retained)? == physical,
            "service invocation migration refuses an inaccurate historical repetition counter");
    }
    let mut statement = conn.prepare(
        "SELECT j.job_id,j.instance_id,j.scope_id,j.node_id,j.token_id,j.input_json, \
                j.status,j.attempt,j.fence,j.worker_id,j.result_json,j.result_origin, \
                j.created_at_ms,j.updated_at_ms,i.definition_id,i.version, \
                i.selected_process_id,v.model_json,v.model_sha256,v.service_snapshots_json \
         FROM bpmn_jobs j JOIN bpmn_instances i ON i.instance_id=j.instance_id \
         JOIN bpmn_versions v ON v.definition_id=i.definition_id AND v.version=i.version \
         ORDER BY j.job_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
            row.get::<_, String>(2)?, row.get::<_, String>(3)?,
            row.get::<_, String>(4)?, row.get::<_, String>(5)?,
            row.get::<_, String>(6)?, row.get::<_, u32>(7)?,
            row.get::<_, i64>(8)?, row.get::<_, Option<String>>(9)?,
            row.get::<_, Option<String>>(10)?, row.get::<_, Option<String>>(11)?,
            row.get::<_, i64>(12)?, row.get::<_, i64>(13)?,
            row.get::<_, String>(14)?, row.get::<_, u32>(15)?,
            row.get::<_, String>(16)?, row.get::<_, String>(17)?,
            row.get::<_, String>(18)?, row.get::<_, String>(19)?))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM bpmn_jobs", [], |row| row.get(0))?;
    ensure!(i64::try_from(rows.len())? == count,
        "service invocation migration refuses a job without its immutable version");
    let cutover_at_ms = i64::try_from(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis())?;

    let mut touched_jobs = Vec::<String>::new();
    for (job_id, instance_id, scope_id, node_id, token_id, input_json, status,
        attempt, fence, worker_id, result_json, result_origin, created_at_ms,
        updated_at_ms, definition_id, version, selected_process_id, model_json,
        model_sha256, snapshots_json) in rows {
        let fence = u64::try_from(fence)
            .context("service invocation migration refuses a negative historical fence")?;
        ensure!(hex::encode(Sha256::digest(model_json.as_bytes())) == model_sha256,
            "service invocation migration refuses a changed pinned model");
        let model: ProcessModel = serde_json::from_str(&model_json)
            .context("service invocation migration cannot parse pinned model")?;
        let mut path = Vec::new();
        let mut scope = scope_id.clone();
        let mut seen = std::collections::HashSet::new();
        while scope != instance_id {
            ensure!(seen.insert(scope.clone()) && path.len() < 3,
                "service invocation migration refuses cyclic scope ancestry");
            let (parent, node): (String, String) = conn.query_row(
                "SELECT parent_scope_id,subprocess_node_id FROM bpmn_scopes WHERE instance_id=?1 AND scope_id=?2",
                params![instance_id, scope], |row| Ok((row.get(0)?, row.get(1)?)))?;
            path.push(node);
            scope = parent;
        }
        path.reverse();
        let body = crate::processes::model::selected_body(&model, &selected_process_id, &path)?;
        let nodes = body.nodes.iter().filter(|node| node.id == node_id).collect::<Vec<_>>();
        ensure!(nodes.len() == 1,
            "service invocation migration has no unique pinned scoped Service node");
        let ProcessNodeKind::ServiceTask { flow_id, .. } = &nodes[0].kind else {
            bail!("service invocation migration job node is not a Service task")
        };
        let snapshots: Vec<crate::processes::repository::PinnedServiceSnapshot> =
            serde_json::from_str(&snapshots_json)?;
        let pins = snapshots.iter().filter(|snapshot|
            snapshot.info.node_id == node_id && snapshot.info.flow_id == *flow_id)
            .collect::<Vec<_>>();
        ensure!(pins.len() == 1
            && hex::encode(Sha256::digest(pins[0].graph_json.as_bytes()))
                == pins[0].info.graph_sha256,
            "service invocation migration has no unique immutable flow pin");

        let accepted = if result_json.is_some() && result_origin.is_some() {
            let mut accepted = conn.prepare(
                "SELECT e.event_id,e.at_ms,e.data_json FROM bpmn_repetition_occurrences o \
                 JOIN bpmn_events e ON e.instance_id=o.instance_id \
                   AND e.event_id=o.accepted_source_event_id \
                 WHERE o.job_id=?1 AND o.instance_id=?2 AND o.scope_id=?3 \
                   AND o.token_id=?4 AND o.status='completed' \
                   AND e.scope_id=o.scope_id AND e.node_id=?5 AND e.kind='service_result'")?;
            let matches = accepted.query_map(
                params![job_id,instance_id,scope_id,token_id,node_id],
                |row| Ok((row.get::<_, String>(0)?,row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ensure!(matches.len() <= 1,
                "service invocation migration refuses ambiguous accepted results");
            if let Some((event_id, at_ms, data_json)) = matches.into_iter().next() {
                let mut event: Value = serde_json::from_str(&data_json)?;
                let origin = event.as_object_mut()
                    .and_then(|data| data.remove("result_origin"))
                    .context("historical Service result has no origin")?;
                let stored: Value = serde_json::from_str(
                    result_json.as_deref().context("accepted result disappeared")?)?;
                ensure!(event == stored && origin.as_str() == result_origin.as_deref(),
                    "historical accepted Service result differs from its factual event");
                Some((event_id, at_ms))
            } else { None }
        } else { None };
        let live: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bpmn_tokens t JOIN bpmn_instances i \
             ON i.instance_id=t.instance_id WHERE t.instance_id=?1 AND t.scope_id=?2 \
             AND t.token_id=?3 AND t.node_id=?4 AND t.status='waiting' \
             AND i.status NOT IN ('completed','cancelled','error'))",
            params![instance_id,scope_id,token_id,node_id], |row| row.get(0))?;
        // No job state the previous binary could write refuses the upgrade: each one
        // is converted to an explicit, operator-visible state. Only corruption or
        // tampering refuses (and rolls the whole migration back): a failing foreign
        // key or integrity check, an inaccurate repetition counter, a pinned model
        // whose hash or shape no longer parses, a job without its version, cyclic
        // scope ancestry, a missing or non-Service pinned node or flow pin, a
        // negative fence, and ambiguous or contradictory accepted-result events.
        let mut status = status;
        let mut fence = fence;
        let mut worker_id = worker_id;
        let mut interrupted = false;
        if status == "running" {
            // The previous process owned this lease and is gone, so the lease is
            // stale by construction. Reproduce the job state of its own boot-time
            // recovery (job `error`, fresh fence) and let the common attempted-job
            // path below record the single EXTERNAL_OUTCOME_UNCERTAIN incident that
            // `fail_job` records for an interrupted dispatch.
            interrupted = true;
            fence += 1;
            worker_id = None;
            if live {
                conn.execute("UPDATE bpmn_jobs SET status='error',fence=?1,worker_id=NULL,lease_until_ms=NULL,updated_at_ms=?2 WHERE job_id=?3",
                    params![i64::try_from(fence)?,cutover_at_ms,job_id])?;
                status = "error".into();
            } else {
                conn.execute("UPDATE bpmn_jobs SET status='cancelled',fence=?1,worker_id=NULL,lease_until_ms=NULL,updated_at_ms=?2 WHERE job_id=?3",
                    params![i64::try_from(fence)?,cutover_at_ms,job_id])?;
                status = "cancelled".into();
            }
            touched_jobs.push(job_id.clone());
        }
        let attempted = attempt > 0 || fence > 0 || worker_id.is_some() || result_json.is_some();
        // No current writer re-queues an attempted job, so a queued job with earlier
        // attempts is only trusted to be re-dispatchable when a `job_retried` fact
        // names it as the NEW job. A resolved incident proves only that some earlier
        // attempt was handled, and an `old_job_id` match means the job was replaced
        // by a retry, so neither makes it dispatchable; it is treated like any
        // attempted job. A claim recorded after the retry means the new job was
        // already dispatched once more, so the retry no longer proves it unsent.
        let retry_evidence = attempted && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bpmn_events r WHERE r.instance_id=?1 AND r.kind='job_retried' AND json_extract(r.data_json,'$.new_job_id')=?2
                AND NOT EXISTS(SELECT 1 FROM bpmn_events c WHERE c.instance_id=r.instance_id AND c.kind='service_claimed'
                    AND json_extract(c.data_json,'$.job_id')=?2 AND c.seq>r.seq))",
            params![instance_id,job_id], |row| row.get::<_, bool>(0))?;
        let unclaimed = !attempted && result_origin.is_none();
        let (phase, evidence, quarantine_code) = if accepted.is_some() {
            ("accepted", "boundary_unknown", None)
        } else if status == "queued" && live && (!attempted || retry_evidence) {
            // Never dispatched, or re-queued by an explicit operator retry (proved
            // by its own history); either way the next claim is an intended dispatch.
            ("prepared", "no_boundary", None)
        } else if unclaimed && (status == "error" || !live) {
            if status == "queued" {
                conn.execute("UPDATE bpmn_jobs SET status='cancelled',updated_at_ms=?1 WHERE job_id=?2",
                    params![cutover_at_ms,job_id])?;
                touched_jobs.push(job_id.clone());
            }
            ("proved_no_effect", "no_boundary", None)
        } else if attempted && status != "completed" {
            if status == "queued" {
                // A live activation keeps a terminal `error` job (like an interrupted
                // dispatch); a closed one has nothing left to wait for.
                conn.execute("UPDATE bpmn_jobs SET status=?1,updated_at_ms=?2 WHERE job_id=?3",
                    params![if live { "error" } else { "cancelled" },cutover_at_ms,job_id])?;
                touched_jobs.push(job_id.clone());
            }
            ("uncertain", "boundary_unknown", Some(("EXTERNAL_OUTCOME_UNCERTAIN",
                "The external effect may have occurred; direct retry is unavailable")))
        } else {
            // A completed job without an accepted source event, or a state no
            // previous code path writes. Its outcome cannot be proved, so it is
            // quarantined; a still-waiting activation becomes an open incident.
            if live && status != "error" {
                conn.execute("UPDATE bpmn_jobs SET status='error',updated_at_ms=?1 WHERE job_id=?2",
                    params![cutover_at_ms,job_id])?;
                touched_jobs.push(job_id.clone());
            }
            ("uncertain", "boundary_unknown", Some(("SERVICE_HISTORY_UNPROVEN",
                "The historical Service outcome could not be proved during upgrade; inspect the external system before cancelling")))
        };
        let invocation_id = Uuid::new_v4().to_string();
        let stable_request_id = (evidence == "no_boundary").then(|| invocation_id.clone());
        let incident_id = if let Some((code, message)) = quarantine_code {
            supersede_open_job_incidents(conn, &instance_id, &job_id, cutover_at_ms)?;
            let id = historical_incident(conn, &HistoricalIncident {
                instance_id: &instance_id, scope_id: &scope_id, node_id: &node_id,
                job_id: Some(&job_id), code, message, event_kind: "incident",
                resolved: !live, at_ms: cutover_at_ms,
                extra: if interrupted {
                    serde_json::json!({"invocation_id":invocation_id,"reason":"INTERRUPTED"})
                } else {
                    serde_json::json!({"invocation_id":invocation_id})
                },
            })?;
            touched_jobs.push(job_id.clone());
            Some(id)
        } else { None };
        let observed_hash = result_json.as_ref()
            .filter(|_| accepted.is_some())
            .map(|result| hex::encode(Sha256::digest(result.as_bytes())));
        conn.execute(
            "INSERT INTO bpmn_service_invocations(invocation_id,job_id,instance_id,scope_id,node_id,token_id,definition_id,version,selected_process_id,whole_document_sha256,flow_id,pinned_flow_digest,input_sha256,stable_request_id,phase,dispatch_evidence,phase_revision,acceptance_revision,created_at_ms,updated_at_ms,observed_result_json,observed_result_origin,observed_result_sha256,reserved_result_event_id,observed_at_ms,uncertainty_incident_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,1,0,?17,?18,?19,?20,?21,?22,?23,?24)",
            params![invocation_id,job_id,instance_id,scope_id,node_id,token_id,
                definition_id,version,selected_process_id,model_sha256,flow_id,
                pins[0].info.graph_sha256,
                hex::encode(Sha256::digest(input_json.as_bytes())),stable_request_id,
                phase,evidence,created_at_ms,
                if phase == "uncertain" { cutover_at_ms } else { updated_at_ms },
                result_json.filter(|_| accepted.is_some()),
                result_origin.filter(|_| accepted.is_some()),observed_hash,
                accepted.as_ref().map(|row| row.0.as_str()),
                accepted.as_ref().map(|row| row.1),incident_id])?;
    }
    conn.execute(
        "UPDATE bpmn_repetition_groups SET retained_bytes=retained_bytes+
            COALESCE((SELECT SUM(length(CAST(v.observed_result_json AS BLOB)))
                FROM bpmn_repetition_occurrences o
                JOIN bpmn_service_invocations v ON v.job_id=o.job_id
                    AND v.instance_id=o.instance_id AND v.scope_id=o.scope_id
                WHERE o.group_id=bpmn_repetition_groups.group_id),0)
            WHERE EXISTS(SELECT 1 FROM bpmn_repetition_occurrences o
                JOIN bpmn_service_invocations v ON v.job_id=o.job_id
                    AND v.instance_id=o.instance_id AND v.scope_id=o.scope_id
                WHERE o.group_id=bpmn_repetition_groups.group_id
                    AND v.observed_result_json IS NOT NULL)",
        [],
    )?;
    touched_jobs.sort();
    touched_jobs.dedup();
    for job_id in &touched_jobs {
        let group: Option<(String, String)> = conn.query_row(
            "SELECT instance_id,group_id FROM bpmn_repetition_occurrences WHERE job_id=?1",
            [job_id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
        if let Some((instance_id, group_id)) = group {
            let measured = crate::processes::repository::measured_repetition_retained_bytes_before_witnesses_on(
                conn, &instance_id, &group_id)?;
            conn.execute(
                "UPDATE bpmn_repetition_groups SET retained_bytes=?1 WHERE instance_id=?2 AND group_id=?3",
                params![i64::try_from(measured)?, instance_id, group_id])?;
        }
    }
    let mut reservations = std::collections::HashMap::<String, u64>::new();
    let mut reserved_jobs = conn.prepare(
        "SELECT o.instance_id,j.status,v.phase,v.dispatch_evidence,v.reserved_result_event_id
         FROM bpmn_repetition_occurrences o
         JOIN bpmn_jobs j ON j.job_id=o.job_id
             AND j.instance_id=o.instance_id AND j.scope_id=o.scope_id
         JOIN bpmn_service_invocations v ON v.job_id=j.job_id
             AND v.instance_id=j.instance_id AND v.scope_id=j.scope_id",
    )?;
    let rows = reserved_jobs.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
            row.get::<_, String>(2)?, row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (instance_id, status, phase, evidence, observed_event_id) in rows {
        let (claim, observation, incident) =
            crate::processes::runtime::repetition_service_reservation_flags(
                &status, Some(&phase), &evidence, observed_event_id.is_some());
        let entry = reservations.entry(instance_id).or_default();
        if claim {
            *entry = entry.checked_add(
                crate::processes::runtime::repetition_claim_reservation()?)
                .context("historical repeated Service claim reservation overflow")?;
        }
        if observation {
            *entry = entry.checked_add(
                crate::processes::runtime::MAX_OBSERVED_SERVICE_RESULT_BYTES)
                .context("historical repeated Service observation reservation overflow")?;
        }
        if incident {
            *entry = entry.checked_add(
                crate::processes::runtime::MAX_REPEATED_SERVICE_INCIDENT_MESSAGE_BYTES)
                .context("historical repeated Service incident reservation overflow")?;
        }
    }
    drop(reserved_jobs);
    let mut groups = conn.prepare(
        "SELECT g.instance_id,COALESCE(SUM(g.retained_bytes),0),MAX(g.terminal_capacity)
         FROM bpmn_repetition_groups g JOIN bpmn_instances i ON i.instance_id=g.instance_id
         WHERE i.status NOT IN ('completed','cancelled','error')
         GROUP BY g.instance_id",
    )?;
    let rows = groups.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (instance_id, retained, terminal_capacity) in rows {
        let retained = u64::try_from(retained)?;
        let reserved = reservations.get(&instance_id).copied().unwrap_or_default();
        let over_capacity = retained.checked_add(reserved)
            .context("historical repeated Service capacity calculation overflow")?
            > 64 * 1024 * 1024;
        if terminal_capacity != 1 && over_capacity {
            resolve_historical_repetition_capacity(conn, &instance_id, cutover_at_ms)?;
        }
    }
    ensure!(foreign_key_check(conn)?.is_empty(),
        "service invocation migration created a foreign key violation");
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(integrity == "ok", "service invocation migration integrity: {integrity}");
    Ok(())
}

const BPMN_ACTIVITY_IO_WITNESSES: &str = r#"
CREATE UNIQUE INDEX uq_bpmn_io_occurrence_scope
    ON bpmn_repetition_occurrences(instance_id,scope_id,occurrence_id);
CREATE UNIQUE INDEX uq_bpmn_io_occurrence_group_ordinal
    ON bpmn_repetition_occurrences(instance_id,scope_id,group_id,occurrence_id,ordinal);
CREATE UNIQUE INDEX uq_bpmn_io_incident_scope
    ON bpmn_incidents(instance_id,scope_id,incident_id);
CREATE UNIQUE INDEX uq_bpmn_io_service_invocation_scope
    ON bpmn_service_invocations(instance_id,scope_id,token_id,invocation_id);
CREATE UNIQUE INDEX uq_bpmn_io_call_parent
    ON bpmn_calls(parent_instance_id,call_id);
CREATE TABLE bpmn_activity_io_witnesses (
    witness_id TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL REFERENCES bpmn_instances(instance_id) ON DELETE CASCADE,
    scope_id TEXT NOT NULL,
    token_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    activity_kind TEXT NOT NULL CHECK(activity_kind IN
        ('user','script','service','manual','send','receive','subprocess','call')),
    phase_owner TEXT NOT NULL CHECK(phase_owner IN ('ordinary','ordinal','coordinator')),
    group_id TEXT,
    occurrence_id TEXT,
    ordinal INTEGER,
    definition_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(typeof(version)='integer' AND version>0),
    selected_process_id TEXT NOT NULL,
    body_path_json TEXT NOT NULL CHECK(json_valid(body_path_json) AND json_type(body_path_json)='array'),
    model_sha256 TEXT NOT NULL,
    io_spec_sha256 TEXT NOT NULL,
    phase TEXT NOT NULL CHECK(phase IN
        ('input_failed','input_captured','result_accepted','output_blocked','output_applied')),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>0),
    input_event_id TEXT,
    input_values_json TEXT,
    input_sha256 TEXT,
    result_event_id TEXT,
    source_instance_id TEXT,
    source_event_id TEXT,
    result_sources_json TEXT,
    result_presence TEXT CHECK(result_presence IS NULL OR result_presence IN ('missing','present')),
    result_json TEXT,
    result_sha256 TEXT,
    retained_route_kind TEXT CHECK(retained_route_kind IS NULL OR retained_route_kind IN
        ('mapping','awaiting_verification','final_script_mapping_failure',
         'final_scope_return_failure',
         'final_boundary_error',
         'final_boundary_escalation','final_unhandled_error',
         'final_unhandled_escalation','final_verification_rejected','final_cancelled')),
    retained_route_event_id TEXT,
    retained_route_resource_id TEXT,
    accepted_origin TEXT CHECK(accepted_origin IS NULL OR accepted_origin IN ('envelope','contract','platform')),
    resource_id TEXT,
    resource_revision INTEGER CHECK(resource_revision IS NULL OR
        (typeof(resource_revision)='integer' AND resource_revision>=0)),
    service_invocation_id TEXT,
    child_scope_id TEXT,
    call_id TEXT,
    child_instance_id TEXT,
    child_expected_revision INTEGER CHECK(child_expected_revision IS NULL OR
        (typeof(child_expected_revision)='integer' AND child_expected_revision>0)),
    child_status TEXT,
    parent_wait_token_id TEXT,
    output_event_id TEXT,
    output_values_json TEXT,
    local_patch_json TEXT,
    incident_event_id TEXT,
    incident_id TEXT,
    failed_association_id TEXT,
    failed_position INTEGER CHECK(failed_position IS NULL OR
        (typeof(failed_position)='integer' AND failed_position>=0 AND failed_position<16)),
    created_at_ms INTEGER NOT NULL CHECK(typeof(created_at_ms)='integer'),
    updated_at_ms INTEGER NOT NULL CHECK(typeof(updated_at_ms)='integer'),
    CHECK ((phase_owner='ordinary' AND group_id IS NULL AND occurrence_id IS NULL AND ordinal IS NULL)
        OR (phase_owner='ordinal' AND group_id IS NOT NULL AND occurrence_id IS NOT NULL
            AND typeof(ordinal)='integer' AND ordinal BETWEEN 0 AND 4294967295)
        OR (phase_owner='coordinator' AND group_id IS NOT NULL AND occurrence_id IS NULL
            AND ordinal IS NULL)),
    CHECK (length(model_sha256)=64 AND model_sha256 NOT GLOB '*[^0-9a-f]*'
        AND length(io_spec_sha256)=64 AND io_spec_sha256 NOT GLOB '*[^0-9a-f]*'),
    CHECK ((phase='input_failed' AND input_event_id IS NULL AND input_values_json IS NULL
        AND input_sha256 IS NULL AND failed_association_id IS NOT NULL
        AND failed_position IS NOT NULL)
        OR (phase<>'input_failed' AND input_event_id IS NOT NULL
        AND input_values_json IS NOT NULL AND json_valid(input_values_json)
        AND json_type(input_values_json)='array' AND input_sha256 IS NOT NULL)),
    CHECK ((phase='input_failed' AND failed_association_id IS NOT NULL
        AND failed_position IS NOT NULL)
        OR (phase='output_blocked' AND
            ((failed_association_id IS NULL AND failed_position IS NULL)
             OR (failed_association_id IS NOT NULL AND failed_position IS NOT NULL)))
        OR (phase NOT IN ('input_failed','output_blocked')
            AND failed_association_id IS NULL AND failed_position IS NULL)),
    CHECK (input_sha256 IS NULL OR (length(input_sha256)=64
        AND input_sha256 NOT GLOB '*[^0-9a-f]*')),
    CHECK ((phase IN ('input_failed','input_captured') AND result_event_id IS NULL
        AND source_instance_id IS NULL AND source_event_id IS NULL
        AND result_sources_json IS NULL AND result_presence IS NULL
        AND result_json IS NULL AND result_sha256 IS NULL)
        OR (phase IN ('result_accepted','output_blocked','output_applied')
        AND retained_route_kind IS NOT NULL
        AND result_event_id IS NOT NULL AND source_instance_id IS NOT NULL
        AND source_event_id IS NOT NULL AND result_sources_json IS NOT NULL
        AND json_valid(result_sources_json) AND json_type(result_sources_json)='array'
        AND result_presence IS NOT NULL AND result_sha256 IS NOT NULL
        AND ((result_presence='missing' AND result_json IS NULL)
            OR (result_presence='present' AND result_json IS NOT NULL
                AND json_valid(result_json) AND length(CAST(result_json AS BLOB))<=262144)))),
    CHECK (result_sha256 IS NULL OR (length(result_sha256)=64
        AND result_sha256 NOT GLOB '*[^0-9a-f]*')),
    CHECK ((phase IN ('input_failed','input_captured') AND retained_route_kind IS NULL
        AND retained_route_event_id IS NULL AND retained_route_resource_id IS NULL)
        OR (phase IN ('result_accepted','output_blocked','output_applied')
        AND ((retained_route_kind='mapping' AND retained_route_event_id IS NULL
                AND retained_route_resource_id IS NULL)
            OR (retained_route_kind<>'mapping' AND retained_route_event_id IS NOT NULL
                AND ((retained_route_kind IN ('awaiting_verification',
                    'final_boundary_error','final_boundary_escalation',
                    'final_verification_rejected') AND retained_route_resource_id IS NOT NULL)
                  OR (retained_route_kind IN ('final_script_mapping_failure',
                    'final_scope_return_failure',
                    'final_unhandled_error',
                    'final_unhandled_escalation','final_cancelled')
                    AND retained_route_resource_id IS NULL)))))),
    CHECK ((phase='output_applied' AND output_event_id IS NOT NULL
        AND output_values_json IS NOT NULL AND json_valid(output_values_json)
        AND json_type(output_values_json)='array' AND local_patch_json IS NOT NULL
        AND json_valid(local_patch_json) AND json_type(local_patch_json)='object'
        AND length(CAST(local_patch_json AS BLOB))<=262144)
        OR (phase<>'output_applied' AND output_event_id IS NULL
        AND output_values_json IS NULL AND local_patch_json IS NULL)),
    CHECK ((phase IN ('input_failed','output_blocked') AND incident_event_id IS NOT NULL
        AND incident_id IS NOT NULL)
        OR (phase NOT IN ('input_failed','output_blocked')
        AND incident_event_id IS NULL AND incident_id IS NULL)),
    CHECK ((phase IN ('input_failed','input_captured') AND
            child_scope_id IS NULL AND call_id IS NULL AND child_instance_id IS NULL AND
            child_expected_revision IS NULL AND child_status IS NULL AND parent_wait_token_id IS NULL)
        OR (phase IN ('result_accepted','output_blocked','output_applied') AND
            ((activity_kind='subprocess' AND child_scope_id IS NOT NULL AND
                call_id IS NULL AND child_instance_id IS NULL AND
                child_expected_revision IS NOT NULL AND child_status IS NOT NULL AND
                parent_wait_token_id IS NOT NULL AND parent_wait_token_id=token_id AND
                source_instance_id=instance_id)
             OR (activity_kind='call' AND child_scope_id IS NULL AND
                call_id IS NOT NULL AND child_instance_id IS NOT NULL AND
                child_expected_revision IS NOT NULL AND child_status='completed' AND
                parent_wait_token_id IS NOT NULL AND parent_wait_token_id=token_id AND
                source_instance_id=child_instance_id)
             OR (activity_kind NOT IN ('subprocess','call') AND
                child_scope_id IS NULL AND call_id IS NULL AND child_instance_id IS NULL AND
                child_expected_revision IS NULL AND child_status IS NULL AND parent_wait_token_id IS NULL)))),
    FOREIGN KEY(instance_id,scope_id,token_id)
        REFERENCES bpmn_tokens(instance_id,scope_id,token_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,child_scope_id)
        REFERENCES bpmn_scopes(instance_id,scope_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,call_id)
        REFERENCES bpmn_calls(parent_instance_id,call_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(child_instance_id)
        REFERENCES bpmn_instances(instance_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(definition_id,version)
        REFERENCES bpmn_versions(definition_id,version) ON DELETE RESTRICT,
    FOREIGN KEY(instance_id,scope_id,group_id)
        REFERENCES bpmn_repetition_groups(instance_id,scope_id,group_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,group_id,occurrence_id,ordinal)
        REFERENCES bpmn_repetition_occurrences(instance_id,scope_id,group_id,occurrence_id,ordinal)
        DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,input_event_id)
        REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,result_event_id)
        REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(source_instance_id,source_event_id)
        REFERENCES bpmn_events(instance_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,retained_route_event_id)
        REFERENCES bpmn_events(instance_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,output_event_id)
        REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,incident_event_id)
        REFERENCES bpmn_events(instance_id,scope_id,event_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,incident_id)
        REFERENCES bpmn_incidents(instance_id,scope_id,incident_id) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY(instance_id,scope_id,token_id,service_invocation_id)
        REFERENCES bpmn_service_invocations(instance_id,scope_id,token_id,invocation_id)
        DEFERRABLE INITIALLY DEFERRED
);
CREATE UNIQUE INDEX uq_bpmn_io_activation
    ON bpmn_activity_io_witnesses(instance_id,scope_id,token_id,phase_owner,COALESCE(occurrence_id,''));
CREATE UNIQUE INDEX uq_bpmn_io_input_event
    ON bpmn_activity_io_witnesses(input_event_id) WHERE input_event_id IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_io_result_event
    ON bpmn_activity_io_witnesses(result_event_id) WHERE result_event_id IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_io_retained_route_event
    ON bpmn_activity_io_witnesses(retained_route_event_id)
    WHERE retained_route_event_id IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_io_output_event
    ON bpmn_activity_io_witnesses(output_event_id) WHERE output_event_id IS NOT NULL;
CREATE UNIQUE INDEX uq_bpmn_io_incident
    ON bpmn_activity_io_witnesses(incident_id) WHERE incident_id IS NOT NULL;
CREATE INDEX idx_bpmn_io_instance_page
    ON bpmn_activity_io_witnesses(instance_id,scope_id,node_id,created_at_ms,witness_id);
CREATE TRIGGER bpmn_activity_io_witnesses_initial_phase
BEFORE INSERT ON bpmn_activity_io_witnesses
FOR EACH ROW BEGIN
    SELECT RAISE(ABORT,'invalid initial activity IO phase') WHERE
        NEW.phase NOT IN ('input_failed','input_captured') OR NEW.revision<>1;
END;
CREATE TRIGGER bpmn_activity_io_witnesses_cas
BEFORE UPDATE ON bpmn_activity_io_witnesses
FOR EACH ROW BEGIN
    SELECT RAISE(ABORT,'activity IO witness identity changed') WHERE
        NEW.witness_id IS NOT OLD.witness_id OR
        NEW.instance_id IS NOT OLD.instance_id OR NEW.scope_id IS NOT OLD.scope_id OR
        NEW.token_id IS NOT OLD.token_id OR NEW.node_id IS NOT OLD.node_id OR
        NEW.activity_kind IS NOT OLD.activity_kind OR
        NEW.phase_owner IS NOT OLD.phase_owner OR NEW.group_id IS NOT OLD.group_id OR
        NEW.occurrence_id IS NOT OLD.occurrence_id OR NEW.ordinal IS NOT OLD.ordinal OR
        NEW.definition_id IS NOT OLD.definition_id OR NEW.version IS NOT OLD.version OR
        NEW.selected_process_id IS NOT OLD.selected_process_id OR
        NEW.body_path_json IS NOT OLD.body_path_json OR
        NEW.model_sha256 IS NOT OLD.model_sha256 OR
        NEW.io_spec_sha256 IS NOT OLD.io_spec_sha256 OR
        NEW.created_at_ms IS NOT OLD.created_at_ms;
    SELECT RAISE(ABORT,'activity IO input changed') WHERE
        NEW.input_event_id IS NOT OLD.input_event_id OR
        NEW.input_values_json IS NOT OLD.input_values_json OR
        NEW.input_sha256 IS NOT OLD.input_sha256 OR
        OLD.phase='input_failed' AND
            (NEW.failed_association_id IS NOT OLD.failed_association_id OR
             NEW.failed_position IS NOT OLD.failed_position);
    SELECT RAISE(ABORT,'activity IO accepted result changed') WHERE
        OLD.result_event_id IS NOT NULL AND
        (NEW.result_event_id IS NOT OLD.result_event_id OR
         NEW.source_instance_id IS NOT OLD.source_instance_id OR
         NEW.source_event_id IS NOT OLD.source_event_id OR
         NEW.result_sources_json IS NOT OLD.result_sources_json OR
         NEW.result_presence IS NOT OLD.result_presence OR
         NEW.result_json IS NOT OLD.result_json OR
         NEW.result_sha256 IS NOT OLD.result_sha256 OR
         NEW.retained_route_kind IS NOT OLD.retained_route_kind OR
         NEW.retained_route_event_id IS NOT OLD.retained_route_event_id OR
         NEW.retained_route_resource_id IS NOT OLD.retained_route_resource_id OR
         NEW.accepted_origin IS NOT OLD.accepted_origin OR
         NEW.resource_id IS NOT OLD.resource_id OR
         NEW.resource_revision IS NOT OLD.resource_revision OR
         NEW.service_invocation_id IS NOT OLD.service_invocation_id);
    SELECT RAISE(ABORT,'activity IO accepted child changed') WHERE
        OLD.result_event_id IS NOT NULL AND
        (NEW.child_scope_id IS NOT OLD.child_scope_id OR
         NEW.call_id IS NOT OLD.call_id OR
         NEW.child_instance_id IS NOT OLD.child_instance_id OR
         NEW.child_expected_revision IS NOT OLD.child_expected_revision OR
         NEW.child_status IS NOT OLD.child_status OR
         NEW.parent_wait_token_id IS NOT OLD.parent_wait_token_id);
    SELECT RAISE(ABORT,'activity IO output or incident changed') WHERE
        OLD.output_event_id IS NOT NULL AND
        (NEW.output_event_id IS NOT OLD.output_event_id OR
         NEW.output_values_json IS NOT OLD.output_values_json OR
         NEW.local_patch_json IS NOT OLD.local_patch_json) OR
        OLD.incident_id IS NOT NULL AND
        (NEW.incident_event_id IS NOT OLD.incident_event_id OR
         NEW.incident_id IS NOT OLD.incident_id);
    SELECT RAISE(ABORT,'invalid activity IO phase transition') WHERE
        NOT (OLD.phase='input_captured' AND NEW.phase='result_accepted' OR
             OLD.phase='result_accepted' AND NEW.phase IN ('output_applied','output_blocked')
                 AND OLD.retained_route_kind IN ('mapping','awaiting_verification'));
    SELECT RAISE(ABORT,'invalid activity IO revision') WHERE
        NEW.revision<>OLD.revision+1 OR NEW.updated_at_ms<OLD.updated_at_ms;
END;
"#;

fn bpmn_activity_io_witnesses(conn: &Connection) -> Result<()> {
    anyhow::ensure!(foreign_key_check(conn)?.is_empty(),
        "activity IO migration refuses historical foreign key violations");
    conn.execute_batch(BPMN_ACTIVITY_IO_WITNESSES)?;
    anyhow::ensure!(foreign_key_check(conn)?.is_empty(),
        "activity IO migration created a foreign key violation");
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    anyhow::ensure!(integrity == "ok", "activity IO migration integrity: {integrity}");
    Ok(())
}
