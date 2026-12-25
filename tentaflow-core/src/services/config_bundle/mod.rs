// =============================================================================
// File: services/config_bundle/mod.rs - manual, whitelist-only config bundle
//       for cross-environment pull (ROADMAP Z12)
// =============================================================================
//
// A config bundle is NOT sync - sync only ever moves data between nodes of
// the SAME declared environment (fenced independently in `sync::ledger` and
// `net::iroh::pairing`). Moving configuration ACROSS environments (typically
// downward, Prod -> Test/Dev, but upward promotion including onto Prod is
// deliberately allowed with a server-validated confirmation gate - see
// `EnvironmentImportApplyRequest::confirm_environment_name`) is always a
// manual, admin-initiated pull of exactly this bundle, over one of two
// transports: a QUIC round trip to a trusted donor node
// (`MeshCommandType::ConfigBundleExport`) or a downloaded/uploaded file. Both
// transports carry the SAME bytes produced by `export_bundle` - there is no
// separate file format.
//
// Whitelist, never blacklist (ZADANIA.md Z12 pitfall #1): only the tables
// enumerated below ever leave the node, and `settings` additionally goes
// through `SETTINGS_ALLOWLIST` - a new setting added elsewhere in the
// codebase is excluded from the bundle by default, not included by omission.
// Clinical data and secrets are never in scope; `SETTINGS_ALLOWLIST` entries
// are STILL re-checked against `SettingsCipher::should_encrypt` at export time
// as a defense-in-depth backstop against a future accidental addition of a
// secret-shaped key to the allowlist.
//
// Not to be confused with Project Studio's `environments.rs` (test-runner
// target environments) - a different, unrelated concept.
//
//   items.rs       the parts that are not rows of the flow tables
//   process.rs     a process: what its steps point at and what changes in it
//   prompt.rs      a prompt with the versions blocks hold on to
//   references.rs  what the blocks of a flow and the steps of a process point at
//   compare.rs     differences between two settings documents
//   preview.rs     what an import would change here, and what is left to do
// =============================================================================

pub mod compare;
pub mod items;
pub mod preview;
pub mod process;
pub mod prompt;
pub mod references;
pub mod secrets;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Read;

use anyhow::Result;
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use tentaflow_protocol::environment::NodeEnvironment;

use self::items::{Item, MayRead, Side};
use self::references::{Known, Named, Settings};
use crate::db::models::{DbFlow, DbFlowModelBinding, DbModelAlias, FlowParams};
use crate::db::{repository, DbPool};

/// 2 added `items`. A build that knows only 1 refuses such a bundle, instead of
/// importing the flows and leaving out their topics and services in silence.
pub const FORMAT_VERSION: u32 = 2;
const OLDEST_FORMAT_VERSION: u32 = 1;

/// `settings` keys eligible for the bundle. Empty today - the product's
/// current cross-environment-portable configuration lives entirely in
/// `flows`/`flow_model_bindings`/`model_aliases`. Extend deliberately, one key
/// at a time, as genuinely portable (non-secret, non-node-identity) settings
/// are added; never widen this to "everything not explicitly excluded".
pub const SETTINGS_ALLOWLIST: &[&str] = &[];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigBundle {
    pub format_version: u32,
    pub source_node_id: String,
    pub source_environment: NodeEnvironment,
    pub exported_at: String,
    pub flows: Vec<DbFlow>,
    pub flow_model_bindings: Vec<DbFlowModelBinding>,
    pub model_aliases: Vec<DbModelAlias>,
    pub settings: Vec<(String, String)>,
    /// What people call the source server.
    #[serde(default)]
    pub source_name: String,
    #[serde(default)]
    pub items: Vec<Item>,
    /// Names of the things the flows and the processes point at.
    #[serde(default)]
    pub names: Vec<Named>,
}

pub struct ExportedBundle {
    pub bundle: ConfigBundle,
    pub archive_bytes: Vec<u8>,
    pub filename: String,
    pub manifest_sha256: String,
    pub table_counts: Vec<(String, u64)>,
}

/// The configuration of this node as a bundle carries it. `is_system` flows
/// (platform-seeded, non-editable) are excluded - they are reseeded from the
/// binary itself on every node, not something a pull should ever overwrite.
///
/// Next to it, by selection key, the settings a secret was left out of, as they are.
fn read_bundle(
    pool: &DbPool,
    local_node_id: &str,
    org_id: &str,
    may_read: MayRead<'_>,
    side: Side,
) -> Result<(ConfigBundle, HashMap<String, Value>)> {
    let mut flows: Vec<DbFlow> = repository::list_flows(pool, 0, i64::MAX)?
        .into_iter()
        .filter(|f| !f.is_system)
        .collect();
    let flow_ids: HashSet<&str> = flows.iter().map(|f| f.id.as_str()).collect();
    let flow_model_bindings: Vec<DbFlowModelBinding> = repository::list_flow_model_bindings(pool)?
        .into_iter()
        .filter(|b| side == Side::Target || flow_ids.contains(b.flow_id.as_str()))
        .collect();
    let mut items = items::collect(pool, org_id, may_read, side)?;
    let graphs = flows
        .iter()
        .map(|flow| serde_json::from_str(&flow.flow_json));
    let graphs = graphs.filter_map(Result::ok);
    let mut named = HashSet::new();
    for held in graphs.chain(items.iter().map(|item| item.data.clone())) {
        let references = crate::prompts::usage::references(&held).into_iter();
        named.extend(references.filter_map(|reference| reference.version_id));
    }
    items.extend(prompt::collect(pool, &named, side)?);
    let mut own = HashMap::new();
    for flow in &mut flows {
        let Ok(mut graph) = serde_json::from_str::<Value>(&flow.flow_json) else {
            continue;
        };
        let held = graph.clone();
        if secrets::leave_out(&mut graph) {
            flow.flow_json = graph.to_string();
            own.insert(preview::selection_key(preview::FLOWS, &flow.id), held);
        }
    }
    for item in &mut items {
        // The stores of the others hand no secret out, and take none as text.
        if [items::PROCESS, items::SCHEDULE].contains(&item.kind.as_str()) {
            let held = item.data.clone();
            if secrets::leave_out(&mut item.data) {
                let key = preview::selection_key(&item.kind, &item.resource_id());
                own.insert(key, held);
            }
        }
    }
    let hostname = crate::mesh::node_info_collector::local_hostname();
    let bundle = ConfigBundle {
        format_version: FORMAT_VERSION,
        source_node_id: local_node_id.to_string(),
        source_environment: crate::services::environment::get_node_environment(pool),
        exported_at: chrono::Utc::now().to_rfc3339(),
        flows,
        flow_model_bindings,
        model_aliases: repository::list_model_aliases(pool)?,
        settings: export_allowlisted_settings(pool)?,
        source_name: Some(hostname)
            .filter(|name| name != "unknown")
            .unwrap_or_default(),
        items,
        names: Vec::new(),
    };
    Ok((bundle, own))
}

/// Builds the local node's current config bundle, with the parts of the
/// organization `org_id` that `may_read` allows.
pub fn export_bundle(
    pool: &DbPool,
    local_node_id: &str,
    org_id: &str,
    may_read: MayRead<'_>,
) -> Result<ExportedBundle> {
    let (mut bundle, _) = read_bundle(pool, local_node_id, org_id, may_read, Side::Source)?;
    let settings = Settings::read(pool)?;
    let known = Known::read(pool, org_id, &[], &bundle.items, &HashSet::new())?;
    let mut references = Vec::new();
    for flow in &bundle.flows {
        references.extend(settings.of_flow(&flow.flow_json));
    }
    for item in bundle
        .items
        .iter()
        .filter(|item| item.kind == items::PROCESS)
    {
        references.extend(process::references(&process::model(item)?, &settings));
    }
    bundle.names = known.names_of(references.into_iter());

    let mut table_counts = vec![
        ("flows".to_string(), bundle.flows.len() as u64),
        (
            "flow_model_bindings".to_string(),
            bundle.flow_model_bindings.len() as u64,
        ),
        (
            "model_aliases".to_string(),
            bundle.model_aliases.len() as u64,
        ),
        ("settings".to_string(), bundle.settings.len() as u64),
    ];
    for kind in items::KINDS {
        let count = bundle.items.iter().filter(|item| item.kind == kind).count();
        table_counts.push((kind.to_string(), count as u64));
    }

    let archive_bytes = serde_json::to_vec(&bundle)?;
    let manifest_sha256 = sha256_hex(&archive_bytes);
    let filename = format!(
        "tentaflow-config-bundle-{}-{}.json",
        bundle.source_environment.as_str(),
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
    );

    Ok(ExportedBundle {
        bundle,
        archive_bytes,
        filename,
        manifest_sha256,
        table_counts,
    })
}

/// Test-injectable variant of the settings whitelist filter - the production
/// path always uses `SETTINGS_ALLOWLIST`, but the "a secret never leaks even
/// if mistakenly whitelisted" guarantee is independently testable against an
/// arbitrary allowlist without needing a real secret-shaped production key.
fn export_allowlisted_settings_with(
    pool: &DbPool,
    allowlist: &[&str],
) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for key in allowlist {
        if crate::crypto::SettingsCipher::should_encrypt(key) {
            continue;
        }
        if let Some(value) = repository::get_setting(pool, key)? {
            out.push((key.to_string(), value));
        }
    }
    Ok(out)
}

fn export_allowlisted_settings(pool: &DbPool) -> Result<Vec<(String, String)>> {
    export_allowlisted_settings_with(pool, SETTINGS_ALLOWLIST)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// The most a packed file may unpack to: far above what a server holds, and
/// little enough for a small file made to fill the memory.
const UNPACKED_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The console packs a file with gzip, because one request of it has a size limit.
fn unpacked(bytes: &[u8]) -> Result<Cow<'_, [u8]>> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return Ok(Cow::Borrowed(bytes));
    }
    let mut text = Vec::new();
    GzDecoder::new(bytes)
        .take(UNPACKED_MAX_BYTES + 1)
        .read_to_end(&mut text)?;
    anyhow::ensure!(
        text.len() as u64 <= UNPACKED_MAX_BYTES,
        "the config bundle is too large"
    );
    Ok(Cow::Owned(text))
}

/// Parses a bundle received either as a QUIC `ConfigBundleExport` response or
/// as an uploaded file - the SAME bytes, the SAME parser. Rejects a
/// `format_version` this build does not know how to interpret (P2-5) - a
/// newer producer's bundle may carry table/field shapes this parser's
/// `serde_json::from_slice` would otherwise silently truncate to defaults
/// instead of failing loudly.
pub fn parse_bundle(archive_bytes: &[u8]) -> Result<ConfigBundle> {
    let bundle: ConfigBundle = serde_json::from_slice(&unpacked(archive_bytes)?)
        .map_err(|e| anyhow::anyhow!("invalid config bundle: {e}"))?;
    if !(OLDEST_FORMAT_VERSION..=FORMAT_VERSION).contains(&bundle.format_version) {
        anyhow::bail!(
            "unsupported config bundle format_version: {} (this build supports {} to {})",
            bundle.format_version,
            OLDEST_FORMAT_VERSION,
            FORMAT_VERSION
        );
    }
    Ok(bundle)
}

// =============================================================================
// Import - each row on its own: the parts of a bundle live in different stores,
// so there is no transaction around all of them. `dispatch/environment_import.rs`
// writes the rest.
// =============================================================================

/// Writes one flow under its own id. The flow it replaces goes to its history.
///
/// It goes through the SAME structural validation (R1-R8) a manual flow save
/// does (`flow_engine::validation::validate`). `registry` being unavailable is
/// a hard error, never a silent skip: a blind `INSERT` of donor flow JSON would
/// let a malformed or malicious DAG land in `flows` unvalidated.
pub fn import_flow(
    pool: &DbPool,
    flow: &DbFlow,
    registry: Option<&crate::flow_engine::node_adapter::AdapterRegistry>,
    user_id: Option<&str>,
) -> Result<()> {
    let registry = registry.ok_or_else(|| anyhow::anyhow!("the flow cannot be checked"))?;
    let parsed = serde_json::from_str(&flow.flow_json)?;
    crate::flow_engine::validation::validate(&parsed, registry)
        .map_err(|error| anyhow::anyhow!("import.flow_invalid: {error}"))?;
    let here = repository::get_flow(pool, &flow.id)?;
    let params = FlowParams {
        name: &flow.name,
        description: flow.description.as_deref(),
        is_default: here.as_ref().is_some_and(|here| here.is_default),
        service_type: flow.service_type.as_deref(),
        flow_json: &flow.flow_json,
        status: &flow.status,
        // The name a flow is offered under is this server's own: another flow
        // or model here may carry the one of the source.
        published_model_name: here
            .as_ref()
            .and_then(|here| here.published_model_name.as_deref()),
        actor_user_id: user_id,
    };
    match &here {
        Some(here) if here.is_system => anyhow::bail!("import.system"),
        Some(here) if here.is_default && flow.status != "active" => {
            anyhow::bail!("import.default_flow")
        }
        Some(here) => {
            repository::update_flow_with_snapshot(pool, &flow.id, here.version, &params, user_id)
        }
        None => repository::create_flow_as(pool, &flow.id, &params),
    }
}

/// A model name leads to one flow, and every server numbers that row by itself:
/// the row this server has for the name is changed, whatever its id is.
pub fn import_binding(pool: &DbPool, b: &DbFlowModelBinding) -> Result<()> {
    let flow = repository::get_flow(pool, &b.flow_id)?;
    anyhow::ensure!(flow.is_some(), "import.flow_first");
    let mut conn = pool
        .write()
        .map_err(|e| anyhow::anyhow!("db write lock: {e}"))?;
    let tx = conn.transaction()?;
    let (here, taken): (Option<String>, bool) = tx.query_row(
        "SELECT (SELECT id FROM flow_model_bindings WHERE model_pattern = ?1), \
                EXISTS(SELECT 1 FROM flow_model_bindings WHERE id = ?2)",
        [&b.model_pattern, &b.id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let id = match here {
        Some(here) => here,
        None if taken => uuid::Uuid::new_v4().to_string(),
        None => b.id.clone(),
    };
    tx.execute(
        "INSERT INTO flow_model_bindings (id, flow_id, model_pattern, priority) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(id) DO UPDATE SET flow_id = excluded.flow_id, priority = excluded.priority",
        rusqlite::params![id, b.flow_id, b.model_pattern, b.priority],
    )?;
    // The whole row travels either way, and an insert is applied as an upsert.
    repository::record_core_capture_for_org_tx(
        &tx,
        crate::sync::core_registry::CoreSyncResourceKind::FlowModelBinding,
        crate::services::org::DEFAULT_ORG_ID,
        id,
        crate::sync::runtime::SqlWriteAction::Insert,
        repository::flow_binding_changed_fields(&b.flow_id, &b.model_pattern, b.priority),
        None,
    )?;
    tx.commit()?;
    Ok(())
}

pub fn import_alias(pool: &DbPool, a: &DbModelAlias) -> Result<()> {
    use crate::services::models::{create_alias, update_alias};
    let (name, target) = (a.alias.as_str(), a.target_model.as_str());
    let (strategy, fallbacks) = (a.strategy.as_deref(), a.fallback_targets.as_deref());
    let here = repository::list_model_aliases(pool)?;
    let id = match here.iter().find(|here| here.alias == name) {
        Some(here) => here.id,
        None => create_alias(pool, name, target, strategy, fallbacks)?,
    };
    update_alias(pool, id, name, target, a.is_active, strategy, fallbacks)?;
    Ok(())
}

pub fn import_setting(pool: &DbPool, key: &str, value: &str) -> Result<()> {
    anyhow::ensure!(SETTINGS_ALLOWLIST.contains(&key), "import.setting");
    repository::set_setting(pool, key, value)
}

#[cfg(test)]
mod tests {
    use super::preview::{Here, BINDINGS};
    use super::*;
    use std::sync::Arc;

    fn test_pool() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn seed_flow(pool: &DbPool, id: &str, name: &str, flow_json: &str) {
        let conn = pool.write().unwrap();
        conn.execute(
            "INSERT INTO flows (id, name, flow_json, status) VALUES (?1, ?2, ?3, 'active')",
            rusqlite::params![id, name, flow_json],
        )
        .unwrap();
    }

    fn exported(pool: &DbPool) -> ConfigBundle {
        let org = crate::services::org::DEFAULT_ORG_ID;
        export_bundle(pool, "donor-node", org, &|_, _| true)
            .unwrap()
            .bundle
    }

    const VALID_FLOW_JSON: &str =
        r#"{"nodes":[{"id":"t1","type":"trigger","config":{}}],"edges":[]}"#;

    /// Even a key mistakenly added to the allowlist must never leave the
    /// node if it matches `SettingsCipher::should_encrypt`'s secret-name
    /// heuristic - whitelist is not a bypass for the secret filter.
    #[test]
    fn secret_shaped_key_never_exported_even_if_whitelisted() {
        let pool = test_pool();
        repository::set_setting(&pool, "hf_token", "super-secret-value").unwrap();
        repository::set_setting(&pool, "ui_theme", "dark").unwrap();
        let misconfigured_allowlist = &["hf_token", "ui_theme"];
        let exported = export_allowlisted_settings_with(&pool, misconfigured_allowlist).unwrap();
        assert!(
            exported.iter().all(|(k, _)| k != "hf_token"),
            "a secret-shaped key must never be exported even if whitelisted"
        );
        assert!(exported.iter().any(|(k, _)| k == "ui_theme"));
    }

    /// A `format_version` newer than this build understands must be rejected
    /// outright rather than silently defaulting missing/renamed fields (P2-5).
    #[test]
    fn parse_bundle_rejects_unknown_format_version() {
        let donor_pool = test_pool();
        seed_flow(&donor_pool, "f1", "flow one", VALID_FLOW_JSON);
        let mut bundle = exported(&donor_pool);
        bundle.format_version = FORMAT_VERSION + 1;
        let bytes = serde_json::to_vec(&bundle).unwrap();
        assert!(parse_bundle(&bytes).is_err());
    }

    #[test]
    fn a_packed_file_is_read_and_one_that_would_fill_the_memory_is_not() {
        use std::io::Write;
        let packed = |write: &dyn Fn(&mut dyn Write)| {
            let level = flate2::Compression::fast();
            let mut file = flate2::write::GzEncoder::new(Vec::new(), level);
            write(&mut file);
            file.finish().unwrap()
        };
        let donor = test_pool();
        seed_flow(&donor, "f1", "flow one", VALID_FLOW_JSON);
        let bundle = serde_json::to_vec(&exported(&donor)).unwrap();
        let read = parse_bundle(&packed(&|file| file.write_all(&bundle).unwrap())).unwrap();
        assert_eq!(read.flows[0].name, "flow one");
        let spaces = vec![b' '; 1024 * 1024];
        let refused = parse_bundle(&packed(&|file| {
            for _ in 0..65 {
                file.write_all(&spaces).unwrap();
            }
        }));
        assert!(refused.unwrap_err().to_string().contains("too large"));
    }

    /// Regression (W11): an imported binding was written without a version, so
    /// it stayed on this node and any older write of a peer replaced it.
    #[test]
    fn an_imported_binding_is_captured_and_versioned() {
        let (donor, local) = (test_pool(), test_pool());
        for pool in [&donor, &local] {
            seed_flow(pool, "f1", "flow one", VALID_FLOW_JSON);
        }
        repository::create_flow_model_binding(&donor, "f1", "gemma*", 1).unwrap();
        let bundle = exported(&donor);
        let id = &bundle.flow_model_bindings[0].id;
        import_binding(&local, &bundle.flow_model_bindings[0]).unwrap();
        let versioned: i64 = local
            .read()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM __tentaflow_core_sync_captures c \
                 JOIN core_resource_versions v \
                   ON v.resource_type = c.resource_type AND v.resource_id = c.resource_id \
                  AND v.hlc_wall = c.hlc_wall AND v.hlc_logical = c.hlc_logical \
                 WHERE c.resource_type = 'core.flow_model_binding' AND c.resource_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(versioned, 1);
    }

    /// Regression: two servers set up by themselves have the same model
    /// name under different ids, and the import was refused by the database.
    #[test]
    fn a_model_name_is_imported_over_the_one_this_server_has_under_another_id() {
        let (donor, local) = (test_pool(), test_pool());
        for (pool, flow) in [(&donor, "f1"), (&local, "f1"), (&local, "f2")] {
            seed_flow(pool, flow, &format!("flow {flow}"), VALID_FLOW_JSON);
        }
        repository::create_flow_model_binding(&donor, "f1", "gemma*", 5).unwrap();
        repository::create_flow_model_binding(&local, "f2", "gemma*", 5).unwrap();
        let bundle = exported(&donor);
        let org = crate::services::org::DEFAULT_ORG_ID;
        let preview = || {
            let here = Here::read(&local, "local-node", org, &|_, _| true, HashSet::new()).unwrap();
            here.preview(&here.place(&bundle)).unwrap()
        };
        let seen = preview();
        assert!(seen.added.iter().all(|entry| entry.table != BINDINGS));
        let mut changed = seen.changed.iter();
        let entry = changed.find(|entry| entry.table == BINDINGS).unwrap();
        assert_eq!(entry.resource_id, "gemma*");
        let [change] = &entry.changes[..] else {
            panic!("{:?}", entry.changes)
        };
        assert_eq!(change.field, "flow_id");
        assert_eq!(change.before.as_deref(), Some("flow f2"));
        assert_eq!(change.after.as_deref(), Some("flow f1"));

        let rows = || repository::list_flow_model_bindings(&local).unwrap();
        let own = rows()[0].id.clone();
        import_binding(&local, &bundle.flow_model_bindings[0]).unwrap();
        let left = rows();
        assert_eq!(left.len(), 1);
        assert_eq!((&*left[0].id, &*left[0].flow_id), (&*own, "f1"));
        let left = preview().changed;
        assert!(left.iter().all(|entry| entry.table != BINDINGS), "{left:?}");

        // Another name under an id this server already uses is a row of its own.
        let other = DbFlowModelBinding {
            id: own.clone(),
            model_pattern: "qwen*".into(),
            ..bundle.flow_model_bindings[0].clone()
        };
        import_binding(&local, &other).unwrap();
        assert_eq!(rows().len(), 2);
    }
}
