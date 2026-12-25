// =============================================================================
// File: upgrade/inventory.rs - what the customer has set up, before and after
// =============================================================================
//
// Taken before the update and again once the new version runs, then compared:
// anything the customer had that is gone, changed or no longer works is named.
// Additions are not differences - a new version may bring settings and flows
// of its own.
//
// Setting values are kept as SHA-256 digests only: among them are the node's
// private keys and the JWT secret, and the inventory is a file on disk.
//
// The running server takes the inventory with what only it has - the full check
// a flow passes when it is saved, and the state of each addon's runtime. The
// updater falls back to reading the database itself when the server does not
// (a version from before this module): flows then get the structural check,
// and the two inventories are compared at the level both have.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::flow_engine::types::FlowDefinition;

/// Settings the program changes by itself, so a different value after the
/// update is not something the customer set up and lost. A trailing `*` stands
/// for any rest of the key.
///
/// - `sync.permission_epoch:*`: each organization's counter of permission
///   changes, raised by the node itself (a new version raises it at its first
///   start when it reworks what accounts may do).
const SETTINGS_THE_PROGRAM_CHANGES: &[&str] = &["sync.permission_epoch:*"];

/// Settings a migration moves under another key, `(from, to)`: the old key is
/// not missing when the new one is there after the update.
///
/// - Migration 254 sets the public relay, which the schema used to write into
///   every new database, aside under `mesh.iroh_relay_url_inherited`.
const SETTINGS_A_MIGRATION_MOVES: &[(&str, &str)] =
    &[("mesh.iroh_relay_url", "mesh.iroh_relay_url_inherited")];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Inventory {
    pub nonce: String,
    pub program_version: String,
    pub taken_at: String,
    /// Taken by the running server (full flow check, addon runtime known).
    pub by_server: bool,
    pub schema_version: i64,
    /// Key -> SHA-256 of the value.
    pub settings: BTreeMap<String, String>,
    pub flows: BTreeMap<String, FlowEntry>,
    pub addons: BTreeMap<String, AddonEntry>,
    /// `addon/org/migration` of every addon migration that did not succeed.
    pub failed_addon_migrations: BTreeSet<String>,
    pub services: BTreeMap<String, ServiceEntry>,
    pub api_keys: BTreeMap<String, ApiKeyEntry>,
    /// `instance/bucket`.
    pub buckets: BTreeSet<String>,
    /// Parts that could not be read, with the reason.
    pub unreadable: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowEntry {
    pub name: String,
    pub status: String,
    /// The graph parses and has one entry and no dangling edge.
    pub structure_ok: bool,
    /// The check a flow passes when it is saved; only the server can run it.
    pub check_ok: Option<bool>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddonEntry {
    pub name: String,
    /// `package@version`.
    pub package: String,
    pub enabled: bool,
    /// `ready`, `failed`, `disabled`, `updating` or `removed`; server only.
    pub runtime: Option<String>,
    /// Whether the addon's service loop runs; server only.
    pub service_running: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceEntry {
    pub name: String,
    pub engine: String,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiKeyEntry {
    pub name: String,
    pub active: bool,
}

/// What the server adds to an inventory read from the database.
#[derive(Default)]
pub struct Probe<'a> {
    /// The full check of a flow.
    pub check_flow: Option<&'a dyn Fn(&FlowDefinition) -> std::result::Result<(), String>>,
    /// `(runtime state, service loop running)` of an addon.
    pub addon_runtime: Option<&'a dyn Fn(&str) -> (String, bool)>,
}

/// Reads the inventory from the main database through `conn`.
pub fn collect(conn: &Connection, nonce: &str, program_version: &str, probe: &Probe) -> Inventory {
    let mut inv = Inventory {
        nonce: nonce.to_string(),
        program_version: program_version.to_string(),
        taken_at: chrono::Utc::now().to_rfc3339(),
        by_server: probe.check_flow.is_some(),
        ..Inventory::default()
    };
    let mut unreadable = BTreeMap::new();
    let mut note = |part: &str, result: rusqlite::Result<()>| {
        if let Err(e) = result {
            unreadable.insert(part.to_string(), e.to_string());
        }
    };

    note(
        "database schema",
        conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM _migrations",
            [],
            |r| r.get(0),
        )
        .map(|v| inv.schema_version = v),
    );
    note(
        "settings",
        rows(conn, "SELECT key, value FROM settings", |r| {
            let key: String = r.get(0)?;
            let value: String = r.get(1)?;
            inv.settings.insert(key, digest(&value));
            Ok(())
        }),
    );
    note(
        "flows",
        rows(conn, "SELECT id, name, status, flow_json FROM flows", |r| {
            let id: String = r.get(0)?;
            let json: String = r.get(3)?;
            inv.flows
                .insert(id, flow_entry(r.get(1)?, r.get(2)?, &json, probe));
            Ok(())
        }),
    );
    note(
        "addons",
        rows(
            conn,
            "SELECT addon_id, COALESCE(NULLIF(display_name, ''), name), \
                    COALESCE(NULLIF(package_id, ''), addon_id), \
                    COALESCE(NULLIF(package_version, ''), version), is_enabled \
             FROM addons",
            |r| {
                let id: String = r.get(0)?;
                let package: String = r.get(2)?;
                let version: String = r.get(3)?;
                let (runtime, service_running) = match probe.addon_runtime {
                    Some(state) => {
                        let (runtime, running) = state(&id);
                        (Some(runtime), Some(running))
                    }
                    None => (None, None),
                };
                inv.addons.insert(
                    id,
                    AddonEntry {
                        name: r.get(1)?,
                        package: format!("{package}@{version}"),
                        enabled: r.get::<_, i64>(4)? != 0,
                        runtime,
                        service_running,
                    },
                );
                Ok(())
            },
        ),
    );
    note(
        "addon migrations",
        rows(
            conn,
            "SELECT addon_id || '/' || org_id || '/' || migration_name \
             FROM addon_migrations_applied WHERE status <> 'success'",
            |r| {
                inv.failed_addon_migrations.insert(r.get(0)?);
                Ok(())
            },
        ),
    );
    note(
        "services",
        rows(
            conn,
            "SELECT id, display_name, engine_id, paused FROM services",
            |r| {
                let id: i64 = r.get(0)?;
                inv.services.insert(
                    id.to_string(),
                    ServiceEntry {
                        name: r.get(1)?,
                        engine: r.get(2)?,
                        paused: r.get::<_, i64>(3)? != 0,
                    },
                );
                Ok(())
            },
        ),
    );
    note(
        "API keys",
        rows(conn, "SELECT uid, name, is_active FROM api_keys", |r| {
            inv.api_keys.insert(
                r.get(0)?,
                ApiKeyEntry {
                    name: r.get(1)?,
                    active: r.get::<_, i64>(2)? != 0,
                },
            );
            Ok(())
        }),
    );
    note(
        "buckets",
        rows(
            conn,
            "SELECT instance_id || '/' || bucket FROM s3_buckets",
            |r| {
                inv.buckets.insert(r.get(0)?);
                Ok(())
            },
        ),
    );
    inv.unreadable = unreadable;
    inv
}

/// Reads the inventory from the database file itself, without the server.
pub fn collect_from_file(main_db: &Path, nonce: &str, program_version: &str) -> Result<Inventory> {
    use rusqlite::OpenFlags;
    let owner = super::owner_of(main_db);
    let inv = {
        let conn = Connection::open_with_flags(
            main_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("opening {}", main_db.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(30))?;
        collect(&conn, nonce, program_version, &Probe::default())
    };
    // A read-only connection of root may leave a `-shm` the service cannot
    // write, and SQLite then refuses the database to the service.
    for suffix in ["-wal", "-shm"] {
        let mut side = main_db.as_os_str().to_owned();
        side.push(suffix);
        let side = std::path::PathBuf::from(side);
        if side.exists() {
            super::give_to(&side, owner)?;
        }
    }
    Ok(inv)
}

/// Everything in `before` that is missing, changed or no longer works in
/// `after`, one sentence each. Empty means nothing was lost.
pub fn compare(before: &Inventory, after: &Inventory) -> Vec<String> {
    let mut out = Vec::new();

    for (part, reason) in &after.unreadable {
        if !before.unreadable.contains_key(part) {
            out.push(format!(
                "{part}: could not be read after the update ({reason})"
            ));
        }
    }
    if after.schema_version < before.schema_version {
        out.push(format!(
            "database schema went back from version {} to {}",
            before.schema_version, after.schema_version
        ));
    }

    for (key, value) in &before.settings {
        if the_program_changes(key) {
            continue;
        }
        match after.settings.get(key) {
            None if moved_by_a_migration(key, after) => {}
            None => out.push(format!("setting {key}: missing")),
            Some(now) if now != value => out.push(format!("setting {key}: value changed")),
            Some(_) => {}
        }
    }

    for (id, flow) in &before.flows {
        let Some(now) = after.flows.get(id) else {
            out.push(format!("flow \"{}\" ({id}): missing", flow.name));
            continue;
        };
        let broke = match (flow.check_ok, now.check_ok) {
            (Some(was), Some(is)) => was && !is,
            _ => flow.structure_ok && !now.structure_ok,
        };
        if broke {
            out.push(format!(
                "flow \"{}\" ({id}): passed the check before the update and fails it now: {}",
                flow.name,
                now.problem.as_deref().unwrap_or("no reason given")
            ));
        }
    }

    for (id, addon) in &before.addons {
        let Some(now) = after.addons.get(id) else {
            out.push(format!("addon \"{}\" ({id}): missing", addon.name));
            continue;
        };
        if addon.enabled && !now.enabled {
            out.push(format!(
                "addon \"{}\" ({id}): was enabled, now disabled",
                addon.name
            ));
        }
        match (addon.runtime.as_deref(), now.runtime.as_deref()) {
            (Some("ready"), Some(is)) if is != "ready" => out.push(format!(
                "addon \"{}\" ({id}): was ready, now {is}",
                addon.name
            )),
            // The version before could not say whether it ran; an addon that
            // stays enabled has to run after the update.
            (None, Some("failed")) if addon.enabled && now.enabled => out.push(format!(
                "addon \"{}\" ({id}): enabled, and it fails after the update (the version \
                 before did not report whether it ran)",
                addon.name
            )),
            _ => {}
        }
        if addon.service_running == Some(true) && now.service_running == Some(false) {
            out.push(format!(
                "addon \"{}\" ({id}): its service ran before the update and does not run now",
                addon.name
            ));
        }
    }
    for migration in after
        .failed_addon_migrations
        .difference(&before.failed_addon_migrations)
    {
        out.push(format!("addon migration {migration}: did not succeed"));
    }

    for (id, service) in &before.services {
        let Some(now) = after.services.get(id) else {
            out.push(format!("service \"{}\" ({id}): missing", service.name));
            continue;
        };
        if now.name != service.name {
            out.push(format!(
                "service \"{}\" ({id}): now named \"{}\"",
                service.name, now.name
            ));
        }
        if now.engine != service.engine {
            out.push(format!(
                "service \"{}\" ({id}): engine changed from {} to {}",
                service.name, service.engine, now.engine
            ));
        }
        if now.paused != service.paused {
            out.push(format!(
                "service \"{}\" ({id}): {}",
                service.name,
                if now.paused {
                    "paused now"
                } else {
                    "no longer paused"
                }
            ));
        }
    }

    for (uid, key) in &before.api_keys {
        match after.api_keys.get(uid) {
            None => out.push(format!("API key \"{}\" ({uid}): missing", key.name)),
            Some(now) if key.active && !now.active => out.push(format!(
                "API key \"{}\" ({uid}): no longer active",
                key.name
            )),
            Some(_) => {}
        }
    }

    for bucket in before.buckets.difference(&after.buckets) {
        out.push(format!("bucket {bucket}: missing"));
    }
    out
}

/// The addons that run another version of their package than before, one
/// sentence each. No loss: the new version moves an addon that cannot run in
/// it to the version it brings, and the administrator is told.
pub fn moved_addons(before: &Inventory, after: &Inventory) -> Vec<String> {
    before
        .addons
        .iter()
        .filter_map(|(id, was)| {
            let now = after.addons.get(id)?;
            (now.package != was.package).then(|| {
                format!(
                    "addon \"{}\" ({id}): moved from {} to {}",
                    was.name, was.package, now.package
                )
            })
        })
        .collect()
}

/// The reason an update is undone for `count` differences.
pub fn differences_reason(count: usize) -> String {
    if count == 1 {
        "after the update one thing that was there before is missing, changed or failing"
            .to_string()
    } else {
        format!(
            "after the update {count} things that were there before are missing, changed or failing"
        )
    }
}

fn the_program_changes(key: &str) -> bool {
    SETTINGS_THE_PROGRAM_CHANGES
        .iter()
        .any(|pattern| match pattern.strip_suffix('*') {
            Some(prefix) => key.starts_with(prefix),
            None => key == *pattern,
        })
}

fn moved_by_a_migration(key: &str, after: &Inventory) -> bool {
    SETTINGS_A_MIGRATION_MOVES
        .iter()
        .any(|(from, to)| key == *from && after.settings.contains_key(*to))
}

fn flow_entry(name: String, status: String, json: &str, probe: &Probe) -> FlowEntry {
    let parsed = serde_json::from_str::<FlowDefinition>(json);
    let (structure_ok, mut problem) = match &parsed {
        Ok(def) => match crate::flow_engine::validation::validate_structural(def) {
            Ok(()) => (true, None),
            Err(e) => (false, Some(e.to_string())),
        },
        Err(e) => (false, Some(format!("the graph does not parse: {e}"))),
    };
    let check_ok = probe.check_flow.map(|check| match &parsed {
        Ok(def) => match check(def) {
            Ok(()) => true,
            Err(e) => {
                problem.get_or_insert(e);
                false
            }
        },
        Err(_) => false,
    });
    FlowEntry {
        name,
        status,
        structure_ok,
        check_ok,
        problem,
    }
}

fn rows(
    conn: &Connection,
    sql: &str,
    mut each: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        each(row)?;
    }
    Ok(())
}

fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_FLOW: &str = r#"{"nodes":[{"id":"t","type":"trigger","config":{}},{"id":"o","type":"output","config":{}}],"edges":[{"from":"t","to":"o"}]}"#;
    const DANGLING_FLOW: &str =
        r#"{"nodes":[{"id":"t","type":"trigger","config":{}}],"edges":[{"from":"t","to":"gone"}]}"#;

    fn customer_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE _migrations (version INTEGER, name TEXT);
             INSERT INTO _migrations VALUES (270, 'x'), (271, 'y');
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO settings VALUES ('flow_default_timeout_ms', '30000'), ('jwt_secret', 'abc');
             CREATE TABLE flows (id TEXT, name TEXT, status TEXT, flow_json TEXT);
             CREATE TABLE addons (addon_id TEXT, name TEXT, display_name TEXT, package_id TEXT,
                                  package_version TEXT, version TEXT, is_enabled INTEGER);
             INSERT INTO addons VALUES ('contacts', 'contacts', 'Kontakty', 'contacts', '1.2.0', '1.2.0', 1);
             CREATE TABLE addon_migrations_applied (addon_id TEXT, org_id TEXT, migration_name TEXT, status TEXT);
             INSERT INTO addon_migrations_applied VALUES ('contacts', 'org-default', '001', 'success');
             CREATE TABLE services (id INTEGER, display_name TEXT, engine_id TEXT, paused INTEGER);
             INSERT INTO services VALUES (3, 'Bielik', 'llamacpp', 0);
             CREATE TABLE api_keys (uid TEXT, name TEXT, is_active INTEGER);
             INSERT INTO api_keys VALUES ('k-1', 'Klucz dla CRM', 1);
             CREATE TABLE s3_buckets (instance_id TEXT, bucket TEXT);
             INSERT INTO s3_buckets VALUES ('s3-1', 'dokumenty');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO flows VALUES ('f-1', 'Obsluga zgloszen', 'active', ?1)",
            [GOOD_FLOW],
        )
        .unwrap();
        conn
    }

    #[test]
    fn the_same_data_has_no_differences_and_additions_are_not_ones() {
        let conn = customer_db();
        let before = collect(&conn, "n", "0.6.0", &Probe::default());
        assert!(before.unreadable.is_empty(), "{:?}", before.unreadable);
        assert_eq!(before.schema_version, 271);
        assert!(before.flows["f-1"].structure_ok);
        assert_ne!(
            before.settings["jwt_secret"], "abc",
            "only a digest is kept"
        );

        conn.execute_batch(
            "INSERT INTO _migrations VALUES (280, 'z');
             INSERT INTO settings VALUES ('new_setting', '1');
             INSERT INTO s3_buckets VALUES ('s3-1', 'nowy');",
        )
        .unwrap();
        let after = collect(&conn, "n", "0.7.0", &Probe::default());
        assert_eq!(compare(&before, &after), Vec::<String>::new());
    }

    #[test]
    fn every_loss_is_named() {
        let conn = customer_db();
        let before = collect(&conn, "n", "0.6.0", &Probe::default());
        conn.execute_batch(
            "UPDATE settings SET value = '1' WHERE key = 'flow_default_timeout_ms';
             DELETE FROM settings WHERE key = 'jwt_secret';
             UPDATE addons SET is_enabled = 0;
             INSERT INTO addon_migrations_applied VALUES ('contacts', 'org-default', '002', 'failed');
             UPDATE services SET paused = 1;
             UPDATE api_keys SET is_active = 0;
             DELETE FROM s3_buckets;",
        )
        .unwrap();
        conn.execute("UPDATE flows SET flow_json = ?1", [DANGLING_FLOW])
            .unwrap();
        let after = collect(&conn, "n", "0.7.0", &Probe::default());
        let found = compare(&before, &after);
        for expected in [
            "setting flow_default_timeout_ms: value changed",
            "setting jwt_secret: missing",
            "flow \"Obsluga zgloszen\" (f-1): passed the check before the update and fails it now",
            "addon \"Kontakty\" (contacts): was enabled, now disabled",
            "addon migration contacts/org-default/002: did not succeed",
            "service \"Bielik\" (3): paused now",
            "API key \"Klucz dla CRM\" (k-1): no longer active",
            "bucket s3-1/dokumenty: missing",
        ] {
            assert!(
                found.iter().any(|d| d.starts_with(expected)),
                "{expected} not in {found:#?}"
            );
        }

        conn.execute_batch("DELETE FROM flows; DROP TABLE api_keys;")
            .unwrap();
        let gone = compare(&before, &collect(&conn, "n", "0.7.0", &Probe::default()));
        assert!(gone
            .iter()
            .any(|d| d == "flow \"Obsluga zgloszen\" (f-1): missing"));
        assert!(gone
            .iter()
            .any(|d| d.starts_with("API keys: could not be read")));
    }

    #[test]
    fn the_full_check_and_the_addon_runtime_are_compared_when_both_sides_have_them() {
        let conn = customer_db();
        let ready = |_: &str| ("ready".to_string(), true);
        let passes = |_: &FlowDefinition| -> std::result::Result<(), String> { Ok(()) };
        let before = collect(
            &conn,
            "n",
            "0.6.0",
            &Probe {
                check_flow: Some(&passes),
                addon_runtime: Some(&ready),
            },
        );
        assert!(before.by_server);
        let failed = |_: &str| ("failed".to_string(), false);
        let fails = |_: &FlowDefinition| -> std::result::Result<(), String> {
            Err("unknown block addon.contacts.find".to_string())
        };
        let after = collect(
            &conn,
            "n",
            "0.7.0",
            &Probe {
                check_flow: Some(&fails),
                addon_runtime: Some(&failed),
            },
        );
        let found = compare(&before, &after);
        assert!(
            found
                .iter()
                .any(|d| d.contains("unknown block addon.contacts.find")),
            "{found:#?}"
        );
        assert!(
            found.iter().any(|d| d.ends_with("was ready, now failed")),
            "{found:#?}"
        );
        assert!(
            found.iter().any(|d| d.contains("its service ran before")),
            "{found:#?}"
        );

        // A server inventory against one read from the file: the structural
        // check is what both have, and it still passes.
        let offline = collect(&conn, "n", "0.7.0", &Probe::default());
        assert_eq!(compare(&before, &offline), Vec::<String>::new());
    }

    #[test]
    fn an_addon_failing_after_the_update_counts_even_when_the_old_version_did_not_report() {
        let conn = customer_db();
        // v0.6.0-beta: no server inventory, so the runtime before is unknown.
        let before = collect(&conn, "n", "0.6.0-beta", &Probe::default());
        let passes = |_: &FlowDefinition| -> std::result::Result<(), String> { Ok(()) };
        let after_with = |state: &'static str| {
            let runtime = move |_: &str| (state.to_string(), state == "ready");
            collect(
                &conn,
                "n",
                "0.7.0",
                &Probe {
                    check_flow: Some(&passes),
                    addon_runtime: Some(&runtime),
                },
            )
        };
        assert_eq!(compare(&before, &after_with("ready")), Vec::<String>::new());
        assert_eq!(
            compare(&before, &after_with("failed")),
            vec![
                "addon \"Kontakty\" (contacts): enabled, and it fails after the update (the \
                  version before did not report whether it ran)"
                    .to_string()
            ]
        );
    }

    #[test]
    fn an_addon_moved_to_a_newer_version_is_told_and_is_no_loss() {
        let conn = customer_db();
        let before = collect(&conn, "n", "0.6.0-beta", &Probe::default());
        assert_eq!(moved_addons(&before, &before), Vec::<String>::new());
        conn.execute(
            "UPDATE addons SET version = '1.3.0', package_version = '1.3.0'",
            [],
        )
        .unwrap();
        let after = collect(&conn, "n", "0.7.0", &Probe::default());
        assert_eq!(compare(&before, &after), Vec::<String>::new());
        assert_eq!(
            moved_addons(&before, &after),
            vec![
                "addon \"Kontakty\" (contacts): moved from contacts@1.2.0 to contacts@1.3.0"
                    .to_string()
            ]
        );
    }

    #[test]
    fn settings_the_program_changes_or_a_migration_moves_are_not_losses() {
        let conn = customer_db();
        conn.execute_batch(
            "INSERT INTO settings VALUES ('sync.permission_epoch:org-default', '1'),
                                         ('mesh.iroh_relay_url', 'https://relay.nextapp.pl');",
        )
        .unwrap();
        let before = collect(&conn, "n", "0.6.0-beta", &Probe::default());
        conn.execute_batch(
            "UPDATE settings SET value = '2' WHERE key = 'sync.permission_epoch:org-default';
             DELETE FROM settings WHERE key = 'mesh.iroh_relay_url';
             INSERT INTO settings VALUES ('mesh.iroh_relay_url_inherited', 'https://relay.nextapp.pl');",
        )
        .unwrap();
        let after = collect(&conn, "n", "0.7.0", &Probe::default());
        assert_eq!(compare(&before, &after), Vec::<String>::new());

        // Gone without the migration's key: the customer's relay is lost.
        conn.execute(
            "DELETE FROM settings WHERE key = 'mesh.iroh_relay_url_inherited'",
            [],
        )
        .unwrap();
        let lost = collect(&conn, "n", "0.7.0", &Probe::default());
        assert_eq!(
            compare(&before, &lost),
            vec!["setting mesh.iroh_relay_url: missing".to_string()]
        );
    }
}
