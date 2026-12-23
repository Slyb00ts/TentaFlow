// =============================================================================
// File: tentanas/disks.rs - disk inventory, live I/O, SMART/NVMe health and
//       the sampler (plan-02 §5.4, tab "Dyski"). Sources, all JSON or /proc:
//
//       lsblk -J -b        identity, size, transport, partitions, mounts
//       /proc/diskstats    I/O counters every tick → rates, latency, util
//       smartctl --json=c  health, temperature, attributes, self-test log
//                          (privileged: goes through the broker)
//
//       The live picture lives in memory (one sampler per node); minute
//       samples and the raw SMART document go to tentanas.db so the detail
//       view can show 24 h / 7 d history and the attribute trend.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use parking_lot::RwLock;
use serde_json::Value;
use tentaflow_protocol::tentanas::{
    NasDisk, NasDiskIo, NasDiskWipeJournalClaim, NasDiskWipePlan, NasDiskWipeRefusal,
    NasHealthReason, NasReplacementAdvice, NasSmartAttribute, NasSmartSelfTest, NasTelemetryState,
};
use tentanas_helper::HelperCommand;

use super::broker;
use super::db::{self as store, DiskIdentity, SampleInsert};
use super::refusal::{DiskWords, Refusal};
use crate::db::DbPool;
use crate::profiling::collectors::elevation::ElevationToken;

const TICK: Duration = Duration::from_secs(5);
const INVENTORY_EVERY: Duration = Duration::from_secs(30);
const SAMPLE_EVERY: Duration = Duration::from_secs(60);
const SMART_EVERY: Duration = Duration::from_secs(30 * 60);
const PRUNE_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const SUMMARY_EVERY: Duration = Duration::from_secs(60);
/// A `wipefs` of one disk is a handful of small writes and a re-read, so the
/// only way it takes minutes is a device that has stopped answering - which
/// is precisely the case the timeout has to end rather than wait out.
const WIPE_TIMEOUT: Duration = Duration::from_secs(180);
/// Points of the per-row sparkline (one per tick → five minutes).
const HISTORY_POINTS: usize = 60;
/// Ticks the IOPS baseline of the Overview tile averages over - one hour.
/// It is a live indicator, not history, so it stays in the sampler's memory:
/// the minute samples in `tentanas.db` carry throughput and latency, never
/// per-direction operation rates.
const IOPS_BASELINE_POINTS: usize = 3600 / TICK.as_secs() as usize;

// ----- lsblk -------------------------------------------------------------------

const LSBLK_COLUMNS: &str =
    "NAME,PATH,TYPE,MODEL,SERIAL,WWN,SIZE,TRAN,ROTA,RM,REV,VENDOR,MOUNTPOINTS,FSTYPE,LABEL,UUID";

/// Device name prefixes that are not physical disks (virtual, optical,
/// arrays and volumes built ON disks - those belong to the pool views).
const SKIP_PREFIXES: &[&str] = &[
    "loop", "ram", "zram", "zd", "dm-", "sr", "fd", "md", "nbd", "drbd",
];

/// Older util-linux emits every JSON value as a string; newer ones type them.
fn json_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn json_u64(v: &Value) -> u64 {
    match v {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn json_bool(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.trim(), "1" | "true"),
        Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

fn sanitize_id(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') { c } else { '_' })
        .collect()
}

/// Stable identity across reboots and name changes: WWN, then serial, then
/// (virtual disks without either) the kernel name.
fn disk_id(name: &str, serial: Option<&str>, wwn: Option<&str>) -> String {
    if let Some(w) = wwn {
        return format!("wwn-{}", sanitize_id(w.trim_start_matches("0x")));
    }
    if let Some(s) = serial {
        return format!("sn-{}", sanitize_id(s));
    }
    format!("dev-{}", sanitize_id(name))
}

#[derive(Debug, Default)]
struct Usage {
    mountpoints: Vec<String>,
    zfs_pool: Option<String>,
    raid_member: Option<String>,
    has_children_or_fs: bool,
    /// First filesystem signature seen that is neither a ZFS nor a RAID member
    /// label. `has_children_or_fs` only says THAT something occupies the disk;
    /// this says what, so the "used" role can name it instead of being a
    /// catch-all the reader cannot act on.
    fs_hint: Option<String>,
    /// UUID of the very signature `fs_hint` names - the two are set together
    /// and never separately, because a disk reporting one filesystem's type
    /// beside another's UUID is what an import would then adopt.
    fs_uuid: Option<String>,
    /// LABEL of that same signature, set with the other two for the same
    /// reason. It is the one human-readable name a bare filesystem carries,
    /// and the wipe plan needs it: "d3" tells an admin which Elastic branch a
    /// leftover xfs used to be, while "xfs" does not.
    fs_label: Option<String>,
}

fn collect_usage(node: &Value, usage: &mut Usage) {
    if let Some(mps) = node.get("mountpoints").and_then(Value::as_array) {
        usage
            .mountpoints
            .extend(mps.iter().filter_map(json_str));
    }
    let fstype = node.get("fstype").and_then(json_str);
    let label = node.get("label").and_then(json_str);
    match fstype.as_deref() {
        Some("zfs_member") => usage.zfs_pool = usage.zfs_pool.take().or(label),
        Some("linux_raid_member") => usage.raid_member = usage.raid_member.take().or(label),
        Some(other) => {
            usage.has_children_or_fs = true;
            // Keep the OUTERMOST signature: collect_usage recurses into
            // children afterwards, so the first one seen is the disk's own or
            // its first partition's, which is what the role should name.
            if usage.fs_hint.is_none() {
                usage.fs_hint = Some(other.to_string());
                usage.fs_uuid = node.get("uuid").and_then(json_str);
                usage.fs_label = label;
            }
        }
        None => {}
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        usage.has_children_or_fs = true;
        for c in children {
            collect_usage(c, usage);
        }
    }
}

fn role_of(usage: &Usage) -> (&'static str, Option<String>) {
    if usage
        .mountpoints
        .iter()
        .any(|m| matches!(m.as_str(), "/" | "/boot" | "/boot/efi" | "[SWAP]"))
    {
        return ("system", None);
    }
    if let Some(pool) = &usage.zfs_pool {
        return ("pool_member", Some(pool.clone()));
    }
    if let Some(array) = &usage.raid_member {
        return ("array_member", Some(array.clone()));
    }
    if !usage.mountpoints.is_empty() {
        return ("mounted", None);
    }
    if usage.has_children_or_fs {
        return ("used", None);
    }
    ("free", None)
}

/// Builds the identity part of a `NasDisk` from one lsblk block device.
pub fn disk_from_lsblk(node: &Value) -> Option<NasDisk> {
    let name = node.get("name").and_then(json_str)?;
    if node.get("type").and_then(json_str).as_deref() != Some("disk") {
        return None;
    }
    if SKIP_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return None;
    }
    let serial = node.get("serial").and_then(json_str);
    let wwn = node.get("wwn").and_then(json_str);
    let rotational = json_bool(node.get("rota").unwrap_or(&Value::Null));
    let transport = node
        .get("tran")
        .and_then(json_str)
        .unwrap_or_else(|| if name.starts_with("nvme") { "nvme".into() } else { "unknown".into() });
    let kind = if name.starts_with("nvme") || transport == "nvme" {
        "nvme"
    } else if rotational {
        "hdd"
    } else {
        "ssd"
    };
    let mut usage = Usage::default();
    collect_usage(node, &mut usage);
    let (role, member_of) = role_of(&usage);
    let vendor = node.get("vendor").and_then(json_str);
    let model = node.get("model").and_then(json_str).unwrap_or_default();
    let model = match vendor {
        // lsblk reports ATA disks with vendor "ATA" - the model already
        // names the maker there.
        Some(v) if !model.starts_with(&v) && v != "ATA" => format!("{v} {model}"),
        _ => model,
    };
    Some(NasDisk {
        disk_id: disk_id(&name, serial.as_deref(), wwn.as_deref()),
        path: node
            .get("path")
            .and_then(json_str)
            .unwrap_or_else(|| format!("/dev/{name}")),
        name,
        kind: kind.to_string(),
        model,
        serial: serial.unwrap_or_default(),
        wwn,
        size_bytes: json_u64(node.get("size").unwrap_or(&Value::Null)),
        transport,
        rotational,
        removable: json_bool(node.get("rm").unwrap_or(&Value::Null)),
        firmware: node.get("rev").and_then(json_str),
        role: role.to_string(),
        member_of,
        missing: false,
        health: "unknown".to_string(),
        health_reason: String::new(),
        health_reasons: Vec::new(),
        temperature_c: None,
        power_on_hours: None,
        reallocated_sectors: None,
        pending_sectors: None,
        crc_errors: None,
        media_errors: None,
        wear_pct: None,
        smart_available: false,
        smart_passed: None,
        smart_read_at: None,
        io: NasDiskIo::default(),
        io_history_bps: Vec::new(),
        mountpoints: usage.mountpoints,
        fs_type: usage.fs_hint,
        fs_uuid: usage.fs_uuid,
        fs_label: usage.fs_label,
        // lsblk knows the pool from the member label, never the vdev inside
        // it; `refresh_inventory` fills these from `zpool status`.
        vdev_role: String::new(),
        vdev_kind: String::new(),
        // An Elastic Array leaves NO signature on its disks - the union is a
        // mergerfs mount over ordinary per-disk filesystems - so lsblk cannot
        // see this either; `refresh_inventory` fills it from this node's own
        // array rows.
        array_role: String::new(),
    })
}

// =============================================================================
// Clearing a disk: the plan
// =============================================================================
//
// Read-only, and the whole point of it is the REASON. A disk that reads as
// `used` on the Disks tab cannot be put into a pool or an array, and until
// this existed the only way to free one was to build an array on it. What an
// admin needs before erasing 32 TB is not a yes/no but a sentence naming what
// occupies the disk and what to do about it.
//
// NONE of these checks is a safety guarantee, and the code must not pretend
// otherwise. `lsblk` - which is all `NasDisk` is built from - cannot see an
// Elastic Array branch at all: the branches are mounted inside the union
// process's own mount namespace and only the union is published to the host.
// On a live node `grep -c xfs /proc/mounts` read 0 while nine branches were
// mounted. The guarantee is the exclusive open of the block device on the
// privileged side, which the kernel refuses for a filesystem mounted in ANY
// namespace. Everything here exists to explain a refusal BEFORE the kernel
// has to produce it.

/// The Elastic journal that still claims a disk, with the one fact the
/// protocol struct does not carry: whether the array is serving right now.
///
/// Read from the node's journals (`0700 root`), which is the only place a
/// dissolved array still exists - a dissolve keeps the journal so the array
/// import can take the array back, and the database row is gone.
pub struct JournalClaim {
    pub claim: NasDiskWipeJournalClaim,
    /// The union is published on the host, or the journal still holds a
    /// namespace anchor. `None` means the mount table could not be read:
    /// unknown, and unknown is never "free".
    pub serving: Option<bool>,
}

/// The wipe refusal for a disk that another organisation of this node still
/// claims through its Elastic journal. A code the dialog words in the admin's
/// language, because the detail beside it is the node's sentence.
pub const JOURNAL_OTHER_ORG: &str = "journal_other_org";

/// The role a disk of ANOTHER organisation's live Elastic Array is shown
/// under (`hide_other_org_array`). The disk inventory is the node's - every
/// tenant's Disks tab reads the same lsblk scan and the same array rows - so
/// the membership `apply_array_membership` fills in names every tenant's
/// arrays. The disk stays visible (it is shared hardware, and hiding it would
/// look like a free disk), but only as "in another organisation's array".
pub const ROLE_OTHER_ORG_ARRAY: &str = "other_org_array";

/// Turns a disk of an Elastic Array that `own_arrays` (the asking
/// organisation's array names) does not hold into a disk of "another
/// organisation's array": no array name, no part in it, no branch filesystem,
/// no mount path. Applied per request, on the copy that leaves the server -
/// the shared inventory keeps the real membership, which the node's own
/// checks (pool eligibility, array claims) need whoever asks.
///
/// The role rewrite below only touches an Elastic member (`array_role` set):
/// a ZFS pool or an mdraid set is named by a label ON the disk, which any
/// admin of the node can read with lsblk, and neither is owned by a tenant.
/// But a branch mountpoint is scrubbed off EVERY disk regardless of role,
/// because a member whose disk id has drifted stops being one (see
/// `own_branch_mount`) while its mount still names the array by path.
///
/// EVERY field of `NasDisk` was weighed against "can it carry the array's
/// name or the array's shape", and this is the list of what goes:
/// - `member_of`: the array's name itself.
/// - `mountpoints`: a branch is mounted at
///   `/mnt/tentanas-branches/<array>/{data,cache}/<disk>` or `…/parity/<n>`
///   (`tentanas_helper::elastic::BRANCH_ROOT`), and lsblk reports that path
///   for the disk and its partitions. ALL of them go, not only the ones under
///   the branch root: every mount of another tenant's member is that
///   tenant's, its path is chosen by it, and "mounted" is already said by
///   the role and refused by the wipe plan.
/// - `array_role`: the disk's part in the array (data/cache/parity), which
///   says how that tenant built it.
/// - `fs_type` / `fs_label` / `fs_uuid`: the branch filesystem; the label is
///   the branch name and the UUID is the array's `expected_uuid`.
/// - `vdev_role` / `vdev_kind`: empty for an Elastic member (they describe a
///   ZFS vdev of `member_of`), cleared so no future filler can put the
///   array's layout there.
///
/// Kept, because they are the shared HARDWARE every admin of the node reads
/// with lsblk/smartctl and none is written from an array: `disk_id`, `name`,
/// `path` (`/dev/…`), `kind`, `model`, `serial`, `wwn`, `size_bytes`,
/// `transport`, `rotational`, `removable`, `firmware`, the SMART figures
/// (`health`, `temperature_c`, `power_on_hours`, `reallocated_sectors`,
/// `pending_sectors`, `crc_errors`, `media_errors`, `wear_pct`,
/// `smart_available`, `smart_passed`, `smart_read_at`), `health_reason`
/// and `health_reasons` (built by `score_health` from SMART counters, plus
/// `grade_disk_health`'s FAULTED/UNAVAIL code, which names no pool; no code
/// carries a pool or array name as a parameter either) and the I/O figures
/// (`io`, `io_history_bps`: numbers). `role` stays, rewritten to
/// `ROLE_OTHER_ORG_ARRAY`.
pub fn hide_other_org_array(disk: &mut NasDisk, own_arrays: &std::collections::BTreeSet<String>) {
    // A branch mount names its array by PATH alone
    // (`/mnt/tentanas-branches/<array>/{data,cache}/<disk>` or
    // `…/parity/<n>`), so it leaks even off an `array_member`: a disk whose
    // id drifted (a WWN that stops reporting behind a new HBA or USB bridge)
    // falls out of `array_membership` entirely and is reported as plain
    // "mounted", but lsblk still shows where it is mounted. Every mountpoint
    // under another organisation's branch is dropped here, whatever this
    // disk's role turns out to be.
    disk.mountpoints.retain(|path| own_branch_mount(path, own_arrays));

    if disk.role != "array_member" || disk.array_role.is_empty() {
        return;
    }
    if disk.member_of.as_ref().is_some_and(|name| own_arrays.contains(name)) {
        return;
    }
    disk.role = ROLE_OTHER_ORG_ARRAY.to_string();
    disk.member_of = None;
    disk.array_role.clear();
    disk.mountpoints.clear();
    disk.fs_uuid = None;
    disk.fs_label = None;
    disk.fs_type = None;
    disk.vdev_role.clear();
    disk.vdev_kind.clear();
}

/// Whether `path` may be shown to this caller: anything outside the Elastic
/// branch root is shared hardware or a ZFS/mdraid mount, named by a label ON
/// the disk rather than by an org, so it is always kept. A branch mount is
/// kept only when its `<array>` segment is one of `own_arrays` - otherwise
/// it names another organisation's array and must go, exactly like
/// `member_of` above.
fn own_branch_mount(path: &str, own_arrays: &std::collections::BTreeSet<String>) -> bool {
    match path.strip_prefix(tentanas_helper::elastic::BRANCH_ROOT) {
        Some(rest) => rest.split('/').next().is_some_and(|array| own_arrays.contains(array)),
        None => true,
    }
}

fn refuse(code: &str, detail: String) -> NasDiskWipeRefusal {
    NasDiskWipeRefusal { code: code.to_string(), detail }
}

/// The one refusal for a disk another organisation of this node holds, live
/// or through its journal alike. It names no array - the caller may not know
/// it - and says only what this organisation cannot do.
fn refuse_other_org(name: &str) -> NasDiskWipeRefusal {
    refuse(
        JOURNAL_OTHER_ORG,
        format!(
            "{name}: the disk belongs to an Elastic Array of another organisation on this node - \
             this organisation can neither clear nor adopt it"
        ),
    )
}

/// Everything clearing `disk` would remove and every reason the node would
/// refuse. Pure: it reads no device, runs no tool and changes nothing.
pub fn plan_wipe(disk: &NasDisk, journal: Option<JournalClaim>) -> NasDiskWipePlan {
    let name = disk.name.as_str();
    let mounts = || disk.mountpoints.join(", ");
    let mut refusals = Vec::new();
    match disk.role.as_str() {
        "system" => refusals.push(refuse(
            "system",
            format!(
                "{name}: this is the node's system disk ({}) - no operation frees it; \
                 move the system to another medium if this disk has to be free",
                mounts()
            ),
        )),
        "pool_member" => refusals.push(refuse(
            "zfs_pool",
            format!(
                "{name}: the disk belongs to ZFS pool {} - destroy the pool or detach this disk \
                 from it, then clear it again",
                disk.member_of.as_deref().unwrap_or("?")
            ),
        )),
        "array_member" if disk.array_role.is_empty() => refusals.push(refuse(
            "mdraid",
            format!(
                "{name}: the disk is a member of mdraid array {} - stop the array \
                 (mdadm --stop) and clear the disk again",
                disk.member_of.as_deref().unwrap_or("?")
            ),
        )),
        // `array_role` is what separates the two owners that share this role:
        // it is set only for a member of an Elastic Array this node has a
        // record of, and empty for an mdraid member, whose label `lsblk`
        // reads off the disk itself.
        "array_member" => refusals.push(refuse(
            "elastic_member",
            format!(
                "{name}: the disk belongs to Elastic Array {} as {} - dissolve the array, then \
                 clear its disks",
                disk.member_of.as_deref().unwrap_or("?"),
                disk.array_role
            ),
        )),
        // Another organisation's LIVE array (`hide_other_org_array` ran on
        // this disk before the plan): refused like its journal would be, and
        // without the name the `elastic_member` sentence above would print.
        ROLE_OTHER_ORG_ARRAY => refusals.push(refuse_other_org(name)),
        // A LUN another target serves to this node (`mark_remote`). Clearing
        // it from here erases the target's volume - possibly this node's own
        // export reached over loopback - under the clients that use it.
        ROLE_REMOTE => refusals.push(refuse(
            ROLE_REMOTE,
            format!(
                "{name}: this is a remote disk (iSCSI/NVMe-oF) this node sees as a client - \
                 its data belongs to the target that exports it; log out of the target \
                 instead of clearing the disk"
            ),
        )),
        "mounted" => refusals.push(refuse(
            "mounted",
            format!(
                "{name}: the disk has a mounted filesystem ({}) - unmount it and clear it again",
                mounts()
            ),
        )),
        _ => (),
    }
    // A mount the role did not already refuse. `role_of` reports 'system' or
    // 'mounted' for a disk with mountpoints, so this only fires for one the
    // inventory classified by a signature while something still has it
    // mounted - and it is then the last legible warning before the kernel's.
    if refusals.is_empty() && !disk.mountpoints.is_empty() {
        refusals.push(refuse(
            "mounted",
            format!(
                "{name}: the disk has a mounted filesystem ({}) - unmount it and clear it again",
                mounts()
            ),
        ));
    }
    let claim = journal.and_then(|journal| match journal.serving {
        // Another tenant's array, served or dissolved alike: refused, and
        // refused WITHOUT its name - the claim carries none by now
        // (`journal_claim_of`). The owner's rule is that a tenant may not
        // destroy what it may not adopt, and it may not adopt this.
        _ if journal.claim.owner_kind == super::elastic::OWNER_KIND_OTHER_ORG_ON_NODE => {
            // A live array of that organisation has already been refused by
            // its role; one sentence says it once.
            if !refusals.iter().any(|r| r.code == JOURNAL_OTHER_ORG) {
                refusals.push(refuse_other_org(name));
            }
            None
        }
        Some(true) => {
            refusals.push(refuse(
                "journal_serving",
                format!(
                    "{name}: the disk belongs to Elastic Array {}, which still serves its union on \
                     this node - dissolve the array, then clear its disks",
                    journal.claim.name
                ),
            ));
            None
        }
        None => {
            refusals.push(refuse(
                "journal_unknown",
                format!(
                    "{name}: whether Elastic Array {} is still served could not be read - \
                     an unknown state is not a free one; read the plan again when the node \
                     answers",
                    journal.claim.name
                ),
            ));
            None
        }
        Some(false) => Some(journal.claim),
    });
    NasDiskWipePlan {
        disk_id: disk.disk_id.clone(),
        name: disk.name.clone(),
        path: disk.path.clone(),
        size_bytes: disk.size_bytes,
        model: disk.model.clone(),
        serial: disk.serial.clone(),
        fs_type: disk.fs_type.clone(),
        fs_label: disk.fs_label.clone(),
        fs_uuid: disk.fs_uuid.clone(),
        // Never for another tenant's member: `hide_other_org_array` has
        // cleared them already, and the plan repeats the rule on its own
        // because a branch mount path is `/mnt/tentanas-branches/<array>/…`
        // and the dialog prints this list ("zamontowany w …").
        mountpoints: if disk.role == ROLE_OTHER_ORG_ARRAY {
            Vec::new()
        } else {
            disk.mountpoints.clone()
        },
        allowed: refusals.is_empty(),
        refusals,
        journal_claim: claim,
    }
}

/// Why a wipe request was refused before anything privileged ran. The two
/// cases are kept apart because they mean different things to the caller: a
/// mismatch is the REQUEST being wrong (a stale dialog, a hand-built frame),
/// while the node's own state is the DISK being unavailable, and only the
/// second is worth showing an admin as a condition to fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WipeRefusal {
    BadRequest(String),
    NotAvailable(String),
}

/// The wipe request turned into the ONE privileged command that performs it.
///
/// Pure over the plan the node just read for itself, so every gate between
/// "an admin clicked" and "a device is opened" is a decision a test can make
/// the node take. It is also the only place a `HelperCommand::DiskWipe` is
/// ever built: the plan request cannot reach it, which is what makes the plan
/// read-only by construction rather than by review.
///
/// `plan` must be the node's OWN plan, never one a client carried back - the
/// device set moves, and a plan is a statement about the moment it was read.
pub fn wipe_command(
    plan: &NasDiskWipePlan,
    disk: &NasDisk,
    confirm_device: &str,
    release_journal_array: &str,
) -> Result<HelperCommand, WipeRefusal> {
    // The retype gate, against the PLAN's device name rather than anything the
    // request carried: a request naming a device that has since been renamed
    // fails here instead of reaching whatever answers to that name now.
    if confirm_device != plan.name {
        return Err(WipeRefusal::BadRequest(
            Refusal::bad_request(
                "disk_wipe_confirm_mismatch",
                format!("The retyped device name does not match {}", plan.name),
            )
            .disk(DiskWords::Kernel(plan.name.clone()))
            .wire(),
        ));
    }
    if plan.disk_id != disk.disk_id || plan.path != disk.path {
        return Err(WipeRefusal::BadRequest(
            Refusal::bad_request(
                "disk_wipe_plan_changed",
                "The plan is about another disk than the one the node has in its inventory now",
            )
            .wire(),
        ));
    }
    if !plan.refusals.is_empty() {
        // The plan's own reasons are the dialog's; the request that ignored
        // them is refused with a code, and the reasons go along as its
        // sentence.
        let reasons = plan.refusals.iter().map(|r| r.detail.as_str()).collect::<Vec<_>>().join("; ");
        return Err(WipeRefusal::NotAvailable(Refusal::not_available("disk_wipe_refused", reasons).wire()));
    }
    // The SECOND acknowledgement, deliberately not a boolean: it names the
    // array, so a client that never showed the claim cannot satisfy it, and an
    // acknowledgement meant for one array cannot release another's journal.
    let release_journal = match (&plan.journal_claim, release_journal_array) {
        (None, "") => None,
        (None, _) => {
            return Err(WipeRefusal::BadRequest(
                Refusal::bad_request(
                    "disk_wipe_no_journal",
                    "No Elastic Array journal reserves this disk - read the plan again",
                )
                .wire(),
            ))
        }
        (Some(claim), ack) if ack == claim.name => Some(claim.array_id.clone()),
        (Some(claim), _) => {
            return Err(WipeRefusal::NotAvailable(
                Refusal::not_available(
                    "disk_wipe_journal_unacknowledged",
                    format!(
                    "The journal of dissolved Elastic Array {} still reserves this disk - confirm \
                         the loss of this array or bring it back with an array import",
                    claim.name
                ),
                )
                .param("array", &claim.name)
                .wire(),
            ))
        }
    };
    Ok(HelperCommand::DiskWipe {
        device: disk.path.clone(),
        // Identity beside the path, because the path is not one: the
        // privileged side re-resolves the disk from these three and refuses if
        // the node now answers on a different device.
        wwn: disk.wwn.clone().filter(|w| !w.is_empty()),
        serial: (!disk.serial.is_empty()).then(|| disk.serial.clone()),
        bytes: disk.size_bytes,
        release_journal,
    })
}

/// Runs the wipe and reports what it removed.
///
/// A job rather than a direct answer for two reasons that are not cosmetic:
/// the step log IS the audit trail of the one operation in the product that
/// erases a disk outside a create, and the Disks tab has to show the disk as
/// `free` afterwards - which only a fresh inventory can say, and saying it
/// here means the admin does not have to wait out a poll to learn whether the
/// disk actually came back.
pub async fn wipe_job(
    h: super::jobs::JobHandle,
    command: HelperCommand,
    explicit: Option<Arc<ElevationToken>>,
) -> Result<()> {
    let out = super::jobs::run_step(&h, &command, explicit.as_deref(), WIPE_TIMEOUT).await?;
    drop(explicit);
    let result: tentanas_helper::elastic::DiskWipeResult = serde_json::from_str(&out.stdout)?;
    // The released journal's file is named by the array's id, and the array
    // row is gone by now: its step names the array the admin acknowledged.
    if let (HelperCommand::DiskWipe { release_journal: Some(array_id), .. }, Some(name)) =
        (&command, &result.journal_released)
    {
        h.name_id(array_id, name);
    }
    for step in &result.steps {
        h.log(step);
    }
    // The signature's kind, place and label - a label is a name somebody
    // chose. Its UUID is an id and is not written (owner decision
    // 2026-09-26: job logs carry no ids).
    for signature in &result.removed {
        h.log(format!(
            "removed signature {} at {}{}",
            signature.kind,
            signature.offset,
            signature
                .label
                .as_deref()
                .map(|l| format!(" (label {l})"))
                .unwrap_or_default(),
        ));
    }
    if let Some(array) = &result.journal_released {
        h.log(format!(
            "released the journal reservation of Elastic Array {array}: the array can no longer \
             be brought back by an import"
        ));
    }
    h.log(format!("device {} reports no signatures any more", result.device));
    refresh_inventory(h.db()).await?;
    h.progress(100);
    Ok(())
}

/// The journal claiming one disk, out of every journal this node holds.
///
/// Identity, never the device name: a journal records a member's WWN and
/// serial, and matching on either is what makes the claim survive the kernel
/// renaming the disk between two boots.
///
/// `current` is the instance asking. Whether the journal is somebody else's
/// is decided HERE, against it - the dialog used to infer "foreign" from the
/// owner ids merely being filled in, which they always are, and so called
/// this instance's own dissolved arrays another instance's.
///
/// A journal of another organisation that lives on this node
/// (`OWNER_KIND_OTHER_ORG_ON_NODE`, decided against `orgs_on_node`) is still
/// returned - the disk IS claimed, and pretending otherwise would offer to
/// erase another tenant's array - but as a claim that carries nothing but
/// that code: no array id, no name, no role, no member count, no ids.
/// `plan_wipe` turns it into a refusal that names no array.
pub fn journal_claim_of(
    disk: &NasDisk,
    journals: &[tentanas_helper::elastic::ElasticJournalEntry],
    current: &tentanas_helper::elastic::ElasticOwner,
    orgs_on_node: &std::collections::BTreeSet<String>,
) -> Option<JournalClaim> {
    for entry in journals {
        let members = || {
            entry
                .spec
                .data
                .iter()
                .map(|d| (d, "data"))
                .chain(entry.spec.cache.iter().map(|d| (d, "cache")))
                .chain(entry.spec.parity.iter().map(|d| (d, "parity")))
        };
        let Some((_, role)) = members().find(|(member, _)| {
            member.disk_id == disk.disk_id
                || member
                    .wwn
                    .as_ref()
                    .is_some_and(|w| !w.is_empty() && disk.wwn.as_ref() == Some(w))
                || member
                    .serial
                    .as_ref()
                    .is_some_and(|s| !s.is_empty() && *s == disk.serial)
        }) else {
            continue;
        };
        let foreign = entry.spec.owner != *current;
        let kind = super::elastic::owner_kind(&entry.spec.owner, current, orgs_on_node);
        if kind == super::elastic::OWNER_KIND_OTHER_ORG_ON_NODE {
            // Blanked HERE, at the one place the journal is read for a wipe,
            // so no later step can leak what this tenant may not know.
            return Some(JournalClaim {
                claim: NasDiskWipeJournalClaim {
                    owner_foreign: true,
                    owner_kind: kind.to_string(),
                    ..Default::default()
                },
                serving: entry.union_mounted,
            });
        }
        // Another installation's ids never leave the node: the dialog words
        // the owner from `owner_kind`, and the wipe path re-reads the journal
        // itself rather than trusting anything the client carries back.
        let (owner_org_id, owner_addon_id) = super::elastic::owner_ids_for(kind, &entry.spec.owner);
        return Some(JournalClaim {
            claim: NasDiskWipeJournalClaim {
                array_id: entry.spec.array_id.clone(),
                name: entry.spec.name.clone(),
                array_role: role.to_string(),
                member_count: members().count() as u32,
                owner_org_id,
                owner_addon_id,
                owner_foreign: foreign,
                owner_kind: kind.to_string(),
                // The instance's display name is the platform database's, and
                // the dispatch handler adds it only for an owner of the asking
                // organisation.
                owner_instance_name: String::new(),
            },
            serving: entry.union_mounted,
        });
    }
    None
}

/// Kernel name → (vdev role, vdev kind) for every leaf of every imported
/// pool. The Disks tab names the group a disk serves ("tank · RAIDZ2"), which
/// only `zpool status` knows; reading it here - once per inventory refresh -
/// keeps it off the tab's five-second poll, where it used to cost a full pool
/// listing (datasets and snapshots included) per tick.
///
/// The second map is the same leaves' grading state
/// (`pools::leaf_grading_state`: a state word the parser does not know is
/// `unknown`, never `unavail`), from the same `zpool status` read:
/// FAULTED/UNAVAIL is what `grade_disk_health` calls "Awaria", and a second
/// pass over the pools for it would only be able to disagree with this one.
/// A leaf whose device node is gone is in neither map: its kernel name may
/// already belong to a new disk (`zfs::resolved_kernel_name`).
/// It is `None` when any pool could not be read: a
/// leaf missing from a PARTIAL read is unknown, not healthy, and reading it
/// as healthy would close a faulted disk's alert on one failed `zpool
/// status` and re-raise it - with a new timestamp - on the next.
///
/// The third answer is the pools that ARE imported, name → GUID - what tells
/// "this disk left every pool" from "its pool is not imported yet"
/// (`awaiting_pool_import`), and what the node remembers as its pools
/// (`store::remember_pools`).
///
/// The fourth is every leaf that is not serving its pool, with the pool it is
/// in: `lost_members` picks the ones whose disk is not in the machine.
async fn vdev_membership() -> PoolsRead {
    if !super::zfs::available() {
        // No ZFS, no pool, no leaf: that is a complete answer.
        return PoolsRead { leaf_states: Some(HashMap::new()), ..PoolsRead::default() };
    }
    let rows = match super::pools::list_rows().await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("tentanas: pool list for disk roles failed: {e}");
            return PoolsRead::default();
        }
    };
    let imported: HashMap<String, String> = rows.iter().map(|row| (row.name.clone(), row.guid.clone())).collect();
    let mut read = PoolsRead { leaf_states: Some(HashMap::new()), imported, ..PoolsRead::default() };
    for row in rows {
        let status = match super::pools::status(&row.name).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("tentanas: pool status for disk roles failed ({}): {e}", row.name);
                read.leaf_states = None;
                continue;
            }
        };
        for leaf in status.leaves {
            read.see(&row.name, leaf);
        }
    }
    read
}

fn leaf_rank(state: &str) -> u8 {
    match super::pools::leaf_severity(state) {
        Some("critical") => 2,
        Some(_) => 1,
        None => 0,
    }
}

/// `vdev_membership`'s answer.
#[derive(Default)]
struct PoolsRead {
    vdevs: HashMap<String, (String, String)>,
    leaf_states: Option<HashMap<String, String>>,
    imported: HashMap<String, String>,
    failed: Vec<(String, super::pools::LeafSeen)>,
}

impl PoolsRead {
    fn see(&mut self, pool: &str, leaf: super::pools::LeafSeen) {
        if super::pools::leaf_severity(leaf.state).is_some() {
            self.failed.push((pool.to_string(), leaf.clone()));
        }
        let Some(name) = leaf.kernel_name else { return };
        if let Some(states) = self.leaf_states.as_mut() {
            // A disk split between two pools is graded by the worse half.
            let state = states.entry(name.clone()).or_default();
            if state.is_empty() || leaf_rank(leaf.state) > leaf_rank(state) {
                *state = leaf.state.to_string();
            }
        }
        self.vdevs.insert(name, (leaf.role, leaf.kind));
    }
}

/// A disk some pool or array of this node still counts on, and which the scan
/// did not find.
struct LostMember {
    /// Known when the owner recorded it (an Elastic Array does); a pool knows
    /// its leaf by `device` alone.
    disk_id: Option<String>,
    device: String,
    /// 'pool_member' | 'array_member', as `NasDisk::role`.
    role: &'static str,
    owner: String,
    /// The disk's part: (vdev role, vdev kind) of a pool leaf, (array role,
    /// "") of an array member.
    part: (String, String),
    health: &'static str,
}

/// WHY this exists: a disk that dies or is pulled leaves lsblk, and with it
/// every list and count built on the scan. The pool said "degraded" while the
/// header, the Overview and the fleet card - which count disks - said "all
/// disks OK", because the one failed disk was the one nobody counted.
///
/// A pool leaf counts when its pool is not served by it (`leaf_severity`) and
/// no found disk is behind it - a found one carries the state itself
/// (`grade_disk_health`). An array member counts when the scan found neither
/// its id nor its device: an id alone drifts when a disk moves behind another
/// controller, and `NasElasticBranch::device_present` goes by the device too.
fn lost_members(
    found: &[NasDisk],
    failed: &[(String, super::pools::LeafSeen)],
    arrays: &[super::elastic::ElasticArrayRow],
    device_present: impl Fn(&str) -> bool,
) -> Vec<LostMember> {
    let pools = failed
        .iter()
        .filter(|(_, leaf)| !leaf.kernel_name.as_ref().is_some_and(|name| found.iter().any(|d| d.name == *name)))
        .filter_map(|(pool, leaf)| {
            Some(LostMember {
                disk_id: None,
                device: leaf.device.clone(),
                role: "pool_member",
                owner: pool.clone(),
                part: (leaf.role.clone(), leaf.kind.clone()),
                health: super::pools::leaf_severity(leaf.state)?,
            })
        });
    let members = arrays.iter().flat_map(|array| {
        let branches = array.branches.iter().map(|b| (&b.disk_id, &b.device, b.role.as_str()));
        let parity = array.parity.iter().map(|p| (&p.disk_id, &p.device, "parity"));
        branches.chain(parity).map(move |(id, device, role)| LostMember {
            disk_id: Some(id.clone()),
            device: device.clone(),
            role: "array_member",
            owner: array.name.clone(),
            part: (role.to_string(), String::new()),
            health: "critical",
        })
    });
    pools
        .chain(members.filter(|m| {
            !found.iter().any(|d| Some(&d.disk_id) == m.disk_id.as_ref()) && !device_present(&m.device)
        }))
        .collect()
}

/// The recorded disk behind a device path that leads nowhere any more: by the
/// WWN or the serial a by-id link carries, else by the kernel name it was last
/// seen under. Never a disk the scan found - the kernel gives a dead disk's
/// name to the next one, and that one lost nothing.
fn record_of_device<'a>(
    device: &str,
    records: &'a [store::DiskRecord],
    found: &[NasDisk],
) -> Option<&'a store::DiskRecord> {
    let link = super::pools::whole_disk_link(device.rsplit('/').next().unwrap_or(device));
    let mut gone = records.iter().filter(|r| !found.iter().any(|d| d.disk_id == r.disk_id));
    if let Some(hex) = link.strip_prefix("wwn-") {
        let id = format!("wwn-{}", hex.trim_start_matches("0x"));
        return gone.find(|r| r.disk_id == id);
    }
    if super::pools::is_by_id_link(link) {
        let serial = super::pools::link_serial(link)?;
        return gone.find(|r| r.serial == serial);
    }
    let name = super::zfs::strip_partition_suffix(link);
    gone.find(|r| !name.is_empty() && r.name == name)
}

/// The row a lost member is shown, counted and alerted about as.
fn missing_disk_of(member: LostMember, records: &[store::DiskRecord], found: &[NasDisk]) -> NasDisk {
    let record = match &member.disk_id {
        Some(id) => records.iter().find(|r| r.disk_id == *id),
        None => record_of_device(&member.device, records, found),
    }
    .cloned()
    .unwrap_or_default();
    let disk_id = match member.disk_id {
        Some(id) => id,
        // A leaf nothing on record matches is still one failed disk; its id
        // only has to be the same on every pass.
        None if record.disk_id.is_empty() => format!("lost:{}:{}", member.owner, member.device),
        None => record.disk_id,
    };
    let (part, kind) = member.part;
    let pool = member.role == "pool_member";
    let reasons = vec![coded_reason("disk_missing", &[])];
    NasDisk {
        disk_id,
        name: record.name,
        model: record.model,
        serial: record.serial,
        wwn: record.wwn,
        size_bytes: record.size_bytes,
        kind: if record.kind.is_empty() { "unknown".to_string() } else { record.kind },
        role: member.role.to_string(),
        member_of: Some(member.owner),
        array_role: if pool { String::new() } else { part.clone() },
        vdev_role: if pool { part } else { String::new() },
        vdev_kind: kind,
        health: member.health.to_string(),
        health_reason: disk_reasons_text(&reasons),
        health_reasons: reasons,
        missing: true,
        ..NasDisk::default()
    }
}

/// Disk id → (array name, part played in it) for every Elastic Array this
/// node has recorded.
///
/// Membership of an Elastic Array is NOT on the disk. mdraid writes a
/// `linux_raid_member` superblock and ZFS a `zfs_member` label, so lsblk alone
/// can name those owners; an Elastic Array is a union mount over ordinary xfs
/// or ext4 filesystems, one per branch, and nothing on the disk says which
/// array it serves. Only this node's database knows - which is why the lookup
/// happens HERE, once per inventory refresh, and never on the tab's
/// five-second poll, for the same reason `vdev_membership` is read here.
///
/// Keyed by `disk_id`, never by kernel name: `BranchRow::name` is the branch's
/// slot name (`d1`, `c1`), not a device, and a kernel name can be handed to a
/// different disk across a reboot.
fn array_membership(arrays: &[super::elastic::ElasticArrayRow]) -> HashMap<String, (String, String)> {
    let mut index = HashMap::new();
    for array in arrays {
        for branch in &array.branches {
            index.insert(
                branch.disk_id.clone(),
                (array.name.clone(), branch.role.clone()),
            );
        }
        // Parity is not a branch of the union (it holds a file, not a tree),
        // so it carries no role of its own in the row and gets one here.
        for parity in &array.parity {
            index.insert(
                parity.disk_id.clone(),
                (array.name.clone(), "parity".to_string()),
            );
        }
    }
    index
}

/// Applies the two memberships lsblk cannot see to a freshly scanned
/// inventory: the ZFS vdev a pool member sits in, and the part an Elastic
/// Array member plays in its array.
///
/// Split out of `refresh_inventory` so both can be exercised without lsblk,
/// `zpool status` or a live node.
fn apply_membership(
    disks: &mut [NasDisk],
    vdevs: &HashMap<String, (String, String)>,
    arrays: &HashMap<String, (String, String)>,
) {
    for d in disks.iter_mut() {
        apply_array_membership(d, arrays);
        if let Some((role, kind)) = vdevs.get(&d.name) {
            d.vdev_role.clone_from(role);
            d.vdev_kind.clone_from(kind);
        }
    }
}

/// Names the Elastic Array that owns one disk, when this node recorded one.
///
/// Without this the branches of an array fall through `role_of` to the
/// catch-all `used` (or `mounted`), which is why a node with one array of 23
/// disks showed "Zajęty · xfs" 23 times: true, and useless - the filesystem is
/// an implementation detail of the union, and the thing the admin acts on is
/// the array.
fn apply_array_membership(d: &mut NasDisk, arrays: &HashMap<String, (String, String)>) {
    // The system disk stays the system disk, and a signature ON the disk
    // (`zfs_member`, `linux_raid_member`) is harder evidence than a database
    // row that a dissolved array may have left behind.
    if d.role == "system" || d.member_of.is_some() {
        return;
    }
    let Some((array, role)) = arrays.get(&d.disk_id) else {
        return;
    };
    d.role = "array_member".to_string();
    d.member_of = Some(array.clone());
    d.array_role = role.clone();
    // The branch filesystem is what the array built, not a foreign occupier:
    // `fs_type` exists only so the catch-all `used` can name what it cannot
    // otherwise explain, and leaving it set would put "· xfs" back on a row
    // that now has a real owner to show.
    d.fs_type = None;
    d.fs_label = None;
}

pub fn disks_from_lsblk_json(text: &str) -> Result<Vec<NasDisk>> {
    let doc: Value = serde_json::from_str(text)?;
    let devices = doc
        .get("blockdevices")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("lsblk: no blockdevices array"))?;
    Ok(devices.iter().filter_map(disk_from_lsblk).collect())
}

async fn inventory() -> Result<Vec<NasDisk>> {
    if !cfg!(target_os = "linux") {
        return Ok(Vec::new());
    }
    let out = broker::run_unprivileged(
        "lsblk",
        &["-J", "-b", "-o", LSBLK_COLUMNS],
        Duration::from_secs(15),
    )
    .await?;
    if !out.success() {
        return Err(anyhow!("lsblk exited with {}: {}", out.code, out.stderr.trim()));
    }
    let mut disks = disks_from_lsblk_json(&out.stdout)?;
    mark_remote(&mut disks, Path::new(SYSFS_ROOT));
    Ok(disks)
}

// ----- remote LUNs (iSCSI / NVMe-oF) -------------------------------------------------

/// Where the kernel publishes its block devices and NVMe controllers.
const SYSFS_ROOT: &str = "/sys";

/// The role of a disk that is a LUN another target serves to this node.
pub const ROLE_REMOTE: &str = "remote";

/// NVMe controller transports that reach a namespace over a fabric. Anything
/// else (`pcie`, `apple-nvme`, a transport this build does not know) is a
/// local controller.
const NVME_FABRIC_TRANSPORTS: &[&str] = &["tcp", "rdma", "fc", "loop"];

/// Whether `disk` is a LUN served by a target - this node's own export over
/// loopback included - rather than a device in this machine, and over what.
///
/// MEASURED on rig11 (MAJOR 27, 2026-09-26): an iSCSI login to a LIO fileio
/// LUN appeared as `sdz`, model `LIO-ORG FILEIO`, no serial and no WWN, and
/// an `nvme connect` over TCP as `nvme4n1`, model `Linux`, WWN `uuid.…`.
/// Both were inventoried as local disks and would have been offered as pool
/// members. A pool on a node's own exported zvol reached over loopback is a
/// pool inside itself.
///
/// The transport is read from sysfs first, because the model string is the
/// target's to choose (LIO and nvmet both let an admin rename it):
///   * iSCSI: lsblk's `TRAN=iscsi`, or the device path under an iSCSI host's
///     session (`…/host7/session1/target7:0:0/7:0:0:0/block/sdz`) - the
///     layout `scsi_transport_iscsi` creates, iSER included;
///   * NVMe: the controller's `transport` (`tcp`, `rdma`, `fc`, `loop`), read
///     from the namespace's controller, from every controller of its
///     subsystem (native multipath: `device` is the `nvme-subsystem`), or from
///     `class/nvme/<ctrl>`.
///
/// The target's default model is the second signal: `LIO-ORG` as vendor, and
/// nvmet's `Linux` model with a `uuid.` WWN.
pub fn remote_transport(sys_root: &Path, disk: &NasDisk) -> Option<&'static str> {
    let name = disk.name.as_str();
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return None;
    }
    // The TRANSPORT decides whenever sysfs gives one (critic wave 12,
    // MINOR 5): the model string is only a fallback for a device whose
    // transport this node could not read. A LIO LUN handed to a VM through
    // vhost-scsi reads `LIO-ORG` inside the guest and is that guest's LOCAL
    // disk - its transport (virtio_scsi) says so, and it must stay a
    // candidate; the same for an nvmet-backed namespace behind a PCIe
    // controller.
    if name.starts_with("nvme") {
        let transports = nvme_transports(sys_root, name);
        if !transports.is_empty() {
            return transports
                .iter()
                .any(|t| NVME_FABRIC_TRANSPORTS.contains(&t.as_str()))
                .then_some("nvme-of");
        }
        let uuid_wwn = disk.wwn.as_deref().is_some_and(|w| w.starts_with("uuid."));
        if disk.model.trim() == "Linux" && uuid_wwn {
            return Some("nvme-of");
        }
        return None;
    }
    if disk.transport == "iscsi" || under_iscsi_session(sys_root, name) {
        return Some("iscsi");
    }
    if let Some(driver) = scsi_host_driver(sys_root, name) {
        return ISCSI_HOST_DRIVERS.contains(&driver.as_str()).then_some("iscsi");
    }
    let tran_known = !matches!(disk.transport.as_str(), "" | "unknown");
    if !tran_known && disk.model.trim_start().starts_with("LIO-ORG") {
        return Some("iscsi");
    }
    None
}

/// The SCSI host drivers that are iSCSI initiators (`scsi_host/hostN/proc_name`).
const ISCSI_HOST_DRIVERS: &[&str] = &[
    "iscsi_tcp", "iser", "ib_iser", "bnx2i", "cxgb3i", "cxgb4i", "qla4xxx", "be2iscsi", "qedi",
];

/// The driver of the SCSI host a block device hangs off
/// (`class/scsi_host/hostN/proc_name`), or `None` when sysfs does not say.
fn scsi_host_driver(sys_root: &Path, name: &str) -> Option<String> {
    let real = std::fs::canonicalize(sys_root.join("block").join(name)).ok()?;
    let host = real.components().find_map(|part| {
        let part = part.as_os_str().to_string_lossy().into_owned();
        part.strip_prefix("host")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .then_some(part)
    })?;
    std::fs::read_to_string(sys_root.join("class").join("scsi_host").join(host).join("proc_name"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Whether `<sys_root>/block/<name>` resolves below an iSCSI session: a
/// `hostN` component followed, further down, by a `sessionN` one.
fn under_iscsi_session(sys_root: &Path, name: &str) -> bool {
    let Ok(real) = std::fs::canonicalize(sys_root.join("block").join(name)) else {
        return false;
    };
    let numbered = |s: &str, prefix: &str| {
        s.strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut seen_host = false;
    for part in real.components() {
        let part = part.as_os_str().to_string_lossy();
        if numbered(&part, "host") {
            seen_host = true;
        } else if seen_host && numbered(&part, "session") {
            return true;
        }
    }
    false
}

/// Every controller transport this namespace can be reached through.
fn nvme_transports(sys_root: &Path, name: &str) -> Vec<String> {
    let read = |p: PathBuf| {
        std::fs::read_to_string(p)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let device = sys_root.join("block").join(name).join("device");
    if let Some(t) = read(device.join("transport")) {
        return vec![t];
    }
    let mut out: Vec<String> = std::fs::read_dir(&device)
        .map(|dir| {
            dir.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.strip_prefix("nvme")
                        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                })
                .filter_map(|e| read(e.path().join("transport")))
                .collect()
        })
        .unwrap_or_default();
    if out.is_empty() {
        if let Some(ctrl) = nvme_controller_of(name) {
            out.extend(read(sys_root.join("class").join("nvme").join(ctrl).join("transport")));
        }
    }
    out
}

/// `nvme4n1` → `nvme4`: the name without its `n<nsid>` suffix.
fn nvme_controller_of(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("nvme")?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let tail = &rest[digits..];
    let nsid = tail.strip_prefix('n')?;
    (digits > 0 && !nsid.is_empty() && nsid.bytes().all(|b| b.is_ascii_digit()))
        .then(|| &name[..4 + digits])
}

/// Gives every remote LUN of the inventory the role `remote`, so no candidate
/// list (pool, vdev, spare, Elastic, wipe) offers it.
///
/// Only the catch-all roles are replaced. `system`, `pool_member` and an
/// array's membership are evidence ON the disk, and a pool somebody already
/// built on a remote LUN has to stay visible as the member it is.
pub fn mark_remote(disks: &mut [NasDisk], sys_root: &Path) {
    for d in disks.iter_mut() {
        if !matches!(d.role.as_str(), "free" | "used" | "mounted") {
            continue;
        }
        if remote_transport(sys_root, d).is_some() {
            d.role = ROLE_REMOTE.to_string();
            d.member_of = None;
        }
    }
}

// ----- /proc/diskstats ------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct DiskStats {
    reads: u64,
    sectors_read: u64,
    ms_reading: u64,
    writes: u64,
    sectors_written: u64,
    ms_writing: u64,
    ms_io: u64,
}

pub fn parse_diskstats(text: &str) -> HashMap<String, DiskStats> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 14 {
            continue;
        }
        let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
        map.insert(
            f[2].to_string(),
            DiskStats {
                reads: n(3),
                sectors_read: n(5),
                ms_reading: n(6),
                writes: n(7),
                sectors_written: n(9),
                ms_writing: n(10),
                ms_io: n(12),
            },
        );
    }
    map
}

/// Rates between two readings `elapsed` apart. Sector size of diskstats is
/// always 512 bytes regardless of the device's block size.
pub fn io_rates(prev: &DiskStats, cur: &DiskStats, elapsed: Duration) -> NasDiskIo {
    let secs = elapsed.as_secs_f64().max(0.001);
    let d = |a: u64, b: u64| b.saturating_sub(a);
    let reads = d(prev.reads, cur.reads);
    let writes = d(prev.writes, cur.writes);
    let ops = reads + writes;
    let await_ms = if ops == 0 {
        0.0
    } else {
        (d(prev.ms_reading, cur.ms_reading) + d(prev.ms_writing, cur.ms_writing)) as f64 / ops as f64
    };
    NasDiskIo {
        read_bps: (d(prev.sectors_read, cur.sectors_read) as f64 * 512.0 / secs) as u64,
        write_bps: (d(prev.sectors_written, cur.sectors_written) as f64 * 512.0 / secs) as u64,
        read_iops: reads as f64 / secs,
        write_iops: writes as f64 / secs,
        await_ms: (await_ms * 100.0).round() / 100.0,
        util_pct: ((d(prev.ms_io, cur.ms_io) as f64 / (secs * 1000.0)) * 100.0).min(100.0),
    }
}

// ----- smartctl JSON ---------------------------------------------------------------

/// The fields of a `smartctl --json=c -x` document the app uses.
#[derive(Debug, Default, Clone)]
pub struct SmartSummary {
    pub passed: Option<bool>,
    pub temperature_c: Option<i32>,
    pub power_on_hours: Option<u64>,
    pub reallocated: Option<u64>,
    pub pending: Option<u64>,
    pub crc_errors: Option<u64>,
    pub media_errors: Option<u64>,
    pub wear_pct: Option<u8>,
    pub firmware: Option<String>,
    pub self_test_running_pct: Option<u8>,
    pub self_test_failed: bool,
}

fn attr_raw(doc: &Value, id: u64) -> Option<u64> {
    doc.get("ata_smart_attributes")?
        .get("table")?
        .as_array()?
        .iter()
        .find(|a| a.get("id").and_then(Value::as_u64) == Some(id))?
        .get("raw")?
        .get("value")?
        .as_u64()
}

fn attr_value(doc: &Value, id: u64) -> Option<u64> {
    doc.get("ata_smart_attributes")?
        .get("table")?
        .as_array()?
        .iter()
        .find(|a| a.get("id").and_then(Value::as_u64) == Some(id))?
        .get("value")?
        .as_u64()
}

/// Unrecovered errors of a SCSI disk, summed over the command classes it
/// reported. They are disjoint event counts - a read that failed is not a write
/// that failed - so the total is the disk's media-error count; `max` would hide
/// every class but the worst, and a bare "any of them is non-zero" would throw
/// away the number the disk list and the minute samples show.
///
/// smartctl emits only the classes the disk answered for: `verify` is absent on
/// all ten SAS disks this was measured against, so no key may be assumed. A
/// document that carries none of them returns None rather than 0 - "the disk
/// did not report it" is not "the disk reported none".
fn scsi_uncorrected_errors(doc: &Value) -> Option<u64> {
    let log = doc.get("scsi_error_counter_log")?;
    let mut total: Option<u64> = None;
    for class in ["read", "write", "verify"] {
        if let Some(n) = log
            .get(class)
            .and_then(|c| c.get("total_uncorrected_errors"))
            .and_then(Value::as_u64)
        {
            total = Some(total.unwrap_or(0).saturating_add(n));
        }
    }
    total
}

pub fn summarize_smart(doc: &Value) -> SmartSummary {
    let nvme = doc.get("nvme_smart_health_information_log");
    let mut s = SmartSummary {
        passed: doc.pointer("/smart_status/passed").and_then(Value::as_bool),
        temperature_c: doc
            .pointer("/temperature/current")
            .and_then(Value::as_i64)
            .map(|t| t as i32),
        power_on_hours: doc.pointer("/power_on_time/hours").and_then(Value::as_u64),
        // A SAS/SCSI disk reports no `firmware_version` at all; the revision it
        // does report is `scsi_revision` (measured on /dev/sdb: the first key
        // absent, the second "0101").
        firmware: doc
            .get("firmware_version")
            .or_else(|| doc.get("scsi_revision"))
            .and_then(Value::as_str)
            .map(str::to_string),
        ..Default::default()
    };
    if let Some(n) = nvme {
        s.media_errors = n.get("media_errors").and_then(Value::as_u64);
        s.wear_pct = n
            .get("percentage_used")
            .and_then(Value::as_u64)
            .map(|p| p.min(100) as u8);
        if s.power_on_hours.is_none() {
            s.power_on_hours = n.get("power_on_hours").and_then(Value::as_u64);
        }
        if n.get("critical_warning").and_then(Value::as_u64).unwrap_or(0) != 0 {
            s.passed = Some(false);
        }
    } else {
        s.reallocated = attr_raw(doc, 5);
        s.pending = attr_raw(doc, 197);
        s.crc_errors = attr_raw(doc, 199);
        // 187 Reported_Uncorrect / 198 Offline_Uncorrectable: media errors of
        // an ATA disk; whichever the vendor exposes.
        s.media_errors = attr_raw(doc, 187).or_else(|| attr_raw(doc, 198));
        // SSD wear: the normalized value counts DOWN from 100 (177
        // Wear_Leveling_Count, 231 SSD_Life_Left, 233 Media_Wearout_Indicator).
        s.wear_pct = [177, 231, 233]
            .into_iter()
            .find_map(|id| attr_value(doc, id))
            .map(|v| (100 - v.min(100)) as u8);
        // Attribute 190/194 when the top-level temperature block is absent.
        if s.temperature_c.is_none() {
            s.temperature_c = attr_raw(doc, 194)
                .or_else(|| attr_raw(doc, 190))
                .map(|t| (t & 0xff) as i32);
        }
        // SAS/SCSI disks carry no attribute table at all, so every `attr_raw`
        // above is None for them. The grown defect list is the SCSI analogue of
        // reallocated sectors: blocks the drive reassigned after it left the
        // factory. The error counter log is the analogue of the ATA
        // uncorrectable counts. `pending` and `crc_errors` stay unmapped - SCSI
        // exposes no honest equivalent of a pending-reallocation count or of the
        // SATA interface CRC counter.
        if s.reallocated.is_none() {
            s.reallocated = doc.get("scsi_grown_defect_list").and_then(Value::as_u64);
        }
        if s.media_errors.is_none() {
            s.media_errors = scsi_uncorrected_errors(doc);
        }
    }
    let st = doc.pointer("/ata_smart_data/self_test/status");
    if let Some(st) = st {
        if let Some(rem) = st.get("remaining_percent").and_then(Value::as_u64) {
            s.self_test_running_pct = Some((100 - rem.min(100)) as u8);
        }
        if st.get("passed").and_then(Value::as_bool) == Some(false)
            && st.get("remaining_percent").is_none()
        {
            s.self_test_failed = true;
        }
    }
    // NVMe has no status block at all: it reports a running test in the header
    // of the self-test log itself. `current_self_test_operation.value` is the
    // operation code and 0 means none is running, and the percentage is emitted
    // ONLY while one is - in `nvmeprint.cpp` the assignment
    // `jref["current_self_test_completion_percent"]` sits inside
    // `if (self_test_log.current_operation & 0xf)`, under
    // `jref = jglb["nvme_self_test_log"]`. Verified against smartctl 7.5
    // (r5714), whose string table carries both keys.
    //
    // Unlike ATA's `remaining_percent` this is the percentage ALREADY DONE, so
    // it is taken as it stands rather than subtracted from 100.
    if s.self_test_running_pct.is_none()
        && doc
            .pointer("/nvme_self_test_log/current_self_test_operation/value")
            .and_then(Value::as_u64)
            .is_some_and(|op| op != 0)
    {
        let done = doc
            .pointer("/nvme_self_test_log/current_self_test_completion_percent")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        s.self_test_running_pct = Some(done.min(100) as u8);
    }
    // A SAS/SCSI disk has no ATA status pointer, so the block above never fires
    // for it: without this, the detail view could show a red "failed" self-test
    // row while `score_health` called the disk "ok" and no alert was raised.
    // NVMe has neither an ATA status pointer nor `scsi_self_test_0`, so until
    // now its self-test verdict reached NOTHING: a genuinely failed NVMe test
    // (result 5, 6 or 7) left `self_test_failed` false and `score_health`
    // never saw it. Reading the normalised entries covers both transports with
    // one rule - and it is only safe because the mapping above now separates
    // an abort from a failure. Without that, a test the controller merely
    // interrupted would mark the disk critical.
    //
    // The newest entry that carries a VERDICT is the last one the disk gave,
    // and only "passed" and "failed" are verdicts. Skipping just "running" was
    // not enough: a reserved NVMe code (Ah–Eh), an SPC code 3
    // ("unknown error, incomplete"), an SPC reserved code (8–14) and an entry
    // with no parseable result all normalise to "unknown", and any of them
    // sitting on top was taken as THE verdict - showing a red "failed" row in
    // the detail view while `score_health` still called the disk "ok". Listing
    // the verdicts rather than the non-verdicts also keeps a status added
    // later from silently counting as one.
    //
    // An ABORT is not one of them, and used to be. An abort says the run was
    // stopped - the user's own command, a controller reset, a Format NVM, a
    // sanitize - and says NOTHING about the medium, so reading it as "the last
    // verdict" let a controller reset or a sanitize silently CLEAR a recorded
    // failure underneath it: the disk had failed a test, one reset later the
    // detail view was green and no alert was ever raised again. It is now
    // skipped exactly like "running" and "unknown", and the newest real verdict
    // stands. The counter-argument - that a very old failure followed by
    // aborts may be stale - does not hold: an abort is no evidence that the
    // medium improved, and the way to clear a stale failure is a test that
    // PASSES, which still clears it on the next poll. The two mistakes are not
    // symmetric either: a cleared real failure loses the alert on a dying
    // disk, while a retained stale failure costs one more self-test.
    if st.is_none()
        && (doc.get("scsi_self_test_0").is_some() || doc.get("nvme_self_test_log").is_some())
    {
        s.self_test_failed = smart_self_tests(doc)
            .iter()
            .find(|t| matches!(t.status.as_str(), "passed" | "failed"))
            .is_some_and(|t| t.status == "failed");
    }
    s
}

pub fn smart_attributes(doc: &Value) -> Vec<NasSmartAttribute> {
    let Some(table) = doc.pointer("/ata_smart_attributes/table").and_then(Value::as_array) else {
        return nvme_pseudo_attributes(doc);
    };
    table
        .iter()
        .filter_map(|a| {
            let value = a.get("value").and_then(Value::as_i64)?;
            let threshold = a.get("thresh").and_then(Value::as_i64).unwrap_or(0);
            let failing_now = a
                .pointer("/when_failed")
                .and_then(Value::as_str)
                .is_some_and(|w| !w.is_empty());
            let status = if failing_now || (threshold > 0 && value <= threshold) {
                "failing"
            } else if threshold > 0 && value <= threshold + 10 {
                "warning"
            } else {
                "ok"
            };
            Some(NasSmartAttribute {
                id: a.get("id").and_then(Value::as_u64).unwrap_or(0) as u32,
                name: a.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                value,
                worst: a.get("worst").and_then(Value::as_i64).unwrap_or(value),
                threshold,
                raw: a.pointer("/raw/value").and_then(Value::as_i64).unwrap_or(0),
                raw_text: a
                    .pointer("/raw/string")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                status: status.to_string(),
                raw_week_ago: None,
            })
        })
        .collect()
}

/// NVMe has no attribute table; the health log fields are shown in the same
/// table so the detail view has one shape for both.
fn nvme_pseudo_attributes(doc: &Value) -> Vec<NasSmartAttribute> {
    let Some(log) = doc.get("nvme_smart_health_information_log") else {
        return Vec::new();
    };
    const FIELDS: &[(&str, &str)] = &[
        ("critical_warning", "Critical Warning"),
        ("temperature", "Temperature"),
        ("available_spare", "Available Spare"),
        ("available_spare_threshold", "Available Spare Threshold"),
        ("percentage_used", "Percentage Used"),
        ("data_units_read", "Data Units Read"),
        ("data_units_written", "Data Units Written"),
        ("power_cycles", "Power Cycles"),
        ("power_on_hours", "Power On Hours"),
        ("unsafe_shutdowns", "Unsafe Shutdowns"),
        ("media_errors", "Media and Data Integrity Errors"),
        ("num_err_log_entries", "Error Information Log Entries"),
    ];
    let spare_threshold = log
        .get("available_spare_threshold")
        .and_then(Value::as_i64)
        .unwrap_or(10);
    FIELDS
        .iter()
        .enumerate()
        .filter_map(|(i, (key, name))| {
            let raw = log.get(*key).and_then(Value::as_i64)?;
            let status = match *key {
                "critical_warning" | "media_errors" if raw > 0 => "failing",
                "available_spare" if raw <= spare_threshold => "failing",
                "percentage_used" if raw >= 90 => "warning",
                "unsafe_shutdowns" | "num_err_log_entries" if raw > 0 => "warning",
                _ => "ok",
            };
            Some(NasSmartAttribute {
                id: i as u32,
                name: name.to_string(),
                value: raw,
                worst: raw,
                threshold: 0,
                raw,
                raw_text: raw.to_string(),
                status: status.to_string(),
                raw_week_ago: None,
            })
        })
        .collect()
}

pub fn smart_self_tests(doc: &Value) -> Vec<NasSmartSelfTest> {
    let mut out = Vec::new();
    if let Some(rows) = doc
        .pointer("/ata_smart_self_test_log/standard/table")
        .and_then(Value::as_array)
    {
        for r in rows {
            let status_str = r.pointer("/status/string").and_then(Value::as_str).unwrap_or("");
            let passed = r.pointer("/status/passed").and_then(Value::as_bool);
            out.push(NasSmartSelfTest {
                kind: r.pointer("/type/string").and_then(Value::as_str).unwrap_or("").to_string(),
                status: match passed {
                    Some(true) => "passed",
                    Some(false) => "failed",
                    None if status_str.to_ascii_lowercase().contains("progress") => "running",
                    None => "unknown",
                }
                .to_string(),
                lifetime_hours: r.get("lifetime_hours").and_then(Value::as_u64).unwrap_or(0),
                started_at: None,
                detail: status_str.to_string(),
            });
        }
    }
    if let Some(rows) = doc.pointer("/nvme_self_test_log/table").and_then(Value::as_array) {
        for r in rows {
            // smartctl writes `jref["table"][i]` at the RAW log index
            // (`nvmeprint.cpp`), so the array it emits is SPARSE and its JSON
            // writer prints every slot it never set as a literal `null`. A
            // null is not a test: it used to fall through the match below into
            // "unknown" and become a phantom row with an empty kind and zero
            // hours - which, sitting on top of the list, was then read as the
            // disk's last verdict.
            let Some(r) = r.as_object() else {
                continue;
            };
            let result = r
                .get("self_test_result")
                .and_then(|v| v.get("value"))
                .and_then(Value::as_u64);
            // 15 means the log slot holds NO result (NVMe Device Self-test Log,
            // Self-test Result field). The real producer drops those entries
            // before it writes JSON (`if (!op || res == 0xf) continue;`), so
            // this arm is the spec, not the observed shape - kept because it
            // costs nothing and reporting the absence of a test as a failure
            // is exactly the defect above.
            if result == Some(15) {
                continue;
            }
            out.push(NasSmartSelfTest {
                kind: r
                    .get("self_test_code")
                    .and_then(|v| v.get("string"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                // An abort is not a failure, exactly as for ATA and SPC. Per
                // the same field: 1 aborted by a self-test command, 2 by a
                // controller reset, 3 by a namespace removal, 4 by a Format
                // NVM, 8 for an unknown reason, 9 by a sanitize - none of
                // those says anything bad about the medium. Only 5 (fatal or
                // unknown error), 6 (a failed segment, unidentified) and 7 (a
                // failed segment, identified) are real failures.
                status: match result {
                    Some(0) => "passed",
                    Some(1..=4 | 8 | 9) => "aborted",
                    Some(5..=7) => "failed",
                    _ => "unknown",
                }
                .to_string(),
                lifetime_hours: r.get("power_on_hours").and_then(Value::as_u64).unwrap_or(0),
                started_at: None,
                detail: r
                    .get("self_test_result")
                    .and_then(|v| v.get("string"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    // SCSI has no self-test table: smartctl prints the log as numbered
    // top-level keys, newest first, and stops emitting them where the log ends.
    for i in 0..20 {
        let Some(r) = doc.get(format!("scsi_self_test_{i}")) else {
            break;
        };
        out.push(NasSmartSelfTest {
            kind: r.pointer("/code/string").and_then(Value::as_str).unwrap_or("").to_string(),
            // The SPC self-test result code (smartctl's own table in
            // `scsiprint.cpp`): 0 completed, 1 aborted by the user's command,
            // 2 aborted by a device reset, 3 "unknown error, incomplete",
            // 4–7 segment failures, 8–14 reserved, 15 still running.
            //
            // Only 4–7 are a disk fault. Code 3 means the test did not finish
            // and 8–14 mean nothing at all, so both stay "unknown": the
            // self-test job fails a run on "failed", and the health score now
            // marks a disk critical on it, so lumping them in would report a
            // healthy disk as broken.
            status: match r.pointer("/result/value").and_then(Value::as_u64) {
                Some(0) => "passed",
                Some(1 | 2) => "aborted",
                Some(4..=7) => "failed",
                Some(15) => "running",
                // 3, 8–14, and a document with no result code at all.
                _ => "unknown",
            }
            .to_string(),
            lifetime_hours: r.pointer("/power_on_time/hours").and_then(Value::as_u64).unwrap_or(0),
            started_at: None,
            detail: r.pointer("/result/string").and_then(Value::as_str).unwrap_or("").to_string(),
        });
    }
    out
}

// ----- health ----------------------------------------------------------------------

/// SMART's verdict on one disk (§5.4), graded against the SPEC legend of the
/// Disks tab (n03 "Jak czytać zdrowie"): `ok` = no symptom in any source,
/// `warning` ("Uwaga") = a symptom that needs watching or a decision - new
/// reallocations and temperature are the legend's own examples - and
/// `critical` ("Awaria") = "dysk FAULTED/UNAVAIL - wymagana wymiana", a disk
/// that is out of service or must be replaced.
///
/// A COUNTER IS A SYMPTOM, NOT A FAILURE. Before this, a disk with three new
/// reallocations in a week - the SPEC's `sdd`, "+3 realokacje w 7 dni", drawn
/// as "Uwaga" on n03, n04 and in the alert list - was shown as "Awaria", the
/// same red as a disk that is gone. The urgency of a MOVING count is not lost
/// with the colour: it is `replacement_advice`'s `urgent` severity, which
/// does not wait for the two-day threshold, and the reason still says
/// "growing".
///
/// Rules against the legend (owner decision 2026-09-21):
/// - reallocated count growing against the week-old sample: was `critical`,
///   now `warning` - the legend's example of "Uwaga";
/// - temperature over the critical limit: was `critical`, now `warning` -
///   temperature is the legend's other example; the reason names the limit;
/// - pending sectors: was `critical`, now `warning` - the SPEC's `sdd` passed
///   its long test "z uwagą: 2 pending sectors" and is "Uwaga";
/// - media errors (NVMe / SCSI uncorrected): was `critical`, now `warning` -
///   the NVMe and SCSI counterpart of pending sectors;
/// - wear >= 95 %: was `critical`, now `warning` - a worn-out SSD still
///   serves; replacing it is a decision to plan, not an outage;
/// - overall SMART FAILED and a failed self-test stay `critical`: they are the
///   drive's OWN verdict that it is failing, which is the "wymagana wymiana"
///   of the legend's "Awaria" - and the pool wizard refuses a `critical` disk
///   (`pool-wizard.js`), which is the only thing keeping such a free disk out
///   of a new pool;
/// - static reallocated count, UDMA CRC errors, wear >= 85 %, temperature over
///   the warning limit: `warning` before and after - they already matched.
///
/// FAULTED/UNAVAIL itself is not SMART's to know; `grade_disk_health` adds it
/// from the pool's leaf state.
pub fn score_health(
    s: &SmartSummary,
    kind: &str,
    reallocated_week_ago: Option<i64>,
) -> (&'static str, Vec<NasHealthReason>) {
    let mut critical = Vec::new();
    let mut warning = Vec::new();
    if s.passed == Some(false) {
        critical.push(coded_reason("smart_failed", &[]));
    }
    if s.self_test_failed {
        critical.push(coded_reason("self_test_failed", &[]));
    }
    if let Some(p) = s.pending.filter(|v| *v > 0) {
        warning.push(coded_reason("pending_sectors", &[("count", p.to_string())]));
    }
    if let Some(m) = s.media_errors.filter(|v| *v > 0) {
        warning.push(coded_reason("media_errors", &[("count", m.to_string())]));
    }
    if let Some(r) = s.reallocated.filter(|v| *v > 0) {
        match reallocated_week_ago {
            Some(old) if (r as i64) > old => warning.push(coded_reason(
                "reallocated_growing",
                &[("from", old.to_string()), ("to", r.to_string())],
            )),
            _ => warning.push(coded_reason("reallocated", &[("count", r.to_string())])),
        }
    }
    let temp_warn = if kind == "hdd" { 50 } else { 65 };
    let temp_limit = if kind == "hdd" { 60 } else { 75 };
    if let Some(t) = s.temperature_c {
        if t >= temp_limit {
            warning.push(coded_reason(
                "temperature_over_limit",
                &[("celsius", t.to_string()), ("limit", temp_limit.to_string())],
            ));
        } else if t >= temp_warn {
            // The threshold travels with the reading: the alert reads
            // "temperature 54°C is over the 50°C threshold" (mockups n01/n02),
            // and which threshold applies depends on the drive's kind.
            warning.push(coded_reason(
                "temperature_high",
                &[("celsius", t.to_string()), ("limit", temp_warn.to_string())],
            ));
        }
    }
    if let Some(c) = s.crc_errors.filter(|v| *v > 0) {
        warning.push(coded_reason("crc_errors", &[("count", c.to_string())]));
    }
    if let Some(w) = s.wear_pct {
        if w >= 85 {
            warning.push(coded_reason("wear", &[("pct", w.to_string())]));
        }
    }
    if !critical.is_empty() {
        // The symptoms travel with the verdict: a failing drive that is also
        // hot or reallocating says so in the same list.
        critical.extend(warning);
        ("critical", critical)
    } else if !warning.is_empty() {
        ("warning", warning)
    } else if s.passed.is_some() {
        ("ok", Vec::new())
    } else {
        ("unknown", vec![coded_reason("no_smart_data", &[])])
    }
}

/// One reason as the wire carries it (`NasHealthReason`): a code, and its
/// parameters in their decimal or wire spelling. Shared with the pool grade
/// (`pools::score_health`).
pub fn coded_reason(code: &str, params: &[(&str, String)]) -> NasHealthReason {
    NasHealthReason {
        code: code.to_string(),
        params: params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
    }
}

/// One parameter of a reason, for the English sentence. A missing one reads
/// "?" rather than panicking: the sentence is a tooltip and an alert text,
/// and a gap in it must not take the inventory pass down.
pub fn reason_param<'a>(reason: &'a NasHealthReason, key: &str) -> &'a str {
    reason.params.get(key).map_or("?", String::as_str)
}

/// The node's English sentence for one disk reason - what
/// `NasDisk::health_reason` and the disk's health alert carry.
///
/// Word for word what `score_health` and `grade_disk_health` wrote before
/// the codes existed. WHY it must not drift: the alert rows in `nas_alerts`
/// still store this text (their own codes need a schema change), and an
/// alert that is refreshed in place - same severity - would otherwise have
/// its detail reworded by nothing but an upgrade. The screens do not read it
/// any more; they word the codes themselves.
pub fn disk_reason_sentence(reason: &NasHealthReason) -> String {
    let p = |key| reason_param(reason, key);
    match reason.code.as_str() {
        "smart_failed" => "SMART overall status FAILED".to_string(),
        "self_test_failed" => "last self-test failed".to_string(),
        "pending_sectors" => format!("{} pending sectors", p("count")),
        "media_errors" => format!("{} media errors", p("count")),
        "reallocated_growing" => format!(
            "reallocated sectors growing ({} → {} in 7 days)",
            p("from"),
            p("to")
        ),
        "reallocated" => format!("{} reallocated sectors", p("count")),
        "temperature_over_limit" => format!("{}°C (over the {}°C limit)", p("celsius"), p("limit")),
        "temperature_high" => format!("{}°C", p("celsius")),
        "crc_errors" => format!("{} UDMA CRC errors (cable/backplane)", p("count")),
        "wear" => format!("{}% worn", p("pct")),
        "no_smart_data" => "no SMART data".to_string(),
        "zfs_faulted" => "ZFS reports this disk FAULTED".to_string(),
        "zfs_unavail" => "ZFS reports this disk UNAVAIL".to_string(),
        "zfs_removed" => "ZFS reports this disk REMOVED".to_string(),
        "zfs_degraded" => "ZFS reports this disk DEGRADED".to_string(),
        "zfs_offline" => "ZFS reports this disk OFFLINE".to_string(),
        "zfs_errors" => "ZFS counted read, write or checksum errors on this disk".to_string(),
        "disk_missing" => "the disk is no longer in this node".to_string(),
        "reallocated_grew" => format!(
            "reallocated sectors grew from {} to {} in the last 7 days",
            p("from"),
            p("to")
        ),
        "unhealthy_for_days" => format!("{} for {} days", p("health"), p("days")),
        other => other.to_string(),
    }
}

/// The whole English sentence of a list of disk reasons, "; "-joined as
/// `health_reason` always was.
pub fn disk_reasons_text(reasons: &[NasHealthReason]) -> String {
    reasons.iter().map(disk_reason_sentence).collect::<Vec<_>>().join("; ")
}

/// The health a disk shows, in both forms: the codes the screens word and
/// the English sentence the alert and the tooltip keep.
#[derive(Debug, Clone, PartialEq)]
pub struct DiskGrade {
    pub health: String,
    pub reason: String,
    pub reasons: Vec<NasHealthReason>,
}

/// The health the Disks tab shows: SMART's verdict, raised to `critical` when
/// the disk's pool has taken it out of service.
///
/// `leaf_state` is the grading state of the disk's leaf in `zpool status`
/// (`pools::leaf_grading_state`), `None` for a disk that is no ZFS leaf.
/// FAULTED, UNAVAIL and REMOVED are the legend's "Awaria": the pool no longer
/// reads the disk, so whatever SMART says about the medium, the redundancy it
/// provided is already spent. A leaf the pool only half trusts (DEGRADED,
/// switched OFFLINE, errors counted) is a warning. Which is which is
/// `pools::leaf_severity`, the rule the pool card counts by. ONLINE and
/// `unknown` - a state word the parser does not recognise, so no evidence of
/// a failure at all - leave SMART's verdict as it is.
///
/// The SMART reason is kept behind the pool's, so a faulted disk that SMART
/// also complains about says both. No pool name goes into the reason: the
/// health text is shown to every tenant of the node (`hide_other_org_array`
/// keeps it), and the membership is already a column of its own.
///
/// SMART's sentence and its codes come in apart (`smart_reason`,
/// `smart_reasons`) because they can disagree for one reason only: a row
/// stored before migration 21 kept the sentence without its codes, and a
/// restart seeds the codes empty rather than claim something the node did
/// not measure (`live_from_persisted`).
pub fn grade_disk_health(
    smart_health: &str,
    smart_reason: &str,
    smart_reasons: &[NasHealthReason],
    leaf_state: Option<&str>,
) -> DiskGrade {
    let pool_verdict = leaf_state
        .and_then(|state| Some((super::pools::leaf_severity(state)?, coded_reason(&format!("zfs_{state}"), &[]))));
    match pool_verdict {
        Some((severity, verdict)) => {
            let sentence = disk_reason_sentence(&verdict);
            let reason = if smart_reason.is_empty() {
                sentence
            } else {
                format!("{sentence}; {smart_reason}")
            };
            let mut reasons = vec![verdict];
            reasons.extend_from_slice(smart_reasons);
            let health = if smart_health == "critical" { smart_health } else { severity };
            DiskGrade { health: health.to_string(), reason, reasons }
        }
        None => DiskGrade {
            health: smart_health.to_string(),
            reason: smart_reason.to_string(),
            reasons: smart_reasons.to_vec(),
        },
    }
}

/// Puts a grade on the disk the screens read, and returns the health and the
/// sentence its alert is written with.
fn show_grade(disk: &mut NasDisk, grade: DiskGrade) -> (String, String) {
    disk.health = grade.health.clone();
    disk.health_reason = grade.reason.clone();
    disk.health_reasons = grade.reasons;
    (grade.health, grade.reason)
}

// ----- proactive replacement (§5.10, research R5) -----------------------------------

/// How long a disk has to stay unhealthy before the app says "replace it".
/// Two days, not two hours: a single hot afternoon or one cable reseat should
/// not produce a purchase recommendation, and a disk that has been in
/// `warning` across two nights is not having a bad moment.
pub const ADVICE_AFTER_DAYS: i64 = 2;

/// "Wymień, dopóki dysk jeszcze żyje": the recommendation for one disk, or
/// `None` when there is nothing to recommend.
///
/// Two independent triggers, both from history this node already keeps:
/// - the disk has been unhealthy for `ADVICE_AFTER_DAYS` - `warning_since` is
///   when the open health alert was raised, which is exactly when the health
///   last changed for the worse;
/// - the reallocated count GREW against the week-old sample. That one does not
///   wait: a moving reallocation count is the sign that the disk is failing
///   now. `score_health` grades it `warning` (the SPEC legend's "Uwaga"), so
///   the urgency lives HERE, in the `urgent` severity.
///
/// Pure over its inputs so both triggers are testable on a real history shape
/// without a disk being present.
pub fn replacement_advice(
    disk: &NasDisk,
    warning_since: Option<&str>,
    reallocated_week_ago: Option<i64>,
    spare_available: bool,
) -> Option<NasReplacementAdvice> {
    // A disk nobody's data depends on is not a replacement decision: an
    // unhealthy free disk is simply not put into a pool.
    // The advice is to replace a disk "while it still works": one that is gone
    // has its alert, and nothing left to copy from.
    if disk.missing || (disk.health != "warning" && disk.health != "critical") {
        return None;
    }
    let days = warning_since
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| {
            chrono::Utc::now()
                .signed_duration_since(t.with_timezone(&chrono::Utc))
                .num_days()
        })
        .unwrap_or(0)
        .max(0);
    let growing = match (disk.reallocated_sectors, reallocated_week_ago) {
        (Some(now), Some(old)) => now as i64 > old,
        _ => false,
    };
    let long_enough = days >= ADVICE_AFTER_DAYS;
    if !growing && !long_enough {
        return None;
    }
    // `growing` is the urgent one whatever the health says: the counter is
    // moving, so the disk is not going to get better on its own.
    let severity = if growing || disk.health == "critical" {
        "urgent"
    } else {
        "advice"
    };
    // The English sentence (tooltip, deprecated for display) and the codes
    // the screens word are built side by side. They differ on purpose in two
    // places, both in favour of the reader: the codes say "for N days" from
    // the first whole day (the sentence only from `ADVICE_AFTER_DAYS`, which
    // an urgent growth does not wait for), and they leave out the disk's own
    // "reallocated sectors growing" when the growth part already says it.
    let mut reason = Vec::new();
    let mut reasons = Vec::new();
    if growing {
        let (now, old) = (
            disk.reallocated_sectors.unwrap_or(0),
            reallocated_week_ago.unwrap_or(0),
        );
        let grew = coded_reason("reallocated_grew", &[("from", old.to_string()), ("to", now.to_string())]);
        reason.push(disk_reason_sentence(&grew));
        reasons.push(grew);
    }
    if days >= 1 {
        let unhealthy = coded_reason(
            "unhealthy_for_days",
            &[("health", disk.health.clone()), ("days", days.to_string())],
        );
        if long_enough {
            reason.push(disk_reason_sentence(&unhealthy));
        }
        reasons.push(unhealthy);
    }
    if !disk.health_reason.is_empty() {
        reason.push(disk.health_reason.clone());
    }
    reasons.extend(
        disk.health_reasons
            .iter()
            .filter(|r| !(growing && r.code == "reallocated_growing"))
            .cloned(),
    );
    Some(NasReplacementAdvice {
        disk_id: disk.disk_id.clone(),
        name: disk.name.clone(),
        severity: severity.to_string(),
        reason: reason.join("; "),
        reasons,
        warning_days: days.min(i64::from(u32::MAX)) as u32,
        reallocated: disk.reallocated_sectors,
        reallocated_week_ago,
        member_of: disk.member_of.clone().unwrap_or_default(),
        spare_available,
    })
}

/// When the disk's health last turned bad: the `raised_at` of its OPEN health
/// alert. `sync_health_alert` closes and re-raises the row whenever the
/// severity changes, so that timestamp is the age of the CURRENT verdict and
/// not of the first one ever.
fn warning_since(db: &DbPool, disk_id: &str) -> Option<String> {
    store::alerts_for_subject(db, "disk", disk_id)
        .ok()?
        .into_iter()
        .find(|a| a.resolved_at.is_none())
        .map(|a| a.raised_at)
}

/// The recommendation for one disk, read against this node's stored history.
pub fn advice_for(db: &DbPool, disk: &NasDisk, spares: &[NasDisk]) -> Option<NasReplacementAdvice> {
    let week_ago = store::attribute_week_ago(db, &disk.disk_id, "reallocated").unwrap_or(None);
    // A spare in the SAME pool is what makes the replacement a hot swap; a
    // free disk elsewhere still has to be put in by hand.
    let spare_available = spares
        .iter()
        .any(|s| s.member_of == disk.member_of && s.health == "ok");
    replacement_advice(disk, warning_since(db, &disk.disk_id).as_deref(), week_ago, spare_available)
}

/// Every disk of this node that should be replaced while it still works, worst
/// first. Empty on a healthy node, which is what the UI shows nothing for.
pub fn advice(db: &DbPool, disks: &[NasDisk]) -> Vec<NasReplacementAdvice> {
    // `vdev_role`, NOT `role`: a hot spare is attached to the pool, so `role_of`
    // calls it `pool_member` and has no "spare" verdict to give - the spares
    // section of `zpool status` is what names it (pools.rs:107), and that lands
    // in `vdev_role`. Filtering on `role` matched nothing on every real node,
    // so "brak spare w puli" was advice this code could never not give.
    let spares: Vec<NasDisk> = disks.iter().filter(|d| d.vdev_role == "spare").cloned().collect();
    let mut out: Vec<NasReplacementAdvice> = disks
        .iter()
        .filter_map(|d| advice_for(db, d, &spares))
        .collect();
    out.sort_by(|a, b| {
        (a.severity != "urgent")
            .cmp(&(b.severity != "urgent"))
            .then(b.warning_days.cmp(&a.warning_days))
            .then(a.name.cmp(&b.name))
    });
    out
}

// ----- live state --------------------------------------------------------------------

struct Live {
    disk: NasDisk,
    history: VecDeque<u64>,
    /// Latest SMART counters, kept for the minute sample.
    smart: SmartSummary,
    /// SMART's own verdict (`score_health`), kept apart from `disk.health`:
    /// the shown health is this raised by the pool's leaf state
    /// (`grade_disk_health`), and the two are refreshed on different clocks -
    /// SMART every 30 minutes, the leaf state with every inventory pass.
    /// Recombining from the shown value would make a FAULTED verdict stick
    /// after the pool took the disk back.
    smart_health: String,
    smart_reason: String,
    /// SMART's verdict as codes, beside `smart_reason` (see
    /// `grade_disk_health` for when the two can disagree).
    smart_reasons: Vec<NasHealthReason>,
    /// The disk's leaf state in `zpool status`, `None` for no ZFS leaf.
    leaf_state: Option<String>,
    /// Whether this process has written the disk's health alert against its
    /// current grade. False on first sight and after a failed alert write.
    ///
    /// WHY a flag of its own and not an unset `leaf_state`: an alert left
    /// open by the previous process lifetime (a disk that was FAULTED, and has
    /// since left every pool) is graded `None` both before and after the
    /// first pass, so a leaf-state comparison never sees a change and the
    /// alert would stay open until a SMART pass - never, on a node without a
    /// privilege channel.
    alert_settled: bool,
    /// Whether the last inventory pass held this disk's alert back because
    /// the pool its label names is not imported yet (`awaiting_pool_import`).
    /// The SMART pass holds it back too: its grade has no leaf state to add.
    awaiting_import: bool,
}

struct State {
    disks: BTreeMap<String, Live>,
    /// The disks pools and arrays of this node count on that are not in the
    /// machine, by disk id. Beside `disks` and not in it: everything that
    /// reads or commands a disk goes through `disks`, and there is nothing
    /// here to read or command.
    missing: BTreeMap<String, NasDisk>,
    /// The `missing` ones whose alert this process has written.
    missing_alerted: BTreeSet<String>,
    /// What `storage_marks` read before the last inventory pass.
    marks: Option<BTreeSet<String>>,
    /// Total IOPS of the node per tick, newest last - the last hour of it.
    iops_hour: VecDeque<f64>,
    prev_stats: HashMap<String, DiskStats>,
    prev_stats_at: Option<Instant>,
    last_inventory: Option<Instant>,
    last_sample: Option<Instant>,
    last_smart: Option<Instant>,
    last_prune: Option<Instant>,
    last_summary: Option<Instant>,
    /// When this process's disk state began: the boot window
    /// (`BOOT_IMPORT_GRACE`) is counted from here (`boot_elapsed`).
    started: Instant,
    /// Added to the time since `started`: zero in production, set by tests
    /// to put the process past the boot window whatever the host's uptime
    /// (an `Instant` cannot be moved before the host booted).
    boot_clock_shift: Duration,
    /// Pools whose disks this process held back inside the boot window
    /// because the pool was not imported yet (`awaiting_pool_import`). Past
    /// the window, one still not imported raises `pool_not_imported` instead
    /// of its disks settling in silence (`pool_import_alerts`).
    boot_held_pools: BTreeSet<String>,
    /// The pools the last complete inventory read saw imported, `None` until
    /// one did: what the disable preview names (critic wave 9b, MINOR 3) -
    /// not the remembered `nas_known_pools`, which also holds a pool that
    /// was exported outside TentaNas.
    imported_pools: Option<BTreeSet<String>>,
    telemetry: NasTelemetryState,
    inventory_error: Option<String>,
}

fn state() -> &'static RwLock<State> {
    static STATE: OnceLock<RwLock<State>> = OnceLock::new();
    STATE.get_or_init(|| RwLock::new(State::new()))
}

/// Serialises everything that writes a disk's health alert: a whole
/// inventory pass, and the alert write of each SMART read.
///
/// WHY: `refresh_inventory` is called by the sampler AND by dispatch (the
/// wipe plan, array create/add, the journal scan, the wipe job). Two passes
/// running at once grade under the state lock in one order and write their
/// alerts, after releasing it, in the other - the older pass's FAULTED raise
/// lands after the newer pass's resolve, and nothing re-writes it while the
/// leaf state stays put. A tokio mutex, because a pass holds it across the
/// `lsblk` and `zpool status` awaits: the read must not start before the
/// previous pass's writes are done either, or a pass could grade from a read
/// older than the one already applied.
fn health_gate() -> &'static tokio::sync::Mutex<()> {
    static GATE: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    GATE.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Forgets a pool TentaNas destroyed or exported (`store::forget_pool`)
/// under the health gate an inventory pass holds from its `zpool list` to
/// its `store::remember_pools`: a pass that read the pool still imported
/// finishes recording it BEFORE this forgets it, never after.
pub async fn forget_known_pool(db: &DbPool, pool: &str) -> Result<()> {
    forget_known_pool_gated(db, health_gate(), pool).await
}

async fn forget_known_pool_gated(db: &DbPool, gate: &tokio::sync::Mutex<()>, pool: &str) -> Result<()> {
    let _pass = gate.lock().await;
    store::forget_pool(db, pool)
}

impl State {
    /// How long this process's disk state has run, as the boot window counts.
    fn boot_elapsed(&self) -> Duration {
        self.started.elapsed() + self.boot_clock_shift
    }

    fn new() -> Self {
        State {
            disks: BTreeMap::new(),
            missing: BTreeMap::new(),
            missing_alerted: BTreeSet::new(),
            marks: None,
            iops_hour: VecDeque::with_capacity(IOPS_BASELINE_POINTS),
            prev_stats: HashMap::new(),
            prev_stats_at: None,
            last_inventory: None,
            last_sample: None,
            last_smart: None,
            last_prune: None,
            last_summary: None,
            started: Instant::now(),
            boot_clock_shift: Duration::ZERO,
            boot_held_pools: BTreeSet::new(),
            imported_pools: None,
            telemetry: NasTelemetryState {
                sampled_at: None,
                smart_read_at: None,
                smart_state: "pending".to_string(),
                detail: String::new(),
            },
            inventory_error: None,
        }
    }
}

/// The pools the last complete inventory read saw imported, `None` before
/// this process made one.
pub fn imported_pools() -> Option<BTreeSet<String>> {
    state().read().imported_pools.clone()
}

/// Every disk this node answers for: the ones in the machine and the ones its
/// pools and arrays are missing. What lists or COUNTS disks for a person reads
/// this - the Disks tab, the Overview, the header and the fleet row - so the
/// four cannot disagree. What picks or commands a disk reads `snapshot`.
pub fn answered_for() -> (Vec<NasDisk>, NasTelemetryState) {
    let st = state().read();
    (st.answered_for(), st.telemetry.clone())
}

/// A disk of `answered_for` that is not in the machine.
pub fn missing_disk(disk_id: &str) -> Option<NasDisk> {
    state().read().missing.get(disk_id).cloned()
}

/// Current disks with live I/O, the sparkline and the telemetry state.
pub fn snapshot() -> (Vec<NasDisk>, NasTelemetryState) {
    let st = state().read();
    (st.present(), st.telemetry.clone())
}

impl State {
    fn answered_for(&self) -> Vec<NasDisk> {
        let mut disks = self.present();
        disks.extend(self.missing.values().cloned());
        disks
    }

    fn present(&self) -> Vec<NasDisk> {
        self.disks
        .values()
        .map(|l| {
            let mut d = l.disk.clone();
            d.io_history_bps = l.history.iter().copied().collect();
            d
        })
        .collect()
    }

    /// Disk → grade, to see whether a pass changed what the node would answer.
    fn grades(&self) -> BTreeMap<String, String> {
        let present = self.disks.values().map(|l| &l.disk);
        present.chain(self.missing.values()).map(|d| (d.disk_id.clone(), d.health.clone())).collect()
    }
}

/// Mean total IOPS of the node over the sampled hour, 0 before the sampler
/// has produced a single rate. The Overview tile shows the current value
/// against it ("+12% vs śr. godzinowa", n02).
pub fn iops_hour_avg() -> f64 {
    let st = state().read();
    if st.iops_hour.is_empty() {
        return 0.0;
    }
    st.iops_hour.iter().sum::<f64>() / st.iops_hour.len() as f64
}

pub fn disk(disk_id: &str) -> Option<NasDisk> {
    let st = state().read();
    st.disks.get(disk_id).map(|l| {
        let mut d = l.disk.clone();
        d.io_history_bps = l.history.iter().copied().collect();
        d
    })
}

/// Device path of a known disk, for privileged commands (the catalog then
/// validates it again - the id → path mapping is this node's own inventory,
/// never a caller-supplied path).
/// The kernel name (`sdg`) behind a `disk_id` (`wwn-5000cca27dc7a4c6`), for
/// the surfaces that must SHOW a disk rather than identify it. `disk()` would
/// answer too, but it clones the whole I/O history with it.
pub fn disk_name(disk_id: &str) -> Option<String> {
    state()
        .read()
        .disks
        .get(disk_id)
        .map(|l| l.disk.name.clone())
        .filter(|n| !n.is_empty())
}

// -----------------------------------------------------------------------------
// Naming a disk to the admin - ONE rule for every surface
// -----------------------------------------------------------------------------
//
// THE RULE (alerts, SMART job subjects and Elastic member cells all go through
// `shown_disk_name` / `pick_shown_name`):
//
//   1. A LIVE name when there is one: the kernel name the inventory holds for
//      the `disk_id` right now, or - for an Elastic member the inventory does
//      not hold yet (a core that has just started, a member whose id scheme
//      changed) - the kernel name the helper observed for that member's
//      device in the same read. Both are the device as it is NOW.
//   2. Otherwise the LAST KNOWN name the database remembers, and always
//      MARKED as last-known wherever it is shown ("last seen as sdq"). It is
//      never presented as the current device: once a disk is gone the kernel
//      may hand the same name to a different disk, and an unmarked `sdq`
//      would point the admin at the wrong drive in the shelf.
//   3. Otherwise no name - the surface says what the disk IS (its part in the
//      array, "a disk") and keeps the id in a tooltip. The id (`wwn-…`,
//      `sn-…`, `dev-…`) is NEVER the visible text.
//
// Whether a disk is ABSENT is a separate question with its own evidence (the
// helper's `device_present`), never inferred from a missing name.

/// What `shown_disk_name` found, and how it may be presented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShownDiskName {
    /// The device as it is now - shown as-is.
    Live(String),
    /// The name it was last seen under - shown only marked as last-known.
    LastKnown(String),
    /// Nothing to name it by; the id stays out of the text.
    Unknown,
}

/// The rule itself, over its three inputs. `last_known` is only consulted
/// when neither live source has a name.
pub fn pick_shown_name(
    inventory: Option<String>,
    observed_now: Option<&str>,
    last_known: impl FnOnce() -> Option<String>,
) -> ShownDiskName {
    let named = |n: &str| {
        let n = n.trim();
        (!n.is_empty()).then(|| n.to_string())
    };
    if let Some(name) = inventory.as_deref().and_then(named) {
        return ShownDiskName::Live(name);
    }
    if let Some(name) = observed_now.and_then(named) {
        return ShownDiskName::Live(name);
    }
    match last_known().as_deref().and_then(named) {
        Some(name) => ShownDiskName::LastKnown(name),
        None => ShownDiskName::Unknown,
    }
}

/// `pick_shown_name` against this node's live inventory and its database.
pub fn shown_disk_name(db: &DbPool, disk_id: &str, observed_now: Option<&str>) -> ShownDiskName {
    pick_shown_name(disk_name(disk_id), observed_now, || {
        store::disk_last_name(db, disk_id).ok().flatten()
    })
}

pub fn device_path(disk_id: &str) -> Option<String> {
    state().read().disks.get(disk_id).map(|l| l.disk.path.clone())
}

fn stale(last: Option<Instant>, every: Duration) -> bool {
    last.is_none_or(|t| t.elapsed() >= every)
}

/// Re-reads lsblk and merges into the live map, keeping I/O history and SMART
/// of disks that are still there. A disk that disappeared is dropped from
/// the live view (its DB row stays for history).
///
/// One pass at a time (`health_gate`). A caller that finds a pass running
/// WAITS and then runs its own, rather than skipping or sharing the running
/// one's result: every dispatch caller reads `snapshot()`/`disk()` right
/// after this returns and acts on it - the wipe plan, the disks picked for an
/// Elastic create or add, the import candidates, the picture after a wipe -
/// so it needs a read that started after its own call, not one that may
/// predate the wipe or the pool change it is about to judge.
pub async fn refresh_inventory(db: &DbPool) -> Result<()> {
    inventory_pass(db, state(), health_gate(), || async {
        let found = inventory().await?;
        Ok::<InventoryRead, anyhow::Error>((found, vdev_membership().await))
    })
    .await
}

/// What one inventory pass reads off the node: lsblk's disks, then the pools.
type InventoryRead = (Vec<NasDisk>, PoolsRead);

/// How long after this process started a disk whose pool is not imported
/// yet keeps the health alert the previous process left (see
/// `awaiting_pool_import`). Pools import within seconds to a few minutes of
/// a boot. Only a pool this node has imported before is waited for (a
/// destroyed pool's leftover labels and a foreign disk's are not); past this
/// window such a pool that is still missing raises `pool_not_imported`, and
/// its disks settle like any disk with no leaf.
const BOOT_IMPORT_GRACE: Duration = Duration::from_secs(10 * 60);

/// Whether a disk's alert must wait for its pool to be imported.
///
/// THE BOOT CASE. After a reboot this process may start before the node has
/// imported its pools. `zpool list` then answers with no pool at all - a
/// complete, successful read - so a disk ZFS had FAULTED reads as "no leaf",
/// its first-sight settle closes the alert the previous process left open,
/// and the pool's import a minute later raises it again as a NEW alert: a new
/// timestamp, the acknowledgement lost, the replacement advice's clock
/// restarted. The disk says otherwise: its `zfs_member` label names a pool
/// (`role` 'pool_member', `member_of`), and a pool that is on the disk but
/// not in `zpool list` is one this node has not imported YET - its leaf
/// state is unknown, not healthy.
///
/// Only on first sight (`alert_settled` false: a restart, a hot-plug), only
/// inside `BOOT_IMPORT_GRACE`, and only for a pool this node has imported
/// before (`known`, `store::known_pool_names`): a disk this process has
/// already settled follows its leaf as always, and a label left behind by a
/// pool TentaNas destroyed or exported, or carried in on a foreign disk,
/// holds nothing. `known` is `None` when the record could not be read: the
/// disk is then held as before (an alert kept a few minutes longer), but
/// never alerted about (`pool_import_alerts`).
fn awaiting_pool_import(
    live: &Live,
    imported: &HashMap<String, String>,
    known: Option<&HashSet<String>>,
    in_boot_grace: bool,
) -> bool {
    in_boot_grace
        && !live.alert_settled
        && live.disk.role == "pool_member"
        && live.disk.member_of.as_deref().is_some_and(|pool| {
            !pool.is_empty() && !imported.contains_key(pool) && known.is_none_or(|known| known.contains(pool))
        })
}

/// What one complete inventory pass says about pools on the disks that are
/// not imported: the ones to raise `pool_not_imported` for (with how many
/// disks carry them), and every pool some disk still names.
#[derive(Debug, Default, PartialEq)]
struct PoolImportAlerts {
    raise: Vec<(String, usize)>,
    named: BTreeSet<String>,
}

/// THE END OF THE BOOT WINDOW (owner decision 2026-09-26). A pool whose disks
/// were held for its import (`awaiting_pool_import`) and that is still not
/// imported when the window closes used to leave nothing behind: its disks
/// settled as "no leaf", and a FAULTED disk's alert closed in silence. Now
/// the pool itself is alerted - "pool X was not imported" - for as long as
/// it stays unimported and some disk still carries its label; its disks
/// settle as before (a destroyed pool's leftover labels hold no disk alert
/// for ever). A pool that imports, or whose disks no longer name it, drops
/// out of `held`.
fn pool_import_alerts<'a>(
    held: &mut BTreeSet<String>,
    disks: impl Iterator<Item = &'a NasDisk>,
    imported: &HashMap<String, String>,
    known: Option<&HashSet<String>>,
    in_boot_grace: bool,
) -> PoolImportAlerts {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for disk in disks {
        if disk.role != "pool_member" {
            continue;
        }
        if let Some(pool) = disk.member_of.as_deref().filter(|p| !p.is_empty() && !imported.contains_key(*p)) {
            *counts.entry(pool.to_string()).or_default() += 1;
        }
    }
    held.retain(|pool| counts.contains_key(pool));
    // Only a pool this node is KNOWN to have imported is missing; with the
    // record unreadable nothing is claimed.
    let raise = match known {
        Some(known) if !in_boot_grace => held
            .iter()
            .filter(|pool| known.contains(*pool))
            .map(|pool| (pool.clone(), counts[pool]))
            .collect(),
        _ => Vec::new(),
    };
    PoolImportAlerts { raise, named: counts.into_keys().collect() }
}

fn pool_import_alert_key(pool: &str) -> String {
    format!("pool:{pool}:not_imported")
}

/// Raises what `pool_import_alerts` found and resolves every open
/// `pool_not_imported` whose pool imported or is named by no disk any more -
/// one a previous process raised included. A failed write is retried by the
/// next pass, which computes the same answer.
fn write_pool_import_alerts(
    db: &DbPool,
    alerts: &PoolImportAlerts,
    imported: &HashMap<String, String>,
    known: Option<&HashSet<String>>,
) {
    let grace_min = BOOT_IMPORT_GRACE.as_secs() / 60;
    for (pool, disks) in &alerts.raise {
        let text = store::AlertText::new(
            "pool_not_imported",
            format!("Pool {pool} was not imported"),
            format!(
                "{disks} disk(s) of this node carry the label of pool {pool}, and the node has not imported it \
                 {grace_min} minutes after TentaNas started. Import the pool (an encrypted pool may be waiting \
                 for its key); if it is gone for good, its disks can be wiped."
            ),
        )
        .param("pool", pool)
        .param("disks", disks)
        .param("minutes", grace_min);
        if let Err(e) = store::raise_coded_alert(db, &pool_import_alert_key(pool), "critical", "pool", pool, &text) {
            tracing::warn!("tentanas: pool-not-imported alert of {pool} not written, retried next pass: {e}");
        }
    }
    let open = match store::open_alert_keys_like(db, "pool:%:not_imported") {
        Ok(open) => open,
        Err(e) => {
            tracing::warn!("tentanas: open pool-not-imported alerts unreadable: {e}");
            return;
        }
    };
    for key in open {
        let Some(pool) = key.strip_prefix("pool:").and_then(|k| k.strip_suffix(":not_imported")) else {
            continue;
        };
        // Imported, named by no disk, or no longer this node's pool (TentaNas
        // destroyed or exported it since): nothing is missing.
        let forgotten = known.is_some_and(|known| !known.contains(pool));
        if imported.contains_key(pool) || !alerts.named.contains(pool) || forgotten {
            if let Err(e) = store::resolve_alert(db, &key) {
                tracing::warn!("tentanas: pool-not-imported alert of {pool} not resolved: {e}");
            }
        }
    }
}

/// The disks of an inventory read that the live state does not hold yet -
/// the only ones whose persisted health has to be read (`inventory_pass`).
fn first_seen<'a>(
    found: &'a [NasDisk],
    known: &'a std::collections::HashSet<String>,
) -> impl Iterator<Item = &'a NasDisk> + 'a {
    found.iter().filter(move |d| !known.contains(&d.disk_id))
}

/// `refresh_inventory` over an injected read, state and gate, so the
/// serialisation of passes can be exercised without lsblk or `zpool status`
/// and without the process-wide state other tests share.
async fn inventory_pass<R, F>(
    db: &DbPool,
    cell: &RwLock<State>,
    gate: &tokio::sync::Mutex<()>,
    read: R,
) -> Result<()>
where
    R: FnOnce() -> F,
    F: std::future::Future<Output = Result<InventoryRead>>,
{
    // Held to the end of the pass, the alert writes and rollbacks included.
    let _pass = gate.lock().await;
    let (mut found, PoolsRead { vdevs, leaf_states, imported, failed }) = match read().await {
        Ok(r) => r,
        Err(e) => {
            let mut st = cell.write();
            st.inventory_error = Some(e.to_string());
            st.last_inventory = Some(Instant::now());
            return Err(e);
        }
    };
    let arrays = store::elastic_arrays_all(db)
        .map_err(|e| tracing::warn!("tentanas: elastic array list for disk roles failed: {e}"))
        .ok();
    apply_membership(&mut found, &vdevs, &array_membership(arrays.as_deref().unwrap_or_default()));
    for d in &found {
        store::upsert_disk_seen(
            db,
            &DiskIdentity {
                disk_id: &d.disk_id,
                name: &d.name,
                model: &d.model,
                serial: &d.serial,
                wwn: d.wwn.as_deref(),
                size_bytes: d.size_bytes,
                kind: &d.kind,
            },
        )?;
    }
    // Health persisted from the previous process lifetime, so a restart does
    // not show every disk as "unknown" until the first SMART pass.
    //
    // Read ONLY for a disk this process has not seen yet: a disk already in
    // the live state keeps its live record (the `Some` arm below) and never
    // looks at the row. Reading every disk's row on every pass was a query
    // per disk on the pass that holds the health gate,
    // for an answer thrown away. The live set is stable while the gate is
    // held: only this pass replaces `st.disks`.
    let known: std::collections::HashSet<String> = cell.read().disks.keys().cloned().collect();
    let mut persisted = HashMap::new();
    for d in first_seen(&found, &known) {
        if let Some(row) = store::disk_row(db, &d.disk_id)? {
            persisted.insert(d.disk_id.clone(), row);
        }
    }
    // The pools this node has imported: learnt from every read that saw the
    // pools, then read back (a failed read is `None`, see
    // `awaiting_pool_import`).
    if leaf_states.is_some() {
        if let Err(e) = store::remember_pools(db, &imported) {
            tracing::warn!("tentanas: the imported pools were not recorded: {e}");
        }
    }
    let known = match store::known_pool_names(db) {
        Ok(known) => Some(known),
        Err(e) => {
            tracing::warn!("tentanas: the known pools are unreadable: {e}");
            None
        }
    };
    // `None` when some owner could not be asked: the disks missing before stay
    // missing, for a failed read is no news about them.
    let missing = match (&leaf_states, &arrays) {
        (Some(_), Some(arrays)) => {
            let lost = lost_members(&found, &failed, arrays, |device| Path::new(device).exists());
            // The records are read only to name a disk that cannot say itself.
            let records = if lost.is_empty() { Vec::new() } else { store::disk_records(db)? };
            Some(
                lost.into_iter()
                    .map(|m| missing_disk_of(m, &records, &found))
                    .map(|d| (d.disk_id.clone(), d))
                    .collect::<BTreeMap<_, _>>(),
            )
        }
        _ => None,
    };
    let complete = missing.is_some();
    let mut st = cell.write();
    let graded_before = st.grades();
    if leaf_states.is_some() {
        st.imported_pools = Some(imported.keys().cloned().collect());
    }
    let mut next = BTreeMap::new();
    let in_boot_grace = st.boot_elapsed() < BOOT_IMPORT_GRACE;
    // Leaf-state changes, whose alerts are written once the lock is released:
    // `sync_health_alert` writes the database.
    let mut regrades = Vec::new();
    for mut d in found {
        let mut live = match st.disks.remove(&d.disk_id) {
            Some(mut old) => {
                // Identity/role/mounts from the fresh scan, everything SMART
                // and I/O from the live record.
                d.health = old.disk.health.clone();
                d.health_reason = old.disk.health_reason.clone();
                d.health_reasons = old.disk.health_reasons.clone();
                d.temperature_c = old.disk.temperature_c;
                d.power_on_hours = old.disk.power_on_hours;
                d.reallocated_sectors = old.disk.reallocated_sectors;
                d.pending_sectors = old.disk.pending_sectors;
                d.crc_errors = old.disk.crc_errors;
                d.media_errors = old.disk.media_errors;
                d.wear_pct = old.disk.wear_pct;
                d.smart_available = old.disk.smart_available;
                d.smart_passed = old.disk.smart_passed;
                d.smart_read_at = old.disk.smart_read_at.clone();
                d.io = old.disk.io.clone();
                if d.firmware.is_none() {
                    d.firmware = old.disk.firmware.take();
                }
                old.disk = d;
                old
            }
            None => {
                let row = persisted.get(&d.disk_id);
                live_from_persisted(d, row)
            }
        };
        // A read that could not see the pools holds every disk already
        // (`regrade_leaf`); one that saw them all holds a disk whose pool is
        // not imported yet, and leaves it unsettled for the pass that sees it.
        live.awaiting_import =
            leaf_states.is_some() && awaiting_pool_import(&live, &imported, known.as_ref(), in_boot_grace);
        if live.awaiting_import {
            if let Some(pool) = live.disk.member_of.clone() {
                st.boot_held_pools.insert(pool);
            }
        }
        if !live.awaiting_import {
            regrades.extend(regrade_leaf(&mut live, leaf_states.as_ref()));
        }
        next.insert(live.disk.disk_id.clone(), live);
    }
    // Only a read that saw every pool can say one is not imported.
    let pool_alerts = leaf_states
        .is_some()
        .then(|| {
            pool_import_alerts(&mut st.boot_held_pools, next.values().map(|l| &l.disk), &imported, known.as_ref(), in_boot_grace)
        });
    match missing {
        Some(missing) => st.missing = missing,
        None => st.missing.retain(|id, _| !next.contains_key(id)),
    }
    st.disks = next;
    let State { missing, missing_alerted, .. } = &mut *st;
    missing_alerted.retain(|id| missing.contains_key(id));
    let unalerted: Vec<NasDisk> = missing.values().filter(|d| !missing_alerted.contains(&d.disk_id)).cloned().collect();
    let answered: BTreeSet<String> = st.disks.keys().chain(st.missing.keys()).map(|id| health_alert_key(id)).collect();
    // The other nodes and this node's own header read the published row: a
    // disk that failed or came back does not wait a minute for it.
    if st.grades() != graded_before {
        st.last_summary = None;
    }
    st.inventory_error = None;
    st.last_inventory = Some(Instant::now());
    drop(st);
    for d in unalerted {
        match write_health_alert(db, &d.disk_id, &d.health, &d.health_reason, &d.health_reasons, Some(&d)) {
            Ok(()) => {
                cell.write().missing_alerted.insert(d.disk_id);
            }
            Err(e) => tracing::warn!("tentanas: alert of missing disk {} not written, retried next pass: {e}", d.disk_id),
        }
    }
    // A disk that is neither here nor needed any more - replaced, or its pool
    // destroyed - has nobody left to close its alert. Not while a pool may
    // still be on its way in after a boot: its missing disks are not known yet.
    let pools_settled = !in_boot_grace || known.as_ref().is_some_and(|known| known.iter().all(|p| imported.contains_key(p)));
    if complete && pools_settled {
        if let Err(e) = close_unanswered_alerts(db, &answered) {
            tracing::warn!("tentanas: alerts of disks that are gone not closed, retried next pass: {e}");
        }
    }
    // One disk's failed alert write neither aborts the others nor is lost:
    // its leaf state is put back, so the next pass sees the same change and
    // writes the alert again. Until then the shown grade is the one its
    // alert says, not one no alert was ever raised for.
    if let Some(pool_alerts) = &pool_alerts {
        write_pool_import_alerts(db, pool_alerts, &imported, known.as_ref());
    }
    let failed = settle_leaf_alerts(db, regrades);
    if !failed.is_empty() {
        let mut st = cell.write();
        for (regrade, e) in &failed {
            tracing::warn!(
                "tentanas: health alert of disk {} not written, retried next pass: {e}",
                regrade.disk_id
            );
            if let Some(live) = st.disks.get_mut(&regrade.disk_id) {
                roll_back_leaf(live, regrade);
            }
        }
    }
    Ok(())
}

fn close_unanswered_alerts(db: &DbPool, answered: &BTreeSet<String>) -> Result<()> {
    for key in store::open_alert_keys_like(db, "disk:%:health")? {
        if !answered.contains(&key) {
            store::resolve_alert(db, &key)?;
        }
    }
    Ok(())
}

/// A disk first seen in this process (a restart, a hot-plug), seeded from
/// its persisted row so a restart does not show every disk as "unknown"
/// until the first SMART pass. The persisted health is SMART's verdict
/// (`refresh_smart` stores it before the leaf state is applied), so it seeds
/// `smart_health` as it is.
///
/// The row keeps SMART's reasons both as the sentence and as codes
/// (`nas_disks.health_reasons`, migration 21, written by the same statement
/// in `store_smart`), so the codes come back as they were measured.
///
/// WHY stored rather than re-derived: grading the stored document again
/// needs the reallocated sample of a week ago, and that sample moves on
/// every minute - a restart a day after the read graded a different week and
/// had to drop the codes whenever the answer differed, leaving the screen on
/// the bare grade until the next SMART read. A row written before the column
/// existed has '[]': the disk shows the translated grade with the stored
/// sentence as its tooltip until its next SMART read - an honest gap, never
/// a reason the node did not measure.
fn live_from_persisted(mut d: NasDisk, row: Option<&store::DiskRow>) -> Live {
    let mut smart = SmartSummary::default();
    if let Some(row) = row {
        d.health = row.health.clone();
        d.health_reason = row.health_reason.clone();
        d.health_reasons = row.health_reasons.clone();
        d.smart_read_at = row.smart_read_at.clone();
        if let Some(doc) = row
            .smart_json
            .as_deref()
            .and_then(|j| serde_json::from_str::<Value>(j).ok())
        {
            smart = summarize_smart(&doc);
            apply_summary(&mut d, &smart);
        }
    }
    Live {
        smart_health: d.health.clone(),
        smart_reason: d.health_reason.clone(),
        smart_reasons: d.health_reasons.clone(),
        disk: d,
        history: VecDeque::with_capacity(HISTORY_POINTS),
        smart,
        leaf_state: None,
        // The first pass that reads the pools settles the disk's alert
        // against it, whatever the leaf state - `None` included.
        alert_settled: false,
        awaiting_import: false,
    }
}

/// A leaf-state change of one disk: found under the state lock, settled (its
/// alert written) after the lock is released, and undone if that write fails.
#[derive(Debug, Clone, PartialEq)]
struct LeafRegrade {
    disk_id: String,
    /// The leaf state before this pass, restored by `roll_back_leaf`.
    prior_leaf: Option<String>,
    leaf: Option<String>,
    health: String,
    reason: String,
    /// `reason` as codes, for the alert's coded detail.
    reasons: Vec<NasHealthReason>,
    /// The disk as regraded, for what the alert says beyond the grade
    /// (`health_alert_place`): its pool and whether to replace it.
    disk: NasDisk,
}

/// One inventory pass's regrade of one disk by its leaf state.
///
/// `leaf_states` is `vdev_membership`'s second map: `None` when a pool could
/// not be read, and then the last known leaf state stands - a failed `zpool
/// status` is no news about the disk, and treating it as "no leaf" would
/// close a FAULTED disk's alert and re-raise it, with a new timestamp, on the
/// next good read.
///
/// Any change of the leaf state is returned, even one that leaves the grade
/// as it was: the alert's text follows the reason ("ZFS reports this disk
/// FAULTED; …" on a disk SMART already calls critical), and settling an
/// unchanged alert costs one keyed read.
///
/// A disk whose alert is not settled (`Live::alert_settled`: first sight in
/// this process, or a failed write) is returned even with its leaf state
/// unchanged, so an alert the previous process left open is re-evaluated
/// against the current grade - a disk that was FAULTED and has since left
/// every pool reads `None` before and after. Not while the pools cannot be
/// read: the disk then stays unsettled until a pass that can.
fn regrade_leaf(
    live: &mut Live,
    leaf_states: Option<&HashMap<String, String>>,
) -> Option<LeafRegrade> {
    let leaf = leaf_states?.get(&live.disk.name).cloned();
    if live.leaf_state == leaf && live.alert_settled {
        return None;
    }
    live.alert_settled = true;
    let grade = grade_disk_health(
        &live.smart_health,
        &live.smart_reason,
        &live.smart_reasons,
        leaf.as_deref(),
    );
    let (health, reason) = show_grade(&mut live.disk, grade);
    let prior_leaf = std::mem::replace(&mut live.leaf_state, leaf.clone());
    Some(LeafRegrade {
        disk_id: live.disk.disk_id.clone(),
        prior_leaf,
        leaf,
        health,
        reason,
        reasons: live.disk.health_reasons.clone(),
        disk: live.disk.clone(),
    })
}

/// Undoes a regrade whose alert could not be written, so the next pass finds
/// the same change and writes it again. A later pass that already moved the
/// leaf on carries its own regrade, and is left alone.
fn roll_back_leaf(live: &mut Live, regrade: &LeafRegrade) {
    if live.leaf_state != regrade.leaf {
        return;
    }
    let grade = grade_disk_health(
        &live.smart_health,
        &live.smart_reason,
        &live.smart_reasons,
        regrade.prior_leaf.as_deref(),
    );
    show_grade(&mut live.disk, grade);
    live.leaf_state = regrade.prior_leaf.clone();
    // Also what makes a first-sight settle (no leaf change to find again)
    // retried: the alert table is not known to match any grade now.
    live.alert_settled = false;
}

/// Writes the health alert of every regrade and returns the ones that failed,
/// each with its error; one disk's failure does not stop the others.
fn settle_leaf_alerts(db: &DbPool, regrades: Vec<LeafRegrade>) -> Vec<(LeafRegrade, anyhow::Error)> {
    regrades
        .into_iter()
        .filter_map(|r| {
            write_health_alert(db, &r.disk_id, &r.health, &r.reason, &r.reasons, Some(&r.disk))
                .err()
                .map(|e| (r, e))
        })
        .collect()
}

/// The severity the alert moves FROM is the one of the disk's OPEN alert row,
/// not the grade this process showed before.
///
/// WHY: the shown grade is not what the alert table holds after a restart (a
/// disk seen for the first time has no shown grade of its own) or after a
/// failed write. Taken from the row, an unchanged severity refreshes the row
/// in place, so `warning_since` - and the replacement advice's two-day clock
/// - is not restarted by every restart of the node; and a RISEN one (an open
/// warning that is now critical) closes that row and raises a new one, with
/// its own `raised_at` and no acknowledgement carried over from the milder
/// condition. Refreshing it in place had kept the warning's timestamp and ack.
///
/// The SMART pass writes through here too: after a failed write the shown
/// grade it would otherwise move from is not what the table holds either.
///
/// `disk` is the disk as just graded, when the caller holds it: what the
/// alert says beyond the grade is read from it (`health_alert_place`).
fn write_health_alert(
    db: &DbPool,
    disk_id: &str,
    health: &str,
    reason: &str,
    reasons: &[NasHealthReason],
    disk: Option<&NasDisk>,
) -> Result<()> {
    let open = store::open_alert_severity(db, &health_alert_key(disk_id))?;
    let from = open.as_deref().unwrap_or("ok");
    // Only an alert that will stand needs its place: a healthy disk's write
    // closes the row, and the two reads behind the advice would be wasted.
    let place = disk
        .filter(|_| matches!(health, "warning" | "critical"))
        .map(|d| health_alert_place(db, d, from == health))
        .unwrap_or_default();
    sync_health_alert(db, disk_id, from, health, reason, reasons, &place)
}

/// What a disk's health alert says beyond its grade and reasons, decided at
/// raise time from what the node knows then:
/// - `pool`: the ZFS pool the disk serves and the layout of its group, the
///   n02 sub-line "tank · raidz2". Only a pool: an Elastic Array is an
///   organisation's, and a disk alert is node hardware every node admin
///   reads - it never names an array;
/// - `advise_replacement`: the node's own replacement advice holds for the
///   disk (`replacement_advice`, the same verdict the advice list gives),
///   the n01 suffix "- zaplanuj wymianę dysku". Never inferred by a screen.
///   Only for a ZFS pool member: replacing an Elastic member is not offered
///   in this version, and n03/n04 word its advice as "watch this disk"
///   (`replace_advice.array_*`) - the alert must not say otherwise.
#[derive(Debug, Default, Clone, PartialEq)]
struct HealthAlertPlace {
    pool: Option<(String, String)>,
    advise_replacement: bool,
}

/// `same_verdict`: the open alert already carries this grade, so its
/// `raised_at` is how long the disk has been in it - the advice's two-day
/// clock (`warning_since`). A changed grade is a fresh row: zero days.
///
/// The advice's clock moves without a new read, so a disk crosses the two
/// days between two writes of its alert; the next SMART pass (or leaf
/// change) rewrites the parameter. The advice list itself is always current.
fn health_alert_place(db: &DbPool, disk: &NasDisk, same_verdict: bool) -> HealthAlertPlace {
    let pool = match (disk.role.as_str(), disk.member_of.as_deref()) {
        ("pool_member", Some(pool)) if !pool.is_empty() && !disk.vdev_kind.is_empty() => {
            Some((pool.to_string(), disk.vdev_kind.clone()))
        }
        _ => None,
    };
    let advise_replacement = pool.is_some() && {
        let week_ago = store::attribute_week_ago(db, &disk.disk_id, "reallocated").unwrap_or(None);
        let since = if same_verdict { warning_since(db, &disk.disk_id) } else { None };
        replacement_advice(disk, since.as_deref(), week_ago, false).is_some()
    };
    HealthAlertPlace { pool, advise_replacement }
}

fn health_alert_key(disk_id: &str) -> String {
    format!("disk:{disk_id}:health")
}

fn apply_summary(d: &mut NasDisk, s: &SmartSummary) {
    d.smart_available = true;
    d.smart_passed = s.passed;
    d.temperature_c = s.temperature_c;
    d.power_on_hours = s.power_on_hours;
    d.reallocated_sectors = s.reallocated;
    d.pending_sectors = s.pending;
    d.crc_errors = s.crc_errors;
    d.media_errors = s.media_errors;
    d.wear_pct = s.wear_pct;
    if let Some(fw) = &s.firmware {
        d.firmware = Some(fw.clone());
    }
}

fn tick_io() {
    let Ok(text) = std::fs::read_to_string("/proc/diskstats") else {
        return;
    };
    let cur = parse_diskstats(&text);
    let now = Instant::now();
    let mut st = state().write();
    if let Some(prev_at) = st.prev_stats_at {
        let elapsed = now.duration_since(prev_at);
        let prev = std::mem::take(&mut st.prev_stats);
        let mut node_iops = 0.0;
        for live in st.disks.values_mut() {
            let (Some(p), Some(c)) = (prev.get(&live.disk.name), cur.get(&live.disk.name)) else {
                continue;
            };
            let io = io_rates(p, c, elapsed);
            if live.history.len() == HISTORY_POINTS {
                live.history.pop_front();
            }
            live.history.push_back(io.read_bps + io.write_bps);
            node_iops += io.read_iops + io.write_iops;
            live.disk.io = io;
        }
        if st.iops_hour.len() == IOPS_BASELINE_POINTS {
            st.iops_hour.pop_front();
        }
        st.iops_hour.push_back(node_iops);
    }
    st.prev_stats = cur;
    st.prev_stats_at = Some(now);
    st.telemetry.sampled_at = Some(store::now());
}

/// Reads SMART of every disk through the broker and rescores health; raises
/// or resolves the per-disk alert on transitions. Runs only when a
/// privilege channel exists - otherwise `telemetry.smart_state` says why.
pub async fn refresh_smart(db: &DbPool) -> Result<()> {
    if !broker::channel_available(db).await {
        let mut st = state().write();
        st.telemetry.smart_state = "unarmed".to_string();
        st.telemetry.detail = "no privilege channel: SMART needs root".to_string();
        return Ok(());
    }
    let targets: Vec<(String, String, String)> = state()
        .read()
        .disks
        .values()
        // A remote LUN has no SMART of its own (LIO and nvmet answer for the
        // file or zvol behind it), so it is neither read nor graded.
        .filter(|l| l.disk.role != ROLE_REMOTE)
        .map(|l| (l.disk.disk_id.clone(), l.disk.path.clone(), l.disk.kind.clone()))
        .collect();
    let mut failures = Vec::new();
    for (id, path, kind) in targets {
        match read_smart_document(db, &path, None).await {
            Ok(doc) => {
                let summary = summarize_smart(&doc);
                let week_ago = store::attribute_week_ago(db, &id, "reallocated").unwrap_or(None);
                let (smart_health, smart_reasons) = score_health(&summary, &kind, week_ago);
                // Not across an inventory pass: its alert writes and this
                // one would otherwise land in either order (`health_gate`).
                let _pass = health_gate().lock().await;
                settle_smart_read(db, state(), &id, &doc, summary, smart_health, smart_reasons);
            }
            Err(e) => failures.push(format!("{path}: {e}")),
        }
    }
    let mut st = state().write();
    st.last_smart = Some(Instant::now());
    st.telemetry.smart_read_at = Some(store::now());
    if failures.is_empty() {
        st.telemetry.smart_state = "ok".to_string();
        st.telemetry.detail = String::new();
    } else {
        st.telemetry.smart_state = "partial".to_string();
        st.telemetry.detail = failures.join("\n");
    }
    Ok(())
}

/// One disk's SMART read, applied: stored, graded into the live disk, and its
/// health alert written. Returns nothing on purpose - no write failing here
/// may end the pass over the remaining disks.
///
/// - A failed store is logged and the verdict still applied: it is a real
///   reading of the disk, and the next pass stores it again.
/// - A failed alert write is logged and leaves the disk unsettled
///   (`Live::alert_settled`), so the next inventory pass - seconds away, not
///   the next SMART pass half an hour away - writes it from the open row.
///   The verdict itself is kept, unlike the inventory pass's rollback: it
///   is already in the stored row, and rolling it back in memory would show
///   a grade that neither the row nor the disk says.
fn settle_smart_read(
    db: &DbPool,
    cell: &RwLock<State>,
    id: &str,
    doc: &Value,
    summary: SmartSummary,
    smart_health: &str,
    smart_reasons: Vec<NasHealthReason>,
) {
    // SMART's verdict is what persists: the leaf state is re-read on every
    // inventory pass, and a stored FAULTED would outlive the fault across a
    // restart. Its sentence AND its codes, in one statement, so a restart
    // shows the codes this read measured (`live_from_persisted`).
    if let Err(e) = store::store_smart(db, id, &doc.to_string(), smart_health, &smart_reasons) {
        tracing::warn!("tentanas: SMART verdict of disk {id} not stored: {e}");
    }
    let (health, reason, reasons, disk) = {
        let mut st = cell.write();
        let Some(live) = st.disks.get_mut(id) else { return };
        apply_summary(&mut live.disk, &summary);
        live.disk.smart_read_at = Some(store::now());
        live.smart = summary;
        let (health, reason) = apply_smart_verdict(live, smart_health, smart_reasons);
        // A disk whose pool is not imported yet has no leaf state for this
        // grade to add: writing its alert now would close a FAULTED one the
        // import is about to confirm (`awaiting_pool_import`). The verdict is
        // stored above; the inventory pass that sees the pool settles it.
        if live.awaiting_import {
            return;
        }
        (health, reason, live.disk.health_reasons.clone(), live.disk.clone())
    };
    if let Err(e) = write_health_alert(db, id, &health, &reason, &reasons, Some(&disk)) {
        tracing::warn!("tentanas: health alert of disk {id} not written, retried next pass: {e}");
        if let Some(live) = cell.write().disks.get_mut(id) {
            live.alert_settled = false;
        }
    }
}

/// Records SMART's own verdict on a live disk and re-grades it against the
/// leaf state it already has. Returns the shown health and reason.
fn apply_smart_verdict(
    live: &mut Live,
    smart_health: &str,
    smart_reasons: Vec<NasHealthReason>,
) -> (String, String) {
    let smart_reason = disk_reasons_text(&smart_reasons);
    let grade = grade_disk_health(smart_health, &smart_reason, &smart_reasons, live.leaf_state.as_deref());
    live.smart_health = smart_health.to_string();
    live.smart_reason = smart_reason;
    live.smart_reasons = smart_reasons;
    show_grade(&mut live.disk, grade)
}

/// One `smartctl --json=c -x` run. smartctl's exit code is a bitmask; only
/// bits 0–1 mean the command itself failed, the rest still come with a full
/// document.
pub async fn read_smart_document(
    db: &DbPool,
    device: &str,
    explicit: Option<&crate::profiling::collectors::elevation::ElevationToken>,
) -> Result<Value> {
    let (out, _) = broker::run_privileged(
        db,
        &HelperCommand::SmartctlInfo {
            device: device.to_string(),
        },
        explicit,
        Duration::from_secs(60),
    )
    .await?;
    smart_document_from_output(&out)
}

/// The exit-code bits that mean no document came back: bit 0 "command line did
/// not parse", bit 1 "device open failed". Bit 2 is deliberately NOT here - it
/// means "a SMART or other ATA command failed", which a SAS/SCSI disk reports
/// routinely because the ATA-specific command does not apply to it, while still
/// printing a complete SCSI document. Bits 3–7 are disk FINDINGS (failing,
/// prefail, error-log records) and have always come with a full document.
const SMARTCTL_NO_DOCUMENT: i32 = 0b011;

fn smart_document_from_output(out: &broker::CommandOutput) -> Result<Value> {
    if out.code & SMARTCTL_NO_DOCUMENT != 0 || out.stdout.trim().is_empty() {
        return Err(anyhow!(
            "smartctl failed ({}): {}",
            out.code,
            smartctl_failure_detail(out)
        ));
    }
    Ok(serde_json::from_str(&out.stdout)?)
}

/// What to tell the admin when the run really did fail. With `--json` smartctl
/// reports through `smartctl.messages` on stdout and leaves stderr empty by
/// design, so reading stderr alone produced "no output" even when stdout held a
/// whole document.
pub(super) fn smartctl_failure_detail(out: &broker::CommandOutput) -> String {
    let doc = serde_json::from_str::<Value>(&out.stdout).ok();
    // smartctl appends informational lines to this same array (`jinf()`), so
    // joining all of it made a failure lead with a note that was not the
    // failure. Informational text is still better than no reason at all, so it
    // becomes the fallback rather than being dropped; a message carrying no
    // severity is an unknown shape, not an informational one, and is kept.
    let spoken = doc
        .as_ref()
        .and_then(|d| d.pointer("/smartctl/messages"))
        .and_then(Value::as_array)
        .and_then(|msgs| {
            let join = |serious: bool| {
                msgs.iter()
                    .filter(|m| {
                        let severity = m.get("severity").and_then(Value::as_str).unwrap_or("");
                        (severity != "information") == serious
                    })
                    .filter_map(|m| m.get("string").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            let text = match join(true) {
                t if t.is_empty() => join(false),
                t => t,
            };
            (!text.is_empty()).then_some(text)
        });
    if let Some(spoken) = spoken {
        return spoken;
    }
    if let Some(line) = out.stderr.trim().lines().next() {
        return line.to_string();
    }
    let stdout = out.stdout.trim();
    if stdout.is_empty() {
        "no output".to_string()
    } else {
        // Output WAS there, smartctl just gave no reason; say so honestly
        // rather than claiming the run printed nothing.
        format!("no diagnostic message ({} bytes on stdout)", stdout.len())
    }
}

/// The disk's health alert (code 'disk_health', see `NasAlert::code`): the
/// grade and the name as parameters, the reasons as coded lines, and what
/// `HealthAlertPlace` adds (`pool` + `layout`, `advice`). The English title
/// and detail are written beside them for forwarding and the tooltip.
fn health_alert_text(
    health: &str,
    name: &ShownDiskName,
    reason: &str,
    reasons: &[NasHealthReason],
    place: &HealthAlertPlace,
) -> store::AlertText {
    let (title, source, shown) = match name {
        ShownDiskName::Live(name) => (format!("Disk {name}: {health}"), "live", Some(name)),
        ShownDiskName::LastKnown(name) => (format!("Disk last seen as {name}: {health}"), "last_known", Some(name)),
        ShownDiskName::Unknown => (format!("Disk: {health}"), "unknown", None),
    };
    let mut text = store::AlertText::new("disk_health", title, reason)
        .param("health", health)
        .param("name_source", source)
        .reasons(reasons.to_vec());
    if let Some((pool, layout)) = &place.pool {
        text = text.param("pool", pool).param("layout", layout);
    }
    if place.advise_replacement {
        text = text.param("advice", "replace");
    }
    match shown {
        Some(name) => text.param("name", name),
        None => text,
    }
}

fn sync_health_alert(
    db: &DbPool,
    disk_id: &str,
    previous: &str,
    health: &str,
    reason: &str,
    reasons: &[NasHealthReason],
    place: &HealthAlertPlace,
) -> Result<()> {
    let key = health_alert_key(disk_id);
    match health {
        "critical" | "warning" => {
            if previous != health {
                // Severity changed: close the old row so the new severity
                // gets its own timestamp.
                store::resolve_alert(db, &key)?;
            }
            // Named by THE rule (`shown_disk_name`). A disk that has LEFT the
            // inventory is exactly the one whose alert matters most: it is
            // titled by the name it was last seen under, said as such, and
            // never by its id - which stays the alert's subject, not its text.
            let text = health_alert_text(
                health,
                &shown_disk_name(db, disk_id, None),
                reason,
                reasons,
                place,
            );
            store::raise_coded_alert(db, &key, health, "disk", disk_id, &text)?;
        }
        _ => store::resolve_alert(db, &key)?,
    }
    Ok(())
}

fn persist_minute_sample(db: &DbPool) -> Result<()> {
    let at = chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:00Z")
        .to_string();
    let st = state().read();
    let rows: Vec<(String, SmartSummary, NasDiskIo)> = st
        .disks
        .values()
        .map(|l| (l.disk.disk_id.clone(), l.smart.clone(), l.disk.io.clone()))
        .collect();
    drop(st);
    let samples: Vec<SampleInsert<'_>> = rows
        .iter()
        .map(|(id, s, io)| SampleInsert {
            disk_id: id,
            at: &at,
            temperature_c: s.temperature_c,
            reallocated: s.reallocated,
            pending: s.pending,
            crc_errors: s.crc_errors,
            media_errors: s.media_errors,
            read_bps: io.read_bps,
            write_bps: io.write_bps,
            await_ms: io.await_ms,
        })
        .collect();
    store::insert_samples(db, &samples)
}

/// What moves at once when a disk comes, goes or stops serving its pool: the
/// kernel's block devices and the state word of every imported pool. Read off
/// two directories on every tick, so a failure is graded within `TICK` and not
/// when the next full pass (`INVENTORY_EVERY`: lsblk and a `zpool status` per
/// pool) happens to be due.
fn storage_marks(block: &Path, pools: &Path) -> BTreeSet<String> {
    let names = |dir: &Path| {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>()
    };
    let disks = names(block).into_iter().filter(|name| !SKIP_PREFIXES.iter().any(|p| name.starts_with(p)));
    let states = names(pools).into_iter().filter_map(|pool| {
        let state = std::fs::read_to_string(pools.join(&pool).join("state")).ok()?;
        Some(format!("{pool}={}", state.trim()))
    });
    disks.chain(states).collect()
}

async fn tick(db: &DbPool) {
    // Taken before the pass, so what changes while it runs is seen next tick.
    let marks = storage_marks(Path::new("/sys/block"), Path::new("/proc/spl/kstat/zfs"));
    let (inv, sample, smart, prune) = {
        let st = state().read();
        (
            stale(st.last_inventory, INVENTORY_EVERY) || st.marks.as_ref() != Some(&marks),
            stale(st.last_sample, SAMPLE_EVERY),
            stale(st.last_smart, SMART_EVERY),
            stale(st.last_prune, PRUNE_EVERY),
        )
    };
    if inv {
        if let Err(e) = refresh_inventory(db).await {
            tracing::warn!("tentanas: disk inventory failed: {e}");
        }
        state().write().marks = Some(marks);
    }
    tick_io();
    if smart {
        if let Err(e) = refresh_smart(db).await {
            tracing::warn!("tentanas: SMART refresh failed: {e}");
        }
    }
    if sample {
        if let Err(e) = persist_minute_sample(db) {
            tracing::warn!("tentanas: sample persist failed: {e}");
        }
        // Pools ride the same cadence: one `zpool iostat` sample per minute
        // feeds both the live pool cards and their 24 h chart.
        super::pools::persist_sample(db).await;
        state().write().last_sample = Some(Instant::now());
    }
    if prune {
        match store::prune_samples(db) {
            Ok(n) if n > 0 => tracing::info!("tentanas: pruned {n} disk samples"),
            Ok(_) => {}
            Err(e) => tracing::warn!("tentanas: sample prune failed: {e}"),
        }
        if let Err(e) = store::prune_pool_samples(db) {
            tracing::warn!("tentanas: pool sample prune failed: {e}");
        }
        state().write().last_prune = Some(Instant::now());
    }
}

/// Starts the per-node sampler once per process. Called from the native
/// init hook; a second call (reconcile re-runs init) is a no-op.
pub fn start_sampler(main_db: DbPool, addon_id: String, db: DbPool) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        tracing::warn!("tentanas: no tokio runtime, disk sampler not started");
        return;
    };
    handle.spawn(async move {
        loop {
            tick(&db).await;
            // What this node's teardown would refuse, for every other node to
            // know while this one is offline (written only when it changed).
            super::publish_teardown_blocks(&main_db, &addon_id, &db);
            if stale(state().read().last_summary, SUMMARY_EVERY) {
                super::fleet::publish_local_summary(&main_db, &addon_id, &db).await;
                state().write().last_summary = Some(Instant::now());
            }
            tokio::time::sleep(TICK).await;
        }
    });
}

/// Forces a SMART pass on the next tick (after arming, after provisioning).
pub fn request_smart_refresh() {
    state().write().last_smart = None;
}

/// Republishes this node's fleet summary on the next tick instead of up to a
/// minute later: an arm or a disarm changes `armed_until`, and the other
/// nodes' fleet and Environment screens read it from that row.
pub fn request_summary_refresh() {
    state().write().last_summary = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- clearing a disk -----------------------------------------------------

    /// The shape the whole feature exists for: a disk left over from a
    /// DISSOLVED Elastic Array. It carries a bare `xfs` signature, belongs to
    /// no pool and to no array this node has a database row for, and therefore
    /// reads as the catch-all `used` - which is exactly what makes it unusable
    /// for a new pool and what three user-space guards once read as "free".
    fn used_disk() -> NasDisk {
        NasDisk {
            disk_id: "wwn-produkt-data".to_string(),
            name: "sdc".to_string(),
            path: "/dev/sdc".to_string(),
            kind: "hdd".to_string(),
            model: "HGST HUS726".to_string(),
            serial: "serial-produkt-data".to_string(),
            wwn: Some("wwn-produkt-data".to_string()),
            size_bytes: 32 * 1024 * 1024 * 1024,
            role: "used".to_string(),
            fs_type: Some("xfs".to_string()),
            fs_label: Some("d1".to_string()),
            fs_uuid: Some("33333333-3333-4333-8333-333333333333".to_string()),
            ..Default::default()
        }
    }

    fn journal_entry(
        spec: tentanas_helper::elastic::ElasticCreateSpec,
        union_mounted: Option<bool>,
    ) -> tentanas_helper::elastic::ElasticJournalEntry {
        tentanas_helper::elastic::ElasticJournalEntry { spec, union_mounted }
    }

    /// No organisation of this node is involved: every other org is one the
    /// node has never heard of, which is what these tests were written for.
    fn no_orgs() -> std::collections::BTreeSet<String> {
        std::collections::BTreeSet::new()
    }

    /// The owner's rule of 2026-09-22 on the wipe path: a disk that belongs
    /// to a journal of ANOTHER ORGANISATION THAT EXISTS ON THIS NODE is
    /// refused - served, dissolved or unknown alike - and nothing about that
    /// array reaches the plan: not its name, id, role, size or owner ids.
    #[test]
    fn a_disk_of_another_org_on_this_node_is_refused_and_its_array_name_is_not_sent() {
        let disk = used_disk();
        let spec = crate::tentanas::elastic::tests::create_spec("produkt");
        // The journal's owner org ("org") is a tenant of this node; the
        // admin asking is another one.
        let orgs: std::collections::BTreeSet<String> = ["org".to_string(), "inna-org".to_string()].into();
        let asking = tentanas_helper::elastic::ElasticOwner { org_id: "inna-org".into(), addon_id: spec.owner.addon_id.clone() };
        for serving in [Some(false), Some(true), None] {
            let claim = journal_claim_of(&disk, &[journal_entry(spec.clone(), serving)], &asking, &orgs)
                .expect("the disk is still claimed");
            assert_eq!(claim.claim.owner_kind, crate::tentanas::elastic::OWNER_KIND_OTHER_ORG_ON_NODE);
            assert_eq!(
                claim.claim,
                NasDiskWipeJournalClaim {
                    owner_foreign: true,
                    owner_kind: crate::tentanas::elastic::OWNER_KIND_OTHER_ORG_ON_NODE.to_string(),
                    ..Default::default()
                },
                "nothing but the code"
            );
            let plan = plan_wipe(&disk, Some(claim));
            assert!(!plan.allowed, "{serving:?}");
            assert_eq!(plan.refusals.len(), 1, "{:?}", plan.refusals);
            assert_eq!(plan.refusals[0].code, JOURNAL_OTHER_ORG);
            assert!(plan.refusals[0].detail.contains("another organisation on this node"), "{:?}", plan.refusals[0]);
            assert!(plan.journal_claim.is_none(), "no claim to acknowledge, and none to read a name from");
            // What the plan says about the claim, as it would be serialised:
            // the array's name and id appear nowhere in it. (Only these two
            // fields - the disk's own serial and WWN in this fixture contain
            // the word too, and those are the disk's, not the array's.)
            let wire = serde_json::to_string(&(&plan.refusals, &plan.journal_claim)).unwrap();
            assert!(!wire.contains("produkt") && !wire.contains(&spec.array_id), "{wire}");
            assert!(serde_json::to_string(&plan).unwrap().find(&spec.array_id).is_none());

            // Refused on the node, whatever the request acknowledges - the
            // array's real name included, as a client that guessed it would.
            for ack in ["", "produkt"] {
                assert!(
                    matches!(wipe_command(&plan, &disk, "sdc", ack), Err(WipeRefusal::NotAvailable(_))),
                    "{serving:?} / '{ack}'"
                );
            }
        }
    }

    /// A journal claims a disk by IDENTITY. The device name is not an
    /// identity: a kernel rename between two boots is how a wipe reaches the
    /// disk nobody meant.
    #[test]
    fn a_journal_claim_is_matched_by_identity_and_never_by_device_name() {
        let spec = crate::tentanas::elastic::tests::create_spec("produkt");
        let journals = vec![journal_entry(spec.clone(), Some(false))];

        // Renamed device, same serial: still claimed.
        let renamed = NasDisk {
            name: "sdz".to_string(),
            path: "/dev/sdz".to_string(),
            disk_id: "sn-serial-produkt-data".to_string(),
            wwn: None,
            ..used_disk()
        };
        assert_eq!(
            journal_claim_of(&renamed, &journals, &spec.owner, &no_orgs()).expect("po numerze seryjnym").claim.array_role,
            "data"
        );

        // Same device name, no matching identity: NOT claimed.
        let stranger = NasDisk {
            disk_id: "wwn-obcy".to_string(),
            serial: "serial-obcy".to_string(),
            wwn: Some("wwn-obcy".to_string()),
            ..used_disk()
        };
        assert!(journal_claim_of(&stranger, &journals, &spec.owner, &no_orgs()).is_none());

        // The parity disk of the same array is claimed as parity.
        let parity = NasDisk {
            disk_id: "wwn-produkt-parity".to_string(),
            serial: "serial-produkt-parity".to_string(),
            wwn: Some("wwn-produkt-parity".to_string()),
            ..used_disk()
        };
        assert_eq!(
            journal_claim_of(&parity, &journals, &spec.owner, &no_orgs()).expect("parity").claim.array_role,
            "parity"
        );
    }

    /// The two confirmations, and the one command they unlock.
    #[test]
    fn the_wipe_command_needs_the_typed_name_and_a_named_journal_acknowledgement() {
        let disk = used_disk();
        let plan = plan_wipe(&disk, None);

        // The retype gate. Case, whitespace and a near miss all refuse.
        for typed in ["", "sdb", "SDC", " sdc", "/dev/sdc"] {
            assert!(
                matches!(wipe_command(&plan, &disk, typed, ""), Err(WipeRefusal::BadRequest(_))),
                "'{typed}' nie może przejść"
            );
        }
        let command = wipe_command(&plan, &disk, "sdc", "").expect("przepisana nazwa");
        // The command carries the IDENTITY, not just the path.
        assert_eq!(
            command,
            HelperCommand::DiskWipe {
                device: "/dev/sdc".to_string(),
                wwn: Some("wwn-produkt-data".to_string()),
                serial: Some("serial-produkt-data".to_string()),
                bytes: 32 * 1024 * 1024 * 1024,
                release_journal: None,
            }
        );
        // And it is a real catalog entry, validated as one.
        assert_eq!(command.builtin_label(), Some("disk_wipe"));
        assert!(command.plan().is_ok());

        // A plan with any refusal never produces a command, however carefully
        // the name was typed.
        let refused = plan_wipe(
            &NasDisk { role: "pool_member".to_string(), member_of: Some("tank".into()), ..disk.clone() },
            None,
        );
        assert!(matches!(
            wipe_command(&refused, &disk, "sdc", ""),
            Err(WipeRefusal::NotAvailable(_))
        ));

        // An acknowledgement for a disk no journal claims is a disagreement
        // between the caller and this node, and is refused rather than ignored.
        assert!(matches!(
            wipe_command(&plan, &disk, "sdc", "produkt"),
            Err(WipeRefusal::BadRequest(_))
        ));

        // A plan whose disk is no longer the one in the inventory refuses.
        let moved = NasDisk { path: "/dev/sdz".to_string(), ..disk.clone() };
        assert!(matches!(
            wipe_command(&plan, &moved, "sdc", ""),
            Err(WipeRefusal::BadRequest(_))
        ));

        // Wave 15: each refusal is coded, the screen words it, the English
        // sentence is its detail, and no parameter carries an id.
        let code_of = |refusal: WipeRefusal| {
            let (WipeRefusal::BadRequest(wire) | WipeRefusal::NotAvailable(wire)) = refusal;
            let (code, params, sentence) = crate::tentanas::refusal::parse(&wire).expect("a coded refusal");
            assert!(!sentence.is_empty(), "{wire}");
            assert!(params.iter().all(|(_, v)| !v.contains("wwn") && !v.contains("serial")), "{wire}");
            (code, params)
        };
        assert_eq!(
            code_of(wipe_command(&plan, &disk, "sdd", "").unwrap_err()),
            ("disk_wipe_confirm_mismatch".to_string(), vec![("disk".to_string(), "sdc".to_string())])
        );
        assert_eq!(code_of(wipe_command(&refused, &disk, "sdc", "").unwrap_err()).0, "disk_wipe_refused");
        assert_eq!(code_of(wipe_command(&plan, &disk, "sdc", "produkt").unwrap_err()).0, "disk_wipe_no_journal");
        assert_eq!(code_of(wipe_command(&plan, &moved, "sdc", "").unwrap_err()).0, "disk_wipe_plan_changed");
    }

    /// An lsblk document of a node whose Elastic Array `produkt` owns three
    /// disks. This is what the union really looks like from below: every
    /// branch carries its OWN xfs filesystem and nothing that names the array
    /// - no `linux_raid_member`, no `zfs_member` - which is exactly why
    /// `role_of` alone cannot classify them. Deliberately separate from
    /// `LSBLK`, whose `disks.len()` and indexes other tests depend on.
    const LSBLK_ARRAY: &str = r#"{"blockdevices":[
      {"name":"sdg","path":"/dev/sdg","type":"disk","model":"WD80EFZZ","serial":"D1","wwn":null,"size":8001563222016,"tran":"sata","rota":true,"rm":false,"rev":null,"vendor":"ATA","mountpoints":[null],"fstype":"xfs","label":null},
      {"name":"sdh","path":"/dev/sdh","type":"disk","model":"WD80EFZZ","serial":"P1","wwn":null,"size":8001563222016,"tran":"sata","rota":true,"rm":false,"rev":null,"vendor":"ATA","mountpoints":[null],"fstype":"xfs","label":null},
      {"name":"nvme1n1","path":"/dev/nvme1n1","type":"disk","model":"980 PRO","serial":"C1","wwn":null,"size":1000204886016,"tran":"nvme","rota":false,"rm":false,"rev":null,"vendor":null,"mountpoints":[null],"fstype":"xfs","label":null},
      {"name":"sdi","path":"/dev/sdi","type":"disk","model":"ST4000","serial":"F1","wwn":null,"size":4000787030016,"tran":"sata","rota":true,"rm":false,"rev":null,"vendor":"ATA","mountpoints":[null],"fstype":null,"label":null},
      {"name":"sdj","path":"/dev/sdj","type":"disk","model":"WD80EFZZ","serial":"Z1","wwn":null,"size":8001563222016,"tran":"sata","rota":true,"rm":false,"rev":null,"vendor":"ATA","mountpoints":[null],"fstype":null,"label":null,
       "children":[{"name":"sdj1","path":"/dev/sdj1","type":"part","mountpoints":[null],"fstype":"zfs_member","label":"tank"}]},
      {"name":"nvme0n1","path":"/dev/nvme0n1","type":"disk","model":"Samsung 980","serial":"S1","wwn":null,"size":1000204886016,"tran":"nvme","rota":false,"rm":false,"rev":null,"vendor":null,"mountpoints":[null],"fstype":null,"label":null,
       "children":[{"name":"nvme0n1p2","path":"/dev/nvme0n1p2","type":"part","mountpoints":["/"],"fstype":"ext4","label":null}]}
    ]}"#;

    fn array_index(pairs: &[(&str, &str, &str)]) -> HashMap<String, (String, String)> {
        pairs
            .iter()
            .map(|(id, array, role)| {
                ((*id).to_string(), ((*array).to_string(), (*role).to_string()))
            })
            .collect()
    }

    fn by_name(disks: &[NasDisk], name: &str) -> NasDisk {
        disks
            .iter()
            .find(|d| d.name == name)
            .unwrap_or_else(|| panic!("{name} is in the fixture"))
            .clone()
    }

    /// The array rows are this node's record, not evidence on the disk, so
    /// they may NOT overrule what the disk itself says. A stale row naming the
    /// system disk or a ZFS member must leave both exactly as the scan found
    /// them, and a disk no array claims stays free.
    #[test]
    fn array_rows_never_overrule_the_system_disk_a_pool_member_or_a_free_disk() {
        let mut disks = disks_from_lsblk_json(LSBLK_ARRAY).unwrap();
        let arrays = array_index(&[
            // Both of these are wrong on purpose: the row outlived the array.
            ("sn-S1", "produkt", "data"),
            ("sn-Z1", "produkt", "data"),
        ]);
        let vdevs: HashMap<String, (String, String)> =
            [("sdj".to_string(), ("data".to_string(), "raidz3".to_string()))].into();
        apply_membership(&mut disks, &vdevs, &arrays);

        let system = by_name(&disks, "nvme0n1");
        assert_eq!(system.role, "system");
        assert_eq!(system.member_of, None);
        assert!(system.array_role.is_empty());

        // "tank · RAIDZ3" on the node this was measured on: the pool, its vdev
        // role and its layout, none of them touched.
        let member = by_name(&disks, "sdj");
        assert_eq!(member.role, "pool_member");
        assert_eq!(member.member_of.as_deref(), Some("tank"));
        assert_eq!((member.vdev_role.as_str(), member.vdev_kind.as_str()), ("data", "raidz3"));
        assert!(member.array_role.is_empty());

        let free = by_name(&disks, "sdi");
        assert_eq!(free.role, "free");
        assert_eq!(free.member_of, None);
        assert!(free.array_role.is_empty());
        assert_eq!(free.fs_type, None);
    }

    // ----- one answer about a failed disk -------------------------------------------

    use crate::tentanas::pools::{leaf_grading_state, leaf_severity, LeafSeen};

    fn node_db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        store::migrate(&conn).expect("migrate");
        std::sync::Arc::new(crate::db::Db::from_connection(conn))
    }

    fn member(name: &str, serial: &str) -> NasDisk {
        NasDisk {
            disk_id: format!("sn-{serial}"),
            name: name.to_string(),
            path: format!("/dev/{name}"),
            serial: serial.to_string(),
            kind: "ssd".to_string(),
            role: "pool_member".to_string(),
            member_of: Some("macierz".to_string()),
            ..NasDisk::default()
        }
    }

    /// `zpool status` of a pool on by-id links: each disk's kernel name while
    /// its link resolves, its serial and its state word.
    fn leaves(rows: &[(Option<&str>, &str, &str)]) -> PoolsRead {
        let mut read = PoolsRead {
            leaf_states: Some(HashMap::new()),
            imported: HashMap::from([("macierz".to_string(), "77".to_string())]),
            ..PoolsRead::default()
        };
        for (name, serial, word) in rows {
            let leaf = LeafSeen {
                kernel_name: name.map(str::to_string),
                device: format!("/dev/disk/by-id/scsi-SCMC_Dysk-danych_{serial}-part1"),
                role: "data".into(),
                kind: "raidz1".into(),
                state: leaf_grading_state(word, 0),
            };
            read.see("macierz", leaf);
        }
        read
    }

    async fn pass(db: &DbPool, cell: &RwLock<State>, found: Vec<NasDisk>, pools: PoolsRead) -> Vec<NasDisk> {
        let gate = tokio::sync::Mutex::new(());
        inventory_pass(db, cell, &gate, || async { Ok((found, pools)) }).await.expect("pass");
        cell.read().answered_for()
    }

    fn open_alerts(db: &DbPool) -> Vec<String> {
        store::open_alert_keys_like(db, "disk:%:health").expect("alerts")
    }

    /// A disk pulled out of a running pool: it leaves lsblk, so every count
    /// built on the scan alone went on saying "all disks OK" under a pool
    /// that said "degraded". It has to be counted as failed, under its own
    /// name, for as long as the pool misses it - and stop when it is back.
    #[tokio::test]
    async fn a_disk_gone_from_its_pool_counts_as_failed_until_the_pool_serves_from_it_again() {
        let (db, cell) = (node_db(), RwLock::new(State::new()));
        let (one, two) = (member("sda", "CMC-DYSK-1"), member("sdb", "CMC-DYSK-2"));
        let both = |word| leaves(&[(Some("sda"), "CMC-DYSK-1", "ONLINE"), (Some("sdb"), "CMC-DYSK-2", word)]);
        let healthy = pass(&db, &cell, vec![one.clone(), two.clone()], both("ONLINE")).await;
        assert_eq!(super::super::fleet::disk_counts(&healthy), (0, 0));

        cell.write().last_summary = Some(Instant::now());
        // The kernel has given the name to a new, blank disk meanwhile.
        let stranger = NasDisk { role: "free".into(), member_of: None, ..member("sdb", "NOWY") };
        let gone = leaves(&[(Some("sda"), "CMC-DYSK-1", "ONLINE"), (None, "CMC-DYSK-2", "REMOVED")]);
        let listed = pass(&db, &cell, vec![one.clone(), stranger], gone).await;
        assert_eq!(super::super::fleet::disk_counts(&listed), (0, 1), "{listed:?}");
        let lost = listed.iter().find(|d| d.missing).expect("the missing disk is listed");
        assert_eq!((lost.serial.as_str(), lost.name.as_str(), lost.path.as_str()), ("CMC-DYSK-2", "sdb", ""));
        assert_eq!((lost.member_of.as_deref(), lost.vdev_kind.as_str()), (Some("macierz"), "raidz1"));
        assert_eq!(lost.health_reasons[0].code, "disk_missing");
        assert_eq!(open_alerts(&db), ["disk:sn-CMC-DYSK-2:health"]);
        assert!(cell.read().last_summary.is_none(), "the published row does not wait its minute");
        assert!(cell.read().present().iter().all(|d| !d.missing), "nothing that commands a disk sees it");

        // A failed `zpool status` is no news: the disk stays missing.
        let unread = pass(&db, &cell, vec![one.clone()], PoolsRead::default()).await;
        assert_eq!(super::super::fleet::disk_counts(&unread), (0, 1));

        // Back in the machine, but the pool has not taken it back yet.
        let back = pass(&db, &cell, vec![one.clone(), two.clone()], both("REMOVED")).await;
        assert_eq!((back.len(), super::super::fleet::disk_counts(&back)), (2, (0, 1)), "{back:?}");
        let well = pass(&db, &cell, vec![one, two], both("ONLINE")).await;
        assert_eq!((well.len(), super::super::fleet::disk_counts(&well)), (2, (0, 0)), "{well:?}");
        assert!(open_alerts(&db).is_empty());
    }

    /// The dead disk was replaced while the program was off: nothing in the
    /// new process remembers it was missing, and its alert still closes.
    #[tokio::test]
    async fn the_alert_of_a_replaced_disk_closes_even_after_a_restart() {
        let (db, cell) = (node_db(), RwLock::new(State::new()));
        store::upsert_disk_seen(
            &db,
            &DiskIdentity { disk_id: "sn-CMC-DYSK-2", name: "sdb", model: "", serial: "CMC-DYSK-2", wwn: None, size_bytes: 1, kind: "ssd" },
        )
        .expect("record");
        let one = member("sda", "CMC-DYSK-1");
        let gone = leaves(&[(Some("sda"), "CMC-DYSK-1", "ONLINE"), (None, "CMC-DYSK-2", "UNAVAIL")]);
        pass(&db, &cell, vec![one.clone()], gone).await;
        assert_eq!(open_alerts(&db).len(), 1);

        let restarted = RwLock::new(State::new());
        // Before the pool is imported again nobody knows what it misses.
        let booting = PoolsRead { leaf_states: Some(HashMap::new()), ..PoolsRead::default() };
        pass(&db, &restarted, vec![one.clone()], booting).await;
        assert_eq!(open_alerts(&db).len(), 1, "held until the pool is back");
        let replaced = leaves(&[(Some("sda"), "CMC-DYSK-1", "ONLINE"), (Some("sdc"), "CMC-DYSK-5", "ONLINE")]);
        let listed = pass(&db, &restarted, vec![one, member("sdc", "CMC-DYSK-5")], replaced).await;
        assert_eq!(super::super::fleet::disk_counts(&listed), (0, 0));
        assert!(open_alerts(&db).is_empty());
    }

    /// An Elastic Array is told by the disks it recorded, not by a pool state.
    /// A member whose id drifted behind another controller is still there.
    #[test]
    fn an_array_misses_the_member_whose_id_and_device_are_both_gone() {
        use crate::tentanas::elastic::{BranchRow, ElasticArrayRow, ParityRow};
        let branch = |id: &str, name: &str| BranchRow {
            disk_id: id.into(),
            name: name.into(),
            device: format!("/dev/disk/by-id/{id}"),
            role: "data".into(),
        };
        let array = ElasticArrayRow {
            name: "zasoby".into(),
            branches: vec![branch("sn-A", "d1"), branch("sn-B", "d2"), branch("sn-C", "d3")],
            parity: vec![ParityRow { disk_id: "sn-P".into(), name: "p1".into(), device: "/dev/disk/by-id/sn-P".into(), index: 1 }],
            ..ElasticArrayRow::default()
        };
        let found = [member("sda", "A")];
        let lost = lost_members(&found, &[], &[array], |device| device.ends_with("sn-C"));
        let shown: Vec<NasDisk> = lost.into_iter().map(|m| missing_disk_of(m, &[], &found)).collect();
        let ids: Vec<(&str, &str)> = shown.iter().map(|d| (d.disk_id.as_str(), d.array_role.as_str())).collect();
        assert_eq!(ids, [("sn-B", "data"), ("sn-P", "parity")]);
        assert!(shown.iter().all(|d| d.health == "critical" && d.role == "array_member"));
    }

    /// The disk's grade and the pool card's count follow one rule for every
    /// state word `zpool status` prints.
    #[test]
    fn a_disk_is_never_better_than_its_pool_says() {
        for (word, errors, health) in [
            ("ONLINE", 0, "ok"),
            ("AVAIL", 0, "ok"),
            ("ONLINE", 3, "warning"),
            ("DEGRADED", 0, "warning"),
            ("OFFLINE", 0, "warning"),
            ("FAULTED", 9, "critical"),
            ("UNAVAIL", 0, "critical"),
            ("REMOVED", 0, "critical"),
            ("NOWE-SŁOWO", 0, "ok"),
        ] {
            let state = leaf_grading_state(word, errors);
            let grade = grade_disk_health("ok", "", &[], Some(state));
            assert_eq!(grade.health, health, "{word}");
            assert_eq!(leaf_severity(state).unwrap_or("ok"), health, "{word}");
            assert!(grade.reasons.iter().all(|r| disk_reason_sentence(r) != r.code), "{word}: {:?}", grade.reasons);
        }
        let failing = grade_disk_health("critical", "SMART overall status FAILED", &[], Some("offline"));
        assert_eq!(failing.health, "critical", "a milder pool state does not hide a failing drive");
    }

    #[test]
    fn a_pulled_disk_and_a_pool_that_lost_one_both_change_the_marks() {
        let root = std::env::temp_dir().join(format!("tentanas-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (block, pools) = (root.join("block"), root.join("zfs"));
        for dir in ["block/sda", "block/sdb", "block/zd0", "zfs/macierz"] {
            std::fs::create_dir_all(root.join(dir)).expect("dir");
        }
        std::fs::write(pools.join("arcstats"), "").expect("file");
        std::fs::write(pools.join("macierz/state"), "ONLINE\n").expect("state");
        let calm = storage_marks(&block, &pools);
        assert_eq!(calm, BTreeSet::from(["sda".to_string(), "sdb".into(), "macierz=ONLINE".into()]));
        std::fs::write(pools.join("macierz/state"), "DEGRADED\n").expect("state");
        assert_ne!(storage_marks(&block, &pools), calm);
        std::fs::remove_dir(block.join("sdb")).expect("pulled");
        assert!(!storage_marks(&block, &pools).contains("sdb"));
        std::fs::remove_dir_all(&root).expect("clean");
    }

    // ----- remote LUNs (MAJOR 27 F4) ------------------------------------------------
}
