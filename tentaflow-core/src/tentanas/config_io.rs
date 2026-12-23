// =============================================================================
// File: tentanas/config_io.rs - configuration export and import (plan-02 §5.8).
//
//       The export is the node's DESIRED state, not a backup: pool layouts and
//       the disks they were built from, datasets with their locally set
//       properties, shares, share users and schedules. It never carries data
//       and never carries a secret - no Samba password, no encryption key -
//       so it is safe to hand to anyone who may see the config, and a restored
//       user has to be given a password again.
//
//       The import is a two-step: `plan` diffs the document against the live
//       node and says what each entry would do, `apply` runs the plan as a job
//       in dependency order (pools, datasets, shares, users, schedules),
//       skipping every entry the plan called a conflict.
//
//       The uninstall writes an export automatically, OUTSIDE the instance
//       directory, before the platform wipes it (§5.8 step 5) - the one copy
//       of the configuration that survives the app.
// =============================================================================

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use tentaflow_protocol::tentanas::{
    NasBlockCapabilities, NasConfigImportItem, NasNfsOptions, NasSchedule, NasSmartSchedule,
    NasSmbOptions, NasSnapshotSchedule, NasTargetLun, NasTargetPortGroup, NasTargetPortal,
};
use tentanas_helper::HelperCommand;

use super::db::{self as store, ShareRow};
use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::profiling::collectors::elevation::ElevationToken;

/// Bumped when a field changes meaning. An import refuses a schema it does not
/// know rather than guessing at half of it.
pub const SCHEMA: u32 = 1;

/// The schema of a document that holds a CLOSED target with an EMPTY
/// allowlist (migration 30, critic wave 14 MINOR-5). In schema 1 an empty
/// `initiators` means OPEN, and a node from before wave 14 ignores
/// `allowlist_mode`: it would bring that target back open to every client
/// that reaches the portal. Such a document is therefore written as schema 2,
/// which every older node refuses whole ("export schema 2 cannot be read by
/// this version") - it fails loudly instead of opening anything. Every other
/// document stays schema 1, readable everywhere as before.
///
/// Chosen over the alternatives: a placeholder initiator is a name any client
/// may declare (the allowlist is a filter, not a login), and exporting the
/// target disabled leaves it one "Wznów" away from open on the older node.
pub const SCHEMA_CLOSED_EMPTY: u32 = 2;

/// The targets half of an export, and the schema the document needs for
/// them (critic wave 14 R2-MINOR-3): pure, so the guard that keeps a
/// closed-empty target from reaching an older node as OPEN - the flag on
/// every target, and schema 2 when one is closed and empty - is tested on
/// the very function the export calls. The four secret columns are not read.
pub fn targets_section(rows: Vec<store::TargetRow>) -> (Vec<TargetConfig>, u32) {
    let targets: Vec<TargetConfig> = rows
        .into_iter()
        .map(|t| TargetConfig {
            allowlist_mode: Some(t.allowlisted()),
            name: t.name,
            protocol: t.protocol,
            wwn: t.wwn,
            enabled: t.enabled,
            luns: t.luns,
            portals: t.portals,
            port_groups: t.port_groups,
            initiators: t.initiators,
            initiator_descriptions: t.initiator_descriptions,
            auth_method: t.auth_method,
            auth_username: t.auth_username,
            auth_mutual_username: t.auth_mutual_username,
            dhchap_hash: t.dhchap_hash,
            dhchap_dhgroup: t.dhchap_dhgroup,
        })
        .collect();
    let schema = if needs_closed_schema(&targets) { SCHEMA_CLOSED_EMPTY } else { SCHEMA };
    (targets, schema)
}

/// Whether a document with these targets needs `SCHEMA_CLOSED_EMPTY`.
fn needs_closed_schema(targets: &[TargetConfig]) -> bool {
    targets.iter().any(|t| t.allowlist_mode == Some(true) && t.initiators.is_empty())
}

const STEP_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfigDocument {
    pub schema: u32,
    pub exported_at: String,
    pub node_id: String,
    pub node_name: String,
    pub pools: Vec<PoolConfig>,
    pub datasets: Vec<DatasetConfig>,
    pub shares: Vec<ShareConfig>,
    pub share_users: Vec<ShareUserConfig>,
    pub schedules: SchedulesConfig,
    /// Block targets (§5.5). Defaulted rather than schema-bumped: a document
    /// exported before targets existed simply has none, and no field of the
    /// older shape changed meaning - which is the only thing `SCHEMA` is for.
    #[serde(default)]
    pub targets: Vec<TargetConfig>,
}

/// A pool as it can be recognized again on other hardware: the GUID imports
/// it, the serials say whether its disks are actually here.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PoolConfig {
    pub name: String,
    pub guid: String,
    pub layout: String,
    pub disks: Vec<DiskRef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiskRef {
    /// The stable `/dev/disk/by-id` path the pool was built with.
    pub path: String,
    pub serial: String,
}

/// Only LOCALLY set properties travel: an inherited value is the parent's
/// business and re-setting it here would pin it forever.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DatasetConfig {
    pub name: String,
    pub kind: String,
    pub properties: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShareConfig {
    pub name: String,
    pub protocol: String,
    pub source_path: String,
    pub enabled: bool,
    pub fleet_mount: bool,
    pub smb: Option<NasSmbOptions>,
    pub nfs: Option<NasNfsOptions>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShareUserConfig {
    pub name: String,
    pub description: String,
}

/// The "Opis" of one imported target as the node stores it, and one job-log
/// line for every change the import makes to what the document said
/// (critic wave 12, MINOR 14): a save REFUSES such text (§4.1), an import
/// cannot ask anybody, so it changes it and says so.
///
/// Control characters are removed, the text trimmed and cut to
/// `DESCRIPTION_MAX_CHARS` characters (trimmed first, so leading blanks do
/// not eat the limit); a description of an initiator the document does not
/// list, or one left empty, is dropped. The lines name the target and the
/// initiator, never the text.
pub fn imported_descriptions(
    target: &str,
    initiators: &[String],
    asked: &std::collections::BTreeMap<String, String>,
) -> (std::collections::BTreeMap<String, String>, Vec<String>) {
    let max = super::targets::DESCRIPTION_MAX_CHARS;
    let mut kept = std::collections::BTreeMap::new();
    let mut notes = Vec::new();
    for (initiator, text) in asked {
        if !initiators.contains(initiator) {
            notes.push(format!(
                "target {target}: the description of {initiator} was not imported - it is not on the target's allowlist"
            ));
            continue;
        }
        let visible: String = text.chars().filter(|c| !c.is_control()).collect();
        if visible.len() != text.len() {
            notes.push(format!("target {target}: control characters were removed from the description of {initiator}"));
        }
        let trimmed = visible.trim();
        let cut: String = trimmed.chars().take(max).collect();
        let cut = cut.trim_end().to_string();
        if trimmed.chars().count() > max {
            notes.push(format!(
                "target {target}: the description of {initiator} was cut to {max} characters (it had {})",
                trimmed.chars().count()
            ));
        }
        if cut.is_empty() {
            if !text.is_empty() {
                notes.push(format!("target {target}: the description of {initiator} was empty after cleaning and was dropped"));
            }
            continue;
        }
        kept.insert(initiator.clone(), cut);
    }
    // The save's own rule, once more: what it would refuse is not stored. It
    // cannot refuse what the cleaning above leaves, and if it ever does, the
    // log says so instead of dropping the lot in silence.
    match super::targets::clean_descriptions(initiators, &kept) {
        Ok(clean) => (clean, notes),
        Err(code) => {
            notes.push(format!("target {target}: no description was imported ({code})"));
            (std::collections::BTreeMap::new(), notes)
        }
    }
}

/// One block target in the exported document.
///
/// The authentication METHOD and the user names travel; the CHAP and
/// DH-HMAC-CHAP secrets never do (§5.8: "Sekrety (CHAP) nie wchodzą do
/// eksportu - do ponownego wpisania"). An imported authenticated target is
/// therefore created DISABLED, so a restore can never bring a target back with
/// its authentication silently switched off.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TargetConfig {
    pub name: String,
    pub protocol: String,
    pub wwn: String,
    pub enabled: bool,
    pub luns: Vec<NasTargetLun>,
    pub portals: Vec<NasTargetPortal>,
    pub port_groups: Vec<NasTargetPortGroup>,
    #[serde(default)]
    pub initiators: Vec<String>,
    /// "Opis" per initiator (wave 12). Plain text, not a secret, so it
    /// travels; absent from an older document.
    #[serde(default)]
    pub initiator_descriptions: std::collections::BTreeMap<String, String>,
    /// The target is allowlisted (migration 30) - with an empty
    /// `initiators`, CLOSED. Absent from an older document, where a
    /// non-empty `initiators` is what "allowlisted" meant.
    #[serde(default)]
    pub allowlist_mode: Option<bool>,
    pub auth_method: String,
    #[serde(default)]
    pub auth_username: String,
    #[serde(default)]
    pub auth_mutual_username: String,
    #[serde(default)]
    pub dhchap_hash: String,
    #[serde(default)]
    pub dhchap_dhgroup: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SchedulesConfig {
    pub scrub: Vec<PoolTaskConfig>,
    pub snapshot: Vec<NasSnapshotSchedule>,
    pub smart: NasSmartSchedule,
    /// The recurring `zpool trim` of §5.10. Defaulted: a document exported
    /// before the schedule existed simply has no trims to restore.
    #[serde(default)]
    pub trim: Vec<PoolTaskConfig>,
}

/// One recurring pool task in the exported document - the scrub and the trim
/// have the same three facts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PoolTaskConfig {
    pub pool: String,
    pub enabled: bool,
    pub schedule: NasSchedule,
}

// =============================================================================
// export
// =============================================================================

/// This node's own name. Shared with the target layer, which builds the IQN /
/// NQN out of it - the node id is a UUID and would make a WWN nobody can read.
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// The locally set properties of every dataset, keyed by dataset name. Only
/// the names the privilege catalog is willing to write survive: an import that
/// hit an unknown property would fail on it and stop halfway.
async fn local_properties() -> BTreeMap<String, BTreeMap<String, String>> {
    let text = match super::zfs::zfs(&[
        "get", "-Hp", "-s", "local", "-t", "filesystem,volume", "all",
    ])
    .await
    {
        Ok(t) => t,
        Err(_) => return BTreeMap::new(),
    };
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (name, property) in super::datasets::parse_get(&text) {
        if tentanas_helper::validate_dataset_property(&property.name, &property.value).is_ok() {
            out.entry(name)
                .or_default()
                .insert(property.name, property.value);
        }
    }
    out
}

/// The node's whole desired state - every organisation's shares, accounts
/// and targets. Only for the uninstall backup (§5.8 step 5), the operator's
/// copy of the node written outside the instance directory; a tenant's
/// download is `export_for_org`.
pub async fn export(db: &DbPool) -> Result<ConfigDocument> {
    export_scoped(db, None).await
}

/// The desired state as one organisation may take it away: the node's
/// hardware (pools, datasets, schedules) and ITS OWN shares, share accounts
/// and targets (migration 20). Another tenant's are not in the document at
/// all - not even by name.
pub async fn export_for_org(db: &DbPool, org_id: &str) -> Result<ConfigDocument> {
    export_scoped(db, Some(org_id)).await
}

async fn export_scoped(db: &DbPool, org_id: Option<&str>) -> Result<ConfigDocument> {
    let pools = super::pools::collect(db).await.unwrap_or_default();
    let inventory = super::disks::snapshot().0;
    let serial_of = |name: &str| -> String {
        inventory
            .iter()
            .find(|d| d.name == name || d.disk_id == name)
            .map(|d| d.serial.clone())
            .unwrap_or_default()
    };
    let pools = pools
        .into_iter()
        .map(|p| PoolConfig {
            name: p.name,
            guid: p.guid,
            layout: p.layout,
            disks: p
                .vdevs
                .iter()
                .flat_map(|v| v.disks.iter())
                .map(|d| DiskRef {
                    path: super::zfs::stable_device_path(&d.name),
                    serial: serial_of(&d.name),
                })
                .collect(),
        })
        .collect();

    let properties = local_properties().await;
    let datasets = super::datasets::list("")
        .await
        .unwrap_or_default()
        .into_iter()
        // A pool root is created by `zpool create`, not by the import.
        .filter(|d| d.name.contains('/'))
        .map(|d| DatasetConfig {
            properties: properties.get(&d.name).cloned().unwrap_or_default(),
            kind: d.kind,
            name: d.name,
        })
        .collect();

    let shares = match org_id {
        Some(org) => store::list_shares_of_org(db, org)?,
        None => store::list_shares(db)?,
    };
    let shares = shares
        .into_iter()
        .map(|s| ShareConfig {
            name: s.name,
            protocol: s.protocol,
            source_path: s.source_path,
            enabled: s.enabled,
            fleet_mount: s.fleet_mount,
            smb: s.smb,
            nfs: s.nfs,
        })
        .collect();

    let share_users = match org_id {
        Some(org) => store::list_share_users(db, org)?
            .into_iter()
            .map(|u| ShareUserConfig {
                name: u.name,
                description: u.description,
            })
            .collect(),
        None => all_share_users(db)?,
    };

    let pool_tasks = |task: store::PoolTask| -> Result<Vec<PoolTaskConfig>> {
        Ok(store::list_pool_schedules(db, task)?
            .into_iter()
            .map(|s| PoolTaskConfig {
                pool: s.pool,
                enabled: s.enabled,
                schedule: s.schedule,
            })
            .collect())
    };
    let scrub = pool_tasks(store::PoolTask::Scrub)?;
    let trim = pool_tasks(store::PoolTask::Trim)?;

    // The four secret columns of `nas_targets` are not read here at all: the
    // export carries the method and the user names, never a key.
    let targets = match org_id {
        Some(org) => store::list_targets_of_org(db, org)?,
        None => store::list_targets(db)?,
    };
    let (targets, schema) = targets_section(targets);

    Ok(ConfigDocument {
        schema,
        exported_at: store::now(),
        node_id: super::fleet_mounts::local_node_id(),
        node_name: hostname(),
        pools,
        datasets,
        shares,
        share_users,
        targets,
        schedules: SchedulesConfig {
            scrub,
            snapshot: store::list_snapshot_schedules(db)?,
            smart: store::smart_schedule(db)?,
            trim,
        },
    })
}

/// Every share account of the node, for the uninstall backup only. Read
/// here rather than offered by the store: the store's list is per
/// organisation, and a node-wide account list has exactly this one reader.
fn all_share_users(db: &DbPool) -> Result<Vec<ShareUserConfig>> {
    let conn = db.read().map_err(|e| anyhow!("tentanas db read: {e}"))?;
    let mut stmt = conn.prepare("SELECT name, description FROM nas_share_users ORDER BY name")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(ShareUserConfig {
                name: r.get(0)?,
                description: r.get(1)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// `tentanas-<node>-<YYYYMMDD-HHMMSS>.json` - the name the download and the
/// uninstall backup share.
pub fn filename(document: &ConfigDocument) -> String {
    let node = if document.node_name.is_empty() {
        document.node_id.as_str()
    } else {
        document.node_name.as_str()
    };
    let node: String = node
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .collect();
    format!(
        "tentanas-{node}-{}.json",
        chrono::Utc::now().format("%Y%m%d-%H%M%S")
    )
}

/// Writes the export where the instance wipe cannot reach it (§5.8 step 5).
/// 0600 because the document describes the node's whole storage layout.
pub fn write_backup(document: &ConfigDocument) -> Result<std::path::PathBuf> {
    let dir = crate::paths::tentaflow_home().join("app-backups");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(filename(document));
    std::fs::write(&path, serde_json::to_string_pretty(document)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(path)
}

// =============================================================================
// import plan
// =============================================================================

pub fn parse(json: &str) -> Result<ConfigDocument> {
    let document: ConfigDocument =
        serde_json::from_str(json).map_err(|e| anyhow!("the file is not a TentaNas export: {e}"))?;
    if document.schema != SCHEMA && document.schema != SCHEMA_CLOSED_EMPTY {
        return Err(anyhow!(
            "export schema {} cannot be read by this version (expected {SCHEMA} or {SCHEMA_CLOSED_EMPTY})",
            document.schema
        ));
    }
    Ok(document)
}

/// What the live node looks like, so the diff is one pure function over it.
pub struct LiveState {
    pub pools: Vec<(String, String)>,
    /// Serials of every disk this node can see right now.
    pub serials: Vec<String>,
    pub datasets: Vec<String>,
    pub pool_mountpoints: Vec<String>,
    /// Union paths of the IMPORTING organisation's Elastic Arrays on this
    /// node. A share may sit on one since `resolve_source` began accepting
    /// the union, and this module carried its OWN copy of the pool-only rule -
    /// so an imported config marked every array share `conflict` and
    /// `apply_with` then skipped creating it. Another tenant's union is not in
    /// here (see `live_state`).
    pub array_unions: Vec<String>,
    /// Every OTHER organisation's union: refused as a share source even when
    /// a pool mounted at `/mnt` contains it (the `source_owner` rule).
    pub foreign_unions: Vec<String>,
    /// The importing organisation - the owner every created row is stamped
    /// with (migration 20).
    pub org_id: String,
    /// The importing organisation's shares, targets and accounts.
    pub shares: Vec<ShareRow>,
    pub targets: Vec<store::TargetRow>,
    pub share_users: Vec<String>,
    /// Everyone else's, still judged against - a node-wide name, WWN, source
    /// or zvol is taken whoever took it - but never NAMED in the plan.
    pub foreign_shares: Vec<ShareRow>,
    pub foreign_targets: Vec<store::TargetRow>,
    pub foreign_share_users: Vec<String>,
    pub scrub_pools: Vec<String>,
    pub trim_pools: Vec<String>,
    pub snapshot_datasets: Vec<String>,
    pub smart_enabled: bool,
}

/// The node as `owner` may build on. Pools, datasets and disks are node
/// hardware and are read whole; the Elastic unions are `owner`'s only.
///
/// WHY: the node's database holds every tenant's arrays, and an import used
/// to accept any of their unions as a share source - so a document naming
/// `/mnt/<org A's array>` let org B publish A's files over SMB or NFS, the
/// very thing `share_create` refuses by resolving against the caller's own
/// arrays. Another tenant's union now plans as `conflict` with the sentence a
/// path on no pool gets, so the plan does not confirm that it exists.
pub async fn live_state(
    db: &DbPool,
    owner: &tentanas_helper::elastic::ElasticOwner,
) -> Result<LiveState> {
    let datasets = super::datasets::list("").await.unwrap_or_default();
    let share_owners = store::share_owners(db)?;
    let target_owners = store::target_owners(db)?;
    let (shares, foreign_shares): (Vec<ShareRow>, Vec<ShareRow>) = store::list_shares(db)?
        .into_iter()
        .partition(|s| share_owners.get(&s.share_id) == Some(&owner.org_id));
    let (targets, foreign_targets): (Vec<store::TargetRow>, Vec<store::TargetRow>) = store::list_targets(db)?
        .into_iter()
        .partition(|t| target_owners.get(&t.target_id) == Some(&owner.org_id));
    let (share_users, foreign_share_users) = share_user_names(db, &owner.org_id)?;
    Ok(LiveState {
        pools: super::pools::list_rows()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.name, p.guid))
            .collect(),
        serials: super::disks::snapshot()
            .0
            .into_iter()
            .map(|d| d.serial)
            .filter(|s| !s.is_empty())
            .collect(),
        pool_mountpoints: datasets
            .iter()
            .filter(|d| !d.name.contains('/'))
            .filter_map(|d| d.mountpoint.clone())
            .collect(),
        array_unions: store::elastic_arrays(db, owner)?
            .into_iter()
            .map(|a| a.union_path())
            .collect(),
        foreign_unions: super::shares::foreign_unions(db, owner)?,
        org_id: owner.org_id.clone(),
        datasets: datasets.into_iter().map(|d| d.name).collect(),
        shares,
        targets,
        share_users,
        foreign_shares,
        foreign_targets,
        foreign_share_users,
        scrub_pools: store::list_pool_schedules(db, store::PoolTask::Scrub)?
            .into_iter()
            .map(|s| s.pool)
            .collect(),
        trim_pools: store::list_pool_schedules(db, store::PoolTask::Trim)?
            .into_iter()
            .map(|s| s.pool)
            .collect(),
        snapshot_datasets: store::list_snapshot_schedules(db)?
            .into_iter()
            .map(|s| s.dataset)
            .collect(),
        smart_enabled: store::smart_schedule(db)?.enabled,
    })
}

/// The account names on the node: `org_id`'s own, and everyone else's.
fn share_user_names(db: &DbPool, org_id: &str) -> Result<(Vec<String>, Vec<String>)> {
    let conn = db.read().map_err(|e| anyhow!("tentanas db read: {e}"))?;
    let mut stmt = conn.prepare("SELECT name, org_id FROM nas_share_users ORDER BY name")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let (own, foreign): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|(_, owner)| !org_id.is_empty() && owner == org_id);
    Ok((
        own.into_iter().map(|(name, _)| name).collect(),
        foreign.into_iter().map(|(name, _)| name).collect(),
    ))
}

/// The one sentence for a name another organisation already holds on this
/// node: the name is taken, and nothing says by whom.
const TAKEN_ON_THIS_NODE: &str = "the name is already in use on this node";

fn item(kind: &str, name: &str, action: &str, detail: impl Into<String>) -> NasConfigImportItem {
    NasConfigImportItem {
        kind: kind.to_string(),
        name: name.to_string(),
        action: action.to_string(),
        detail: detail.into(),
    }
}

/// The diff. Pure over `live`, so a fixture exercises every branch.
pub fn plan(document: &ConfigDocument, live: &LiveState) -> (Vec<NasConfigImportItem>, Vec<String>) {
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    if document.node_id != super::fleet_mounts::local_node_id() {
        warnings.push(format!(
            "the export was taken on '{}' - check that the disks of that node are attached here",
            if document.node_name.is_empty() {
                document.node_id.as_str()
            } else {
                document.node_name.as_str()
            }
        ));
    }

    for pool in &document.pools {
        if live
            .pools
            .iter()
            .any(|(name, guid)| *name == pool.name || (!guid.is_empty() && *guid == pool.guid))
        {
            items.push(item("pool", &pool.name, "skip", "already imported"));
            continue;
        }
        let missing: Vec<&str> = pool
            .disks
            .iter()
            .filter(|d| !d.serial.is_empty() && !live.serials.contains(&d.serial))
            .map(|d| d.serial.as_str())
            .collect();
        if missing.is_empty() && !pool.disks.is_empty() {
            items.push(item(
                "pool",
                &pool.name,
                "import",
                format!("{} disks present, imported by GUID", pool.disks.len()),
            ));
        } else {
            items.push(item(
                "pool",
                &pool.name,
                "missing",
                format!("{} of {} disks not found: {}", missing.len(), pool.disks.len(), missing.join(", ")),
            ));
        }
    }

    // A dataset whose pool the plan is not going to import cannot be created.
    let pools_after: Vec<String> = live
        .pools
        .iter()
        .map(|(name, _)| name.clone())
        .chain(
            items
                .iter()
                .filter(|i| i.kind == "pool" && (i.action == "import" || i.action == "skip"))
                .map(|i| i.name.clone()),
        )
        .collect();
    for dataset in &document.datasets {
        let pool = dataset.name.split('/').next().unwrap_or_default();
        if live.datasets.contains(&dataset.name) {
            items.push(item("dataset", &dataset.name, "skip", "already exists"));
        } else if !pools_after.iter().any(|p| p == pool) {
            items.push(item(
                "dataset",
                &dataset.name,
                "conflict",
                format!("pool '{pool}' is not available on this node"),
            ));
        } else {
            items.push(item(
                "dataset",
                &dataset.name,
                "create",
                format!("{} with {} properties", dataset.kind, dataset.properties.len()),
            ));
        }
    }

    for user in &document.share_users {
        if live.share_users.contains(&user.name) {
            items.push(item("share_user", &user.name, "skip", "already exists"));
        } else if live.foreign_share_users.contains(&user.name) {
            items.push(item("share_user", &user.name, "conflict", TAKEN_ON_THIS_NODE));
        } else {
            items.push(item(
                "share_user",
                &user.name,
                "create",
                "the password has to be set again - exports carry no secrets",
            ));
        }
    }

    for share in &document.shares {
        if let Some(existing) = live.shares.iter().find(|s| s.name == share.name) {
            let detail = if existing.source_path == share.source_path {
                "already exists".to_string()
            } else {
                format!("kept: it already points at {}", existing.source_path)
            };
            items.push(item("share", &share.name, "skip", detail));
            continue;
        }
        if live.foreign_shares.iter().any(|s| s.name == share.name) {
            items.push(item("share", &share.name, "conflict", TAKEN_ON_THIS_NODE));
            continue;
        }
        if let Some(other) = live
            .shares
            .iter()
            .find(|s| s.source_path == share.source_path)
        {
            items.push(item(
                "share",
                &share.name,
                "conflict",
                format!("'{}' already exports {}", other.name, share.source_path),
            ));
            continue;
        }
        if live.foreign_shares.iter().any(|s| s.source_path == share.source_path) {
            items.push(item(
                "share",
                &share.name,
                "conflict",
                format!("{} is already exported on this node", share.source_path),
            ));
            continue;
        }
        // Either owner counts. The trailing slash is what keeps the boundary
        // honest: `/mnt/media-old` is not inside `/mnt/media`.
        let owned_by = |roots: &[String]| {
            roots
                .iter()
                .any(|m| share.source_path == *m || share.source_path.starts_with(&format!("{m}/")))
        };
        // Another tenant's union FIRST, with the sentence a path on no pool
        // gets: a pool mounted at `/mnt` would otherwise make it "under a
        // pool mountpoint" and the import would export it.
        if owned_by(&live.foreign_unions) {
            items.push(item(
                "share",
                &share.name,
                "conflict",
                format!(
                    "{} is under neither a pool mountpoint nor an Elastic Array union of this node",
                    share.source_path
                ),
            ));
        } else if owned_by(&live.pool_mountpoints) || owned_by(&live.array_unions) {
            items.push(item("share", &share.name, "create", &share.protocol));
        } else {
            items.push(item(
                "share",
                &share.name,
                "conflict",
                format!(
                    "{} is under neither a pool mountpoint nor an Elastic Array union of this node",
                    share.source_path
                ),
            ));
        }
    }

    // Read once for the whole loop: enumerating interfaces is a syscall walk,
    // and the preview is on a request path.
    let local_interfaces = super::targets::interfaces();
    for target in &document.targets {
        if live.targets.iter().any(|t| t.name == target.name) {
            items.push(item("target", &target.name, "skip", "already exists"));
            continue;
        }
        if live.foreign_targets.iter().any(|t| t.name == target.name) {
            items.push(item("target", &target.name, "conflict", TAKEN_ON_THIS_NODE));
            continue;
        }
        if live.foreign_targets.iter().any(|t| t.wwn == target.wwn) {
            items.push(item(
                "target",
                &target.name,
                "conflict",
                format!("{} is already published on this node", target.wwn),
            ));
            continue;
        }
        if let Some(other) = live.targets.iter().find(|t| t.wwn == target.wwn) {
            // The WWN is what an initiator addresses the disk by; two targets
            // claiming one is also two rows fighting over a configfs object.
            items.push(item(
                "target",
                &target.name,
                "conflict",
                format!("'{}' already publishes {}", other.name, target.wwn),
            ));
            continue;
        }
        let missing: Vec<&str> = target
            .luns
            .iter()
            .filter(|l| !live.datasets.contains(&l.source))
            .map(|l| l.source.as_str())
            .collect();
        if !missing.is_empty() {
            items.push(item(
                "target",
                &target.name,
                "conflict",
                format!("this node has no {}", missing.join(", ")),
            ));
            continue;
        }
        let exports_it = |t: &store::TargetRow| {
            t.luns
                .iter()
                .any(|l| target.luns.iter().any(|n| n.source == l.source))
        };
        if let Some(other) = live.targets.iter().find(|&t| exports_it(t)) {
            items.push(item(
                "target",
                &target.name,
                "conflict",
                format!("'{}' already exports that volume", other.name),
            ));
            continue;
        }
        if live.foreign_targets.iter().any(|t| exports_it(t)) {
            items.push(item(
                "target",
                &target.name,
                "conflict",
                "that volume is already exported on this node",
            ));
            continue;
        }
        let mut detail = if target.auth_method == "none" {
            format!("{} · no authentication", target.protocol)
        } else {
            // §5.8: no secret is in the export, so an authenticated target
            // comes back disabled rather than open.
            format!(
                "{} · {} - created disabled, the secret has to be set again",
                target.protocol, target.auth_method
            )
        };
        // A portal is an ADDRESS, and the document carries the EXPORTING
        // node's. On any other node that address belongs to nobody, so the
        // target lands frozen with a drift alert the moment it is judged -
        // and the preview has to say so, because "create · iscsi · no
        // authentication" reads like a target that will serve.
        //
        // The import does NOT pick a local address for it. That would be the
        // automatic re-plumbing the owner's decision rules out, wearing an
        // import for a hat: a raw disk would appear on whatever network this
        // node happens to have, chosen by nobody.
        //
        // The every-interface portal is the EXCEPTION and it goes first,
        // because the sentence below is false about it in the loudest possible
        // direction. A portal with no interface has address `0.0.0.0`, which
        // belongs to no interface of any node - so it used to fall into the
        // "not an address of this node" bucket and produce both a nonsense
        // string ("0.0.0.0 on ") and a promise that the target would sit
        // frozen and wait. It does not: `target_state` skips a portal with no
        // interface, the target is judged appliable, and it comes up serving a
        // raw disk on EVERY network of the importing node. That is the exact
        // thing §5.5(a) exists to prevent, and it deserves its own sentence.
        if target.portals.iter().any(|p| p.interface.is_empty()) {
            detail.push_str(
                " · the portal is 'every interface' (0.0.0.0) - on this node that is every \
                 network it is attached to, which is not the network it was chosen on, so it is \
                 imported DISABLED and an admin has to pick an interface and enable it",
            );
        }
        let elsewhere: Vec<String> = target
            .portals
            .iter()
            .filter(|p| !p.interface.is_empty() && !p.address.is_empty())
            .filter(|p| {
                !super::targets::bindable_addresses(&local_interfaces, &p.interface)
                    .iter()
                    .any(|a| *a == p.address)
            })
            .map(|p| format!("{} on {}", p.address, p.interface))
            .collect();
        if !elsewhere.is_empty() {
            detail.push_str(&format!(
                " · the portal ({}) is not an address of this node - the target will report the \
                 drift and wait for an admin to re-pick the interface in the wizard",
                elsewhere.join(", ")
            ));
        }
        items.push(item("target", &target.name, "create", detail));
    }

    for (label, tasks, live_pools) in [
        ("scrub", &document.schedules.scrub, &live.scrub_pools),
        ("trim", &document.schedules.trim, &live.trim_pools),
    ] {
        for task in tasks {
            let action = if live_pools.contains(&task.pool) {
                "update"
            } else {
                "create"
            };
            items.push(item(
                "schedule",
                &format!("{label} {}", task.pool),
                action,
                task.schedule.every.clone(),
            ));
        }
    }
    for snapshot in &document.schedules.snapshot {
        let action = if live.snapshot_datasets.contains(&snapshot.dataset) {
            "update"
        } else {
            "create"
        };
        items.push(item(
            "schedule",
            &format!("snapshot {}", snapshot.dataset),
            action,
            snapshot.schedule.every.clone(),
        ));
    }
    if document.schedules.smart.enabled {
        items.push(item(
            "schedule",
            "smart",
            if live.smart_enabled { "update" } else { "create" },
            format!(
                "short {} · long {}",
                document.schedules.smart.short.every, document.schedules.smart.long.every
            ),
        ));
    }
    (items, warnings)
}

/// What the plan would REPLACE rather than add: the rows whose action is
/// 'update' are existing schedules the import overwrites. §5.10 sends exactly
/// an overwriting import through four eyes - an import that only creates what
/// is missing takes nothing away from anyone.
pub fn overwritten(items: &[NasConfigImportItem]) -> Vec<String> {
    items
        .iter()
        .filter(|i| i.action == "update")
        .map(|i| i.name.clone())
        .collect()
}

/// The same overwritten schedules as `[task, subject]` pairs - `["scrub",
/// "tank"]`, `["snapshot", "tank/x"]`, `["smart", ""]` - as JSON, for the
/// approval's params: a screen words the task in the reader's language
/// instead of printing the plan's own "scrub tank" (critic wave 6, MINOR 10).
/// The plan names a schedule `<task> <subject>` (`plan`), a task being one
/// word, so the first space splits them.
pub fn overwritten_schedules_json(items: &[NasConfigImportItem]) -> String {
    let pairs: Vec<[&str; 2]> = items
        .iter()
        .filter(|i| i.action == "update" && i.kind == "schedule")
        .map(|i| {
            let (task, subject) = i.name.split_once(' ').unwrap_or((i.name.as_str(), ""));
            [task, subject]
        })
        .collect();
    serde_json::to_string(&pairs).unwrap_or_else(|_| "[]".to_string())
}

// =============================================================================
// import apply
// =============================================================================

/// Runs the plan. Every step logs what it did; a conflict or a missing pool is
/// logged and skipped, so one unavailable pool never stops the shares that do
/// not depend on it.
/// `owner` is the importing organisation: its unions are the only ones a
/// share of the document may land on (`live_state`).
pub async fn apply(
    handle: &super::jobs::JobHandle,
    main_db: &DbPool,
    owner: &tentanas_helper::elastic::ElasticOwner,
    document: ConfigDocument,
    explicit: Option<&ElevationToken>,
) -> Result<()> {
    let db = handle.db().clone();
    // An import creates shares and targets: from its read of the pools to its
    // last row, a pool destroy cannot run in between, and a running one
    // refuses the import after a short wait (`pools::resources_lock`, critic
    // wave 9a R2-MINOR 1).
    let _serialised = super::pools::try_resources_lock(&db)
        .await
        .ok_or_else(|| anyhow::anyhow!(super::pools::POOL_DESTROY_IN_PROGRESS))?;
    let live = live_state(&db, owner).await?;
    apply_with(handle, main_db, &owner.addon_id, document, explicit, live, None).await
}

/// The same, with the node's LIVE STATE injected - the seam every other
/// decision in this slice already has (`installed`, `in_kernel`, `retries`,
/// `preview_in`).
///
/// Without it `apply` was unreachable from any test: it read its own live
/// state, which means shelling out to `zfs` and `zpool`, and on a machine
/// without them every target in the document is judged "conflict - its zvol is
/// not on this node" and the import loop `continue`s past everything. So the
/// whole body - including the host-collision report it ends with - had never
/// once been executed by a test.
pub async fn apply_with(
    handle: &super::jobs::JobHandle,
    main_db: &DbPool,
    addon_id: &str,
    document: ConfigDocument,
    explicit: Option<&ElevationToken>,
    live: LiveState,
    block_caps: Option<NasBlockCapabilities>,
) -> Result<()> {
    let db = handle.db().clone();
    let (items, warnings) = plan(&document, &live);
    for warning in warnings {
        handle.log(format!("warning: {warning}"));
    }
    let action_of = |kind: &str, name: &str| -> String {
        items
            .iter()
            .find(|i| i.kind == kind && i.name == name)
            .map(|i| i.action.clone())
            .unwrap_or_else(|| "skip".to_string())
    };
    let total = items.len().max(1);
    let mut done = 0usize;
    let step = |handle: &super::jobs::JobHandle, done: &mut usize| {
        *done += 1;
        handle.progress(((*done * 100) / total).min(99) as u8);
    };

    for pool in &document.pools {
        if action_of("pool", &pool.name) != "import" {
            handle.log(format!("pool {}: skipped", pool.name));
            step(handle, &mut done);
            continue;
        }
        let command = HelperCommand::ZpoolImport {
            guid: pool.guid.clone(),
            new_name: String::new(),
            force: false,
        };
        match super::jobs::run_step(handle, &command, explicit, STEP_TIMEOUT).await {
            Ok(_) => handle.log(format!("pool {}: imported", pool.name)),
            Err(e) => handle.log(format!("pool {}: import failed: {}", pool.name, super::jobs::log_text(&e))),
        }
        step(handle, &mut done);
    }

    for dataset in &document.datasets {
        if action_of("dataset", &dataset.name) != "create" {
            handle.log(format!("dataset {}: skipped", dataset.name));
            step(handle, &mut done);
            continue;
        }
        let kind = if dataset.kind == "volume" {
            tentanas_helper::DatasetKind::Volume
        } else {
            tentanas_helper::DatasetKind::Filesystem
        };
        let volsize = dataset.properties.get("volsize").cloned().unwrap_or_default();
        let properties: Vec<(String, String)> = dataset
            .properties
            .iter()
            .filter(|(k, _)| k.as_str() != "volsize")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let command = HelperCommand::ZfsCreate {
            name: dataset.name.clone(),
            kind,
            volsize,
            sparse: false,
            properties,
            // An encrypted dataset needs its key, and the export deliberately
            // carries none: it is recreated plain and the admin re-encrypts.
            encryption: false,
        };
        match super::jobs::run_step(handle, &command, explicit, STEP_TIMEOUT).await {
            Ok(_) => {
                if kind == tentanas_helper::DatasetKind::Volume {
                    super::targets::volume_ready(&dataset.name).await;
                }
                handle.log(format!("dataset {}: created", dataset.name));
            }
            Err(e) => handle.log(format!("dataset {}: create failed: {}", dataset.name, super::jobs::log_text(&e))),
        }
        step(handle, &mut done);
    }

    for user in &document.share_users {
        if action_of("share_user", &user.name) == "create" {
            // Owned by the importing organisation, like everything it creates.
            store::upsert_share_user(&db, &live.org_id, &user.name, &user.description)?;
            handle.log(format!(
                "share user {}: created - set a password before it can connect",
                user.name
            ));
        } else {
            handle.log(format!("share user {}: skipped", user.name));
        }
        step(handle, &mut done);
    }

    let mut shares_changed = false;
    for share in &document.shares {
        if action_of("share", &share.name) != "create" {
            handle.log(format!("share {}: skipped", share.name));
            step(handle, &mut done);
            continue;
        }
        let now = store::now();
        // A grant may only name an account of the importing organisation -
        // the accounts above were just created under it, or already were its
        // own. A grant to another tenant's account would let that tenant's
        // user into this share, so it is dropped and the log says so.
        let mut smb = share.smb.clone();
        if let Some(options) = smb.as_mut() {
            let mut kept = Vec::new();
            for grant in std::mem::take(&mut options.users) {
                if store::share_user_exists(&db, &live.org_id, &grant.user)? {
                    kept.push(grant);
                } else {
                    handle.log(format!(
                        "share {}: the grant to '{}' was left out - it is not a share user of this organisation",
                        share.name, grant.user
                    ));
                }
            }
            options.users = kept;
        }
        let row = ShareRow {
            share_id: uuid::Uuid::now_v7().to_string(),
            name: share.name.clone(),
            protocol: share.protocol.clone(),
            source_path: share.source_path.clone(),
            dataset: None,
            enabled: share.enabled,
            fleet_mount: share.fleet_mount,
            smb,
            nfs: share.nfs.clone(),
            state: "disabled".to_string(),
            state_detail: String::new(),
            state_reasons: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
        };
        store::upsert_share(&db, &live.org_id, &row)?;
        shares_changed = true;
        handle.log(format!("share {}: created", share.name));
        step(handle, &mut done);
    }

    let mut targets_changed = false;
    // The catalog's own rules, applied to an imported row BEFORE it is
    // written. Without this a target whose transport this node cannot serve
    // (iSER on a node with no `ib_isert`) got past the preview and failed
    // inside `apply_one` - after every row of the document was already in the
    // database, taking the whole import job down with a message about one
    // target. Judged once here: the probe is the same one the wizard is
    // judged against.
    // Injected for the same reason `live` is: probing means `modprobe`
    // listings and a `zfs list`, so a test on a machine with neither would see
    // "this node cannot serve NVMe-oF" and every target refused before the
    // loop got anywhere.
    let block_caps = if let Some(caps) = block_caps {
        caps
    } else if document.targets.is_empty() {
        Default::default()
    } else {
        let features = super::environment::cached_or_probe(&db)
            .await
            .map(|e| e.features)
            .unwrap_or_default();
        let datasets = super::datasets::list("").await.unwrap_or_default();
        super::targets::capabilities(&features, &datasets, &[])
    };
    // Read ONCE and grown as rows land, not re-read per document target: the
    // list only changes here, and the query was inside the loop - O(n²)
    // database reads for a document with n targets. Every target of the node
    // is judged against, another organisation's without its name
    // (`targets::seen_by`), so neither a refusal nor the host-collision
    // report below names it.
    let mut imported = super::targets::seen_by(
        store::list_targets(&db).unwrap_or_default(),
        &store::target_owners(&db).unwrap_or_default(),
        &live.org_id,
    );
    for target in &document.targets {
        if action_of("target", &target.name) != "create" {
            handle.log(format!("target {}: skipped", target.name));
            step(handle, &mut done);
            continue;
        }
        let now = store::now();
        // An authenticated target has no secret in the export, so it comes
        // back DISABLED. Enabling it with an empty secret would turn a target
        // that used to require CHAP into one that requires nothing (§5.8).
        let authenticated = target.auth_method != "none";
        // §5.5(a): a portal on EVERY interface is a deliberate decision, and
        // the decision that was taken belongs to the node the document came
        // from. On this node "every interface" is a different set of networks
        // - quite possibly including the LAN - so the target arrives DISABLED
        // and an admin picks an interface and enables it, exactly the way an
        // authenticated one waits for its secret. Importing it enabled would
        // hand a raw disk to every network of this node on the strength of a
        // decision nobody took here.
        let all_interfaces = target.portals.iter().any(|p| p.interface.is_empty());
        let row = store::TargetRow {
            target_id: uuid::Uuid::now_v7().to_string(),
            name: target.name.clone(),
            protocol: target.protocol.clone(),
            wwn: target.wwn.clone(),
            enabled: target.enabled && !authenticated && !all_interfaces,
            luns: target.luns.clone(),
            portals: target.portals.clone(),
            port_groups: target.port_groups.clone(),
            initiators: target.initiators.clone(),
            // Only the descriptions of listed initiators, judged by the same
            // rule as a save: an edited document cannot smuggle in text the
            // editor would refuse. What the import changes is said in the
            // job log (critic wave 12, MINOR 14) - the one place §4.1's
            // "refused, not dropped" does not hold.
            initiator_descriptions: {
                let (kept, notes) = imported_descriptions(&target.name, &target.initiators, &target.initiator_descriptions);
                for note in notes {
                    handle.log(note);
                }
                kept
            },
            allowlist_mode: target.allowlist_mode.unwrap_or(!target.initiators.is_empty()),
            // An import is never a deliberate open: a kernel that holds an
            // allowlist for this WWN keeps refusing the apply until an admin
            // opens the target on purpose.
            open_confirmed: false,
            auth_method: target.auth_method.clone(),
            auth_username: target.auth_username.clone(),
            auth_secret: String::new(),
            auth_mutual_username: target.auth_mutual_username.clone(),
            auth_mutual_secret: String::new(),
            dhchap_hash: target.dhchap_hash.clone(),
            dhchap_dhgroup: target.dhchap_dhgroup.clone(),
            state: "disabled".to_string(),
            state_detail: if authenticated {
                "the authentication secret has to be entered again after an import".to_string()
            } else if all_interfaces {
                "this target was exported on every interface (0.0.0.0) - pick an interface \
                 of this node before enabling it"
                    .to_string()
            } else {
                String::new()
            },
            // The same two reasons as codes, which the row keeps while it
            // stays disabled (`targets::target_state` carries both).
            state_reasons: if authenticated {
                vec![super::disks::coded_reason("import_secret_needed", &[])]
            } else if all_interfaces {
                vec![super::disks::coded_reason("import_all_interfaces", &[])]
            } else {
                Vec::new()
            },
            created_at: now.clone(),
            updated_at: now,
        };
        // `confirm_all_interfaces` is true because that decision is re-taken
        // above by importing such a target DISABLED - §5.5(a) is enforced by
        // the row arriving switched off, not by refusing to describe it.
        // The catalog's own rules, on the two attributes an import copies
        // verbatim from a file somebody may have edited.
        //
        // `validate_options` runs on the next line, but it renders the spec
        // with PLACEHOLDER credentials, and a host with no key skips the
        // hash/DH-group rules entirely (`validate_nvmet`) - so an imported
        // `dhchap_hash: "sha1"` sailed through here and became a row that
        // failed at APPLY, as a catalog string in a job log, instead of "not
        // imported - …" at the moment the row was created. That is the
        // principle `host_allowlist_conflict` is built on, applied to the one
        // other field an import takes on trust.
        let bad_dhchap = (row.protocol == "nvmet"
            && !row.dhchap_hash.is_empty()
            && !tentanas_helper::block::DHCHAP_HASHES.contains(&row.dhchap_hash.as_str()))
            .then(|| format!("'{}' is not a DH-HMAC-CHAP hash nvmet accepts", row.dhchap_hash))
            .or_else(|| {
                (row.protocol == "nvmet"
                    && !row.dhchap_dhgroup.is_empty()
                    && !tentanas_helper::block::DHCHAP_DHGROUPS
                        .contains(&row.dhchap_dhgroup.as_str()))
                .then(|| {
                    format!(
                        "'{}' is not a DH-HMAC-CHAP DH group nvmet accepts",
                        row.dhchap_dhgroup
                    )
                })
            });
        if let Some(reason) = bad_dhchap {
            handle.log(format!("target {}: not imported - {reason}", target.name));
            step(handle, &mut done);
            continue;
        }
        if let Err(e) = super::targets::validate_options(&row, &imported, &block_caps, true) {
            handle.log(format!("target {}: not imported - {e}", target.name));
            step(handle, &mut done);
            continue;
        }
        store::upsert_target(&db, &live.org_id, &row)?;
        imported.push(row.clone());
        targets_changed = true;
        handle.log(format!(
            "target {}: created{}",
            target.name,
            if authenticated {
                " (disabled until its secret is set)"
            } else if all_interfaces {
                " (disabled - it was exported on every interface; pick one on this node)"
            } else {
                ""
            }
        ));
        step(handle, &mut done);
    }

    // Host-object collisions among the rows this node now holds, reported ONCE
    // and only after every row has landed.
    //
    // Reported, not refused: none of these rows is in the kernel yet, so the
    // node would take every one of these saves and it is the second APPLY that
    // fails. Refusing here would break the property that lets a second check
    // exist beside `block::host_verdict` at all.
    //
    // AFTER the loop, and over the whole set, because the per-row version was
    // ORDER-DEPENDENT: an exported row carries no secret (§5.8 cannot carry
    // one), the save-time check skips a keyless `dhchap` sibling on purpose,
    // and so the pair was announced only when the authenticated row happened
    // to be written second. In the other order - the one an export of that
    // same pair produces - the import said nothing at all.
    for (name, warning) in super::targets::host_conflicts_in(&imported) {
        handle.log(format!("target {name}: {warning}"));
    }

    for (task, label, rows) in [
        (store::PoolTask::Scrub, "scrub", &document.schedules.scrub),
        (store::PoolTask::Trim, "trim", &document.schedules.trim),
    ] {
        for row in rows {
            let next = row
                .enabled
                .then(|| super::scheduler::next_run_utc(&row.schedule, chrono::Local::now()))
                .flatten();
            store::set_pool_schedule(&db, task, &row.pool, row.enabled, &row.schedule, next.as_deref())?;
            handle.log(format!("{label} schedule for {}: written", row.pool));
            step(handle, &mut done);
        }
    }
    for snapshot in &document.schedules.snapshot {
        // The same §5.10 rule the protocol handler enforces: an imported
        // document is a file somebody may have edited, and a schedule whose
        // retention cannot hold its own protection would take snapshots this
        // node can then never prune.
        if let Some((tier, days)) = super::snapshots::protection_shortfall(snapshot) {
            return Err(anyhow!(
                "snapshot schedule for {}: the '{tier}' retention keeps {days} days, less than the {} days of protection it hands out",
                snapshot.dataset,
                snapshot.protect_days
            ));
        }
        let next = snapshot
            .enabled
            .then(|| super::scheduler::next_run_utc(&snapshot.schedule, chrono::Local::now()))
            .flatten();
        store::upsert_snapshot_schedule(&db, snapshot, next.as_deref())?;
        handle.log(format!("snapshot schedule for {}: written", snapshot.dataset));
        step(handle, &mut done);
    }
    if document.schedules.smart.enabled {
        let now = chrono::Local::now();
        let smart = &document.schedules.smart;
        // The cadences are the document's; the run stamps stay THIS node's
        // (the document's are another node's runs), and a tick that lands
        // meanwhile keeps its own (`store::save_smart_schedule`).
        store::save_smart_schedule(
            &db,
            smart.enabled,
            &smart.short,
            &smart.long,
            super::scheduler::next_run_utc(&smart.short, now),
            super::scheduler::next_run_utc(&smart.long, now),
        )?;
        handle.log("SMART schedule: written");
        step(handle, &mut done);
    }

    // The share apply below is NODE-WIDE and speaks about every tenant's
    // rows; this job is the importing organisation's, so its lines are
    // scoped (`shares::scope_log`). The target apply reaches only this
    // organisation's rows (`targets::apply_for_org`). Owners that cannot be
    // read withhold the log.
    if shares_changed {
        let lines = super::shares::apply(&db, main_db, addon_id, explicit, super::shares::ApplyTrigger::Change).await?;
        match super::shares::foreign_share_markers(&db, &live.org_id) {
            Ok(markers) => {
                for line in super::shares::scope_log(lines, &markers) {
                    handle.log(line);
                }
            }
            Err(e) => handle.log(format!("the share apply log is withheld: {e}")),
        }
    }
    if targets_changed {
        // Only the unauthenticated ones are enabled, so this reconcile puts
        // exactly those into the kernel; the rest wait for their secret.
        let cipher = SettingsCipher::new(&crate::crypto::load_or_create_master_key()?);
        // The importing organisation's rows - an import can create several
        // at once, so there is no single row to scope to - and never another
        // organisation's: an import only ever creates rows of its own, so
        // nothing of anybody else's needs the kernel touched, and the plan
        // of a target it did touch would carry that tenant's backstore
        // names, host NQNs and portals into this job's log. The other rows
        // are not mentioned; leftover kernel objects are swept for the node
        // log (`apply_for_org`).
        for line in super::targets::apply_for_org(&db, &cipher, explicit, None, &live.org_id).await? {
            handle.log(line);
        }
    }
    handle.progress(100);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> ConfigDocument {
        ConfigDocument {
            schema: SCHEMA,
            exported_at: "2026-09-01T14:00:00Z".into(),
            node_id: "helios".into(),
            node_name: "helios".into(),
            pools: vec![
                PoolConfig {
                    name: "tank".into(),
                    guid: "111".into(),
                    layout: "raidz2".into(),
                    disks: vec![
                        DiskRef {
                            path: "/dev/disk/by-id/ata-A".into(),
                            serial: "ZR9AB12K".into(),
                        },
                        DiskRef {
                            path: "/dev/disk/by-id/ata-B".into(),
                            serial: "ZR18AB3F".into(),
                        },
                    ],
                },
                PoolConfig {
                    name: "backup".into(),
                    guid: "222".into(),
                    layout: "mirror".into(),
                    disks: vec![DiskRef {
                        path: "/dev/disk/by-id/ata-C".into(),
                        serial: "GONE1".into(),
                    }],
                },
            ],
            datasets: vec![
                DatasetConfig {
                    name: "tank/projekty".into(),
                    kind: "filesystem".into(),
                    properties: BTreeMap::from([("compression".to_string(), "zstd".to_string())]),
                },
                DatasetConfig {
                    name: "backup/old".into(),
                    kind: "filesystem".into(),
                    properties: BTreeMap::new(),
                },
            ],
            shares: vec![
                ShareConfig {
                    name: "projekty".into(),
                    protocol: "smb".into(),
                    source_path: "/mnt/tank/projekty".into(),
                    enabled: true,
                    fleet_mount: true,
                    smb: Some(NasSmbOptions::default()),
                    nfs: None,
                },
                ShareConfig {
                    name: "archiwum".into(),
                    protocol: "nfs".into(),
                    source_path: "/mnt/tank/backups".into(),
                    enabled: true,
                    fleet_mount: false,
                    smb: None,
                    nfs: Some(NasNfsOptions::default()),
                },
                ShareConfig {
                    name: "elsewhere".into(),
                    protocol: "smb".into(),
                    source_path: "/mnt/other/x".into(),
                    enabled: true,
                    fleet_mount: false,
                    smb: Some(NasSmbOptions::default()),
                    nfs: None,
                },
            ],
            share_users: vec![
                ShareUserConfig {
                    name: "anna".into(),
                    description: String::new(),
                },
                ShareUserConfig {
                    name: "jan".into(),
                    description: String::new(),
                },
            ],
            targets: vec![
                // Authenticated: no secret is in the export, so the import has
                // to bring it back disabled.
                TargetConfig {
                    name: "vm-store".into(),
                    protocol: "iscsi".into(),
                    wwn: "iqn.2026-09.local.tentaflow:helios.vm-store".into(),
                    enabled: true,
                    luns: vec![NasTargetLun {
                        index: 0,
                        source: "tank/vm-store".into(),
                        device_path: "/dev/zvol/tank/vm-store".into(),
                        size_bytes: 2_199_023_255_552,
                        thin: true,
                        uuid: "u1".into(),
                        group_id: 1,
                        source_kind: "zvol".into(),
                    }],
                    portals: vec![NasTargetPortal {
                        interface: "storage0".into(),
                        address: "10.10.0.5".into(),
                        port: 3260,
                        transport: "tcp".into(),
                    }],
                    port_groups: vec![NasTargetPortGroup {
                        group_id: 1,
                        state: "optimized".into(),
                        preferred: false,
                    }],
                    initiators: vec!["iqn.1998-01.com.vmware:esx01".into()],
                    auth_method: "mutual-chap".into(),
                    auth_username: "vmware01".into(),
                    auth_mutual_username: "helios".into(),
                    ..Default::default()
                },
                // Its zvol is not on this node.
                TargetConfig {
                    name: "scratch".into(),
                    protocol: "nvmet".into(),
                    wwn: "nqn.2026-09.local.tentaflow:helios.scratch".into(),
                    enabled: true,
                    luns: vec![NasTargetLun {
                        index: 1,
                        source: "fast/scratch".into(),
                        device_path: "/dev/zvol/fast/scratch".into(),
                        size_bytes: 536_870_912_000,
                        thin: true,
                        uuid: "u2".into(),
                        group_id: 1,
                        source_kind: "zvol".into(),
                    }],
                    portals: vec![NasTargetPortal {
                        interface: "storage0".into(),
                        address: "10.10.0.5".into(),
                        port: 4420,
                        transport: "tcp".into(),
                    }],
                    port_groups: vec![NasTargetPortGroup {
                        group_id: 1,
                        state: "optimized".into(),
                        preferred: false,
                    }],
                    auth_method: "none".into(),
                    ..Default::default()
                },
            ],
            schedules: SchedulesConfig {
                scrub: vec![PoolTaskConfig {
                    pool: "tank".into(),
                    enabled: true,
                    schedule: NasSchedule {
                        every: "weekly".into(),
                        ..Default::default()
                    },
                }],
                snapshot: vec![NasSnapshotSchedule {
                    dataset: "tank/projekty".into(),
                    enabled: true,
                    schedule: NasSchedule {
                        every: "15m".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }],
                trim: Vec::new(),
                smart: NasSmartSchedule {
                    enabled: true,
                    ..Default::default()
                },
            },
        }
    }

    fn find<'a>(items: &'a [NasConfigImportItem], kind: &str, name: &str) -> &'a NasConfigImportItem {
        items
            .iter()
            .find(|i| i.kind == kind && i.name == name)
            .unwrap_or_else(|| panic!("no {kind} '{name}' in the plan"))
    }

    /// Two tenants on one node: an import by org A may put a share on A's
    /// own union, and a share on org B's union is a `conflict` worded exactly
    /// like a path that is on no pool and no array - the plan neither accepts
    /// B's union nor confirms that it exists.
    #[tokio::test]
    async fn an_import_cannot_put_a_share_on_another_organisations_union() {
        use tentanas_helper::elastic::ElasticOwner;
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let org_a = ElasticOwner { org_id: "org-a".into(), addon_id: "nas".into() };
        for (name, owner) in [
            ("alpha", org_a.clone()),
            ("bravo", ElasticOwner { org_id: "org-b".into(), addon_id: "nas".into() }),
        ] {
            let mut spec = super::super::elastic::tests::create_spec(name);
            spec.owner = owner;
            store::elastic_import(&db, &spec, "admin").expect("array");
        }

        let live = live_state(&db, &org_a).await.expect("live");
        assert_eq!(live.array_unions, vec!["/mnt/alpha".to_string()]);

        let planned = |source: &str| {
            let mut doc = document();
            doc.shares[0].name = "wspolny".into();
            doc.shares[0].source_path = source.into();
            let (items, _) = plan(&doc, &live);
            let item = find(&items, "share", "wspolny").clone();
            (item.action, item.detail.replace(source, "<path>"))
        };
        assert_eq!(planned("/mnt/alpha").0, "create", "A's own union");
        let nowhere = planned("/mnt/nothing");
        assert_eq!(nowhere.0, "conflict");
        assert_eq!(planned("/mnt/bravo"), nowhere, "B's union");
        assert_eq!(planned("/mnt/bravo/filmy"), nowhere, "inside B's union");
    }

    /// §5.8: the export carries the targets and NEVER a CHAP secret. The
    /// document has no field to put one in, which is the point - there is no
    /// way to write one by accident.
    #[test]
    fn the_export_carries_a_target_without_any_way_to_carry_its_secret() {
        let doc = document();
        let json = serde_json::to_string_pretty(&doc).expect("encode");
        assert!(json.contains("\"vm-store\""), "the target is in the export");
        assert!(
            json.contains("\"mutual-chap\""),
            "the method is in the export"
        );
        assert!(
            json.contains("\"vmware01\""),
            "the user name is in the export"
        );
        // Not "the value is absent" - the words themselves are absent, so a
        // future field cannot smuggle one in unnoticed.
        for forbidden in ["secret", "password", "dhchap_key", "auth_secret"] {
            assert!(!json.contains(forbidden), "'{forbidden}' is in the export:\n{json}");
        }
        // And it survives the round trip the import reads it back with.
        let back = parse(&json).expect("parse");
        assert_eq!(back.targets.len(), 2);
        assert_eq!(back.targets[0].auth_method, "mutual-chap");
        assert_eq!(back.targets[0].port_groups[0].state, "optimized");

        // A document written before targets existed is still readable: the
        // field is defaulted, not schema-bumped.
        let mut older = serde_json::to_value(&doc).expect("encode");
        older.as_object_mut().expect("object").remove("targets");
        let older: ConfigDocument =
            serde_json::from_value(older).expect("a pre-N3 export still parses");
        assert!(older.targets.is_empty());
    }
}
