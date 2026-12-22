// =============================================================================
// File: tentanas/fleet.rs - the node list of the header (plan-02 §4). Every
//       node publishes a one-row summary of itself into the instance's
//       `addon_config` under `__nas_summary/<node_id>`; the rows travel with
//       the instance's config partition exactly like the platform's
//       `__node_status/<node_id>` rows, so the node that shows the dashboard
//       answers `NodesListRequest` from its own DB - no round trip to each
//       node, and an offline node still shows its last known state.
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tentaflow_protocol::tentanas::{NasDisk, NasNodeInfo};
use tentanas_helper::elastic::data_branch_path;

use crate::addon::native_apps::NODE_STATUS_KEY_PREFIX;
use crate::db::DbPool;
use crate::dispatch::HandlerContext;

pub const SUMMARY_KEY_PREFIX: &str = "__nas_summary/";

/// What one node says about itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeSummary {
    pub health: String,
    pub os_name: String,
    pub zfs_version: Option<String>,
    pub elevation_mode: String,
    pub disks_total: u32,
    pub disks_warning: u32,
    pub pools_total: u32,
    pub shares_total: u32,
    pub alerts_active: u32,
    pub capacity_bytes: u64,
    pub used_bytes: u64,
    pub updated_at: String,
    /// Short capability labels for the fleet "Funkcje" column. Defaulted so a
    /// summary written by an older build of this app still deserializes
    /// instead of dropping the whole row back to "unknown".
    #[serde(default)]
    pub features: Vec<String>,
    /// Installed RAM and the node's uptime at `updated_at`. Defaulted for the
    /// same reason as `features`.
    #[serde(default)]
    pub ram_bytes: u64,
    #[serde(default)]
    pub uptime_secs: u64,
    /// Disks whose health is 'critical', counted APART from `disks_warning`.
    /// The two used to be one number, so a node that had LOST a disk published
    /// it as a warning while `health` beside it already said 'critical' - and
    /// the chip that reads the count, not the grade, said "warning" too.
    /// `disks_warning` therefore keeps counting warnings only: the two are
    /// read side by side, never one minus the other.
    #[serde(default)]
    pub disks_critical: u32,
    /// Elastic Arrays, counted BESIDE `pools_total` rather than folded into
    /// it - a node whose only storage is an array reported zero pools, and
    /// the two kinds of storage are answered by different tools with
    /// different vocabularies.
    ///
    /// ALWAYS 0 in a PUBLISHED summary, like the array share of the two byte
    /// figures: an array belongs to one organisation and this row is read by
    /// every tenant of every node, so counting arrays here told each tenant
    /// how many arrays the others had and how big they were. The asking
    /// tenant's own arrays are added to THIS node's row at read time
    /// (`scope_local_arrays`). Kept as a field so an older build's row still
    /// deserializes.
    #[serde(default)]
    pub arrays_total: u32,
    /// Arrays left OUT of `capacity_bytes` and `used_bytes` because this node
    /// could not measure them. Non-zero means the two byte figures are
    /// PARTIAL, and the row says so instead of presenting a total that is
    /// quietly missing a disk shelf. Per tenant, like `arrays_total`.
    #[serde(default)]
    pub arrays_unmeasured: u32,
    /// Until when the mode-B channel is armed, at `updated_at`
    /// (`NasNodeInfo::armed_until`). Node hardware state, like
    /// `elevation_mode`, so every tenant may read it. Defaulted for a row an
    /// older build wrote.
    #[serde(default)]
    pub armed_until: Option<String>,
    /// The node runs TentaNas as a console for the others' storage
    /// (`native_apps::console_only_node`): it has no disks, shares or
    /// targets, so no node lists it. Carried by this replicated row rather
    /// than by the mesh roster because an offline phone still has to stay
    /// off every list. Defaulted for a row an older build wrote.
    #[serde(default)]
    pub console: bool,
}

/// The capability labels of a node, from the same feature probe the
/// Environment tab shows - the fleet column is a summary of that table, not a
/// second opinion about what is installed. Only working features are listed:
/// a column of things the node cannot do is noise.
fn feature_labels(env: Option<&tentaflow_protocol::tentanas::NasEnvironment>) -> Vec<String> {
    let Some(env) = env else {
        return Vec::new();
    };
    env.features
        .iter()
        .filter(|f| f.status == "ok")
        .filter_map(|f| {
            let label = match f.id.as_str() {
                "zfs" => "OpenZFS",
                "samba" => "SMB",
                "nfs" => "NFS",
                "smartmontools" => "SMART",
                "nvme-cli" => "NVMe",
                "iscsi" => "iSCSI",
                "nvmet" => "NVMe-oF",
                "ledmon" => "LED",
                "mdadm" => "MD RAID",
                // A feature the probe grew without a label here is skipped
                // rather than shown by its internal id.
                _ => return None,
            };
            // The version is part of the label where it decides what the node
            // can do at all ("OpenZFS 2.3.1" - RAIDZ expansion or not).
            Some(match (f.id.as_str(), f.version.as_deref()) {
                ("zfs", Some(v)) => format!("{label} {v}"),
                _ => label.to_string(),
            })
        })
        .collect()
}

/// What a set of Elastic Arrays adds to the fleet row's two byte figures.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ArrayBytes {
    capacity: u64,
    used: u64,
    /// Arrays counted in NEITHER figure because nothing measured them.
    unmeasured: u32,
}

/// The branch directories of one array's DATA disks - the same paths
/// `elastic::branch_to_protocol` files its measurements under, so the fleet
/// row and the array's own screen cannot disagree about which filesystem a
/// branch is.
fn data_branch_paths(array: &super::elastic::ElasticArrayRow) -> Vec<String> {
    array
        .data()
        .map(|b| data_branch_path(&array.name, &b.name))
        .collect()
}

/// Size and used bytes of every MOUNTPOINT one `df` printed.
///
/// Keyed by the mountpoint df reports (`--output=target`) and NOT by the path
/// it was handed, because that difference is the whole defence: a branch that
/// is not mounted makes df answer for the filesystem holding its empty
/// directory (`/`), so the branch's own path is simply absent from this map
/// and its array drops out of the totals instead of being credited with the
/// root filesystem's bytes.
fn parse_df(text: &str) -> BTreeMap<String, (u64, u64)> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [size, used, target] = fields.as_slice() else {
                return None;
            };
            Some((
                (*target).to_string(),
                (size.parse().ok()?, used.parse().ok()?),
            ))
        })
        .collect()
}

/// One `df` for every data branch of every array on the node.
///
/// ONE process for the whole node, not one per array: the row's single
/// `zpool list` is its whole budget and df takes as many paths as it is
/// given, so the node's arrays cost one more process, never one each. The
/// privileged `ElasticInspect` the Pools tab uses is the expensive answer to
/// the same question - a helper round trip, an elevation channel and a 30 s
/// timeout PER ARRAY - which a row published every minute must not pay.
async fn branch_usage(arrays: &[super::elastic::ElasticArrayRow]) -> BTreeMap<String, (u64, u64)> {
    let paths: Vec<String> = arrays.iter().flat_map(data_branch_paths).collect();
    if paths.is_empty() {
        return BTreeMap::new();
    }
    let mut args = vec!["-B1", "--output=size,used,target"];
    args.extend(paths.iter().map(String::as_str));
    // The exit code is not the verdict: df exits non-zero when ONE of the
    // paths is gone and still prints every row it did read, and a row it did
    // not print costs exactly its own array (`array_bytes`).
    match super::broker::run_unprivileged("df", &args, Duration::from_secs(10)).await {
        Ok(out) => parse_df(&out.stdout),
        Err(e) => {
            tracing::debug!("tentanas: df for array capacity failed: {e}");
            BTreeMap::new()
        }
    }
}

/// One array's (capacity, used), ALL OR NOTHING: `None` unless every data
/// branch was measured.
///
/// Capacity is the DATA branches and nothing else - parity adds no capacity
/// and the cache is a staging area - and it is summed PER BRANCH, never off
/// the union mount: MEASURED (2026-09-06, mergerfs 2.42.0) `df` on a union
/// reports ONE branch, so a union reading would understate a three-disk array
/// by two thirds and look plausible doing it (see `elastic::to_protocol`).
///
/// An array whose every data branch was measured goes into BOTH figures; one
/// with a single branch missing goes into neither. Capacity is not the safer
/// half of that pair to keep: capacity without usage understates how full the
/// node is, which is the defect this pairing exists to prevent.
fn one_array_bytes(
    array: &super::elastic::ElasticArrayRow,
    measured: &BTreeMap<String, (u64, u64)>,
) -> Option<(u64, u64)> {
    let branches = data_branch_paths(array);
    if branches.is_empty() {
        return None;
    }
    branches.iter().try_fold((0u64, 0u64), |(cap, used), path| {
        measured
            .get(path)
            .map(|(size, branch_used)| (cap + size, used + branch_used))
    })
}

/// Sums `readings` - one entry per array, `None` for an array nobody
/// measured - into the row's figures.
fn sum_arrays<'a>(readings: impl IntoIterator<Item = Option<&'a (u64, u64)>>) -> ArrayBytes {
    let mut out = ArrayBytes::default();
    for reading in readings {
        match reading {
            Some((cap, used)) => {
                out.capacity += cap;
                out.used += used;
            }
            None => out.unmeasured += 1,
        }
    }
    out
}

/// Every array of THIS node by name, with its (capacity, used) from the last
/// published summary's `df`, or `None` when that pass could not measure it.
///
/// Held in the process rather than published: it is per array, so per
/// organisation, and the published row is read by every tenant. The read
/// path (`scope_local_arrays`) picks the asking tenant's arrays out of it,
/// which costs no `df` per request - the figures are exactly as fresh as the
/// rest of the row they are added to. Names key it because an array's name is
/// unique on a node (its union is `/mnt/<name>`).
fn local_array_readings() -> &'static parking_lot::RwLock<BTreeMap<String, Option<(u64, u64)>>> {
    static READINGS: std::sync::OnceLock<parking_lot::RwLock<BTreeMap<String, Option<(u64, u64)>>>> =
        std::sync::OnceLock::new();
    READINGS.get_or_init(Default::default)
}

/// `used` and `avail` of every pool's ROOT dataset, by pool name, from
/// `zfs list -Hp -d 0 -t filesystem -o name,used,avail`.
///
/// A line that is not three fields, or whose numbers do not parse, is
/// dropped: its pool then has no reading, which `pool_bytes` counts as
/// nothing rather than as a guess.
fn parse_root_datasets(text: &str) -> BTreeMap<String, (u64, u64)> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').map(str::trim).collect();
            let [name, used, avail] = fields.as_slice() else {
                return None;
            };
            Some(((*name).to_string(), (used.parse().ok()?, avail.parse().ok()?)))
        })
        .collect()
}

/// One `zfs list` for the root dataset of every pool on the node. Depth 0
/// with no dataset named lists exactly the pools' roots, so this costs one
/// process however many pools there are - the same budget as the row's one
/// `zpool list`.
async fn pool_root_usage() -> BTreeMap<String, (u64, u64)> {
    match super::zfs::zfs(&["list", "-Hp", "-d", "0", "-t", "filesystem", "-o", "name,used,avail"]).await {
        Ok(text) => parse_root_datasets(&text),
        Err(e) => {
            tracing::debug!("tentanas: zfs list of pool roots failed: {e}");
            BTreeMap::new()
        }
    }
}

/// The pools' (capacity, used) in the node screen's unit: each pool's root
/// dataset, `used + avail` against `used` - exactly what `pools::assemble`
/// puts into `NasPool::usable_bytes` / `used_bytes` and the n02 capacity
/// tile sums.
///
/// NOT `zpool list`'s SIZE/ALLOC. Those are RAW: parity and padding
/// included, so a 6×8 TB RAIDZ2 reads as ~44 TiB on the fleet card while its
/// own screen says ~29 TiB, and the two screens of one node disagreed by a
/// third (M6). A pool with no root reading contributes nothing to either
/// figure, as it does on the node screen (`root.map_or(0, …)`), so the two
/// screens still agree when one read fails.
fn pool_bytes(pools: &[super::pools::PoolListRow], roots: &BTreeMap<String, (u64, u64)>) -> (u64, u64) {
    pools
        .iter()
        .filter_map(|p| roots.get(&p.name))
        .fold((0, 0), |(cap, used), (root_used, avail)| (cap + root_used + avail, used + root_used))
}

/// Warnings and failures of the node's disks, counted APART. `health` below
/// already tells the two states apart; one shared counter beside it let a
/// dead disk travel to the fleet row as a warning.
pub(super) fn disk_counts(disks: &[NasDisk]) -> (u32, u32) {
    let count = |grade: &str| disks.iter().filter(|d| d.health == grade).count() as u32;
    (count("warning"), count("critical"))
}

pub async fn local_summary(db: &DbPool) -> NodeSummary {
    let (disks, _) = super::disks::answered_for();
    let env = super::environment::cached_or_probe(db).await.ok();
    let (disks_warning, disks_critical) = disk_counts(&disks);
    // Elastic Arrays are storage this node serves, but each belongs to ONE
    // organisation, so they are measured here and NOT published: which
    // filesystems they are comes from the node's own rows, how full they are
    // from one `df` over those branches, and the result waits in the process
    // for `scope_local_arrays` to add the asking tenant's own to its row.
    let arrays = super::db::elastic_arrays_all(db).unwrap_or_default();
    let measured = branch_usage(&arrays).await;
    *local_array_readings().write() = arrays
        .iter()
        .map(|a| (a.name.clone(), one_array_bytes(a, &measured)))
        .collect();
    // One `zpool list` is enough for the fleet row: the full pool view costs a
    // `zpool status` per pool and the header only needs counts and states.
    let pools = super::pools::list_rows().await.unwrap_or_default();
    let (pool_capacity, pool_used) = if pools.is_empty() {
        (0, 0)
    } else {
        pool_bytes(&pools, &pool_root_usage().await)
    };
    let pool_critical = pools
        .iter()
        .any(|p| matches!(p.state.as_str(), "faulted" | "unavail" | "removed"));
    let pool_warning = pools
        .iter()
        .any(|p| matches!(p.state.as_str(), "degraded" | "offline") || p.capacity_pct >= 80);
    // Shares are NOT counted here (migration 20): each belongs to one
    // organisation and this row is read by every tenant of every node, so a
    // count - or a "warning" caused by one tenant's broken share - would tell
    // the others about it. The asking tenant's own shares, and the warning a
    // share of theirs that the node cannot export deserves, are added to
    // THIS node's row at read time (`scope_local_shares`).
    let health = if disks_critical > 0 || pool_critical {
        "critical"
    } else if disks_warning > 0 || pool_warning {
        "warning"
    } else {
        "ok"
    };
    NodeSummary {
        health: health.to_string(),
        os_name: env.as_ref().map(|e| e.os_name.clone()).unwrap_or_default(),
        zfs_version: env
            .as_ref()
            .and_then(|e| e.features.iter().find(|f| f.id == "zfs"))
            .and_then(|f| f.version.clone()),
        elevation_mode: super::elevation::mode(db).as_str().to_string(),
        disks_total: disks.len() as u32,
        disks_warning,
        pools_total: pools.len() as u32,
        // Per tenant, so never published (see above).
        shares_total: 0,
        // NODE-WIDE alerts only: this row is published into the instance's
        // `addon_config`, which every tenant of every node reads, so it may
        // not count (and thereby reveal) any tenant's own alerts. The asking
        // tenant's figure for THIS node is completed at read time
        // (`scope_local_alerts`).
        alerts_active: super::db::count_open_node_alerts(db).unwrap_or(0),
        // BOTH figures come from the same set, which is the point of them.
        // Capacity used to sum the node's RAW DISKS while used summed the ZFS
        // pools, so the percentage compared a pool's allocation against disks
        // that were never in a pool - every free disk, every system disk and
        // every parity disk made the node look emptier than it was. What is
        // summed is the storage the node actually serves: here its ZFS pools
        // (node hardware, every tenant's to see), and at read time the asking
        // tenant's own measured Elastic Arrays (`scope_local_arrays`). The
        // pools are counted in USABLE bytes, the unit of the node screen
        // (`pool_bytes`), never zpool's raw size.
        capacity_bytes: pool_capacity,
        used_bytes: pool_used,
        features: feature_labels(env.as_ref()),
        // Host facts of the node card's subtitle come from the environment
        // probe, the one source the Environment tab already reads them from.
        // The uptime is a reading, not a clock: it is what the node had at
        // `updated_at`, and the card shows it in days.
        ram_bytes: env.as_ref().map(|e| e.ram_bytes).unwrap_or(0),
        uptime_secs: env.as_ref().map(|e| e.uptime_secs).unwrap_or(0),
        disks_critical,
        // Per tenant, so never published (see the field).
        arrays_total: 0,
        arrays_unmeasured: 0,
        armed_until: super::elevation::armed_until(),
        updated_at: super::db::now(),
        console: false,
    }
}

/// Writes this node's summary row. Best-effort like `record_node_status`.
pub async fn publish_local_summary(main_db: &DbPool, addon_id: &str, db: &DbPool) {
    let summary = local_summary(db).await;
    write_summary(main_db, addon_id, &local_node_key(), &summary);
}

/// Writes the summary of a console-only node: the one fact it publishes is
/// that it is not a NAS node. No timestamp, so every boot writes the same
/// bytes.
pub fn publish_console_summary(main_db: &DbPool, addon_id: &str) {
    let summary = NodeSummary {
        console: true,
        ..NodeSummary::default()
    };
    write_summary(main_db, addon_id, &local_node_key(), &summary);
}

fn local_node_key() -> String {
    crate::sync::runtime::local_node_id().unwrap_or_else(|| "local".to_string())
}

pub(crate) fn write_summary(
    main_db: &DbPool,
    addon_id: &str,
    node_id: &str,
    summary: &NodeSummary,
) {
    let Ok(value) = serde_json::to_string(summary) else {
        return;
    };
    if let Err(e) = crate::db::repository::upsert_addon_config_value(
        main_db,
        addon_id,
        &format!("{SUMMARY_KEY_PREFIX}{node_id}"),
        &value,
        false,
        None,
    ) {
        tracing::warn!("tentanas: summary publish failed: {e}");
    }
}

/// Replaces the local node's published alert figure with the count the
/// asking organisation's alert list shows: node-wide alerts plus its own
/// (`db::count_open_alerts_for_org`, the list's own visibility clause).
///
/// Only the LOCAL row can be completed: this node has its own database and
/// nothing else. A remote node's row keeps the node-wide figure it published,
/// which may undercount the tenant's own alerts there but never counts
/// another tenant's. A failed read keeps the node-wide figure for the same
/// reason.
pub fn scope_local_alerts<'v>(nodes: &mut [NasNodeInfo], db: &DbPool, viewer: impl Into<super::db::OrgViewer<'v>>) {
    let Ok(count) = super::db::count_open_alerts_for_org(db, viewer) else {
        return;
    };
    for node in nodes.iter_mut().filter(|n| n.is_local) {
        node.alerts_active = count;
    }
}

/// Adds the asking organisation's own Elastic Arrays to THIS node's row:
/// their count, and their measured bytes on top of the pools' - the array
/// half of the figures the published summary leaves out.
///
/// The same shape as `scope_local_alerts`, for the same reason: the published
/// row is read by every tenant of every node, so it carries node-wide figures
/// only (pools), and only the local row can be completed, because only this
/// node's database knows whose arrays are whose. A remote row keeps its
/// pools-only figures - it undercounts the tenant's arrays there but never
/// reveals another tenant's. A failed read adds nothing, for the same reason.
///
/// Returns whether the tenant's arrays were counted: false for a caller with
/// no organisation and for a failed read (`scope_local_org_figures`).
pub fn scope_local_arrays(nodes: &mut [NasNodeInfo], db: &DbPool, org_id: &str) -> bool {
    if org_id.is_empty() {
        return false;
    }
    let Ok(own) = super::db::elastic_array_names_of_org(db, org_id) else {
        return false;
    };
    add_own_arrays(nodes, &own, &local_array_readings().read());
    true
}

/// Puts the asking organisation's own shared resources on THIS node's row:
/// its SMB/NFS shares AND its iSCSI/NVMe-oF targets, counted together, and
/// "warning" when one of them is in `error` (a share the node cannot export,
/// or a target it cannot serve, is a node problem the fleet view has to show
/// - for the tenant it belongs to). The Sharing tab lists both kinds and the
/// mockups count them as one figure (n01 "Share 6" = 2×SMB · 2×NFS · iSCSI ·
/// NVMe-oF); counting shares alone left every block target out of the node
/// card, the tab badge and the fleet total.
///
/// The same shape and the same limits as `scope_local_alerts`: the published
/// row carries no such figure at all, only the local row can be completed,
/// and a remote row keeps 0 - it undercounts the tenant's resources there but
/// never reveals another tenant's. A failed read of EITHER table leaves the
/// row as published: half a count is not a count.
///
/// Returns whether both reads succeeded (`scope_local_org_figures`).
pub fn scope_local_shares(nodes: &mut [NasNodeInfo], db: &DbPool, org_id: &str) -> bool {
    let (Ok((shares, share_errors)), Ok((targets, target_errors))) =
        (super::db::share_counts(db, org_id), super::db::target_counts(db, org_id))
    else {
        return false;
    };
    add_own_shares(nodes, shares + targets, share_errors + target_errors);
    true
}

/// Both per-organisation completions of THIS node's row - its arrays and its
/// shares - and the flag that says they happened (`per_org_counted`).
///
/// WHY the flag: a scoped read that fails leaves the published figure, which
/// is 0 for shares and arrays alike, and a 0 on the local row read exactly
/// like "this tenant has none here". The front used `is_local` as "counted",
/// so a database hiccup told a tenant its shares were gone. The flag is set
/// only when BOTH reads succeeded for a caller with an organisation;
/// anything else reads "not counted", like a remote row.
pub fn scope_local_org_figures(nodes: &mut [NasNodeInfo], db: &DbPool, org_id: &str) {
    let arrays = scope_local_arrays(nodes, db, org_id);
    let shares = scope_local_shares(nodes, db, org_id);
    // `scope_local_arrays` already answers false for no organisation.
    mark_local_counted(nodes, arrays && shares);
}

fn mark_local_counted(nodes: &mut [NasNodeInfo], counted: bool) {
    for node in nodes.iter_mut().filter(|n| n.is_local) {
        node.per_org_counted = counted;
    }
}

fn add_own_shares(nodes: &mut [NasNodeInfo], total: u32, errors: u32) {
    for node in nodes.iter_mut().filter(|n| n.is_local) {
        node.shares_total = total;
        if errors > 0 && node.health == "ok" {
            node.health = "warning".to_string();
        }
    }
}

/// `scope_local_arrays` over what it read. An own array missing from the
/// readings (created after the last summary) is unmeasured, never zero bytes.
fn add_own_arrays(
    nodes: &mut [NasNodeInfo],
    own: &std::collections::BTreeSet<String>,
    readings: &BTreeMap<String, Option<(u64, u64)>>,
) {
    let sums = sum_arrays(own.iter().map(|name| readings.get(name).and_then(Option::as_ref)));
    for node in nodes.iter_mut().filter(|n| n.is_local) {
        node.arrays_total = own.len() as u32;
        node.arrays_unmeasured = sums.unmeasured;
        node.capacity_bytes += sums.capacity;
        node.used_bytes += sums.used;
    }
}

fn prefixed_map(db: &DbPool, addon_id: &str, prefix: &str) -> HashMap<String, String> {
    crate::db::repository::list_addon_config_prefixed(db, addon_id, prefix)
        .unwrap_or_default()
        .into_iter()
        .map(|(node, value, _)| (node, value))
        .collect()
}

/// A node's name for the screen - the platform rule
/// (`dispatch::app_route::node_display_name`), which every fleet surface
/// shares with the app platform's own node lists.
pub(crate) fn node_name(ctx: &HandlerContext, node_id: &str) -> String {
    crate::dispatch::app_route::node_display_name(ctx, node_id)
}

/// This node plus every trust-paired peer, each with its instance status
/// and its last published summary. A node whose summary says it is a
/// console (`NodeSummary::console`) is left out.
pub fn nodes(ctx: &HandlerContext, addon_id: &str) -> Vec<NasNodeInfo> {
    let statuses = prefixed_map(&ctx.state.db, addon_id, NODE_STATUS_KEY_PREFIX);
    let summaries = prefixed_map(&ctx.state.db, addon_id, SUMMARY_KEY_PREFIX);
    let local_id = ctx.state.local_node_id.to_string();

    let mut ids: Vec<(String, bool)> = vec![(local_id.clone(), true)];
    if let Some(iroh) = ctx.state.quic_mesh.as_ref() {
        for peer in ctx.state.mesh_peer_store.list() {
            if peer.node_id == local_id || !iroh.is_trusted(&peer.node_id) {
                continue;
            }
            ids.push((peer.node_id.clone(), peer.quic_connected));
        }
    }
    ids.retain(|(node_id, _)| {
        !summaries
            .get(node_id)
            .and_then(|v| serde_json::from_str::<NodeSummary>(v).ok())
            .is_some_and(|s| s.console)
    });

    ids.into_iter()
        .map(|(node_id, online)| {
            let instance_status = statuses
                .get(&node_id)
                .and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok())
                .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(str::to_string))
                .unwrap_or_else(|| "unknown".to_string());
            let s = summaries
                .get(&node_id)
                .and_then(|v| serde_json::from_str::<NodeSummary>(v).ok())
                .unwrap_or_default();
            // This node answers from its own slot, which is exact; a peer's is
            // what its last summary said (republished within a tick of an arm
            // or a disarm, `disks::request_summary_refresh`).
            let armed = if node_id == local_id { super::elevation::armed_until() } else { s.armed_until.clone() };
            NasNodeInfo {
                node_name: node_name(ctx, &node_id),
                is_local: node_id == local_id,
                online,
                instance_status,
                health: if s.updated_at.is_empty() { "unknown".to_string() } else { s.health },
                os_name: s.os_name,
                zfs_version: s.zfs_version,
                elevation_mode: s.elevation_mode,
                disks_total: s.disks_total,
                disks_warning: s.disks_warning,
                pools_total: s.pools_total,
                shares_total: s.shares_total,
                alerts_active: s.alerts_active,
                capacity_bytes: s.capacity_bytes,
                used_bytes: s.used_bytes,
                features: s.features,
                ram_bytes: s.ram_bytes,
                uptime_secs: s.uptime_secs,
                disks_critical: s.disks_critical,
                arrays_total: s.arrays_total,
                arrays_unmeasured: s.arrays_unmeasured,
                // Set by `scope_local_org_figures`, on this node's row only.
                per_org_counted: false,
                armed_until: armed.clone(),
                // Counted here, by the answering node's clock, so the browser
                // never compares an instant with its own (MINOR 11). A peer's
                // instant is judged by this node's clock - nodes of one mesh
                // keep time far closer than an arbitrary browser does.
                armed_secs_left: super::elevation::armed_secs_left(armed.as_deref()),
                updated_at: (!s.updated_at.is_empty()).then_some(s.updated_at),
                node_id,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The published row carries pools only; THIS node's row gets the asking
    /// tenant's own arrays added - their count, their measured bytes, and
    /// how many of them nobody measured - and never another tenant's. A
    /// remote row is left exactly as it was published.
    #[test]
    fn the_local_row_adds_only_the_asking_tenants_arrays() {
        let readings: BTreeMap<String, Option<(u64, u64)>> = [
            ("alpha".to_string(), Some((100, 40))),
            ("alpha-cold".to_string(), None),
            ("bravo".to_string(), Some((9_000, 8_000))),
        ]
        .into_iter()
        .collect();
        let fleet = || {
            vec![
                NasNodeInfo {
                    node_id: "local".into(),
                    is_local: true,
                    capacity_bytes: 1_000,
                    used_bytes: 500,
                    ..Default::default()
                },
                NasNodeInfo {
                    node_id: "peer".into(),
                    capacity_bytes: 7,
                    used_bytes: 3,
                    ..Default::default()
                },
            ]
        };
        let set = |names: &[&str]| -> std::collections::BTreeSet<String> {
            names.iter().map(|n| n.to_string()).collect()
        };
        // `alpha-new` was created after the last summary: unmeasured, not 0 B.
        for (org, own, expected) in [
            ("org-a", set(&["alpha", "alpha-cold", "alpha-new"]), (3, 2, 1_100, 540)),
            ("org-b", set(&["bravo"]), (1, 0, 10_000, 8_500)),
            ("org-c", set(&[]), (0, 0, 1_000, 500)),
        ] {
            let mut nodes = fleet();
            add_own_arrays(&mut nodes, &own, &readings);
            let local = &nodes[0];
            assert_eq!(
                (local.arrays_total, local.arrays_unmeasured, local.capacity_bytes, local.used_bytes),
                expected,
                "{org}"
            );
            let peer = &nodes[1];
            assert_eq!(
                (peer.arrays_total, peer.arrays_unmeasured, peer.capacity_bytes, peer.used_bytes),
                (0, 0, 7, 3),
                "{org}: a remote row is not this node's to complete"
            );
        }
    }
}
