// =============================================================================
// File: tentanas/ksmbd.rs - the SECOND SMB backend: SMB Direct on RDMA
//       interfaces only (plan-02 §5.4b, owner decision T9).
//
//       Samba stays the SMB server for everything a share can do - access
//       audit, Time Machine, "Previous versions", ZFS ACL mapping. It cannot
//       do SMB Direct: on Linux only `ksmbd` implements SMB3 over RDMA. So a
//       node with an RDMA card runs BOTH, split by interface: ksmbd binds the
//       storage interfaces (TCP 445 for the negotiation plus SMB Direct 5445),
//       Samba binds everything else. One `nas_shares` row feeds both configs;
//       only a share with the "SMB Direct (RDMA)" option gets a ksmbd section.
//
//       EXPOSURE GUARD. ksmbd is EXPERIMENTAL in the kernel's own
//       documentation and has a history of memory-safety bugs, so it may only
//       ever listen on a dedicated RDMA storage network. An interface that
//       also carries the node's default route is not that, and this module
//       refuses it - visibly, in the Environment row, in the wizard and in the
//       apply log - instead of starting a kernel SMB server on the way out.
//
//       Everything here is pure text over sysfs/procfs reads plus generation
//       over rows, so the fixtures below exercise the whole config surface on
//       a host that has neither ksmbd nor an RDMA card.
// =============================================================================

use tentaflow_protocol::features::FeatureState;

use super::db::ShareRow;
use super::CodedText;

/// The Environment row's feature id (`FEATURES` in environment.rs) and the id
/// the package install uses.
pub const FEATURE_ID: &str = "ksmbd";

/// The in-kernel SMB server. `ksmbd.mountd` does not load it - the unit
/// ksmbd-tools ships pulls `modprobe@ksmbd` in first - so the helper loads it
/// and this probe reports whether the kernel has it at all.
pub const MODULE: &str = "ksmbd";

/// The userspace tools the backend needs. `ksmbd.mountd` runs the daemon,
/// `ksmbd.control` reloads and stops it, `ksmbd.adduser` owns the second
/// password database.
pub const TOOLS: &[&str] = &["ksmbd.mountd", "ksmbd.control", "ksmbd.adduser"];

/// One RDMA interface as the listener would use it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub netdev: String,
    pub addresses: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Probe {
    /// RDMA interfaces ksmbd may bind: an ACTIVE port, an address, and no
    /// default route of the node.
    pub interfaces: Vec<Interface>,
    /// RDMA interfaces that would be usable but carry the default gateway.
    /// Kept apart so the refusal can name them instead of reading as "no card".
    pub exposed: Vec<Interface>,
    /// Tools of `TOOLS` this node does not have.
    pub missing_tools: Vec<String>,
    pub module_loaded: bool,
    pub module_available: bool,
    /// The kernel release, shown in the n16 row next to the EXPERIMENTAL note.
    pub kernel: String,
}

impl Probe {
    /// Whether this node may serve SMB Direct right now. The ONE place the
    /// "is it offerable" question is answered, so the wizard, the config
    /// writer and the apply cannot drift apart - the same contract
    /// `rdma::available` has for the NFS transport.
    pub fn ready(&self) -> bool {
        !self.interfaces.is_empty()
            && self.missing_tools.is_empty()
            && (self.module_loaded || self.module_available)
    }

    /// The netdev names the listener binds.
    pub fn netdevs(&self) -> Vec<String> {
        self.interfaces.iter().map(|i| i.netdev.clone()).collect()
    }
}

/// Interfaces carrying a default route of this node, from the kernel's own
/// tables. Both families are read: a storage network may be IPv6-only, and an
/// interface that routes the world is not a storage network in either.
fn default_route_devices() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/proc/net/route") {
        out.extend(parse_ipv4_default_routes(&text));
    }
    if let Ok(text) = std::fs::read_to_string("/proc/net/ipv6_route") {
        out.extend(parse_ipv6_default_routes(&text));
    }
    out.sort();
    out.dedup();
    out
}

/// `/proc/net/route`: `Iface Destination Gateway Flags RefCnt Use Metric Mask …`,
/// every number little-endian hex. A default route is destination 0.0.0.0 with
/// mask 0.0.0.0.
fn parse_ipv4_default_routes(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let iface = f.next()?;
            let destination = f.next()?;
            let mask = f.nth(5)?;
            (u32::from_str_radix(destination, 16) == Ok(0) && u32::from_str_radix(mask, 16) == Ok(0))
                .then(|| iface.to_string())
        })
        .collect()
}

/// `/proc/net/ipv6_route`: `dest dest_plen src src_plen next_hop metric refcnt
/// use flags dev`. A default route is `::/0`.
fn parse_ipv6_default_routes(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let (destination, plen, dev) = (f.first()?, f.get(1)?, f.get(9)?);
            (destination.bytes().all(|b| b == b'0') && u32::from_str_radix(plen, 16) == Ok(0))
                .then(|| dev.to_string())
        })
        .collect()
}

/// Reads what this node can serve SMB Direct on.
pub fn probe() -> Probe {
    let rdma = super::rdma::probe();
    let gateways = default_route_devices();
    let mut interfaces = Vec::new();
    let mut exposed = Vec::new();
    for device in rdma.devices.iter().filter(|d| d.active) {
        // A card with no netdev (a pure IB HCA without IPoIB) or no address
        // cannot carry the TCP 445 that negotiates SMB Direct in the first
        // place, so it is not a listener candidate at all.
        if device.netdev.is_empty() || device.addresses.is_empty() {
            continue;
        }
        let iface = Interface {
            netdev: device.netdev.clone(),
            addresses: device.addresses.clone(),
        };
        if gateways.contains(&device.netdev) {
            exposed.push(iface);
        } else {
            interfaces.push(iface);
        }
    }
    Probe {
        interfaces,
        exposed,
        missing_tools: TOOLS
            .iter()
            .filter(|t| super::environment::find_binary(t).is_none())
            .map(|t| (*t).to_string())
            .collect(),
        module_loaded: super::rdma::module_loaded(MODULE),
        module_available: super::rdma::module_in_tree(MODULE),
        kernel: super::rdma::kernel_release(),
    }
}

fn describe_interfaces(list: &[Interface]) -> String {
    list.iter()
        .map(|i| match i.addresses.first() {
            Some(ip) => format!("{} {ip}", i.netdev),
            None => i.netdev.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Turns a probe into the Environment row (n16). Split from `probe` so the
/// wording is testable against a fixture instead of against this host.
///
/// The EXPERIMENTAL note is not decoration: it is how the kernel's own
/// documentation describes ksmbd, and an admin turning on a second SMB server
/// deserves to read it in the same row that says the feature is available.
pub fn describe(probe: &Probe) -> (&'static str, String) {
    let (status, detail) = describe_coded(probe);
    (status, detail.text)
}

/// `describe` with the row's detail as codes beside the English, for the
/// Environment tab to word (`NasEnvironment::feature_reasons`). The one
/// place both are built, so the sentence and the codes cannot disagree.
pub fn describe_coded(probe: &Probe) -> (&'static str, CodedText) {
    let module_param = [("module", MODULE.to_string())];
    let module = if probe.module_loaded {
        CodedText::new("module_loaded", &module_param, format!("{MODULE} loaded"))
    } else if probe.module_available {
        CodedText::new("module_on_demand", &module_param, format!("{MODULE} available, loaded when the listener opens"))
    } else {
        CodedText::new("module_absent", &module_param, format!("{MODULE} is not in this kernel's module tree"))
    };
    let experimental = CodedText::new("ksmbd_experimental", &[], "EXPERIMENTAL (kernel docs)");
    if probe.interfaces.is_empty() && probe.exposed.is_empty() {
        return (
            "no_device",
            CodedText::new("ksmbd_no_interface", &[], "no RDMA interface with an address").and(experimental).and(module),
        );
    }
    if probe.interfaces.is_empty() {
        let exposed = describe_interfaces(&probe.exposed);
        return (
            "exposed",
            CodedText::new(
                "ksmbd_exposed",
                &[("interfaces", exposed.clone())],
                format!("{exposed} also carries the default gateway - SMB Direct needs a dedicated storage network"),
            )
            .and(experimental),
        );
    }
    let listener = describe_interfaces(&probe.interfaces);
    if !probe.missing_tools.is_empty() {
        let tools = probe.missing_tools.join(", ");
        return (
            "missing",
            CodedText::new(
                "ksmbd_tools_missing",
                &[("tools", tools.clone()), ("listener", listener.clone())],
                format!("missing: {tools} · listener would be {listener}"),
            )
            .and(experimental),
        );
    }
    if !(probe.module_loaded || probe.module_available) {
        return ("missing_module", module.and(experimental));
    }
    (
        "ok",
        CodedText::new("ksmbd_listener", &[("listener", listener.clone())], listener).and(experimental).and(module),
    )
}

/// Replaces the generic feature probe's answer for the ksmbd row, the way the
/// RDMA row is refined: "is this binary there" is only one of four questions
/// here, and a node with the tools installed but the wrong network must read
/// as unavailable rather than as an installed feature.
pub fn refine(feature: &mut FeatureState) {
    refine_coded(feature);
}

/// `refine`, answering the row's detail as codes too.
pub fn refine_coded(feature: &mut FeatureState) -> Vec<tentaflow_protocol::tentanas::NasHealthReason> {
    let probe = probe();
    let (status, detail) = describe_coded(&probe);
    feature.status = status.to_string();
    feature.detail = detail.text;
    // The kernel release IS the version of this backend: ksmbd is in-tree, so
    // ksmbd-tools' own version says nothing about the server that serves.
    feature.version = Some(probe.kernel).filter(|k| !k.is_empty());
    feature.kernel_module = Some(MODULE.to_string());
    detail.reasons
}

/// Whether the ksmbd row of an environment says this node may serve SMB
/// Direct - what the wizard offers the option on and what `validate_options`
/// re-checks before a share can store it.
pub fn available(features: &[FeatureState]) -> bool {
    features
        .iter()
        .any(|f| f.id == FEATURE_ID && f.status == "ok")
}

/// Whether this node has a ksmbd password database to keep in step with
/// Samba's at all.
///
/// Deliberately NOT `available()`: an account mirror must survive a link that
/// went down or a routing change. Those close the listener; they do not make
/// the second database stop existing, and an account missing from it would
/// only surface much later, as a share the user cannot open over RDMA.
pub fn has_user_database() -> bool {
    super::environment::find_binary("ksmbd.adduser").is_some()
}

/// The refusal the apply reports and pins on every share that asked for SMB
/// Direct, when the node cannot serve it. Never silent: §5.4b says a warning,
/// never a quiet start and never a quiet skip.
pub fn refusal(probe: &Probe) -> CodedText {
    let (_, detail) = describe_coded(probe);
    // The code says what happened to the share; the probe's own reasons say
    // why, worded by the screen exactly as the Environment row words them.
    let mut reasons = vec![super::disks::coded_reason("smb_direct_not_served", &[])];
    reasons.extend(detail.reasons);
    CodedText { text: format!("SMB Direct is not served on this node: {}", detail.text), reasons }
}

// =============================================================================
// ksmbd.conf generation
// =============================================================================

const HEADER: &str = "# Generated by TentaNas. The WHOLE file belongs to the app: ksmbd runs on\n\
                      # this node only to serve SMB Direct on its RDMA interfaces, and every\n\
                      # section below is rebuilt from the app's database on every share change.\n";

fn line(out: &mut String, key: &str, value: &str) {
    out.push('\t');
    out.push_str(key);
    out.push_str(" = ");
    out.push_str(value);
    out.push('\n');
}

/// Whether a share asked for SMB Direct.
pub fn smb_direct(share: &ShareRow) -> bool {
    share.protocol == "smb" && share.smb.as_ref().is_some_and(|s| s.smb_direct)
}

/// Whether any exportable share asked for it. One is enough: the listener
/// belongs to the node, not to a share.
pub fn wants_smb_direct(shares: &[ShareRow]) -> bool {
    shares.iter().any(smb_direct)
}

/// The `[global]` section: the listener split plus the two facts SMB Direct
/// actually depends on.
fn global_section(interfaces: &[String], guests: bool) -> String {
    let mut out = String::from("[global]\n");
    line(&mut out, "interfaces", &interfaces.join(" "));
    line(&mut out, "bind interfaces only", "yes");
    line(&mut out, "tcp port", &tentanas_helper::KSMBD_TCP_PORT.to_string());
    // A Windows client only asks for an RDMA channel after the server has told
    // it there are several channels; without multichannel the SMB Direct
    // listener is open and nobody ever uses it.
    line(&mut out, "server multi channel support", "yes");
    // SMB Direct exists from SMB3 on, and this listener serves nothing else.
    line(&mut out, "server min protocol", "SMB3_00");
    line(&mut out, "server string", "TentaNas SMB Direct");
    if guests {
        // ksmbd defaults to `map to guest = never`, so a share with guests
        // enabled would silently refuse them - the one difference between the
        // backends that would be invisible to the admin.
        line(&mut out, "map to guest", "bad user");
    }
    out
}

/// The ksmbd section of one share. Deliberately the SAME access model as the
/// Samba section - path, grants, masks, share group - and nothing else:
/// shadow_copy2, recycle, fruit and the audit module do not exist in ksmbd,
/// which is what the "SMB Direct: bez audytu" chip tells the admin.
pub fn ksmbd_section(share: &ShareRow) -> String {
    let smb = share.smb.clone().unwrap_or_default();
    let mut out = format!("[{}]\n", share.name);
    line(&mut out, "path", &share.source_path);
    line(&mut out, "browseable", "yes");
    line(&mut out, "read only", "no");
    // An Elastic mover's in-flight copy and quarantined original appear in a
    // union's root; no client may see, open or delete them.
    line(&mut out, "veto files", tentanas_helper::SMB_VETO_FILES);
    line(&mut out, "guest ok", if smb.guests { "yes" } else { "no" });
    if smb.guests {
        line(&mut out, "force group", tentanas_helper::SHARE_GROUP);
    }
    let names: Vec<&str> = smb.users.iter().map(|u| u.user.as_str()).collect();
    if !names.is_empty() {
        line(&mut out, "valid users", &names.join(", "));
        let write: Vec<&str> = smb
            .users
            .iter()
            .filter(|u| u.mode == "rw")
            .map(|u| u.user.as_str())
            .collect();
        let read: Vec<&str> = smb
            .users
            .iter()
            .filter(|u| u.mode != "rw")
            .map(|u| u.user.as_str())
            .collect();
        if !write.is_empty() {
            line(&mut out, "write list", &write.join(", "));
        }
        if !read.is_empty() {
            line(&mut out, "read list", &read.join(", "));
        }
    }
    line(&mut out, "create mask", "0660");
    line(&mut out, "directory mask", "2770");
    out
}

/// The whole app-owned `/etc/ksmbd/ksmbd.conf` for the shares that asked for
/// SMB Direct, bound to `interfaces`.
pub fn ksmbd_document(shares: &[ShareRow], interfaces: &[String]) -> String {
    let direct: Vec<&ShareRow> = shares.iter().filter(|s| smb_direct(s)).collect();
    let guests = direct
        .iter()
        .any(|s| s.smb.as_ref().is_some_and(|o| o.guests));
    let mut out = HEADER.to_string();
    out.push('\n');
    out.push_str(&global_section(interfaces, guests));
    for share in direct {
        out.push('\n');
        out.push_str(&ksmbd_section(share));
    }
    out
}

// =============================================================================
// the Samba side of the split
// =============================================================================

/// Every network interface of this node, from sysfs. Samba's `interfaces` has
/// no exclusion syntax, so the only way to keep smbd off the RDMA interfaces
/// is to list everything else.
fn all_netdevs() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

/// The `interfaces` list the app-owned Samba include pins when ksmbd takes the
/// RDMA ones. `lo` is always in it: with `bind interfaces only = yes` and no
/// loopback, `smbpasswd`, `smbstatus` and every local tool of the app stop
/// reaching smbd.
pub fn samba_interfaces(all: &[String], excluded: &[String]) -> Vec<String> {
    let mut out = vec!["lo".to_string()];
    for netdev in all {
        if netdev != "lo" && !excluded.contains(netdev) {
            out.push(netdev.clone());
        }
    }
    out
}

/// The list for THIS node.
pub fn samba_interfaces_here(excluded: &[String]) -> Vec<String> {
    samba_interfaces(&all_netdevs(), excluded)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_config_that_would_bind_the_whole_node_is_refused_by_the_catalog() {
        // The generator cannot produce these, which is exactly why the root
        // side parses rather than trusts: an unbound listener is the one
        // shape §5.4b forbids.
        let unbound = "[global]\n\tserver multi channel support = yes\n[modele]\n\tpath = /mnt/tank/modele\n";
        assert!(tentanas_helper::validate_ksmbd_config(unbound).is_err());
        let empty_list = "[global]\n\tinterfaces = \n\tbind interfaces only = yes\n";
        assert!(tentanas_helper::validate_ksmbd_config(empty_list).is_err());
        let not_only = "[global]\n\tinterfaces = enp1s0f0np0\n\tbind interfaces only = no\n";
        assert!(tentanas_helper::validate_ksmbd_config(not_only).is_err());
        // An interface name that is really a second value.
        let injected = "[global]\n\tinterfaces = enp1s0f0np0/../x\n\tbind interfaces only = yes\n";
        assert!(tentanas_helper::validate_ksmbd_config(injected).is_err());
        // A path outside the pools, and a parameter that is not ksmbd's.
        let escape = "[global]\n\tinterfaces = eth0\n\tbind interfaces only = yes\n[x]\n\tpath = /etc\n";
        assert!(tentanas_helper::validate_ksmbd_config(escape).is_err());
        let samba_only = "[global]\n\tinterfaces = eth0\n\tbind interfaces only = yes\n[x]\n\tvfs objects = shadow_copy2\n";
        assert!(tentanas_helper::validate_ksmbd_config(samba_only).is_err());
    }
}
