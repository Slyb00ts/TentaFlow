// =============================================================================
// File: tentanas/targets.rs - block export: iSCSI targets and NVMe-oF
//       subsystems (plan-02 §5.5, transports §5.5a, ALUA/ANA from the first
//       version per research R8).
//
// Same shape as shares.rs: `tentanas.db` holds the DESIRED state, `apply`
// rebuilds the whole node from it, and nothing is ever read back out of the
// kernel to decide what should exist. The difference from the file protocols
// is that configfs is EMPTY after a reboot, so `apply` is also the restore -
// §3.4 fixes this app as the only thing that recreates targets, with no
// `targetcli saveconfig` and no `target.service` as a second source of truth.
//
// The rendering itself lives in `tentanas_helper::block`, next to the catalog
// entry that executes it, so the preview this module shows and the tree the
// root side writes come out of one function.
//
// SECURITY MODEL, stated once here because every function below assumes it:
// an IQN/NQN is a string the CLIENT sends about itself. The allowlist is a
// convenience filter and NOT authentication; only (mutual) CHAP and
// DH-HMAC-CHAP authenticate. A block export also hands the client a raw disk
// with no file ACLs on it, and two clients on one LUN without a cluster
// filesystem destroy each other's data. The wizard says all of this; this
// module refuses the cases it can decide on its own (a portal on 0.0.0.0
// without a deliberate confirmation, a zvol two targets would share).
// =============================================================================

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, Result};
use tentaflow_protocol::features::FeatureState;
use tentaflow_protocol::tentanas::{
    NasBlockCapabilities, NasBlockInterface, NasBlockVolume, NasDataset, NasShareService,
    NasShareSession, NasTarget, NasTargetAuth, NasTargetLun, NasTargetPortGroup, NasTargetPortal,
};
use tentanas_helper::block::{
    self, BlockLun, BlockPortGroup, BlockPortal, IscsiAuth, IscsiTargetSpec, NvmetHost,
    NvmetSubsystemSpec,
};
use tentanas_helper::HelperCommand;
use zeroize::Zeroizing;

use super::db::{self as store, TargetRow};
use super::CodedText;
use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::profiling::collectors::elevation::ElevationToken;

const APPLY_TIMEOUT: Duration = Duration::from_secs(120);

/// The `Nazwa` column of n12 becomes the last component of the IQN/NQN, so it
/// has to survive being a configfs directory name: lowercase letters, digits,
/// `-` and `.`.
const NAME_MAX: usize = 64;

/// The naming authority of the WWNs this node generates. `iqn.`/`nqn.` +
/// `<year>-<month>` + a reverse domain is what both specifications ask for;
/// the app owns `tentaflow.local` because a node cannot know the operator's
/// domain and a made-up one would collide with a real company's.
const WWN_AUTHORITY: &str = "2026-09.local.tentaflow";

/// Where a kernel keeps the configuration it was built with, when it keeps it
/// at all. Reading either is unprivileged.
const KCONFIG_PATHS: &[&str] = &["/proc/config.gz", "/boot/config"];

// =============================================================================
// What this node can serve
// =============================================================================

/// The verdict of one `CONFIG_*` line, or None when the file does not mention
/// the symbol at all.
fn kconfig_verdict(text: &str, symbol: &str) -> Option<bool> {
    for line in text.lines() {
        let line = line.trim();
        if line == format!("{symbol}=y") || line == format!("{symbol}=m") {
            return Some(true);
        }
        if line == format!("# {symbol} is not set") {
            return Some(false);
        }
    }
    None
}

/// This kernel's build configuration, from whichever place it publishes it.
///
/// `/proc/config.gz` (CONFIG_IKCONFIG_PROC) is the authoritative one - it comes
/// from the running kernel rather than from a file some distribution may or may
/// not install - so it is read FIRST and it is gzip, which is why `flate2` is
/// used here. Arch and its derivatives ship only this one; Debian and Fedora
/// ship only `/boot/config-<release>`.
fn kernel_config() -> Option<(String, String)> {
    let release = super::rdma::kernel_release();
    for path in KCONFIG_PATHS {
        if *path == "/proc/config.gz" {
            let Ok(raw) = std::fs::read(path) else {
                continue;
            };
            let mut text = String::new();
            if std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&raw[..]), &mut text)
                .is_ok()
                && !text.is_empty()
            {
                return Some((path.to_string(), text));
            }
            continue;
        }
        let candidates = if release.is_empty() {
            vec![path.to_string()]
        } else {
            vec![format!("{path}-{release}"), path.to_string()]
        };
        for candidate in candidates {
            if let Ok(text) = std::fs::read_to_string(&candidate) {
                return Some((candidate, text));
            }
        }
    }
    None
}

/// Whether this kernel has `CONFIG_NVME_TARGET_AUTH`, and the sentence the
/// Environment row shows when it does not.
///
/// TRAP: there is no unprivileged RUNTIME probe for this. nvmet only grows
/// `hosts/<nqn>/dhchap_key` INSIDE a host object, and creating one needs root,
/// so a read-only check cannot see the attribute. The kernel's own build
/// configuration is the honest source - and when the kernel publishes none at
/// all, the answer is "unknown", which the UI shows as such instead of
/// guessing that the feature is there.
/// The Environment row id of the DH-HMAC-CHAP probe (n16, §5.5).
pub const DHCHAP_FEATURE_ID: &str = "dhchap";

pub fn dhchap_support() -> (bool, CodedText) {
    match kernel_config() {
        Some((path, text)) => {
            let at = [("path", path.clone())];
            match kconfig_verdict(&text, "CONFIG_NVME_TARGET_AUTH") {
                Some(true) => (
                    true,
                    CodedText::new(
                        "dhchap_available",
                        &at,
                        format!("CONFIG_NVME_TARGET_AUTH in {path} - DH-HMAC-CHAP available"),
                    ),
                ),
                Some(false) => (
                    false,
                    CodedText::new(
                        "dhchap_not_built",
                        &at,
                        format!("this kernel was built without CONFIG_NVME_TARGET_AUTH ({path})"),
                    ),
                ),
                None => (
                    false,
                    CodedText::new(
                        "dhchap_not_mentioned",
                        &at,
                        format!("{path} does not mention CONFIG_NVME_TARGET_AUTH"),
                    ),
                ),
            }
        }
        None => (
            false,
            CodedText::new(
                "kernel_config_missing",
                &[],
                "this kernel publishes no configuration (no /proc/config.gz, no /boot/config-*), \
                 so DH-HMAC-CHAP support cannot be confirmed - the wizard does not offer what it \
                 cannot confirm",
            ),
        ),
    }
}

/// Whether the module that carries iSER on the target side is available.
/// `ib_isert` is what turns the `iser` attribute of a portal into something
/// the kernel accepts.
fn iser_module() -> bool {
    super::rdma::module_loaded("ib_isert") || super::rdma::module_in_tree("ib_isert")
}

fn nvmet_rdma_module() -> bool {
    super::rdma::module_loaded("nvmet_rdma") || super::rdma::module_in_tree("nvmet-rdma")
}

/// The kernel modules each block protocol needs, in load order.
///
/// Delegated to the HELPER's list, which is the one `modprobe` actually runs,
/// so the question this side asks ("are these modules in the kernel's tree?")
/// and the answer the root side gives ("these are the modules I loaded")
/// cannot drift apart. Two copies of this list with nothing pinning them
/// together is how a node ends up judged appliable on one module set while the
/// apply loads another - round 3's cold-boot blocker, arriving by a different
/// door.
pub fn modules_for(protocol: &str) -> &'static [&'static str] {
    block::modules_for(protocol)
}

/// Whether this node can serve a block protocol, and why not when it cannot.
///
/// Asked of the KERNEL, never of `targetcli`/`nvmetcli`. This app talks to
/// configfs directly and its catalog has no entry that runs either tool
/// (there is a test pinning that), so gating the feature on those binaries
/// would refuse a node whose LIO works perfectly and demand a package §3.4
/// does not want installed. What matters is: the configfs tree is already
/// there, or the modules exist and can be loaded.
/// The whole decision, as a pure function of the two facts it is made of, so
/// the cold-boot case can be pinned by a test on any host.
///
/// The second disjunct is the one that matters and the one that was missing:
/// `can_serve(false, 0)` - "configfs is NOT there and every module this
/// protocol needs exists in the kernel's tree" - is exactly a node that has
/// just rebooted, and it has to answer YES. Answering no closes a loop with no
/// entrance, because the only thing that ever loads those modules is an apply,
/// and an apply only reaches a target this answered yes for.
fn can_serve(configfs_present: bool, missing_modules: usize) -> bool {
    configfs_present || missing_modules == 0
}

pub fn kernel_support(protocol: &str) -> (bool, CodedText) {
    // FIRST, before the configfs check: an unknown protocol used to fall
    // through to LIO's tree, which exists on any node that ever served iSCSI -
    // so "is `tentanas-nonsense` supported?" answered yes. An empty module
    // list would then also read as "nothing is missing" in `can_serve`.
    let modules = modules_for(protocol);
    if modules.is_empty() {
        return (
            false,
            CodedText::new(
                "protocol_unknown",
                &[("protocol", protocol.to_string())],
                format!("'{protocol}' is not a block protocol this node serves"),
            ),
        );
    }
    let root = if protocol == "nvmet" {
        block::NVMET_CONFIGFS
    } else {
        block::TARGET_CONFIGFS
    };
    if Path::new(root).is_dir() {
        return (true, CodedText::new("configfs_present", &[("path", root.to_string())], format!("{root} present")));
    }
    let missing: Vec<&str> = modules
        .iter()
        .copied()
        .filter(|m| !super::rdma::module_loaded(m) && !super::rdma::module_in_tree(m))
        .collect();
    if can_serve(false, missing.len()) {
        // Not loaded yet, and nothing else on this node will load them: no
        // `target.service`, by §3.4. The apply does it through the catalog.
        return (
            true,
            CodedText::new(
                "modules_available",
                &[("modules", modules.join(", "))],
                format!("{} available, loaded on the first target", modules.join(", ")),
            ),
        );
    }
    (
        false,
        CodedText::new(
            "modules_missing",
            &[("modules", missing.join(", ")), ("protocol", protocol.to_string())],
            format!(
                "this kernel has no {} - the {protocol} target is not built for it",
                missing.join(", ")
            ),
        ),
    )
}

/// Replaces the generic feature probe's answer for the `iscsi` and `nvmet`
/// rows of the Environment tab (n16).
///
/// WHY: the generic probe decides on a BINARY (`targetcli`, `nvmetcli`), and
/// this app runs neither - it writes configfs itself, and the catalog has a
/// test pinning that no entry ever calls those tools. A node with a working LIO
/// and no `targetcli-fb` package would otherwise read as "missing" and the
/// wizard would demand a package §3.4 does not want. The kernel is the honest
/// source, so it is the one asked.
///
/// The nvmet row also carries the DH-HMAC-CHAP verdict, which is where §5.5
/// asks for it ("sonda w Środowisku"), and the iSCSI row carries the iSER
/// module state (§5.5a).
pub fn refine(feature: &mut FeatureState) {
    refine_coded(feature);
}

/// `refine`, answering the row's detail as codes too
/// (`NasEnvironment::feature_reasons`): the same codes the wizard words for
/// `NasBlockCapabilities`, plus the transport module's state.
pub fn refine_coded(feature: &mut FeatureState) -> Vec<tentaflow_protocol::tentanas::NasHealthReason> {
    // Nothing is installable for any of these rows: the modules come with the
    // kernel, the build option comes with the kernel, and the userspace tools
    // are exactly what this app does not use.
    feature.version = None;
    feature.binaries = Vec::new();
    feature.packages = Vec::new();

    // DH-HMAC-CHAP is its own row (n16, §5.5), because it is its own
    // question: not "is nvmet here" but "can this kernel authenticate the
    // hosts that connect to it". It has no module and no binary - the answer
    // is a build option - so it never reads `kernel_support`.
    //
    // `missing_module` is the status for "no" because that is the vocabulary
    // n16's chip understands, and it is honest: what is missing IS in the
    // kernel build. `dhchap_support` already carries the distinction between
    // "built without it" and "this kernel publishes no configuration at all",
    // and the detail string says which.
    if feature.id == DHCHAP_FEATURE_ID {
        let (ok, detail) = dhchap_support();
        feature.status = if ok { "ok" } else { "missing_module" }.to_string();
        feature.detail = detail.text;
        feature.kernel_module = None;
        return detail.reasons;
    }

    let (ok, detail) = kernel_support(&feature.id);
    let (module, available) = if feature.id == "nvmet" {
        ("nvmet-rdma", nvmet_rdma_module())
    } else {
        ("ib_isert", iser_module())
    };
    let transport = CodedText::new(
        if available { "module_on_demand" } else { "module_absent" },
        &[("module", module.to_string())],
        format!("{module} {}", module_state(available)),
    );
    let detail = detail.and(transport);
    feature.status = if ok { "ok" } else { "missing_module" }.to_string();
    feature.detail = detail.text;
    feature.kernel_module = modules_for(&feature.id).first().map(|m| m.to_string());
    detail.reasons
}

fn module_state(available: bool) -> &'static str {
    if available {
        "available"
    } else {
        "not in this kernel's module tree"
    }
}

fn feature_detail(features: &[FeatureState], id: &str) -> String {
    features
        .iter()
        .find(|f| f.id == id)
        .map(|f| f.detail.clone())
        .unwrap_or_default()
}

pub const RDMA_NO_DEVICE: &str = "target_rdma_no_device";

/// An RDMA transport (iSER, NVMe-oF over RDMA) on an address that no RDMA
/// device holds, refused BEFORE anything is written: the kernel refuses it
/// anyway - MEASURED on rig11 2026-09-27, the nvmet port link and the
/// `iser = 1` write both fail with `ENODEV` - and it would do so after the
/// zvol and the TPG already exist. The every-interface portal (`0.0.0.0`)
/// and an address the picker does not list are left to the other rules.
///
/// "No RDMA device" is asked of the interface's `rdma_device`, which
/// `interfaces` resolves through the stacking too: a VLAN over a RoCE NIC
/// and a bond of RoCE NICs have one (`rdma::netdev_devices`, from the
/// kernel's GID table - critic RDMA r2, MINOR 4), so they are not refused.
pub fn rdma_portal_refusal(
    portal: &NasTargetPortal,
    interfaces: &[NasBlockInterface],
) -> Option<super::refusal::Refusal> {
    if !matches!(portal.transport.as_str(), "iser" | "rdma") || portal.address == "0.0.0.0" {
        return None;
    }
    let listed = interfaces.iter().find(|i| i.address == portal.address)?;
    if !listed.rdma_device.is_empty() {
        return None;
    }
    Some(
        super::refusal::Refusal::bad_request(
            RDMA_NO_DEVICE,
            format!(
                "{} has no RDMA device, and the kernel refuses an RDMA listener on {} (ENODEV)",
                listed.name, portal.address
            ),
        )
        .param("interface", &listed.name)
        .param("address", &portal.address),
    )
}

/// The interfaces the portal picker offers (n14 step 2).
///
/// `shared` marks the one carrying the default route: that is the LAN, and a
/// target without authentication on it is reachable from wherever the LAN
/// reaches - which is the warning §5.5(c) asks for. It is computed here, from
/// the routing table, rather than guessed from a name.
pub fn interfaces() -> Vec<NasBlockInterface> {
    // The device carrying each netdev, a VLAN or a bond on a RoCE NIC
    // included (`rdma::netdev_devices`, critic RDMA r2 MINOR 4) - the map
    // the device list was built with, not a second sysfs walk (r3 MINOR 1),
    // and without `probe`'s `rpcrdma` module questions, which nothing here
    // asks.
    let (devices, carried) = super::rdma::devices_with_netdevs();
    // Any port state: "no device here" is what the kernel refuses (ENODEV,
    // measured), a DOWN port is only a link nobody reaches yet.
    let device_of = |netdev: &str| carried.get(netdev).cloned().unwrap_or_default();
    let active = |netdev: &str| {
        carried
            .get(netdev)
            .is_some_and(|device| devices.iter().any(|d| &d.device == device && d.active))
    };
    let default_route = default_route_interface();
    let mut out = Vec::new();
    let networks = sysinfo::Networks::new_with_refreshed_list();
    for (name, data) in networks.iter() {
        for net in data.ip_networks() {
            if net.addr.is_loopback() {
                continue;
            }
            // IPv6 is listed and marked UNSUPPORTED rather than dropped. Both
            // kernels can do it (LIO takes `[addr]:port`, nvmet has
            // `addr_adrfam=ipv6`); this slice does not, and a node whose
            // storage network is IPv6-only would otherwise be handed an empty
            // portal picker with no explanation at all.
            let supported = net.addr.is_ipv4();
            out.push(NasBlockInterface {
                rdma: active(name),
                rdma_device: device_of(name),
                shared: default_route.as_deref() == Some(name.as_str()),
                supported,
                name: name.clone(),
                address: net.addr.to_string(),
            });
        }
    }
    out.sort_by(|a, b| (&a.name, &a.address).cmp(&(&b.name, &b.address)));
    out
}

/// THE definition of "the addresses interface `name` holds that a portal can
/// actually bind", in the order the wizard's picker shows them.
///
/// One function, because there used to be two and they disagreed. The drift
/// check compared a portal against the LIST of an interface's addresses (so an
/// alias was correctly not drift), while the update handler took the FIRST
/// address of the first matching entry - and an interface carrying both
/// `10.10.0.9` (the one the target was bound to) and a newly added `10.10.0.5`
/// would therefore pass the drift check and then be silently rewritten onto
/// `10.10.0.5` by the next save, with `prune_iscsi` removing the live portal
/// underneath every initiator logged in on `10.10.0.9`. Two definitions of one
/// fact is what made that possible, so there is one.
///
/// "Bindable" means IPv4 here (`supported`): this slice does not do IPv6
/// portals, and an interface that has only an IPv6 address must resolve to NO
/// address rather than to an empty string that would produce a portal on
/// nothing.
pub fn bindable_addresses(interfaces: &[NasBlockInterface], name: &str) -> Vec<String> {
    interfaces
        .iter()
        .filter(|i| i.name == name && i.supported)
        .map(|i| i.address.clone())
        .collect()
}

/// The address a NEW portal on this interface gets - the first bindable one,
/// which is the one the picker shows next to the interface name. Used by the
/// create path and by an explicit re-pick, and by nothing else: an existing
/// portal keeps the address it was created with until somebody asks for it to
/// move (owner decision 2026-09-04, §5.5).
pub fn primary_address(interfaces: &[NasBlockInterface], name: &str) -> Option<String> {
    bindable_addresses(interfaces, name).into_iter().next()
}

/// The interface of the node's default route, read from `/proc/net/route`:
/// the destination of `00000000` with the gateway flag. Empty on a node with
/// no default route, and on every platform that has no such file - where the
/// mutating half of this app is off anyway (§3.3).
fn default_route_interface() -> Option<String> {
    parse_default_route(&std::fs::read_to_string("/proc/net/route").ok()?)
}

fn parse_default_route(text: &str) -> Option<String> {
    for line in text.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let iface = fields.next()?;
        let destination = fields.next()?;
        let _gateway = fields.next()?;
        let flags = fields
            .next()
            .and_then(|f| u32::from_str_radix(f, 16).ok())?;
        // RTF_UP | RTF_GATEWAY on the 0.0.0.0/0 route.
        if destination == "00000000" && flags & 0x0003 == 0x0003 {
            return Some(iface.to_string());
        }
    }
    None
}

/// The name another organisation's target carries in everything the asking
/// organisation is shown (`seen_by`). It has spaces, so it can never be a
/// real target's name (`name_valid`), which is what lets `volumes` tell the
/// two apart without a second field.
pub const OTHER_ORG_TARGET: &str = "a target of another organisation";

/// What `NasBlockVolume::exported_by` carries for a zvol that another
/// organisation's target exports: taken, and by nobody this tenant may name.
/// `*` is not a target name either; the wizard shows its own sentence for it
/// instead of a name.
pub const EXPORTED_BY_OTHER_ORG: &str = "*";

/// Every target of the node as `org_id` may see it (migration 20): its own
/// rows unchanged, every other organisation's row KEPT - its zvol is still
/// taken, its host NQNs still collide, its WWN is still a configfs object,
/// and every check that answers those questions has to see it - but renamed
/// to `OTHER_ORG_TARGET`, so no refusal and no volume list can say whose it
/// is. A row with no known owner counts as another organisation's.
pub fn seen_by(
    rows: Vec<TargetRow>,
    owners: &std::collections::HashMap<String, String>,
    org_id: &str,
) -> Vec<TargetRow> {
    rows.into_iter()
        .map(|mut row| {
            let own = !org_id.is_empty() && owners.get(&row.target_id).map(String::as_str) == Some(org_id);
            if !own {
                row.name = OTHER_ORG_TARGET.to_string();
            }
            row
        })
        .collect()
}

/// The identifiers of every target NOT owned by `org_id` - name and WWN,
/// what a configfs apply log line carries (`shares::scope_log`).
pub fn foreign_target_markers(db: &DbPool, org_id: &str) -> Result<Vec<String>> {
    let owners = store::target_owners(db)?;
    Ok(store::list_targets(db)?
        .into_iter()
        .filter(|t| owners.get(&t.target_id).map(String::as_str) != Some(org_id))
        .flat_map(|t| [t.name, t.wwn])
        .collect())
}

/// The zvols the wizard may export, marked with the target that already does.
pub fn volumes(datasets: &[NasDataset], targets: &[TargetRow]) -> Vec<NasBlockVolume> {
    datasets
        .iter()
        .filter(|d| d.kind == "volume")
        .map(|d| NasBlockVolume {
            pool: d.name.split('/').next().unwrap_or_default().to_string(),
            size_bytes: d.volsize_bytes.unwrap_or(0),
            thin: d.thin,
            device_path: device_path(&d.name),
            // A second target on the same zvol is two clients writing one raw
            // disk. The wizard shows the row disabled with the name of the
            // target that holds it (n14 step 2).
            // Another organisation's target (`seen_by`) is shown as taken
            // without a name.
            exported_by: targets
                .iter()
                .find(|t| t.luns.iter().any(|l| l.source == d.name))
                .map(|t| {
                    if t.name == OTHER_ORG_TARGET {
                        EXPORTED_BY_OTHER_ORG.to_string()
                    } else {
                        t.name.clone()
                    }
                })
                .unwrap_or_default(),
            name: d.name.clone(),
        })
        .collect()
}

pub fn device_path(zvol: &str) -> String {
    format!("/dev/zvol/{zvol}")
}

/// Everything the wizard needs to offer exactly what this node can serve.
pub fn capabilities(
    features: &[FeatureState],
    datasets: &[NasDataset],
    targets: &[TargetRow],
) -> NasBlockCapabilities {
    let rdma_ok = super::rdma::available(features);
    let (dhchap, dhchap_detail) = dhchap_support();
    let rdma_detail = if rdma_ok {
        let mut parts = Vec::new();
        let mut reasons = Vec::new();
        if !iser_module() {
            parts.push("ib_isert is not in this kernel's module tree (no iSER)");
            reasons.push(super::disks::coded_reason("iser_module_missing", &[]));
        }
        if !nvmet_rdma_module() {
            parts.push("nvmet-rdma is not in this kernel's module tree (no NVMe-oF over RDMA)");
            reasons.push(super::disks::coded_reason("nvmet_rdma_module_missing", &[]));
        }
        CodedText { text: parts.join("; "), reasons }
    } else {
        // The RDMA probe's own sentence (the Environment row's) says why; the
        // screen says that RDMA is not usable here and shows it as the tooltip.
        CodedText::new("rdma_unavailable", &[], feature_detail(features, super::rdma::FEATURE_ID))
    };
    // The two protocol rows come from the KERNEL, not from the `targetcli` /
    // `nvmetcli` Environment rows: this app never runs either tool, so a node
    // without those packages can still serve block storage perfectly well.
    let (iscsi, iscsi_detail) = kernel_support("iscsi");
    let (nvmet, nvmet_detail) = kernel_support("nvmet");
    NasBlockCapabilities {
        iscsi,
        nvmet,
        iser: rdma_ok && iser_module(),
        nvme_rdma: rdma_ok && nvmet_rdma_module(),
        dhchap,
        iscsi_detail: iscsi_detail.text,
        nvmet_detail: nvmet_detail.text,
        rdma_detail: rdma_detail.text,
        dhchap_detail: dhchap_detail.text,
        iscsi_reasons: iscsi_detail.reasons,
        nvmet_reasons: nvmet_detail.reasons,
        rdma_reasons: rdma_detail.reasons,
        dhchap_reasons: dhchap_detail.reasons,
        interfaces: interfaces(),
        volumes: volumes(datasets, targets),
        wwn_host: wwn_host(&super::config_io::hostname()),
    }
}

/// The LIO and nvmet rows of the service table, next to smbd and nfsd.
pub fn services() -> Vec<NasShareService> {
    [
        ("iscsi", block::TARGET_CONFIGFS),
        ("nvmet", block::NVMET_CONFIGFS),
    ]
    .into_iter()
    .map(|(id, configfs)| {
        // "Installed" is whether the KERNEL can serve it - the same question
        // `capabilities` answers, so the two halves of the UI cannot disagree.
        let (installed, detail) = kernel_support(id);
        // "Running" is whether the configfs tree is there: there is no daemon
        // to look for, and the modules are loaded by the first apply.
        let running = Path::new(configfs).is_dir();
        NasShareService {
            protocol: id.to_string(),
            installed,
            running,
            version: None,
            config_path: configfs.to_string(),
            detail: detail.text,
            reasons: detail.reasons,
        }
    })
    .collect()
}

// =============================================================================
// Naming and state
// =============================================================================

pub fn name_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b))
}

/// The host segment of every IQN / NQN this node publishes: its kernel
/// hostname, lowercased and filtered down to what an IQN's naming-authority
/// string may hold.
///
/// ONE function for both uses - `wwn_for` names the real object with it, and
/// `capabilities` sends it to the wizard as `wwn_host`, so the step-3 preview
/// prints the segment the node will actually use instead of guessing one from
/// a fleet display label (which an admin can edit) or from the node id. Empty
/// when the hostname is empty or holds nothing an IQN may carry; a target
/// cannot be created then (`target_create` refuses), because
/// `iqn.…:.name` is not a valid IQN.
pub fn wwn_host(hostname: &str) -> String {
    hostname
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
}

/// The IQN or NQN this node publishes for a target of the given name.
pub fn wwn_for(protocol: &str, node: &str, name: &str) -> String {
    let prefix = if protocol == "nvmet" { "nqn" } else { "iqn" };
    let node = wwn_host(node);
    format!("{prefix}.{WWN_AUTHORITY}:{node}.{name}")
}

/// What `apply` must DO with a target once `target_state` has judged it.
///
/// The state alone is not enough, because two different errors want opposite
/// actions: a target whose backing zvol is gone has to leave the kernel, and a
/// target whose portal address drifted has to stay exactly as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// Make the kernel serve it.
    Apply,
    /// Take it out of the kernel. The admin disabled it, the backing volume is
    /// gone, or the subsystem is not on this node at all - in every one of
    /// those a live export would be handing out something the row no longer
    /// describes.
    Remove,
    /// Report it and touch NOTHING: neither re-plumb it nor take it out.
    ///
    /// OWNER DECISION (2026-09-04), the portal-drift policy. Neither LIO nor
    /// nvmet can bind a portal to an interface NAME - LIO's portal is
    /// `<address>:<port>`, nvmet's is `addr_traddr` - so "portal on storage0"
    /// only ever means "portal on the address storage0 had when it was
    /// picked". When that address moves, the app does not follow it: a block
    /// export that re-binds itself could surface on a network the admin never
    /// chose (the LAN with the default route, say), and a DHCP lease renewal
    /// is not a reason to hand a raw disk to a different segment. It also does
    /// not tear the target down, because a live initiator writing to it must
    /// not lose its disk over an address change either. The admin gets the
    /// error, the alert, and the decision.
    Freeze,
}

/// Whether a target reaches the kernel, why not when it does not, and what
/// `apply` should do about it.
///
/// `installed` is injected the way `shares::share_state` injects it, so the
/// table below is testable on a host with neither LIO nor nvmet.
/// `in_kernel` is whether the configfs object of this target is there RIGHT
/// NOW. It changes nothing about the verdict; it decides whether the drift
/// message may claim the export is still reachable somewhere. After a reboot
/// configfs is empty and the target was never created, so "the export is
/// reachable there" would be a security claim about a NIC that is serving
/// nothing.
pub fn target_state(
    target: &TargetRow,
    volume_exists: bool,
    installed: &dyn Fn(&str) -> bool,
    addresses: &BTreeMap<String, Vec<String>>,
    in_kernel: bool,
) -> (&'static str, CodedText, Disposition) {
    if !target.enabled {
        // A row that ARRIVED disabled keeps the sentence it arrived with.
        //
        // The config import switches targets off for reasons the admin has to
        // read - the secret is not in an export, the portal was "every
        // interface" on somebody else's node - and writes them into exactly
        // this field. Blanking it here meant the very import that wrote the
        // sentence erased it on its next breath, leaving a grey chip and no
        // explanation anywhere but the job log.
        //
        // A target the admin STOPPED is the other case, and it does not keep
        // anything: its previous detail described a target that was running,
        // and leaving that under a stopped row is stale rather than useful.
        // The two are told apart by what the row already says - an imported
        // row is written `disabled` with its reason, an active one is not.
        //
        // The carried sentence keeps the codes it arrived with, too.
        let carried = if target.state == "disabled" {
            CodedText { text: target.state_detail.clone(), reasons: target.state_reasons.clone() }
        } else {
            CodedText::default()
        };
        return ("disabled", carried, Disposition::Remove);
    }
    if !installed(&target.protocol) {
        let missing = if target.protocol == "nvmet" {
            "the nvmet kernel target is not available on this node"
        } else {
            "the LIO kernel target is not available on this node"
        };
        return (
            "error",
            CodedText::new("target_kernel_missing", &[("protocol", target.protocol.clone())], missing),
            Disposition::Remove,
        );
    }
    if !volume_exists {
        return (
            "error",
            CodedText::new(
                "target_volume_missing",
                &[],
                "the backing volume does not exist - the target stays out of the kernel",
            ),
            Disposition::Remove,
        );
    }
    // A portal bound to a named interface follows that interface's ADDRESS,
    // and neither kernel subsystem can bind a netdev (see NasTargetPortal).
    // An address that moved is REPORTED - never re-bound, never torn out; see
    // `Disposition::Freeze` for why the owner chose that over following it.
    //
    // ALL of the interface's addresses count. A storage VLAN commonly lives on
    // a secondary address, and treating an alias as drift would push a
    // perfectly healthy target into an error it never had.
    for portal in &target.portals {
        if portal.interface.is_empty() {
            continue;
        }
        let held = addresses.get(&portal.interface);
        if held.is_some_and(|current| current.iter().any(|a| *a == portal.address)) {
            continue;
        }
        // WHERE the address went matters more than that it went. If another
        // interface of this node holds it now, the kernel is still serving -
        // the portal is bound to the ADDRESS - and the export is reachable on
        // a NIC nobody picked for it, which is the case the owner's policy is
        // written against. The app still does not act on it (that would be the
        // automatic re-plumbing the decision rules out, and tearing a live
        // export down over a moved address is worse), so the sentence has to
        // carry the whole picture.
        let elsewhere = addresses
            .iter()
            .find(|(name, addrs)| {
                name.as_str() != portal.interface && addrs.contains(&portal.address)
            })
            .map(|(name, _)| name.clone());
        // THREE cases, not two (wave-6 critic MAJOR 2): the interface holds
        // other addresses, it is THERE with none at all (link down, a DHCP
        // lease lost - `interface_addresses` lists every interface), or it
        // is gone from the node. Calling the second "gone" sends the admin
        // looking for a NIC that is plugged in.
        let (interface_state, on_the_interface) = match held {
            Some(current) if !current.is_empty() => {
                ("addressed", format!("{} now has {}", portal.interface, current.join(", ")))
            }
            Some(_) => ("no_address", format!("{} is there but has no address", portal.interface)),
            None => ("missing", format!("interface {} is gone from this node", portal.interface)),
        };
        // "The export is reachable there" is a claim about what this node is
        // SERVING, so it is only made when the object is actually in the
        // kernel. After a reboot configfs is empty and the freeze keeps it
        // that way, so the address having moved means nothing is listening on
        // it at all - telling an admin a raw disk is exposed on a NIC that
        // serves nothing is the same kind of lie as a measured zero.
        let where_now = match (&elsewhere, in_kernel) {
            (Some(name), true) => format!(
                "the address moved to {name}, which nobody picked for this target - the export \
                 is reachable there"
            ),
            (Some(name), false) => format!(
                "the address moved to {name}, which nobody picked for this target - nothing is \
                 exported on it, because this target is not in the kernel"
            ),
            (None, _) => "no interface of this node has that address".to_string(),
        };
        // The same facts as parameters: the screen says them in the
        // reader's language (N19b), the sentence stays the log's.
        let mut params = vec![
            ("address", portal.address.clone()),
            ("interface", portal.interface.clone()),
            ("in_kernel", in_kernel.to_string()),
            ("interface_state", interface_state.to_string()),
        ];
        if let Some(current) = held.filter(|current| !current.is_empty()) {
            params.push(("current", current.join(", ")));
        }
        if let Some(name) = &elsewhere {
            params.push(("elsewhere", name.clone()));
        }
        return (
            "error",
            CodedText::new(
                "target_portal_moved",
                &params,
                format!(
                    "portal {} is not on {} any more - {on_the_interface}, and {where_now}; the \
                     target stays as it is until an admin re-picks the interface",
                    portal.address, portal.interface
                ),
            ),
            Disposition::Freeze,
        );
    }
    // Worth saying out loud on every list: this target hands a raw disk to
    // whoever gets past the portal, and nothing past that point is
    // authenticated.
    let open = if target.auth_method == "none" {
        CodedText::new(
            "target_no_auth",
            &[],
            "no authentication - the IQN/NQN allowlist is a filter, not a login",
        )
    } else {
        CodedText::default()
    };
    // "Active" is a claim about what this node is SERVING, so it is not made
    // about a target the node is not serving. A row can be judged appliable
    // and not be in the kernel for perfectly ordinary reasons - it was saved
    // seconds ago, the pool is still importing, the reconcile has not come
    // round yet - and every one of them used to render as a green chip over an
    // empty kernel, which is how a target lost to a transient could sit
    // "active" forever with nothing behind it.
    //
    // It is `pending`, not `error`: nothing is wrong, the node simply has not
    // done it yet, and the apply sweep on the next tick is what will.
    if !in_kernel {
        let detail = CodedText::new(
            "target_not_exported",
            &[],
            "saved, but this node is not exporting it yet - the next reconcile applies it",
        )
        .and(open);
        return ("pending", detail, Disposition::Apply);
    }
    ("active", open, Disposition::Apply)
}

/// The dedupe key of one target's portal-drift alert. One open row per target,
/// closed again by the same `apply` that finds the portal back where it was.
fn drift_alert_key(target_id: &str) -> String {
    format!("target:{target_id}:portal")
}

/// Closes every alert a target owns, for the delete path: `apply` resolves the
/// alerts of the rows it iterates, and a deleted row is not one of them, so
/// without this the drift alert would stay open on n02/n15 forever with a
/// drill-down to a target that no longer exists.
pub fn forget_alerts(db: &DbPool, target_id: &str) -> Result<()> {
    store::resolve_alert(db, &drift_alert_key(target_id))?;
    // The reconcile alerts too: their owner is looked up by the target's
    // NAME, which a later target of another organisation may take.
    for kind in [SweepKind::Apply, SweepKind::Remove] {
        store::resolve_alert(db, &reconcile_alert_key(kind, target_id))?;
    }
    store::resolve_alert(db, &unresettable_alert_key(target_id))?;
    store::resolve_alert(db, &rebuild_alert_key(target_id))?;
    store::resolve_alert(db, &open_refused_alert_key(target_id))?;
    store::resolve_alert(db, &sessions_reset_alert_key(target_id))?;
    store::resolve_alert(db, &listener_alert_key(target_id))?;
    LostListeners::global().forget(target_id);
    Ok(())
}

/// The alert of a target whose allowlist is written while a client it
/// excludes is still logged in: the helper's post-condition found one and
/// the TPG enable toggle that would have reset it failed
/// (`block::UNRESETTABLE_SESSION`, critic wave 12 R2-M1).
fn unresettable_alert_key(target_id: &str) -> String {
    format!("target:{target_id}:unresettable")
}

/// The alert of a target whose open → allowlist switch needed a TPG rebuild
/// (cached dynamic ACLs, measured on rig11) that stopped short with even the
/// disable failed (`block::TPG_REBUILD_MAY_SERVE`, critic ACL-fix M-1): the old
/// OPEN portal group may still accept any client behind an allowlist the
/// screen already shows.
fn rebuild_alert_key(target_id: &str) -> String {
    format!("target:{target_id}:rebuild")
}

/// The alert of a target an apply refused to OPEN because the kernel holds
/// an allowlist for it that the row does not (`block::OPEN_REFUSED`): a
/// stale static ACL, or a list emptied by something other than this app.
/// Only a deliberate "Otwórz dla wszystkich" (or stopping the target)
/// unblocks it, so the admin is told at once rather than after the sweep's
/// third failure (critic wave 12, MINOR 2).
fn open_refused_alert_key(target_id: &str) -> String {
    format!("target:{target_id}:open")
}

/// The warning that the allowlist's post-condition reset EVERY session of a
/// target once (the TPG toggle, `block::SESSIONS_RESET_BY_TOGGLE`): the
/// listed clients were dropped too, and reconnected by themselves. An event,
/// not a state - each toggle closes the previous one and raises a new one,
/// which the admin acknowledges.
fn sessions_reset_alert_key(target_id: &str) -> String {
    format!("target:{target_id}:toggled")
}

/// Raises the alerts above on the helper's coded failures and closes them on
/// the next apply of the target that went through. Raised AT ONCE, not after
/// the sweep's three failures: a client the admin just excluded is still
/// reading and writing the disk, or may log in again - or, when the TPG was
/// left disabled, nobody is served at all. `lines` is what the apply wrote to
/// the job log, where a successful toggle says so.
pub(crate) fn note_unresettable(db: &DbPool, target: &TargetRow, error: Option<&str>, lines: &[String]) {
    note_rebuild_failed(db, target, error);
    note_open_refused(db, target, error);
    note_sessions_reset(db, target, error, lines);
    let key = unresettable_alert_key(&target.target_id);
    let outcome = match error {
        // Checked FIRST: its head starts with the plain one, and it means the
        // opposite (everybody cut off, not somebody left in).
        Some(e) if e.contains(block::UNRESETTABLE_LEFT_DISABLED) => store::raise_coded_alert(
            db,
            &key,
            "critical",
            "target",
            &target.name,
            &store::AlertText::new(
                "target_left_disabled",
                format!("Target {}: left disabled - no client is served", target.name),
                "resetting the sessions of a client outside the new allowlist switched the target off, and \
                 switching it on again failed twice - every client is cut off, the listed ones included; the \
                 node retries on its next apply"
                    .to_string(),
            )
            .param("target", &target.name),
        )
        .map(|_| ()),
        Some(e) if e.contains(block::UNRESETTABLE_SESSION) => store::raise_coded_alert(
            db,
            &key,
            "critical",
            "target",
            &target.name,
            &store::AlertText::new(
                "target_session_not_reset",
                format!("Target {}: a client outside the new allowlist is still connected", target.name),
                "the allowlist is written, but a client that is not on it is still logged in and the \
                 target's sessions could not be reset (the TPG enable toggle failed) - stop the target to \
                 cut every client off"
                    .to_string(),
            )
            .param("target", &target.name),
        )
        .map(|_| ()),
        Some(_) => Ok(()),
        None => store::resolve_alert(db, &key),
    };
    if let Err(e) = outcome {
        tracing::warn!("tentanas targets: alert {key} not written: {e}");
    }
}

/// `open_refused` → the warning that only a deliberate open unblocks this
/// target; closed by the next apply that went through.
fn note_open_refused(db: &DbPool, target: &TargetRow, error: Option<&str>) {
    let key = open_refused_alert_key(&target.target_id);
    let outcome = match error {
        Some(e) if e.contains(block::OPEN_REFUSED) => store::raise_coded_alert(
            db,
            &key,
            "warning",
            "target",
            &target.name,
            &store::AlertText::new(
                "target_open_refused",
                format!("Target {}: the kernel holds an allowlist this target's record does not", target.name),
                "the target is recorded as open, but the kernel still holds an allowlist for it, and it is \
                 never opened by accident - every apply of it is refused until an admin opens it on purpose \
                 (\"Open for everyone\") or stops it"
                    .to_string(),
            )
            .param("target", &target.name),
        )
        .map(|_| ()),
        Some(_) => Ok(()),
        None => store::resolve_alert(db, &key),
    };
    if let Err(e) = outcome {
        tracing::warn!("tentanas targets: alert {key} not written: {e}");
    }
}

/// A successful apply whose job log says the TPG was toggled → a fresh
/// warning (the previous one closed first, so an acknowledged one does not
/// swallow the next reset).
fn note_sessions_reset(db: &DbPool, target: &TargetRow, error: Option<&str>, lines: &[String]) {
    if error.is_some() || !lines.iter().any(|l| l.contains(block::SESSIONS_RESET_BY_TOGGLE)) {
        return;
    }
    let key = sessions_reset_alert_key(&target.target_id);
    let outcome = store::resolve_alert(db, &key).and_then(|()| {
        store::raise_coded_alert(
            db,
            &key,
            "warning",
            "target",
            &target.name,
            &store::AlertText::new(
                "target_sessions_reset",
                format!("Target {}: every session was reset once", target.name),
                "a client outside the new allowlist was still logged in, so every session of the target was \
                 reset once - the listed clients reconnect by themselves (about 2 s), the excluded one cannot"
                    .to_string(),
            )
            .param("target", &target.name),
        )
        .map(|_| ())
    });
    if let Err(e) = outcome {
        tracing::warn!("tentanas targets: alert {key} not written: {e}");
    }
}

/// `tpg_rebuild_failed: not_disabled` → the critical alert. The `disabled`
/// variant raises nothing here: logins are refused (measured), so it is an
/// ordinary failed apply the sweep alerts on.
fn note_rebuild_failed(db: &DbPool, target: &TargetRow, error: Option<&str>) {
    let key = rebuild_alert_key(&target.target_id);
    let outcome = match error {
        Some(e) if e.contains(block::TPG_REBUILD_MAY_SERVE) => store::raise_coded_alert(
            db,
            &key,
            "critical",
            "target",
            &target.name,
            &store::AlertText::new(
                "target_rebuild_not_disabled",
                format!("Target {}: the old open target may still accept any client", target.name),
                "the target was open and had to be rebuilt before its new allowlist could take effect; \
                 the rebuild stopped short and the target could not even be disabled, so the allowlist \
                 is NOT in force and any client may still log in - stop the target"
                    .to_string(),
            )
            .param("target", &target.name),
        )
        .map(|_| ()),
        Some(_) => Ok(()),
        None => store::resolve_alert(db, &key),
    };
    if let Err(e) = outcome {
        tracing::warn!("tentanas targets: alert {key} not written: {e}");
    }
}

/// Whether the configfs tree of a protocol is there RIGHT NOW.
///
/// This is "is the module loaded", not "can this node serve the protocol", and
/// the difference decides whether anything comes back after a reboot. It is
/// the right question for exactly one caller - `remove_one`, which must not
/// try to take a target out of a tree that does not exist - and the WRONG
/// question for the verdict: see `kernel_can_serve`.
fn configfs_present(protocol: &str) -> bool {
    let configfs = if protocol == "nvmet" {
        block::NVMET_CONFIGFS
    } else {
        block::TARGET_CONFIGFS
    };
    Path::new(configfs).is_dir()
}

/// The predicate the VERDICT asks: can this node serve the protocol at all?
///
/// TRAP, and it cost this slice a full round. Asking `configfs_present` here
/// closes a loop that has no entrance. §3.4 forbids enabling `target.service`,
/// so on a cold boot nothing has loaded `target_core_mod` and
/// `/sys/kernel/config/target` does not exist. Every row then judges as
/// "the LIO kernel target is not available on this node" with
/// `Disposition::Remove`; `apply`'s applying loop only visits rows judged
/// `Apply`; and the ONE call site of `BlockModulesLoad` lives inside
/// `apply_one`, which only those rows reach. The modules load only once the
/// modules are loaded, so after a reboot no target is ever restored, the
/// restore loop reports success over an empty apply and stops trying, and the
/// only way out is a hand-typed `modprobe` on the node - which is the exact
/// thing §5.5 promises never to need.
///
/// `kernel_support` answers the question the verdict actually has: the tree is
/// there, OR the modules exist in this kernel's tree and the apply can load
/// them. On a node that genuinely cannot serve the protocol it still answers
/// no, and the row still leaves the kernel. On a node that can, the target
/// gets an `Apply` verdict, `apply_one` runs `modprobe`, and configfs appears.
fn kernel_can_serve(protocol: &str) -> bool {
    kernel_support(protocol).0
}

// =============================================================================
// Secrets
// =============================================================================

/// The plaintext credentials of one target on their way to the helper's
/// stdin. `Zeroizing` for the same reason the sudo password is: this is the
/// only place in the core where they exist in the clear.
struct Secrets {
    password: Zeroizing<String>,
    mutual_password: Zeroizing<String>,
}

/// The context an encrypted secret is bound to. A ciphertext moved to another
/// target's row then fails to decrypt instead of authenticating there.
fn secret_context(target_id: &str, field: &str) -> Vec<u8> {
    format!("tentanas/target/{target_id}/{field}").into_bytes()
}

pub fn encrypt_secret(
    cipher: &SettingsCipher,
    target_id: &str,
    field: &str,
    value: &str,
) -> Result<String> {
    Ok(cipher.encrypt_bound(value, &secret_context(target_id, field))?)
}

fn decrypt(cipher: &SettingsCipher, target_id: &str, field: &str, stored: &str) -> Result<String> {
    if stored.is_empty() {
        return Ok(String::new());
    }
    Ok(cipher
        .decrypt_bound(stored, &secret_context(target_id, field))
        .map_err(|e| anyhow!("the stored secret of this target cannot be read: {e}"))?
        .value)
}

fn secrets(cipher: &SettingsCipher, target: &TargetRow) -> Result<Secrets> {
    Ok(Secrets {
        password: Zeroizing::new(decrypt(
            cipher,
            &target.target_id,
            "secret",
            &target.auth_secret,
        )?),
        mutual_password: Zeroizing::new(decrypt(
            cipher,
            &target.target_id,
            "mutual_secret",
            &target.auth_mutual_secret,
        )?),
    })
}

/// Credentials that are the right SHAPE and carry no information - what the
/// preview and the validation are run against, so neither needs a key and
/// neither can leak one. `block::render` prints `***` for them anyway; the
/// shape only has to get them past the catalog's rules, which differ per
/// protocol: iSCSI wants 12 printable characters, nvmet a `DHHC-1:` key.
fn placeholder_secrets(protocol: &str) -> Secrets {
    if protocol == "nvmet" {
        return Secrets {
            password: Zeroizing::new("DHHC-1:00:cGxhY2Vob2xkZXItaG9zdA==:".to_string()),
            mutual_password: Zeroizing::new("DHHC-1:00:cGxhY2Vob2xkZXItY3RybA==:".to_string()),
        };
    }
    Secrets {
        password: Zeroizing::new("xxxxxxxxxxxx".to_string()),
        mutual_password: Zeroizing::new("yyyyyyyyyyyy".to_string()),
    }
}

// =============================================================================
// Desired state -> helper spec
// =============================================================================

fn lun_specs(target: &TargetRow) -> Vec<BlockLun> {
    target
        .luns
        .iter()
        .map(|lun| BlockLun {
            index: lun.index,
            name: format!(
                "tentanas_{}_lun{}",
                target.name.replace(['.', '-'], "_"),
                lun.index
            ),
            device_path: lun.device_path.clone(),
            uuid: lun.uuid.clone(),
            group_id: lun.group_id,
        })
        .collect()
}

fn group_specs(target: &TargetRow) -> Vec<BlockPortGroup> {
    target
        .port_groups
        .iter()
        .map(|g| BlockPortGroup {
            group_id: g.group_id,
            state: g.state.clone(),
            preferred: g.preferred,
        })
        .collect()
}

fn portal_specs(target: &TargetRow) -> Vec<BlockPortal> {
    target
        .portals
        .iter()
        .map(|p| BlockPortal {
            address: p.address.clone(),
            port: p.port,
            transport: p.transport.clone(),
        })
        .collect()
}

fn iscsi_spec(target: &TargetRow, secrets: &Secrets) -> IscsiTargetSpec {
    IscsiTargetSpec {
        iqn: target.wwn.clone(),
        luns: lun_specs(target),
        portals: portal_specs(target),
        port_groups: group_specs(target),
        auth: IscsiAuth {
            enabled: target.auth_method != "none",
            mutual: target.auth_method == "mutual-chap",
            userid: target.auth_username.clone(),
            password: secrets.password.to_string(),
            mutual_userid: target.auth_mutual_username.clone(),
            mutual_password: secrets.mutual_password.to_string(),
        },
        initiators: target.initiators.clone(),
        // Migration 30: an allowlisted row with an empty list is CLOSED, and
        // only a deliberately opened one may open a TPG the kernel holds an
        // allowlist for.
        allowlist_mode: target.allowlisted(),
        open_confirmed: !target.allowlisted() && target.open_confirmed,
    }
}

/// The nvmet subsystem of a target.
///
/// TRAP that decides the shape of this function: nvmet keeps DH-HMAC-CHAP keys
/// on the HOST object, which exists only because the NQN is on the allowlist.
/// So a subsystem with authentication is always allowlisted, and one without
/// an allowlist sets `attr_allow_any_host` - there is no third combination,
/// and iSCSI's TPG-level CHAP has no counterpart. `validate_options` refuses
/// the impossible one before a row is ever written.
fn nvmet_spec(target: &TargetRow, secrets: &Secrets) -> NvmetSubsystemSpec {
    let authenticated = target.auth_method != "none";
    NvmetSubsystemSpec {
        nqn: target.wwn.clone(),
        // nvmet caps `attr_serial` at 20 characters; the target id is a UUID,
        // and its first block is unique enough for `nvme list` to tell two
        // namespaces of one node apart.
        serial: target
            .target_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(20)
            .collect(),
        namespaces: lun_specs(target),
        portals: portal_specs(target),
        port_groups: group_specs(target),
        hosts: target
            .initiators
            .iter()
            .map(|nqn| NvmetHost {
                nqn: nqn.clone(),
                dhchap_key: if authenticated {
                    secrets.password.to_string()
                } else {
                    String::new()
                },
                dhchap_ctrl_key: if target.auth_method == "dhchap-bidi" {
                    secrets.mutual_password.to_string()
                } else {
                    String::new()
                },
                dhchap_hash: target.dhchap_hash.clone(),
                dhchap_dhgroup: target.dhchap_dhgroup.clone(),
            })
            .collect(),
        // An allowlisted row with an empty list allows NO host (migration
        // 30): fail closed, never "any host".
        allow_any_host: !target.allowlisted(),
        open_confirmed: !target.allowlisted() && target.open_confirmed,
    }
}

/// The configfs the node would write for this target, rendered with
/// placeholder credentials. Safe to log, to show and to put on the wire:
/// `block::render` prints `***` for every secret and these are not the real
/// ones anyway.
pub fn preview(target: &TargetRow) -> Result<String> {
    preview_in(
        target,
        Path::new(block::NVMET_CONFIGFS),
        Path::new(block::TARGET_CONFIGFS),
    )
}

/// The same, with the two configfs roots injected.
///
/// They used to be hard-coded, which meant every `preview` test ran against
/// the build machine's empty `/sys/kernel/config` - so the branch that decides
/// what a SHARED host renders as, the one thing about this function that was
/// wrong, was unreachable from any test.
fn preview_in(target: &TargetRow, nvmet_root: &Path, iscsi_root: &Path) -> Result<String> {
    let secrets = placeholder_secrets(&target.protocol);
    // Observed the same way the wrapper observes before applying, so the
    // preview shows the steps this node would REALLY take on the NEXT apply -
    // the writes it would skip because the kernel already holds them, and the
    // objects it would REMOVE because the row no longer names them - rather
    // than a first-install plan. configfs is world-readable, so this needs no
    // privilege.
    let steps = if target.protocol == "nvmet" {
        let spec = nvmet_spec(target, &secrets);
        // NOTHING is adjusted here any more. The preview used to force every
        // shared host to `SharedAndAgrees`, which made `plan_nvmet` print
        // "already holds exactly this key" - a claim about a 0600 attribute
        // this process cannot read, on the one screen an admin opens when a
        // target is in `error`. The observation now reports what it could not
        // read (`hosts_unreadable`), the authority answers `SharedAndUnknown`,
        // and the plan says so. One authority, one honest answer, no local
        // exemption.
        let observed = block::observe_nvmet(nvmet_root, &spec);
        block::plan_nvmet(&spec, &observed).map_err(|e| anyhow!("{e}"))?
    } else {
        let spec = iscsi_spec(target, &secrets);
        let observed = block::observe_iscsi(iscsi_root, &spec);
        let mut steps = block::plan_iscsi(&spec, &observed).map_err(|e| anyhow!("{e}"))?;
        // The open → allowlist switch rebuilds the TPG before this plan runs
        // (helper 0.17.1, cached dynamic ACLs), and the preview says so,
        // asking the helper's own predicate (critic ACL-fix m-5).
        if block::needs_rebuild(&spec, &observed) {
            steps.insert(0, block::ConfigfsStep::Note(REBUILD_PREVIEW_NOTE.to_string()));
        }
        steps
    };
    Ok(block::render(&steps))
}

/// The preview's line for an apply that rebuilds an open TPG first: what it
/// costs every client (measured on rig11: listed clients back in ~2.2 s, one
/// read stalled ~2 s, no I/O error; the portal not listening for ~0.3 s), and
/// that the steps below are planned against the portal group as it is now.
pub const REBUILD_PREVIEW_NOTE: &str = "the target is open and gets an allowlist: its portal group \
    is rebuilt first, so every session of the target is reset once (~2 s; listed clients reconnect \
    by themselves) and the portal stops listening for ~0.3 s; param/ and attrib/ values this app \
    does not manage return to the kernel's defaults; the steps below are planned against the \
    current portal group";

// =============================================================================
// Validation
// =============================================================================

/// What the node refuses before a row is written, from the desired state alone
/// plus what this node can serve.
///
/// The security rules of §5.5 that a machine can check live here; the ones only
/// a human can decide (is this network really dedicated?) are warnings in the
/// wizard.
pub fn validate_options(
    target: &TargetRow,
    siblings: &[TargetRow],
    caps: &NasBlockCapabilities,
    confirm_all_interfaces: bool,
) -> Result<()> {
    validate_options_with(
        target,
        siblings,
        caps,
        confirm_all_interfaces,
        &object_in_kernel,
    )
}

/// The same with `in_kernel` injected, for the reason `installed` is injected
/// everywhere else in this file: the cross-target rule below turns on whether
/// a sibling's configfs object EXISTS, and a build machine has no configfs at
/// all - so without this seam the only test of that rule would be a test of
/// "nothing is ever in the kernel".
fn validate_options_with(
    target: &TargetRow,
    siblings: &[TargetRow],
    caps: &NasBlockCapabilities,
    confirm_all_interfaces: bool,
    in_kernel: &dyn Fn(&TargetRow) -> bool,
) -> Result<()> {
    if !name_valid(&target.name) {
        return Err(anyhow!(
            "a target name is 1..={NAME_MAX} characters of lowercase letters, digits, '-' and '.', starting with a letter"
        ));
    }
    match target.protocol.as_str() {
        "iscsi" if !caps.iscsi => {
            return Err(anyhow!(
                "this node cannot serve iSCSI: {}",
                if caps.iscsi_detail.is_empty() {
                    "the LIO target is not installed".to_string()
                } else {
                    caps.iscsi_detail.clone()
                }
            ))
        }
        "nvmet" if !caps.nvmet => {
            return Err(anyhow!(
                "this node cannot serve NVMe-oF: {}",
                if caps.nvmet_detail.is_empty() {
                    "the nvmet target is not installed".to_string()
                } else {
                    caps.nvmet_detail.clone()
                }
            ))
        }
        "iscsi" | "nvmet" => {}
        other => return Err(anyhow!("'{other}' is not a block protocol")),
    }
    if target.portals.is_empty() {
        return Err(anyhow!("a target needs at least one portal"));
    }
    for portal in &target.portals {
        // §5.5(a): the portal is bound to a chosen interface by default, and
        // every interface is a deliberate decision the request has to carry.
        if portal.address == "0.0.0.0" && !confirm_all_interfaces {
            return Err(anyhow!(
                "a portal on every interface (0.0.0.0) needs an explicit confirmation - \
                 pick a storage interface instead"
            ));
        }
        if let Some(refusal) = rdma_portal_refusal(portal, &caps.interfaces) {
            return Err(refusal.into());
        }
        match (target.protocol.as_str(), portal.transport.as_str()) {
            ("iscsi", "tcp") => {}
            ("iscsi", "iser") if caps.iser => {}
            ("iscsi", "iser") => {
                return Err(anyhow!("this node cannot serve iSER: {}", caps.rdma_detail))
            }
            ("nvmet", "tcp") => {}
            ("nvmet", "rdma") if caps.nvme_rdma => {}
            ("nvmet", "rdma") => {
                return Err(anyhow!(
                    "this node cannot serve NVMe-oF over RDMA: {}",
                    caps.rdma_detail
                ))
            }
            (_, other) => {
                return Err(anyhow!(
                    "'{other}' is not a transport of {}",
                    target.protocol
                ))
            }
        }
    }
    if target.protocol == "iscsi" && target.portals.len() > 1 {
        // iSER is a flag ON the iSCSI portal, not a second one: the login is
        // TCP either way. Two portals on one target would be two addresses,
        // which the model allows but this slice's wizard does not build.
        return Err(anyhow!(
            "an iSCSI target carries one portal in this version"
        ));
    }
    match target.protocol.as_str() {
        "iscsi" => match target.auth_method.as_str() {
            "none" | "chap" | "mutual-chap" => {}
            other => return Err(anyhow!("'{other}' is not an iSCSI authentication method")),
        },
        _ => match target.auth_method.as_str() {
            "none" => {}
            "dhchap" | "dhchap-bidi" if !caps.dhchap => {
                return Err(anyhow!(
                    "this node cannot serve DH-HMAC-CHAP: {}",
                    caps.dhchap_detail
                ))
            }
            "dhchap" | "dhchap-bidi" => {
                // The whole reason the allowlist stops being optional here:
                // an OPEN subsystem cannot carry the keys. An allowlisted one
                // whose list was emptied is closed (migration 30) and
                // authenticates nobody, which is fine.
                if !target.allowlisted() {
                    return Err(anyhow!(
                        "nvmet keeps DH-HMAC-CHAP keys on the host objects of the NQN allowlist - \
                         an authenticated subsystem needs at least one allowed host NQN"
                    ));
                }
            }
            other => return Err(anyhow!("'{other}' is not an NVMe-oF authentication method")),
        },
    }
    if target.port_groups.is_empty() {
        return Err(anyhow!("a target needs at least one ALUA/ANA port group"));
    }
    if target.protocol == "nvmet" && target.port_groups.iter().any(|g| g.preferred) {
        return Err(anyhow!(
            "NVMe ANA has no preferred-path flag - express the preference with the group state"
        ));
    }
    host_allowlist_conflict(target, siblings, in_kernel)?;
    // The catalog's own rules judge the rendered spec, so a request cannot get
    // past the core with something the root side would refuse.
    let secrets = placeholder_secrets(&target.protocol);
    if target.protocol == "nvmet" {
        block::validate_nvmet(&nvmet_spec(target, &secrets)).map_err(|e| anyhow!("{e}"))?;
    } else {
        block::validate_iscsi(&iscsi_spec(target, &secrets)).map_err(|e| anyhow!("{e}"))?;
    }
    Ok(())
}

/// Every pair of nvmet rows in `targets` that cannot both be applied, one
/// sentence per pair - for config import, which needs a WARNING rather than a
/// refusal.
///
/// Three things separate this from `host_allowlist_conflict`, and each one was
/// a real defect:
///
///   * it is **not** a refusal. None of these rows is in the kernel at import
///     time, so the node would accept every one of these saves and it is the
///     second APPLY that fails. Refusing would break the subset property that
///     lets a second check exist beside `block::host_verdict` at all.
///   * it does **not** exempt a keyless `dhchap` row. The save-time check must
///     (such a row cannot reach the kernel yet), but an EXPORT carries no
///     secrets at all (§5.8), so at import every authenticated row is keyless
///     - exempting them made the import silent about exactly the pairs it
///     exists to describe.
///   * it is **order-independent**. Asked per row against the rows already
///     written, the pair was announced only when the authenticated row
///     happened to come second; in the other order - the one an export of that
///     same pair produces - nothing was said. This walks the finished set.
///
/// Each pair is reported once, against the later row, and named by both.
pub(crate) fn host_conflicts_in(targets: &[TargetRow]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, row) in targets.iter().enumerate() {
        if row.protocol != "nvmet" || row.initiators.is_empty() {
            continue;
        }
        let ours: Vec<String> = row
            .initiators
            .iter()
            .map(|n| n.trim().to_lowercase())
            .collect();
        for other in &targets[..i] {
            if other.protocol != "nvmet" || other.auth_method == row.auth_method {
                continue;
            }
            let Some(shared) = other
                .initiators
                .iter()
                .find(|n| ours.contains(&n.trim().to_lowercase()))
            else {
                continue;
            };
            out.push((
                row.name.clone(),
                format!(
                    "shares host {shared} with '{}', which asks for different DH-HMAC-CHAP \
                     settings. nvmet keeps those on the host object, which is shared by the whole \
                     node, so only one of these two targets can be applied - the other is refused \
                     until they agree or one of them uses a different host NQN.",
                    other.name
                ),
            ));
        }
    }
    out
}

/// The part of `block::host_verdict`'s question that the DATABASE alone can
/// answer, asked one step earlier so the refusal lands before a zvol is
/// created rather than after.
///
/// THE authority on an nvmet host object is `block::host_verdict`, and it must
/// stay that way: the object is node-wide, it carries the DH-HMAC-CHAP
/// settings, and the only source of truth about what is on it is the kernel.
/// This is not a second authority - it is a strict SUBSET, and the subset
/// property is the entire reason a second check is allowed to exist at all.
/// It is therefore stated here as a claim with its conditions, not as a
/// slogan:
///
/// **It refuses only pairs the node would also refuse.** For that to hold, a
/// sibling has to be able to reach the kernel with settings of its own, so
/// three kinds of sibling are skipped, and each one was a real false refusal:
///
///   * one whose configfs object is NOT there (`in_kernel`). A disabled or
///     frozen target holds no host object, so the node answers `Sole` and
///     accepts the save. This check used to refuse it;
///   * one asking for `dhchap`/`dhchap-bidi` with NO stored secret. That is
///     what an imported row looks like before the admin retypes the key
///     (§5.8); the catalog refuses to render it, so it never creates a host
///     object either. This check used to refuse the *other* target because of
///     it, with a message about an object that does not exist;
///   * one with the same `auth_method` as ours. The methods agreeing does not
///     make the KEYS agree, but the core cannot compare keys - they are
///     ciphertext bound to each target's own id, so equal plaintexts are
///     unequal strings. That case belongs to the node and stays there.
///
/// What is left is the case the node provably refuses either way round: two
/// live nvmet targets sharing a host NQN where one wants a key on the object
/// and the other wants none.
///
/// Comparison is case-insensitive. Not because a capital could otherwise hide
/// a collision - the sibling rows already passed `validate_nqn`, and a row of
/// our own with a capital fails a few lines below - but so that the message
/// the admin gets names the real problem instead of the alphabet.
///
/// `in_kernel` is injected for the same reason `installed` is: this must be
/// testable on a host with no configfs at all.
fn host_allowlist_conflict(
    target: &TargetRow,
    siblings: &[TargetRow],
    in_kernel: &dyn Fn(&TargetRow) -> bool,
) -> Result<()> {
    if target.protocol != "nvmet" || target.initiators.is_empty() {
        return Ok(());
    }
    let ours: Vec<String> = target
        .initiators
        .iter()
        .map(|n| n.trim().to_lowercase())
        .collect();
    for other in siblings {
        if other.target_id == target.target_id || other.protocol != "nvmet" {
            continue;
        }
        if other.auth_method == target.auth_method {
            continue;
        }
        // A sibling that cannot put anything on the object cannot disagree
        // with us about it - see the doc above for why each of these was a
        // refusal the node would not have made.
        if !in_kernel(other) {
            continue;
        }
        if matches!(other.auth_method.as_str(), "dhchap" | "dhchap-bidi")
            && other.auth_secret.is_empty()
        {
            continue;
        }
        let Some(shared) = other
            .initiators
            .iter()
            .find(|n| ours.contains(&n.trim().to_lowercase()))
        else {
            continue;
        };
        let (with_key, without_key) = if target.auth_method == "none" {
            (other.name.as_str(), target.name.as_str())
        } else if other.auth_method == "none" {
            (target.name.as_str(), other.name.as_str())
        } else {
            // Two different authenticated methods (`dhchap` vs `dhchap-bidi`)
            // differ in the CONTROLLER key, which is the same object and the
            // same conflict.
            (target.name.as_str(), other.name.as_str())
        };
        return Err(anyhow!(
            "'{}' already allows host {shared}. nvmet keeps the DH-HMAC-CHAP settings on the host \
             object, which is shared by the whole node, so '{with_key}' and '{without_key}' cannot \
             disagree about it. Give this target its own host NQN, or use the same authentication \
             on both.",
            other.name
        ));
    }
    Ok(())
}

// =============================================================================
// evaluate - the unprivileged half, and the only thing that runs on a tick
// =============================================================================

/// Every interface of this node with the addresses it holds.
///
/// One interface can carry SEVERAL IPv4 addresses - a storage VLAN often lives
/// on a secondary one, which is why the RDMA probe collects aliases too.
/// Folding them into one address per name would make a portal bound to an
/// alias look like it had drifted.
fn interface_addresses() -> BTreeMap<String, Vec<String>> {
    let interfaces = interfaces();
    let mut addresses: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for iface in &interfaces {
        // Through the one shared definition, so "this interface's address"
        // means the same thing here, in the wizard and in `target_update`.
        addresses
            .entry(iface.name.clone())
            .or_insert_with(|| bindable_addresses(&interfaces, &iface.name));
    }
    addresses
}

/// Whether this node's kernel holds the configfs object of this target right
/// now. An unprivileged `is_dir` - configfs is 0755.
fn object_in_kernel(target: &TargetRow) -> bool {
    let path = if target.protocol == "nvmet" {
        format!("{}/subsystems/{}", block::NVMET_CONFIGFS, target.wwn)
    } else {
        format!("{}/iscsi/{}", block::TARGET_CONFIGFS, target.wwn)
    };
    Path::new(&path).is_dir()
}

/// The enabled targets this node judges FROZEN (portal drift): still in the
/// kernel and serving, left exactly as they are by the drift policy. The
/// sharing stop refuses while one exists (critic wave 10, M3): it would have
/// to take the export out, and neither a rollback nor the resume can put a
/// frozen target back - re-applying it would bind an address that moved.
pub fn frozen_targets(db: &DbPool) -> Result<Vec<TargetRow>> {
    let addresses = interface_addresses();
    Ok(frozen_among(store::list_targets(db)?, &kernel_can_serve, &addresses, &object_in_kernel, &|t| {
        t.luns.iter().all(|lun| Path::new(&lun.device_path).exists())
    }))
}

/// `frozen_targets` over given rows, with the host's facts injected. Only a
/// target that is IN THE KERNEL counts (critic wave 10, R2-1): a drifted
/// target configfs no longer holds - after a reboot - serves nothing, so
/// there is nothing a stop would take out and fail to put back.
pub(crate) fn frozen_among(
    targets: Vec<TargetRow>,
    installed: &dyn Fn(&str) -> bool,
    addresses: &BTreeMap<String, Vec<String>>,
    in_kernel: &dyn Fn(&TargetRow) -> bool,
    volume_exists: &dyn Fn(&TargetRow) -> bool,
) -> Vec<TargetRow> {
    targets
        .into_iter()
        .filter(|t| t.enabled && in_kernel(t))
        .filter(|t| target_state(t, volume_exists(t), installed, addresses, true).2 == Disposition::Freeze)
        .collect()
}

/// Whether this node's kernel holds `target` (its configfs object exists).
pub fn in_kernel(target: &TargetRow) -> bool {
    object_in_kernel(target)
}

/// How many ENABLED targets this node's kernel still holds - what the
/// sharing stop reads back after its sweep (wave 10): a target still there
/// is a client still holding a raw disk.
pub fn enabled_in_kernel(db: &DbPool) -> Result<usize> {
    Ok(store::list_targets(db)?.iter().filter(|t| t.enabled && object_in_kernel(t)).count())
}

/// Judges every row, persists what changed and raises or resolves the
/// portal-drift alert. Returns what `apply` should DO with each row.
///
/// It touches NOTHING outside the database: the whole judgement is the node's
/// interface list plus a `stat` of each backing device node plus a `stat` of
/// the configfs object. No privilege, no helper, no `zfs` - which is why it
/// can run on every tick of the restore loop, and why it must.
///
/// `installed` is injected for the same reason `target_state` takes it: the
/// verdict must be testable on a host with neither LIO nor nvmet.
///
/// OWNER DECISION (2026-09-04) #1 depends on exactly that. "Report the drift
/// and wait for an admin" is not a report if the only thing that ever
/// recomputes the state is a mutation: a DHCP lease renewal at 03:00 moves the
/// address, the portal stops answering, and the row stays green until somebody
/// happens to save an unrelated target. Splitting the judging out of `apply`
/// is what turns the decision into something that actually happens.
fn evaluate_rows(
    db: &DbPool,
    targets: &mut [TargetRow],
    installed: &dyn Fn(&str) -> bool,
    // Injected for the same reason `installed` is, and for one more: this
    // function SWEEPS the retry memory on every judgement, so with a global
    // one any test that judged rows quietly emptied the set another test was
    // asserting against. That was the whole reason the three production entry
    // points had no test - the seam is one parameter wide.
    retries: &RetryMemory,
    // The last tick's lost RDMA listeners (`LostListeners`), injected for
    // the same reason `retries` is.
    lost: &LostListeners,
    log: &mut Vec<String>,
) -> Result<BTreeMap<String, Disposition>> {
    let addresses = interface_addresses();
    // While this node's sharing is stopped (n18d, wave 10) every enabled
    // target is judged `suspended` / `Remove`: the sweeps take it out of the
    // kernel and nothing puts it back until the resume lifts the mark. Read
    // with `?`: an unreadable mark must not put every target back.
    let stopped = super::sharing::suspended(db)?;
    let mut disposition: BTreeMap<String, Disposition> = BTreeMap::new();
    for target in targets.iter_mut() {
        // Asked of the DEVICE NODE, not of `zfs list`. A zvol the kernel can
        // open is a zvol that exists, and this cannot report "gone" because a
        // `zfs` invocation timed out, lost a race with an import, or vanished
        // in an upgrade - which would otherwise tear every live target out of
        // the kernel and persist `error` in the database.
        let volume_exists = target
            .luns
            .iter()
            .all(|lun| Path::new(&lun.device_path).exists());
        let (state, detail, verdict) = super::sharing::target_state_while(
            stopped,
            target,
            target_state(target, volume_exists, installed, &addresses, object_in_kernel(target)),
        );
        let (state, mut detail) = judge_listeners(db, target, state, detail, lost, log);
        // The drift alert (§5.5, owner decision 2026-09-04). The admin who
        // picked an interface has to HEAR that the portal is no longer on it,
        // and a state chip on a tab nobody is looking at is not hearing it -
        // the export is silently unreachable until someone opens n12. The
        // alert closes itself when the address comes back, the same way a
        // disk health alert does.
        //
        // The errors are LOGGED, never swallowed: an alert that could not be
        // raised is the difference between an admin hearing about an exposed
        // raw disk and not.
        let key = drift_alert_key(&target.target_id);
        let outcome = if verdict == Disposition::Freeze {
            store::raise_coded_alert(
                db,
                &key,
                "warning",
                "target",
                &target.name,
                &store::AlertText::new(
                    "target_portal_moved",
                    format!("Target {}: the portal address moved", target.name),
                    detail.text.as_str(),
                )
                .param("target", &target.name),
            )
            .map(|_| ())
        } else {
            store::resolve_alert(db, &key)
        };
        if let Err(e) = outcome {
            tracing::warn!("tentanas targets: alert {key} not written: {e}");
            log.push(format!(
                "{}: the drift alert was not written: {e}",
                target.name
            ));
        }
        // N19b says since WHEN the address has been elsewhere: the open drift
        // alert's `raised_at`, stamped at the first tick that saw the move
        // and kept by every later one (critic wave 6, MINOR 11). A parameter
        // of the drift code only; an alert that could not be read leaves the
        // sentence without it rather than guessing.
        if verdict == Disposition::Freeze {
            if let Ok(Some(since)) = store::open_alert_raised_at(db, &key) {
                if let Some(reason) = detail.reasons.iter_mut().find(|r| r.code == "target_portal_moved") {
                    reason.params.insert("since".to_string(), since);
                }
            }
        }
        // The codes count as a change: a row stored before migration 23 has
        // the sentence and no codes, and this is what gives it them.
        let changed = target.state != state
            || target.state_detail != detail.text
            || target.state_reasons != detail.reasons;
        if changed {
            store::set_target_state(db, &target.target_id, state, &detail, &detail.reasons)?;
        }
        // Since WHEN the backing volume has been missing. Recorded here
        // because this is the one place that already asks - and recorded as a
        // TIMESTAMP rather than a tick count so that judging the same row
        // twice in one tick (the sweep re-judges under the lock) cannot make
        // the answer arrive sooner. See `removal_is_due`.
        GraceClock::global().note(&target.target_id, volume_exists);
        disposition.insert(target.target_id.clone(), verdict);
        // Logged only when it CHANGED. `state_detail` is non-empty for every
        // target without authentication - the most common configuration there
        // is - so an unconditional line here was 4320 identical INFO lines a
        // day per such target, 43 000 on a ten-target node, burying every line
        // that meant something. `set_target_state` above is already gated this
        // way and so is `resolve_alert`; the log was the one that was not.
        let logged = target.state != state || target.state_detail != detail.text;
        target.state = state.to_string();
        target.state_detail = detail.text;
        target.state_reasons = detail.reasons;
        if logged && !target.state_detail.is_empty() {
            log.push(format!("{}: {}", target.name, target.state_detail));
        }
    }
    // Rows that are gone take their grace clock and their remembered apply
    // failure with them, so a target recreated with a fresh id never inherits
    // an old one's countdown or an old one's retry.
    GraceClock::global().forget_missing(targets);
    retries.forget_missing(targets);
    Ok(disposition)
}

/// The lost-RDMA-listener half of a row's judgement (critic RDMA r1, MAJOR
/// 2): the state and detail `target_state` gave, turned into `error` when
/// the last tick found this ACTIVE target's RDMA listener gone, and the
/// target's alert raised or closed to match.
fn judge_listeners(
    db: &DbPool,
    target: &TargetRow,
    state: &'static str,
    detail: CodedText,
    lost: &LostListeners,
    log: &mut Vec<String>,
) -> (&'static str, CodedText) {
    // A lost RDMA listener (critic RDMA r1, MAJOR 2). configfs keeps
    // asking for it after the kernel dropped it (measured, R.5), so
    // nothing above can see it: only the CM table read by the tick does.
    // An `active` target with one is NOT active - its iSER / NVMe-oF over
    // RDMA initiators reach nothing - and its organisation hears it as an
    // alert, closed again by the first tick that finds the listener back.
    // The verdict stays: the object is in the kernel, and re-applying it
    // would write the same `iser = 1` / port link and recreate nothing.
    let gone = if state == "active" {
        lost.of(target)
    } else {
        lost.forget(&target.target_id);
        Vec::new()
    };
    let (state, detail) = if gone.is_empty() {
        (state, detail)
    } else {
        ("error", listener_lost_detail(&gone).and(detail))
    };
    let listener_key = listener_alert_key(&target.target_id);
    let listener_outcome = match gone.first() {
        Some(first) => store::raise_coded_alert(
            db,
            &listener_key,
            "warning",
            "target",
            &target.name,
            &store::AlertText::new(
                "target_listener_lost",
                format!("Target {}: its RDMA listener is gone", target.name),
                detail.text.as_str(),
            )
            .param("target", &target.name)
            .param("address", &first.address)
            .param("port", first.port)
            .param("transport", &first.transport)
            .param("shared", gone.iter().any(|l| l.state == "listener_lost_shared")),
        )
        .map(|_| ()),
        None => store::resolve_alert(db, &listener_key),
    };
    if let Err(e) = listener_outcome {
        tracing::warn!("tentanas targets: alert {listener_key} not written: {e}");
        log.push(format!("{}: the RDMA listener alert was not written: {e}", target.name));
    }
    (state, detail)
}

/// How long a backing volume must be CONTINUOUSLY absent before a live export
/// is taken out of the kernel.
///
/// WHY there is a grace period at all: the verdict behind it is one
/// `Path::exists` on `/dev/zvol/...` at one instant, and `sweep_removals` acts
/// on it by cutting a client off from a raw disk mid-write. A udev link that
/// has not appeared yet, a pool re-importing, a `zpool export` an admin is
/// about to undo - all of them read exactly like "this volume is gone
/// forever" to a single `stat`. The drift decision already says a live
/// initiator must not lose its disk over a transient; a device node is the
/// same kind of fact as an address.
///
/// It does NOT delay the report. The row goes red and the detail says what
/// happened on the very first judgement - only the privileged, destructive
/// half waits.
///
/// NINETY SECONDS IS A JUDGEMENT, not a measurement. A udev link appears in
/// seconds; a pool import with a large ARC or dedup table can take minutes;
/// nobody has measured either on the machines this runs on. The failure
/// direction is what makes the guess acceptable: too short costs an
/// interruption the apply sweep closes within twenty seconds, too long leaves
/// a client with I/O errors instead of a disk that cleanly went away - and of
/// those two, the second is the one that does not destroy anything.
const VOLUME_GONE_GRACE: Duration = Duration::from_secs(90);

/// Whether a `Remove` verdict may be ACTED ON now.
///
/// The verdict is honest the moment it is made; this is about the destructive
/// half. Three things produce `Remove` and they do not deserve the same
/// treatment:
///
///   * `!enabled` - the admin pressed "stop". No confirmation needed; that IS
///     the confirmation.
///   * the kernel cannot serve the protocol - unreachable while the object is
///     in configfs, since the tree being there is what `kernel_can_serve`
///     answers yes to.
///   * the backing volume is gone - one `stat`, and the thing it triggers is
///     taking a raw disk away from a client that is writing to it. This one
///     waits for `VOLUME_GONE_GRACE` of continuous absence.
fn removal_is_due(target: &TargetRow) -> bool {
    removal_is_due_with(target, &GraceClock::global())
}

/// The same decision against a GIVEN grace clock.
///
/// The clock is a parameter for the reason `installed` and `in_kernel` are:
/// the global one is process state, and `cargo test` runs tests in parallel.
/// Three tests used to share it under the same target id, winding it backwards
/// and clearing it wholesale - so the two tests guarding the previous round's
/// blocker fix could go either way depending on thread order, in both
/// directions. A test that can pass while the code is broken is worse than no
/// test, and these were the ones watching a client's disk.
fn removal_is_due_with(target: &TargetRow, since: &GraceClock) -> bool {
    // A disabled target, and one stopped with the node's sharing (its judged
    // state, `sharing::target_state_while`): the admin asked for it to stop,
    // so no grace period applies.
    if !target.enabled || target.state == "suspended" {
        return true;
    }
    let volume_exists = target
        .luns
        .iter()
        .all(|lun| Path::new(&lun.device_path).exists());
    if volume_exists {
        return true;
    }
    since
        .waited(&target.target_id)
        .is_some_and(|w| w >= VOLUME_GONE_GRACE)
}

/// When each target's backing volume was first seen missing.
///
/// One instance per caller-supplied clock; `global()` is the process-wide one
/// the tick and the sweeps share, and a test makes its own.
struct GraceClock(std::sync::Mutex<BTreeMap<String, std::time::Instant>>);

impl GraceClock {
    fn new() -> Self {
        Self(std::sync::Mutex::new(BTreeMap::new()))
    }

    fn global() -> &'static Self {
        static CLOCK: std::sync::OnceLock<GraceClock> = std::sync::OnceLock::new();
        CLOCK.get_or_init(GraceClock::new)
    }

    /// `or_insert_with`, never `insert`: judging the same row twice in one
    /// tick - which the sweeps do, re-judging under the lock - must not bring
    /// the deadline closer. That is why this is a timestamp and not a counter.
    fn note(&self, target_id: &str, volume_exists: bool) {
        let Ok(mut since) = self.0.lock() else {
            return;
        };
        if volume_exists {
            since.remove(target_id);
        } else {
            since
                .entry(target_id.to_string())
                .or_insert_with(std::time::Instant::now);
        }
    }

    fn waited(&self, target_id: &str) -> Option<Duration> {
        self.0
            .lock()
            .ok()
            .and_then(|since| since.get(target_id).map(|at| at.elapsed()))
    }

    fn forget_missing(&self, targets: &[TargetRow]) {
        if let Ok(mut since) = self.0.lock() {
            since.retain(|id, _| targets.iter().any(|t| t.target_id == *id));
        }
    }

    /// Moves an existing mark back in time, so a test can reach the far side
    /// of the grace period without waiting ninety seconds.
    ///
    /// It REQUIRES the mark to exist and says so if it does not: that is what
    /// makes the tests around it discriminating rather than decorative. A test
    /// that silently created the mark here would pass just as happily against
    /// a `note` that never recorded anything.
    #[cfg(test)]
    fn rewind_for_test(&self, target_id: &str, by: Duration) {
        let mut since = self.0.lock().expect("grace clock");
        let at = since
            .get_mut(target_id)
            .unwrap_or_else(|| panic!("{target_id} has no mark to rewind - `note` did not record"));
        *at = std::time::Instant::now() - by;
    }
}

/// What one judging pass found: the lines for the log, and the two things the
/// tick may have to ACT on.
///
/// The pair is deliberately symmetric. A verdict is a statement about what
/// this node should be serving, and it is worth exactly nothing until
/// something carries it out. Round 5 gave `Remove` an executor on the tick and
/// left `Apply` without one, which turned every wrong `Remove` into a
/// permanent, silent loss: the tick took a target out of the kernel on one
/// missed `stat` and nothing ever put it back, while the row read `active`.
pub struct Evaluation {
    pub log: Vec<String>,
    /// A row judged `Remove` whose object is STILL in this node's configfs,
    /// and whose removal is due (see `removal_is_due`).
    pub removals_pending: bool,
    /// A row judged `Apply` that this node is NOT currently exporting.
    pub applies_pending: bool,
}

/// The tick version: judge every row, persist, alert, and touch no kernel.
///
/// It deliberately does NOT take `apply_lock`. Taking it would make the
/// judgement wait behind a running apply - and the judgement is what raises the
/// drift alert, the one thing on this path that has to happen on a schedule
/// rather than when a mutation finishes. The cost of not taking it is bounded
/// and small: a judgement that races an apply can persist a `state_detail`
/// computed a moment before that apply's own, and the next tick recomputes it
/// twenty seconds later. Nothing downstream reads `state` to decide anything -
/// every verdict comes from `Disposition`, and the sweeps re-judge under the
/// lock precisely so that no ACTION rests on this reading.
pub fn evaluate(db: &DbPool) -> Result<Evaluation> {
    let mut targets = store::list_targets(db)?;
    let mut log = Vec::new();
    let disposition = evaluate_rows(
        db,
        &mut targets,
        &kernel_can_serve,
        RetryMemory::global(),
        LostListeners::global(),
        &mut log,
    )?;
    Ok(Evaluation {
        removals_pending: !rows_to_remove(
            &targets,
            &disposition,
            &object_in_kernel,
            &removal_is_due,
        )
        .is_empty(),
        applies_pending: !rows_to_apply(
            &targets,
            &disposition,
            &object_in_kernel,
            &apply_retry_pending,
        )
        .is_empty(),
        log,
    })
}

/// Targets whose last `apply_one` failed and that have not succeeded since.
///
/// WHY this exists next to `object_in_kernel`. The apply gate asks "is the
/// object there", and `apply_plan` STOPS AT THE FIRST FAILED STEP while the
/// object's own `mkdir` is one of the earliest steps in both plans - nvmet's
/// is the very first. So a plan that dies on the portal, on a namespace or on
/// `{tpg}/enable` leaves a directory that serves nothing, and a gate that only
/// looks for the directory reads that as "done": green chip, no retry, no
/// alert, forever.
///
/// Remembering the failure is the cheap half of the answer. The expensive half
/// would be observing what the kernel is actually SERVING (`{tpg}/enable`,
/// `{port}/subsystems/<nqn>`) - reads this app has never measured as
/// unprivileged, unlike the ones it already makes. This needs no new reading
/// and closes the loop deterministically: whatever failed is retried under the
/// same backoff until it stops failing.
///
/// In-memory on purpose: after a restart nothing is remembered, and the
/// one-shot restore re-applies every row anyway.
/// The set itself. One instance per caller-supplied memory; `global()` is the
/// process-wide one the tick and the sweeps share, and a test makes its own -
/// exactly the shape `GraceClock` has, and for exactly the same reason. This
/// is process state and `cargo test` runs tests in parallel: `evaluate_rows`
/// calls `forget_missing` on every judgement, so a test asserting against the
/// global set could have its entry swept away mid-test by an unrelated one.
struct RetryMemory(std::sync::Mutex<std::collections::BTreeSet<String>>);

impl RetryMemory {
    fn new() -> Self {
        Self(std::sync::Mutex::new(std::collections::BTreeSet::new()))
    }

    fn global() -> &'static Self {
        static FAILED: std::sync::OnceLock<RetryMemory> = std::sync::OnceLock::new();
        FAILED.get_or_init(RetryMemory::new)
    }

    /// Remembers a failed apply and forgets a successful one.
    fn note(&self, target_id: &str, ok: bool) {
        if let Ok(mut failed) = self.0.lock() {
            if ok {
                failed.remove(target_id);
            } else {
                failed.insert(target_id.to_string());
            }
        }
    }

    /// Whether this row's last apply left something unfinished.
    fn pending(&self, target: &TargetRow) -> bool {
        self.0
            .lock()
            .map(|failed| failed.contains(&target.target_id))
            .unwrap_or(false)
    }

    /// Drops the remembered failure of every target that is no longer in the
    /// database, so the set cannot grow for the life of the process and a
    /// target created later with a fresh id inherits nothing.
    fn forget_missing(&self, targets: &[TargetRow]) {
        if let Ok(mut failed) = self.0.lock() {
            failed.retain(|id| targets.iter().any(|t| t.target_id == *id));
        }
    }
}

fn note_apply_outcome(target_id: &str, ok: bool) {
    RetryMemory::global().note(target_id, ok);
}

/// Whether this row's last apply left something unfinished.
fn apply_retry_pending(target: &TargetRow) -> bool {
    RetryMemory::global().pending(target)
}

/// The alert key for "this node cannot reach its own kernel".
const ELEVATION_ALERT_KEY: &str = "elevation:channel";

/// Whether the privilege-channel alert should stand, and what it says.
///
/// THE `elevation` alert had a label in five locales, a row in n02 and no
/// producer anywhere. It is the fleet-visible half of the owner's decision of
/// 2026-09-04 (§3.4): a node without a provisioned channel does not count as
/// ready to serve, and its absence is a FAULT rather than a neutral state.
/// configfs is empty after every reboot and §3.4 forbids `target.service`, so
/// on such a node exports do not come back until a human arms the channel -
/// for SMB an inconvenience, for a raw disk handed to a hypervisor a datastore
/// with no disk.
///
/// It is a CONJUNCTION, and both halves must be able to clear it:
///   * the channel is not armed, and
///   * there is block work waiting.
///
/// The first version resolved only when the channel came back, so an admin who
/// instead deleted the row the alert was about - or whose vanished zvol
/// returned - kept a red alert about work that no longer exists, with no
/// action that could clear it. Same shape as `RetryClock`'s "nothing pending
/// is success".
///
/// A node with no block targets is not faulty for having no channel, which is
/// why this is not simply `!armed`.
fn channel_alert(
    armed: bool,
    pending: &Evaluation,
) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    if armed || !(pending.applies_pending || pending.removals_pending) {
        return None;
    }
    Some((
        "warning",
        "channel",
        "the privilege channel is not armed, so this node cannot reach the kernel",
        "block targets are waiting to be applied or removed. configfs is empty after a reboot \
         and only this app restores it, so exports stay down until the channel is armed \
         (Environment → provision).",
    ))
}

/// The rows the removal sweep would act on, given a judgement.
///
/// (Test note: `in_kernel` is injected for the same reason `installed` is -
/// so the selection can be exercised on a host with no configfs at all,
/// instead of a test rewriting the filter and agreeing with itself.)
///
/// ONE function, called both by the gate that decides whether the tick reaches
/// for the privilege channel and by the sweep that does the removing - so the
/// two can never disagree, and so a test can exercise the real selection
/// instead of a copy of it. `in_kernel` is injected for the same reason
/// `installed` is: the selection has to be testable on a host with no configfs
/// at all.
///
/// Three conditions, each carrying its own weight:
///   * the verdict is `Remove`. `Freeze` is a DIFFERENT variant and can never
///     appear here - that is the property the owner's drift decision rests on,
///     and widening this to "not Apply" would quietly break it;
///   * the object is actually in the kernel, so a row that was never applied
///     is not swept forever;
///   * the removal is DUE (`removal_is_due`) - a vanished volume waits out its
///     grace period before a client loses a disk over it.
fn rows_to_remove<'a>(
    targets: &'a [TargetRow],
    disposition: &BTreeMap<String, Disposition>,
    in_kernel: &dyn Fn(&TargetRow) -> bool,
    due: &dyn Fn(&TargetRow) -> bool,
) -> Vec<&'a TargetRow> {
    targets
        .iter()
        .filter(|t| disposition.get(&t.target_id) == Some(&Disposition::Remove))
        .filter(|t| in_kernel(t))
        .filter(|t| due(t))
        .collect()
}

/// The rows the apply sweep would act on: judged `Apply`, and either this node
/// has no configfs object for them or their last apply failed.
///
/// The wording matters because the two are not the same question. "Not
/// exporting" is what the gate WANTS to ask; "no directory" is what it can ask
/// cheaply and without a reading this app has never measured as unprivileged.
/// The gap between them - a plan that died after `mkdir` and before
/// `{tpg}/enable` - is what the remembered failure covers.
///
/// The missing half of the reconcile, and its absence was the blocker. Every
/// path that puts something INTO the kernel used to be a mutation of that one
/// row, a config import, or a one-shot restore whose latch closed on the first
/// `Ok` - including an `Ok` that applied nothing because every row had been
/// judged `Remove`. So: a zvol whose udev link had not appeared yet produced a
/// green job and no target; a pool that came back after a `zpool export`
/// produced a green row and no target; and a reboot where the pool imported
/// more slowly than the app produced no targets at all and never even loaded
/// the kernel modules.
///
/// `object_in_kernel` is an unprivileged `is_dir`, so asking this costs a
/// `stat` per row - the same price the removal gate pays. What that saves is
/// the CATALOG invocation, not the sudo: the tick reaches these gates from
/// inside `channel_available`, which runs `sudo -n -- tentanas-helper
/// --version` on every tick whatever they answer.
fn rows_to_apply<'a>(
    targets: &'a [TargetRow],
    disposition: &BTreeMap<String, Disposition>,
    in_kernel: &dyn Fn(&TargetRow) -> bool,
    retry: &dyn Fn(&TargetRow) -> bool,
) -> Vec<&'a TargetRow> {
    targets
        .iter()
        .filter(|t| disposition.get(&t.target_id) == Some(&Disposition::Apply))
        .filter(|t| !in_kernel(t) || retry(t))
        .collect()
}

/// Why a target's saved change did NOT reach the kernel, when that is what
/// happened.
///
/// The question it answers is "is this row now what the node judged it to be",
/// not "is it frozen". It used to be only the second, and the gap was a green
/// job for three different saves the kernel never heard:
///
///   * FROZEN (portal drift) - `apply` skips the row on purpose, so the most
///     likely reaction to a drift alert, taking an initiator off the allowlist
///     of the target the alert is about, got a green "saved" for a revocation
///     nothing performed. This was the original case.
///   * judged `Apply`, not in the kernel - a target created on a zvol whose
///     udev link had not appeared yet is judged `Remove` at that instant,
///     applies nothing, and reports success for a target that does not exist.
///     The tick's apply sweep will pick it up within twenty seconds, but the
///     job that claimed to have made it must not claim that.
///   * judged `Remove`, still in the kernel - "Stop target" where the removal
///     failed. The chip says stopped, the toast says stopped, and the client
///     keeps writing to a raw disk.
///
/// The sentence is the row's own `state_detail` where there is one, because
/// that is the sentence the admin is already reading on n12.
pub fn unapplied_reason(db: &DbPool, name: &str) -> Result<Option<String>> {
    // By name, which is UNIQUE in `nas_targets`: the job carries the subject
    // it was spawned with, and that is the name.
    let Some(target) = store::target_by_name(db, name)? else {
        return Ok(None);
    };
    let target = &target;
    let volume_exists = target
        .luns
        .iter()
        .all(|lun| Path::new(&lun.device_path).exists());
    let in_kernel = object_in_kernel(target);
    // The same judgement the sweeps act on, the stopped node's included.
    let (_, detail, verdict) = super::sharing::target_state_while(
        super::sharing::suspended(db)?,
        target,
        target_state(target, volume_exists, &kernel_can_serve, &interface_addresses(), in_kernel),
    );
    let because = |what: &str| {
        Some(if detail.is_empty() {
            what.to_string()
        } else {
            format!("{what}: {detail}")
        })
    };
    Ok(match (verdict, in_kernel) {
        (Disposition::Freeze, _) => because("this target was left exactly as it is"),
        (Disposition::Apply, false) => {
            because("this node is not exporting it yet - the next reconcile will try again")
        }
        (Disposition::Remove, true) => {
            because("it is still in this node's kernel and still serving clients")
        }
        _ => None,
    })
}

/// Serialises every apply on this node.
///
/// WHY a lock and not a job queue: two `apply` runs at once corrupt each
/// other's view of a NODE-WIDE resource. `observe_nvmet` picks the lowest free
/// port index out of the directories that exist; two concurrent runs pick the
/// SAME index, both `mkdir` it, and the second one's `addr_traddr` write lands
/// on a port the first has already enabled by linking a subsystem into it -
/// which is -EACCES (measured: "Disable port '247' before changing attribute
/// in nvmet_addr_traddr_store"), and `apply_plan` stops at the first failed
/// step, leaving a subsystem with no port. Two admins saving two targets is
/// enough; so is one save landing on the one-shot restore.
///
/// A `tokio::sync::Mutex` because the guard is held across `await` points, and
/// deliberately not `try_lock`: the second save must WAIT and then reconcile
/// against what the first one actually left in the kernel, not fail.
fn apply_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Recomputes every target's state and makes the kernel match it.
///
/// Also the RESTORE: configfs is empty after a reboot, so the same function
/// that a wizard save runs is what the instance runs when it starts. There is
/// no second path and no `saveconfig` (§3.4).
///
/// Node-wide: the restore is the one caller, and it has to put EVERY
/// organisation's targets back, and with them the orphan sweep. A job one
/// organisation owns never comes here: it goes through `apply_for_org`, whose
/// kernel half reaches that organisation's rows and nobody else's (and whose
/// `scope` is what narrows a save to one row).
///
/// WHY the scope exists (owner decision 2026-09-04): every mutation used to
/// re-render every target on the node. Nothing about that was unsafe -
/// re-applying a live target is measured not to drop a session - but it made
/// one edit write ~300 configfs attributes on a 20-target node, put twenty
/// full plans in the job log of a single save so the lines that mattered could
/// not be found, and gave two concurrent saves twenty chances at the port
/// collision above instead of one. The JUDGING half stays node-wide whatever
/// the scope is: the drift alert has to be right for every row, and it costs
/// no privilege at all.
pub async fn apply(
    db: &DbPool,
    cipher: &SettingsCipher,
    explicit: Option<&ElevationToken>,
) -> Result<Vec<String>> {
    let report = apply_report(db, cipher, explicit, Reach::Node, &Executor::Helper).await?;
    if !report.failed.is_empty() {
        return Err(anyhow!("{}", joined(&report.failed)));
    }
    Ok(report.log)
}

/// `apply`, for a job ONE organisation owns: a reconcile whose KERNEL half
/// touches that organisation's rows and nothing of anybody else's, and whose
/// log and error say only what `org_id` may read.
///
/// `scope = Some(target_id)` is a wizard save, a pause or a resume: that one
/// row, and only while `org_id` owns it. `None` is the target delete and the
/// config import: every row `org_id` owns, plus the orphan sweep.
///
/// WHY the kernel half is cut rather than its log (wave-3 critic N1). The
/// delete and the import used to run the NODE-WIDE apply and filter its log
/// by the names of the other organisations' targets. The log of an apply is
/// the helper's rendered plan, and a plan names far more than the target:
/// `mkdir …/core/iblock_0/tentanas_<name>_lun0` (the backstore, where `-`
/// becomes `_` and the name is glued between underscores, so no token match
/// can find it), `…/hosts/<host nqn>` of the other tenant's clients,
/// `…/addr_traddr = <its portal>`. A denylist over that text leaks whatever
/// the list forgot. Neither operation needs another tenant's rows re-applied
/// - so it does not touch them, and there is nothing of theirs to filter:
///
///   * the delete takes out ONE target through `remove`, which unlinks a
///     shared nvmet port or host object only when this target was the last
///     one using it (`remove_nvmet`), and a LIO target owns its whole tree -
///     nothing another target serves changes, so nothing needs re-applying;
///   * the import creates only the importing organisation's rows;
///   * whatever of another organisation's IS out of step, the node's own
///     reconcile (`sweep_applies`/`sweep_removals` on every armed tick, the
///     restore after a reboot) puts right, unscoped, with its log in the node
///     log - which is where a tenant's job log has no business reaching.
///
/// Orphans are foreign to everybody: their row is gone, their owner unknown,
/// and their WWN and backstore embed the name they had. They are still
/// swept here - the delete is where they come from - but the job does not
/// mention them, not even as a count (wave-4 round-2 critic minor 3): "1
/// leftover was taken out" tells the tenant that some delete failed on this
/// node earlier, and nothing proves it was theirs. Their kernel lines, the
/// counts (`Report::orphans_removed`, `Report::orphans_failed`) and any
/// teardown error go to the node log. An orphan whose teardown FAILS does not
/// fail the job either: the caller could not act on it.
///
/// The other organisations' rows are not mentioned at all - not even as a
/// count (wave-4 critic M1): a tenant cannot learn how many targets other
/// organisations have on this node any other way, and a count repeated in
/// every delete's log would tell it that number over time.
///
/// The judging half stays node-wide (the drift alert has to be right for
/// every row); of its lines, only those that start with one of `org_id`'s own
/// target names reach the job. Everything that does reach it still goes
/// through `scope_log`, as a second guard for text the helper wrote about a
/// row of ours that mentions somebody else's (a port another subsystem holds,
/// say). The foreign names are read BEFORE and AFTER the apply and both lists
/// are used: a target another organisation deletes while this runs is gone
/// from the second read but may already be in a line of the first.
///
/// When the owners cannot be read, NOTHING is shown: an unscoped log is
/// exactly what this exists to prevent.
pub async fn apply_for_org(
    db: &DbPool,
    cipher: &SettingsCipher,
    explicit: Option<&ElevationToken>,
    scope: Option<&str>,
    org_id: &str,
) -> Result<Vec<String>> {
    apply_for_org_with(db, cipher, explicit, scope, org_id, &Executor::Helper).await
}

/// `apply_for_org` with the kernel half injected. Production passes the
/// helper; a test passes an executor that renders the helper's real plan
/// without touching a kernel, which is the only way a unit test can see the
/// text a tenant's job log would really receive.
async fn apply_for_org_with(
    db: &DbPool,
    cipher: &SettingsCipher,
    explicit: Option<&ElevationToken>,
    scope: Option<&str>,
    org_id: &str,
    executor: &Executor,
) -> Result<Vec<String>> {
    let before = foreign_target_markers(db, org_id);
    let report = apply_report(
        db,
        cipher,
        explicit,
        Reach::Org {
            org_id,
            target: scope,
        },
        executor,
    )
    .await?;
    let seen = store::target_owners(db).and_then(|owners| {
        let mut markers = before?;
        markers.extend(foreign_target_markers(db, org_id)?);
        markers.extend(report.orphan_wwns.iter().cloned());
        Ok((owners, markers))
    });
    let (owners, markers) = match seen {
        Ok(seen) => seen,
        Err(e) => {
            tracing::warn!("tentanas targets: the apply log is withheld: {e}");
            if report.failed.is_empty() {
                return Ok(vec![format!(
                    "the apply log is withheld: the target owners could not be read ({e})"
                )]);
            }
            return Err(anyhow!(
                "the reconcile failed; its details are withheld because the target owners could not be read ({e})"
            ));
        }
    };
    let (log, error) = scope_outcome(report.log, &report.failed, &owners, &markers, org_id);
    if let Some(error) = error {
        tracing::warn!("tentanas targets: reconcile failed: {}", joined(&report.failed));
        return Err(anyhow!("{error}"));
    }
    // The leftovers this run swept are the node's business, not the job's.
    if report.orphans_removed + report.orphans_failed > 0 {
        tracing::info!(
            "tentanas targets: a reconcile for an organisation swept {} leftover kernel object(s), {} of them not removed",
            report.orphans_removed + report.orphans_failed,
            report.orphans_failed
        );
    }
    Ok(log)
}

/// The part of one reconcile `org_id` may read: the log lines that name no
/// other organisation's target, and - when anything failed - the error of its
/// OWN targets.
///
/// A failure of the caller's own target whose TEXT mentions a foreign target
/// (a helper refusing because of another subsystem, say) keeps the target's
/// name and loses the text: the tenant must still learn its target failed.
/// An orphan never reaches this: an organisation's reconcile sweeps a failed
/// orphan for the node log and does not fail over it (`apply_for_org`).
///
/// Every failure IS the caller's: `apply_report` under `Reach::Org` only
/// touches rows it read as `org_id`'s, under the lock that lists them. There
/// used to be an "{n} other target(s) could not be reconciled" count for the
/// rest, which could never be non-zero (wave-4 round-2 critic minor 7). The
/// owner check stays as a guard against a failure it cannot name - a row
/// deleted after that locked read no longer has an owner in `owners` - and
/// such a failure is said without a name, so the job never fails silently.
fn scope_outcome(
    log: Vec<String>,
    failed: &[TargetFailure],
    owners: &std::collections::HashMap<String, String>,
    markers: &[String],
    org_id: &str,
) -> (Vec<String>, Option<String>) {
    let log = super::shares::scope_log(log, markers);
    if failed.is_empty() {
        return (log, None);
    }
    let own = |f: &TargetFailure| {
        !org_id.is_empty() && owners.get(&f.target_id).map(String::as_str) == Some(org_id)
    };
    let parts: Vec<String> = failed
        .iter()
        .filter(|f| own(f))
        .map(|f| format!("{}: {}", f.name, failure_detail(&f.error, markers)))
        .collect();
    if parts.is_empty() {
        return (log, Some("a target of this job changed while it was reconciled; the node log has the error".to_string()));
    }
    (log, Some(parts.join("; ")))
}

/// A failure's text as the owner of the failing target may read it: as is,
/// unless it mentions a target of ANOTHER organisation (`markers`), in which
/// case only the fact survives. The full text is in the node log.
fn failure_detail(error: &str, markers: &[String]) -> String {
    if failure_error_visible(error, markers) {
        error.to_string()
    } else {
        "the kernel refused the change; the node log has the full error".to_string()
    }
}

/// Whether the kernel's error may be shown to the target's owner: it names
/// no other organisation's object.
fn failure_error_visible(error: &str, markers: &[String]) -> bool {
    !super::shares::scope_log(vec![error.to_string()], markers).is_empty()
}

/// One target a reconcile could not bring to its verdict. Kept structured -
/// not a pre-joined sentence - so every reader can decide which of them it
/// may name (`scope_outcome`, `report_target_failures`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetFailure {
    /// Empty for an orphan: a kernel object with no row, owned by nobody.
    pub target_id: String,
    pub name: String,
    pub error: String,
}

impl TargetFailure {
    fn of(target: &TargetRow, error: &anyhow::Error) -> Self {
        Self {
            target_id: target.target_id.clone(),
            name: target.name.clone(),
            error: error.to_string(),
        }
    }
}

/// The node-local sentence of several failures: `"{name}: {error}; …"`. For
/// the node log and the unscoped `apply` only - never for a tenant.
fn joined(failed: &[TargetFailure]) -> String {
    failed
        .iter()
        .map(|f| format!("{}: {}", f.name, f.error))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Which rows the KERNEL half of one reconcile may touch. The judging half is
/// node-wide whatever this says.
#[derive(Debug, Clone, Copy)]
enum Reach<'a> {
    /// Every row, plus the orphan sweep: the restore - the SERVING side, which
    /// has to put every organisation's targets back after a reboot.
    Node,
    /// The rows `org_id` owns - all of them, or the one `target` names -
    /// and, when `target` is `None`, the orphan sweep with its kernel lines
    /// kept out of the returned log. See `apply_for_org`.
    Org {
        org_id: &'a str,
        target: Option<&'a str>,
    },
}

/// What one reconcile did.
#[derive(Debug, Default)]
struct Report {
    /// The log of the rows in reach (for `Reach::Org`, the judging lines of
    /// the caller's own rows only).
    log: Vec<String>,
    /// The rows (and, with an empty id, the orphans) it could not bring to
    /// their verdict.
    failed: Vec<TargetFailure>,
    /// `Reach::Org` only: how many orphans were taken out. Their lines went to
    /// the node log, not to `log`.
    orphans_removed: usize,
    /// `Reach::Org` only: how many orphans could NOT be taken out. Their
    /// errors went to the node log; they do not fail the organisation's job.
    orphans_failed: usize,
    /// `Reach::Org` only: the WWNs of the orphans it swept, for the markers
    /// of whatever text of ours might still mention one.
    orphan_wwns: Vec<String>,
}

/// Who carries out the kernel half of a reconcile.
///
/// An enum and not a trait: there is one production executor, the test one
/// exists only under `cfg(test)`, and a plain `match` keeps the futures of
/// `apply_report` exactly as `Send` as they were - the jobs that await them
/// are spawned on the runtime.
enum Executor {
    /// The privileged helper, through the broker.
    Helper,
    /// Renders the plan the helper would print for each apply and touches no
    /// kernel. See `tests::RenderingKernel`.
    #[cfg(test)]
    Rendering(tests::RenderingKernel),
}

impl Executor {
    /// Whether this node can serve `protocol` - the verdict's input.
    fn can_serve(&self, protocol: &str) -> bool {
        match self {
            Executor::Helper => kernel_can_serve(protocol),
            #[cfg(test)]
            Executor::Rendering(k) => k.can_serve(protocol),
        }
    }

    /// Whether the target's configfs object is there now - the removal gate.
    fn in_kernel(&self, target: &TargetRow) -> bool {
        match self {
            Executor::Helper => object_in_kernel(target),
            #[cfg(test)]
            Executor::Rendering(k) => k.in_kernel(target),
        }
    }

    /// The objects under this app's WWN authority with no row behind them.
    fn orphans(&self, rows: &[TargetRow]) -> Vec<(String, String)> {
        match self {
            Executor::Helper => orphans(rows),
            #[cfg(test)]
            Executor::Rendering(k) => k.orphans(rows),
        }
    }

    async fn apply(
        &self,
        db: &DbPool,
        cipher: &SettingsCipher,
        target: &TargetRow,
        explicit: Option<&ElevationToken>,
        log: &mut Vec<String>,
    ) -> Result<()> {
        // A kernel change the tick's RDMA reading must not outlive (MINOR 2).
        let _change = LostListeners::global().changing(&target.target_id);
        match self {
            Executor::Helper => apply_one(db, cipher, target, explicit, log).await,
            #[cfg(test)]
            Executor::Rendering(k) => k.apply(target, log),
        }
    }

    async fn remove(
        &self,
        db: &DbPool,
        target: &TargetRow,
        explicit: Option<&ElevationToken>,
        log: &mut Vec<String>,
    ) -> Result<()> {
        let _change = LostListeners::global().changing(&target.target_id);
        match self {
            Executor::Helper => remove_one(db, target, explicit, log).await,
            #[cfg(test)]
            Executor::Rendering(k) => k.remove(target, log),
        }
    }
}

/// The body of `apply` and `apply_for_org`: judge every row, then carry out
/// the verdicts of the rows in `reach`. `Err` is a failure of the reconcile
/// ITSELF (the database), which names no target.
async fn apply_report(
    db: &DbPool,
    cipher: &SettingsCipher,
    explicit: Option<&ElevationToken>,
    reach: Reach<'_>,
    executor: &Executor,
) -> Result<Report> {
    let _guard = apply_lock().lock().await;
    let mut targets = store::list_targets(db)?;
    // Read under the same lock as the rows, so the owner of every row this
    // run touches is the owner it had when it was listed. Only an
    // organisation's reconcile needs it - and it needs it BEFORE the kernel
    // half, because "whose row is this" is what decides whether it is touched
    // at all. Unreadable means nothing is touched.
    let owners = match reach {
        Reach::Org { .. } => Some(store::target_owners(db)?),
        _ => None,
    };
    let own = |target: &TargetRow| match (reach, &owners) {
        (Reach::Org { org_id, .. }, Some(owners)) => {
            !org_id.is_empty() && owners.get(&target.target_id).map(String::as_str) == Some(org_id)
        }
        _ => true,
    };
    // The kernel half only ever touches the rows in reach. A target nobody
    // changed is left exactly as it is - including a broken one, whose error
    // belongs to its own save and not to somebody else's.
    let in_reach = |target: &TargetRow| match reach {
        Reach::Node => true,
        Reach::Org { target: only, .. } => {
            own(target) && only.is_none_or(|id| id == target.target_id)
        }
    };

    // What to do with each row, keyed by target id. It cannot live on
    // `TargetRow` - the row is the DESIRED state and this is a verdict about
    // the node - and the two loops below need it after the judging loop ends.
    let mut judged = Vec::new();
    let disposition = evaluate_rows(
        db,
        &mut targets,
        &|protocol: &str| executor.can_serve(protocol),
        RetryMemory::global(),
        LostListeners::global(),
        &mut judged,
    )?;
    // Every judging line is `"{name}: …"`. An organisation's job keeps the
    // lines of ITS rows by that prefix - an allowlist, which a name it does
    // not know cannot slip through (a name holds no ':' or ' ', `name_valid`).
    let mut log: Vec<String> = match reach {
        Reach::Org { .. } => {
            let prefixes: Vec<String> = targets
                .iter()
                .filter(|t| own(t))
                .map(|t| format!("{}: ", t.name))
                .collect();
            judged
                .into_iter()
                .filter(|line| prefixes.iter().any(|p| line.starts_with(p.as_str())))
                .collect()
        }
        _ => judged,
    };
    let mut report = Report::default();

    // A frozen target is left ALONE - not removed, not re-applied - so both
    // loops below have to skip it. Reading the verdict rather than the state
    // is what keeps that promise: `error` alone would send it to the removal
    // loop with everything else that is not active.
    let verdict_of = |target: &TargetRow| {
        disposition
            .get(&target.target_id)
            .copied()
            .unwrap_or(Disposition::Remove)
    };

    let mut failed: Vec<TargetFailure> = Vec::new();

    // Removals FIRST, and every one of them attempted: stopping an export must
    // never be blocked by a target further down the list failing to apply. A
    // disabled or broken target that stays in the kernel keeps handing a client
    // a raw disk.
    //
    // Through `enact_removals`, which is the ONLY way a row-judged removal
    // reaches the kernel - so this path cannot drift away from the tick's the
    // way it did when the grace period was added to one of them and not the
    // other. That is not hypothetical: this loop used to have its own
    // predicate, and the node-wide apply was then reached by the delete, the
    // config import and the restore, so a pool re-importing while an admin
    // deleted an unrelated target tore a live export out with no grace at all.
    failed.extend(
        enact_removals(db, &targets, &disposition, &in_reach, executor, explicit, &mut log).await,
    );

    // Orphans: an object this app created whose row is gone. It happens when a
    // delete removed the row and its job then failed (no channel, mode B with
    // no password, a restart in between). Nothing else would ever take it out -
    // `apply` iterates rows, and a row is exactly what an orphan lacks - so it
    // would keep exporting until the next reboot, which is the orphan §5.8
    // forbids. Only names under this app's own WWN authority are touched.
    //
    // Node-wide by definition - an orphan has no target id to be in scope of -
    // so it runs for the restore and for an organisation's delete or import,
    // never for a one-row save. For an organisation its lines are the helper's
    // teardown of an object that may have been ANOTHER organisation's target
    // (backstore names, host NQNs), so they go to the node log and the job
    // gets a count.
    let sweep_orphans = match reach {
        Reach::Node => true,
        Reach::Org { target, .. } => target.is_none(),
    };
    if sweep_orphans {
        let tenant = matches!(reach, Reach::Org { .. });
        for (protocol, wwn) in executor.orphans(&targets) {
            let row = TargetRow {
                name: wwn.clone(),
                protocol,
                wwn: wwn.clone(),
                ..Default::default()
            };
            if tenant {
                let mut node_only = vec![format!("{wwn}: no row behind it any more, removing")];
                let outcome = executor.remove(db, &row, explicit, &mut node_only).await;
                for line in &node_only {
                    tracing::info!("tentanas targets: {line}");
                }
                report.orphan_wwns.push(wwn);
                match outcome {
                    Ok(()) => report.orphans_removed += 1,
                    // Not the tenant's failure: nothing proves the object was
                    // theirs. The node log keeps the error; the restore
                    // sweeps orphans again.
                    Err(e) => {
                        tracing::warn!("tentanas targets: {}: leftover not removed: {e}", row.wwn);
                        report.orphans_failed += 1;
                    }
                }
            } else {
                log.push(format!("{wwn}: no row behind it any more, removing"));
                if let Err(e) = executor.remove(db, &row, explicit, &mut log).await {
                    failed.push(TargetFailure::of(&row, &e));
                }
            }
        }
    }

    // Then the applies, each independent of the others: one target with an
    // undecryptable secret must not stop the rest of the node reaching its
    // desired state. The errors are collected and reported together.
    //
    // NOT through `rows_to_apply`, and the difference is deliberate rather
    // than an oversight of the kind the removal side just had. `rows_to_apply`
    // selects rows the node is NOT serving - the right question for a periodic
    // sweep, whose whole job is to notice what is missing. `apply` is the
    // mutation path: re-rendering a target that IS live is precisely what a
    // wizard save has to do, and is measured to be safe. One condition, two
    // legitimately different answers.
    for target in targets
        .iter()
        .filter(|t| in_reach(t) && verdict_of(t) == Disposition::Apply)
    {
        let outcome = executor.apply(db, cipher, target, explicit, &mut log).await;
        // Remembered either way - see `RetryMemory`. A plan that died
        // halfway leaves the target's configfs directory behind, so the
        // "is it in the kernel" gate would read it as finished and never come
        // back to it.
        note_apply_outcome(&target.target_id, outcome.is_ok());
        if let Err(e) = outcome {
            log.push(format!("{}: {e}", target.name));
            failed.push(TargetFailure::of(target, &e));
        }
    }
    report.log = log;
    report.failed = failed;
    Ok(report)
}

/// Every row of this node and its judgement (`evaluate_rows` with the
/// production facts), made on `spawn_blocking`: the judgement is sysfs (the
/// RDMA device list and its netdev map), `modules.dep`, `stat`s and SQLite,
/// none of which belongs on the async runtime (critic RDMA r3, MINOR 1).
async fn judge_off_runtime(db: &DbPool) -> Result<(Vec<TargetRow>, BTreeMap<String, Disposition>, Vec<String>)> {
    let db = db.clone();
    tokio::task::spawn_blocking(move || {
        let mut targets = store::list_targets(&db)?;
        let mut log = Vec::new();
        let disposition = evaluate_rows(
            &db,
            &mut targets,
            &kernel_can_serve,
            RetryMemory::global(),
            LostListeners::global(),
            &mut log,
        )?;
        Ok((targets, disposition, log))
    })
    .await
    .map_err(|e| anyhow!("the judgement did not finish: {e}"))?
}

/// Takes out of the kernel every row the node has judged `Remove` and whose
/// removal is due.
///
/// WHY this exists as its own entry point. A `Remove` verdict used to have no
/// executor outside a mutation of that same row and the one-shot restore, and
/// narrowing `apply` to one target made that worse: before, any edit of any
/// target on the node swept the whole list. So at 03:00 a zvol's device node
/// disappears, the tick judges the row `error` with "the target stays out of
/// the kernel" - and the sentence is false. The target is still in configfs,
/// `{tpg}/enable` still reads 1, and the initiator gets I/O errors from a disk
/// that is gone instead of a disk that cleanly went away. Plan §5.5 says a
/// target whose backing volume is gone has to leave the kernel, and §5.8
/// forbids orphans; the verdict existed, the executor did not.
///
/// It runs the removal loop and nothing else - it never applies, so it cannot
/// resurrect anything. `Disposition::Freeze` is skipped by `rows_to_remove`,
/// which selects `Remove` and only `Remove`: a drifted portal is a different
/// variant, and that is what keeps this from becoming the automatic teardown
/// the owner's drift decision rules out.
///
/// It DOES re-judge every row on the way in (`evaluate_rows` persists states
/// and raises or resolves alerts as it goes) - deliberately, because acting on
/// the tick's judgement without re-taking it under the lock would mean
/// removing a target a mutation resurrected a millisecond ago.
///
/// The orphan sweep is deliberately NOT here. An orphan has no row and no
/// verdict, its detection is a `read_dir` of two directories, and the full
/// reconciles - the restore's `apply`, and the delete's and the
/// import's `apply_for_org(None)` - are where it belongs. This is about rows
/// the node has already judged.
///
/// Errors are RETURNED, not logged and forgotten: a removal the kernel refuses
/// is a target still handing a client a raw disk, and the caller backs off and
/// raises an alert about it - per target, to the target's organisation
/// (`Sweep::failed`). `Err` is the sweep itself failing, which names no target.
pub async fn sweep_removals(db: &DbPool, explicit: Option<&ElevationToken>) -> Result<Sweep> {
    let _guard = apply_lock().lock().await;
    let (targets, disposition, _) = judge_off_runtime(db).await?;
    let mut out = Vec::new();
    // Every row: this is the node's own reconcile, the serving side, and its
    // log goes to the node log only.
    let failed = enact_removals(
        db,
        &targets,
        &disposition,
        &|_: &TargetRow| true,
        &Executor::Helper,
        explicit,
        &mut out,
    )
    .await;
    Ok(Sweep { log: out, failed })
}

/// What one periodic sweep did: its node-log lines and the targets it could
/// not bring to their verdict. The failures stay structured because they go
/// to DIFFERENT readers - each one to its own target's organisation - and a
/// joined sentence (what this used to return as its `Err`) can only go to
/// everybody or to nobody.
#[derive(Debug, Default)]
pub struct Sweep {
    pub log: Vec<String>,
    pub failed: Vec<TargetFailure>,
}

/// THE way a `Remove` verdict on a ROW reaches the kernel. Every executor of
/// that verdict goes through here, and there is nowhere else to go.
///
/// WHY it is one function and not a shared filter. Three times in this slice a
/// guard was attached to one of two executors of the same verdict and the
/// other one kept the old behaviour: round 5 gave `Remove` an executor on the
/// tick and left `Apply` without one; round 6 fixed that and left the 90 s
/// grace period living only in `sweep_removals`, so the removal loop inside
/// `apply` - then reached by the delete, the config import and the one-shot
/// restore, all node-wide - tore a live export out on the first missed `stat`. Each time
/// the trigger was fixed and the shape was not.
///
/// So the selection and the doing are the same function. A caller that wants to
/// act on the `Remove` VERDICT cannot get the rows without also getting
/// `rows_to_remove`'s three conditions - verdict, `in_kernel`, and
/// `removal_is_due`: `rows_to_remove` has exactly two callers, the gate in
/// `evaluate` and this function, and this function has exactly two,
/// `apply_report` (behind `apply` and `apply_for_org`) and `sweep_removals`.
///
/// `remove_one` itself has three OTHER callers, none of which is acting on a
/// verdict and none of which may be read as a way around this one:
///   * the orphan loop in `apply_report` - a configfs object with no row at all, so
///     there is no verdict to consult and a synthetic `TargetRow` is built
///     from the object's own name;
///   * `remove()` - the admin deleted the target; the row is already out of
///     the database when the kernel side runs;
///   * `remove_all()` - uninstall (§5.8), deliberately verdict-free and
///     deliberately including `Freeze`d rows: the point is to leave nothing of
///     this app in the kernel, and a frozen row is still an export.
///
/// `in_reach` narrows WHICH rows - one target for a save, one organisation's
/// rows for its delete or import, every row for the node's own reconcile - and
/// never WHETHER the conditions apply. `executor` is who asks the kernel and
/// who acts on it (`Executor`).
///
/// Returns the failures. A removal that did not happen is a target still
/// handing a client a raw disk, so it never ends as a log line alone.
async fn enact_removals(
    db: &DbPool,
    targets: &[TargetRow],
    disposition: &BTreeMap<String, Disposition>,
    in_reach: &(dyn Fn(&TargetRow) -> bool + Sync),
    executor: &Executor,
    explicit: Option<&ElevationToken>,
    log: &mut Vec<String>,
) -> Vec<TargetFailure> {
    let mut failed = Vec::new();
    let due: Vec<&TargetRow> = rows_to_remove(
        targets,
        disposition,
        &|t: &TargetRow| executor.in_kernel(t),
        &removal_is_due,
    )
    .into_iter()
    .filter(|t| in_reach(*t))
    .collect();
    for target in due {
        log.push(format!(
            "{}: judged '{}', taking it out of the kernel",
            target.name,
            if target.state_detail.is_empty() {
                target.state.as_str()
            } else {
                target.state_detail.as_str()
            }
        ));
        if let Err(e) = executor.remove(db, target, explicit, log).await {
            failed.push(TargetFailure::of(target, &e));
        }
    }
    failed
}

/// Puts into the kernel every row the node has judged `Apply` and is not
/// exporting - the other half of the reconcile, and the one that was missing.
///
/// Symmetric to `sweep_removals` in every way that matters: same lock, same
/// re-judgement under it, same unprivileged gate (`rows_to_apply`), errors
/// returned rather than swallowed. What it fixes is not a cosmetic asymmetry:
/// while only removal ran on the tick, a target taken out of the kernel by a
/// transient - a udev link that had not appeared, a pool briefly exported -
/// never came back, and the row said `active` the whole time.
///
/// It applies rows the node ALREADY judged appliable, so it cannot smuggle
/// anything past a verdict: a frozen target is `Freeze`, not `Apply`, and is
/// never selected here either.
pub async fn sweep_applies(
    db: &DbPool,
    cipher: &SettingsCipher,
    explicit: Option<&ElevationToken>,
) -> Result<Sweep> {
    let _guard = apply_lock().lock().await;
    let (targets, disposition, _) = judge_off_runtime(db).await?;
    let mut out = Vec::new();
    let mut failed: Vec<TargetFailure> = Vec::new();
    for target in rows_to_apply(
        &targets,
        &disposition,
        &object_in_kernel,
        &apply_retry_pending,
    ) {
        out.push(format!(
            "{}: judged active but not in this node's kernel, applying it",
            target.name
        ));
        let change = LostListeners::global().changing(&target.target_id);
        let outcome = apply_one(db, cipher, target, explicit, &mut out).await;
        drop(change);
        note_apply_outcome(&target.target_id, outcome.is_ok());
        if let Err(e) = outcome {
            out.push(format!("{}: {e}", target.name));
            failed.push(TargetFailure::of(target, &e));
        }
    }
    Ok(Sweep { log: out, failed })
}

/// The block objects in the kernel that carry this app's WWN authority but no
/// longer have a row: `(protocol, wwn)`.
///
/// The authority prefix is what makes this safe - a target somebody made by
/// hand, or another tool's, never matches it and is never touched.
pub fn orphans(rows: &[TargetRow]) -> Vec<(String, String)> {
    let (iscsi, nvmet) = orphan_dirs();
    orphans_in(&iscsi, &nvmet, rows)
}

/// The two configfs directories `orphans` walks: LIO's target list and
/// nvmet's subsystem list.
///
/// Named, rather than composed inline, because that composition was the one
/// part of the orphan walk no test could reach - a typo in either string is
/// invisible on a developer machine with no configfs, and the walk would then
/// silently find nothing forever.
fn orphan_dirs() -> (String, String) {
    (
        format!("{}/iscsi", block::TARGET_CONFIGFS),
        format!("{}/subsystems", block::NVMET_CONFIGFS),
    )
}

/// The same, with the two directories injected - the way `installed` and
/// `in_kernel` are injected, and for the same reason: the property that makes
/// this safe is the AUTHORITY PREFIX check, and a test that cannot point the
/// walk at a directory it built has to restate that check instead of running
/// it. One did, for four rounds, and would have passed with the check deleted.
fn orphans_in(iscsi_dir: &str, nvmet_dir: &str, rows: &[TargetRow]) -> Vec<(String, String)> {
    let known: std::collections::BTreeSet<&str> = rows.iter().map(|t| t.wwn.as_str()).collect();
    let mut out = Vec::new();
    for (protocol, dir, prefix) in [
        (
            "iscsi",
            iscsi_dir.to_string(),
            format!("iqn.{WWN_AUTHORITY}:"),
        ),
        (
            "nvmet",
            nvmet_dir.to_string(),
            format!("nqn.{WWN_AUTHORITY}:"),
        ),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&prefix) && !known.contains(name.as_str()))
            .collect();
        names.sort();
        out.extend(names.into_iter().map(|n| (protocol.to_string(), n)));
    }
    out
}

async fn apply_one(
    db: &DbPool,
    cipher: &SettingsCipher,
    target: &TargetRow,
    explicit: Option<&ElevationToken>,
    log: &mut Vec<String>,
) -> Result<()> {
    // Nothing else on this node loads the kernel target modules: §3.4 forbids
    // enabling `target.service`/`nvmet.service`, which is what normally would.
    // Without this a fresh node has no `/sys/kernel/config/target` at all and
    // no target could ever be created or restored after a reboot.
    run(
        db,
        &HelperCommand::BlockModulesLoad {
            protocol: target.protocol.clone(),
        },
        None,
        explicit,
        log,
    )
    .await?;
    let secrets = secrets(cipher, target)?;
    let (command, document) = if target.protocol == "nvmet" {
        let spec = nvmet_spec(target, &secrets);
        block::validate_nvmet(&spec).map_err(|e| anyhow!("{}: {e}", target.name))?;
        (
            HelperCommand::NvmetSubsystemApply {},
            serde_json::to_vec(&spec)?,
        )
    } else {
        let spec = iscsi_spec(target, &secrets);
        block::validate_iscsi(&spec).map_err(|e| anyhow!("{}: {e}", target.name))?;
        (
            HelperCommand::IscsiTargetApply {},
            serde_json::to_vec(&spec)?,
        )
    };
    // The document holds the plaintext secrets, so it goes on stdin and is
    // dropped here. It is never logged: what the job log gets is the helper's
    // own rendering, which redacts.
    let document = Zeroizing::new(document);
    let from = log.len();
    let outcome = run(db, &command, Some(&document), explicit, log).await;
    note_unresettable(db, target, outcome.as_ref().err().map(|e| e.to_string()).as_deref(), &log[from..]);
    // A deliberate open is spent by the apply that carried it out (NIT-6).
    if outcome.is_ok() && target.open_confirmed && !target.allowlisted() {
        if let Err(e) = store::consume_open_confirmation(db, &target.target_id) {
            tracing::warn!("tentanas targets: {}: the open confirmation was not cleared: {e}", target.name);
        }
    }
    outcome
}

/// Takes one target out of the kernel, and REPORTS whether it went.
///
/// The Result is the point. A swallowed failure here means "Stop target" ends
/// green, the chip reads "stopped", the toast says so - and the kernel is
/// still handing that client a raw disk. That is the same class of lie
/// `unapplied_reason` was written for, on the other side of the reconcile, so
/// the error travels to whoever can act on it.
async fn remove_one(
    db: &DbPool,
    target: &TargetRow,
    explicit: Option<&ElevationToken>,
    log: &mut Vec<String>,
) -> Result<()> {
    // Keyed on the KERNEL, not on the row: a node whose configfs never had the
    // target answers "not present" and the reconcile stays quiet. Nothing to
    // remove is success, not silence about a failure.
    if !configfs_present(&target.protocol) {
        return Ok(());
    }
    let command = if target.protocol == "nvmet" {
        HelperCommand::NvmetSubsystemRemove {
            nqn: target.wwn.clone(),
        }
    } else {
        HelperCommand::IscsiTargetRemove {
            iqn: target.wwn.clone(),
        }
    };
    if let Err(e) = run(db, &command, None, explicit, log).await {
        log.push(format!("{}: not removed from the kernel: {e}", target.name));
        return Err(e);
    }
    Ok(())
}

/// Takes ONE target out of the kernel - the delete path, which runs after the
/// row is already gone from the database.
/// Takes ONE target out of the kernel for the delete path, and says whether it
/// went.
///
/// The bool is the whole point. It used to answer only a log, and the caller
/// had already dropped the database row - so a teardown the kernel refused
/// produced a LIVE EXPORT the app no longer knew about: the client keeps its
/// disk, the UI has nothing to press, and the only trace is a line in a job
/// log nobody reads after a green job. That is §5.8's orphan, made by the
/// error path rather than by forgetting to clean up.
pub async fn remove(
    db: &DbPool,
    protocol: &str,
    wwn: &str,
    explicit: Option<&ElevationToken>,
) -> (Vec<String>, bool) {
    // The same lock `apply` takes, for the same node-wide reason: an nvmet
    // PORT is shared, `remove_nvmet` reaps one the last subsystem just left,
    // and a concurrent apply may have already chosen that index for a port it
    // is about to create.
    let _guard = apply_lock().lock().await;
    let row = TargetRow {
        name: wwn.to_string(),
        protocol: protocol.to_string(),
        wwn: wwn.to_string(),
        ..Default::default()
    };
    let mut log = Vec::new();
    let outcome = remove_one(db, &row, explicit, &mut log).await;
    (log, outcome.is_ok())
}

/// Every target this app created, out of the kernel (§5.8 step 2).
///
/// Uninstalling must not leave a live target handing a client a raw disk, so
/// this runs on the rows rather than on the files: there is no file to key on,
/// the state lives in the kernel.
pub async fn remove_all(db: &DbPool, explicit: Option<&ElevationToken>) -> Vec<String> {
    let _guard = apply_lock().lock().await;
    let mut log = Vec::new();
    let Ok(targets) = store::list_targets(db) else {
        return log;
    };
    for target in &targets {
        // Every one attempted: the teardown must not stop at the first target
        // the kernel refuses, or the ones after it keep serving. Each failure
        // is already a line in the log this returns.
        let _ = remove_one(db, target, explicit, &mut log).await;
    }
    log
}

async fn run(
    db: &DbPool,
    command: &HelperCommand,
    payload: Option<&[u8]>,
    explicit: Option<&ElevationToken>,
    log: &mut Vec<String>,
) -> Result<()> {
    if let Ok(plan) = command.plan() {
        log.push(format!("$ {}", plan.display()));
    }
    let (out, channel) = match payload {
        Some(bytes) => {
            super::broker::run_privileged_with_key(db, command, bytes, explicit, APPLY_TIMEOUT)
                .await?
        }
        None => super::broker::run_privileged(db, command, explicit, APPLY_TIMEOUT).await?,
    };
    log.push(format!("channel: {}", channel.as_str()));
    for text in [&out.stdout, &out.stderr] {
        for l in text.lines().filter(|l| !l.trim().is_empty()) {
            log.push(l.trim_end().to_string());
        }
    }
    if !out.success() {
        return Err(anyhow!(
            "{}",
            super::jobs::helper_error_line(&out.stderr, "the privileged step failed")
        ));
    }
    Ok(())
}

// =============================================================================
// restore at startup - the whole reason there is no `targetcli saveconfig`
// =============================================================================

/// How often the restore loop looks at the privilege channel AND recomputes
/// every target's state. A target is not urgent to the second; a portal whose
/// address moved is not urgent to the second either, but it must not wait for
/// the next time an admin happens to save something.
const RESTORE_TICK: Duration = Duration::from_secs(20);

/// How long the restore waits after a failed attempt, and the ceiling it backs
/// off to.
///
/// WHY there is a backoff at all: `apply` returns `Err` when ANY target failed,
/// and the loop only marks itself restored on `Ok` - so one permanently broken
/// row (a secret encrypted with a key that is gone, a zvol that will never come
/// back) turned the loop into an unbounded stream of privileged calls. Every
/// tick meant a `modprobe` pair per target through the privilege channel plus a
/// full apply for every healthy target: on a ten-target node roughly thirty
/// `run_privileged` invocations every twenty seconds, which is ~130 000
/// `authpriv` lines a day and the same number added to the invocation counter
/// n16 shows the admin as a measure of how much this app uses root. The retry
/// is worth making, but not at that rate: nothing about a broken row changes
/// between two ticks.
const RESTORE_RETRY_MIN: Duration = Duration::from_secs(20);
const RESTORE_RETRY_MAX: Duration = Duration::from_secs(300);

/// The alert the periodic reconcile raises when it cannot make the kernel
/// match the node's own decision.
///
/// One row for the node: the failures that produce it are almost always the
/// same cause (the channel, the helper, a kernel that refuses), and the node's
/// admin needs to hear "this node is not doing what it decided" once, not
/// fifteen times.
///
/// It is NODE-WIDE (`subject_kind = 'node'` has no owner), so every tenant
/// lists it and it is forwarded fleet-wide: its detail is a COUNT and never a
/// name (`node_sweep_detail`). It used to carry `"{name}: {error}"` for every
/// failing target of every organisation. The names now live in one owned
/// 'target' alert per failing target (`report_target_failures`).
const SWEEP_ALERT_KEY: &str = "targets:reconcile";

/// The title of that alert. One constant, because the startup rewrite below
/// refreshes the row through `raise_coded_alert`, which writes the title too.
const SWEEP_ALERT_TITLE: &str = "Block targets: this node cannot reach the state it decided on";

/// The detail an OPEN sweep alert gets when the process starts, before this
/// run of the reconcile has counted anything. Names nothing.
const SWEEP_ALERT_RESTARTED: &str = "block targets on this node were not in the state it decided on \
     before it restarted; the next reconcile replaces this with the current count";

/// Rewrites the detail of a node sweep alert that is still open from before
/// this process started.
///
/// WHY (wave-3 critic MINOR 3): a build before the per-target alerts wrote
/// `"{name}: {error}"` for every failing target of every organisation into
/// this node-wide row, which every tenant lists. The new build only rewrites
/// the row on a failing tick past the threshold or closes it on a settled
/// one - and a mode-B node nobody has armed does neither, so the old names
/// would stay readable indefinitely. Rewriting it once at startup (not
/// closing it: the condition may well still be true, and its `raised_at`
/// should keep saying since when) removes them. It is also honest for a row
/// this build wrote: the retry clocks live in memory, so after a restart the
/// count in it no longer describes anything this process has seen.
///
/// Only an OPEN row: `raise_coded_alert` inserts when none is open, and inventing an
/// alert at startup would be a false one.
fn rewrite_stale_sweep_alert(db: &DbPool) {
    match store::open_alert_keys_like(db, SWEEP_ALERT_KEY) {
        Ok(keys) if keys.iter().any(|k| k == SWEEP_ALERT_KEY) => {
            if let Err(e) = store::raise_coded_alert(
                db,
                SWEEP_ALERT_KEY,
                "warning",
                "node",
                "targets",
                &store::AlertText::new("targets_sweep_stale", SWEEP_ALERT_TITLE, SWEEP_ALERT_RESTARTED),
            ) {
                tracing::warn!("tentanas targets: the node sweep alert was not rewritten: {e}");
            }
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("tentanas targets: the node sweep alert was not read: {e}"),
    }
}

/// Which periodic sweep a target failed in. Two keys per target, not one,
/// because the two sweeps run on separate clocks: a tick on which only the
/// removal sweep is due must not close an alert only the apply sweep can
/// judge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SweepKind {
    Apply,
    Remove,
}

impl SweepKind {
    fn suffix(self) -> &'static str {
        match self {
            SweepKind::Apply => "reconcile-apply",
            SweepKind::Remove => "reconcile-remove",
        }
    }
}

/// The dedupe key of one target's reconcile alert for one sweep. The target
/// ID, not its name: a rename must not open a second alert.
fn reconcile_alert_key(kind: SweepKind, target_id: &str) -> String {
    format!("target:{target_id}:{}", kind.suffix())
}

/// The target ID inside a `reconcile_alert_key`, when `key` is one of `kind`.
fn reconcile_alert_target(kind: SweepKind, key: &str) -> Option<&str> {
    key.strip_prefix("target:")?
        .strip_suffix(kind.suffix())?
        .strip_suffix(':')
}

/// The detail of the node-wide sweep alert: how many targets, never which.
///
/// `alerted` is how many of the `failing_targets` really got an alert their
/// organisation can read on this tick (`report_target_failures`). The
/// sentence used to say "each one's organisation has an alert naming it"
/// whatever that number was - and it was not always true: the node alert
/// goes up when EITHER sweep's clock reaches the threshold, while a sweep
/// raises its per-target alerts only on its OWN clock, and a target with no
/// owner, or an owners read that failed, gets no readable alert at all. The
/// claim is made only when it holds; the node log names every one of them
/// (the `tracing::warn` beside each sweep), which is always true.
fn node_sweep_detail(failing_targets: usize, alerted: usize, sweep_failed: bool) -> String {
    let mut parts = Vec::new();
    if failing_targets > 0 {
        let who = if alerted >= failing_targets {
            "each one's organisation has an alert naming it".to_string()
        } else if alerted > 0 {
            let verb = if alerted == 1 { "has" } else { "have" };
            format!(
                "{alerted} of them {verb} an alert naming it for its organisation; the node log names them all"
            )
        } else {
            "the node log names them".to_string()
        };
        parts.push(format!(
            "{failing_targets} block target(s) on this node are not in the state it decided on; {who}"
        ));
    }
    if sweep_failed {
        parts.push("the reconcile itself could not run; the node log has the error".to_string());
    }
    parts.join("; ")
}

/// Raises and resolves the per-target alerts of ONE sweep run.
///
/// Owned: `subject_kind = 'target'` with the target's name as the subject is
/// what `alert_owner_sql` stamps with the target's organisation, so the name
/// reaches its owner and nobody else. The error text is cut to what that
/// owner may read (`failure_detail`) - a helper refusing because of ANOTHER
/// subsystem must not name it.
///
/// `raise` is the clock's verdict (enough consecutive failures): below it the
/// failing targets are neither raised nor closed. Every OTHER open alert of
/// this sweep is closed - its target no longer fails, or no longer exists
/// (a row deleted by an import has no `forget_alerts` call to close it).
/// `failed` empty with `raise` false is "nothing pending": close them all.
///
/// Errors are logged, never returned: a missed alert write must not stop the
/// reconcile, and the next tick writes it again.
///
/// Returns how many failing targets now have an open alert their own
/// organisation can read - written without error, for a target with a known
/// owner (`alert_owner_sql` stamps '' otherwise, which no tenant lists). The
/// node alert's sentence is built from that number (`node_sweep_detail`).
fn report_target_failures(db: &DbPool, kind: SweepKind, failed: &[TargetFailure], raise: bool) -> usize {
    let failing: std::collections::BTreeSet<&str> = failed
        .iter()
        .map(|f| f.target_id.as_str())
        .filter(|id| !id.is_empty())
        .collect();
    match store::open_alert_keys_like(db, &format!("target:%:{}", kind.suffix())) {
        Ok(keys) => {
            for key in keys {
                let Some(id) = reconcile_alert_target(kind, &key) else {
                    continue;
                };
                if !failing.contains(id) {
                    if let Err(e) = store::resolve_alert(db, &key) {
                        tracing::warn!("tentanas targets: alert {key} not closed: {e}");
                    }
                }
            }
        }
        Err(e) => tracing::warn!("tentanas targets: reconcile alerts not read: {e}"),
    }
    if !raise || failing.is_empty() {
        return 0;
    }
    let owners = match store::target_owners(db) {
        Ok(owners) => owners,
        Err(e) => {
            tracing::warn!("tentanas targets: reconcile alerts not raised: {e}");
            return 0;
        }
    };
    let mut alerted = 0usize;
    let mut markers_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for failure in failed.iter().filter(|f| !f.target_id.is_empty()) {
        let owner = owners.get(&failure.target_id).cloned().unwrap_or_default();
        if !markers_of.contains_key(&owner) {
            match foreign_target_markers(db, &owner) {
                Ok(markers) => {
                    markers_of.insert(owner.clone(), markers);
                }
                Err(e) => {
                    tracing::warn!("tentanas targets: reconcile alert not raised: {e}");
                    continue;
                }
            }
        }
        let visible = failure_error_visible(&failure.error, &markers_of[&owner]);
        let detail = failure_detail(&failure.error, &markers_of[&owner]);
        // Each code spelled out at its own `AlertText::new`: the test that
        // holds every raised code to the `NasAlert::code` doc reads them there.
        let text = match kind {
            SweepKind::Apply => store::AlertText::new(
                "target_not_applied",
                format!("Target {}: not applied to the kernel", failure.name),
                detail,
            ),
            SweepKind::Remove => store::AlertText::new(
                "target_still_in_kernel",
                format!("Target {}: still in the kernel although this node decided to stop it", failure.name),
                detail,
            ),
        };
        let mut text = text.param("target", &failure.name);
        if visible {
            text = text.param("error", &failure.error);
        }
        let key = reconcile_alert_key(kind, &failure.target_id);
        match store::raise_coded_alert(db, &key, "warning", "target", &failure.name, &text) {
            Ok(_) if !owner.is_empty() => alerted += 1,
            Ok(_) => {}
            Err(e) => tracing::warn!("tentanas targets: alert {key} not raised: {e}"),
        }
    }
    alerted
}

/// How many consecutive failures before that alert goes up. One failure is a
/// transient - the channel blinked, a job held the lock - and this is a
/// twenty-second tick.
const SWEEP_ALERT_AFTER: u32 = 3;

/// One reconcile's retry clock: when it may run again, how long it waits after
/// the next failure, and how many failures it has had IN A ROW.
///
/// A tiny struct rather than three loose variables because there are two of
/// these now (removals and applies keep their own), and because the counter
/// has one rule that three loose variables kept getting wrong: it means
/// CONSECUTIVE failures. A failure on Monday and two on Friday are not "three
/// in a row", and an alert that says they are is an alert an admin learns to
/// ignore. `succeeded()` is the only thing that resets it, and every attempt
/// ends in exactly one of the two.
struct RetryClock {
    at: Option<std::time::Instant>,
    wait: Duration,
    failures: u32,
}

impl RetryClock {
    fn new() -> Self {
        Self {
            at: None,
            wait: RESTORE_RETRY_MIN,
            failures: 0,
        }
    }

    fn due(&self, now: std::time::Instant) -> bool {
        self.at.is_none_or(|at| now >= at)
    }

    fn succeeded(&mut self) {
        *self = Self::new();
    }

    fn failed(&mut self, now: std::time::Instant) {
        self.at = Some(now + self.wait);
        self.wait = (self.wait * 2).min(RESTORE_RETRY_MAX);
        self.failures += 1;
    }

    /// Nothing is outstanding: no failure is waiting to be retried.
    fn settled(&self) -> bool {
        self.failures == 0
    }
}

fn stopped() -> &'static std::sync::atomic::AtomicBool {
    static FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    &FLAG
}

/// Stops the restore loop for good - the uninstall teardown, before it starts
/// taking targets out of a kernel this loop would put them back into.
pub fn stop() {
    stopped().store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Recreates every target from `tentanas.db` when the instance starts, and
/// keeps recomputing every target's state for as long as the instance runs.
///
/// The two halves are deliberately separate. Applying needs the privilege
/// channel and happens once (plus on every mutation); JUDGING needs nothing at
/// all and happens on every tick, because a portal's address can move at any
/// hour and the drift policy is a report, not a repair - see `evaluate_rows`.
///
/// configfs is EMPTY after a reboot: no target serves anything until this
/// runs. That is the deal §3.4 makes - TentaNas is the only thing that
/// restores a target, with no `targetcli saveconfig` and no `target.service`
/// as a second source of truth, so there is nothing to drift against.
///
/// It waits for the privilege channel rather than failing once. Mode A has the
/// helper immediately; mode B can restore nothing until an admin arms a
/// session, and then the targets come back on the next tick - which is exactly
/// what the mode B screen promises. A channel that goes away and comes back
/// (a mode B session expiring) arms the restore again, because a reboot in
/// between is indistinguishable from here.
pub fn start_restore(main_db: DbPool, db: DbPool) {
    static STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        tracing::warn!("tentanas: no tokio runtime, block targets not restored");
        return;
    };
    handle.spawn(async move {
        // The same key file every other secret of the platform is read with;
        // a background loop has no request to borrow a cipher from.
        let cipher = match crate::crypto::load_or_create_master_key() {
            Ok(key) => SettingsCipher::new(&key),
            Err(e) => {
                tracing::error!("tentanas: block targets not restored, no master key: {e}");
                return;
            }
        };
        rewrite_stale_sweep_alert(&db);
        let mut restored = false;
        // When the next restore ATTEMPT may run, and how long the wait after
        // the next failure is. Both reset the moment an attempt succeeds or
        // the channel goes away, so a node that is merely waiting for an admin
        // to arm mode B is not penalised for it.
        let mut retry_at: Option<std::time::Instant> = None;
        let mut retry_after = RESTORE_RETRY_MIN;
        // One clock per reconcile half, and both apart from the restore's: a
        // node whose one-shot restore is waiting for a slow pool still
        // reconciles the rows that ARE ready, a reconcile that keeps failing
        // cannot hide behind the restore's clock, and a removal the kernel
        // keeps refusing cannot make a healthy apply wait five minutes.
        let mut remove_retry = RetryClock::new();
        let mut apply_retry = RetryClock::new();
        loop {
            if stopped().load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            if super::instance_should_run(&main_db, &db) {
                // EVERY tick, whether or not the channel is armed and whether
                // or not the restore already ran: this is the periodic
                // judgement the owner's portal-drift decision needs. A DHCP
                // lease renewal moves an address at 03:00 and nobody is
                // editing a target that night - without this the row stays
                // green and no alert is ever raised. It costs an interface
                // enumeration and a handful of `stat` calls, needs no
                // privilege, and deliberately does NOT touch the kernel:
                // applying is still the business of a mutation and of the
                // one-shot restore below.
                let mut pending = Evaluation {
                    log: Vec::new(),
                    removals_pending: false,
                    applies_pending: false,
                };
                // Lost RDMA listeners (critic RDMA r1, MAJOR 2): one pass over
                // the kernel's CM table, and only when an enabled target in
                // the kernel has an RDMA portal. Netlink dumps with a receive
                // timeout, so off the async runtime; the judgement below
                // reads what it found.
                let reading = db.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || refresh_lost_listeners(&reading)).await {
                    tracing::warn!("tentanas: RDMA listeners not read: {e}");
                }
                // Off the async runtime too (critic RDMA r3, MINOR 1): the
                // judgement is sysfs (the RDMA device list and its netdev
                // map), `modules.dep`, `stat`s and SQLite - all blocking.
                let judging = db.clone();
                match tokio::task::spawn_blocking(move || evaluate(&judging)).await {
                    Ok(Ok(seen)) => {
                        for line in &seen.log {
                            tracing::info!("tentanas targets: {line}");
                        }
                        pending = seen;
                    }
                    Ok(Err(e)) => tracing::warn!("tentanas: target state not evaluated: {e}"),
                    Err(e) => tracing::warn!("tentanas: target state not evaluated: {e}"),
                }
                // The session sampler (MAJOR 27): iSCSI on every tick, from
                // the same unprivileged configfs reads the sessions card
                // makes. The kernel keeps no login date, so this is where
                // "Ostatnie połączenie" and the session duration come from.
                sample_iscsi_sessions(&db);
                // A judgement is worth nothing until something carries it out,
                // and BOTH halves need carrying. `Remove` without an executor
                // meant a row saying "the target stays out of the kernel" over
                // a target that was very much in it; `Apply` without one meant
                // a row saying "active" over an empty kernel, forever, after a
                // single missed `stat`. Both gates are unprivileged `stat`s
                // per row, and neither can select a frozen target: `Freeze` is
                // a third variant and appears in neither list.
                //
                // The tick reaching this point has ALREADY made a privileged
                // call: `channel_available` runs `sudo -n -- tentanas-helper
                // --version` on every tick whatever these gates say. What the
                // gates save is the catalog invocation, not the sudo.
                let armed = super::broker::channel_available(&db).await;
                // THE `elevation` ALERT, which had a label in five locales, a
                // row in n02 and no producer anywhere.
                //
                // It is the fleet-visible half of the owner's decision of
                // 2026-09-04 (§3.4): a node without a provisioned channel does
                // not count as ready to serve, and its absence is a FAULT
                // rather than a neutral state. configfs is empty after every
                // reboot and §3.4 forbids `target.service`, so on such a node
                // the exports do not come back until a human arms the channel
                // - for SMB that is an inconvenience, for a raw disk handed to
                // a hypervisor it is a datastore with no disk.
                //
                // Raised only when there is something to serve: a node with no
                // block targets is not faulty for having no channel. Resolved
                // the moment the channel answers, so it cannot outlive what it
                // reports.
                // The decision is `channel_alert`, so it can be tested
                // without a tick, a database or a privileged channel - the
                // three things that kept the previous version untested.
                match channel_alert(armed, &pending) {
                    Some((severity, subject, summary, detail)) => {
                        let _ = store::raise_coded_alert(
                            &db,
                            ELEVATION_ALERT_KEY,
                            severity,
                            "elevation",
                            subject,
                            &store::AlertText::new("elevation_unarmed", summary, detail),
                        );
                    }
                    None => {
                        let _ = store::resolve_alert(&db, ELEVATION_ALERT_KEY);
                    }
                }
                if armed {
                    // Wave 10: sharing stopped with the disable (n18d) comes
                    // back here once TentaNas is enabled again and a channel
                    // answers - a mode-B node the moment an admin arms it.
                    // A cheap read when nothing is stopped.
                    if let Some(job) = super::sharing::resume_if_due(&main_db, &db).await {
                        tracing::info!("tentanas: sharing resumes on this node (job {})", job.job_id);
                    }
                    // Two clocks, not one. A removal the kernel keeps
                    // refusing must not stretch the tick for a HEALTHY apply:
                    // a new target whose udev link has not appeared yet would
                    // otherwise wait five minutes because of somebody else's
                    // broken row.
                    //
                    // NOTHING PENDING IS SUCCESS. The commonest way a failing
                    // reconcile stops failing is the admin deleting the row it
                    // kept failing on - and then there is nothing to sweep, so
                    // a clock that only resets on a successful sweep would
                    // stay armed and its alert would stay open forever. It
                    // also keeps the failure count meaning CONSECUTIVE
                    // failures: two on Monday and one on Friday are not three
                    // in a row, and an alert that says they are is one an
                    // admin learns to ignore.
                    let now = std::time::Instant::now();
                    // Node-level failures only (the sweep itself could not
                    // run): they name no target. A TARGET's failure goes to
                    // its own organisation as a 'target' alert
                    // (`report_target_failures`) and is only COUNTED here.
                    let mut node_trouble: Vec<String> = Vec::new();
                    let mut failing_targets = 0usize;
                    // How many of those have an alert their organisation can
                    // read - what the node alert's sentence may claim.
                    let mut alerted = 0usize;
                    if !pending.removals_pending {
                        remove_retry.succeeded();
                        report_target_failures(&db, SweepKind::Remove, &[], false);
                    } else if remove_retry.due(now) {
                        match sweep_removals(&db, None).await {
                            Ok(sweep) => {
                                for line in &sweep.log {
                                    tracing::info!("tentanas targets: {line}");
                                }
                                if sweep.failed.is_empty() {
                                    remove_retry.succeeded();
                                } else {
                                    remove_retry.failed(now);
                                    tracing::warn!(
                                        "tentanas: not taken out of the kernel: {}",
                                        joined(&sweep.failed)
                                    );
                                }
                                failing_targets += sweep.failed.len();
                                alerted += report_target_failures(
                                    &db,
                                    SweepKind::Remove,
                                    &sweep.failed,
                                    remove_retry.failures >= SWEEP_ALERT_AFTER,
                                );
                            }
                            Err(e) => {
                                remove_retry.failed(now);
                                node_trouble.push(format!("the removal sweep could not run: {e}"));
                            }
                        }
                    }
                    if !pending.applies_pending {
                        apply_retry.succeeded();
                        report_target_failures(&db, SweepKind::Apply, &[], false);
                    } else if apply_retry.due(now) {
                        match sweep_applies(&db, &cipher, None).await {
                            Ok(sweep) => {
                                for line in &sweep.log {
                                    tracing::info!("tentanas targets: {line}");
                                }
                                if sweep.failed.is_empty() {
                                    apply_retry.succeeded();
                                } else {
                                    apply_retry.failed(now);
                                    tracing::warn!(
                                        "tentanas: not applied to the kernel: {}",
                                        joined(&sweep.failed)
                                    );
                                }
                                failing_targets += sweep.failed.len();
                                alerted += report_target_failures(
                                    &db,
                                    SweepKind::Apply,
                                    &sweep.failed,
                                    apply_retry.failures >= SWEEP_ALERT_AFTER,
                                );
                            }
                            Err(e) => {
                                apply_retry.failed(now);
                                node_trouble.push(format!("the apply sweep could not run: {e}"));
                            }
                        }
                    }
                    if remove_retry.settled() && apply_retry.settled() {
                        // The node is doing what it decided. Closed on every
                        // such tick, whether or not this one had anything to
                        // sweep.
                        if let Err(e) = store::resolve_alert(&db, SWEEP_ALERT_KEY) {
                            tracing::warn!("tentanas targets: alert not closed: {e}");
                        }
                    } else if failing_targets > 0 || !node_trouble.is_empty() {
                        // The same backoff the restore has, for the same
                        // reason round 3 measured: a reconcile the kernel
                        // keeps refusing must not turn the tick into an
                        // unbounded stream of privileged calls, each one
                        // counted in the "how often did this app need root"
                        // number n16 shows as a trust measure.
                        for line in &node_trouble {
                            tracing::warn!(
                                "tentanas: reconcile failed: {line} (retrying in {}s)",
                                remove_retry.wait.max(apply_retry.wait).as_secs()
                            );
                        }
                        // And after enough CONSECUTIVE failures, an ALERT. A
                        // target the kernel will not let go of is exactly what
                        // an admin has to hear about - it is still serving a
                        // client a raw disk the node decided to stop serving.
                        // A `tracing::warn` in a log nobody opens is not
                        // hearing it.
                        //
                        // This one is NODE-WIDE (every tenant lists it, and it
                        // is forwarded), so it says HOW MANY and never WHICH:
                        // the names are in each target's own alert, raised
                        // above for its organisation.
                        if remove_retry.failures >= SWEEP_ALERT_AFTER
                            || apply_retry.failures >= SWEEP_ALERT_AFTER
                        {
                            if let Err(e) = store::raise_coded_alert(
                                &db,
                                SWEEP_ALERT_KEY,
                                "warning",
                                "node",
                                "targets",
                                &store::AlertText::new(
                                    "targets_sweep_failing",
                                    SWEEP_ALERT_TITLE,
                                    node_sweep_detail(failing_targets, alerted, !node_trouble.is_empty()),
                                )
                                .param("count", failing_targets)
                                .param("alerted", alerted)
                                .param("sweep_failed", !node_trouble.is_empty()),
                            ) {
                                tracing::warn!("tentanas targets: alert not raised: {e}");
                            }
                        }
                    }
                    let due = retry_at.is_none_or(|at| std::time::Instant::now() >= at);
                    if !restored && due {
                        // Node-wide: this IS the restore, and after a reboot
                        // every row has to reach the kernel. It is also the
                        // one place the orphan sweep can run.
                        match apply(&db, &cipher, None).await {
                            Ok(log) => {
                                restored = true;
                                retry_at = None;
                                retry_after = RESTORE_RETRY_MIN;
                                for line in log {
                                    tracing::info!("tentanas targets: {line}");
                                }
                            }
                            Err(e) => {
                                // Backing off, and SAYING so: an admin reading
                                // the log has to be able to tell "retrying in
                                // five minutes" from "gave up". The rows that
                                // did apply stay applied - `apply` collects
                                // its errors rather than stopping at the first.
                                tracing::warn!(
                                    "tentanas: targets not restored: {e} (retrying in {}s)",
                                    retry_after.as_secs()
                                );
                                retry_at = Some(std::time::Instant::now() + retry_after);
                                retry_after = (retry_after * 2).min(RESTORE_RETRY_MAX);
                            }
                        }
                    }
                } else {
                    // A channel that went away and came back is
                    // indistinguishable from a reboot, so the restore is armed
                    // again - and so is its first retry, at full speed.
                    restored = false;
                    retry_at = None;
                    retry_after = RESTORE_RETRY_MIN;
                    remove_retry.succeeded();
                    apply_retry.succeeded();
                }
            }
            tokio::time::sleep(RESTORE_TICK).await;
        }
    });
}

// =============================================================================
// sessions
// =============================================================================

/// How long a session read may take. It is a directory walk behind a `sudo`,
/// on the path of a POLLED list - far shorter than an apply, and a node whose
/// channel is wedged must not hold the Sharing tab open waiting for it.
const SESSIONS_TIMEOUT: Duration = Duration::from_secs(15);

/// How long one NVMe-oF session read is reused.
///
/// WHY there is a cache at all: `targets_list` sits behind PERM_READ and the
/// Sharing tab POLLS it, so without this a user with nothing but the read
/// permission would drive one privileged invocation per poll - each one
/// counted in the node's "how often was the privilege channel used" audit that
/// n16 shows as a trust measure, and each one a line in `authpriv`. A read
/// that costs a sudo does not belong on a polling path at full rate. The
/// window is short enough that the delete dialog's blast radius is still a
/// recent measurement rather than a stale one.
const SESSIONS_CACHE: Duration = Duration::from_secs(10);

fn sessions_cache() -> &'static std::sync::Mutex<Option<(std::time::Instant, block::NvmetSessions)>>
{
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<Option<(std::time::Instant, block::NvmetSessions)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// The NVMe-oF controllers attached to this node, through the privilege
/// channel.
///
/// OWNER DECISION (2026-09-04): read them where the kernel publishes them and
/// say "this node cannot know" where it does not - never print a zero nobody
/// measured. nvmet keeps its live associations in debugfs
/// (`CONFIG_NVME_TARGET_DEBUGFS`, kernel 6.11+, mountpoint `0700 root:root`)
/// and not in configfs, which is why this needs the channel at all while
/// LIO's `dynamic_sessions` is an ordinary read.
///
/// Never an `Err`: a node without the channel, without debugfs, or without the
/// kernel option all mean the same thing to the caller - unknown - and each
/// one carries its own sentence for the UI.
pub async fn nvmet_sessions(db: &DbPool) -> block::NvmetSessions {
    nvmet_sessions_within(db, SESSIONS_CACHE).await
}

/// How old a session reading the FLEET poll accepts (`TargetsListRequest
/// { summary }`). The fleet asks every node every 10 s for as long as anyone
/// has n01 open; at the Sharing tab's 10 s window that was one privileged
/// read per node per tick. Five minutes keeps the fleet's count honest to
/// within a few minutes and the channel's audit free of a polling screen.
pub const FLEET_SESSIONS_MAX_AGE: Duration = Duration::from_secs(300);

/// `nvmet_sessions` accepting a reading up to `max_age` old.
pub async fn nvmet_sessions_within(db: &DbPool, max_age: Duration) -> block::NvmetSessions {
    if let Ok(cache) = sessions_cache().lock() {
        if let Some((at, found)) = cache.as_ref() {
            if at.elapsed() < max_age {
                return found.clone();
            }
        }
    }
    let found = read_nvmet_sessions(db).await;
    if let Ok(mut cache) = sessions_cache().lock() {
        *cache = Some((std::time::Instant::now(), found.clone()));
    }
    found
}

thread_local! {
    /// Privileged session reads made on this thread - how the dispatch tests
    /// prove that the fleet's light path does not pay one per poll. Per
    /// thread, so tests running in parallel cannot count each other's reads.
    pub(crate) static SESSION_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

async fn read_nvmet_sessions(db: &DbPool) -> block::NvmetSessions {
    SESSION_READS.with(|n| n.set(n.get() + 1));
    let outcome = super::broker::run_privileged(
        db,
        &HelperCommand::NvmetSessionsRead {},
        None,
        SESSIONS_TIMEOUT,
    )
    .await;
    let Ok((out, _)) = outcome else {
        return block::NvmetSessions::unavailable(
            "the privilege channel of this node is not armed, so its NVMe-oF controllers cannot be read",
        );
    };
    if !out.success() {
        return block::NvmetSessions::unavailable(
            super::jobs::helper_error_line(&out.stderr, "the privileged read failed"),
        );
    }
    serde_json::from_str(&out.stdout).unwrap_or_else(|e| {
        block::NvmetSessions::unavailable(format!("the node answered something unreadable: {e}"))
    })
}

/// One session of a target as the node read it, with the one thing the wire
/// never carries: `key`, the sampler's internal session identity (the LIO
/// Session ID; nvmet `cntlid@host_traddr`; empty for a generated iSCSI
/// session, which publishes nothing but its name).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionReading {
    /// The initiator IQN / host NQN the session declared. Empty for an nvmet
    /// controller the kernel has not named - shown as "unnamed", never by its
    /// controller id.
    pub identity: String,
    pub address: String,
    pub state: String,
    /// 'tcp' | 'iser' | 'rdma', or '' where the kernel does not say
    /// (`session_transport`, `nvmet_port_transport`).
    pub transport: String,
    pub key: String,
}

/// The sessions of ONE target and whether this node could measure them at all.
///
/// The second half of the pair is the whole point: `0` and "unknown" are
/// different answers, and the delete dialog states its blast radius from this
/// number - an NVMe-oF target reporting a confident zero while a host is
/// writing to it would understate exactly the thing the retype is there for.
pub fn sessions_from(
    target: &TargetRow,
    nvmet: &block::NvmetSessions,
) -> (Vec<NasShareSession>, bool) {
    let (readings, known) = readings_from(target, nvmet);
    (readings.iter().map(|r| to_wire_session(target, r)).collect(), known)
}

/// `sessions_from` with the sampler's key kept - for the sampler and the
/// "Rozłącz" reconnect check, never for the wire.
pub fn readings_from(target: &TargetRow, nvmet: &block::NvmetSessions) -> (Vec<SessionReading>, bool) {
    if target.protocol != "nvmet" {
        return iscsi_readings(target);
    }
    if !nvmet.available {
        return (Vec::new(), false);
    }
    let subsystem_incarnation =
        incarnation(&Path::new(block::NVMET_CONFIGFS).join("subsystems").join(&target.wwn));
    let list = nvmet
        .controllers
        .get(&target.wwn)
        .map(|controllers| {
            controllers
                .iter()
                .map(|c| SessionReading {
                    // A controller the kernel named neither way is still a
                    // session, so it is listed - without a name, and never by
                    // its controller id (no ids in the GUI).
                    identity: c.hostnqn.clone(),
                    address: c.host_traddr.clone(),
                    // `state` verbatim (`ready` measured) and never branched on.
                    state: c.state.clone(),
                    transport: nvmet_port_transport(Path::new(block::NVMET_CONFIGFS), &c.port),
                    // `cntlid` is reused by nvmet, so it is not unique alone.
                    // …and restarts on a re-created subsystem (R2-3).
                    key: session_key(
                        boot_id(),
                        &with_incarnation(&subsystem_incarnation, &format!("{}@{}", c.cntlid, c.host_traddr)),
                    ),
                })
                .collect()
        })
        .unwrap_or_default();
    (list, true)
}

/// The wire shape of one reading. `client` / `user` keep the meaning every
/// other protocol here gives them - WHERE the session came from and WHO it
/// says it is - and owner decision D2 applies on top: a target WITHOUT an
/// allowlist shows no address and no state (iSCSI publishes none for a
/// generated session, and the two protocols are shown alike).
fn to_wire_session(target: &TargetRow, r: &SessionReading) -> NasShareSession {
    let allowlisted = target.allowlisted();
    let client = if target.protocol == "nvmet" && !r.address.is_empty() {
        r.address.clone()
    } else {
        r.identity.clone()
    };
    NasShareSession {
        client,
        user: r.identity.clone(),
        connected_at: None,
        address: if allowlisted { r.address.clone() } else { String::new() },
        state: if allowlisted { r.state.clone() } else { String::new() },
        transport: if allowlisted { r.transport.clone() } else { String::new() },
    }
}

/// What an iSCSI session runs over, from the transport word LIO prints after
/// its address. MEASURED on rig11 (2026-09-27): a TCP login reads `TCP`, an
/// iSER login reads `SCTP` - LIO has no SCTP, it prints that word for every
/// connection that is not TCP. The only other non-TCP transport LIO has is
/// the Chelsio offload (`np/…/cxgbit`), which this app never switches on, so
/// on a portal whose transport is iSER the non-TCP word IS iSER; anywhere
/// else it is not known and says so ('').
pub fn session_transport(word: Option<&str>, portal_transport: &str) -> &'static str {
    match word {
        Some("TCP") => "tcp",
        Some("SCTP") if portal_transport == "iser" => "iser",
        _ => "",
    }
}

/// The transport of the nvmet port a controller came in on (`ports/<id>/
/// addr_trtype`, unprivileged): 'tcp' | 'rdma' as nvmet names them, '' when
/// the controller named no port or the port cannot be read.
fn nvmet_port_transport(root: &Path, port: &str) -> String {
    if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
        return String::new();
    }
    match read_attr(&root.join("ports").join(port).join("addr_trtype")) {
        Ok(Some(t)) if matches!(t.as_str(), "tcp" | "rdma") => t,
        _ => String::new(),
    }
}

/// The initiators logged into an iSCSI target right now, from LIO's own
/// `dynamic_sessions` file. An unprivileged read of configfs.
///
/// nvmet has no counterpart HERE: the controllers of a subsystem are not in
/// configfs at all. They are read through the channel instead - see
/// `nvmet_sessions` - and this function answers for iSCSI only.
pub fn sessions(target: &TargetRow) -> (Vec<NasShareSession>, bool) {
    let (readings, known) = iscsi_readings(target);
    (readings.iter().map(|r| to_wire_session(target, r)).collect(), known)
}

fn iscsi_readings(target: &TargetRow) -> (Vec<SessionReading>, bool) {
    iscsi_readings_in(Path::new(block::TARGET_CONFIGFS), target)
}

fn iscsi_readings_in(root: &Path, target: &TargetRow) -> (Vec<SessionReading>, bool) {
    if target.protocol != "iscsi" {
        return (Vec::new(), true);
    }
    let tpg = root.join("iscsi").join(&target.wwn).join("tpgt_1");
    // TRAP: `dynamic_sessions` lists ONLY generated ACLs -
    // `target_show_dynamic_sessions()` skips every `se_nacl` without
    // `dynamic_node_acl`. An allowlisted target has `generate_node_acls = 0`,
    // so all of its ACLs are static and that file is always empty: the
    // targets with the tighter configuration would report zero sessions while
    // clients were writing to them, and the delete dialog would understate its
    // own blast radius. The static half lives in each ACL's `info`, which is
    // also the only place LIO publishes a session's address and state
    // (measured on rig11, MAJOR 27 §L.1; a generated session has neither).
    //
    // The second half of the pair is "did this node MEASURE the answer", the
    // same three-state the prune uses (`block::IscsiAclObserved::session`) and
    // for the same reason: an `info` this node could not read is not an ACL
    // with nobody on it. The number ends up in the delete dialog's blast
    // radius, where understating it costs a client its disk mid-write - so an
    // unreadable ACL makes the whole count unknown rather than lower.
    //
    // A target that is not in the kernel at all is a measured zero, not an
    // unknown: there is nothing to be logged into.
    if !tpg.is_dir() {
        return (Vec::new(), true);
    }
    let tpg_incarnation = incarnation(&tpg);
    let mut known = true;
    let mut out: Vec<SessionReading> = match std::fs::read(tpg.join("dynamic_sessions")) {
        Ok(bytes) => parse_dynamic_session_names(&String::from_utf8_lossy(&bytes))
            .into_iter()
            .map(|identity| SessionReading { identity, ..Default::default() })
            .collect(),
        // Absent is fine - LIO only publishes it for a TPG with generated
        // ACLs. Unreadable for any other reason is not.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => {
            known = false;
            Vec::new()
        }
    };
    match std::fs::read_dir(tpg.join("acls")) {
        Ok(acls) => {
            let mut names: Vec<String> = acls
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            for initiator in names {
                let info = match std::fs::read_to_string(tpg.join("acls").join(&initiator).join("info")) {
                    Ok(text) => text,
                    Err(_) => {
                        known = false;
                        continue;
                    }
                };
                let session = match block::parse_acl_info(&info) {
                    block::AclInfo::Active(session) => session,
                    block::AclInfo::Idle => continue,
                    // Empty: the same "does not know" the prune keeps apart.
                    block::AclInfo::Unknown => {
                        known = false;
                        continue;
                    }
                };
                if out.iter().any(|s| s.identity == initiator) {
                    continue;
                }
                // The target's one portal (`validate_options`) says whether a
                // non-TCP word can be iSER at all.
                let portal_transport = target.portals.first().map(|p| p.transport.as_str()).unwrap_or("");
                out.push(SessionReading {
                    identity: initiator,
                    address: session.addresses.first().cloned().unwrap_or_default(),
                    transport: session_transport(session.transports.first().map(String::as_str), portal_transport).to_string(),
                    state: session.state,
                    // The LIO Session ID increments on every login (measured
                    // 1 → 10 over nine resets), which is what makes it the
                    // reconnect detector. A block whose id did not parse keeps
                    // the key empty: "fields unknown", never a wrong number.
                    // With the TPG's incarnation (critic wave 12 R2-3): a
                    // target stopped and started within one tick restarts
                    // LIO's session ids on the SAME boot, and without it
                    // the first session after the restart kept the old
                    // `session_since`.
                    key: session_key(
                        boot_id(),
                        &with_incarnation(&tpg_incarnation, &session.session_id.map(|id| id.to_string()).unwrap_or_default()),
                    ),
                });
            }
        }
        Err(_) => known = false,
    }
    (out, known)
}

/// Whether an ACL's `info` describes a live session.
///
/// The sentinel lives in `tentanas_helper::block` next to the plan that uses
/// it to decide whether an ACL may be removed - two copies of "the kernel says
/// this when nothing is connected" would be two places to get it wrong.
pub use block::acl_info_connected;

/// The names in a TPG's `dynamic_sessions` - `block::parse_dynamic_sessions`,
/// which strips the trailing NUL the kernel writes (MAJOR 27 F1).
fn parse_dynamic_session_names(text: &str) -> Vec<String> {
    block::parse_dynamic_sessions(text)
}

pub fn parse_dynamic_sessions(text: &str) -> Vec<NasShareSession> {
    parse_dynamic_session_names(text)
        .into_iter()
        .map(|initiator| NasShareSession {
            client: initiator.clone(),
            user: initiator,
            ..Default::default()
        })
        .collect()
}

// =============================================================================
// Session sampler: "Ostatnie połączenie" and the session duration (MAJOR 27)
// =============================================================================

/// Records one reading of a target's sessions (`store::record_target_seen`).
/// Called only with a MEASURED reading: a target whose sessions this node
/// could not read writes nothing, so "unknown" never turns into "last seen".
/// A session without a name (an nvmet controller the kernel did not name)
/// has nothing to be recorded under.
pub fn sample_sessions(db: &DbPool, target: &TargetRow, readings: &[SessionReading]) -> Result<()> {
    let seen: Vec<(String, String, String)> = readings
        .iter()
        .filter(|r| !r.identity.is_empty())
        .map(|r| (r.identity.clone(), r.key.clone(), r.address.clone()))
        .collect();
    store::record_target_seen(db, &target.target_id, &seen, &store::now()).map(|_| ())
}

/// This boot of the kernel (`/proc/sys/kernel/random/boot_id`), read once.
///
/// Part of every session key (critic wave 12, MAJOR 2): LIO's session ids and
/// nvmet's controller ids are counters that start again after a reboot, so a
/// host that had session 1 before it has session 1 after it - the same key,
/// and the sampler would have kept the pre-reboot start. With the boot id in
/// the key a reboot always starts a new session. Empty where the file cannot
/// be read, which only loses that one distinction.
fn boot_id() -> &'static str {
    static BOOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BOOT.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    })
}

/// The sampler's key of one session: the boot id and the kernel's own number.
/// An EMPTY raw key stays empty - a generated iSCSI session publishes no
/// number, so it has no session identity at all, and no duration is shown for
/// it (`with_connected_at`).
pub fn session_key(boot: &str, raw: &str) -> String {
    if raw.is_empty() {
        String::new()
    } else {
        format!("{boot}/{raw}")
    }
}

/// Which INCARNATION of a configfs directory this is: its inode number.
/// configfs gives every object it creates a fresh inode, so a TPG (or nvmet
/// subsystem) removed and created again - a target stopped and started -
/// reads a different number, while the one that stays keeps its own.
/// (Read from the kernel's configfs source - `configfs_new_inode` takes a
/// new inode per item - not measured on rig11.) Empty where it cannot be
/// read, which only loses this one distinction; configfs exists only on Linux,
/// so elsewhere it is always empty.
#[cfg(unix)]
fn incarnation(dir: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir).map(|m| m.ino().to_string()).unwrap_or_default()
}

#[cfg(not(unix))]
fn incarnation(_dir: &Path) -> String {
    String::new()
}

/// A raw session key with the incarnation of the object it lives in
/// (critic wave 12 R2-3). An empty raw key stays empty (a generated session
/// has no identity to follow), and an unknown incarnation leaves the raw key
/// as it was.
pub fn with_incarnation(incarnation: &str, raw: &str) -> String {
    if raw.is_empty() || incarnation.is_empty() {
        raw.to_string()
    } else {
        format!("{incarnation}#{raw}")
    }
}

/// The iSCSI half of the sampler, on the reconcile tick (every 20 s): an
/// unprivileged configfs read per target, so it runs whether or not the
/// channel is armed. NVMe-oF is NOT sampled here - its sessions cost a
/// privileged read, and owner decision D3 samples them only while a target
/// view is open (`sample_nvmet_if_due`).
pub fn sample_iscsi_sessions(db: &DbPool) {
    let Ok(targets) = store::list_targets(db) else {
        return;
    };
    for target in targets.iter().filter(|t| t.protocol == "iscsi") {
        let (readings, known) = iscsi_readings(target);
        if known {
            if let Err(e) = sample_sessions(db, target, &readings) {
                tracing::warn!("tentanas targets: sessions of {} not recorded: {e}", target.name);
            }
        }
    }
}

/// How far apart two NVMe-oF samples of one target are at least (D3).
pub const NVMET_SAMPLE_EVERY: Duration = Duration::from_secs(60);

fn nvmet_sampled() -> &'static std::sync::Mutex<BTreeMap<String, std::time::Instant>> {
    static LAST: std::sync::OnceLock<std::sync::Mutex<BTreeMap<String, std::time::Instant>>> =
        std::sync::OnceLock::new();
    LAST.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()))
}

/// Samples an NVMe-oF target from the reading its OPEN target view just took,
/// at most once per `NVMET_SAMPLE_EVERY` (owner decision D3): no privileged
/// call is added for the sampler, and nothing is recorded while nobody looks.
/// Returns whether it sampled.
pub fn sample_nvmet_if_due(db: &DbPool, target: &TargetRow, readings: &[SessionReading], known: bool) -> bool {
    if target.protocol != "nvmet" || !known {
        return false;
    }
    {
        let Ok(mut last) = nvmet_sampled().lock() else {
            return false;
        };
        let now = std::time::Instant::now();
        if last
            .get(&target.target_id)
            .is_some_and(|at| now.duration_since(*at) < NVMET_SAMPLE_EVERY)
        {
            return false;
        }
        last.insert(target.target_id.clone(), now);
    }
    sample_sessions(db, target, readings).is_ok()
}

/// Fills each session's `connected_at` from the sampler: the first sighting
/// of THIS session (same key), which is an "at least" - the kernel keeps no
/// login time. A session with no key (a generated one on an open target, or a
/// block whose id did not parse) has no identity to follow across readings,
/// so it gets no duration at all rather than a guessed one.
pub fn with_connected_at(
    target: &TargetRow,
    readings: &[SessionReading],
    seen: &[store::TargetSeenRow],
) -> Vec<NasShareSession> {
    readings
        .iter()
        .map(|r| {
            let mut wire = to_wire_session(target, r);
            wire.connected_at = seen
                .iter()
                .find(|s| !r.identity.is_empty() && !r.key.is_empty() && s.initiator == r.identity && s.session_key == r.key)
                .map(|s| s.session_since.clone());
            wire
        })
        .collect()
}

// =============================================================================
// "Nasłuch targetu" per portal (MAJOR 27 §L.7, measured on rig11)
// =============================================================================

/// One LISTEN socket from `/proc/net/tcp{,6}`: the address as text (IPv4
/// dotted, IPv6 as `std` prints it) and the port.
fn parse_proc_net_listen(text: &str, v6: bool) -> Vec<(std::net::IpAddr, u16)> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let (Some(_sl), Some(local), Some(_remote), Some(state)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // `0A` = TCP_LISTEN.
        if state != "0A" {
            continue;
        }
        let Some((addr, port)) = local.split_once(':') else { continue };
        let Ok(port) = u16::from_str_radix(port, 16) else { continue };
        let ip = if v6 {
            // Four 32-bit words, each in host (little-endian) byte order.
            if addr.len() != 32 {
                continue;
            }
            let mut bytes = [0u8; 16];
            let mut ok = true;
            for w in 0..4 {
                let Ok(word) = u32::from_str_radix(&addr[w * 8..w * 8 + 8], 16) else {
                    ok = false;
                    break;
                };
                bytes[w * 4..w * 4 + 4].copy_from_slice(&word.to_le_bytes());
            }
            if !ok {
                continue;
            }
            std::net::IpAddr::V6(std::net::Ipv6Addr::from(bytes))
        } else {
            // `0100007F` is 127.0.0.1: one little-endian word (measured).
            let Ok(word) = u32::from_str_radix(addr, 16) else { continue };
            std::net::IpAddr::V4(std::net::Ipv4Addr::from(word.to_le_bytes()))
        };
        out.push((ip, port));
    }
    out
}

/// Whether a LISTEN socket covers `address:port`: the exact address, the
/// wildcard of its family, or (dual stack) the IPv6 wildcard / the
/// IPv4-mapped form.
fn listens_on(sockets: &[(std::net::IpAddr, u16)], address: &str, port: u32) -> bool {
    let Ok(wanted) = address.parse::<std::net::IpAddr>() else {
        return false;
    };
    sockets.iter().any(|(ip, p)| {
        if u32::from(*p) != port {
            return false;
        }
        if *ip == wanted || ip.is_unspecified() {
            return true;
        }
        match (ip, wanted) {
            (std::net::IpAddr::V6(v6), std::net::IpAddr::V4(v4)) => v6.to_ipv4_mapped() == Some(v4),
            _ => false,
        }
    })
}

/// The LISTEN sockets of this node, or `None` when neither file could be read
/// (then nothing can be said about listening at all).
fn listen_sockets_in(proc_root: &Path) -> Option<Vec<(std::net::IpAddr, u16)>> {
    let v4 = std::fs::read_to_string(proc_root.join("net/tcp")).ok();
    let v6 = std::fs::read_to_string(proc_root.join("net/tcp6")).ok();
    if v4.is_none() && v6.is_none() {
        return None;
    }
    let mut out = v4.map(|t| parse_proc_net_listen(&t, false)).unwrap_or_default();
    out.extend(v6.map(|t| parse_proc_net_listen(&t, true)).unwrap_or_default());
    Some(out)
}

/// What the kernel's RDMA side says about one target, for its detail view.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TargetRdmaReading {
    /// "Nasłuch targetu": one entry per listener of each portal of the row.
    pub listen: Vec<tentaflow_protocol::tentanas::NasTargetListen>,
    /// NVMe-oF over RDMA: the connected peers of its RDMA port(s).
    pub peers: Vec<tentaflow_protocol::tentanas::NasTargetRdmaPeer>,
    /// `NasTargetGetResponse::rdma_peers_state`.
    pub peers_state: &'static str,
}

/// "Nasłuch targetu" and, for NVMe-oF over RDMA, the connections the CM
/// table shows.
///
/// BLOCKING (critic RDMA r1, MINOR 7): configfs and `/proc` reads, the
/// sysfs device list and - only when a portal is RDMA - one netlink dump per
/// RDMA device with a 2 s receive timeout. `target_get` runs it on
/// `spawn_blocking`. The `rpcrdma` module scan of `rdma::probe` is not made:
/// only the device list is needed here.
pub fn rdma_reading(db: &DbPool, target: &TargetRow) -> TargetRdmaReading {
    // The RDMA reads only when a portal needs them: a TCP-only target costs
    // exactly what it did before.
    let rdma = if target.portals.iter().any(|p| matches!(p.transport.as_str(), "iser" | "rdma")) {
        RdmaView {
            cm_ids: super::rdma::cm_ids().map_err(|e| tracing::debug!("RDMA listeners: {e}")),
            probe: super::rdma::Probe { devices: super::rdma::devices(), ..Default::default() },
        }
    } else {
        RdmaView::default()
    };
    // Every row of the node, whoever owns it: the peers of a port another
    // target asks for are not attributable (`rdma_peers_in`). Unreadable
    // means "not measured", never "nobody else".
    let rows = if target.protocol == "nvmet" && target.portals.iter().any(|p| p.transport == "rdma") {
        store::list_targets(db).map_err(|e| tracing::debug!("RDMA connections: {e}")).ok()
    } else {
        None
    };
    let (peers, peers_state) = rdma_peers_in(target, rows.as_deref(), Path::new(block::NVMET_CONFIGFS), &rdma);
    TargetRdmaReading {
        listen: listen_states_in(
            target,
            Path::new(block::TARGET_CONFIGFS),
            Path::new(block::NVMET_CONFIGFS),
            Path::new("/proc"),
            &rdma,
        ),
        peers,
        peers_state,
    }
}

/// What the kernel says about RDMA for one "Nasłuch" read: its CM ids (or
/// that they could not be read) and the node's RDMA devices.
#[derive(Debug, Clone)]
pub struct RdmaView {
    pub cm_ids: std::result::Result<super::rdma::CmTable, ()>,
    pub probe: super::rdma::Probe,
}

impl Default for RdmaView {
    /// Nothing read: an RDMA state computed from it is "Nie zmierzono".
    fn default() -> Self {
        Self { cm_ids: Err(()), probe: super::rdma::Probe::default() }
    }
}

// -----------------------------------------------------------------------------
// Lost RDMA listeners on the tick (critic RDMA r1, MAJOR 2)
// -----------------------------------------------------------------------------

/// One target's part of a tick's reading: the RDMA listeners of `target`
/// that configfs asks for and the kernel's CM table does not have
/// (`listener_lost*`), and the RDMA portals it could NOT look at (a configfs
/// read or a device dump that failed: `unknown`). Only the RDMA half: the TCP
/// socket of a portal is the drift and apply rules' business.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ListenerReading {
    pub(crate) lost: Vec<tentaflow_protocol::tentanas::NasTargetListen>,
    /// `(address, port, transport)` of every RDMA listener whose state is
    /// "could not look".
    pub(crate) unknown: Vec<(String, u32, String)>,
}

fn lost_listeners_in(
    target: &TargetRow,
    iscsi_root: &Path,
    nvmet_root: &Path,
    rdma: &RdmaView,
) -> ListenerReading {
    let mut out = ListenerReading::default();
    for portal in &target.portals {
        let (transport, (state, _)) = match (target.protocol.as_str(), portal.transport.as_str()) {
            ("nvmet", "rdma") => ("rdma", nvmet_rdma_listen_state(target, portal, nvmet_root, rdma)),
            ("nvmet", _) => continue,
            (_, "iser") => ("iser", iscsi_iser_listen_state(target, portal, iscsi_root, rdma)),
            _ => continue,
        };
        if state.starts_with("listener_lost") {
            out.lost.push(listen_entry(portal, transport, state, Vec::new()));
        } else if state == "unknown" {
            out.unknown.push((portal.address.clone(), portal.port, transport.to_string()));
        }
    }
    out
}

/// Whether a remembered lost listener names a listener `target` still has:
/// the same `address:port` and RDMA transport as one of its portals now.
fn names_a_portal_of(target: &TargetRow, listen: &tentaflow_protocol::tentanas::NasTargetListen) -> bool {
    target.portals.iter().any(|p| {
        p.address == listen.address
            && p.port == listen.port
            && match (target.protocol.as_str(), p.transport.as_str()) {
                ("nvmet", "rdma") => listen.transport == "rdma",
                ("nvmet", _) => false,
                (_, "iser") => listen.transport == "iser",
                _ => false,
            }
    })
}

/// The last tick's reading of lost RDMA listeners, per target id.
///
/// WHY A MEMORY and not a read inside `evaluate_rows`: the judgement runs on
/// the tick AND inside every sweep and apply, under the apply lock, and the
/// reading is a netlink dump per RDMA device. The tick takes it once, off
/// the async runtime (`refresh_lost_listeners` on `spawn_blocking`), and
/// every judgement in between reads the same answer - a sweep judging the
/// row without it would flip the state back to `active` and close the alert
/// the tick just raised. The cost is staleness of at most one tick
/// (`RESTORE_TICK`). A target judged anything but `active` (stopped,
/// suspended, gone from the kernel) drops its entry at once, so the resume
/// that recreates the listener is not reported lost until the next tick has
/// looked again.
///
/// "COULD NOT LOOK" KEEPS WHAT WAS THERE (critic RDMA r2, MINOR 1). A tick
/// whose target list or CM table could not be read, or a target whose
/// listener state is `unknown` (an unreadable configfs attribute, a device
/// whose own dump failed), is neither "lost" nor "found back": the previous
/// entry stays, so the alert is not closed and re-raised with a new
/// `raised_at` and without the admin's acknowledgement, and the chip does not
/// go error → active → error.
///
/// A READING OLDER THAN A KERNEL CHANGE IS DISCARDED (critic RDMA r2, MINOR
/// 2). The refresh runs outside the apply lock, so a stop and a resume (or a
/// portal re-applied elsewhere) can land while it reads, and its answer -
/// "configfs asks, the CM table has nothing" - is then about a listener that
/// no longer exists. Every kernel change of a target moves its generation
/// (`KernelChange`, taken around every apply and removal under the apply
/// lock; `forget`), a change IN FLIGHT makes it odd, and the refresh keeps
/// its answer for a target only when that generation was even when it began
/// and is the same when it merges. Otherwise the target keeps what it had -
/// nothing, after a stop. A portal edit is also covered by `of`, which only
/// returns entries naming a portal the row still has.
///
/// One instance per caller-supplied memory; `global()` is the process-wide
/// one, a test makes its own (the shape of `GraceClock` and `RetryMemory`).
pub(crate) struct LostListeners(std::sync::Mutex<LostMemory>);

#[derive(Default)]
struct LostMemory {
    lost: BTreeMap<String, Vec<tentaflow_protocol::tentanas::NasTargetListen>>,
    /// Per target id; absent is 0. Odd while a kernel change is in flight.
    generations: BTreeMap<String, u64>,
}

/// The generations a reading began under (`LostListeners::generations`).
pub(crate) type Generations = BTreeMap<String, u64>;

impl LostListeners {
    pub(crate) fn new() -> Self {
        Self(std::sync::Mutex::new(LostMemory::default()))
    }

    fn global() -> &'static Self {
        static LOST: std::sync::OnceLock<LostListeners> = std::sync::OnceLock::new();
        LOST.get_or_init(LostListeners::new)
    }

    /// Taken BEFORE a reading starts: what `merge` compares against.
    pub(crate) fn generations(&self) -> Generations {
        self.0.lock().map(|m| m.generations.clone()).unwrap_or_default()
    }

    /// One tick's reading, `None` when it could not look at all. Per target:
    /// a reading begun during or before a kernel change of it is dropped
    /// (the entry it had stays); otherwise its lost listeners are the ones
    /// found, plus the remembered ones on portals it could not look at. A
    /// target the reading does not name (not enabled, not in the kernel, no
    /// RDMA portal) has nothing lost.
    pub(crate) fn merge(&self, began: &Generations, reading: Option<BTreeMap<String, ListenerReading>>) {
        let Some(reading) = reading else { return };
        let Ok(mut memory) = self.0.lock() else { return };
        let generation = |m: &LostMemory, id: &str| m.generations.get(id).copied().unwrap_or(0);
        let settled = |m: &LostMemory, id: &str| {
            let then = began.get(id).copied().unwrap_or(0);
            then % 2 == 0 && then == generation(m, id)
        };
        let mut next = BTreeMap::new();
        for (id, previous) in &memory.lost {
            if !settled(&memory, id) {
                next.insert(id.clone(), previous.clone());
            }
        }
        for (id, found) in reading {
            if !settled(&memory, &id) {
                continue;
            }
            let mut lost = found.lost;
            if let Some(previous) = memory.lost.get(&id) {
                lost.extend(previous.iter().filter(|l| {
                    found.unknown.iter().any(|(address, port, transport)| {
                        *address == l.address && *port == l.port && *transport == l.transport
                    })
                }).cloned());
            }
            if !lost.is_empty() {
                next.insert(id, lost);
            }
        }
        memory.lost = next;
    }

    /// The whole reading of one tick, taken with no kernel change in flight.
    #[cfg(test)]
    pub(crate) fn replace(&self, reading: BTreeMap<String, Vec<tentaflow_protocol::tentanas::NasTargetListen>>) {
        let began = self.generations();
        self.merge(
            &began,
            Some(reading.into_iter().map(|(id, lost)| (id, ListenerReading { lost, unknown: Vec::new() })).collect()),
        );
    }

    /// The remembered lost listeners of `target` that still name one of its
    /// portals (a portal edited since the reading is not reported by its old
    /// `address:port`).
    fn of(&self, target: &TargetRow) -> Vec<tentaflow_protocol::tentanas::NasTargetListen> {
        self.0
            .lock()
            .ok()
            .and_then(|lost| lost.lost.get(&target.target_id).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|l| names_a_portal_of(target, l))
            .collect()
    }

    fn forget(&self, target_id: &str) {
        if let Ok(mut memory) = self.0.lock() {
            memory.lost.remove(target_id);
            *memory.generations.entry(target_id.to_string()).or_insert(0) += 2;
        }
    }

    /// Moves `target_id`'s generation by one: the start (to odd) or the end
    /// (to even) of a kernel change.
    fn bump(&self, target_id: &str) {
        if target_id.is_empty() {
            return;
        }
        if let Ok(mut memory) = self.0.lock() {
            *memory.generations.entry(target_id.to_string()).or_insert(0) += 1;
        }
    }

    /// A kernel change of `target_id` is in flight until the guard drops.
    fn changing(&'static self, target_id: &str) -> KernelChange {
        self.bump(target_id);
        KernelChange { lost: self, target_id: target_id.to_string() }
    }
}

/// An apply or a removal of one target in progress (`LostListeners`,
/// MINOR 2). Ends on drop, so an error or a cancelled future ends it too.
struct KernelChange {
    lost: &'static LostListeners,
    target_id: String,
}

impl Drop for KernelChange {
    fn drop(&mut self) {
        self.lost.bump(&self.target_id);
    }
}

/// One tick's reading: the lost RDMA listeners of every enabled target this
/// node's kernel holds with an RDMA portal. No such target: no netlink at
/// all. The target list or the CM table unreadable: `None`, "could not
/// look", which keeps the previous reading (MINOR 1) - not "lost", and not
/// "found back" either.
///
/// BLOCKING: one pass over the CM table (the device list plus one dump per
/// RDMA device) and configfs reads. The tick runs it on `spawn_blocking`.
fn read_lost_listeners(db: &DbPool) -> Option<BTreeMap<String, ListenerReading>> {
    let targets = match store::list_targets(db) {
        Ok(targets) => targets,
        Err(e) => {
            tracing::warn!("tentanas targets: RDMA listeners not read: {e}");
            return None;
        }
    };
    let candidates: Vec<&TargetRow> = targets
        .iter()
        .filter(|t| t.enabled && t.portals.iter().any(|p| matches!(p.transport.as_str(), "iser" | "rdma")))
        .filter(|t| object_in_kernel(t))
        .collect();
    if candidates.is_empty() {
        return Some(BTreeMap::new());
    }
    let rdma = match super::rdma::cm_ids() {
        Ok(table) => RdmaView { cm_ids: Ok(table), probe: super::rdma::Probe::default() },
        Err(e) => {
            tracing::debug!("tentanas targets: RDMA listeners: {e}");
            return None;
        }
    };
    Some(
        candidates
            .into_iter()
            .map(|t| {
                let found = lost_listeners_in(t, Path::new(block::TARGET_CONFIGFS), Path::new(block::NVMET_CONFIGFS), &rdma);
                (t.target_id.clone(), found)
            })
            .collect(),
    )
}

/// The tick's refresh of `LostListeners`. Blocking - see `read_lost_listeners`.
/// The generations are taken BEFORE anything is read.
pub fn refresh_lost_listeners(db: &DbPool) {
    let lost = LostListeners::global();
    let began = lost.generations();
    lost.merge(&began, read_lost_listeners(db));
}

/// The state detail of an ACTIVE target whose RDMA listener is lost: what is
/// lost where, and whether stopping this one target would bring it back.
fn listener_lost_detail(lost: &[tentaflow_protocol::tentanas::NasTargetListen]) -> CodedText {
    let Some(first) = lost.first() else { return CodedText::default() };
    let shared = lost.iter().any(|l| l.state == "listener_lost_shared");
    let portals = lost.iter().map(|l| format!("{}:{} ({})", l.address, l.port, l.transport)).collect::<Vec<_>>().join(", ");
    let remedy = if shared {
        "other targets share it, so it comes back only after every target on it is stopped and then resumed"
    } else {
        "it comes back when the portal is created again: stop and resume the target"
    };
    CodedText::new(
        "target_listener_lost",
        &[
            ("address", first.address.clone()),
            ("port", first.port.to_string()),
            ("transport", first.transport.clone()),
            ("shared", shared.to_string()),
        ],
        format!("the RDMA listener on {portals} is gone although the kernel configuration asks for it; {remedy}"),
    )
}

/// The dedupe key of one target's lost-listener alert.
fn listener_alert_key(target_id: &str) -> String {
    format!("target:{target_id}:listener")
}

/// NVMe-oF over RDMA "Sesje" from the CM table (owner decision 2026-09-28):
/// per RDMA portal this subsystem is linked on, the connected peers by
/// address with their connection (queue) count.
///
/// ONLY PEERS THAT CAN BE ATTRIBUTED TO THIS TARGET (critic RDMA r2, MINOR
/// 3). The CM table knows ports, not subsystems: every `nvmet_rdma` id on the
/// port is counted, whoever it came for. What reaches a port, FROM THE KERNEL
/// SOURCE (drivers/nvme/target, not measured on rig11):
///
/// - the RDMA CM connection of every queue is ACCEPTED before the Fabrics
///   Connect command on it names a subsystem (`nvmet_rdma_queue_connect`),
///   so a host of ANY subsystem the port serves - and one about to be
///   refused - holds ids there;
/// - every enabled port also serves the DISCOVERY subsystem. A discovery
///   controller is an admin queue only: the host asks for no I/O queues and
///   the discovery subsystem has `max_qid = 0`, so it is exactly ONE id per
///   controller (`nvme-stas`, `connect … --persistent` keep it open);
/// - an I/O controller is the admin queue plus at least one I/O queue: two
///   ids or more (measured, E3: 49 for one connect);
/// - unlinking a subsystem from a port deletes its controllers on that port
///   (`nvmet_port_del_ctrls`); its hosts then retry, and each attempt is one
///   admin-queue id the Fabrics Connect refuses.
///
/// So the list is withheld (`shared_port`, the existing rule) when the port -
/// or another port the CM table cannot tell apart from it: the same service
/// id on the same address or on `0.0.0.0` - is linked by another subsystem
/// NOW, or is asked for by another target row of this node, stopped or not
/// (a stopped target's hosts keep retrying). And a peer with ONE id is never
/// listed: it is a discovery controller or a connect not (yet) accepted,
/// neither of which names this target.
///
/// LIMITS, stated rather than hidden: a peer holding two discovery
/// controllers from one address would pass the count; a subsystem linked by
/// hand (not a row of this app) and unlinked before the read is not seen;
/// and an I/O host of this target that also runs persistent discovery is
/// counted one id high. What could leak is an address, never a name.
/// `''` when the target has no linked RDMA port, `unknown` when the table,
/// configfs or the target list could not be read.
fn rdma_peers_in(
    target: &TargetRow,
    rows: Option<&[TargetRow]>,
    nvmet_root: &Path,
    rdma: &RdmaView,
) -> (Vec<tentaflow_protocol::tentanas::NasTargetRdmaPeer>, &'static str) {
    if target.protocol != "nvmet" {
        return (Vec::new(), "");
    }
    let mut peers = Vec::new();
    let mut state = "";
    for portal in target.portals.iter().filter(|p| p.transport == "rdma") {
        let port = match nvmet_port_of(portal, nvmet_root) {
            Err(()) => return (Vec::new(), "unknown"),
            Ok(None) => continue,
            Ok(Some(dir)) => dir,
        };
        match nvmet_port_links(&port, &target.wwn) {
            Err(()) => return (Vec::new(), "unknown"),
            Ok((false, _)) => continue,
            Ok((true, others)) if others > 0 => {
                state = "shared_port";
                continue;
            }
            Ok((true, _)) => {}
        }
        let Some(rows) = rows else { return (Vec::new(), "unknown") };
        let other_row = rows.iter().any(|row| {
            row.target_id != target.target_id
                && row.protocol == "nvmet"
                && row.portals.iter().any(|p| p.transport == "rdma" && p.port == portal.port && addresses_overlap(&p.address, &portal.address))
        });
        let other_port = match nvmet_overlapping_port_linked(portal, &port, nvmet_root) {
            Err(()) => return (Vec::new(), "unknown"),
            Ok(linked) => linked,
        };
        if other_row || other_port {
            state = "shared_port";
            continue;
        }
        let Ok(table) = rdma.cm_ids.as_ref() else { return (Vec::new(), "unknown") };
        // An unread device may hold connections this count would miss.
        if !table.unread.is_empty() {
            return (Vec::new(), "unknown");
        }
        for (peer, connections) in super::rdma::connected_peers(&table.ids, super::rdma::OWNER_NVMET, &portal.address, portal.port) {
            if connections < 2 {
                continue;
            }
            peers.push(tentaflow_protocol::tentanas::NasTargetRdmaPeer {
                address: portal.address.clone(),
                port: portal.port,
                peer,
                connections,
            });
        }
        if state.is_empty() {
            state = "measured";
        }
    }
    (peers, state)
}

/// Whether two portal addresses reach the same RDMA CM ids: the same
/// address, or either one is every address (`0.0.0.0`).
fn addresses_overlap(a: &str, b: &str) -> bool {
    a == b || a == "0.0.0.0" || b == "0.0.0.0"
}

/// Whether ANOTHER nvmet RDMA port with this portal's service id and an
/// overlapping address (`addresses_overlap`) links any subsystem: its ids
/// are on the same `address:port` in the CM table. `Err` on a failed read.
///
/// An address attribute that exists and cannot be read is `Err` too (critic
/// RDMA r3, nit a): that port may be a lookalike, and "unreadable" is "not
/// measured", never "nobody else". It is asked only while the port could
/// still match: an unreadable address on a TCP port changes nothing. A
/// missing attribute is not a port the kernel listens on.
fn nvmet_overlapping_port_linked(portal: &NasTargetPortal, own: &Path, root: &Path) -> std::result::Result<bool, ()> {
    let ports = match std::fs::read_dir(root.join("ports")) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(()),
    };
    for port in ports {
        let dir = port.map_err(|_| ())?.path();
        if dir == own {
            continue;
        }
        let Some(trtype) = read_attr(&dir.join("addr_trtype"))? else { continue };
        if trtype != "rdma" {
            continue;
        }
        let Some(trsvcid) = read_attr(&dir.join("addr_trsvcid"))? else { continue };
        if trsvcid != portal.port.to_string() {
            continue;
        }
        let Some(traddr) = read_attr(&dir.join("addr_traddr"))? else { continue };
        if !addresses_overlap(&traddr, &portal.address) {
            continue;
        }
        match std::fs::read_dir(dir.join("subsystems")) {
            Ok(mut links) => {
                if links.next().is_some() {
                    return Ok(true);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(()),
        }
    }
    Ok(false)
}

/// Reads a configfs attribute: `Ok(None)` when it does not exist, `Err` when
/// it exists and cannot be read - the two answers "Brak nasłuchu" and
/// "Nie zmierzono" must not be confused.
fn read_attr(path: &Path) -> std::result::Result<Option<String>, ()> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.trim_matches(|c: char| c.is_whitespace() || c == '\0').to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

fn listen_entry(portal: &NasTargetPortal, transport: &str, state: &str, devices: Vec<String>) -> tentaflow_protocol::tentanas::NasTargetListen {
    tentaflow_protocol::tentanas::NasTargetListen {
        address: portal.address.clone(),
        port: portal.port,
        transport: transport.to_string(),
        state: state.to_string(),
        rdma_devices: devices,
    }
}

fn listen_states_in(
    target: &TargetRow,
    iscsi_root: &Path,
    nvmet_root: &Path,
    proc_root: &Path,
    rdma: &RdmaView,
) -> Vec<tentaflow_protocol::tentanas::NasTargetListen> {
    let sockets = listen_sockets_in(proc_root);
    let mut out = Vec::new();
    for portal in &target.portals {
        if target.protocol == "nvmet" {
            if portal.transport == "rdma" {
                let (state, devices) = nvmet_rdma_listen_state(target, portal, nvmet_root, rdma);
                out.push(listen_entry(portal, "rdma", state, devices));
            } else {
                let state = nvmet_listen_state(target, portal, nvmet_root, sockets.as_deref());
                out.push(listen_entry(portal, &portal.transport, state, Vec::new()));
            }
        } else {
            // Every iSCSI portal opens its TCP socket, iSER or not (measured:
            // the np's TCP LISTEN row stays with `iser = 1`).
            let state = iscsi_listen_state(target, portal, iscsi_root, sockets.as_deref());
            out.push(listen_entry(portal, "tcp", state, Vec::new()));
            if portal.transport == "iser" {
                let (state, devices) = iscsi_iser_listen_state(target, portal, iscsi_root, rdma);
                out.push(listen_entry(portal, "iser", state, devices));
            }
        }
    }
    out
}

/// iSCSI (§L.4, measured): `mkdir np/<ip>:<port>` starts the kernel listener
/// at once, on a TPG that was never enabled, and `enable = 0` keeps it
/// listening while refusing every login. So a LISTEN socket alone does not
/// mean "accepting logins" - `enable` does.
fn iscsi_listen_state(
    target: &TargetRow,
    portal: &NasTargetPortal,
    root: &Path,
    sockets: Option<&[(std::net::IpAddr, u16)]>,
) -> &'static str {
    let tpg = root.join("iscsi").join(&target.wwn).join("tpgt_1");
    let np = tpg.join("np").join(format!("{}:{}", portal.address, portal.port));
    match std::fs::metadata(&np) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return "unknown",
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Absent because the whole tree is absent is the same answer, and
            // it IS an answer: nothing of this target listens.
            return "not_listening";
        }
        Err(_) => return "unknown",
    }
    let Some(sockets) = sockets else { return "unknown" };
    if !listens_on(sockets, &portal.address, portal.port) {
        return "not_listening";
    }
    tpg_enable_state(&tpg)
}

/// `listening` / `target_disabled` from the TPG's `enable`, `unknown` when it
/// cannot be read.
fn tpg_enable_state(tpg: &Path) -> &'static str {
    match read_attr(&tpg.join("enable")) {
        Ok(Some(v)) if v == "1" => "listening",
        Ok(Some(_)) => "target_disabled",
        _ => "unknown",
    }
}

/// The state of a listener configfs does NOT ask for: an address no RDMA
/// device holds is the kernel's refusal (ENODEV, measured) and says so;
/// otherwise nothing asked for it.
fn rdma_not_configured(portal: &NasTargetPortal, rdma: &RdmaView) -> &'static str {
    if super::rdma::device_for_address(&rdma.probe, &portal.address).is_none() {
        "no_rdma_device"
    } else {
        "not_listening"
    }
}

/// The RDMA listener of a portal configfs asks for, from the kernel's CM
/// table: listening on these devices, or `listener_lost` - MEASURED on rig11
/// (2026-09-27): after the RDMA device went away the port link and
/// `iser = 1` stayed in configfs and the listener did not come back when the
/// device did; only creating the portal again restored it.
///
/// A device whose own dump failed (`CmTable::unread`) may be the one the
/// listener is on: with nothing found and such a device, the answer is
/// "could not look" (`Err`), never "lost".
fn rdma_listener(
    portal: &NasTargetPortal,
    owner: &str,
    rdma: &RdmaView,
) -> std::result::Result<Vec<String>, ()> {
    let table = rdma.cm_ids.as_ref().map_err(|_| ())?;
    let devices = super::rdma::listening_devices(&table.ids, owner, &portal.address, portal.port);
    if devices.is_empty() && !table.unread.is_empty() {
        return Err(());
    }
    Ok(devices)
}

/// A lost listener's state, by whether the kernel object behind it is shared
/// with other targets (critic RDMA r1, MINOR 3).
///
/// FROM THE KERNEL SOURCE, NOT MEASURED: the kernel keeps ONE listener per
/// nvmet port and per iSCSI network portal (`iscsit_get_np` reuses an np of
/// the same address, port and transport, counting its exports), and drops it
/// only with the last user - an nvmet port with its last subsystem link, an
/// np with its last portal group. Stopping and resuming ONE target of a
/// shared one gives nothing back; every target on it has to be stopped
/// before the resume recreates the listener (measured for the unshared case,
/// R.5/E6: `iser` 0 → 1 and unlink + relink bring it back).
fn lost_state(shared: bool) -> &'static str {
    if shared {
        "listener_lost_shared"
    } else {
        "listener_lost"
    }
}

/// Whether another portal group of the node asks for an iSER listener on
/// this portal's `address:port` - the np this one shares.
fn iser_np_shared(target: &TargetRow, portal: &NasTargetPortal, root: &Path) -> bool {
    let np = format!("{}:{}", portal.address, portal.port);
    let Ok(wwns) = std::fs::read_dir(root.join("iscsi")) else { return false };
    for wwn in wwns.flatten() {
        let Ok(tpgs) = std::fs::read_dir(wwn.path()) else { continue };
        for tpg in tpgs.flatten() {
            let name = tpg.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("tpgt_") || (wwn.file_name().to_string_lossy() == target.wwn && name == "tpgt_1") {
                continue;
            }
            if matches!(read_attr(&tpg.path().join("np").join(&np).join("iser")), Ok(Some(v)) if v == "1") {
                return true;
            }
        }
    }
    false
}

/// Whether an nvmet port links `nqn`, and how many OTHER subsystems it links.
fn nvmet_port_links(port: &Path, nqn: &str) -> std::result::Result<(bool, usize), ()> {
    let links = match std::fs::read_dir(port.join("subsystems")) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((false, 0)),
        Err(_) => return Err(()),
    };
    let names: Vec<String> = links.flatten().map(|l| l.file_name().to_string_lossy().into_owned()).collect();
    let ours = names.iter().any(|n| n == nqn);
    Ok((ours, names.iter().filter(|n| *n != nqn).count()))
}

/// iSER (RDMA listeners §R, measured): `iser = 1` on the np starts an
/// `ib_isert` listener on the RDMA device that holds the address; the write
/// is refused (`ENODEV`) and reads back `0` when no device does; `enable = 0`
/// keeps it open, like the TCP socket.
fn iscsi_iser_listen_state(
    target: &TargetRow,
    portal: &NasTargetPortal,
    root: &Path,
    rdma: &RdmaView,
) -> (&'static str, Vec<String>) {
    let tpg = root.join("iscsi").join(&target.wwn).join("tpgt_1");
    let np = tpg.join("np").join(format!("{}:{}", portal.address, portal.port));
    match std::fs::metadata(&np) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return ("unknown", Vec::new()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (rdma_not_configured(portal, rdma), Vec::new()),
        Err(_) => return ("unknown", Vec::new()),
    }
    match read_attr(&np.join("iser")) {
        Ok(Some(v)) if v == "1" => {}
        Ok(_) => return (rdma_not_configured(portal, rdma), Vec::new()),
        Err(()) => return ("unknown", Vec::new()),
    }
    match rdma_listener(portal, super::rdma::OWNER_ISERT, rdma) {
        Err(()) => ("unknown", Vec::new()),
        Ok(devices) if devices.is_empty() => (lost_state(iser_np_shared(target, portal, root)), Vec::new()),
        Ok(devices) => (tpg_enable_state(&tpg), devices),
    }
}

/// The `ports/<id>` of an nvmet portal: the one whose `addr_*` match it.
/// `Ok(None)` when there is none, `Err` when the ports cannot be listed.
fn nvmet_port_of(portal: &NasTargetPortal, root: &Path) -> std::result::Result<Option<std::path::PathBuf>, ()> {
    let ports = match std::fs::read_dir(root.join("ports")) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    // A port whose `addr_*` could not be READ may be this portal's: finding
    // no match among the others is then "could not look", never "not
    // listening" (critic wave 12, MINOR 7; §L.7: any read that fails is
    // "Nie zmierzono"). A port whose attribute is simply ABSENT is not
    // configured and cannot be it.
    let mut unreadable = false;
    for port in ports.flatten() {
        let dir = port.path();
        let (trtype, traddr, trsvcid) = (
            read_attr(&dir.join("addr_trtype")),
            read_attr(&dir.join("addr_traddr")),
            read_attr(&dir.join("addr_trsvcid")),
        );
        let (Ok(Some(trtype)), Ok(Some(traddr)), Ok(Some(trsvcid))) = (&trtype, &traddr, &trsvcid) else {
            unreadable |= trtype.is_err() || traddr.is_err() || trsvcid.is_err();
            continue;
        };
        if *trtype == portal.transport && *traddr == portal.address && *trsvcid == portal.port.to_string() {
            return Ok(Some(dir));
        }
    }
    if unreadable {
        return Err(());
    }
    Ok(None)
}

/// Whether the port of this portal links this subsystem. `Err` on a read
/// that failed.
fn nvmet_linked(target: &TargetRow, portal: &NasTargetPortal, root: &Path) -> std::result::Result<bool, ()> {
    Ok(nvmet_port_of(portal, root)?
        .is_some_and(|dir| dir.join("subsystems").join(&target.wwn).symlink_metadata().is_ok()))
}

/// nvmet (§L.4, measured): a port listens from its FIRST subsystem link and
/// stops at its last, so "this subsystem is served here" is the link
/// `ports/<id>/subsystems/<nqn>` on the port whose `addr_*` match the portal,
/// plus the LISTEN socket.
fn nvmet_listen_state(
    target: &TargetRow,
    portal: &NasTargetPortal,
    root: &Path,
    sockets: Option<&[(std::net::IpAddr, u16)]>,
) -> &'static str {
    match nvmet_linked(target, portal, root) {
        Err(()) => return "unknown",
        Ok(false) => return "not_listening",
        Ok(true) => {}
    }
    let Some(sockets) = sockets else { return "unknown" };
    if listens_on(sockets, &portal.address, portal.port) {
        "listening"
    } else {
        "not_listening"
    }
}

/// nvmet over RDMA (RDMA listeners §R, measured): the same first-link /
/// last-link rule as TCP - the `nvmet_rdma` listener appeared at the link
/// (25 ms) and was gone at the unlink - and a link on an address no RDMA
/// device holds is refused (`ENODEV`), so it never exists.
fn nvmet_rdma_listen_state(
    target: &TargetRow,
    portal: &NasTargetPortal,
    root: &Path,
    rdma: &RdmaView,
) -> (&'static str, Vec<String>) {
    let links = match nvmet_port_of(portal, root) {
        Err(()) => return ("unknown", Vec::new()),
        Ok(None) => (false, 0),
        Ok(Some(port)) => match nvmet_port_links(&port, &target.wwn) {
            Err(()) => return ("unknown", Vec::new()),
            Ok(links) => links,
        },
    };
    let (true, others) = links else {
        return (rdma_not_configured(portal, rdma), Vec::new());
    };
    match rdma_listener(portal, super::rdma::OWNER_NVMET, rdma) {
        Err(()) => ("unknown", Vec::new()),
        Ok(devices) if devices.is_empty() => (lost_state(others > 0), Vec::new()),
        Ok(devices) => ("listening", devices),
    }
}

// =============================================================================
// Allowlist edits: the last entry, and "Opis"
// =============================================================================

// Taking the LAST entry off an allowlist (owner decision 2026-09-29): the
// target stays allowlisted (migration 30) and is then CLOSED to everybody -
// `generate_node_acls = 0` / `attr_allow_any_host = 0` with nothing listed.
// On iSCSI the removed client's session is dropped with its ACL; on NVMe-oF
// a connected host keeps its access until it reconnects. Before migration
// 30 an empty list meant OPEN (measured: the revoked client was back in
// 2.2 s), which is why the edit used to be refused as
// `refusal:target_last_initiator`. This node no longer sends that code; the
// screens keep its words for an OLDER node that still does.
//
// Only `TargetOpenRequest` opens an allowlisted target.

// =============================================================================
// "Otwórz dla wszystkich" (wave 14, owner decision 2026-09-29)
// =============================================================================

/// The target is open already, and the kernel does not hold an allowlist for
/// it either: there is nothing to open.
pub const OPEN_ALREADY_OPEN: &str = "refusal:target_open_already_open";

/// An NVMe-oF subsystem with DH-HMAC-CHAP keeps its keys on the host objects
/// of its allowlist (`nvmet_spec`), so it cannot be open to any host.
pub const OPEN_NVMET_AUTH: &str = "refusal:target_open_nvmet_auth";

/// The target changed after the admin opened the window that asked for the
/// open (another admin saved an allowlist, say): the open is refused instead
/// of silently overriding that change (critic wave 14, NIT-7).
pub const OPEN_TARGET_CHANGED: &str = "refusal:target_open_changed";

/// Whether the dialog's reading of the target is stale: `expected` is the
/// `updated_at` the window showed; empty (an older front) skips the check.
pub fn open_is_stale(target: &TargetRow, expected: &str) -> bool {
    !expected.is_empty() && expected != target.updated_at
}

/// Whether "Otwórz dla wszystkich" can be offered for this row at all:
/// `None` when it can, or the coded refusal `opened` would give.
pub fn open_refusal(target: &TargetRow, blocked: bool) -> Option<&'static str> {
    if !target.allowlisted() && !blocked {
        return Some(OPEN_ALREADY_OPEN);
    }
    if target.protocol == "nvmet" && target.auth_method != "none" {
        return Some(OPEN_NVMET_AUTH);
    }
    None
}

/// Whether this OPEN row is blocked: the kernel holds an allowlist for the
/// target that the row does not (a stale static ACL, a list emptied by
/// something other than this app), so every apply of it is refused
/// (`block::OPEN_REFUSED`) until an admin opens it deliberately. Read from
/// configfs, which any user may read; `false` for an allowlisted row and
/// wherever the kernel holds nothing.
pub fn open_blocked(target: &TargetRow) -> bool {
    open_blocked_in(target, Path::new(block::TARGET_CONFIGFS), Path::new(block::NVMET_CONFIGFS))
}

fn open_blocked_in(target: &TargetRow, iscsi_root: &Path, nvmet_root: &Path) -> bool {
    if target.allowlisted() {
        return false;
    }
    let non_empty = |dir: &Path| std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some());
    if target.protocol == "nvmet" {
        let sub = nvmet_root.join("subsystems").join(&target.wwn);
        matches!(read_attr(&sub.join("attr_allow_any_host")), Ok(Some(v)) if v == "0")
            && non_empty(&sub.join("allowed_hosts"))
    } else {
        let tpg = iscsi_root.join("iscsi").join(&target.wwn).join("tpgt_1");
        matches!(read_attr(&tpg.join("attrib").join("generate_node_acls")), Ok(Some(v)) if v == "0")
            && non_empty(&tpg.join("acls"))
    }
}

/// The row a deliberate open leaves: no allowlist, no descriptions, the flag
/// off and the confirmation on - the one state in which an apply may open a
/// TPG the kernel holds an allowlist for (`iscsi_spec`, `nvmet_spec`).
/// `Err` is the coded refusal.
pub fn opened(target: &TargetRow, blocked: bool) -> std::result::Result<TargetRow, &'static str> {
    if let Some(code) = open_refusal(target, blocked) {
        return Err(code);
    }
    let mut row = target.clone();
    row.initiators.clear();
    row.initiator_descriptions.clear();
    row.allowlist_mode = false;
    row.open_confirmed = true;
    Ok(row)
}

pub const DESCRIPTION_MAX_CHARS: usize = 80;
pub const DESCRIPTION_UNLISTED: &str = "refusal:target_description_unlisted";
pub const DESCRIPTION_TOO_LONG: &str = "refusal:target_description_too_long";
pub const DESCRIPTION_INVALID: &str = "refusal:target_description_invalid";

/// The "Opis" map a request may store (§4.1): trimmed, at most 80
/// characters, no control characters, and every key on the same request's
/// allowlist - a description for an unlisted initiator is REFUSED, not
/// dropped silently. Empty entries fall away.
pub fn clean_descriptions(
    initiators: &[String],
    asked: &BTreeMap<String, String>,
) -> std::result::Result<BTreeMap<String, String>, &'static str> {
    let mut out = BTreeMap::new();
    for (initiator, text) in asked {
        if !initiators.iter().any(|i| i == initiator) {
            return Err(DESCRIPTION_UNLISTED);
        }
        let text = text.trim();
        if text.chars().count() > DESCRIPTION_MAX_CHARS {
            return Err(DESCRIPTION_TOO_LONG);
        }
        if text.chars().any(char::is_control) {
            return Err(DESCRIPTION_INVALID);
        }
        if !text.is_empty() {
            out.insert(initiator.clone(), text.to_string());
        }
    }
    Ok(out)
}

// =============================================================================
// "Rozłącz": the per-session reset (MAJOR 27 §L.7)
// =============================================================================

pub const RESET_NOT_ISCSI: &str = "refusal:target_session_reset_nvmet";
pub const RESET_NOT_ALLOWLISTED: &str = "refusal:target_session_reset_not_allowlisted";
pub const RESET_NO_SESSION: &str = "refusal:target_session_none";
pub const RESET_NOT_SERVING: &str = "refusal:target_session_reset_not_serving";
pub const RESET_NOT_APP_TARGET: &str = "refusal:target_session_reset_not_app_target";

/// The session of `initiator` on an iSCSI target right now, from its ACL's
/// `info`: `Some(key)` when one is POSITIVELY there (the key may be empty
/// when the block's id did not parse).
fn live_session_key_in(root: &Path, target: &TargetRow, initiator: &str) -> Option<String> {
    let info = std::fs::read_to_string(
        root.join("iscsi")
            .join(&target.wwn)
            .join("tpgt_1")
            .join("acls")
            .join(initiator)
            .join("info"),
    )
    .ok()?;
    match block::parse_acl_info(&info) {
        block::AclInfo::Active(s) => Some(s.session_id.map(|id| id.to_string()).unwrap_or_default()),
        _ => None,
    }
}

/// The coded refusal of a "Rozłącz", before anything is spawned - the helper
/// checks the kernel-side half once more as root.
pub fn session_reset_refusal(target: &TargetRow, initiator: &str, revoke: bool) -> Option<&'static str> {
    session_reset_refusal_in(Path::new(block::TARGET_CONFIGFS), target, initiator, revoke)
}

fn session_reset_refusal_in(root: &Path, target: &TargetRow, initiator: &str, revoke: bool) -> Option<&'static str> {
    if let Some(code) = row_reset_refusal(target, initiator) {
        return Some(code);
    }
    if !revoke && live_session_key_in(root, target, initiator).is_none() {
        return Some(RESET_NO_SESSION);
    }
    None
}

/// The refusals the ROW decides - everything but "is there a session", which
/// only the kernel knows and the helper checks once more as root. Asked again
/// by the job on the row it re-read (MINOR 3).
fn row_reset_refusal(target: &TargetRow, initiator: &str) -> Option<&'static str> {
    if target.protocol != "iscsi" {
        // NVMe-oF has no per-host disconnect that works on every kernel: N3
        // (removing the host) does not disconnect, N1 needs debugfs and is
        // unmeasured (owner decision D4: hidden with the reason).
        return Some(RESET_NOT_ISCSI);
    }
    // D2: no reset on a target without an allowlist - its sessions are
    // generated ACLs, and a static mkdir+rmdir there is a client that logs
    // straight back in (L4, measured).
    if !target.initiators.iter().any(|i| i == initiator) {
        return Some(RESET_NOT_ALLOWLISTED);
    }
    if !target.enabled || target.state == "disabled" {
        return Some(RESET_NOT_SERVING);
    }
    // A WWN this app did not mint (a hand-edited import): the helper would
    // refuse it anyway, uncoded - refused here, coded.
    if !target.wwn.starts_with(block::APP_IQN_PREFIX) {
        return Some(RESET_NOT_APP_TARGET);
    }
    None
}

/// The helper's refusal head (`refused:<code>: …`) as this node's coded
/// refusal, so a TOCTOU refusal reads like the pre-check's.
///
/// The wrapper prints a builtin's failure as `tentanas-helper: <label>:
/// <detail>`, so the head is looked for right after the label.
pub fn helper_refusal(stderr: &str) -> Option<&'static str> {
    let body = reset_detail(stderr);
    let code = body.strip_prefix("refused:")?.split(':').next()?;
    Some(match code {
        "not_allowlisted" => RESET_NOT_ALLOWLISTED,
        "no_session" => RESET_NO_SESSION,
        "not_app_target" => RESET_NOT_APP_TARGET,
        _ => return None,
    })
}

/// The helper's own words for a failed reset: the first line of its error,
/// after the wrapper's `tentanas-helper: iscsi_session_reset: ` head.
fn reset_detail(stderr: &str) -> &str {
    let line = stderr.trim().lines().next().unwrap_or("");
    line.split_once("iscsi_session_reset: ").map(|(_, rest)| rest).unwrap_or(line)
}

/// How long the core waits for the client to log back in after a reset, and
/// how often it looks (§L.7 item 5). Both outcomes are informational.
pub const RECONNECT_WAIT: Duration = Duration::from_secs(10);
const RECONNECT_POLL: Duration = Duration::from_millis(100);

/// Waits for a NEW session of `initiator` - a LIO Session ID other than
/// `before`, in `LOGGED_IN` - and answers the job-log line.
pub async fn await_reconnect(target: &TargetRow, initiator: &str, before: &str) -> String {
    await_reconnect_in(Path::new(block::TARGET_CONFIGFS), target, initiator, before, RECONNECT_WAIT).await
}

async fn await_reconnect_in(root: &Path, target: &TargetRow, initiator: &str, before: &str, wait: Duration) -> String {
    let started = std::time::Instant::now();
    let info_path = root
        .join("iscsi")
        .join(&target.wwn)
        .join("tpgt_1")
        .join("acls")
        .join(initiator)
        .join("info");
    loop {
        if let Ok(text) = std::fs::read_to_string(&info_path) {
            if let block::AclInfo::Active(s) = block::parse_acl_info(&text) {
                let key = s.session_id.map(|id| id.to_string()).unwrap_or_default();
                if s.state == "LOGGED_IN" && !key.is_empty() && key != before {
                    let secs = started.elapsed().as_secs_f64();
                    return format!("{initiator}: the client reconnected after {secs:.1} s");
                }
            }
        }
        if started.elapsed() >= wait {
            return format!(
                "{initiator}: the client did not reconnect within {} s - it keeps its access and \
                 may still log in later",
                wait.as_secs()
            );
        }
        tokio::time::sleep(RECONNECT_POLL).await;
    }
}

/// Runs "Rozłącz" (reset only) for one initiator of one iSCSI target.
/// Returns the job-log lines and the outcome; `Err` carries either a coded
/// refusal (the helper's TOCTOU answer, `refusal:…`) or why the reset failed.
///
/// A reset whose RE-CREATE failed has cut the initiator off: the target is
/// re-applied at once in the same job, and marked for the tick's apply sweep
/// if that fails too, so the ACL comes back without an admin.
///
/// The row is READ AGAIN inside the job, under the apply lock (critic wave
/// 12, MINOR 3): `requested` is the row as it was when the admin clicked, and
/// a CHAP secret changed since would otherwise re-create the ACL with the OLD
/// secret until the next apply - or an initiator revoked since would get its
/// ACL back. The refusals are checked again on the fresh row, coded.
pub async fn reset_session(
    db: &DbPool,
    cipher: &SettingsCipher,
    org_id: &str,
    requested: &TargetRow,
    initiator: &str,
    explicit: Option<&ElevationToken>,
) -> (Vec<String>, Result<()>) {
    reset_session_in(db, cipher, org_id, requested, initiator, explicit, Path::new(block::TARGET_CONFIGFS), RECONNECT_WAIT).await
}

async fn reset_session_in(
    db: &DbPool,
    cipher: &SettingsCipher,
    org_id: &str,
    requested: &TargetRow,
    initiator: &str,
    explicit: Option<&ElevationToken>,
    root: &Path,
    wait: Duration,
) -> (Vec<String>, Result<()>) {
    let mut log = Vec::new();
    let before = live_session_key_in(root, requested, initiator).unwrap_or_default();
    let guard = apply_lock().lock().await;
    let target = match store::target(db, org_id, &requested.target_id) {
        Ok(Some(row)) => row,
        Ok(None) => {
            return (
                log,
                Err(anyhow!(
                    "the target is gone - it was deleted since the request"
                )),
            )
        }
        Err(e) => return (log, Err(e)),
    };
    if let Some(code) = row_reset_refusal(&target, initiator) {
        return (log, Err(anyhow!("{code}")));
    }
    let target = &target;
    let outcome = reset_once(db, cipher, target, initiator, explicit, &mut log).await;
    drop(guard);
    if let Err(e) = outcome {
        let text = e.to_string();
        if let Some(code) = helper_refusal(&text) {
            return (log, Err(anyhow!("{code}")));
        }
        // Any other `refused:` head was decided before a single write - there
        // is nothing to repair.
        if reset_detail(&text).starts_with("refused:") {
            return (log, Err(anyhow!("{text}")));
        }
        // ANY failure that is not a coded refusal ends in a repair (critic
        // wave 12, MAJOR 3): `lost_access`, a drop that stopped half-way
        // (`reset_incomplete`), a channel timeout after the helper had started
        // writing, an error nobody foresaw. The apply is an idempotent
        // reconcile, so repairing a target that needed nothing costs a plan
        // with no removals - and skipping it could leave a client logged in
        // through an ACL that maps no LUN until the next mutation.
        {
            log.push(format!("{}: re-applying the target so {initiator} keeps its access", target.name));
            match apply_one_now(db, cipher, target, explicit).await {
                Ok(lines) => log.extend(lines),
                Err(e2) => {
                    note_apply_outcome(&target.target_id, false);
                    log.push(format!("{}: not re-applied ({e2}); the node retries on its next tick", target.name));
                }
            }
        }
        return (log, Err(anyhow!("{text}")));
    }
    // Outside the apply lock: the wait is up to ten seconds of reading one
    // configfs file, and no other target's apply has to queue behind it.
    log.push(await_reconnect_in(root, target, initiator, &before, wait).await);
    (log, Ok(()))
}

async fn reset_once(
    db: &DbPool,
    cipher: &SettingsCipher,
    target: &TargetRow,
    initiator: &str,
    explicit: Option<&ElevationToken>,
    log: &mut Vec<String>,
) -> Result<()> {
    let secrets = secrets(cipher, target)?;
    let spec = iscsi_spec(target, &secrets);
    block::validate_iscsi(&spec).map_err(|e| anyhow!("{}: {e}", target.name))?;
    // The spec carries the CHAP secrets the re-created ACL needs: stdin only,
    // dropped here, and what reaches the log is the helper's redacted render.
    let document = Zeroizing::new(serde_json::to_vec(&spec)?);
    let command = HelperCommand::IscsiSessionReset { initiator: initiator.to_string() };
    run(db, &command, Some(&document), explicit, log).await
}

/// Applies ONE target now under the apply lock - the repair after a reset
/// that lost an initiator's access.
async fn apply_one_now(
    db: &DbPool,
    cipher: &SettingsCipher,
    target: &TargetRow,
    explicit: Option<&ElevationToken>,
) -> Result<Vec<String>> {
    let _guard = apply_lock().lock().await;
    let mut log = Vec::new();
    let change = LostListeners::global().changing(&target.target_id);
    let outcome = apply_one(db, cipher, target, explicit, &mut log).await;
    drop(change);
    note_apply_outcome(&target.target_id, outcome.is_ok());
    outcome.map(|()| log)
}

// =============================================================================
// Protocol view
// =============================================================================

/// The row as the dashboard sees it. The two secret fields are `None` and the
/// two `*_set` booleans carry the only fact the UI needs: a secret exists.
pub fn to_protocol(target: &TargetRow, sessions: u32, sessions_known: bool) -> NasTarget {
    NasTarget {
        target_id: target.target_id.clone(),
        name: target.name.clone(),
        protocol: target.protocol.clone(),
        wwn: target.wwn.clone(),
        enabled: target.enabled,
        luns: target.luns.clone(),
        portals: target.portals.clone(),
        auth: NasTargetAuth {
            method: target.auth_method.clone(),
            username: target.auth_username.clone(),
            secret: None,
            mutual_username: target.auth_mutual_username.clone(),
            mutual_secret: None,
            secret_set: !target.auth_secret.is_empty(),
            mutual_secret_set: !target.auth_mutual_secret.is_empty(),
            dhchap_hash: target.dhchap_hash.clone(),
            dhchap_dhgroup: target.dhchap_dhgroup.clone(),
        },
        initiators: target.initiators.clone(),
        initiator_descriptions: target.initiator_descriptions.clone(),
        port_groups: target.port_groups.clone(),
        sessions,
        sessions_known,
        state: target.state.clone(),
        state_detail: target.state_detail.clone(),
        created_at: target.created_at.clone(),
        updated_at: target.updated_at.clone(),
        state_reasons: target.state_reasons.clone(),
        allowlist_mode: target.allowlisted(),
    }
}

/// The port group every new target starts with: one group, Active/Optimized.
/// A second path adds a second group later without touching the model (R8).
pub fn default_port_groups() -> Vec<NasTargetPortGroup> {
    vec![NasTargetPortGroup {
        group_id: 1,
        state: "optimized".to_string(),
        preferred: false,
    }]
}

/// The single LUN a target created by the wizard exports.
pub fn lun_for(
    protocol: &str,
    zvol: &str,
    size_bytes: u64,
    thin: bool,
    uuid: &str,
) -> NasTargetLun {
    NasTargetLun {
        // NVMe namespace ids start at 1, SCSI LUNs at 0.
        index: u32::from(protocol == "nvmet"),
        source: zvol.to_string(),
        device_path: device_path(zvol),
        size_bytes,
        thin,
        uuid: uuid.to_string(),
        group_id: 1,
        source_kind: "zvol".to_string(),
    }
}

/// What a `TargetUpdateRequest` is allowed to do to a row's portals.
///
/// THE rule behind the owner's drift decision (2026-09-04), extracted from the
/// handler so it can be tested: a portal's ADDRESS changes only when the
/// request says it means to.
///
///   * no portals asked for       → the row keeps exactly what it has. That is
///     every save that is not the wizard - pause/resume, the allowlist.
///   * `repick` → the address is re-derived from the node (`primary_address`),
///     which is the wizard's step 2 and the repair the drift alert asks for.
///     An interface with no bindable address is an error, not an empty string
///     that would become a portal on nothing.
///   * otherwise → each portal keeps the address the ROW holds for that
///     interface, so only the transport can change. An interface the row does
///     not already hold is a portal move without the intent, and it is refused
///     rather than silently dropped - a save that reports success for a change
///     it discarded is the failure this whole path was fixed for.
///
/// The request's own `address` field is never read in any branch: it comes
/// from a browser, and a portal pointed by a request is a raw disk pointed by
/// a request.
pub fn portals_for_update(
    protocol: &str,
    stored: &[NasTargetPortal],
    asked: &[NasTargetPortal],
    repick: bool,
    interfaces: &[NasBlockInterface],
) -> Result<Vec<NasTargetPortal>> {
    if asked.is_empty() {
        return Ok(stored.to_vec());
    }
    let mut out = Vec::with_capacity(asked.len());
    for p in asked {
        let address = if repick {
            if p.interface.is_empty() {
                String::new()
            } else {
                primary_address(interfaces, &p.interface).ok_or_else(|| {
                    anyhow!(
                        "'{}' is not an interface of this node with an address a portal can bind",
                        p.interface
                    )
                })?
            }
        } else {
            stored
                .iter()
                .find(|s| s.interface == p.interface)
                .map(|s| s.address.clone())
                .ok_or_else(|| {
                    anyhow!(
                        "the portal of a target moves only in the wizard, where the admin is shown \
                         which address it moves to - this request binds it to '{}' without \
                         asking for it",
                        if p.interface.is_empty() {
                            "every interface"
                        } else {
                            p.interface.as_str()
                        }
                    )
                })?
        };
        out.push(portal_for(protocol, &p.interface, &address, &p.transport));
    }
    Ok(out)
}

/// The portal a wizard choice becomes. An empty interface is the deliberate
/// "every interface" of §5.5(a), and it reaches the kernel as `0.0.0.0`.
pub fn portal_for(
    protocol: &str,
    interface: &str,
    address: &str,
    transport: &str,
) -> NasTargetPortal {
    NasTargetPortal {
        interface: interface.to_string(),
        address: if interface.is_empty() {
            "0.0.0.0".to_string()
        } else {
            address.to_string()
        },
        port: if protocol == "nvmet" {
            block::NVME_PORT
        } else {
            block::ISCSI_PORT
        },
        transport: transport.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::tentanas::NasTargetPortGroup;

    /// A throwaway directory tree that cleans itself up on `Drop` - the same
    /// shape as `block.rs`'s, and here for the same reason: a test that
    /// removes its tree only after the last assertion leaves the tree behind
    /// whenever it fails, which is exactly when someone is looking.
    struct TempTree(std::path::PathBuf);

    impl TempTree {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "tentanas-targets-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("temp tree");
            Self(path)
        }

        fn dir(&self, rel: &str) -> std::path::PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(&path).expect("dir");
            path
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The node as the target's portal expects it: storage0 holding 10.10.0.5.
    fn here() -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([("storage0".to_string(), vec!["10.10.0.5".to_string()])])
    }

    /// A node whose interfaces hold `addrs`, one interface per entry.
    fn node(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(name, addrs)| {
                (
                    name.to_string(),
                    addrs.iter().map(|a| a.to_string()).collect(),
                )
            })
            .collect()
    }

    fn caps() -> NasBlockCapabilities {
        NasBlockCapabilities {
            iscsi: true,
            nvmet: true,
            iser: true,
            nvme_rdma: true,
            dhchap: true,
            ..Default::default()
        }
    }

    fn target(protocol: &str) -> TargetRow {
        let nvme = protocol == "nvmet";
        TargetRow {
            target_id: "0191f2c0-0000-7000-8000-000000000001".into(),
            name: "vm-store".into(),
            protocol: protocol.into(),
            wwn: wwn_for(protocol, "helios", "vm-store"),
            enabled: true,
            luns: vec![lun_for(
                protocol,
                "tank/vm-store",
                2_199_023_255_552,
                true,
                "0191f2c0-0000-7000-8000-0000000000aa",
            )],
            portals: vec![portal_for(protocol, "storage0", "10.10.0.5", "tcp")],
            port_groups: default_port_groups(),
            initiators: Vec::new(),
            initiator_descriptions: Default::default(),
            auth_method: "none".into(),
            auth_username: String::new(),
            auth_secret: String::new(),
            auth_mutual_username: String::new(),
            auth_mutual_secret: String::new(),
            dhchap_hash: if nvme {
                "hmac(sha256)".into()
            } else {
                String::new()
            },
            dhchap_dhgroup: if nvme {
                "ffdhe2048".into()
            } else {
                String::new()
            },
            state: "active".into(),
            state_detail: String::new(),
            state_reasons: Vec::new(),
            created_at: "2026-09-03T12:00:00Z".into(),
            updated_at: "2026-09-03T12:00:00Z".into(),
            allowlist_mode: false,
            open_confirmed: false,
        }
    }

    fn chap(mut row: TargetRow) -> TargetRow {
        row.auth_method = "mutual-chap".into();
        row.auth_username = "vmware01".into();
        row.auth_secret = "encb:one".into();
        row.auth_mutual_username = "helios".into();
        row.auth_mutual_secret = "encb:two".into();
        row
    }

    #[test]
    fn the_rendered_iscsi_configuration_says_whether_chap_is_on() {
        let open = preview(&target("iscsi")).expect("preview");
        assert!(open.contains("/tpgt_1/param/AuthMethod = None\n"), "{open}");
        assert!(
            open.contains("/tpgt_1/attrib/authentication = 0\n"),
            "{open}"
        );
        // No allowlist -> LIO generates the ACL, which is what makes an
        // unauthenticated target open to whoever reaches the portal.
        assert!(
            open.contains("/tpgt_1/attrib/generate_node_acls = 1\n"),
            "{open}"
        );

        let secured = preview(&chap(target("iscsi"))).expect("preview");
        assert!(
            secured.contains("/tpgt_1/param/AuthMethod = CHAP\n"),
            "{secured}"
        );
        assert!(
            secured.contains("/tpgt_1/attrib/authentication = 1\n"),
            "{secured}"
        );
        assert!(
            secured.contains("/tpgt_1/auth/userid = vmware01\n"),
            "{secured}"
        );
        assert!(
            secured.contains("/tpgt_1/auth/userid_mutual = helios\n"),
            "{secured}"
        );
        // Mutual CHAP is the mutual PAIR and nothing else: LIO's
        // `authenticate_target` is CONFIGFS_ATTR_RO - measured on a node, the
        // write fails with EACCES even as root, and the kernel raises the flag
        // itself once `userid_mutual`/`password_mutual` are in. A plan that
        // carried it could never be applied at all.
        assert!(!secured.contains("authenticate_target"), "{secured}");
        // The preview is rendered from placeholders and redacted on top: no
        // secret can reach a screen or a log through it.
        assert!(secured.contains("password = ***"), "{secured}");
        assert!(!secured.contains("xxxxxxxxxxxx"), "{secured}");
        assert!(!secured.contains("encb:"), "{secured}");
    }

    #[test]
    fn the_rendered_nvmet_configuration_says_whether_dhchap_is_on() {
        let mut open = target("nvmet");
        open.portals = vec![portal_for("nvmet", "storage0", "10.10.0.5", "tcp")];
        let text = preview(&open).expect("preview");
        assert!(text.contains("/attr_allow_any_host = 1\n"), "{text}");
        assert!(
            text.contains("/namespaces/1/device_path = /dev/zvol/tank/vm-store\n"),
            "{text}"
        );
        assert!(text.contains("/addr_trtype = tcp\n"), "{text}");
        assert!(text.contains("/addr_traddr = 10.10.0.5\n"), "{text}");
        assert!(text.contains("/addr_trsvcid = 4420\n"), "{text}");

        let mut secured = target("nvmet");
        secured.auth_method = "dhchap-bidi".into();
        secured.auth_secret = "encb:one".into();
        secured.auth_mutual_secret = "encb:two".into();
        secured.initiators = vec!["nqn.2014-08.org.nvmexpress:uuid:1b4e28ba".into()];
        let text = preview(&secured).expect("preview");
        // Authentication forces the allowlist on: the keys live on the host
        // objects the allowlist is made of.
        assert!(text.contains("/attr_allow_any_host = 0\n"), "{text}");
        assert!(
            text.contains(
                "mkdir /sys/kernel/config/nvmet/hosts/nqn.2014-08.org.nvmexpress:uuid:1b4e28ba\n"
            ),
            "{text}"
        );
        assert!(text.contains("/dhchap_key = ***\n"), "{text}");
        assert!(text.contains("/dhchap_ctrl_key = ***\n"), "{text}");
        assert!(text.contains("/dhchap_hash = hmac(sha256)\n"), "{text}");
    }

    #[test]
    fn a_portal_binds_a_named_interface_and_every_interface_needs_a_decision() {
        let bound = target("iscsi");
        assert_eq!(bound.portals[0].address, "10.10.0.5");
        assert_eq!(bound.portals[0].interface, "storage0");
        assert!(validate_options(&bound, &[], &caps(), false).is_ok());

        // §5.5(a): 0.0.0.0 is possible and never the default.
        let mut every = target("iscsi");
        every.portals = vec![portal_for("iscsi", "", "", "tcp")];
        assert_eq!(every.portals[0].address, "0.0.0.0");
        let refused = validate_options(&every, &[], &caps(), false).expect_err("refused");
        assert!(refused.to_string().contains("0.0.0.0"), "{refused}");
        assert!(
            validate_options(&every, &[], &caps(), true).is_ok(),
            "confirmed is allowed"
        );
    }

    #[test]
    fn the_allowlist_is_applied_as_a_filter_and_is_never_the_authentication() {
        // An iSCSI target with an allowlist and no CHAP is legal - and the
        // rendered configfs shows exactly what that is worth: the ACL exists,
        // its credentials are CLEARED with LIO's own sentinel, AuthMethod is
        // None. A filter, not a login.
        let mut listed = target("iscsi");
        listed.initiators = vec!["iqn.1998-01.com.vmware:esx01".into()];
        assert!(validate_options(&listed, &[], &caps(), false).is_ok());
        let text = preview(&listed).expect("preview");
        assert!(
            text.contains("/tpgt_1/attrib/generate_node_acls = 0\n"),
            "{text}"
        );
        assert!(
            text.contains("/acls/iqn.1998-01.com.vmware:esx01/auth/userid = NULL\n"),
            "{text}"
        );
        assert!(text.contains("/tpgt_1/param/AuthMethod = None\n"), "{text}");
        // …and the target still reports why it is not safe, on every list.
        let (state, detail, _) = target_state(&listed, true, &|_| true, &here(), true);
        assert_eq!(state, "active");
        assert!(detail.contains("filter, not a login"), "{detail}");

        // With CHAP the same list carries credentials, and only then.
        let text = preview(&chap(listed)).expect("preview");
        assert!(
            text.contains("/acls/iqn.1998-01.com.vmware:esx01/auth/userid = vmware01\n"),
            "{text}"
        );
    }

    #[test]
    fn nvmet_authentication_requires_the_allowlist_because_the_keys_live_on_it() {
        let mut row = target("nvmet");
        row.auth_method = "dhchap".into();
        let refused = validate_options(&row, &[], &caps(), false).expect_err("refused");
        assert!(refused.to_string().contains("host objects"), "{refused}");
        row.initiators = vec!["nqn.2014-08.org.nvmexpress:uuid:1b4e28ba".into()];
        assert!(validate_options(&row, &[], &caps(), false).is_ok());

        // A kernel without CONFIG_NVME_TARGET_AUTH does not get the option at
        // all, and says why.
        let mut no_auth = caps();
        no_auth.dhchap = false;
        no_auth.dhchap_detail = "this kernel was built without CONFIG_NVME_TARGET_AUTH".into();
        let refused = validate_options(&row, &[], &no_auth, false).expect_err("refused");
        assert!(
            refused.to_string().contains("CONFIG_NVME_TARGET_AUTH"),
            "{refused}"
        );
    }

    #[test]
    fn a_transport_the_node_cannot_serve_is_refused_with_the_probe_s_own_reason() {
        let mut iser = target("iscsi");
        iser.portals = vec![portal_for("iscsi", "storage0", "10.10.0.5", "iser")];
        assert!(validate_options(&iser, &[], &caps(), false).is_ok());
        let mut no_rdma = caps();
        no_rdma.iser = false;
        no_rdma.rdma_detail = "no RDMA device under /sys/class/infiniband".into();
        let refused = validate_options(&iser, &[], &no_rdma, false).expect_err("refused");
        assert!(
            refused.to_string().contains("/sys/class/infiniband"),
            "{refused}"
        );

        let mut rdma = target("nvmet");
        rdma.portals = vec![portal_for("nvmet", "storage0", "10.10.0.5", "rdma")];
        assert!(validate_options(&rdma, &[], &caps(), false).is_ok());
        no_rdma.nvme_rdma = false;
        assert!(validate_options(&rdma, &[], &no_rdma, false).is_err());
        // A transport of the other protocol is not silently accepted.
        let mut wrong = target("nvmet");
        wrong.portals = vec![portal_for("nvmet", "storage0", "10.10.0.5", "iser")];
        assert!(validate_options(&wrong, &[], &caps(), false).is_err());
    }

    #[test]
    fn the_port_group_state_reaches_both_protocols_and_preferred_only_reaches_iscsi() {
        let mut scsi = target("iscsi");
        scsi.port_groups = vec![NasTargetPortGroup {
            group_id: 2,
            state: "non-optimized".into(),
            preferred: true,
        }];
        scsi.luns[0].group_id = 2;
        assert!(validate_options(&scsi, &[], &caps(), false).is_ok());
        let text = preview(&scsi).expect("preview");
        assert!(
            text.contains("/alua/tentanas_gp2/alua_access_state = 1\n"),
            "{text}"
        );
        assert!(
            text.contains("/alua/tentanas_gp2/preferred = 1\n"),
            "{text}"
        );

        let mut nvme = target("nvmet");
        nvme.port_groups = vec![NasTargetPortGroup {
            group_id: 2,
            state: "non-optimized".into(),
            preferred: false,
        }];
        nvme.luns[0].group_id = 2;
        let text = preview(&nvme).expect("preview");
        assert!(
            text.contains("/ana_groups/2/ana_state = non-optimized\n"),
            "{text}"
        );
        // ANA has no preferred bit, so asking for one is an error.
        nvme.port_groups[0].preferred = true;
        let refused = validate_options(&nvme, &[], &caps(), false).expect_err("refused");
        assert!(refused.to_string().contains("preferred"), "{refused}");
    }

    #[test]
    fn the_preview_wrapper_composes_the_two_configfs_roots_it_claims_to() {
        // `preview` is a two-line wrapper whose entire content is which roots
        // it hands `preview_in`. Every other preview test goes through the
        // wrapper against the build machine's real (empty) `/sys/kernel/config`
        // and would pass just as well with a typo in either constant - an
        // empty plan and no red anywhere. The one test with injected roots
        // calls `preview_in` and never sees them.
        assert_eq!(block::NVMET_CONFIGFS, "/sys/kernel/config/nvmet");
        assert_eq!(block::TARGET_CONFIGFS, "/sys/kernel/config/target");
        // …and the wrapper still renders through them: on this host nothing is
        // in configfs, so an nvmet target renders a first-install plan naming
        // those two roots and nothing else.
        let text = preview(&target("nvmet")).expect("preview");
        assert!(
            text.contains("mkdir /sys/kernel/config/nvmet/subsystems/"),
            "{text}"
        );
        let text = preview(&target("iscsi")).expect("preview");
        assert!(
            text.contains("mkdir /sys/kernel/config/target/iscsi/"),
            "{text}"
        );
    }

    // configfs is Linux-only and so is this fixture: symlinked host objects and
    // a key file readable by root alone.
    #[cfg(unix)]
    #[test]
    fn the_preview_says_what_it_cannot_know_instead_of_guessing() {
        // `preview` is what the detail window prints under "podgląd konfiguracji",
        // and it is where an admin looks when a target is in `error`. It runs
        // UNPRIVILEGED with placeholder credentials, so it cannot read a
        // `dhchap_key` that `Protect` has chmodded to 0600.
        //
        // It used to force every shared host to "agrees", which made the plan
        // state "already holds exactly this key" as a fact - on the one screen
        // whose whole job is to explain a conflict, saying the opposite of it.
        //
        // Reachable at all only because the configfs roots are injected now;
        // hard-coded, every `preview` test ran against the build machine's
        // empty `/sys/kernel/config` and this branch had no test.
        let tree = TempTree::new("preview-shared");
        let mut row = target("nvmet");
        row.auth_method = "dhchap".into();
        row.auth_secret = "encb:one".into();
        row.initiators = vec!["nqn.2014-08.org.nvmexpress:uuid:esx01".into()];
        let host = &row.initiators[0];

        // Two subsystems link one host object - the ordinary §6.1 topology.
        let ours = tree.dir(&format!("subsystems/{}/allowed_hosts", row.wwn));
        let theirs = tree.dir("subsystems/nqn.2026-09.local.tentaflow:helios.vm-b/allowed_hosts");
        // The object as CONFIGFS presents one: all four attribute files
        // (obs. 48), the two non-key ones already at their defaults (obs. 53).
        // A host directory carrying `dhchap_key` alone is a shape the kernel
        // never produces, and building one here would have exercised a
        // comparison path that cannot occur on a real node.
        std::fs::create_dir_all(tree.0.join("hosts").join(host)).expect("host");
        for (name, value) in [
            ("dhchap_key", "DHHC-1:00:zzzz+/=:\n"),
            ("dhchap_ctrl_key", "\n"),
            ("dhchap_hash", "hmac(sha256)\n"),
            ("dhchap_dhgroup", "null\n"),
        ] {
            std::fs::write(tree.0.join("hosts").join(host).join(name), value).expect("attribute");
        }
        for dir in [&ours, &theirs] {
            std::os::unix::fs::symlink(tree.0.join("hosts").join(host), dir.join(host))
                .expect("link");
        }

        use std::os::unix::fs::PermissionsExt;
        let key = tree.0.join("hosts").join(host).join("dhchap_key");
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let readable_anyway = std::fs::read_to_string(&key).is_ok();

        let rendered = preview_in(&row, &tree.0, &tree.0);
        if readable_anyway {
            // Running as root, which the core never is in production. The
            // comparison is then real: the placeholder key differs from the
            // stored one, so the honest answer is the same refusal the apply
            // would give, and it arrives as an error rather than as a plan.
            let refused = rendered.expect_err("a real difference is a refusal");
            assert!(
                refused.to_string().contains("DH-HMAC-CHAP settings"),
                "{refused}"
            );
        } else {
            let text = rendered.expect("an unreadable host still renders");
            // The claim it must never make: it never read the key.
            assert!(!text.contains("already holds exactly"), "{text}");
            assert!(text.contains("readable only by root"), "{text}");
            assert!(
                text.contains("the node decides that when it applies"),
                "{text}"
            );
            // And it does not pretend the object needs writing either.
            // `= ***`, not `= `: `protect …/dhchap_key = 0600` contains the
            // looser form, so the loose assertion passes for any plan at all.
            assert!(
                !text.contains(&format!("/hosts/{host}/dhchap_key = ***")),
                "{text}"
            );
        }
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).expect("chmod back");
    }

    #[test]
    fn two_nvmet_targets_may_not_disagree_about_a_host_they_share() {
        // nvmet's host object is NODE-WIDE and carries the DH-HMAC-CHAP
        // settings. `block::host_verdict` is THE authority on it and judges
        // against the kernel; this is the part of the same question the
        // DATABASE can answer, asked before the zvol is created instead of
        // after.
        //
        // Strict subset, and that is the property being asserted here - not
        // stated in a doc-comment and left unchecked, which is how it came to
        // be false in three different ways.
        let esx = "nqn.2014-08.org.nvmexpress:uuid:esx01";
        let mut authenticated = target("nvmet");
        authenticated.auth_method = "dhchap".into();
        authenticated.auth_secret = "encb:one".into();
        authenticated.initiators = vec![esx.to_string()];

        let mut open = target("nvmet");
        open.target_id = "0191f2c0-0000-7000-8000-0000000000c1".into();
        open.name = "scratch".into();
        open.wwn = wwn_for("nvmet", "helios", "scratch");
        open.auth_method = "none".into();
        open.initiators = vec![esx.to_string()];

        // The sibling is LIVE unless a case says otherwise: the whole rule
        // turns on that, and on a build machine nothing is ever in configfs.
        let live = |_: &TargetRow| true;
        let check =
            |row: &TargetRow, siblings: &[TargetRow], in_kernel: &dyn Fn(&TargetRow) -> bool| {
                validate_options_with(row, siblings, &caps(), false, in_kernel)
            };

        // Alone, each is a perfectly legal target: an allowlist without a key
        // is a filter, not a login (§5.5).
        assert!(check(&authenticated, &[], &live).is_ok());
        assert!(check(&open, &[], &live).is_ok());

        // Together they disagree about one kernel object, in both directions.
        let refused =
            check(&open, std::slice::from_ref(&authenticated), &live).expect_err("refused");
        assert!(refused.to_string().contains(esx), "{refused}");
        assert!(refused.to_string().contains("vm-store"), "{refused}");
        assert!(
            check(&authenticated, std::slice::from_ref(&open), &live).is_err(),
            "and the same pair the other way round"
        );

        // Case is not a way out: this check runs BEFORE the catalog's own
        // NQN-shape rule, so the message has to be THIS one.
        let mut shouting = open.clone();
        shouting.initiators = vec![esx.to_uppercase()];
        let refused =
            check(&shouting, std::slice::from_ref(&authenticated), &live).expect_err("refused");
        assert!(
            refused.to_string().contains("shared by the whole node"),
            "{refused}"
        );

        // ---- the SUBSET property, which the doc-comment used to assert and
        // the code used to break in three separate ways ----

        // (1) A sibling whose object is NOT in the kernel. Disabled, frozen,
        // never applied - the node answers `Sole` and takes the save, so this
        // must too. It used to refuse.
        assert!(
            check(&open, std::slice::from_ref(&authenticated), &|_| false).is_ok(),
            "a sibling that holds no host object cannot disagree about one"
        );

        // (2) An imported `dhchap` row with no secret yet (§5.8). The catalog
        // refuses to render it, so it never creates a host object either - and
        // refusing the OTHER target because of it left the admin with a
        // message about an object that does not exist and no way out of it.
        let mut imported = authenticated.clone();
        imported.auth_secret = String::new();
        assert!(
            check(&open, std::slice::from_ref(&imported), &live).is_ok(),
            "a row that cannot be applied cannot own the object"
        );
        // …and once the admin retypes the key, the conflict is real again.
        assert!(check(&open, std::slice::from_ref(&authenticated), &live).is_err());

        // (3) Same method: the keys may still differ, and the core cannot
        // tell - ciphertext is bound to each target id, so equal plaintexts
        // are unequal strings. That case belongs to the node.
        let mut same = open.clone();
        same.auth_method = "dhchap".into();
        same.auth_secret = "encb:two".into();
        assert!(check(&same, std::slice::from_ref(&authenticated), &live).is_ok());

        // A different host NQN - no shared object at all:
        let mut elsewhere = open.clone();
        elsewhere.initiators = vec!["nqn.2014-08.org.nvmexpress:uuid:esx02".into()];
        assert!(check(&elsewhere, std::slice::from_ref(&authenticated), &live).is_ok());
        // An iSCSI neighbour: its allowlist is IQNs on a TPG, not a host
        // object, so it shares nothing.
        let mut iscsi_neighbour = authenticated.clone();
        iscsi_neighbour.protocol = "iscsi".into();
        iscsi_neighbour.auth_method = "chap".into();
        assert!(check(&open, std::slice::from_ref(&iscsi_neighbour), &live).is_ok());
        // …and the row itself is never its own neighbour, which is what makes
        // this survive an EDIT that changes nothing about the allowlist.
        assert!(check(&open, std::slice::from_ref(&open), &live).is_ok());
    }

    #[test]
    fn a_node_whose_modules_are_not_loaded_yet_can_still_serve_after_a_reboot() {
        // THE cold-boot loop, pinned as a pure decision so it holds on any
        // host. §3.4 forbids `target.service`, so after a reboot nothing has
        // loaded `target_core_mod` and `/sys/kernel/config/target` is absent.
        // The verdict used to ask exactly that question, judge every row
        // `Remove`, and skip the applying loop - which is the ONLY place
        // `BlockModulesLoad` is ever called. The modules loaded only once the
        // modules were loaded, so nothing ever came back and the restore loop
        // reported success over an empty apply.
        assert!(
            can_serve(false, 0),
            "a cold boot with the modules present can serve"
        );
        assert!(
            can_serve(true, 2),
            "a loaded tree can serve whatever the module tree says"
        );
        assert!(
            !can_serve(false, 1),
            "a kernel that has no such module cannot"
        );

        // The verdict against BOTH answers, on any host. Deriving the expected
        // value from the same production call the code makes is a tautology -
        // it passes whatever `kernel_support` returns, including "no" for a
        // node that can serve perfectly well. So the predicate is injected with
        // each answer in turn and the verdict is asserted against a constant.
        for protocol in ["iscsi", "nvmet"] {
            let mut row = target("iscsi");
            row.protocol = protocol.to_string();
            let (state, detail, verdict) = target_state(&row, true, &|_| false, &here(), false);
            assert_eq!(
                verdict,
                Disposition::Remove,
                "a node that cannot serve it takes it out"
            );
            assert_eq!(state, "error");
            assert!(detail.contains("not available on this node"), "{detail}");
            // Can serve, not in the kernel yet: appliable and honest about it.
            let (state, _, verdict) = target_state(&row, true, &|_| true, &here(), false);
            assert_eq!((state, verdict), ("pending", Disposition::Apply));
            // Can serve, and serving: the only green state there is.
            let (state, _, verdict) = target_state(&row, true, &|_| true, &here(), true);
            assert_eq!((state, verdict), ("active", Disposition::Apply));
        }

        // And the REAL predicate is what the callers pass. The injection is
        // why the cold-boot loop went unseen for a round, so the two have to
        // agree on every input this test can produce - including the one that
        // used to differ, a protocol whose configfs tree is absent.
        for protocol in ["iscsi", "nvmet", "not-a-protocol"] {
            assert_eq!(kernel_can_serve(protocol), kernel_support(protocol).0);
        }
        // A name that is not a block protocol is never "supported", whatever
        // this host's configfs happens to contain - the check that stops an
        // empty module list reading as "nothing is missing".
        assert!(!kernel_can_serve("not-a-protocol"));

        // The one host-dependent implication worth stating: a tree that is
        // there is a node that can serve. On a host without it this says
        // nothing, and that is fine - the decision itself is pinned above.
        for protocol in ["iscsi", "nvmet"] {
            if configfs_present(protocol) {
                let (support, detail) = kernel_support(protocol);
                assert!(support, "{protocol}: configfs is there but {detail}");
            }
        }
    }

    #[test]
    fn state_reports_the_reason_a_target_is_not_exported() {
        let row = target("iscsi");
        let here = here();
        let mut off = row.clone();
        off.enabled = false;
        // A disabled target and a node with no LIO both LEAVE the kernel: the
        // row no longer describes what would be served.
        assert_eq!(
            target_state(&off, true, &|_| true, &here, true),
            ("disabled", CodedText::default(), Disposition::Remove)
        );
        assert_eq!(
            target_state(&row, true, &|_| false, &here, true),
            (
                "error",
                CodedText::new(
                    "target_kernel_missing",
                    &[("protocol", "iscsi".to_string())],
                    "the LIO kernel target is not available on this node"
                ),
                Disposition::Remove
            )
        );
        let (state, detail, verdict) = target_state(&row, false, &|_| true, &here, true);
        assert_eq!((state, verdict), ("error", Disposition::Remove));
        assert!(detail.contains("backing volume"), "{detail}");
        // The kernel binds an ADDRESS, not a netdev, so an interface that
        // moved is REPORTED - and reported is all it is (owner decision
        // 2026-09-04): the target is neither re-bound onto whatever address
        // turned up nor torn out from under a client that is writing to it.
        let readdressed = node(&[("storage0", &["192.168.1.5"])]);
        let (state, detail, verdict) = target_state(&row, true, &|_| true, &readdressed, true);
        assert_eq!((state, verdict), ("error", Disposition::Freeze));
        assert!(
            detail.contains("192.168.1.5") && detail.contains("storage0"),
            "{detail}"
        );
        assert!(
            detail.contains("10.10.0.5"),
            "the sentence names the portal that went missing: {detail}"
        );
        assert!(
            detail.contains("no interface of this node has that address"),
            "{detail}"
        );
        let (state, detail, verdict) = target_state(
            &row,
            true,
            &|_| true,
            &node(&[("lan0", &["192.168.1.5"])]),
            true,
        );
        assert_eq!((state, verdict), ("error", Disposition::Freeze));
        assert!(detail.contains("gone from this node"), "{detail}");
    }

    #[test]
    fn a_save_moves_a_portal_only_when_the_request_asks_to_move_it() {
        // The rule the owner's drift decision rests on, tested where it lives
        // rather than only in the handler that calls it - the handler needs a
        // whole request context, which is why this branch had no test at all
        // and why the plan's description of it was unverifiable.
        let aliased = vec![
            NasBlockInterface {
                name: "storage0".into(),
                address: "10.10.0.5".into(),
                supported: true,
                ..Default::default()
            },
            NasBlockInterface {
                name: "storage0".into(),
                address: "10.10.0.9".into(),
                supported: true,
                ..Default::default()
            },
        ];
        // The row sits on the SECOND address - healthy, not drift.
        let stored = vec![portal_for("iscsi", "storage0", "10.10.0.9", "tcp")];

        // 1. Nothing asked for: the row keeps exactly what it has. This is
        //    pause/resume and the allowlist, which send no portals at all.
        let kept = portals_for_update("iscsi", &stored, &[], false, &aliased).expect("kept");
        assert_eq!(kept, stored);

        // 2. A transport change with no re-pick intent keeps the ADDRESS and
        //    takes the transport: iSER is not a different place to listen.
        let asked = vec![portal_for("iscsi", "storage0", "ignored-by-design", "iser")];
        let changed = portals_for_update("iscsi", &stored, &asked, false, &aliased).expect("ok");
        assert_eq!(
            changed[0].address, "10.10.0.9",
            "the alias is not collapsed"
        );
        assert_eq!(changed[0].transport, "iser");

        // 3. WITH the intent the address is re-derived from the node - the
        //    wizard's re-pick, which is what the drift alert asks for.
        let moved = portals_for_update("iscsi", &stored, &asked, true, &aliased).expect("ok");
        assert_eq!(moved[0].address, "10.10.0.5");

        // 4. Binding another interface without the intent is REFUSED, not
        //    quietly ignored: a save that reports success for a change it threw
        //    away is the failure this path exists to prevent.
        let elsewhere = vec![portal_for("iscsi", "lan0", "", "tcp")];
        let refused =
            portals_for_update("iscsi", &stored, &elsewhere, false, &aliased).expect_err("refused");
        assert!(
            refused.to_string().contains("only in the wizard"),
            "{refused}"
        );

        // 5. And an interface with no address a portal can bind is an error
        //    even WITH the intent - never an empty address, which would become
        //    a portal on nothing.
        let ipv6 = vec![NasBlockInterface {
            name: "lan0".into(),
            address: "fe80::1".into(),
            supported: false,
            ..Default::default()
        }];
        let refused =
            portals_for_update("iscsi", &stored, &elsewhere, true, &ipv6).expect_err("refused");
        assert!(
            refused.to_string().contains("a portal can bind"),
            "{refused}"
        );

        // 6. The deliberate every-interface portal survives a re-pick as
        //    `0.0.0.0` rather than as an empty address.
        let all = vec![portal_for("iscsi", "", "", "tcp")];
        let every = portals_for_update("iscsi", &stored, &all, true, &aliased).expect("ok");
        assert_eq!(every[0].address, "0.0.0.0");
    }

    #[test]
    fn one_interface_has_one_definition_of_its_address_and_an_alias_never_moves_a_live_portal() {
        // The bug two definitions made possible: `target_state` compared a
        // portal against ALL of an interface's addresses (so a target bound to
        // a secondary one was correctly NOT drifting), while the update
        // handler took the FIRST address of the first matching entry. An
        // interface holding both, saved for any reason at all - pause, resume,
        // the allowlist - had its portal rewritten onto the sibling address,
        // and the prune then `rmdir`-ed the live one underneath every
        // initiator logged in on it.
        let aliased = vec![
            NasBlockInterface {
                name: "storage0".into(),
                address: "10.10.0.5".into(),
                supported: true,
                ..Default::default()
            },
            NasBlockInterface {
                name: "storage0".into(),
                address: "10.10.0.9".into(),
                supported: true,
                ..Default::default()
            },
            // IPv6 is listed for the picker and is not bindable by this slice,
            // so it is not one of the interface's addresses as far as a portal
            // is concerned - an empty address would be a portal on nothing.
            NasBlockInterface {
                name: "lan0".into(),
                address: "fe80::1".into(),
                supported: false,
                ..Default::default()
            },
        ];
        assert_eq!(
            bindable_addresses(&aliased, "storage0"),
            ["10.10.0.5", "10.10.0.9"]
        );
        assert_eq!(
            primary_address(&aliased, "storage0").as_deref(),
            Some("10.10.0.5")
        );
        assert!(bindable_addresses(&aliased, "lan0").is_empty());
        assert_eq!(primary_address(&aliased, "lan0"), None);

        // The drift check and the picker now read the same list, so a target
        // on the SECONDARY address is healthy - and stays on it, because
        // nothing outside the wizard recomputes the address at all.
        let mut secondary = target("iscsi");
        secondary.portals[0].address = "10.10.0.9".into();
        let addresses = node(&[("storage0", &["10.10.0.5", "10.10.0.9"])]);
        let (state, _, verdict) = target_state(&secondary, true, &|_| true, &addresses, true);
        assert_eq!((state, verdict), ("active", Disposition::Apply));
    }

    #[test]
    fn a_portal_address_that_walked_to_another_nic_says_which_one() {
        // The dangerous shape of drift: the kernel binds an ADDRESS, so when
        // the address itself migrates the export keeps serving - on an
        // interface nobody picked for it, quite possibly the LAN. The app
        // still does not act (that is the owner's decision), so the sentence
        // is the whole safety net and it has to name the interface.
        let row = target("iscsi");
        let walked = node(&[
            ("storage0", &["10.10.9.9"]),
            ("lan0", &["10.10.0.5", "192.168.1.5"]),
        ]);
        let (state, detail, verdict) = target_state(&row, true, &|_| true, &walked, true);
        assert_eq!((state, verdict), ("error", Disposition::Freeze));
        assert!(detail.contains("moved to lan0"), "{detail}");
        assert!(detail.contains("reachable there"), "{detail}");
        // And the interface it left is still named with what it holds now.
        assert!(detail.contains("storage0 now has 10.10.9.9"), "{detail}");

        // …but "the export is reachable there" is a claim about what this node
        // SERVES, and after a reboot configfs is empty and the freeze keeps it
        // that way. Telling an admin a raw disk is exposed on a NIC that is
        // serving nothing is the same class of lie as a measured zero.
        let (state, detail, verdict) = target_state(&row, true, &|_| true, &walked, false);
        assert_eq!((state, verdict), ("error", Disposition::Freeze));
        assert!(detail.contains("moved to lan0"), "{detail}");
        assert!(!detail.contains("reachable there"), "{detail}");
        assert!(detail.contains("not in the kernel"), "{detail}");

        // Wave 6: the same facts as a code, which the drift card (N19b)
        // words in the reader's language.
        let [drift] = detail.reasons.as_slice() else { panic!("one code: {:?}", detail.reasons) };
        assert_eq!(drift.code, "target_portal_moved");
        let param = |k: &str| drift.params.get(k).map(String::as_str);
        assert_eq!(
            (param("address"), param("interface"), param("current"), param("elsewhere"), param("in_kernel")),
            (Some("10.10.0.5"), Some("storage0"), Some("10.10.9.9"), Some("lan0"), Some("false"))
        );
    }

    /// Wave-6 critic MAJOR 2: an interface that is THERE with no address
    /// (link down, DHCP lease lost) is not an interface that is gone - the
    /// two are separate codes, and neither sentence claims the other.
    #[test]
    fn an_interface_without_an_address_is_not_a_missing_interface() {
        let row = target("iscsi");
        let param = |d: &CodedText, k: &str| d.reasons[0].params.get(k).cloned();
        let bare = node(&[("storage0", &[]), ("lan0", &["192.168.1.5"])]);
        let (state, detail, verdict) = target_state(&row, true, &|_| true, &bare, false);
        assert_eq!((state, verdict), ("error", Disposition::Freeze));
        assert_eq!(param(&detail, "interface_state").as_deref(), Some("no_address"));
        assert_eq!(param(&detail, "current"), None, "no empty list of addresses");
        assert!(detail.contains("storage0 is there but has no address"), "{detail}");
        assert!(!detail.contains("gone"), "{detail}");

        let gone = node(&[("lan0", &["192.168.1.5"])]);
        let (_, detail, _) = target_state(&row, true, &|_| true, &gone, false);
        assert_eq!(param(&detail, "interface_state").as_deref(), Some("missing"));
        assert!(detail.contains("interface storage0 is gone"), "{detail}");

        let moved = node(&[("storage0", &["10.10.9.9"]), ("lan0", &["192.168.1.5"])]);
        let (_, detail, _) = target_state(&row, true, &|_| true, &moved, false);
        assert_eq!(param(&detail, "interface_state").as_deref(), Some("addressed"));
        assert_eq!(param(&detail, "current").as_deref(), Some("10.10.9.9"));
    }

    /// Wave 6: the other state sentences as codes, joined the way the
    /// sentences are.
    #[test]
    fn the_target_state_detail_is_coded() {
        let row = target("iscsi");
        let codes = |d: &CodedText| d.reasons.iter().map(|r| r.code.clone()).collect::<Vec<_>>();
        let (state, pending, _) = target_state(&row, true, &|_| true, &here(), false);
        assert_eq!(state, "pending");
        assert_eq!(codes(&pending), vec!["target_not_exported", "target_no_auth"], "{pending}");
        assert_eq!(pending.text.matches(" · ").count(), 1, "{pending}");
        let (_, active, _) = target_state(&row, true, &|_| true, &here(), true);
        assert_eq!(codes(&active), vec!["target_no_auth"]);
        let (_, gone, _) = target_state(&row, false, &|_| true, &here(), true);
        assert_eq!(codes(&gone), vec!["target_volume_missing"]);
        let mut chap = row.clone();
        chap.auth_method = "chap".to_string();
        assert!(target_state(&chap, true, &|_| true, &here(), true).1.reasons.is_empty());
        // An imported row keeps the codes it arrived with while it stays off.
        let mut imported = row.clone();
        imported.enabled = false;
        imported.state = "disabled".to_string();
        imported.state_detail = "the authentication secret has to be entered again after an import".to_string();
        imported.state_reasons = vec![crate::tentanas::disks::coded_reason("import_secret_needed", &[])];
        assert_eq!(codes(&target_state(&imported, true, &|_| true, &here(), true).1), vec!["import_secret_needed"]);
    }

    /// The wizard tells "taken by another organisation" from a target name
    /// by comparing against its own copy of `EXPORTED_BY_OTHER_ORG`; a
    /// divergence would print `*` as the name of the target holding the zvol.
    #[test]
    fn the_wizard_knows_the_other_organisation_marker() {
        let js = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/www/js/modules/tentanas/target-wizard.js"
        ))
        .expect("the wizard source is part of this crate");
        assert!(
            js.contains(&format!("export const VOLUME_TAKEN_BY_OTHER_ORG = '{EXPORTED_BY_OTHER_ORG}';")),
            "target-wizard.js must declare VOLUME_TAKEN_BY_OTHER_ORG = '{EXPORTED_BY_OTHER_ORG}'"
        );
        assert!(!name_valid(EXPORTED_BY_OTHER_ORG));
    }

    #[test]
    fn the_wizard_previews_the_wwn_with_this_module_s_own_naming_authority() {
        // The step-3 preview of a target that does not exist yet has to build
        // the IQN in the browser, so `target-wizard.js` carries a copy of this
        // constant. Nothing else checks the two against each other, and a
        // divergence would make the wizard show an IQN the node never creates.
        let js = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/www/js/modules/tentanas/target-wizard.js"
        ))
        .expect("the wizard source is part of this crate");
        assert!(
            js.contains(&format!("export const WWN_AUTHORITY = '{WWN_AUTHORITY}';")),
            "target-wizard.js must declare WWN_AUTHORITY = '{WWN_AUTHORITY}'"
        );
        assert!(
            js.contains("`${prefix}.${WWN_AUTHORITY}:${host}.${state.name}`"),
            "the preview must be built from that constant, not from a literal"
        );
        // The HOST segment is not derived in the browser at all: the preview
        // prints the node's own `wwn_host` (sent in the block capabilities),
        // so the one sanitiser below is the only one there is.
        assert!(
            js.contains("caps?.wwnHost"),
            "the preview must read the node's own wwnHost, not derive a host segment"
        );
        assert_eq!(
            wwn_for("iscsi", "Helios_02.lan", "vm-store"),
            format!("iqn.{WWN_AUTHORITY}:{}.vm-store", wwn_host("Helios_02.lan"))
        );
        assert_eq!(
            wwn_for("nvmet", "Helios_02.lan", "vm-store"),
            format!("nqn.{WWN_AUTHORITY}:{}.vm-store", wwn_host("Helios_02.lan"))
        );
    }

    #[test]
    fn the_wwn_host_the_wizard_previews_is_the_segment_wwn_for_uses() {
        assert_eq!(wwn_host("Helios_02.lan"), "helios02lan");
        assert_eq!(wwn_host("orion"), "orion");
        // Nothing an IQN may carry: empty, which `target_create` refuses and
        // the wizard shows as a placeholder - never `iqn.…:.name`.
        assert_eq!(wwn_host(""), "");
        assert_eq!(wwn_host("___..."), "");
        // The hyphen and digits survive; anything outside ASCII does not,
        // because an IQN naming authority may not carry it.
        assert_eq!(wwn_host("NAS-07"), "nas-07");
        assert_eq!(wwn_host("Łódź-nas"), "d-nas");
        // Whatever the hostname, the segment `wwn_for` publishes is exactly
        // the one the wizard is sent - so the preview cannot disagree with
        // the object the node creates.
        for host in ["Helios_02.lan", "orion", "NAS-07", "Łódź-nas", "a.b.c"] {
            let segment = wwn_host(host);
            assert_eq!(wwn_for("iscsi", host, "vm"), format!("iqn.{WWN_AUTHORITY}:{segment}.vm"));
            assert_eq!(wwn_for("nvmet", host, "vm"), format!("nqn.{WWN_AUTHORITY}:{segment}.vm"));
        }
        // And the capability set fills `wwn_host` through this same function
        // from the node's hostname. Read from the source rather than by
        // calling `capabilities`, which probes /sys, /proc and the network of
        // whatever machine runs the tests.
        let source = include_str!("targets.rs");
        let body = source
            .split("pub fn capabilities(")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("capabilities is defined in this file");
        assert!(
            body.contains("wwn_host: wwn_host(&super::config_io::hostname()),"),
            "capabilities must send the segment wwn_for uses, computed by wwn_host"
        );
    }

    #[test]
    fn the_view_answers_that_a_secret_exists_and_never_what_it_is() {
        let view = to_protocol(&chap(target("iscsi")), 3, true);
        assert!(view.auth.secret_set && view.auth.mutual_secret_set);
        assert!(view.auth.secret.is_none() && view.auth.mutual_secret.is_none());
        assert_eq!(view.auth.username, "vmware01");
        assert_eq!(view.sessions, 3);
        assert!(view.sessions_known);
        assert_eq!(view.port_groups, default_port_groups());
        let text = format!("{view:?}");
        assert!(!text.contains("encb:one"), "{text}");
    }

    #[test]
    fn the_wwn_is_derived_from_the_node_and_the_name_and_survives_the_name_rules() {
        assert_eq!(
            wwn_for("iscsi", "helios", "vm-store"),
            "iqn.2026-09.local.tentaflow:helios.vm-store"
        );
        assert_eq!(
            wwn_for("nvmet", "helios", "scratch"),
            "nqn.2026-09.local.tentaflow:helios.scratch"
        );
        // A node name with characters an IQN may not carry is filtered, not
        // rejected: the admin does not choose the hostname here.
        assert_eq!(
            wwn_for("iscsi", "Helios_02.lan", "x"),
            "iqn.2026-09.local.tentaflow:helios02lan.x"
        );
        assert!(name_valid("vm-store2"));
        assert!(name_valid("vm.store"));
        assert!(!name_valid("VM-Store"));
        assert!(!name_valid("2fast"));
        assert!(!name_valid("vm store"));
        assert!(!name_valid("vm/store"));
        assert!(!name_valid(""));
        assert!(!name_valid(&"a".repeat(NAME_MAX + 1)));
    }

    #[test]
    fn a_zvol_already_exported_is_named_with_the_target_that_holds_it() {
        let datasets = vec![
            NasDataset {
                name: "tank/vm-store".into(),
                kind: "volume".into(),
                volsize_bytes: Some(2_199_023_255_552),
                thin: true,
                ..Default::default()
            },
            NasDataset {
                name: "tank/wolny".into(),
                kind: "volume".into(),
                volsize_bytes: Some(1_073_741_824),
                thin: false,
                ..Default::default()
            },
            NasDataset {
                name: "tank/projekty".into(),
                kind: "filesystem".into(),
                ..Default::default()
            },
        ];
        let list = volumes(&datasets, &[target("iscsi")]);
        // A filesystem is not a block source.
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "tank/vm-store");
        assert_eq!(list[0].exported_by, "vm-store");
        assert_eq!(list[0].device_path, "/dev/zvol/tank/vm-store");
        assert_eq!(list[0].pool, "tank");
        assert_eq!(list[1].exported_by, "");
    }

    /// Another organisation's target stays in every node-wide check but is
    /// never NAMED to the asking one (migration 20): its zvol shows as taken
    /// with the no-name marker, and a host-NQN collision with it is refused
    /// with a sentence that does not say whose target collides.
    #[test]
    fn another_orgs_target_still_counts_but_is_never_named() {
        let mut ours = target("nvmet");
        ours.target_id = "t-a".into();
        ours.name = "vm-a".into();
        ours.auth_method = "none".into();
        ours.luns[0].source = "tank/vm-a".into();
        ours.initiators = vec!["nqn.2014-08.org.nvmexpress:uuid:shared-host".into()];
        let mut theirs = target("nvmet");
        theirs.target_id = "t-b".into();
        theirs.name = "ksiegowosc-vm".into();
        theirs.auth_method = "dhchap".into();
        theirs.auth_secret = "encb:ciphertext".into();
        theirs.initiators = ours.initiators.clone();
        let owners: std::collections::HashMap<String, String> =
            [("t-a", "org-a"), ("t-b", "org-b")].map(|(t, o)| (t.to_string(), o.to_string())).into();

        let seen = seen_by(vec![ours.clone(), theirs.clone()], &owners, "org-a");
        assert_eq!(seen[0].name, "vm-a");
        assert_eq!(seen[1].name, OTHER_ORG_TARGET);
        assert_eq!(seen[1].wwn, theirs.wwn, "the kernel object is still recognised");
        assert!(!name_valid(OTHER_ORG_TARGET), "the marker can never be a real name");
        // No owner known is nobody's to name either.
        assert_eq!(seen_by(vec![theirs.clone()], &Default::default(), "org-a")[0].name, OTHER_ORG_TARGET);

        let datasets = vec![NasDataset {
            name: theirs.luns[0].source.clone(),
            kind: "volume".into(),
            ..Default::default()
        }];
        let list = volumes(&datasets, &seen);
        assert_eq!(list[0].exported_by, EXPORTED_BY_OTHER_ORG);

        let err = host_allowlist_conflict(&ours, &seen, &|_| true).expect_err("the host object collides");
        let text = err.to_string();
        assert!(!text.contains("ksiegowosc-vm"), "{text}");
        assert!(text.contains(OTHER_ORG_TARGET), "{text}");
    }

    #[test]
    fn the_default_route_interface_is_the_one_marked_shared() {
        // Two routes on one interface, one of them the default; a second
        // interface with a route that is not.
        let text = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                    lan0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\n\
                    storage0\t000AA8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\n";
        assert_eq!(parse_default_route(text), Some("lan0".to_string()));
        // A node with no default route has no shared interface at all.
        let none = "Iface\tDestination\tGateway \tFlags\n\
                    storage0\t000AA8C0\t00000000\t0001\n";
        assert_eq!(parse_default_route(none), None);
        assert_eq!(parse_default_route(""), None);
    }

    #[test]
    fn the_lun_index_follows_the_protocol_and_the_backstore_name_is_derived_from_it() {
        assert_eq!(lun_for("iscsi", "tank/x", 1, true, "u").index, 0);
        assert_eq!(lun_for("nvmet", "tank/x", 1, true, "u").index, 1);
        // The backstore object name is a configfs directory, so the dots and
        // dashes of a target name become underscores.
        let mut row = target("iscsi");
        row.name = "vm-store.2".into();
        assert_eq!(lun_specs(&row)[0].name, "tentanas_vm_store_2_lun0");
    }

    #[test]
    fn sessions_come_from_lio_and_nvmet_reports_none_rather_than_a_number_it_cannot_know() {
        let text = "iqn.1998-01.com.vmware:esx01\niqn.1998-01.com.vmware:esx02\n\n";
        let parsed = parse_dynamic_sessions(text);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].client, "iqn.1998-01.com.vmware:esx01");
        // NVMe-oF sessions do not live in configfs at all, so this reader has
        // nothing to say about them - and says so as a MEASURED empty rather
        // than an unknown, because "not this protocol's business" is a fact
        // about the code and not about the node.
        assert_eq!(sessions(&target("nvmet")), (Vec::new(), true));

        // iSCSI, on a host with no configfs object for this target: a measured
        // zero. There is nothing to be logged into.
        let (found, known) = sessions(&target("iscsi"));
        assert!(found.is_empty());
        assert!(
            known,
            "a target that is not in the kernel has a knowable zero"
        );
    }

    #[test]
    fn the_block_rows_are_decided_by_the_kernel_and_never_by_targetcli() {
        // The critical property (BLK-03): this app writes configfs itself and
        // its catalog has no entry that runs targetcli or nvmetcli, so the
        // Environment row must not be a verdict about those binaries. On THIS
        // host the answer comes from the modules and the configfs tree, and
        // whatever it is, it is the same one `capabilities` and `services` give.
        let mut row = FeatureState {
            id: "iscsi".into(),
            status: "missing".into(),
            detail: "missing: targetcli".into(),
            binaries: vec!["targetcli".into()],
            packages: vec!["targetcli-fb".into()],
            ..Default::default()
        };
        refine(&mut row);
        assert!(!row.detail.contains("targetcli"), "{}", row.detail);
        assert!(
            row.binaries.is_empty(),
            "no userspace tool decides this row"
        );
        assert!(
            row.packages.is_empty(),
            "nothing to install for a kernel module"
        );
        assert_eq!(row.kernel_module.as_deref(), Some("target_core_mod"));
        // §5.5a: the iSER module state is on the row.
        assert!(row.detail.contains("ib_isert"), "{}", row.detail);

        let (kernel_ok, kernel_detail) = kernel_support("iscsi");
        assert_eq!(row.status == "ok", kernel_ok);
        assert!(row.detail.starts_with(kernel_detail.text.as_str()), "{}", row.detail);

        // §5.5: the DH-HMAC-CHAP probe lives in the Environment tab. n16 gives
        // it its OWN row - an admin scanning the Status column for "can this
        // kernel authenticate NVMe-oF hosts" has to find an answer there, not
        // a fragment in the middle of another row's detail string.
        let mut nvmet = FeatureState {
            id: "nvmet".into(),
            ..Default::default()
        };
        refine(&mut nvmet);
        assert!(nvmet.detail.contains("nvmet-rdma"), "{}", nvmet.detail);

        let mut dhchap = FeatureState {
            id: DHCHAP_FEATURE_ID.into(),
            ..Default::default()
        };
        refine(&mut dhchap);
        let (dhchap_ok, dhchap_detail) = dhchap_support();
        assert_eq!(dhchap.detail, dhchap_detail);
        assert_eq!(
            dhchap.status,
            if dhchap_ok { "ok" } else { "missing_module" }
        );
        // No module and no binary: the answer is a kernel BUILD option, and an
        // install button would promise something no package can deliver.
        assert_eq!(dhchap.kernel_module, None);
        assert!(dhchap.binaries.is_empty() && dhchap.packages.is_empty());

        // `services` and `capabilities` answer the same question the row does.
        let rows = services();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].protocol, "iscsi");
        assert_eq!(rows[0].config_path, "/sys/kernel/config/target");
        assert_eq!(rows[0].installed, kernel_ok);
        assert_eq!(rows[0].detail, kernel_detail);
        let caps = capabilities(&[], &[], &[]);
        assert_eq!(caps.iscsi, kernel_ok);
        assert_eq!(caps.iscsi_detail, kernel_detail);
    }

    #[test]
    fn a_kernel_config_verdict_is_read_from_the_symbol_and_nothing_else() {
        let yes = "CONFIG_NVME_TARGET=m\nCONFIG_NVME_TARGET_AUTH=y\n";
        assert_eq!(kconfig_verdict(yes, "CONFIG_NVME_TARGET_AUTH"), Some(true));
        let module = "CONFIG_NVME_TARGET_AUTH=m\n";
        assert_eq!(
            kconfig_verdict(module, "CONFIG_NVME_TARGET_AUTH"),
            Some(true)
        );
        let no = "# CONFIG_NVME_TARGET_AUTH is not set\n";
        assert_eq!(kconfig_verdict(no, "CONFIG_NVME_TARGET_AUTH"), Some(false));
        // A kernel config that never mentions the symbol is "unknown", not
        // "off" - the two get different sentences.
        assert_eq!(
            kconfig_verdict("CONFIG_NVME_TARGET=m\n", "CONFIG_NVME_TARGET_AUTH"),
            None
        );
        // A symbol that merely CONTAINS the name is not the symbol.
        let other = "CONFIG_NVME_TARGET_AUTH_EXTRA=y\n";
        assert_eq!(kconfig_verdict(other, "CONFIG_NVME_TARGET_AUTH"), None);
    }

    #[test]
    fn an_interface_alias_is_not_drift_and_does_not_tear_the_target_out() {
        let row = target("iscsi");
        // The storage VLAN commonly lives on a SECONDARY address of the
        // interface. Reporting that as drift would push the target into
        // `error`, and `apply` takes every non-active target out of the kernel.
        let aliased = node(&[("storage0", &["192.168.50.1", "10.10.0.5"])]);
        let (state, _, verdict) = target_state(&row, true, &|_| true, &aliased, true);
        assert_eq!((state, verdict), ("active", Disposition::Apply));
        // A genuinely different set is still drift, and names every address it
        // did find - but drift FREEZES, so even here nothing is torn out.
        let moved = node(&[("storage0", &["192.168.50.1"])]);
        let (state, detail, verdict) = target_state(&row, true, &|_| true, &moved, true);
        assert_eq!((state, verdict), ("error", Disposition::Freeze));
        assert!(
            detail.contains("192.168.50.1") && detail.contains("10.10.0.5"),
            "{detail}"
        );
    }

    #[test]
    fn a_drifted_portal_is_reported_and_a_missing_volume_is_torn_out() {
        // The two halves of the owner's decision, side by side, because the
        // difference is the whole point: BOTH are `error`, and only one of
        // them may reach `remove_one`. Keying the removal loop on the state
        // string - the shape this replaced - would take a live export away
        // from a client mid-write because a DHCP lease moved an address.
        let row = target("iscsi");
        let drifted = target_state(
            &row,
            true,
            &|_| true,
            &node(&[("storage0", &["10.10.9.9"])]),
            true,
        );
        let volume_gone = target_state(&row, false, &|_| true, &here(), true);
        // Against the CONSTANT, not against each other: comparing the two
        // computed values to one another passes just as happily if both become
        // "warning" one day, which is the change that would take the drift row
        // off the error list entirely.
        assert_eq!(drifted.0, "error");
        assert_eq!(volume_gone.0, "error");
        assert_eq!(drifted.2, Disposition::Freeze);
        assert_eq!(volume_gone.2, Disposition::Remove);
        // The sentence is the one an admin can act on: the portal that went
        // missing, where it was, and that nothing happened automatically.
        assert!(drifted.1.contains("10.10.0.5"), "{}", drifted.1);
        assert!(drifted.1.contains("storage0"), "{}", drifted.1);
        assert!(
            drifted.1.contains("re-picks the interface"),
            "{}",
            drifted.1
        );
    }

    #[test]
    fn the_periodic_evaluation_raises_and_resolves_the_drift_alert_without_touching_the_kernel() {
        // OWNER DECISION #1 is "report the drift and wait for an admin". Until
        // this ran on a tick, the ONLY thing that recomputed a target's state
        // was a mutation - so a DHCP lease renewal at 03:00 moved the address,
        // the portal stopped answering, and the row stayed green until someone
        // happened to save an unrelated target. An alert that is raised only
        // while an admin is already working is not a report.
        //
        // What this pins: `evaluate_rows` persists the state, raises the alert
        // on the way in and resolves it on the way out, and does all of it
        // from local reads - no helper, no channel, no `apply_one`.
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let mut row = target("iscsi");
        // A device node that really exists, so the verdict is decided by the
        // portal and not by the missing zvol of a test host.
        row.luns[0].device_path = "/dev/null".to_string();
        row.portals[0].interface = "tentanas-nie-ma-takiego0".to_string();
        store::upsert_target(&db, "org-a", &row).expect("insert");

        let mut rows = vec![row.clone()];
        let mut log = Vec::new();
        let verdicts = evaluate_rows(&db, &mut rows, &|_| true, &RetryMemory::new(), &LostListeners::new(), &mut log)
            .expect("evaluate");
        assert_eq!(
            verdicts.get(&row.target_id).copied(),
            Some(Disposition::Freeze)
        );
        // Persisted, so n12 shows it to whoever opens the tab next.
        let stored = store::target_by_name(&db, &row.name)
            .expect("read")
            .expect("row");
        assert_eq!(stored.state, "error");
        assert!(
            stored.state_detail.contains("10.10.0.5"),
            "{}",
            stored.state_detail
        );
        // And raised on n02/n15, keyed on the target, named by the target - a
        // bare UUID in the alert row is the one thing an admin cannot place.
        let open = store::list_alerts(&db, true).expect("alerts");
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0].subject_kind, "target");
        assert_eq!(open[0].subject_id, row.name);
        // Coded, so the screen words it in the reader's language.
        assert_eq!(open[0].code, "target_portal_moved");
        assert_eq!(open[0].params.get("target"), Some(&row.name));
        assert!(
            open[0].detail.contains("tentanas-nie-ma-takiego0"),
            "{:?}",
            open[0]
        );
        // N19b "since": the drift code carries the open alert's `raised_at`,
        // and a later tick keeps the same instant (critic wave 6, MINOR 11).
        let since = stored.state_reasons.iter().find(|r| r.code == "target_portal_moved")
            .and_then(|r| r.params.get("since").cloned());
        assert_eq!(since.as_deref(), Some(open[0].raised_at.as_str()));
        evaluate_rows(&db, &mut rows, &|_| true, &RetryMemory::new(), &LostListeners::new(), &mut log).expect("evaluate");
        let again = store::target_by_name(&db, &row.name).expect("read").expect("row");
        assert_eq!(again.state_reasons, stored.state_reasons, "a later tick keeps the first instant");

        // The address comes back (here: the portal stops naming an interface,
        // which is the deliberate 0.0.0.0 case) - the same tick closes it.
        let mut fixed = vec![TargetRow {
            portals: vec![NasTargetPortal {
                interface: String::new(),
                ..row.portals[0].clone()
            }],
            ..row.clone()
        }];
        evaluate_rows(&db, &mut fixed, &|_| true, &RetryMemory::new(), &LostListeners::new(), &mut log).expect("evaluate");
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());
        // `pending`, not `active`: the drift is gone and the row is appliable
        // again, but this host has no configfs object for it, and "active" is
        // a claim about what the node is SERVING. A green chip over an empty
        // kernel is how a target lost to a transient sat "active" forever.
        assert_eq!(
            store::target_by_name(&db, &row.name)
                .expect("read")
                .expect("row")
                .state,
            "pending"
        );
    }

    /// Wave 6 (migration 23): a row stored before the codes has its
    /// sentence and no codes, and a verdict that did not change is not
    /// written again - so the codes themselves count as a change, and the
    /// next tick gives such a row its codes.
    #[test]
    fn the_next_evaluation_gives_a_row_stored_before_the_codes_its_codes() {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let mut row = target("iscsi");
        row.luns[0].device_path = "/dev/null".to_string();
        row.portals[0].interface = "tentanas-nie-ma-takiego0".to_string();
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let mut log = Vec::new();
        evaluate_rows(&db, &mut [row.clone()], &|_| true, &RetryMemory::new(), &LostListeners::new(), &mut log).expect("evaluate");
        let judged = store::target_by_name(&db, &row.name).expect("read").expect("row");
        assert_eq!(judged.state_reasons.first().map(|r| r.code.as_str()), Some("target_portal_moved"));

        // What an older build left: the same state and sentence, no codes.
        store::set_target_state(&db, &row.target_id, &judged.state, &judged.state_detail, &[]).expect("older row");
        let mut rows = vec![store::target_by_name(&db, &row.name).expect("read").expect("row")];
        assert!(rows[0].state_reasons.is_empty());
        evaluate_rows(&db, &mut rows, &|_| true, &RetryMemory::new(), &LostListeners::new(), &mut log).expect("evaluate");
        let coded = store::target_by_name(&db, &row.name).expect("read").expect("row");
        assert_eq!(coded.state_detail, judged.state_detail, "the sentence did not change");
        assert_eq!(coded.state_reasons, judged.state_reasons, "and the codes came back");
    }

    #[test]
    fn the_removal_sweep_fires_for_a_dead_volume_and_never_for_a_drifted_portal() {
        // Two properties, and the second one is the reason this test is
        // written out loud rather than left to the type system.
        //
        // (1) A `Remove` verdict needs an executor on the TICK. Before this,
        // the only things that took a target out of the kernel were a mutation
        // of that same row and the one-shot restore - so at 03:00 a zvol's
        // device node disappears, the row goes red saying "the target stays
        // out of the kernel", and the target keeps exporting a disk that is
        // gone until somebody happens to edit it.
        //
        // (2) A drifted portal must NEVER be swept. `Freeze` is the owner's
        // decision that a live export is not torn down over a moved address,
        // and the sweep must not become the automatic teardown that decision
        // rules out. Today that holds because `Freeze` is a different variant
        // from `Remove` - which is easy to break later by widening a filter to
        // "not Apply", so the property is asserted, not assumed.
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));

        // A target whose backing device node is gone.
        let mut dead = target("iscsi");
        dead.luns[0].device_path = "/tentanas/no/such/device/node".to_string();
        // A target whose portal address moved - healthy volume, frozen row.
        let mut drifted = TargetRow {
            name: "vm-store-2".to_string(),
            target_id: "0191f2c0-0000-7000-8000-000000000002".to_string(),
            wwn: wwn_for("iscsi", "helios", "vm-store-2"),
            ..target("iscsi")
        };
        drifted.luns[0].device_path = "/dev/null".to_string();
        drifted.portals[0].interface = "tentanas-nie-ma-takiego0".to_string();
        // A healthy one, to prove the gate is about the verdict and not about
        // "some row is unhappy".
        let mut healthy = TargetRow {
            name: "vm-store-3".to_string(),
            target_id: "0191f2c0-0000-7000-8000-000000000003".to_string(),
            wwn: wwn_for("iscsi", "helios", "vm-store-3"),
            ..target("iscsi")
        };
        healthy.luns[0].device_path = "/dev/null".to_string();
        healthy.portals[0].interface = String::new();
        healthy.portals[0].address = "0.0.0.0".to_string();

        let mut rows = vec![dead.clone(), drifted.clone(), healthy.clone()];
        let mut log = Vec::new();
        let verdicts = evaluate_rows(&db, &mut rows, &|_| true, &RetryMemory::new(), &LostListeners::new(), &mut log)
            .expect("evaluate");
        assert_eq!(
            verdicts.get(&dead.target_id).copied(),
            Some(Disposition::Remove)
        );
        assert_eq!(
            verdicts.get(&drifted.target_id).copied(),
            Some(Disposition::Freeze)
        );
        assert_eq!(
            verdicts.get(&healthy.target_id).copied(),
            Some(Disposition::Apply)
        );

        // Everything below calls the REAL selection, with `in_kernel` injected
        // the way `installed` is. The previous version of this test
        // reimplemented the filter, which meant widening `rows_to_remove` to
        // "anything that is not Apply" - the one change that would sweep a
        // frozen target - would have passed it green. A guard that agrees with
        // the code instead of exercising it is the failure mode this whole
        // slice has been fighting since round 2.
        let names = |rows: Vec<&TargetRow>| -> Vec<String> {
            rows.into_iter().map(|t| t.name.clone()).collect()
        };
        let nothing_in_kernel = |_: &TargetRow| false;
        let all_in_kernel = |_: &TargetRow| true;
        let never_retried = |_: &TargetRow| false;
        // This test's OWN clock, not the process-wide one. Three tests used to
        // share the global map under the same target id - winding it backwards
        // and then clearing it wholesale - so these assertions could go either
        // way depending on which thread got there first. Including the way
        // where they pass over broken code.
        let clock = GraceClock::new();
        let waited = |t: &TargetRow| removal_is_due_with(t, &clock);
        let fresh = |t: &TargetRow| {
            clock.note(&t.target_id, false);
            removal_is_due_with(t, &clock)
        };

        // Nothing is in the kernel: nothing to remove (a row that was never
        // applied must not be swept forever), and the appliable-but-absent row
        // is what the APPLY half is for. The drifted one is in neither.
        assert!(names(rows_to_remove(&rows, &verdicts, &nothing_in_kernel, &fresh)).is_empty());
        assert_eq!(
            names(rows_to_apply(
                &rows,
                &verdicts,
                &nothing_in_kernel,
                &never_retried
            )),
            vec![healthy.name.clone()]
        );

        // Everything is in the kernel, and the dead-volume row has only just
        // been seen missing: NOTHING is removed yet. Cutting a client off from
        // a raw disk on the strength of one `stat` is what the grace period
        // exists to stop.
        assert!(
            names(rows_to_remove(&rows, &verdicts, &all_in_kernel, &fresh)).is_empty(),
            "a volume missing for one tick is not yet a reason to remove"
        );

        // Once the absence has lasted, the dead one goes - and the frozen one
        // still does not. That is the owner's drift decision, asserted through
        // the real selection rather than assumed from the enum.
        clock.rewind_for_test(&dead.target_id, VOLUME_GONE_GRACE + Duration::from_secs(1));
        assert_eq!(
            names(rows_to_remove(&rows, &verdicts, &all_in_kernel, &waited)),
            vec![dead.name.clone()],
            "a drifted portal is never torn out of the kernel"
        );
        assert!(names(rows_to_apply(
            &rows,
            &verdicts,
            &all_in_kernel,
            &never_retried
        ))
        .is_empty());

        // And the apply gate's second input, which the directory alone cannot
        // see: a row whose last apply FAILED is retried even though its
        // configfs object is there. Without it a plan that died after `mkdir`
        // and before `enable` was green forever.
        let retry_dead = |t: &TargetRow| t.target_id == healthy.target_id;
        assert_eq!(
            names(rows_to_apply(&rows, &verdicts, &all_in_kernel, &retry_dead)),
            vec![healthy.name.clone()],
            "a half-applied target is retried, not left green"
        );
    }

    #[test]
    fn a_target_that_arrived_disabled_keeps_the_reason_and_one_that_was_stopped_does_not() {
        // The config import switches a target off for reasons the admin has to
        // read - no secret in an export, a portal that was "every interface"
        // on somebody else's node - and writes them into `state_detail`. The
        // same import then reconciles, and the judgement used to blank the
        // field: the sentence existed for one instant and only in the job log.
        let mut imported = target("iscsi");
        imported.enabled = false;
        imported.state = "disabled".to_string();
        imported.state_detail =
            "the authentication secret has to be entered again after an import".to_string();
        let (state, detail, verdict) = target_state(&imported, true, &|_| true, &here(), false);
        assert_eq!((state, verdict), ("disabled", Disposition::Remove));
        assert_eq!(
            detail, imported.state_detail,
            "the reason it arrived with survives"
        );

        // A target the ADMIN stopped keeps nothing: whatever its detail said,
        // it described a target that was running.
        let mut stopped = target("iscsi");
        stopped.enabled = false;
        stopped.state = "active".to_string();
        stopped.state_detail = "no authentication - the IQN/NQN allowlist is a filter".to_string();
        let (state, detail, _) = target_state(&stopped, true, &|_| true, &here(), true);
        assert_eq!(state, "disabled");
        assert!(
            detail.is_empty(),
            "a stopped target does not keep a running target's sentence"
        );
    }

    #[test]
    fn a_reconcile_clock_counts_consecutive_failures_and_settles_when_there_is_nothing_to_do() {
        // The alert this drives says "three failures in a row". Two loose
        // variables kept making that untrue in both directions: a counter that
        // never reset turned failures weeks apart into "three in a row", and a
        // clock that only reset on a successful SWEEP stayed armed forever
        // when the admin deleted the row it kept failing on - because then
        // there is nothing to sweep and no success to record.
        let mut clock = RetryClock::new();
        let t0 = std::time::Instant::now();
        assert!(clock.due(t0) && clock.settled());

        clock.failed(t0);
        assert!(
            !clock.settled(),
            "a failure is outstanding until something clears it"
        );
        assert!(!clock.due(t0), "and the next attempt waits");
        assert!(clock.due(t0 + RESTORE_RETRY_MIN));
        assert_eq!(clock.failures, 1);

        // The wait doubles, and the count is CONSECUTIVE.
        clock.failed(t0);
        assert_eq!(clock.failures, 2);
        assert_eq!(clock.wait, RESTORE_RETRY_MIN * 4);
        clock.succeeded();
        assert!(
            clock.settled() && clock.due(t0),
            "success resets everything"
        );
        assert_eq!(clock.failures, 0);
        assert_eq!(clock.wait, RESTORE_RETRY_MIN);

        // The ceiling holds however long it keeps failing.
        for _ in 0..20 {
            clock.failed(t0);
        }
        assert_eq!(clock.wait, RESTORE_RETRY_MAX);
        assert!(
            clock.failures >= SWEEP_ALERT_AFTER,
            "and the alert threshold is reachable"
        );
    }

    #[test]
    fn the_tick_judges_every_row_and_says_what_it_would_have_to_do_about_them() {
        // `evaluate` had no test at all: the tick's only unprivileged half,
        // the thing that decides whether the node reaches for the privilege
        // channel, and nothing called it. This calls the REAL function against
        // a real database, with the real `object_in_kernel` and
        // `kernel_can_serve` - on any host, because what it asserts is the
        // RELATIONSHIP between the rows and the two flags, not a host fact.
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));

        // An empty node has nothing to judge and nothing to do - this is the
        // ordinary tick on a node with no block targets, and it must not make
        // the loop reach for root.
        let quiet = evaluate(&db).expect("evaluate");
        assert!(quiet.log.is_empty());
        assert!(!quiet.removals_pending && !quiet.applies_pending);

        // A healthy row on a host with no configfs object for it: appliable,
        // not applied. That is the case the apply sweep exists for, and it is
        // exactly the state a target is in a second after the wizard saved it.
        let mut row = target("iscsi");
        row.luns[0].device_path = "/dev/null".to_string();
        row.portals[0].interface = String::new();
        row.portals[0].address = "0.0.0.0".to_string();
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let seen = evaluate(&db).expect("evaluate");
        assert!(
            seen.applies_pending,
            "a row the node is not exporting needs applying"
        );
        assert!(!seen.removals_pending, "and there is nothing to take out");
        // …and the judgement is persisted, which is the other half of what
        // this function is for.
        let stored = store::target_by_name(&db, &row.name)
            .expect("read")
            .expect("row");
        assert_eq!(stored.state, "pending");

        // A DISABLED row that the node is not exporting either: judged
        // `Remove`, but there is nothing in the kernel to remove, so the tick
        // still has no reason to reach for the privilege channel. A row that
        // was never applied must not be swept forever.
        let mut off = row.clone();
        off.enabled = false;
        store::upsert_target(&db, "org-a", &off).expect("update");
        let seen = evaluate(&db).expect("evaluate");
        assert!(
            !seen.removals_pending,
            "nothing in the kernel is nothing to remove"
        );
        assert!(
            !seen.applies_pending,
            "and a disabled row is not applied either"
        );
    }

    #[tokio::test]
    async fn the_sweeps_do_nothing_at_all_when_there_is_nothing_to_do() {
        let nothing_done = |sweep: Sweep| sweep.log.is_empty() && sweep.failed.is_empty();
        // The two executors had no test that ran them. This runs both, end to
        // end, against a database with no rows: they must take the lock,
        // re-judge, find nothing, touch no kernel and no privilege channel,
        // and come back empty. A sweep that produced work here would be a
        // sweep acting without a verdict.
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let cipher = SettingsCipher::new(&[7u8; 32]);

        assert!(nothing_done(sweep_removals(&db, None)
            .await
            .expect("removals")));
        assert!(nothing_done(sweep_applies(&db, &cipher, None)
            .await
            .expect("applies")));

        // A row judged `Remove` whose object is NOT in the kernel is still
        // nothing to do - and this is the assertion that would catch a sweep
        // dropping the `in_kernel` half of its selection, which would send
        // every disabled target through the privilege channel on every tick.
        let mut off = target("iscsi");
        off.enabled = false;
        off.luns[0].device_path = "/dev/null".to_string();
        store::upsert_target(&db, "org-a", &off).expect("insert");
        assert!(nothing_done(sweep_removals(&db, None)
            .await
            .expect("removals")));

        // And both release the lock they take: a second call must not hang.
        assert!(nothing_done(sweep_removals(&db, None)
            .await
            .expect("removals")));
        assert!(nothing_done(sweep_applies(&db, &cipher, None)
            .await
            .expect("applies")));

        // NAMED HOLE, so nobody reads this test as more than it is: every
        // assertion above is negative. Replace either sweep's body with
        // `Ok(Sweep::default())` and this still passes, so NO test in this crate proves
        // that a sweep ever does anything. The positive path needs the
        // privileged channel and a real configfs, which is why the selection
        // was split out into `rows_to_remove`/`rows_to_apply` and tested
        // directly - that is the half a unit test can own. The other half is
        // covered only by the kernel measurements.
    }

    #[test]
    fn a_vanished_volume_waits_out_its_grace_period_before_a_client_loses_its_disk() {
        // The removal half acts by cutting a client off from a raw disk
        // mid-write, and the evidence behind it is ONE `Path::exists` at one
        // instant. A udev link that has not appeared yet, a pool re-importing,
        // a `zpool export` about to be undone - all three read exactly like
        // "gone forever" to that `stat`.
        //
        // Every assertion here is against THIS test's own clock and this
        // test's own target id. Sharing the process-wide map under the fixture
        // id made three tests fight over one countdown; the two watching a
        // client's disk could then pass or fail on thread order alone.
        let clock = GraceClock::new();
        let mut vanished = target("iscsi");
        vanished.target_id = "0191f2c0-0000-7000-8000-0000000000aa".to_string();
        vanished.luns[0].device_path = "/tentanas/no/such/device/node".to_string();

        // First sighting: reported immediately, acted on not at all.
        clock.note(&vanished.target_id, false);
        assert!(
            !removal_is_due_with(&vanished, &clock),
            "a volume missing for one tick is not a reason to cut a client off"
        );

        // The clock is CONTINUOUS, not a counter - and this is the assertion
        // that shows it. Wind the mark back to one second short of the grace
        // period, then judge the row twice more the way the sweeps do
        // (re-judging under the lock). If `note` overwrote the mark instead of
        // keeping the first sighting, those two calls would restart the
        // countdown and the row would never become due; if it kept it, the row
        // is due one second later. The old version made these calls at t=0,
        // where `insert` and `or_insert_with` are indistinguishable.
        clock.rewind_for_test(
            &vanished.target_id,
            VOLUME_GONE_GRACE - Duration::from_secs(1),
        );
        clock.note(&vanished.target_id, false);
        clock.note(&vanished.target_id, false);
        clock.rewind_for_test(
            &vanished.target_id,
            VOLUME_GONE_GRACE + Duration::from_secs(1),
        );
        assert!(
            removal_is_due_with(&vanished, &clock),
            "re-judging a row must not restart its countdown"
        );

        // A volume that came BACK clears the mark outright - proven by the
        // rewind panicking if it did not, and by the row not being due after
        // the next sighting starts a fresh countdown.
        clock.note(&vanished.target_id, true);
        assert_eq!(
            clock.waited(&vanished.target_id),
            None,
            "a returned volume clears the mark"
        );
        clock.note(&vanished.target_id, false);
        assert!(
            !removal_is_due_with(&vanished, &clock),
            "and the countdown starts again"
        );

        // The admin's own "stop" needs no waiting - that click IS the
        // confirmation, and the grace period is about evidence, not about
        // slowing the admin down.
        let mut stopped = vanished.clone();
        stopped.enabled = false;
        assert!(removal_is_due_with(&stopped, &clock));

        // And a row whose volume is present is due whatever else made it
        // `Remove` - with no mark on the clock at all.
        let mut present = target("iscsi");
        present.target_id = "0191f2c0-0000-7000-8000-0000000000bb".to_string();
        present.luns[0].device_path = "/dev/null".to_string();
        assert!(removal_is_due_with(&present, &clock));
        assert_eq!(clock.waited(&present.target_id), None);

        // A row that left the database takes its countdown with it, so a new
        // target reusing nothing of it starts clean - and, in the other
        // direction, a row that is STILL there keeps its mark. Without the
        // second assertion `retain(|_, _| false)` passes this test, which
        // would throw away every countdown on every tick and make the grace
        // period unreachable.
        clock.forget_missing(std::slice::from_ref(&vanished));
        assert!(
            clock.waited(&vanished.target_id).is_some(),
            "a row still in the database keeps its countdown"
        );
        clock.forget_missing(&[]);
        assert_eq!(clock.waited(&vanished.target_id), None);
    }

    #[tokio::test]
    async fn the_session_cache_answers_unavailable_rather_than_zero_on_a_node_it_cannot_ask() {
        // `nvmet_sessions` - the CACHE wrapper - had no test call site at all;
        // only `read_nvmet_sessions`'s parsing was covered. The wrapper is
        // where the "unknown is not zero" rule survives or dies: a confident 0
        // here becomes the delete dialog's blast radius, which is the one
        // number that costs a client its disk mid-write.
        //
        // On this host there is no privilege channel, so the read fails and
        // the answer must be UNAVAILABLE - not an empty list.
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));

        let first = nvmet_sessions(&db).await;
        assert!(
            !first.available,
            "a node that cannot be asked does not report zero"
        );
        assert!(!first.reason.is_empty(), "and it says why: {first:?}");

        // …and the second call is served from the cache, which is the whole
        // reason this wrapper exists: the detail window must not spend a
        // privileged round trip per repaint.
        let second = nvmet_sessions(&db).await;
        assert_eq!(second.available, first.available);
        assert_eq!(second.reason, first.reason);
    }

    #[test]
    fn the_privilege_channel_alert_stands_only_while_both_halves_are_true() {
        // The `elevation` alert is a CONJUNCTION - no channel AND work
        // waiting - and either half clearing must clear it. The first version
        // resolved only when the channel came back, so an admin who instead
        // deleted the row the alert was about kept a red alert about work that
        // no longer exists, with no action available that could clear it.
        let nothing = Evaluation {
            log: Vec::new(),
            removals_pending: false,
            applies_pending: false,
        };
        let applies = Evaluation {
            applies_pending: true,
            ..Evaluation {
                log: Vec::new(),
                removals_pending: false,
                applies_pending: false,
            }
        };
        let removals = Evaluation {
            removals_pending: true,
            ..Evaluation {
                log: Vec::new(),
                removals_pending: false,
                applies_pending: false,
            }
        };

        // Raised only with the channel down AND something to do.
        let raised = channel_alert(false, &applies).expect("an unarmed node with work is a fault");
        assert_eq!(raised.0, "warning");
        assert_eq!(raised.1, "channel");
        assert!(raised.2.contains("not armed"), "{}", raised.2);
        // The detail has to say what an admin can DO about it - an alert whose
        // text names no action is one they learn to ignore.
        assert!(raised.3.contains("Environment"), "{}", raised.3);
        assert!(
            channel_alert(false, &removals).is_some(),
            "a pending removal counts too"
        );

        // Both ways out.
        assert!(
            channel_alert(true, &applies).is_none(),
            "arming the channel clears it"
        );
        assert!(
            channel_alert(false, &nothing).is_none(),
            "and so does the work going away - the half that had no exit"
        );
        // A node with no block targets at all is not faulty for having no
        // channel, which is why this is not simply `!armed`.
        assert!(channel_alert(true, &nothing).is_none());
    }

    #[test]
    fn a_failed_apply_is_remembered_until_one_succeeds_or_the_row_goes_away() {
        // The retry memory is the WHOLE fix for "a partially applied target
        // shows green and is never tried again", and it had NO test: every
        // existing one injected its own `retry` closure into `rows_to_apply`,
        // exercising the seam and never the thing production puts in the seam.
        // The set could have been emptied, never filled, or never swept, and
        // the whole core suite stayed green.
        //
        // The real bodies - `RetryMemory::note` / `pending` / `forget_missing`,
        // which the two free functions are one-line delegations to - driven
        // against an OWNED instance, the way `GraceClock` is. Then the free
        // functions themselves, against the global, which is now safe because
        // `evaluate_rows` takes its memory as a parameter and no other test
        // writes to the process-wide one.
        let mut row = target("iscsi");
        row.target_id = "0191f2c0-0000-7000-8000-00000000fa01".to_string();
        row.luns[0].device_path = "/dev/null".to_string();
        let memory = RetryMemory::new();

        assert!(
            !memory.pending(&row),
            "a row nobody applied yet has nothing to retry"
        );

        memory.note(&row.target_id, false);
        assert!(memory.pending(&row), "a failed apply is remembered");

        // And the memory is what puts the row back into the apply selection
        // even though the object IS in the kernel - the exact case the round-7
        // major described: the subsystem exists, so `!in_kernel` is false, and
        // without the retry the half-applied row would never be touched again.
        let targets = vec![row.clone()];
        let mut disposition = BTreeMap::new();
        disposition.insert(row.target_id.clone(), Disposition::Apply);
        let retry = |t: &TargetRow| memory.pending(t);
        let picked = rows_to_apply(&targets, &disposition, &|_| true, &retry);
        assert_eq!(
            picked.len(),
            1,
            "the remembered failure re-selects a row already in the kernel"
        );

        memory.note(&row.target_id, true);
        assert!(!memory.pending(&row), "a successful apply forgets it");
        assert!(
            rows_to_apply(&targets, &disposition, &|_| true, &retry).is_empty(),
            "and the row leaves the selection again"
        );

        // A row that left the database takes its remembered failure with it,
        // so the set cannot grow for the life of the process and a target
        // created later with a different id inherits nothing. Both directions:
        // `retain(|_| false)` passes the second assertion alone.
        memory.note(&row.target_id, false);
        memory.forget_missing(&targets);
        assert!(
            memory.pending(&row),
            "a row still in the database keeps its failure"
        );
        memory.forget_missing(&[]);
        assert!(!memory.pending(&row), "a row that is gone does not");

        // …and the two PRODUCTION entry points, against the global set. This
        // was a named hole last round on the grounds that `evaluate_rows`
        // sweeps the global on every judgement, so another test could empty it
        // mid-assertion. That was true, and the fix was one parameter:
        // `evaluate_rows` now takes the memory the way it already took
        // `installed`, every test passes its own, and the global belongs to
        // this test alone.
        //
        // A unique id, so even a future test that does touch the global cannot
        // collide.
        assert!(
            !apply_retry_pending(&row),
            "the global set starts clean for this id"
        );
        note_apply_outcome(&row.target_id, false);
        assert!(
            apply_retry_pending(&row),
            "the two free functions share one set"
        );
        note_apply_outcome(&row.target_id, true);
        assert!(
            !apply_retry_pending(&row),
            "and a success clears it there too"
        );

        // What remains uncovered, said plainly: `apply` and both sweeps call
        // `note_apply_outcome` on a real apply outcome, and reaching that
        // needs the privileged channel and a real configfs. The selection they
        // feed it into is tested above; the invocation is not.
    }

    #[test]
    fn a_save_on_a_frozen_target_reports_that_the_kernel_never_heard_it() {
        // The other half of the drift decision, and the half that had no test
        // at all until now: a frozen target is deliberately NOT applied, so
        // the most likely reaction to a drift alert - taking an initiator off
        // the allowlist of the target the alert is about - got a green
        // "saved" for a revocation that never reached the kernel.
        //
        // For two rounds this could not even be reached, because the update
        // handler quietly re-plumbed the portal onto the interface's current
        // address and lifted the very freeze this sentence reports. Now that
        // the portal only moves when somebody asks, it is reachable, and the
        // job ends with the reason instead of with a lie.
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let mut row = target("iscsi");
        row.luns[0].device_path = "/dev/null".to_string();
        row.portals[0].interface = "tentanas-nie-ma-takiego0".to_string();
        store::upsert_target(&db, "org-a", &row).expect("insert");

        let reason = unapplied_reason(&db, &row.name)
            .expect("read")
            .expect("a frozen target has a reason");
        assert!(reason.contains("10.10.0.5"), "{reason}");
        assert!(reason.contains("re-picks the interface"), "{reason}");

        // A target with no drift is not automatically "applied" either. On
        // this host nothing is in configfs, so a row judged appliable is a row
        // the node is NOT yet exporting - and the job that claimed to have
        // created it must not report success for a target that does not exist.
        // That is the second of the three gaps: a zvol whose udev link has not
        // appeared yet produces exactly this shape.
        let healthy = TargetRow {
            portals: vec![NasTargetPortal {
                interface: String::new(),
                ..row.portals[0].clone()
            }],
            name: "vm-store-2".to_string(),
            target_id: "0191f2c0-0000-7000-8000-000000000002".to_string(),
            wwn: wwn_for("iscsi", "helios", "vm-store-2"),
            ..row.clone()
        };
        store::upsert_target(&db, "org-a", &healthy).expect("insert");
        let pending = unapplied_reason(&db, &healthy.name)
            .expect("read")
            .expect("a row the node is not exporting is not a finished save");
        assert!(pending.contains("not exporting it yet"), "{pending}");
        // A name that is not a row at all is not an error either: the job
        // carries the subject it was spawned with, and a delete may have
        // overtaken it.
        assert_eq!(unapplied_reason(&db, "gone").expect("read"), None);
    }

    #[test]
    fn an_open_alert_follows_the_address_instead_of_freezing_on_the_first_reading() {
        // The detail is the whole value of a drift alert. With `INSERT OR
        // IGNORE` the first sentence stuck: the address moved on from `lan0`
        // to `mgmt0` and the admin kept reading about `lan0`.
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let key = drift_alert_key("t1");
        assert!(store::raise_alert(
            &db,
            &key,
            "warning",
            "target",
            "vm-store",
            "Target vm-store",
            "moved to lan0"
        )
        .expect("raise"));
        let first = store::list_alerts(&db, true).expect("alerts");
        assert_eq!(first.len(), 1);
        // A second raise is not a new event…
        assert!(!store::raise_alert(
            &db,
            &key,
            "warning",
            "target",
            "vm-store",
            "Target vm-store",
            "moved to mgmt0"
        )
        .expect("raise"));
        let open = store::list_alerts(&db, true).expect("alerts");
        assert_eq!(open.len(), 1);
        // …but it says what is true now, and it neither restarts the clock nor
        // becomes a different alert: the condition began when it began, and an
        // admin reading "for 4 hours" must keep reading that.
        assert_eq!(open[0].detail, "moved to mgmt0");
        assert_eq!(open[0].alert_id, first[0].alert_id);
        assert_eq!(open[0].raised_at, first[0].raised_at);
    }

    #[test]
    fn deleting_a_target_closes_the_drift_alert_it_left_behind() {
        // `apply` closes the alerts of the rows it iterates, and a deleted row
        // is not one of them - so without the delete path calling this, an
        // admin would keep a warning on n02/n15 pointing at a target that no
        // longer exists, with a drill-down to a row nobody can open.
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let id = "0191f2c0-0000-7000-8000-000000000001";
        let other = "0191f2c0-0000-7000-8000-000000000002";
        for target in [id, other] {
            store::raise_alert(
                &db,
                &drift_alert_key(target),
                "warning",
                "target",
                target,
                "Target vm-store: the portal address moved",
                "portal 10.10.0.5 no longer exists on storage0",
            )
            .expect("raise");
        }
        forget_alerts(&db, id).expect("forget");
        let mine = store::alerts_for_subject(&db, "target", id).expect("alerts");
        assert_eq!(mine.len(), 1, "the row stays, it is only resolved");
        assert!(mine[0].resolved_at.is_some());
        // Another target's alert is untouched: the key is per target.
        let theirs = store::alerts_for_subject(&db, "target", other).expect("alerts");
        assert!(theirs[0].resolved_at.is_none());
    }

    /// Two targets of two organisations on one node, in a real database:
    /// `vm-a` (org-a) and `ksiegowosc-vm` (org-b).
    fn two_org_targets() -> (DbPool, TargetRow, TargetRow) {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let mut ours = target("iscsi");
        ours.target_id = "t-a".into();
        ours.name = "vm-a".into();
        ours.wwn = wwn_for("iscsi", "helios", "vm-a");
        ours.luns[0].source = "tank/vm-a".into();
        let mut theirs = target("iscsi");
        theirs.target_id = "t-b".into();
        theirs.name = "ksiegowosc-vm".into();
        theirs.wwn = wwn_for("iscsi", "helios", "ksiegowosc-vm");
        theirs.luns[0].source = "tank/ksiegowosc-vm".into();
        store::upsert_target(&db, "org-a", &ours).expect("ours");
        store::upsert_target(&db, "org-b", &theirs).expect("theirs");
        (db, ours, theirs)
    }

    fn failure(row: &TargetRow, error: &str) -> TargetFailure {
        TargetFailure {
            target_id: row.target_id.clone(),
            name: row.name.clone(),
            error: error.to_string(),
        }
    }

    /// One kernel object `RenderingKernel` can tear down: what the helper's
    /// real `remove_iscsi` walks.
    #[derive(Debug, Clone)]
    pub(super) struct KernelObject {
        pub(super) wwn: String,
        pub(super) backstores: Vec<String>,
        /// `"<address>:<port>"`, the name LIO gives a network portal.
        pub(super) portals: Vec<String>,
        pub(super) initiators: Vec<String>,
    }

    /// The kernel half as the helper carries it out, with no kernel and no
    /// privilege - `Executor::Rendering`.
    ///
    /// An APPLY is the target's REAL plan: `preview_in` against configfs roots
    /// that do not exist is `block::observe_*` + `block::plan_*` +
    /// `block::render` for a first install, which is the text the helper
    /// prints into the job log (`iscsi_target_apply`); its secrets are `***`
    /// there as well. A REMOVAL runs the helper's real `remove_iscsi` over a
    /// copy of the object built in a temporary tree, so its lines are the
    /// helper's own. Hand-written lines are exactly what let the backstore
    /// names through last time (critic N1): the old test fed `scope_log`
    /// sentences shaped like the ones it already caught.
    pub(super) struct RenderingKernel {
        /// WWNs whose configfs object is "there".
        pub(super) in_kernel: std::collections::BTreeSet<String>,
        /// Objects under this app's authority with no row behind them.
        pub(super) orphans: Vec<KernelObject>,
        /// Every removal refuses, with the helper's own kind of sentence -
        /// which names the object and its backstore.
        pub(super) fail_removals: bool,
        /// `"apply <wwn>"` / `"remove <wwn>"`, in the order they happened.
        pub(super) touched: std::sync::Mutex<Vec<String>>,
    }

    impl RenderingKernel {
        pub(super) fn new(orphans: Vec<KernelObject>) -> Self {
            Self {
                in_kernel: Default::default(),
                orphans,
                fail_removals: false,
                touched: std::sync::Mutex::new(Vec::new()),
            }
        }

        pub(super) fn can_serve(&self, _protocol: &str) -> bool {
            true
        }

        pub(super) fn in_kernel(&self, target: &TargetRow) -> bool {
            self.in_kernel.contains(&target.wwn)
        }

        pub(super) fn orphans(&self, rows: &[TargetRow]) -> Vec<(String, String)> {
            self.orphans
                .iter()
                .filter(|o| !rows.iter().any(|r| r.wwn == o.wwn))
                .map(|o| ("iscsi".to_string(), o.wwn.clone()))
                .collect()
        }

        pub(super) fn apply(&self, target: &TargetRow, log: &mut Vec<String>) -> Result<()> {
            self.touched
                .lock()
                .expect("touched")
                .push(format!("apply {}", target.wwn));
            let nowhere = Path::new("/nonexistent/tentanas-rendering-kernel");
            // The judge needs a volume that exists on the host running the
            // suite (`/dev/null`, see `crowded_node`); the helper's catalog
            // exports nothing outside /dev/zvol. The plan is rendered for the
            // path the node itself would have for that source.
            let mut rendered = target.clone();
            for lun in &mut rendered.luns {
                if lun.device_path == "/dev/null" {
                    lun.device_path = format!("/dev/zvol/{}", lun.source);
                }
            }
            let plan = preview_in(&rendered, nowhere, nowhere)?;
            log.push("channel: rendering".to_string());
            log.extend(plan.lines().map(str::to_string));
            Ok(())
        }

        pub(super) fn remove(&self, target: &TargetRow, log: &mut Vec<String>) -> Result<()> {
            self.touched
                .lock()
                .expect("touched")
                .push(format!("remove {}", target.wwn));
            let object = self
                .orphans
                .iter()
                .find(|o| o.wwn == target.wwn)
                .cloned()
                .unwrap_or_else(|| KernelObject {
                    wwn: target.wwn.clone(),
                    backstores: lun_specs(target).into_iter().map(|l| l.name).collect(),
                    portals: target
                        .portals
                        .iter()
                        .map(|p| format!("{}:{}", p.address, p.port))
                        .collect(),
                    initiators: target.initiators.clone(),
                });
            if self.fail_removals {
                let error = format!(
                    "iSCSI target {} is still in the kernel: {}/core/iblock_0/{} not removed: \
                     Device or resource busy",
                    object.wwn,
                    block::TARGET_CONFIGFS,
                    object.backstores.join(", ")
                );
                log.push(error.clone());
                return Err(anyhow!("{error}"));
            }
            let tree = TempTree::new(&format!("remove-{}", object.wwn.replace([':', '.'], "-")));
            let tpg = format!("iscsi/{}/tpgt_1", object.wwn);
            tree.dir(&tpg);
            for portal in &object.portals {
                tree.dir(&format!("{tpg}/np/{portal}"));
            }
            for initiator in &object.initiators {
                tree.dir(&format!("{tpg}/acls/{initiator}"));
            }
            for (index, backstore) in object.backstores.iter().enumerate() {
                let device = tree.dir(&format!("core/iblock_0/{backstore}"));
                let lun = tree.dir(&format!("{tpg}/lun/lun_{index}"));
                std::os::unix::fs::symlink(&device, lun.join(backstore)).expect("lun link");
            }
            let lines = block::remove_iscsi(&tree.0, &object.wwn).map_err(|e| anyhow!("{e}"))?;
            log.extend(lines);
            Ok(())
        }
    }

    /// One node, three organisations' worth of block objects, in a real
    /// database:
    ///   * org-a: `vm-a` (iSCSI, portal 10.10.0.5);
    ///   * org-b: `kadry` (iSCSI, portal 10.20.0.7, client
    ///     `iqn.1998-01.com.vmware:esx-kadry`), `ksiegowosc-vm` (NVMe-oF,
    ///     portal 10.20.0.9, client host `…:uuid:ksiegowosc-host`) and
    ///     `archiwum` (iSCSI, stopped but still in the kernel, portal
    ///     10.20.0.13, client `…:esx-archiwum`);
    ///   * an orphan: `stary-dysk`, a target whose row is gone (portal
    ///     10.20.0.11, client `…:esx-stary`).
    /// Every volume is `/dev/null` and every portal is on "every interface"
    /// with an explicit address, so each row is judged on any host exactly
    /// as it would be on a node: no drift, a volume that exists.
    fn crowded_node() -> (DbPool, RenderingKernel) {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let row = |id: &str, name: &str, protocol: &str, address: &str, clients: &[&str]| {
            let mut t = target(protocol);
            t.target_id = format!("0191f2c0-0000-7000-8000-00000000{id}");
            t.name = name.to_string();
            t.wwn = wwn_for(protocol, "helios", name);
            t.luns[0].source = format!("tank/{name}");
            t.luns[0].device_path = "/dev/null".to_string();
            t.luns[0].uuid = format!("0191f2c0-0000-7000-8000-0000000{id}ff");
            t.portals[0].interface = String::new();
            t.portals[0].address = address.to_string();
            t.initiators = clients.iter().map(|c| c.to_string()).collect();
            t
        };
        let ours = row("a001", "vm-a", "iscsi", "10.10.0.5", &["iqn.1998-01.com.vmware:esx-own"]);
        let kadry = row("b001", "kadry", "iscsi", "10.20.0.7", &["iqn.1998-01.com.vmware:esx-kadry"]);
        let mut ksiegowosc = row(
            "b002",
            "ksiegowosc-vm",
            "nvmet",
            "10.20.0.9",
            &["nqn.2014-08.org.nvmexpress:uuid:ksiegowosc-host"],
        );
        // The shape the dh-chap preview test renders: authentication puts the
        // host objects - and their NQNs - into the plan.
        ksiegowosc.auth_method = "dhchap-bidi".into();
        ksiegowosc.auth_secret = "encb:one".into();
        ksiegowosc.auth_mutual_secret = "encb:two".into();
        let mut archiwum = row("b003", "archiwum", "iscsi", "10.20.0.13", &["iqn.1998-01.com.vmware:esx-archiwum"]);
        archiwum.enabled = false;
        store::upsert_target(&db, "org-a", &ours).expect("ours");
        for theirs in [&kadry, &ksiegowosc, &archiwum] {
            store::upsert_target(&db, "org-b", theirs).expect("theirs");
        }
        let mut kernel = RenderingKernel::new(vec![KernelObject {
            wwn: wwn_for("iscsi", "helios", "stary-dysk"),
            backstores: vec!["tentanas_stary_dysk_lun0".into()],
            portals: vec!["10.20.0.11:3260".into()],
            initiators: vec!["iqn.1998-01.com.vmware:esx-stary".into()],
        }]);
        kernel.in_kernel.insert(archiwum.wwn.clone());
        (db, kernel)
    }

    /// Everything of org-b's (and of the orphan's) that a plan or a teardown
    /// prints: names in every spelling the kernel uses, client identities,
    /// portal addresses, backstores.
    const ORG_B_FRAGMENTS: &[&str] = &[
        "kadry",
        "ksiegowosc",
        "archiwum",
        "stary",
        "esx-kadry",
        "ksiegowosc-host",
        "esx-archiwum",
        "esx-stary",
        "10.20.0.7",
        "10.20.0.9",
        "10.20.0.11",
        "10.20.0.13",
    ];

    fn leaks<'a>(text: &str, fragments: &[&'a str]) -> Vec<&'a str> {
        fragments.iter().copied().filter(|f| text.contains(*f)).collect()
    }

    #[tokio::test]
    async fn the_node_wide_reconcile_still_serves_every_organisations_targets_and_its_plans_name_them(
    ) {
        // The SERVING side - the restore's `apply` - must stay what it
        // was: every organisation's rows reach the kernel, due removals are
        // carried out, orphans are swept, and it is all in its (node) log.
        //
        // This is also the proof that the other test below is not vacuous:
        // the very executor it uses DOES print org-b's backstore names, host
        // NQNs and portals when it is allowed to touch org-b's rows.
        let (db, kernel) = crowded_node();
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let executor = Executor::Rendering(kernel);
        let report = apply_report(&db, &cipher, None, Reach::Node, &executor)
            .await
            .expect("reconcile");
        let Executor::Rendering(kernel) = &executor else {
            unreachable!()
        };
        let touched = kernel.touched.lock().expect("touched").clone();
        for wwn in [
            wwn_for("iscsi", "helios", "vm-a"),
            wwn_for("iscsi", "helios", "kadry"),
            wwn_for("nvmet", "helios", "ksiegowosc-vm"),
        ] {
            assert!(touched.contains(&format!("apply {wwn}")), "{wwn} not applied: {touched:?}");
        }
        assert!(
            touched.contains(&format!("remove {}", wwn_for("iscsi", "helios", "archiwum"))),
            "the stopped target is taken out: {touched:?}"
        );
        assert!(
            touched.contains(&format!("remove {}", wwn_for("iscsi", "helios", "stary-dysk"))),
            "the orphan is swept: {touched:?}"
        );
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!((report.orphans_removed, report.orphans_failed), (0, 0), "counts are an organisation's");

        let text = report.log.join("\n");
        // The spellings N1 was about, straight out of the real renderer.
        for expected in [
            "core/iblock_0/tentanas_kadry_lun0",
            "nvmet/hosts/nqn.2014-08.org.nvmexpress:uuid:ksiegowosc-host",
            "10.20.0.9",
            "10.20.0.7",
            "acls/iqn.1998-01.com.vmware:esx-kadry",
            "tentanas_stary_dysk_lun0 removed",
            "tentanas_archiwum_lun0 removed",
        ] {
            assert!(text.contains(expected), "the node log lacks {expected}:\n{text}");
        }
    }

    #[tokio::test]
    async fn a_delete_or_import_job_log_carries_nothing_of_another_organisations_kernel_objects() {
        // Critic N1. The target delete and the config import both call
        // `apply_for_org(.., None, org_id)` - this is that call, with the
        // helper replaced by the real renderer. They used to re-apply EVERY
        // organisation's targets and filter the plan's text by name; the
        // backstore `tentanas_kadry_lun0`, the host NQN and the portal went
        // straight through.
        let (db, kernel) = crowded_node();
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let executor = Executor::Rendering(kernel);
        let log = apply_for_org_with(&db, &cipher, None, None, "org-a", &executor)
            .await
            .expect("org-a's reconcile succeeds");
        let text = log.join("\n");
        assert!(leaks(&text, ORG_B_FRAGMENTS).is_empty(), "leaked {:?}:\n{text}", leaks(&text, ORG_B_FRAGMENTS));

        // Not an empty log that passes by saying nothing: org-a's own plan is
        // there. The leftover was swept (see `touched` below) and is not even
        // counted: nothing proves it was org-a's (wave-4 round-2 minor 3).
        assert!(text.contains("core/iblock_0/tentanas_vm_a_lun0"), "{text}");
        assert!(text.contains("10.10.0.5"), "{text}");
        assert!(!text.contains("leftover"), "{text}");
        // Wave-4 critic M1: how many targets the other organisations have is
        // not a tenant's to read, not even as a count.
        assert!(!text.contains("other organisations"), "{text}");

        // STRUCTURAL, not textual: org-b's rows never reached the kernel half.
        let Executor::Rendering(kernel) = &executor else {
            unreachable!()
        };
        let touched = kernel.touched.lock().expect("touched").clone();
        assert_eq!(
            touched,
            vec![
                format!("remove {}", wwn_for("iscsi", "helios", "stary-dysk")),
                format!("apply {}", wwn_for("iscsi", "helios", "vm-a")),
            ],
            "only the leftover and org-a's own row are touched"
        );

        // The same from org-b's side: its own objects, nothing of org-a's.
        let (db, kernel) = crowded_node();
        let executor = Executor::Rendering(kernel);
        let log = apply_for_org_with(&db, &cipher, None, None, "org-b", &executor)
            .await
            .expect("org-b's reconcile succeeds");
        let text = log.join("\n");
        for fragment in ["vm-a", "vm_a", "10.10.0.5", "esx-own", "stary"] {
            assert!(!text.contains(fragment), "org-b reads {fragment}:\n{text}");
        }
        assert!(text.contains("tentanas_kadry_lun0"), "{text}");
        assert!(!text.contains("other organisations"), "{text}");
    }

    #[tokio::test]
    async fn a_leftover_the_delete_cannot_remove_is_not_in_the_job_and_does_not_fail_it() {
        // The error half: the orphan's teardown fails with the helper's own
        // kind of sentence, which names the object and its backstore. Nothing
        // proves the object was org-a's - it may be another organisation's
        // old target - and org-a cannot act on it, so org-a's job does not
        // fail over it (wave-4 critic minor 10). Its error goes to the node
        // log only, and since wave-4 round-2 (critic minor 3) so does the
        // count: the job does not mention it at all.
        let (db, mut kernel) = crowded_node();
        kernel.fail_removals = true;
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let executor = Executor::Rendering(kernel);
        let log = apply_for_org_with(&db, &cipher, None, None, "org-a", &executor)
            .await
            .expect("a leftover that stays does not fail org-a's job");
        let text = log.join("\n");
        assert!(leaks(&text, ORG_B_FRAGMENTS).is_empty(), "{text}");
        assert!(!text.contains("leftover"), "not counted in the tenant's job: {text}");
        assert!(!text.contains("stary"), "{text}");
        // The job still carries org-a's own work, so its silence about the
        // leftover is not an empty log.
        assert!(text.contains("core/iblock_0/tentanas_vm_a_lun0"), "{text}");
    }

    #[tokio::test]
    async fn a_one_target_save_never_touches_a_row_of_another_organisation() {
        // `Some(target_id)` is the wizard save: one row, and only while the
        // caller owns it - an id of another organisation's target reaches
        // nothing, and no orphan is swept by a save.
        let (db, kernel) = crowded_node();
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let executor = Executor::Rendering(kernel);
        let theirs = "0191f2c0-0000-7000-8000-00000000b001";
        let log = apply_for_org_with(&db, &cipher, None, Some(theirs), "org-a", &executor)
            .await
            .expect("nothing to do is success");
        let Executor::Rendering(kernel) = &executor else {
            unreachable!()
        };
        assert!(kernel.touched.lock().expect("touched").is_empty());
        let text = log.join("\n");
        assert!(leaks(&text, ORG_B_FRAGMENTS).is_empty(), "{text}");
        assert!(!text.contains("other organisations"), "a save has nobody else to account for: {text}");

        let ours = "0191f2c0-0000-7000-8000-00000000a001";
        apply_for_org_with(&db, &cipher, None, Some(ours), "org-a", &executor)
            .await
            .expect("our save");
        assert_eq!(
            *kernel.touched.lock().expect("touched"),
            vec![format!("apply {}", wwn_for("iscsi", "helios", "vm-a"))]
        );
    }

    #[test]
    fn the_node_alert_claims_an_alert_per_target_only_for_the_targets_that_really_got_one() {
        // Critic MINOR 2: "each one's organisation has an alert naming it"
        // was written whatever had been raised.
        let (db, ours, _) = two_org_targets();
        let mut ghost = ours.clone();
        ghost.target_id = "t-without-a-row".into();
        ghost.name = "widmo".into();
        // A failing target nobody owns: its alert is written, and no tenant
        // can list it - so it does not count.
        let raised = report_target_failures(
            &db,
            SweepKind::Remove,
            &[failure(&ours, "busy"), failure(&ghost, "busy")],
            true,
        );
        assert_eq!(raised, 1);

        let all = node_sweep_detail(2, 2, false);
        assert!(all.contains("each one's organisation has an alert naming it"), "{all}");
        let some = node_sweep_detail(3, 1, false);
        assert!(!some.contains("each one's"), "{some}");
        assert!(some.contains("1 of them has an alert"), "{some}");
        assert!(node_sweep_detail(3, 2, false).contains("2 of them have an alert"));
        assert!(some.contains("the node log names them all"), "{some}");
        let none = node_sweep_detail(2, 0, true);
        assert!(!none.contains("alert naming"), "{none}");
        assert!(none.starts_with("2 block target(s)"), "{none}");
        assert!(none.contains("the node log names them"), "{none}");
        assert!(none.contains("the reconcile itself could not run"), "{none}");
    }

    #[test]
    fn an_open_node_alert_from_before_a_restart_loses_its_old_detail_and_none_is_invented() {
        // Critic MINOR 3: an older build wrote every failing target's name
        // into this node-wide row, which every tenant lists.
        let (db, _, theirs) = two_org_targets();

        // Nothing open: the rewrite must not raise an alert out of nothing.
        rewrite_stale_sweep_alert(&db);
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());

        store::raise_alert(
            &db,
            SWEEP_ALERT_KEY,
            "warning",
            "node",
            "targets",
            SWEEP_ALERT_TITLE,
            &format!("{}: configfs refused the write", theirs.name),
        )
        .expect("the old build's row");
        let before = store::list_alerts_for_org(&db, "org-a", true).expect("org-a");
        assert!(before[0].detail.contains("ksiegowosc-vm"), "the premise: org-a reads it");

        rewrite_stale_sweep_alert(&db);
        let after = store::list_alerts_for_org(&db, "org-a", true).expect("org-a");
        assert_eq!(after.len(), 1, "still open - the condition may still hold");
        assert_eq!(after[0].alert_id, before[0].alert_id);
        assert_eq!(after[0].raised_at, before[0].raised_at, "since when is kept");
        assert_eq!(after[0].detail, SWEEP_ALERT_RESTARTED);
        assert!(!after[0].detail.contains("ksiegowosc"));
        assert_eq!(after[0].code, "targets_sweep_stale");
        assert!(after[0].params.is_empty(), "{:?}", after[0].params);
    }

    #[test]
    fn a_saved_target_keeps_its_name_so_its_alert_subject_cannot_go_stale() {
        // Critic MINOR 7: a refreshed alert keeps its `subject_id` while its
        // owner is looked up from the name passed now - harmless only as long
        // as a target cannot be renamed. The name is the last component of
        // the IQN/NQN, and `upsert_target`'s conflict branch never writes it;
        // this pins that, so a rename feature has to come through here and
        // meet the alert first.
        let (db, ours, _) = two_org_targets();
        let mut renamed = ours.clone();
        renamed.name = "vm-b".into();
        store::upsert_target(&db, "org-a", &renamed).expect("save");
        let rows = store::list_targets(&db).expect("rows");
        let row = rows.iter().find(|t| t.target_id == ours.target_id).expect("row");
        assert_eq!(row.name, "vm-a");
    }

    #[test]
    fn a_target_job_log_never_names_another_organisations_target() {
        // The critic's MAJOR 1: a save of org A's target is scoped in the
        // KERNEL half only; the judging half logs every target of the node
        // whose state changed. These are the lines `evaluate_rows` and the
        // apply loops really produce.
        let (db, ours, theirs) = two_org_targets();
        let owners = store::target_owners(&db).expect("owners");
        let markers = foreign_target_markers(&db, "org-a").expect("markers");
        let log = vec![
            format!("{}: the backing volume is missing", theirs.name),
            format!("{}: the drift alert was not written: locked", theirs.name),
            format!("{}: applied", ours.name),
            format!("{}: no row behind it any more, removing", theirs.wwn),
        ];

        let (seen, error) = scope_outcome(log.clone(), &[], &owners, &markers, "org-a");
        assert_eq!(seen, vec![format!("{}: applied", ours.name)]);
        assert!(error.is_none(), "nothing failed");

        // A failure of our own target is named; its text is kept unless it
        // names the other organisation's target. A failure that is not ours
        // cannot reach here (`apply_report` touches only our rows), and if
        // one did it would be neither named nor counted.
        let failed = vec![
            failure(&ours, "the helper refused the plan"),
            failure(&theirs, "the helper refused the plan"),
        ];
        let (_, error) = scope_outcome(log.clone(), &failed, &owners, &markers, "org-a");
        let error = error.expect("the job fails");
        assert_eq!(error, "vm-a: the helper refused the plan");
        assert!(!error.contains("other target"), "{error}");

        let leaking = vec![failure(&ours, &format!("port 3260 is held by {}", theirs.wwn))];
        let (_, error) = scope_outcome(log.clone(), &leaking, &owners, &markers, "org-a");
        let error = error.expect("the job fails");
        assert!(error.starts_with("vm-a: "), "our target still hears it failed: {error}");
        assert!(!error.contains(&theirs.wwn), "{error}");

        // The other organisation reads its own lines and not ours.
        let markers_b = foreign_target_markers(&db, "org-b").expect("markers");
        let (seen_b, _) = scope_outcome(log, &[], &owners, &markers_b, "org-b");
        assert!(seen_b.iter().all(|l| !l.contains("vm-a:")), "{seen_b:?}");
        assert!(seen_b.iter().any(|l| l.contains("ksiegowosc-vm")), "{seen_b:?}");

        // An empty org id owns nothing: the job still fails, naming nothing.
        let (_, error) = scope_outcome(Vec::new(), &failed, &owners, &markers, "");
        assert_eq!(
            error.as_deref(),
            Some("a target of this job changed while it was reconciled; the node log has the error")
        );
    }

    #[test]
    fn a_failing_reconcile_alerts_each_target_s_own_organisation_and_the_node_alert_only_counts() {
        // The critic's MAJOR 2: the node-wide alert (no owner, listed to every
        // tenant, forwarded fleet-wide) carried "{name}: {error}" for every
        // failing target of every organisation.
        let (db, ours, theirs) = two_org_targets();
        let failed = vec![
            failure(&ours, "configfs refused the write"),
            failure(&theirs, &format!("the port is shared with {}", ours.wwn)),
        ];

        // Below the clock's threshold nothing is raised.
        assert_eq!(report_target_failures(&db, SweepKind::Apply, &failed, false), 0);
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());

        let alerted = report_target_failures(&db, SweepKind::Apply, &failed, true);
        assert_eq!(alerted, 2, "both targets have an owner, so both alerts are readable");
        let a = store::list_alerts_for_org(&db, "org-a", true).expect("org-a");
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a[0].subject_kind, "target");
        assert!(a[0].title.contains("vm-a"), "{}", a[0].title);
        assert_eq!(a[0].detail, "configfs refused the write");
        assert_eq!(a[0].code, "target_not_applied");
        assert_eq!(a[0].params.get("target").map(String::as_str), Some("vm-a"));
        assert_eq!(a[0].params.get("error").map(String::as_str), Some("configfs refused the write"));
        let b = store::list_alerts_for_org(&db, "org-b", true).expect("org-b");
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].title.contains("ksiegowosc-vm"));
        assert!(!b[0].detail.contains(&ours.wwn), "org B never reads org A's target: {}", b[0].detail);
        // The withheld error is withheld from the parameters too.
        assert_eq!(b[0].code, "target_not_applied");
        assert!(!b[0].params.contains_key("error"), "{:?}", b[0].params);
        assert!(!format!("{:?}", b[0].params).contains(&ours.wwn));
        assert!(!format!("{a:?}").contains("ksiegowosc"), "org A reads nothing of org B's: {a:?}");

        // The node-wide sentence: how many, never which.
        let node = node_sweep_detail(failed.len(), alerted, true);
        assert!(node.starts_with("2 block target(s)"), "{node}");
        assert!(!node.contains("vm-a") && !node.contains("ksiegowosc"), "{node}");

        // The removal sweep's run cannot close what only the apply sweep judges.
        report_target_failures(&db, SweepKind::Remove, &[], false);
        assert_eq!(store::list_alerts(&db, true).expect("alerts").len(), 2);

        // Our target recovers: its alert closes, theirs stays open.
        report_target_failures(&db, SweepKind::Apply, &failed[1..], true);
        assert!(store::list_alerts_for_org(&db, "org-a", true).expect("org-a").is_empty());
        assert_eq!(store::list_alerts_for_org(&db, "org-b", true).expect("org-b").len(), 1);

        // Nothing pending any more: every alert of the sweep closes.
        report_target_failures(&db, SweepKind::Apply, &[], false);
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());

        // A deleted target takes its reconcile alert with it.
        report_target_failures(&db, SweepKind::Remove, &failed[..1], true);
        assert_eq!(store::list_alerts(&db, true).expect("alerts").len(), 1);
        forget_alerts(&db, &ours.target_id).expect("forget");
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());

        assert_eq!(
            reconcile_alert_target(SweepKind::Apply, &reconcile_alert_key(SweepKind::Apply, "t-a")),
            Some("t-a")
        );
        assert_eq!(reconcile_alert_target(SweepKind::Remove, &reconcile_alert_key(SweepKind::Apply, "t-a")), None);
        assert_eq!(reconcile_alert_target(SweepKind::Apply, &drift_alert_key("t-a")), None);
    }

    #[test]
    fn an_unmeasurable_nvme_target_reports_unknown_and_never_a_confident_zero() {
        // OWNER DECISION (2026-09-04): read the controllers from debugfs where
        // the node publishes them, and say "cannot know" where it does not.
        // The pair matters because `0` and "unknown" drive different UI: the
        // delete dialog states its blast radius from this number.
        let nvme = target("nvmet");
        let unknown = tentanas_helper::block::NvmetSessions::unavailable("no debugfs here");
        let (list, known) = sessions_from(&nvme, &unknown);
        assert!(list.is_empty() && !known);

        let mut seen = tentanas_helper::block::NvmetSessions {
            available: true,
            ..Default::default()
        };
        // A subsystem the kernel knows about with nobody attached is a MEASURED
        // zero - known, empty.
        seen.controllers.insert(nvme.wwn.clone(), Vec::new());
        let (list, known) = sessions_from(&nvme, &seen);
        assert!(list.is_empty() && known);

        seen.controllers.insert(
            nvme.wwn.clone(),
            vec![
                tentanas_helper::block::NvmetController {
                    cntlid: "1".into(),
                    hostnqn: "nqn.2014-08.org.nvmexpress:uuid:esx01".into(),
                    host_traddr: "192.168.10.24".into(),
                    port: "1".into(),
                    // Measured on a live association; carried verbatim and
                    // never branched on.
                    state: "ready".into(),
                },
                // A controller the kernel has not named yet is still a live
                // association, so it is listed - without a name, and never by
                // its controller id (no ids in the GUI).
                tentanas_helper::block::NvmetController {
                    cntlid: "2".into(),
                    ..Default::default()
                },
            ],
        );
        let (list, known) = sessions_from(&nvme, &seen);
        assert!(known);
        // The same split as every other protocol here: `client` is WHERE the
        // session came from (nvmet's measured `host_traddr`), `user` is the
        // identity it declared. They are not interchangeable - the NQN is the
        // client-declared half.
        assert_eq!(
            list.iter().map(|s| s.client.as_str()).collect::<Vec<_>>(),
            vec!["192.168.10.24", ""]
        );
        assert_eq!(
            list.iter().map(|s| s.user.as_str()).collect::<Vec<_>>(),
            vec!["nqn.2014-08.org.nvmexpress:uuid:esx01", ""]
        );
        // No controller id reaches the wire, anywhere in a session.
        for s in &list {
            assert!(
                [&s.client, &s.user, &s.address, &s.state].iter().all(|f| *f != "2" && !f.contains("controller")),
                "{s:?}"
            );
        }
        // Owner decision D2: a subsystem WITHOUT an allowlist shows no address
        // and no state; with one, both are the kernel's own words.
        assert!(list.iter().all(|s| s.address.is_empty() && s.state.is_empty()), "{list:?}");
        let mut listed = nvme.clone();
        listed.initiators = vec!["nqn.2014-08.org.nvmexpress:uuid:esx01".into()];
        let (list, _) = sessions_from(&listed, &seen);
        assert_eq!(list[0].address, "192.168.10.24");
        assert_eq!(list[0].state, "ready");
        // The sampler's key stays internal: cntlid@address, never on the wire.
        let (readings, _) = readings_from(&listed, &seen);
        assert_eq!(readings[0].key, session_key(boot_id(), "1@192.168.10.24"));
        // iSCSI never depends on any of this: LIO publishes its sessions in
        // configfs, which any user can read - so a node that cannot read
        // debugfs still KNOWS an iSCSI target's session count. (Whether it
        // knows it in a given moment is `sessions`' own answer: an ACL whose
        // `info` will not read makes the count unknown there too, the same
        // three-state the prune uses.)
        assert!(sessions_from(&target("iscsi"), &unknown).1);
    }

    #[test]
    fn an_orphan_is_only_an_object_carrying_this_apps_own_authority() {
        // A delete whose job failed leaves the kernel object with no row.
        // `apply` then removes it - so the property that keeps this safe is
        // that ONLY names under this app's own WWN authority are candidates.
        // A target somebody made by hand, or another tool's, is never touched.
        //
        // This calls `orphans_in`, the real walk, against directories the test
        // builds. The previous version restated the filter over a list of
        // strings, which meant deleting the authority check from the function
        // would have left it green - and `orphans()` had no caller in any test
        // at all.
        // Cleaned up by `Drop` and tagged with the thread, so a panic in the
        // middle leaves nothing behind and two tests of this shape cannot
        // collide - the previous version keyed only on the pid and swept up
        // only if every assertion passed.
        let tree = TempTree::new("orphans");
        let iscsi = tree.dir("target/iscsi");
        let nvmet = tree.dir("nvmet/subsystems");

        let rows = vec![target("iscsi")];
        let mine = rows[0].wwn.clone();
        // Three iSCSI names in the kernel: ours WITH a row, ours WITHOUT one,
        // and one that is not ours at all.
        for name in [
            mine.as_str(),
            "iqn.2026-09.local.tentaflow:helios.zapomniany",
            "iqn.1998-01.com.vmware:recznie",
        ] {
            std::fs::create_dir_all(iscsi.join(name)).expect("object");
        }
        // …and the nvmet side, which uses the other prefix.
        for name in [
            "nqn.2026-09.local.tentaflow:helios.stary",
            "nqn.2014-08.org.nvmexpress:uuid:obcy",
        ] {
            std::fs::create_dir_all(nvmet.join(name)).expect("object");
        }

        let found = orphans_in(
            &iscsi.display().to_string(),
            &nvmet.display().to_string(),
            &rows,
        );
        assert_eq!(
            found,
            vec![
                (
                    "iscsi".to_string(),
                    "iqn.2026-09.local.tentaflow:helios.zapomniany".to_string()
                ),
                (
                    "nvmet".to_string(),
                    "nqn.2026-09.local.tentaflow:helios.stary".to_string()
                ),
            ],
            "only this app's own names, and only the ones with no row"
        );
        // The counter-examples, said out loud: the row's own object is not an
        // orphan, and a foreign name is not one however long it sits there.
        assert!(!found.iter().any(|(_, n)| *n == mine));
        assert!(!found.iter().any(|(_, n)| n.contains("vmware")));
        assert!(!found.iter().any(|(_, n)| n.contains("nvmexpress")));

        // A directory that does not exist is not an error - a node that never
        // served NVMe-oF has no `subsystems/` at all.
        let nowhere = iscsi.join("nie-ma-takiego-katalogu").display().to_string();
        let none = orphans_in(&nowhere, &nowhere, &rows);
        assert!(none.is_empty());

        // And the WRAPPER, which had no caller in any test: it composes the
        // two configfs paths, and a typo in either is invisible everywhere
        // else. Asserted as strings, then run - on a host with no configfs it
        // finds nothing, which is the only outcome this machine can produce
        // and is still an execution of the real function.
        let (iscsi_dir, nvmet_dir) = orphan_dirs();
        assert_eq!(iscsi_dir, "/sys/kernel/config/target/iscsi");
        assert_eq!(nvmet_dir, "/sys/kernel/config/nvmet/subsystems");
        assert!(orphans(&rows).iter().all(|(_, n)| n != &mine));
    }

    #[test]
    fn a_static_acl_session_counts_even_though_lio_leaves_it_out_of_dynamic_sessions() {
        // `dynamic_sessions` lists only GENERATED ACLs, and an allowlisted
        // target has none - so the safer targets would have reported zero
        // sessions while clients were writing, and the delete dialog would have
        // understated its own blast radius.
        assert!(acl_info_connected(
            "InitiatorName: iqn.1998-01.com.vmware:esx01\nInitiatorAlias: esx01\nLIO Session ID: 3"
        ));
        assert!(!acl_info_connected(
            "No active iSCSI Session for Initiator Endpoint: iqn.1998-01.com.vmware:esx01"
        ));
        assert!(!acl_info_connected(""));
        assert!(!acl_info_connected("   \n"));
    }

    #[test]
    fn an_ipv6_only_interface_is_listed_as_unusable_rather_than_dropped() {
        // IPv6 is a self-limitation of this slice, not a kernel one, so an
        // IPv6-only interface is SHOWN with that reason instead of leaving the
        // picker empty and unexplained.
        //
        // The consequences are asserted, not the predicate. Restating
        // `is_ipv4()` here agreed with every implementation that was any
        // function of the address family - including one that dropped the row
        // entirely - and on a host with only `lo` the loop ran zero times.
        let listed = vec![
            NasBlockInterface {
                name: "lan0".into(),
                address: "fe80::1".into(),
                supported: false,
                ..Default::default()
            },
            NasBlockInterface {
                name: "storage0".into(),
                address: "10.10.0.5".into(),
                supported: true,
                ..Default::default()
            },
        ];
        // Unsupported means "no address a portal can bind", which is what the
        // whole address rule is built on…
        assert!(bindable_addresses(&listed, "lan0").is_empty());
        assert_eq!(primary_address(&listed, "lan0"), None);
        // …and it means it in the handler too: an explicit re-pick onto such
        // an interface is an ERROR, never an empty address that would become a
        // portal on nothing.
        let stored = vec![portal_for("iscsi", "storage0", "10.10.0.5", "tcp")];
        let asked = vec![portal_for("iscsi", "lan0", "", "tcp")];
        let refused = portals_for_update("iscsi", &stored, &asked, true, &listed)
            .expect_err("an interface with no bindable address is refused");
        assert!(
            refused.to_string().contains("a portal can bind"),
            "{refused}"
        );
        // But it is NOT dropped from the list the picker renders - that is the
        // difference between "you cannot pick this and here is why" and "your
        // node has no interfaces".
        assert_eq!(listed.iter().filter(|i| !i.supported).count(), 1);

        // On this host, whatever it is: the flag is about the address family
        // and nothing else, and no interface is silently missing an answer.
        for iface in interfaces() {
            assert!(!iface.address.is_empty(), "{iface:?}");
            if iface.supported {
                assert!(
                    iface.address.parse::<std::net::Ipv4Addr>().is_ok(),
                    "a bindable address must be one LIO and nvmet can take: {iface:?}"
                );
            }
        }
    }
    /// Critic wave 10, R2-1: only a drifted target that is IN THE KERNEL is
    /// frozen for the sharing stop; the same row after a reboot (configfs
    /// empty) serves nothing and holds nothing back.
    #[test]
    fn a_drifted_target_blocks_the_stop_only_while_it_is_in_the_kernel() {
        let row = TargetRow {
            target_id: "t1".into(),
            name: "vm-store".into(),
            protocol: "iscsi".into(),
            wwn: "iqn.2026-09.local.tentaflow:vm-store".into(),
            enabled: true,
            auth_method: "none".into(),
            portals: vec![NasTargetPortal { interface: "eth9".into(), address: "192.0.2.10".into(), port: 3260, ..Default::default() }],
            ..Default::default()
        };
        let nowhere: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let frozen = |in_kernel: bool| {
            frozen_among(vec![row.clone()], &|_| true, &nowhere, &|_| in_kernel, &|_| true)
                .into_iter()
                .map(|t| t.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(frozen(true), vec!["vm-store".to_string()], "serving with a moved portal: the stop is refused");
        assert!(frozen(false).is_empty(), "not in the kernel: nothing frozen serves");
        let disabled = TargetRow { enabled: false, ..row.clone() };
        assert!(frozen_among(vec![disabled], &|_| true, &nowhere, &|_| true, &|_| true).is_empty());
    }


    // ----- wave 12 (MAJOR 27): sessions, sampler, Nasłuch, F2, Opis, Rozłącz -----

    /// rig11's bytes (`dynamic-sessions-bytes.log`).
    const DYNAMIC_ONE: &[u8] = b"iqn.2004-10.com.ubuntu:01:35ed4c1b7a\n\x00";

    const INFO_ACTIVE: &str = "InitiatorName: iqn.1994-05.com.redhat:vmhost-01\nInitiatorAlias: vmhost-01\nLIO Session ID: 7   ISID: 0x00 02 3d 00 00 01  TSIH: 7  SessionType: Normal\nSession State: TARG_SESS_STATE_LOGGED_IN\n---------------------[iSCSI Session Values]-----------------------\n  CmdSN/WR  :  CmdSN/WC  :  ExpCmdSN  :  MaxCmdSN  :     ITT    :     TTT\n 0x00000040   0x00000040   0x0000004a   0x00000089   0x0000004a   0x00000048\n----------------------[iSCSI Connections]-------------------------\nCID: 0  Connection State: TARG_CONN_STATE_LOGGED_IN\n   Address 10.10.0.21 TCP  StatSN: 0x3cded8e9\n";

    fn write(tree: &TempTree, rel: &str, bytes: &[u8]) {
        let path = tree.0.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parent");
        std::fs::write(path, bytes).expect("write");
    }

    fn memory_db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        std::sync::Arc::new(crate::db::Db::from_connection(conn))
    }

    #[test]
    fn the_kernels_trailing_nul_is_not_a_phantom_session() {
        // MAJOR 27 F1: `lines().map(str::trim)` kept "\0" as a session name.
        let text = String::from_utf8(DYNAMIC_ONE.to_vec()).expect("utf-8");
        let parsed = parse_dynamic_sessions(&text);
        assert_eq!(parsed.len(), 1, "{parsed:?}");
        assert_eq!(parsed[0].user, "iqn.2004-10.com.ubuntu:01:35ed4c1b7a");
        // Through the configfs reader as well, from the file the kernel writes.
        let tree = TempTree::new("f1");
        let row = target("iscsi");
        write(&tree, &format!("iscsi/{}/tpgt_1/dynamic_sessions", row.wwn), DYNAMIC_ONE);
        tree.dir(&format!("iscsi/{}/tpgt_1/acls", row.wwn));
        let (found, known) = iscsi_readings_in(&tree.0, &row);
        assert!(known);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(!found.iter().any(|s| s.identity.contains('\0')));
    }

    /// Critic wave 12 R2-3: a target stopped and started within one tick
    /// re-creates its TPG, and LIO's session ids restart on the same boot.
    /// The TPG's incarnation in the key makes the first session after the
    /// restart a NEW one, even under the same number and with no gap sampled.
    #[test]
    fn a_tpg_created_again_starts_a_new_session_under_the_same_number() {
        let tree = TempTree::new("tpg-incarnation");
        let mut row = target("iscsi");
        let who = "iqn.1994-05.com.redhat:vmhost-01";
        row.initiators = vec![who.into()];
        let tpg_rel = format!("iscsi/{}/tpgt_1", row.wwn);
        write(&tree, &format!("{tpg_rel}/acls/{who}/info"), INFO_ACTIVE.as_bytes());
        let (before, _) = iscsi_readings_in(&tree.0, &row);
        // Stop and start: the TPG goes and comes back with the same session id.
        // The old one is moved aside rather than deleted, so its inode stays
        // taken and the new TPG cannot be handed the same number by this
        // filesystem (configfs never reuses one for a live item either).
        std::fs::rename(tree.0.join(&tpg_rel), tree.0.join("stopped-tpg")).expect("stopped");
        write(&tree, &format!("{tpg_rel}/acls/{who}/info"), INFO_ACTIVE.as_bytes());
        let (after, _) = iscsi_readings_in(&tree.0, &row);
        assert_ne!(before[0].key, after[0].key, "a new incarnation, a new key");
        assert!(after[0].key.ends_with("#7"), "{}", after[0].key);
        let db = memory_db();
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let sample = |key: &str, at: &str| {
            store::record_target_seen(&db, &row.target_id, &[(who.to_string(), key.to_string(), "10.10.0.21".into())], at).expect("record")
        };
        sample(&before[0].key, "2026-09-26T09:00:00Z");
        sample(&after[0].key, "2026-09-26T09:00:15Z");
        let seen = store::target_seen(&db, &row.target_id).expect("seen");
        assert_eq!(seen[0].session_since, "2026-09-26T09:00:15Z", "the restart is a new session");
        // An empty raw key stays empty (a generated session has no identity),
        // and an unknown incarnation leaves the key as it was.
        assert_eq!(with_incarnation("123", ""), "");
        assert_eq!(with_incarnation("", "7"), "7");
    }

    #[test]
    fn an_allowlisted_session_carries_the_kernels_address_and_state_and_an_internal_key() {
        let tree = TempTree::new("acl-info");
        let mut row = target("iscsi");
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into(), "iqn.1994-05.com.redhat:vmhost-02".into()];
        let acls = format!("iscsi/{}/tpgt_1/acls", row.wwn);
        write(&tree, &format!("{acls}/iqn.1994-05.com.redhat:vmhost-01/info"), INFO_ACTIVE.as_bytes());
        write(
            &tree,
            &format!("{acls}/iqn.1994-05.com.redhat:vmhost-02/info"),
            b"No active iSCSI Session for Initiator Endpoint: iqn.1994-05.com.redhat:vmhost-02\n",
        );
        let (readings, known) = iscsi_readings_in(&tree.0, &row);
        assert!(known);
        assert_eq!(readings.len(), 1, "the idle ACL is no session");
        assert_eq!(readings[0].identity, "iqn.1994-05.com.redhat:vmhost-01");
        assert_eq!(readings[0].address, "10.10.0.21");
        assert_eq!(readings[0].state, "LOGGED_IN");
        let tpg = tree.0.join(format!("iscsi/{}/tpgt_1", row.wwn));
        assert_eq!(readings[0].key, session_key(boot_id(), &with_incarnation(&incarnation(&tpg), "7")));
        let wire = to_wire_session(&row, &readings[0]);
        assert_eq!((wire.address.as_str(), wire.state.as_str()), ("10.10.0.21", "LOGGED_IN"));
        // No session id, ISID or TSIH anywhere on the wire.
        let json = serde_json::to_string(&wire).expect("json");
        for leaked in ["\"7\"", "0x00 02", "TSIH", "ISID", "Session ID"] {
            assert!(!json.contains(leaked), "{leaked} in {json}");
        }
        // D2: the same reading on a target without an allowlist shows neither.
        let mut open = row.clone();
        open.initiators.clear();
        let wire = to_wire_session(&open, &readings[0]);
        assert!(wire.address.is_empty() && wire.state.is_empty(), "{wire:?}");
        // An `info` that reads empty makes the count unknown, never lower.
        write(&tree, &format!("{acls}/iqn.1994-05.com.redhat:vmhost-02/info"), b"");
        assert!(!iscsi_readings_in(&tree.0, &row).1);
    }

    #[test]
    fn an_open_row_over_an_allowlisted_kernel_is_refused_by_the_helpers_plan() {
        // SECURITY (MAJOR 27 F2): the kernel-side backstop. (Emptying an
        // allowlisted row's list CLOSES it since migration 30 - see
        // `an_allowlisted_row_emptied_by_hand_stays_closed`.)
        let one = vec!["iqn.1994-05.com.redhat:vmhost-01".to_string()];

        // Through the SAME spec builder the
        // apply uses (`iscsi_spec` inside `preview_in`): a row whose list was
        // emptied some other way, over a TPG that is allowlisted in the
        // kernel, renders no plan at all instead of one that opens it.
        let tree = TempTree::new("f2-core");
        let mut row = target("iscsi");
        let tpg = format!("iscsi/{}/tpgt_1", row.wwn);
        write(&tree, &format!("{tpg}/attrib/generate_node_acls"), b"0\n");
        write(&tree, &format!("{tpg}/acls/{}/info", one[0]), INFO_ACTIVE.as_bytes());
        row.initiators.clear();
        let refused = preview_in(&row, &tree.0, &tree.0).expect_err("never opened");
        assert!(refused.to_string().contains("refusing to open an allowlisted target"), "{refused}");
        row.initiators = one.clone();
        let text = preview_in(&row, &tree.0, &tree.0).expect("the list kept");
        assert!(!text.contains("generate_node_acls = 1"), "{text}");
        // nvmet: the same through `nvmet_spec` - an emptied host list is
        // `allow_any_host`, refused over a subsystem that links a host.
        let mut nvme = target("nvmet");
        let host = "nqn.2014-08.org.nvmexpress:uuid:9f2c0000-0000-0000-0000-00000000a17b";
        let allowed = tree.dir(&format!("subsystems/{}/allowed_hosts", nvme.wwn));
        tree.dir(&format!("hosts/{host}"));
        std::os::unix::fs::symlink(tree.0.join("hosts").join(host), allowed.join(host)).expect("link");
        write(&tree, &format!("subsystems/{}/attr_allow_any_host", nvme.wwn), b"0\n");
        nvme.initiators.clear();
        let refused = preview_in(&nvme, &tree.0, &tree.0).expect_err("never opened");
        assert!(refused.to_string().contains("refusing to open an allowlisted subsystem"), "{refused}");
    }

    #[test]
    fn a_description_is_trimmed_bounded_and_only_for_a_listed_initiator() {
        let list = vec!["iqn.1994-05.com.redhat:vmhost-01".to_string()];
        let asked = |k: &str, v: &str| BTreeMap::from([(k.to_string(), v.to_string())]);
        let kept = clean_descriptions(&list, &asked(&list[0], "  Proxmox vmhost-01 ")).expect("ok");
        assert_eq!(kept.get(&list[0]).map(String::as_str), Some("Proxmox vmhost-01"));
        // Blank falls away rather than storing an empty description.
        assert!(clean_descriptions(&list, &asked(&list[0], "   ")).expect("ok").is_empty());
        assert_eq!(clean_descriptions(&list, &asked("iqn.x:other", "x")), Err(DESCRIPTION_UNLISTED));
        assert_eq!(clean_descriptions(&list, &asked(&list[0], &"ą".repeat(81))), Err(DESCRIPTION_TOO_LONG));
        assert!(clean_descriptions(&list, &asked(&list[0], &"ą".repeat(80))).is_ok(), "80 characters, not bytes");
        assert_eq!(clean_descriptions(&list, &asked(&list[0], "a\u{7}b")), Err(DESCRIPTION_INVALID));
        assert_eq!(clean_descriptions(&list, &asked(&list[0], "a\nb")), Err(DESCRIPTION_INVALID));
    }

    #[test]
    fn a_description_survives_the_store_and_leaves_with_its_initiator() {
        let db = memory_db();
        let mut row = target("iscsi");
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into(), "iqn.1994-05.com.redhat:vmhost-02".into()];
        row.initiator_descriptions = BTreeMap::from([("iqn.1994-05.com.redhat:vmhost-01".into(), "Proxmox vmhost-01".into())]);
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let back = store::target(&db, "org-a", &row.target_id).expect("read").expect("row");
        assert_eq!(back.initiator_descriptions, row.initiator_descriptions);
        assert_eq!(to_protocol(&back, 0, true).initiator_descriptions, row.initiator_descriptions);
        row.initiators.remove(0);
        row.initiator_descriptions.clear();
        store::upsert_target(&db, "org-a", &row).expect("update");
        let back = store::target(&db, "org-a", &row.target_id).expect("read").expect("row");
        assert!(back.initiator_descriptions.is_empty());
    }

    #[test]
    fn the_sampler_keeps_a_session_start_moves_last_seen_and_restarts_on_a_reconnect() {
        let db = memory_db();
        let row = target("iscsi");
        store::upsert_target(&db, "org-a", &row).expect("insert");
        assert!(!store::target_seen_since(&db).expect("since").is_empty(), "migration 29 notes when recording began");
        let who = "iqn.1994-05.com.redhat:vmhost-01".to_string();
        let boot = "b-1";
        let seen = |key: &str, at: &str| {
            store::record_target_seen(&db, &row.target_id, &[(who.clone(), session_key(boot, key), "10.10.0.21".into())], at).expect("record")
        };
        let first = |db: &DbPool| store::target_seen(db, &row.target_id).expect("rows").remove(0);
        assert_eq!(seen("7", "2026-09-26T10:00:00Z"), 1);
        // Within a minute and nothing moved: no write at all (MINOR 10).
        assert_eq!(seen("7", "2026-09-26T10:00:20Z"), 0);
        assert_eq!(first(&db).last_seen_at, "2026-09-26T10:00:00Z");
        assert_eq!(seen("7", "2026-09-26T10:01:05Z"), 1);
        assert_eq!(first(&db).session_since, "2026-09-26T10:00:00Z", "the same session keeps its start");
        assert_eq!(first(&db).last_seen_at, "2026-09-26T10:01:05Z");
        // A new LIO Session ID is a reconnect: the duration starts again.
        seen("8", "2026-09-26T10:01:25Z");
        assert_eq!(first(&db).session_since, "2026-09-26T10:01:25Z");
        // `connected_at` is the session's first sighting, only for the same key.
        let reading = SessionReading { identity: who.clone(), key: session_key(boot, "8"), ..Default::default() };
        let rows = store::target_seen(&db, &row.target_id).expect("rows");
        assert_eq!(with_connected_at(&row, &[reading.clone()], &rows)[0].connected_at.as_deref(), Some("2026-09-26T10:01:25Z"));
        let other = SessionReading { key: session_key(boot, "9"), ..reading.clone() };
        assert_eq!(with_connected_at(&row, &[other], &rows)[0].connected_at, None);
        // A session without a key (a generated one) never gets a duration.
        let keyless = SessionReading { key: String::new(), ..reading };
        assert_eq!(with_connected_at(&row, &[keyless], &rows)[0].connected_at, None);
        // The rows leave with the target.
        assert!(store::delete_target(&db, "org-a", &row.target_id).expect("delete"));
        assert!(store::target_seen(&db, &row.target_id).expect("rows").is_empty());
    }

    #[test]
    fn a_gap_in_the_samples_or_a_reboot_starts_a_new_session_even_under_the_same_number() {
        // Critic wave 12, MAJOR 2.
        let db = memory_db();
        let row = target("iscsi");
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let who = "iqn.1994-05.com.redhat:vmhost-01".to_string();
        let since = |db: &DbPool| store::target_seen(db, &row.target_id).expect("rows").remove(0).session_since;
        let key = session_key("boot-a", "1");
        store::record_target_seen(&db, &row.target_id, &[(who.clone(), key.clone(), String::new())], "2026-09-01T10:00:00Z").expect("seen");
        // A GAP: a measured reading without the initiator closes its session…
        store::record_target_seen(&db, &row.target_id, &[], "2026-09-01T10:00:20Z").expect("absent");
        let closed = store::target_seen(&db, &row.target_id).expect("rows").remove(0);
        assert_eq!(closed.session_key, store::SEEN_SESSION_CLOSED);
        assert_eq!(closed.last_seen_at, "2026-09-01T10:00:00Z", "last seen stays: it is Ostatnie połączenie");
        // …and the same key coming back is a NEW session.
        store::record_target_seen(&db, &row.target_id, &[(who.clone(), key.clone(), String::new())], "2026-09-26T09:00:00Z").expect("back");
        assert_eq!(since(&db), "2026-09-26T09:00:00Z");
        // A REBOOT between two readings, with no gap seen at all (the node
        // was down): LIO restarts its ids, the boot id does not repeat.
        store::record_target_seen(&db, &row.target_id, &[(who.clone(), session_key("boot-b", "1"), String::new())], "2026-09-26T09:05:00Z").expect("rebooted");
        assert_eq!(since(&db), "2026-09-26T09:05:00Z", "session 1 after a reboot is not session 1 before it");
        // An open target's generated session (empty key) also restarts after a gap.
        let open_seen = |db: &DbPool, at: &str| store::record_target_seen(db, &row.target_id, &[(who.clone(), session_key("boot-b", "1"), String::new()), ("iqn.x:open".into(), String::new(), String::new())], at).expect("open");
        open_seen(&db, "2026-09-26T09:06:00Z");
        store::record_target_seen(&db, &row.target_id, &[(who.clone(), session_key("boot-b", "1"), String::new())], "2026-09-26T09:06:20Z").expect("gone");
        open_seen(&db, "2026-09-27T09:00:00Z");
        let open = store::target_seen(&db, &row.target_id).expect("rows").into_iter().find(|r| r.initiator == "iqn.x:open").expect("row");
        assert_eq!(open.session_since, "2026-09-27T09:00:00Z");
        // The boot id is part of the key, and an empty number stays empty.
        assert_eq!(session_key("b", "7"), "b/7");
        assert_eq!(session_key("b", ""), "");
    }

    #[test]
    fn nvme_of_is_sampled_only_from_an_open_view_and_at_most_once_a_minute() {
        let db = memory_db();
        let mut row = target("nvmet");
        row.target_id = "t-nvme-sampler".into();
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let readings = vec![SessionReading { identity: "nqn.2014-08.org.nvmexpress:uuid:esx01".into(), key: "1@10.0.0.9".into(), ..Default::default() }];
        assert!(!sample_nvmet_if_due(&db, &row, &readings, false), "an unmeasured reading writes nothing");
        assert!(store::target_seen(&db, &row.target_id).expect("rows").is_empty());
        assert!(sample_nvmet_if_due(&db, &row, &readings, true));
        assert!(!sample_nvmet_if_due(&db, &row, &readings, true), "within a minute: no second sample");
        assert_eq!(store::target_seen(&db, &row.target_id).expect("rows").len(), 1);
        assert!(!sample_nvmet_if_due(&db, &target("iscsi"), &readings, true), "iSCSI is the tick's");
    }

    #[test]
    fn listening_is_read_from_configfs_and_proc_net_tcp_per_portal() {
        let tree = TempTree::new("listen");
        let mut row = target("iscsi");
        row.portals = vec![NasTargetPortal { interface: "lo".into(), address: "127.0.0.1".into(), port: 3260, transport: "tcp".into() }];
        let tpg = format!("iscsi/{}/tpgt_1", row.wwn);
        // The rows rig11 printed (§L.4): 127.0.0.1:3260 and :4420 listening.
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:0CBC 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 0 1 0000000000000000 100 0 0 10 0\n   1: 0100007F:1144 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 0 1 0000000000000000 100 0 0 10 0\n";
        write(&tree, "proc/net/tcp", tcp.as_bytes());
        let state = |row: &TargetRow| listen_states_in(row, &tree.0, &tree.0, &tree.0.join("proc"), &RdmaView::default())[0].state.clone();
        assert_eq!(state(&row), "not_listening", "no np: nothing of this target listens");
        tree.dir(&format!("{tpg}/np/127.0.0.1:3260"));
        write(&tree, &format!("{tpg}/np/127.0.0.1:3260/iser"), b"0\n");
        write(&tree, &format!("{tpg}/enable"), b"1\n");
        assert_eq!(state(&row), "listening");
        // Measured L3: the port stays open while the TPG is disabled.
        write(&tree, &format!("{tpg}/enable"), b"0\n");
        assert_eq!(state(&row), "target_disabled");
        // The TCP socket does not care about `iser` (measured: it stays with
        // `iser = 1`); the RDMA listener is its own entry (next test).
        write(&tree, &format!("{tpg}/np/127.0.0.1:3260/iser"), b"1\n");
        assert_eq!(state(&row), "target_disabled");
        write(&tree, &format!("{tpg}/np/127.0.0.1:3260/iser"), b"0\n");
        // The kernel did not bind: np present, no LISTEN row.
        write(&tree, "proc/net/tcp", b"  sl  local_address rem_address   st\n");
        assert_eq!(state(&row), "not_listening");
        // Nothing readable at all: not measured, never "not listening".
        std::fs::remove_file(tree.0.join("proc/net/tcp")).expect("rm");
        assert_eq!(state(&row), "unknown");
        // A dual-stack wildcard in tcp6 covers the IPv4 portal.
        write(&tree, "proc/net/tcp6", b"  sl  local_address                         remote_address                        st\n   0: 00000000000000000000000000000000:0CBC 00000000000000000000000000000000:0000 0A 0\n");
        write(&tree, &format!("{tpg}/enable"), b"1\n");
        assert_eq!(state(&row), "listening");

        // nvmet: the port whose addr_* match, linked to this subsystem.
        let mut nvme = target("nvmet");
        nvme.portals = vec![NasTargetPortal { interface: "lo".into(), address: "127.0.0.1".into(), port: 4420, transport: "tcp".into() }];
        write(&tree, "proc/net/tcp", tcp.as_bytes());
        let nstate = |row: &TargetRow| listen_states_in(row, &tree.0, &tree.0, &tree.0.join("proc"), &RdmaView::default())[0].state.clone();
        assert_eq!(nstate(&nvme), "not_listening");
        for (name, value) in [("addr_trtype", "tcp\n"), ("addr_traddr", "127.0.0.1\n"), ("addr_trsvcid", "4420\n")] {
            write(&tree, &format!("ports/2701/{name}"), value.as_bytes());
        }
        tree.dir("ports/2701/subsystems");
        assert_eq!(nstate(&nvme), "not_listening", "a port without our link does not serve us");
        tree.dir(&format!("subsystems/{}", nvme.wwn));
        std::os::unix::fs::symlink(tree.0.join("subsystems").join(&nvme.wwn), tree.0.join("ports/2701/subsystems").join(&nvme.wwn)).expect("link");
        assert_eq!(nstate(&nvme), "listening");
        // An RDMA portal is never "not measured" any more: here the tcp port
        // does not match it, and no RDMA device holds the address.
        nvme.portals[0].transport = "rdma".into();
        assert_eq!(nstate(&nvme), "no_rdma_device");
    }

    fn cm(owner: &str, state: &str, src: &str) -> super::super::rdma::CmId {
        super::super::rdma::CmId {
            device: "m27rxe".into(),
            state: state.into(),
            src: Some(src.parse().unwrap()),
            dst: Some("0.0.0.0:0".parse().unwrap()),
            owner: owner.into(),
        }
    }

    fn rxe_view(ids: std::result::Result<Vec<super::super::rdma::CmId>, ()>) -> RdmaView {
        RdmaView {
            cm_ids: ids.map(|ids| super::super::rdma::CmTable { ids, unread: Vec::new() }),
            probe: super::super::rdma::Probe {
                devices: vec![super::super::rdma::RdmaDevice {
                    device: "m27rxe".into(),
                    state: "ACTIVE".into(),
                    active: true,
                    netdev: "enp5s0".into(),
                    addresses: vec!["192.168.11.11".into()],
                }],
                module_loaded: true,
                module_available: true,
            },
        }
    }

    #[test]
    fn rdma_listening_is_read_from_the_kernels_cm_table_not_from_configfs() {
        // The states rig11 showed (RDMA listeners 2026-09-27, round 2).
        let tree = TempTree::new("listen-rdma");
        let mut row = target("iscsi");
        row.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 3260, transport: "iser".into() }];
        let tpg = format!("iscsi/{}/tpgt_1", row.wwn);
        let np = format!("{tpg}/np/192.168.11.11:3260");
        write(&tree, "proc/net/tcp", b"  sl  local_address rem_address   st\n   0: 0B0BA8C0:0CBC 00000000:0000 0A 0\n");
        let listening = Ok(vec![
            cm("nvmet_rdma", "LISTEN", "192.168.11.11:4420"),
            cm("ib_isert", "LISTEN", "192.168.11.11:3260"),
        ]);
        let read = |row: &TargetRow, view: &RdmaView| {
            listen_states_in(row, &tree.0, &tree.0, &tree.0.join("proc"), view)
                .into_iter()
                .map(|l| (l.transport, l.state, l.rdma_devices))
                .collect::<Vec<_>>()
        };
        let entry = |t: &str, s: &str, d: &[&str]| (t.to_string(), s.to_string(), d.iter().map(|x| x.to_string()).collect::<Vec<_>>());

        // No np: neither listener; with no RDMA device on the address the
        // RDMA one says why the kernel would refuse it.
        assert_eq!(read(&row, &rxe_view(listening.clone())), vec![entry("tcp", "not_listening", &[]), entry("iser", "not_listening", &[])]);
        assert_eq!(read(&row, &RdmaView { cm_ids: Ok(Default::default()), ..Default::default() })[1].1, "no_rdma_device");
        // The np exists and `iser` reads 0 (the write was refused with
        // ENODEV, measured): TCP listens, RDMA does not.
        tree.dir(&np);
        write(&tree, &format!("{np}/iser"), b"0\n");
        write(&tree, &format!("{tpg}/enable"), b"1\n");
        assert_eq!(read(&row, &RdmaView { cm_ids: Ok(Default::default()), ..Default::default() }), vec![entry("tcp", "listening", &[]), entry("iser", "no_rdma_device", &[])]);
        // `iser = 1` and the kernel's ib_isert listener on the device.
        write(&tree, &format!("{np}/iser"), b"1\n");
        assert_eq!(read(&row, &rxe_view(listening.clone())), vec![entry("tcp", "listening", &[]), entry("iser", "listening", &["m27rxe"])]);
        // Measured B5: the TPG disabled keeps the RDMA listener open too.
        write(&tree, &format!("{tpg}/enable"), b"0\n");
        assert_eq!(read(&row, &rxe_view(listening.clone()))[1], entry("iser", "target_disabled", &["m27rxe"]));
        write(&tree, &format!("{tpg}/enable"), b"1\n");
        // Measured E5: configfs still says `iser = 1`, the kernel has no
        // listener - lost, never "listening".
        assert_eq!(
            read(
                &row,
                &rxe_view(Ok(vec![cm("nvmet_rdma", "LISTEN", "192.168.11.11:4420")]))
            )[1],
            entry("iser", "listener_lost", &[])
        );
        // A connected id is not a listener, and another port is not this one.
        assert_eq!(read(&row, &rxe_view(Ok(vec![cm("ib_isert", "CONNECT", "192.168.11.11:3260")])))[1].1, "listener_lost");
        assert_eq!(read(&row, &rxe_view(Ok(vec![cm("ib_isert", "LISTEN", "192.168.11.11:3261")])))[1].1, "listener_lost");
        // The CM table could not be read: not measured.
        assert_eq!(read(&row, &rxe_view(Err(())))[1], entry("iser", "unknown", &[]));

        // NVMe-oF over RDMA: the port's link, then the kernel's listener.
        let mut nvme = target("nvmet");
        nvme.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 4420, transport: "rdma".into() }];
        assert_eq!(read(&nvme, &rxe_view(listening.clone())), vec![entry("rdma", "not_listening", &[])]);
        assert_eq!(read(&nvme, &RdmaView { cm_ids: Ok(Default::default()), ..Default::default() })[0].1, "no_rdma_device");
        for (name, value) in [("addr_trtype", "rdma\n"), ("addr_traddr", "192.168.11.11\n"), ("addr_trsvcid", "4420\n")] {
            write(&tree, &format!("ports/2711/{name}"), value.as_bytes());
        }
        tree.dir("ports/2711/subsystems");
        assert_eq!(read(&nvme, &rxe_view(listening.clone()))[0].1, "not_listening", "a port without our link");
        tree.dir(&format!("subsystems/{}", nvme.wwn));
        std::os::unix::fs::symlink(tree.0.join("subsystems").join(&nvme.wwn), tree.0.join("ports/2711/subsystems").join(&nvme.wwn)).expect("link");
        assert_eq!(read(&nvme, &rxe_view(listening.clone())), vec![entry("rdma", "listening", &["m27rxe"])]);
        assert_eq!(read(&nvme, &rxe_view(Ok(Vec::new())))[0].1, "listener_lost");
        assert_eq!(read(&nvme, &rxe_view(Err(())))[0].1, "unknown");
        // TCP rows of an nvmet target never read the CM table: the same
        // answer with nothing RDMA read at all.
        nvme.portals[0].transport = "tcp".into();
        assert_eq!(read(&nvme, &RdmaView::default())[0].0, "tcp");
    }

    fn connected(owner: &str, src: &str, dst: &str) -> super::super::rdma::CmId {
        super::super::rdma::CmId { dst: Some(dst.parse().unwrap()), ..cm(owner, "CONNECT", src) }
    }

    /// An nvmet port `id` for `address:port` over `trtype`, linking `nqns`.
    fn nvmet_port(tree: &TempTree, id: &str, trtype: &str, address: &str, port: u32, nqns: &[&str]) {
        for (name, value) in [("addr_trtype", trtype.to_string()), ("addr_traddr", address.to_string()), ("addr_trsvcid", port.to_string())] {
            write(tree, &format!("ports/{id}/{name}"), format!("{value}\n").as_bytes());
        }
        tree.dir(&format!("ports/{id}/subsystems"));
        for nqn in nqns {
            tree.dir(&format!("subsystems/{nqn}"));
            std::os::unix::fs::symlink(tree.0.join("subsystems").join(nqn), tree.0.join(format!("ports/{id}/subsystems")).join(nqn)).expect("link");
        }
    }

    /// Critic RDMA r1, MINOR 3: a lost listener other targets share does not
    /// come back when ONE target is stopped and resumed, and the state says
    /// so - an nvmet port other subsystems link, an iSCSI np other portal
    /// groups ask iSER on (the kernel keeps one listener per port / np).
    #[test]
    fn a_lost_listener_other_targets_share_is_told_apart_from_one_that_is_its_own() {
        let tree = TempTree::new("listen-shared");
        let read = |row: &TargetRow| lost_listeners_in(row, &tree.0, &tree.0, &rxe_view(Ok(Vec::new()))).lost;

        let mut nvme = target("nvmet");
        nvme.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 4420, transport: "rdma".into() }];
        nvmet_port(&tree, "2711", "rdma", "192.168.11.11", 4420, &[&nvme.wwn]);
        assert_eq!(read(&nvme).iter().map(|l| l.state.as_str()).collect::<Vec<_>>(), vec!["listener_lost"]);
        let other = "nqn.2026-09.local.tentaflow:helios.other";
        tree.dir(&format!("subsystems/{other}"));
        std::os::unix::fs::symlink(tree.0.join("subsystems").join(other), tree.0.join("ports/2711/subsystems").join(other)).expect("link");
        assert_eq!(read(&nvme).iter().map(|l| l.state.as_str()).collect::<Vec<_>>(), vec!["listener_lost_shared"]);

        let mut iser = target("iscsi");
        iser.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 3260, transport: "iser".into() }];
        let np = format!("iscsi/{}/tpgt_1/np/192.168.11.11:3260", iser.wwn);
        write(&tree, &format!("{np}/iser"), b"1\n");
        assert_eq!(read(&iser)[0].state, "listener_lost");
        // Another portal group on the SAME address:port without iSER, and
        // one with iSER on another port, do not share the RDMA listener.
        write(&tree, "iscsi/iqn.2026-09.local.tentaflow:helios.b/tpgt_1/np/192.168.11.11:3260/iser", b"0\n");
        write(&tree, "iscsi/iqn.2026-09.local.tentaflow:helios.c/tpgt_1/np/192.168.11.11:3261/iser", b"1\n");
        assert_eq!(read(&iser)[0].state, "listener_lost");
        write(&tree, "iscsi/iqn.2026-09.local.tentaflow:helios.b/tpgt_1/np/192.168.11.11:3260/iser", b"1\n");
        assert_eq!(read(&iser)[0].state, "listener_lost_shared");
        // Found listening: nothing is lost, shared or not.
        assert!(lost_listeners_in(&iser, &tree.0, &tree.0, &rxe_view(Ok(vec![cm("ib_isert", "LISTEN", "192.168.11.11:3260")]))).lost.is_empty());
        // The TCP transport of an nvmet target is not an RDMA listener.
        nvme.portals[0].transport = "tcp".into();
        assert!(read(&nvme).is_empty());
    }

    /// Critic RDMA r1, MINOR 8, as the states read it: a device whose own
    /// dump failed may hold the listener, so "not found" is "unknown" while
    /// one is unread - and a listener found elsewhere is still found.
    #[test]
    fn an_unread_rdma_device_makes_a_missing_listener_unknown_never_lost() {
        let tree = TempTree::new("listen-unread");
        let mut nvme = target("nvmet");
        nvme.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 4420, transport: "rdma".into() }];
        nvmet_port(&tree, "2711", "rdma", "192.168.11.11", 4420, &[&nvme.wwn]);
        let view = |ids: Vec<super::super::rdma::CmId>| RdmaView {
            cm_ids: Ok(super::super::rdma::CmTable { ids, unread: vec!["rocep4s0".into()] }),
            ..rxe_view(Ok(Vec::new()))
        };
        let state = |v: &RdmaView| nvmet_rdma_listen_state(&nvme, &nvme.portals[0], &tree.0, v);
        assert_eq!(state(&view(Vec::new())), ("unknown", Vec::new()));
        assert_eq!(state(&view(vec![cm("nvmet_rdma", "LISTEN", "192.168.11.11:4420")])), ("listening", vec!["m27rxe".to_string()]));
        assert_eq!(
            lost_listeners_in(&nvme, &tree.0, &tree.0, &view(Vec::new())),
            ListenerReading { lost: Vec::new(), unknown: vec![("192.168.11.11".into(), 4420, "rdma".into())] },
            "the tick claims nothing lost, and says it could not look"
        );
    }

    /// Owner decision 2026-09-28: NVMe-oF over RDMA connections come from
    /// the CM table as a count per peer address - only on a port this
    /// subsystem alone links (another organisation's hosts must not show),
    /// and "not measured" when the table could not be read.
    #[test]
    fn nvmet_rdma_peers_are_counted_per_address_only_on_a_port_the_target_has_alone() {
        let tree = TempTree::new("rdma-peers");
        let mut nvme = target("nvmet");
        nvme.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 4420, transport: "rdma".into() }];
        let mut ids = vec![cm("nvmet_rdma", "LISTEN", "192.168.11.11:4420")];
        for queue in 0..3u16 {
            ids.push(connected("nvmet_rdma", "192.168.11.11:4420", &format!("192.168.11.21:{}", 40000 + queue)));
            // The host's own half, on a one-host test: not the target's.
            ids.push(connected("nvme_rdma", &format!("192.168.11.21:{}", 40000 + queue), "192.168.11.11:4420"));
        }
        ids.push(connected("nvmet_rdma", "192.168.11.11:4420", "192.168.11.22:40100"));
        ids.push(connected("nvmet_rdma", "192.168.11.11:4421", "192.168.11.23:40100"));
        ids.push(connected("ib_isert", "192.168.11.11:3260", "192.168.11.24:40100"));
        // A user-space CM id on the same address and port is not nvmet's.
        ids.push(connected("", "192.168.11.11:4420", "192.168.11.30:40200"));
        let alone = vec![nvme.clone()];
        let peers_with = |rows: Option<&[TargetRow]>, view: &RdmaView| {
            let (peers, state) = rdma_peers_in(&nvme, rows, &tree.0, view);
            (peers.into_iter().map(|p| (p.peer, p.connections, p.port)).collect::<Vec<_>>(), state)
        };
        let peers = |view: &RdmaView| peers_with(Some(&alone), view);
        // Not linked yet: nothing to say.
        assert_eq!(peers(&rxe_view(Ok(ids.clone()))), (Vec::new(), ""));
        nvmet_port(&tree, "2711", "rdma", "192.168.11.11", 4420, &[&nvme.wwn]);
        // 192.168.11.22 holds ONE id: a discovery controller or a connect not
        // accepted - nothing names this target (critic RDMA r2, MINOR 3).
        assert_eq!(
            peers(&rxe_view(Ok(ids.clone()))),
            (vec![("192.168.11.21".to_string(), 3, 4420)], "measured")
        );
        assert_eq!(
            peers(&rxe_view(Ok(Vec::new()))),
            (Vec::new(), "measured"),
            "a measured zero"
        );
        assert_eq!(peers(&rxe_view(Err(()))), (Vec::new(), "unknown"));
        assert_eq!(peers_with(None, &rxe_view(Ok(ids.clone()))), (Vec::new(), "unknown"), "the target list unread");

        // Another target row asking for the same port - stopped, so not
        // linked, its hosts retrying - withholds the list; on `0.0.0.0` too.
        // One on another service id does not.
        let mut stopped = target("nvmet");
        stopped.target_id = "0191f2c0-0000-7000-8000-0000000000b2".into();
        stopped.enabled = false;
        stopped.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 4421, transport: "rdma".into() }];
        let rows = |s: &TargetRow| vec![nvme.clone(), s.clone()];
        assert_eq!(peers_with(Some(&rows(&stopped)), &rxe_view(Ok(ids.clone()))).1, "measured", "another service id");
        stopped.portals[0].port = 4420;
        assert_eq!(peers_with(Some(&rows(&stopped)), &rxe_view(Ok(ids.clone()))), (Vec::new(), "shared_port"));
        stopped.portals[0].address = "0.0.0.0".into();
        assert_eq!(peers_with(Some(&rows(&stopped)), &rxe_view(Ok(ids.clone()))), (Vec::new(), "shared_port"));
        stopped.portals[0].transport = "tcp".into();
        assert_eq!(peers_with(Some(&rows(&stopped)), &rxe_view(Ok(ids.clone()))).1, "measured", "a TCP portal is not in the CM table");

        // Another nvmet PORT the CM table cannot tell apart (same service
        // id, every address) linked by another subsystem: withheld; unlinked,
        // it does not matter.
        nvmet_port(&tree, "2712", "rdma", "0.0.0.0", 4420, &[]);
        assert_eq!(peers(&rxe_view(Ok(ids.clone()))).1, "measured");
        let hand = "nqn.2026-09.local.byhand:disk";
        tree.dir(&format!("subsystems/{hand}"));
        std::os::unix::fs::symlink(tree.0.join("subsystems").join(hand), tree.0.join("ports/2712/subsystems").join(hand)).expect("link");
        assert_eq!(peers(&rxe_view(Ok(ids.clone()))), (Vec::new(), "shared_port"));
        std::fs::remove_file(tree.0.join("ports/2712/subsystems").join(hand)).expect("unlink");
        assert_eq!(peers(&rxe_view(Ok(ids.clone()))).1, "measured");
        // Another subsystem on the same port: whose connections are whose
        // is not in the table, so none are listed.
        let other = "nqn.2026-09.local.tentaflow:helios.other";
        tree.dir(&format!("subsystems/{other}"));
        std::os::unix::fs::symlink(tree.0.join("subsystems").join(other), tree.0.join("ports/2711/subsystems").join(other)).expect("link");
        assert_eq!(peers(&rxe_view(Ok(ids))), (Vec::new(), "shared_port"));
        // iSCSI never carries this list.
        let mut iser = target("iscsi");
        iser.portals[0].transport = "iser".into();
        assert_eq!(rdma_peers_in(&iser, Some(&alone), &tree.0, &rxe_view(Ok(Vec::new()))).1, "");
    }

    /// Critic RDMA r3, nit a: another nvmet port whose address cannot be
    /// read may be a lookalike on the same `address:port`, so its peers are
    /// "not measured" (withheld), never listed as if it were not there.
    #[test]
    fn an_unreadable_lookalike_port_address_withholds_the_peers() {
        let tree = TempTree::new("rdma-peers-unreadable");
        let mut nvme = target("nvmet");
        nvme.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 4420, transport: "rdma".into() }];
        let ids = vec![
            cm("nvmet_rdma", "LISTEN", "192.168.11.11:4420"),
            connected("nvmet_rdma", "192.168.11.11:4420", "192.168.11.21:40000"),
            connected("nvmet_rdma", "192.168.11.11:4420", "192.168.11.21:40001"),
        ];
        let alone = vec![nvme.clone()];
        let peers = || rdma_peers_in(&nvme, Some(&alone), &tree.0, &rxe_view(Ok(ids.clone())));
        nvmet_port(&tree, "2711", "rdma", "192.168.11.11", 4420, &[&nvme.wwn]);
        nvmet_port(&tree, "2712", "rdma", "192.168.11.11", 4420, &["nqn.2026-09.local.byhand:disk"]);
        assert_eq!(peers().1, "shared_port", "the readable lookalike");
        // Its address unreadable (a directory reads as an error, not as
        // NotFound): unknown, nothing listed.
        std::fs::remove_file(tree.0.join("ports/2712/addr_traddr")).expect("rm");
        tree.dir("ports/2712/addr_traddr");
        assert_eq!(peers(), (Vec::new(), "unknown"));
        // The same on its transport or its service id.
        std::fs::remove_dir(tree.0.join("ports/2712/addr_traddr")).expect("rmdir");
        write(&tree, "ports/2712/addr_traddr", b"192.168.11.11\n");
        std::fs::remove_file(tree.0.join("ports/2712/addr_trsvcid")).expect("rm");
        tree.dir("ports/2712/addr_trsvcid");
        assert_eq!(peers(), (Vec::new(), "unknown"));
        // An unreadable address on a TCP port cannot be a lookalike.
        write(&tree, "ports/2712/addr_trtype", b"tcp\n");
        assert_eq!(peers().1, "measured");
        assert_eq!(peers().0.len(), 1);
    }

    /// Critic RDMA r1, MAJOR 2: an ACTIVE target whose RDMA listener the
    /// tick found lost is `error` with a coded reason, and its organisation
    /// gets an alert that closes when the tick finds the listener back; a
    /// target judged anything but active drops the reading at once.
    #[test]
    fn a_lost_rdma_listener_turns_an_active_target_into_an_error_with_an_alert_for_its_organisation() {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let mut row = target("nvmet");
        row.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 4420, transport: "rdma".into() }];
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let lost = LostListeners::new();
        let gone = |state: &str| vec![tentaflow_protocol::tentanas::NasTargetListen {
            address: "192.168.11.11".into(),
            port: 4420,
            transport: "rdma".into(),
            state: state.into(),
            rdma_devices: Vec::new(),
        }];
        let mut log = Vec::new();
        let open = CodedText::new("target_no_auth", &[], "no authentication");

        // Nothing lost: active stays active, no alert.
        let (state, detail) = judge_listeners(&db, &row, "active", open.clone(), &lost, &mut log);
        assert_eq!((state, detail), ("active", open.clone()));
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());

        lost.replace(BTreeMap::from([(row.target_id.clone(), gone("listener_lost"))]));
        let (state, detail) = judge_listeners(&db, &row, "active", open.clone(), &lost, &mut log);
        assert_eq!(state, "error");
        assert_eq!(detail.reasons.iter().map(|r| r.code.as_str()).collect::<Vec<_>>(), vec!["target_listener_lost", "target_no_auth"]);
        assert_eq!(detail.reasons[0].params.get("shared").map(String::as_str), Some("false"));
        assert!(detail.text.contains("stop and resume the target"), "{}", detail.text);
        let alerts = store::list_alerts_for_org(&db, "org-a", true).expect("alerts");
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert_eq!((alerts[0].code.as_str(), alerts[0].subject_kind.as_str(), alerts[0].subject_id.as_str()), ("target_listener_lost", "target", "vm-store"));
        assert_eq!(alerts[0].params.get("target").map(String::as_str), Some("vm-store"));
        assert_eq!(alerts[0].params.get("port").map(String::as_str), Some("4420"));
        assert!(store::list_alerts_for_org(&db, "org-b", true).expect("alerts").is_empty(), "only the target's organisation");

        // Shared: the remedy is every target on it, not this one.
        lost.replace(BTreeMap::from([(row.target_id.clone(), gone("listener_lost_shared"))]));
        let (_, detail) = judge_listeners(&db, &row, "active", CodedText::default(), &lost, &mut log);
        assert_eq!(detail.reasons[0].params.get("shared").map(String::as_str), Some("true"));
        assert!(detail.text.contains("every target on it is stopped"), "{}", detail.text);
        assert_eq!(store::list_alerts(&db, true).expect("alerts")[0].params.get("shared").map(String::as_str), Some("true"));

        // Not active (stopped, pending): the state is left alone, the alert
        // closes and the reading is dropped, so a resume is not reported
        // lost before the next tick has looked.
        let (state, _) = judge_listeners(&db, &row, "disabled", CodedText::default(), &lost, &mut log);
        assert_eq!(state, "disabled");
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());
        assert_eq!(judge_listeners(&db, &row, "active", CodedText::default(), &lost, &mut log).0, "active");

        // The tick finds it back: closed.
        lost.replace(BTreeMap::from([(row.target_id.clone(), gone("listener_lost"))]));
        assert_eq!(judge_listeners(&db, &row, "active", CodedText::default(), &lost, &mut log).0, "error");
        lost.replace(BTreeMap::new());
        assert_eq!(judge_listeners(&db, &row, "active", CodedText::default(), &lost, &mut log).0, "active");
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());
        assert!(log.is_empty(), "{log:?}");
    }

    fn lost_entry(address: &str, port: u32, transport: &str) -> tentaflow_protocol::tentanas::NasTargetListen {
        tentaflow_protocol::tentanas::NasTargetListen {
            address: address.into(),
            port,
            transport: transport.into(),
            state: "listener_lost".into(),
            rdma_devices: Vec::new(),
        }
    }

    /// Critic RDMA r2, MINOR 1: "could not look" - the whole reading (the
    /// target list or the CM table unreadable) or one portal's state
    /// (`unknown`: a device whose dump failed) - keeps the previous lost
    /// listener. The alert is neither closed nor re-raised: same row, same
    /// `raised_at`, the admin's acknowledgement kept, the state stays `error`.
    #[test]
    fn a_reading_that_could_not_look_keeps_the_lost_listener_and_its_acknowledged_alert() {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        super::super::db::migrate(&conn).expect("migrate");
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let mut row = target("nvmet");
        row.portals = vec![
            NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 4420, transport: "rdma".into() },
            NasTargetPortal { interface: "enp6s0".into(), address: "192.168.12.11".into(), port: 4420, transport: "rdma".into() },
        ];
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let lost = LostListeners::new();
        let mut log = Vec::new();
        let judge = |lost: &LostListeners, log: &mut Vec<String>| judge_listeners(&db, &row, "active", CodedText::default(), lost, log).0;
        let reading = |lost: Vec<tentaflow_protocol::tentanas::NasTargetListen>, unknown: Vec<(String, u32, String)>| {
            Some(BTreeMap::from([(row.target_id.clone(), ListenerReading { lost, unknown })]))
        };

        let began = lost.generations();
        lost.merge(&began, reading(vec![lost_entry("192.168.11.11", 4420, "rdma")], Vec::new()));
        assert_eq!(judge(&lost, &mut log), "error");
        let alert = store::list_alerts(&db, true).expect("alerts").remove(0);
        assert!(store::ack_alert(&db, &alert.alert_id).expect("ack"));
        let acked = store::list_alerts(&db, true).expect("alerts").remove(0);
        assert!(acked.acked_at.is_some());
        let unchanged = |log: &mut Vec<String>, why: &str| {
            assert_eq!(judge(&lost, log), "error", "{why}");
            let now = store::list_alerts(&db, true).expect("alerts");
            assert_eq!(now.len(), 1, "{why}: {now:?}");
            assert_eq!(
                (&now[0].alert_id, &now[0].raised_at, &now[0].acked_at, &now[0].resolved_at),
                (&acked.alert_id, &acked.raised_at, &acked.acked_at, &None),
                "{why}"
            );
        };

        // The target list or the CM table could not be read.
        lost.merge(&lost.generations(), None);
        unchanged(&mut log, "nothing read");
        // The lost portal's device dump failed: `unknown` keeps it; the
        // other portal is read and fine.
        lost.merge(&lost.generations(), reading(Vec::new(), vec![("192.168.11.11".into(), 4420, "rdma".into())]));
        unchanged(&mut log, "its portal unknown");
        // `unknown` on ANOTHER portal does not keep this one alive...
        lost.merge(&lost.generations(), reading(Vec::new(), vec![("192.168.12.11".into(), 4420, "rdma".into())]));
        assert_eq!(judge(&lost, &mut log), "active", "found back where it could look");
        assert!(store::list_alerts(&db, true).expect("alerts").is_empty());
        // ...and a found-lost portal next to an unknown one keeps both.
        lost.merge(&lost.generations(), reading(vec![lost_entry("192.168.11.11", 4420, "rdma")], Vec::new()));
        lost.merge(
            &lost.generations(),
            reading(vec![lost_entry("192.168.12.11", 4420, "rdma")], vec![("192.168.11.11".into(), 4420, "rdma".into())]),
        );
        let mut kept: Vec<String> = lost.of(&row).iter().map(|l| l.address.clone()).collect();
        kept.sort();
        assert_eq!(kept, vec!["192.168.11.11", "192.168.12.11"]);
        // A reading that no longer names the target (stopped, out of the
        // kernel): nothing is lost.
        lost.merge(&lost.generations(), Some(BTreeMap::new()));
        assert!(lost.of(&row).is_empty());
        assert!(log.is_empty(), "{log:?}");
    }

    /// Critic RDMA r2, MINOR 2: the tick's reading runs outside the apply
    /// lock. One that began before (or during) a kernel change of the target
    /// - a stop, a resume, a re-apply - is dropped for that target, and the
    /// entry it had stays; one taken after is kept. A portal edited since
    /// the reading is not reported by its old address.
    #[test]
    fn a_reading_older_than_a_kernel_change_of_the_target_does_not_resurrect_a_lost_listener() {
        let lost: &'static LostListeners = Box::leak(Box::new(LostListeners::new()));
        let mut row = target("iscsi");
        row.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 3260, transport: "iser".into() }];
        let id = row.target_id.clone();
        let gone = || Some(BTreeMap::from([(id.clone(), ListenerReading { lost: vec![lost_entry("192.168.11.11", 3260, "iser")], unknown: Vec::new() })]));

        // Stop (the judgement's `forget`) and resume while it read.
        let began = lost.generations();
        lost.forget(&id);
        drop(lost.changing(&id));
        lost.merge(&began, gone());
        assert!(lost.of(&row).is_empty(), "the stop removed it, the old reading does not put it back");

        // A reading that merges while an apply is in flight, or that began
        // during one, is dropped too.
        let began = lost.generations();
        let apply = lost.changing(&id);
        lost.merge(&began, gone());
        assert!(lost.of(&row).is_empty(), "merged during the apply");
        let during = lost.generations();
        drop(apply);
        lost.merge(&during, gone());
        assert!(lost.of(&row).is_empty(), "began during the apply");

        // Nothing changed while it read: kept.
        lost.merge(&lost.generations(), gone());
        assert_eq!(lost.of(&row).len(), 1);
        // A kernel change during the next reading keeps what was there
        // rather than dropping it (MINOR 1's rule: not "found back").
        let began = lost.generations();
        drop(lost.changing(&id));
        lost.merge(&began, Some(BTreeMap::new()));
        assert_eq!(lost.of(&row).len(), 1);

        // The portal moved to another address: the old entry names nothing.
        row.portals[0].address = "192.168.11.12".into();
        assert!(lost.of(&row).is_empty());
        row.portals[0].address = "192.168.11.11".into();
        row.portals[0].transport = "tcp".into();
        assert!(lost.of(&row).is_empty(), "no longer iSER");
    }

    /// MINOR 2 on the production path: every apply and removal through the
    /// executor is a kernel change the tick's reading must not outlive.
    #[tokio::test]
    async fn an_apply_and_a_removal_through_the_executor_drop_a_reading_that_began_before_them() {
        let (db, kernel) = crowded_node();
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let mut row = store::list_targets(&db).expect("rows").remove(0);
        row.target_id = format!("{}-minor2", row.target_id);
        row.portals[0].transport = "iser".into();
        let entry = || Some(BTreeMap::from([(row.target_id.clone(), ListenerReading { lost: vec![lost_entry(&row.portals[0].address, row.portals[0].port, "iser")], unknown: Vec::new() })]));
        let global = LostListeners::global();
        let executor = Executor::Rendering(kernel);
        let mut log = Vec::new();

        let began = global.generations();
        let _ = executor.apply(&db, &cipher, &row, None, &mut log).await;
        global.merge(&began, entry());
        assert!(global.of(&row).is_empty(), "began before the apply");

        let began = global.generations();
        let _ = executor.remove(&db, &row, None, &mut log).await;
        global.merge(&began, entry());
        assert!(global.of(&row).is_empty(), "began before the removal");

        // The control: with no change in between, the same reading is kept.
        global.merge(&global.generations(), entry());
        assert_eq!(global.of(&row).len(), 1);
        global.forget(&row.target_id);
    }

    #[test]
    fn a_session_says_what_it_runs_over_only_where_the_kernel_does() {
        assert_eq!(session_transport(Some("TCP"), "tcp"), "tcp");
        assert_eq!(session_transport(Some("TCP"), "iser"), "tcp", "an iSER portal takes TCP logins too");
        assert_eq!(session_transport(Some("SCTP"), "iser"), "iser");
        // Not TCP on a portal without iSER: LIO's word says "not TCP" and
        // nothing more.
        assert_eq!(session_transport(Some("SCTP"), "tcp"), "");
        assert_eq!(session_transport(None, "iser"), "");

        // Through the reader, from the `info` rig11 printed for an iSER login.
        let tree = TempTree::new("acl-iser");
        let mut row = target("iscsi");
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        row.portals = vec![NasTargetPortal { interface: "enp5s0".into(), address: "192.168.11.11".into(), port: 3260, transport: "iser".into() }];
        let info = INFO_ACTIVE.replace("Address 10.10.0.21 TCP", "Address 10.10.0.21 SCTP");
        write(&tree, &format!("iscsi/{}/tpgt_1/acls/iqn.1994-05.com.redhat:vmhost-01/info", row.wwn), info.as_bytes());
        let (readings, _) = iscsi_readings_in(&tree.0, &row);
        assert_eq!(readings[0].transport, "iser");
        assert_eq!(to_wire_session(&row, &readings[0]).transport, "iser");
        // D2: not on a target without an allowlist.
        let mut open = row.clone();
        open.initiators.clear();
        assert_eq!(to_wire_session(&open, &readings[0]).transport, "");

        // NVMe-oF: the nvmet port the controller came in on.
        write(&tree, "ports/2711/addr_trtype", b"rdma\n");
        write(&tree, "ports/2712/addr_trtype", b"tcp\n");
        assert_eq!(nvmet_port_transport(&tree.0, "2711"), "rdma");
        assert_eq!(nvmet_port_transport(&tree.0, "2712"), "tcp");
        assert_eq!(nvmet_port_transport(&tree.0, "9"), "");
        assert_eq!(nvmet_port_transport(&tree.0, ""), "");
        assert_eq!(nvmet_port_transport(&tree.0, "../2711"), "", "a port id is digits");
    }

    #[test]
    fn an_rdma_portal_on_an_interface_without_an_rdma_device_is_refused_before_any_write() {
        let interfaces = vec![
            NasBlockInterface { name: "enp5s0".into(), address: "192.168.11.11".into(), supported: true, ..Default::default() },
            NasBlockInterface {
                name: "enp4s0np0".into(),
                address: "10.10.0.5".into(),
                supported: true,
                rdma_device: "rocep4s0".into(),
                ..Default::default()
            },
        ];
        let mut caps = caps();
        caps.interfaces = interfaces.clone();
        let mut iser = target("iscsi");
        iser.portals = vec![portal_for("iscsi", "enp5s0", "192.168.11.11", "iser")];
        let refused = validate_options(&iser, &[], &caps, false).expect_err("refused");
        let refusal = super::super::refusal::Refusal::find(&refused).expect("coded");
        assert_eq!(refusal.code, RDMA_NO_DEVICE);
        assert_eq!(
            refused.to_string().split(' ').next(),
            Some("refusal:target_rdma_no_device?interface=enp5s0&address=192.168.11.11")
        );
        // The same address over TCP is fine; the interface with a device
        // (link state aside) takes RDMA.
        iser.portals[0].transport = "tcp".into();
        assert!(validate_options(&iser, &[], &caps, false).is_ok());
        iser.portals = vec![portal_for("iscsi", "enp4s0np0", "10.10.0.5", "iser")];
        assert!(validate_options(&iser, &[], &caps, false).is_ok());
        let mut nvme = target("nvmet");
        nvme.portals = vec![portal_for("nvmet", "enp5s0", "192.168.11.11", "rdma"), portal_for("nvmet", "enp5s0", "192.168.11.11", "tcp")];
        assert!(validate_options(&nvme, &[], &caps, false).is_err());
        // Every interface at once and an address the picker does not list
        // are other rules' business.
        assert!(rdma_portal_refusal(&portal_for("nvmet", "", "", "rdma"), &interfaces).is_none());
        assert!(rdma_portal_refusal(&portal_for("nvmet", "x", "10.9.9.9", "rdma"), &interfaces).is_none());
    }

    #[test]
    fn a_session_reset_is_refused_with_a_code_before_anything_runs() {
        let tree = TempTree::new("reset-refusal");
        let mut row = target("iscsi");
        let who = "iqn.1994-05.com.redhat:vmhost-01";
        let info = format!("iscsi/{}/tpgt_1/acls/{who}/info", row.wwn);
        write(&tree, &info, INFO_ACTIVE.as_bytes());
        let refusal = |row: &TargetRow, revoke: bool| session_reset_refusal_in(&tree.0, row, who, revoke);
        // D2: no allowlist, no reset.
        assert_eq!(refusal(&row, false), Some(RESET_NOT_ALLOWLISTED));
        row.initiators = vec![who.into()];
        assert_eq!(refusal(&row, false), None);
        // "i usuń z listy" on the only entry CLOSES the target (owner
        // decision 2026-09-29): allowed.
        assert_eq!(refusal(&row, true), None);
        row.initiators.push("iqn.1994-05.com.redhat:vmhost-02".into());
        assert_eq!(refusal(&row, true), None);
        // No live session: nothing to reset (the revoke still works).
        write(&tree, &info, format!("No active iSCSI Session for Initiator Endpoint: {who}\n").as_bytes());
        assert_eq!(refusal(&row, false), Some(RESET_NO_SESSION));
        assert_eq!(refusal(&row, true), None);
        row.enabled = false;
        assert_eq!(refusal(&row, false), Some(RESET_NOT_SERVING));
        // NVMe-oF has no per-host disconnect (D4).
        let mut nvme = target("nvmet");
        nvme.initiators = vec![who.into()];
        assert_eq!(refusal(&nvme, false), Some(RESET_NOT_ISCSI));
        // The helper's TOCTOU answer reads as the same coded refusal.
        assert_eq!(
            helper_refusal("tentanas-helper: iscsi_session_reset: refused:no_session: iqn.x has no session"),
            Some(RESET_NO_SESSION)
        );
        assert_eq!(
            helper_refusal("tentanas-helper: iscsi_session_reset: refused:not_allowlisted: x"),
            Some(RESET_NOT_ALLOWLISTED)
        );
        assert_eq!(helper_refusal("tentanas-helper: iscsi_session_reset: lost_access: x"), None);
        assert_eq!(reset_detail("tentanas-helper: iscsi_session_reset: lost_access: x"), "lost_access: x");
    }

    #[tokio::test]
    async fn the_reconnect_after_a_reset_is_confirmed_or_reported_missing() {
        let tree = TempTree::new("reconnect");
        let mut row = target("iscsi");
        let who = "iqn.1994-05.com.redhat:vmhost-01";
        row.initiators = vec![who.into()];
        let info = tree.0.join(format!("iscsi/{}/tpgt_1/acls/{who}/info", row.wwn));
        std::fs::create_dir_all(info.parent().expect("parent")).expect("dir");
        std::fs::write(&info, INFO_ACTIVE).expect("before");
        // The same session id as before is NOT a reconnect.
        let line = await_reconnect_in(&tree.0, &row, who, "7", Duration::from_millis(300)).await;
        assert!(line.contains("did not reconnect within"), "{line}");
        // A new LIO Session ID in LOGGED_IN, a moment later, is.
        let path = info.clone();
        let writer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            std::fs::write(&path, INFO_ACTIVE.replace("LIO Session ID: 7 ", "LIO Session ID: 8 ")).expect("after");
        });
        let line = await_reconnect_in(&tree.0, &row, who, "7", Duration::from_secs(5)).await;
        writer.await.expect("writer");
        assert!(line.contains("reconnected after"), "{line}");
        // No id in the job-log line.
        assert!(!line.to_lowercase().contains("session id"), "{line}");
    }

    /// Critic wave 12, MAJOR 3: after "Rozłącz" the core re-applies the target
    /// on EVERY failure that is not a coded refusal - a half-done drop, a lost
    /// ACL, an error nobody foresaw - and on a refusal it touches nothing.
    #[tokio::test]
    async fn a_failed_reset_is_repaired_by_an_apply_unless_it_was_refused() {
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let mut row = target("iscsi");
        row.target_id = "t-reset-repair".into();
        row.auth_method = "none".into();
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        for (stderr, repaired) in [
            ("tentanas-helper: iscsi_session_reset: reset_incomplete: the session could not be dropped", true),
            ("tentanas-helper: iscsi_session_reset: lost_access: the ACL could not be re-created", true),
            ("tentanas-helper: iscsi_session_reset: something nobody foresaw", true),
            ("tentanas-helper: iscsi_session_reset: refused:no_session: nothing to reset", false),
            ("tentanas-helper: iscsi_session_reset: refused:not_app_target: hand-made", false),
        ] {
            let db = memory_db();
            store::upsert_target(&db, "org-a", &row).expect("insert");
            let channel = super::super::broker::test_channel::install(&db);
            channel.fail("iscsi_session_reset", stderr);
            let (log, outcome) = reset_session(&db, &cipher, "org-a", &row, "iqn.1994-05.com.redhat:vmhost-01", None).await;
            assert!(outcome.is_err(), "{stderr}");
            let names = channel.names();
            let reset_at = names.iter().position(|n| n == "iscsi_session_reset").expect("the reset ran");
            let applied = names[reset_at..].iter().any(|n| n == "iscsi_target_apply");
            assert_eq!(applied, repaired, "{stderr}: {names:?}");
            assert_eq!(log.iter().any(|l| l.contains("re-applying the target")), repaired, "{stderr}: {log:?}");
            if repaired {
                assert!(!apply_retry_pending(&row), "a repair that went through leaves nothing pending");
            }
        }
        // The coded refusals keep their codes for the job.
        let db = memory_db();
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let channel = super::super::broker::test_channel::install(&db);
        channel.fail("iscsi_session_reset", "tentanas-helper: iscsi_session_reset: refused:no_session: x");
        let (_, outcome) = reset_session(&db, &cipher, "org-a", &row, "iqn.1994-05.com.redhat:vmhost-01", None).await;
        assert_eq!(outcome.unwrap_err().to_string(), RESET_NO_SESSION);
    }

    /// Critic wave 12, MAJOR 1: an allowlist the helper refused because an
    /// excluded client cannot be reset raises the target's alert AT ONCE,
    /// and the next apply that goes through closes it.
    #[tokio::test]
    async fn an_unresettable_client_fails_the_apply_and_raises_the_targets_alert() {
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let db = memory_db();
        let mut row = target("iscsi");
        row.target_id = "t-unresettable".into();
        row.auth_method = "none".into();
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let channel = super::super::broker::test_channel::install(&db);
        channel.fail(
            "iscsi_target_apply",
            "tentanas-helper: iscsi_target_apply: invalid argument: unresettable_session: iqn.x: a client …",
        );
        assert!(apply_one_now(&db, &cipher, &row, None).await.is_err(), "the apply fails");
        let open: Vec<_> = store::list_alerts(&db, true).expect("alerts").into_iter()
            .filter(|a| a.code == "target_session_not_reset").collect();
        assert_eq!(open.len(), 1, "raised at once");
        assert_eq!(open[0].params.get("target").map(String::as_str), Some("vm-store"));
        assert_eq!(open[0].severity, "critical");
        channel.failing.lock().unwrap().clear();
        apply_one_now(&db, &cipher, &row, None).await.expect("applied");
        assert!(store::list_alerts(&db, true).expect("alerts").iter().all(|a| a.code != "target_session_not_reset"), "closed by the next apply");
    }

    /// Critic ACL-fix M-1: a rebuild of an open target that stopped short
    /// with the disable failed may leave the OLD open TPG serving anyone
    /// behind the allowlist on screen - the critical alert goes up AT ONCE.
    /// A rebuild that did disable the target raises nothing here.
    #[tokio::test]
    async fn a_rebuild_that_may_leave_the_open_target_serving_raises_the_alert_at_once() {
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let db = memory_db();
        let mut row = target("iscsi");
        row.target_id = "t-rebuild".into();
        row.auth_method = "none".into();
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let channel = super::super::broker::test_channel::install(&db);
        let rebuild_alerts = |db: &DbPool| -> Vec<_> {
            store::list_alerts(db, true).expect("alerts").into_iter()
                .filter(|a| a.code == "target_rebuild_not_disabled").collect()
        };
        // Disabled: refused logins, no critical alert from this path.
        channel.fail(
            "iscsi_target_apply",
            &format!("tentanas-helper: iscsi_target_apply: {}: iqn.x: the target was open …", block::TPG_REBUILD_DISABLED),
        );
        assert!(apply_one_now(&db, &cipher, &row, None).await.is_err(), "the apply fails");
        assert!(rebuild_alerts(&db).is_empty(), "a disabled target is not serving");
        // Not disabled: it may still serve openly.
        channel.failing.lock().unwrap().clear();
        channel.fail(
            "iscsi_target_apply",
            &format!("tentanas-helper: iscsi_target_apply: {}: iqn.x: the target was open …", block::TPG_REBUILD_MAY_SERVE),
        );
        assert!(apply_one_now(&db, &cipher, &row, None).await.is_err(), "the apply fails");
        let open = rebuild_alerts(&db);
        assert_eq!(open.len(), 1, "raised at once");
        assert_eq!(open[0].severity, "critical");
        assert_eq!(open[0].params.get("target").map(String::as_str), Some("vm-store"));
        channel.failing.lock().unwrap().clear();
        apply_one_now(&db, &cipher, &row, None).await.expect("applied");
        assert!(rebuild_alerts(&db).is_empty(), "closed by the next apply");
    }

    // ----- wave 14: the allowlist flag, "Otwórz dla wszystkich", minors -----

    /// Owner decision 2026-09-29 (critic wave 12, MINOR 1): the ROW remembers
    /// that a target is allowlisted. A list emptied by hand - the database
    /// behind the app's back - is CLOSED, also after a reboot, when configfs
    /// holds nothing the helper's backstop could compare with.
    #[test]
    fn an_allowlisted_row_emptied_by_hand_stays_closed() {
        let db = memory_db();
        let mut row = target("iscsi");
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        store::upsert_target(&db, "org-a", &row).expect("insert");
        db.write().expect("write").execute("DELETE FROM nas_target_initiators", []).expect("emptied by hand");
        let back = store::target(&db, "org-a", &row.target_id).expect("read").expect("row");
        assert!(back.initiators.is_empty());
        assert!(back.allowlisted(), "the flag outlives the list");
        let spec = iscsi_spec(&back, &placeholder_secrets("iscsi"));
        assert!(spec.allowlist_mode && !spec.open_confirmed);
        // After a reboot: an empty configfs. The plan closes the TPG.
        let empty = TempTree::new("closed-after-reboot");
        let text = preview_in(&back, &empty.0, &empty.0).expect("preview");
        assert!(text.contains("/attrib/generate_node_acls = 0\n"), "{text}");
        assert!(!text.contains("/attrib/generate_node_acls = 1\n"), "{text}");
        // NVMe-oF: no host, and not "any host" either.
        let mut nvme = back.clone();
        nvme.protocol = "nvmet".into();
        let spec = nvmet_spec(&nvme, &placeholder_secrets("nvmet"));
        assert!(spec.hosts.is_empty() && !spec.allow_any_host);
        // An open row is what it always was.
        let open = target("iscsi");
        assert!(!iscsi_spec(&open, &placeholder_secrets("iscsi")).allowlist_mode);
        assert!(nvmet_spec(&target("nvmet"), &placeholder_secrets("nvmet")).allow_any_host);
    }

    /// Owner decision 2026-09-29 (MINOR 2): "Otwórz dla wszystkich" is the
    /// only road to an open spec over a kernel allowlist, and it is refused
    /// where it means nothing (already open) or cannot hold (DH-HMAC-CHAP).
    #[test]
    fn a_deliberate_open_is_the_only_road_to_an_open_spec() {
        let mut row = target("iscsi");
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        row.initiator_descriptions = BTreeMap::from([("iqn.1994-05.com.redhat:vmhost-01".to_string(), "vmhost".to_string())]);
        row.allowlist_mode = true;
        let open = opened(&row, false).expect("an allowlisted target opens");
        assert!(open.initiators.is_empty() && open.initiator_descriptions.is_empty());
        assert!(!open.allowlisted() && open.open_confirmed);
        let spec = iscsi_spec(&open, &placeholder_secrets("iscsi"));
        assert!(!spec.allowlist_mode && spec.open_confirmed);
        // Open already, and nothing in the kernel: nothing to open.
        assert_eq!(opened(&target("iscsi"), false).unwrap_err(), OPEN_ALREADY_OPEN);
        // Open on record, but blocked by a kernel allowlist: the way out.
        assert!(opened(&target("iscsi"), true).expect("unblocks").open_confirmed);
        // DH-HMAC-CHAP lives on the allowed hosts: no open subsystem with it.
        let mut nvme = target("nvmet");
        nvme.auth_method = "dhchap".into();
        nvme.initiators = vec!["nqn.2014-08.org.nvmexpress:uuid:esx01".into()];
        assert_eq!(opened(&nvme, false).unwrap_err(), OPEN_NVMET_AUTH);
        // A confirmation never rides along on an allowlisted row.
        let stale = TargetRow { open_confirmed: true, ..row.clone() };
        assert!(!iscsi_spec(&stale, &placeholder_secrets("iscsi")).open_confirmed);
        let db = memory_db();
        store::upsert_target(&db, "org-a", &stale).expect("insert");
        assert!(!store::target(&db, "org-a", &row.target_id).expect("read").expect("row").open_confirmed);
        store::upsert_target(&db, "org-a", &open).expect("opened");
        let back = store::target(&db, "org-a", &row.target_id).expect("read").expect("row");
        assert!(back.open_confirmed && !back.allowlisted());
    }

    #[test]
    fn a_target_is_blocked_only_where_the_kernel_holds_an_allowlist_its_open_row_does_not() {
        let tree = TempTree::new("open-blocked");
        let row = target("iscsi");
        let tpg = format!("iscsi/{}/tpgt_1", row.wwn);
        assert!(!open_blocked_in(&row, &tree.0, &tree.0), "nothing in the kernel");
        write(&tree, &format!("{tpg}/attrib/generate_node_acls"), b"0\n");
        assert!(!open_blocked_in(&row, &tree.0, &tree.0), "a closed TPG without an ACL is a fresh one");
        tree.dir(&format!("{tpg}/acls/iqn.1998-01.com.vmware:esx01"));
        assert!(open_blocked_in(&row, &tree.0, &tree.0));
        let listed = TargetRow { allowlist_mode: true, ..row.clone() };
        assert!(!open_blocked_in(&listed, &tree.0, &tree.0), "an allowlisted row is not blocked");
        write(&tree, &format!("{tpg}/attrib/generate_node_acls"), b"1\n");
        assert!(!open_blocked_in(&row, &tree.0, &tree.0));
        let nvme = target("nvmet");
        let sub = format!("subsystems/{}", nvme.wwn);
        write(&tree, &format!("{sub}/attr_allow_any_host"), b"0\n");
        assert!(!open_blocked_in(&nvme, &tree.0, &tree.0));
        tree.dir(&format!("{sub}/allowed_hosts/nqn.2014-08.org.nvmexpress:uuid:esx01"));
        assert!(open_blocked_in(&nvme, &tree.0, &tree.0));
    }

    /// Critic ACL-fix m-5: the preview says that the switch rebuilds the TPG
    /// and resets every session once, asking the helper's own predicate.
    #[test]
    fn the_preview_foretells_the_rebuild_of_an_open_target() {
        let tree = TempTree::new("preview-rebuild");
        let mut row = target("iscsi");
        let tpg = format!("iscsi/{}/tpgt_1", row.wwn);
        write(&tree, &format!("{tpg}/attrib/generate_node_acls"), b"1\n");
        let open = preview_in(&row, &tree.0, &tree.0).expect("preview");
        assert!(!open.contains("note: the target is open and gets an allowlist"), "{open}");
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        let switching = preview_in(&row, &tree.0, &tree.0).expect("preview");
        assert!(switching.starts_with(&format!("note: {REBUILD_PREVIEW_NOTE}\n")), "{switching}");
        assert!(switching.contains("every session of the target is reset once (~2 s"), "{switching}");
        write(&tree, &format!("{tpg}/attrib/generate_node_acls"), b"0\n");
        let steady = preview_in(&row, &tree.0, &tree.0).expect("preview");
        assert!(!steady.contains("gets an allowlist"), "the steady state rebuilds nothing: {steady}");
    }

    /// Critic wave 12 R3-2 and MINOR 2: the helper's new coded failures raise
    /// their own alerts at once - "left disabled" is NOT worded as "a client
    /// is still connected" - and the next good apply closes them.
    #[tokio::test]
    async fn a_target_left_disabled_and_a_refused_open_raise_their_own_alerts() {
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let db = memory_db();
        let mut row = target("iscsi");
        row.target_id = "t-w14-alerts".into();
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let channel = super::super::broker::test_channel::install(&db);
        let codes = |db: &DbPool| -> Vec<(String, String)> {
            store::list_alerts(db, true).expect("alerts").into_iter().map(|a| (a.code, a.severity)).collect()
        };
        channel.fail(
            "iscsi_target_apply",
            &format!("tentanas-helper: iscsi_target_apply: {}: iqn.x: every session was reset …", block::UNRESETTABLE_LEFT_DISABLED),
        );
        assert!(apply_one_now(&db, &cipher, &row, None).await.is_err());
        let open = codes(&db);
        assert!(open.contains(&("target_left_disabled".into(), "critical".into())), "{open:?}");
        assert!(!open.iter().any(|(c, _)| c == "target_session_not_reset"), "the opposite claim is not made: {open:?}");
        channel.failing.lock().unwrap().clear();
        channel.fail(
            "iscsi_target_apply",
            &format!("tentanas-helper: iscsi_target_apply: invalid argument: {}: iqn.x: refusing to open …", block::OPEN_REFUSED),
        );
        assert!(apply_one_now(&db, &cipher, &row, None).await.is_err());
        assert!(codes(&db).contains(&("target_open_refused".into(), "warning".into())));
        channel.failing.lock().unwrap().clear();
        apply_one_now(&db, &cipher, &row, None).await.expect("applied");
        let left = codes(&db);
        assert!(!left.iter().any(|(c, _)| c == "target_left_disabled" || c == "target_open_refused"), "closed: {left:?}");
    }

    /// Critic wave 14, NIT-6: the confirmation of a deliberate open is spent
    /// by the first apply that went through; a failed apply keeps it for the
    /// retry.
    #[tokio::test]
    async fn a_deliberate_open_is_spent_by_the_first_apply_that_goes_through() {
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let db = memory_db();
        let mut row = target("iscsi");
        row.target_id = "t-w14-spent".into();
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        let open = opened(&row, false).expect("opens");
        store::upsert_target(&db, "org-a", &open).expect("insert");
        let confirmed = || store::target(&db, "org-a", "t-w14-spent").expect("read").expect("row").open_confirmed;
        assert!(confirmed());
        let channel = super::super::broker::test_channel::install(&db);
        channel.fail("iscsi_target_apply", "tentanas-helper: iscsi_target_apply: cannot write x");
        assert!(apply_one_now(&db, &cipher, &open, None).await.is_err());
        assert!(confirmed(), "kept for the retry");
        let sent = channel.last_payload("iscsi_target_apply").expect("sent");
        assert!(sent.contains("\"open_confirmed\":true"), "{sent}");
        channel.failing.lock().unwrap().clear();
        apply_one_now(&db, &cipher, &open, None).await.expect("applied");
        assert!(!confirmed(), "spent");
        let back = store::target(&db, "org-a", "t-w14-spent").expect("read").expect("row");
        assert!(!iscsi_spec(&back, &placeholder_secrets("iscsi")).open_confirmed, "the backstop is armed again");
    }

    /// Optional item of wave 12 round 3: a toggle that reset EVERY session of
    /// a target is a warning alert, not only a job-log line - one per reset.
    #[tokio::test]
    async fn a_toggle_that_reset_every_session_raises_a_warning_each_time() {
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let db = memory_db();
        let mut row = target("iscsi");
        row.target_id = "t-w14-toggle".into();
        row.initiators = vec!["iqn.1994-05.com.redhat:vmhost-01".into()];
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let channel = super::super::broker::test_channel::install(&db);
        let warnings = |db: &DbPool| -> Vec<_> {
            store::list_alerts(db, true).expect("alerts").into_iter().filter(|a| a.code == "target_sessions_reset").collect()
        };
        apply_one_now(&db, &cipher, &row, None).await.expect("applied");
        assert!(warnings(&db).is_empty(), "no toggle, no warning");
        channel.succeed_with(
            "iscsi_target_apply",
            &format!("iqn.x: 1 client(s) not on the allowlist were still logged in (\"iqn.x:evil \"); {} - listed clients reconnect\n", block::SESSIONS_RESET_BY_TOGGLE),
        );
        apply_one_now(&db, &cipher, &row, None).await.expect("applied");
        let first = warnings(&db);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].severity, "warning");
        assert_eq!(first[0].params.get("target").map(String::as_str), Some("vm-store"));
        apply_one_now(&db, &cipher, &row, None).await.expect("applied");
        let second = warnings(&db);
        assert_eq!(second.len(), 1, "the previous one is closed");
        assert_ne!(second[0].alert_id, first[0].alert_id, "each reset is its own alert");
    }

    /// Critic wave 12, MINOR 3: the reset is built from the row as it is when
    /// the JOB runs, under the apply lock - not from the request's copy.
    #[tokio::test]
    async fn a_reset_uses_the_row_as_it_is_when_the_job_runs() {
        let cipher = SettingsCipher::new(&[7u8; 32]);
        let db = memory_db();
        let tree = TempTree::new("reset-reread");
        let who = "iqn.1994-05.com.redhat:vmhost-01";
        let mut requested = target("iscsi");
        requested.target_id = "t-w14-reread".into();
        requested.auth_username = "old-user".into();
        requested.initiators = vec![who.into(), "iqn.1994-05.com.redhat:vmhost-02".into()];
        let mut now = requested.clone();
        now.auth_username = "new-user".into();
        store::upsert_target(&db, "org-a", &now).expect("changed since the click");
        let channel = super::super::broker::test_channel::install(&db);
        let (_, outcome) = reset_session_in(&db, &cipher, "org-a", &requested, who, None, &tree.0, Duration::ZERO).await;
        outcome.expect("reset");
        let sent = channel.last_payload("iscsi_session_reset").expect("the reset ran");
        assert!(sent.contains("new-user") && !sent.contains("old-user"), "{sent}");
        // Revoked since the click: refused, coded, and the helper never runs.
        let mut revoked = now.clone();
        revoked.initiators = vec!["iqn.1994-05.com.redhat:vmhost-02".into()];
        store::upsert_target(&db, "org-a", &revoked).expect("revoked");
        let before = channel.names().len();
        let (_, outcome) = reset_session_in(&db, &cipher, "org-a", &requested, who, None, &tree.0, Duration::ZERO).await;
        assert_eq!(outcome.unwrap_err().to_string(), RESET_NOT_ALLOWLISTED);
        assert_eq!(channel.names().len(), before);
        // Gone since the click, or another organisation's: nothing runs.
        let (_, outcome) = reset_session_in(&db, &cipher, "org-b", &requested, who, None, &tree.0, Duration::ZERO).await;
        assert!(outcome.is_err());
        assert_eq!(channel.names().len(), before);
    }

    /// Critic wave 12, MINOR 7: an nvmet port whose `addr_*` cannot be READ
    /// may be this portal's port - "Nie zmierzono", never "not listening".
    #[test]
    fn an_unreadable_nvmet_port_address_is_not_measured() {
        let tree = TempTree::new("nvmet-unreadable-port");
        let row = target("nvmet");
        let portal = row.portals[0].clone();
        write(&tree, "ports/1/addr_trtype", b"tcp\n");
        write(&tree, "ports/1/addr_trsvcid", format!("{}\n", portal.port).as_bytes());
        // A directory where the attribute should be: the read fails (EISDIR).
        tree.dir("ports/1/addr_traddr");
        let sockets: Vec<(std::net::IpAddr, u16)> = Vec::new();
        assert_eq!(nvmet_port_of(&portal, &tree.0), Err(()));
        assert_eq!(nvmet_listen_state(&row, &portal, &tree.0, Some(&sockets)), "unknown");
        // An ABSENT attribute is a port nobody configured: not this one.
        std::fs::remove_dir(tree.0.join("ports/1/addr_traddr")).expect("absent");
        assert_eq!(nvmet_port_of(&portal, &tree.0), Ok(None));
        assert_eq!(nvmet_listen_state(&row, &portal, &tree.0, Some(&sockets)), "not_listening");
    }

    /// Critic wave 12, MINOR 10: names seen on an OPEN target are pruned -
    /// off the list and idle for longer than `SEEN_OFF_LIST_DAYS`, and past
    /// the newest `SEEN_OFF_LIST_CAP` - while a listed initiator's row, and
    /// any name with a session now, stays.
    #[test]
    fn names_seen_on_an_open_target_are_pruned_but_listed_ones_are_not() {
        let db = memory_db();
        let mut row = target("iscsi");
        row.target_id = "t-w14-prune".into();
        let listed = "iqn.1994-05.com.redhat:vmhost-01";
        row.initiators = vec![listed.into()];
        store::upsert_target(&db, "org-a", &row).expect("insert");
        let at = |minute: i64| {
            (chrono::DateTime::parse_from_rfc3339("2026-09-01T00:00:00Z").unwrap() + chrono::Duration::minutes(minute))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        };
        let sample = |names: &[&str], at: &str| {
            let seen: Vec<(String, String, String)> = names.iter().map(|n| (n.to_string(), String::new(), String::new())).collect();
            store::record_target_seen(&db, &row.target_id, &seen, at).expect("record");
        };
        sample(&[listed], &at(0));
        // A client minting a new name on every login.
        let minted: Vec<String> = (0..100).map(|i| format!("iqn.x:minted-{i:03}")).collect();
        for (i, name) in minted.iter().enumerate() {
            sample(&[name.as_str()], &at(1 + i as i64));
        }
        let seen = store::target_seen(&db, &row.target_id).expect("seen");
        let off: Vec<&str> = seen.iter().map(|s| s.initiator.as_str()).filter(|n| *n != listed).collect();
        assert_eq!(off.len() as i64, store::SEEN_OFF_LIST_CAP, "capped");
        assert!(off.contains(&"iqn.x:minted-099"), "the newest (and connected) name stays");
        assert!(!off.contains(&"iqn.x:minted-000"), "the oldest went");
        assert!(seen.iter().any(|s| s.initiator == listed), "a listed initiator is never pruned");
        // Past the age: every idle off-list name goes on the next write, the
        // listed one (idle for as long) stays.
        let later = at(60 * 24 * (store::SEEN_OFF_LIST_DAYS + 1));
        sample(&["iqn.x:new"], &later);
        let seen = store::target_seen(&db, &row.target_id).expect("seen");
        let names: Vec<&str> = seen.iter().map(|s| s.initiator.as_str()).collect();
        assert_eq!(names, vec![listed, "iqn.x:new"], "{names:?}");
    }
}
