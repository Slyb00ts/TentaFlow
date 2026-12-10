// =============================================================================
// File: tentanas-helper/src/elastic.rs - Elastic Array (plan-02 §5.3): the
// desired state of ONE mergerfs + SnapRAID array and the ordered list of
// privileged operations that makes the node serve it.
//
// The same deal `block.rs` makes, for the same reasons: the plan is DATA, it
// is rendered by one function, and both sides render it - core to show it
// before anything happens and to put it in the job log, the wrapper to carry
// it out. One renderer, so the preview and the action cannot disagree.
//
// THE TOPOLOGY IS LOAD-BEARING, and getting it wrong is the whole slice:
//
//   /mnt/<array>                      ONE mergerfs union, the only path a
//                                     share, a folder or a client ever names
//   /mnt/tentanas-branches/<array>/
//       cache/<disk>                  branch - new files are created HERE
//       data/<disk>                   branch - where the mover puts them
//       parity/<n>                    NOT a branch: it holds the parity FILE
//
// The cache is a BRANCH OF THE UNION, never a mount of its own. That is what
// makes the mover a move BETWEEN BRANCHES UNDER the union, invisible from
// outside: `/mnt/media/filmy/a.mkv` is the same path before and after,
// whichever disk holds the bytes. A design with the cache as a separate
// filesystem would change the client-visible path every time the mover ran,
// and every SMB/NFS share on it would break.
//
// WHY NEW FILES LAND ON THE CACHE, mechanically: mergerfs create policies are
// MOUNT-WIDE - there is no per-directory create policy, so "use cache: yes/no"
// per folder cannot be expressed to mergerfs at all. The per-folder policy is
// therefore a MOVER rule, not a mergerfs setting - see `MoverRules`.
//
// There are TWO mechanisms that put new files on the cache, and this file
// picks one of them:
//   * branch ORDER with a first-found policy. MEASURED (2026-09-06, mergerfs
//     2.42.0): `category.create=ff` put consecutive new files on the first
//     branch, consistently. So order alone is sufficient.
//   * branch MODE: mounting the data branches `=NC` ("no create") takes them
//     out of every create policy while leaving existing files writable, so
//     the cache is the only candidate whatever the policy is. UNVERIFIED -
//     the mode syntax and its meaning have not been measured.
// This file uses `=NC` because it keeps the admin's chosen create policy
// meaningful for the mover's own target choice instead of forcing `ff` on the
// whole union. That is a judgement made on an unmeasured mechanism, and it
// carries the ENOSPC question named at the end of this header.
//
// WHAT IS MEASURED AND WHAT IS NOT. A first measurement pass ran on
// 2026-09-06 against mergerfs 2.42.0 and snapraid 14.7 on a live node; every
// fact it established is marked MEASURED (2026-09-06) at the place it decides
// something. Everything else is still read out of the projects' documentation
// and is marked UNVERIFIED. `block.rs` earned its "MEASURED (obs. NN)" notes
// the same way; a claim in this file without one of the two markers is a
// claim nobody has checked, so do not add one.
//
// THE MOST DANGEROUS OPEN QUESTION, named here so it is not buried: whether
// `moveonenospc` can move a file onto a branch mounted `=NC`. The whole
// cache design below rests on `=NC`, and if a full cache cannot spill onto
// the data disks, a client's write FAILS with ENOSPC on an array that has
// terabytes free. Measure that before this ships.
// =============================================================================

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{component_ok, invalid, CatalogError, MOUNT_ROOT};

/// Where the branches of every array live. Deliberately NOT under
/// `FLEET_MOUNT_ROOT` (`/mnt/tentanas/`), which holds this node's mounts of
/// OTHER nodes' shares: an array called `media` and a remote share called
/// `media` would otherwise fight over one directory.
pub const BRANCH_ROOT: &str = "/mnt/tentanas-branches/";

/// The app-owned configuration directory. snapraid has no drop-in directory,
/// so the app takes a directory of its own rather than a share of
/// `/etc/snapraid.conf`: one file per array, all of it ours, nothing of
/// anybody else's in it.
pub const CONFIG_DIR: &str = "/etc/tentanas/";

/// SnapRAID supports six parity disks; the wizard offers two (§5.3). The limit
/// is here because it is the one the PLAN can honour - `parity_directive`
/// knows the spelling of exactly these two.
pub const MAX_PARITY: usize = 2;

/// snapraid's own name for the file that holds the block checksums. It is
/// written on every data branch, so a data disk carries the map of what it
/// should contain even if the node is gone.
pub const CONTENT_FILE: &str = "snapraid.content";

const SNAPRAID: &[&str] = &["/usr/bin/snapraid", "/usr/local/bin/snapraid", "/bin/snapraid"];
const MERGERFS: &[&str] = &["/usr/bin/mergerfs", "/usr/local/bin/mergerfs", "/bin/mergerfs"];
const MKFS_XFS: &[&str] = &["/usr/sbin/mkfs.xfs", "/sbin/mkfs.xfs", "/usr/bin/mkfs.xfs"];
const MKFS_EXT4: &[&str] = &["/usr/sbin/mkfs.ext4", "/sbin/mkfs.ext4", "/usr/bin/mkfs.ext4"];

/// The filesystems a data, cache or parity disk may carry. Both keep every
/// disk readable on its own - the property the danger zone promises when an
/// array is dissolved ("dane na dyskach XFS pozostają czytelne osobno").
pub const FILESYSTEMS: &[&str] = &["xfs", "ext4"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticOwner {
    pub org_id: String,
    pub addon_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticFilesystem {
    Xfs,
    Ext4,
}

impl ElasticFilesystem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Xfs => "xfs",
            Self::Ext4 => "ext4",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticDiskSpec {
    pub disk_id: String,
    pub wwn: Option<String>,
    pub serial: Option<String>,
    pub bytes: u64,
    pub expected_uuid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticCreateSpec {
    pub array_id: String,
    pub operation_id: String,
    pub owner: ElasticOwner,
    pub name: String,
    pub filesystem: ElasticFilesystem,
    pub data: Vec<ElasticDiskSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<ElasticDiskSpec>,
    pub parity: Vec<ElasticDiskSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticRole {
    Data(u16),
    Cache,
    Parity(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticStage {
    Prepared,
    Formatting,
    Mounting,
    SyncPending,
    Ready,
    NeedsAttention,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticDiskObservation {
    pub role: ElasticRole,
    pub kernel_name: Option<String>,
    pub device: Option<String>,
    pub observed_uuid: Option<String>,
    pub filesystem: Option<String>,
    pub device_present: Option<bool>,
    pub mounted: Option<bool>,
    pub size_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticServiceMode {
    Hold,
    Online,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticServiceState {
    pub mode: ElasticServiceMode,
    pub operation_id: String,
    pub pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticResult {
    pub array_id: String,
    pub operation_id: String,
    pub owner: ElasticOwner,
    pub stage: ElasticStage,
    pub disks: Vec<ElasticDiskObservation>,
    pub union_mounted: Option<bool>,
    pub service: Option<ElasticServiceState>,
    pub union_readonly: Option<bool>,
    pub sync_completed_at: Option<String>,
    pub detail: Option<String>,
    pub last_run: Option<ElasticSnapraidRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mover: Option<ElasticMoverRun>,
    /// Bytes the mover put on data branches after the last confirmed Sync;
    /// `Some` means parity is out of date. The core reads it as moved but
    /// unsynced bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_parity_bytes: Option<u64>,
    /// Explicit: parity does not cover everything the mover moved. The byte
    /// count above is informational; this flag is the verdict.
    #[serde(default)]
    pub parity_stale: bool,
    /// File records the mover could neither finish nor withdraw, oldest
    /// first: the closed history plus the running operation's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stuck_records: Vec<ElasticStuckRecord>,
    /// Stuck paths the mover still skips whose full record is no longer shown.
    #[serde(default)]
    pub stuck_hidden: u64,
    /// Stuck paths dropped from the skip set to make room for a newer one.
    /// Such a path is NO LONGER skipped: the mover may meet it again.
    ///
    /// DELIBERATELY not rendered anywhere yet (owner, 2026-09-12): this is the
    /// array's lifetime figure and it never decays, so showing it would be an
    /// alarm nobody can clear. The per-run count on `ElasticMoverRun` plus the
    /// system log is the contract until the admin-acknowledge view exists.
    #[serde(default)]
    pub stuck_evicted: u64,
    /// The array cannot be operated again in this boot: a recovery after a
    /// boot stopped part-way, and only the next boot retries it.
    #[serde(default)]
    pub restart_required: bool,
    /// Files a mover run left in two versions that both still exist: one
    /// under the file's path and one kept out of every share's sight. Each is
    /// data an admin has to look at. Measured on every observation made inside
    /// the array's namespace; empty when the branches could not be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<ElasticConflict>,
    /// Why the array stands in `NeedsAttention`, as the journal records it.
    /// `None` on a healthy array, and on a journal an older helper left in
    /// `NeedsAttention` without a cause (that one admits only a Restore).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<ElasticAttention>,
    /// An intent is recorded and its outcome not yet examined.
    #[serde(default)]
    pub operation_pending: bool,
    /// A mover run is open (not finished).
    #[serde(default)]
    pub transfer_open: bool,
    /// The data disk an add has written into the spec and not yet finished:
    /// what a resume would do next, and whether an undo is still possible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_add: Option<ElasticPendingAdd>,
    /// Set only on the answer to a request the helper REFUSED before it
    /// changed anything: the journal is exactly as it was, and `detail` says
    /// why in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<ElasticRefusal>,
}

impl ElasticResult {
    /// The facts the admission gates decide on, as this answer reports them.
    /// The same gates the helper enforces can then be asked by the core.
    pub fn admission(&self) -> ElasticAdmission<'_> {
        ElasticAdmission {
            stage: self.stage,
            pending: self.operation_pending,
            transfer_open: self.transfer_open,
            attention: self.attention.as_ref(),
        }
    }
}

/// The recorded cause of an array's `NeedsAttention`. Each cause admits
/// exactly the operations that resolve it, and only their success clears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticAttention {
    /// A Sync, Scrub or Fix finished with a failure the helper recorded.
    ParityRun { operation_id: String, kind: ElasticSnapraidKind },
    /// An add of this data disk grew the spec and has not finished.
    AddDisk {
        disk_id: String,
        /// DURABLE INTENT, written before the branch is appended to the live
        /// union: the disk may have joined the share. Once true the add goes
        /// forward only (`add_undo_admission`): nothing - a live read of the
        /// union included, which after a reboot finds no union at all - can
        /// prove what the branch received while it served.
        #[serde(default)]
        joined: bool,
    },
    /// Anything else: a failed Restore, a service Hold, a dissolve. Only a
    /// Restore is admitted.
    Other,
}

/// Why the helper refused a request without touching the array. Serialized
/// as the snake_case code, which is also the `detail` of a refused SnapRAID
/// run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticRefusal {
    /// An intent is pending, a mover run is open, or the array is between
    /// stages of another operation.
    OperationPending,
    /// The array needs attention for a cause only a Restore addresses, or
    /// for no recorded cause at all.
    AttentionOther,
    /// A Sync over a recorded Scrub or Fix fault without the admin's
    /// acknowledgement.
    FaultUnacknowledged,
    /// An add of a data disk is unfinished: only its resume or its undo may
    /// start.
    AttentionAddDisk,
    /// A disk add over a recorded parity fault.
    AttentionParityFault,
    /// The array itself is not ready for the request: formatting or its
    /// first Sync is unconfirmed, or its union is not published.
    PreconditionFailed,
    /// The disk is a member of this array in another role, or another array
    /// claims it or its name.
    DiskClaimed,
    /// An undo of an add whose disk may already have joined the share.
    AddJoined,
    /// The disk an undo would erase is not present on this node.
    DiskAbsent,
}

impl ElasticRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OperationPending => "operation_pending",
            Self::AttentionOther => "attention_other",
            Self::FaultUnacknowledged => "fault_unacknowledged",
            Self::AttentionAddDisk => "attention_add_disk",
            Self::AttentionParityFault => "attention_parity_fault",
            Self::PreconditionFailed => "precondition_failed",
            Self::DiskClaimed => "disk_claimed",
            Self::AddJoined => "add_joined",
            Self::DiskAbsent => "disk_absent",
        }
    }
}

/// The step a resumed add runs first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticAddStep {
    Format,
    Mount,
    /// Append the branch to the live union.
    Join,
    /// Rewrite the SnapRAID config and run the Sync that covers the disk.
    Sync,
}

/// An add the journal records as unfinished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticPendingAdd {
    pub disk_id: String,
    /// The branch the disk takes (`d3`, …).
    pub branch: String,
    /// The slot's filesystem is confirmed in the journal.
    pub formatted: bool,
    /// Live: the branch is mounted. `None` when it could not be read.
    pub mounted: Option<bool>,
    /// Live: the running union serves the branch. `None` when the union
    /// could not be read from here.
    pub in_union: Option<bool>,
    /// Durable: the add may have written the branch into the union.
    pub joined: bool,
    pub step: ElasticAddStep,
    /// Whether `ElasticAddDiskAbort` would be admitted now
    /// (`add_undo_admission`).
    pub undo_possible: bool,
}

/// What the admission gates decide on. Built from the journal inside the
/// helper, and from `ElasticResult::admission` anywhere else, so both sides
/// ask the very same function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElasticAdmission<'a> {
    pub stage: ElasticStage,
    pub pending: bool,
    pub transfer_open: bool,
    pub attention: Option<&'a ElasticAttention>,
}

/// Whether a Sync, Scrub or Fix may start (H3).
///
/// Nothing starts while an intent is pending or a mover run is open. A Ready
/// array admits everything. An array that needs attention admits only what
/// its recorded cause names: after a failed parity run a Scrub and a Fix
/// always, a Sync after a failed Sync, and a Sync over a Scrub or Fix fault
/// only with the admin's acknowledgement - measured (M3, rig11 2026-09-24),
/// such a Sync drops no UNCHANGED file from the content file and unchanged
/// files stay repairable; it drops the files deleted since the last Sync, as
/// every Sync does, and records the changed ones in their new state. No
/// cause, `Other` or
/// an unfinished add admit none of the three.
///
/// The acknowledgement is BOUND TO THE FAULT: it names the operation id of
/// the recorded cause the admin saw and confirmed. An acknowledgement of any
/// other run - an older fault, or one a queued request carried while a newer
/// Scrub recorded a new one - acknowledges nothing here.
pub fn maintenance_admission(
    facts: &ElasticAdmission<'_>,
    kind: &ElasticSnapraidKind,
    acknowledged_fault: Option<&str>,
) -> Result<(), ElasticRefusal> {
    if facts.pending || facts.transfer_open {
        return Err(ElasticRefusal::OperationPending);
    }
    match facts.stage {
        ElasticStage::Ready => Ok(()),
        ElasticStage::NeedsAttention => match facts.attention {
            None | Some(ElasticAttention::Other) => Err(ElasticRefusal::AttentionOther),
            Some(ElasticAttention::AddDisk { .. }) => Err(ElasticRefusal::AttentionAddDisk),
            Some(ElasticAttention::ParityRun { kind: fault, operation_id }) => match kind {
                ElasticSnapraidKind::Scrub | ElasticSnapraidKind::Fix { .. } => Ok(()),
                ElasticSnapraidKind::Sync
                    if *fault == ElasticSnapraidKind::Sync || acknowledged_fault == Some(operation_id.as_str()) =>
                {
                    Ok(())
                }
                ElasticSnapraidKind::Sync => Err(ElasticRefusal::FaultUnacknowledged),
            },
        },
        _ => Err(ElasticRefusal::OperationPending),
    }
}

/// How an admitted add proceeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElasticAddAdmission {
    /// A Ready array; the disk is new, or already the last slot of an add
    /// the core did not get to record (E9).
    Fresh,
    /// The unfinished add of this very disk.
    Resume,
}

/// Whether an add of `disk` may start (H9). `last_data` is the journal's last
/// data slot. An unfinished add admits only itself, down to the filesystem
/// UUID the slot was given; a pending intent is its own to settle then.
pub fn add_disk_admission(
    facts: &ElasticAdmission<'_>,
    last_data: Option<&ElasticDiskSpec>,
    disk: &ElasticDiskSpec,
) -> Result<ElasticAddAdmission, ElasticRefusal> {
    if facts.transfer_open {
        return Err(ElasticRefusal::OperationPending);
    }
    match facts.attention {
        Some(ElasticAttention::AddDisk { disk_id, .. }) => {
            if *disk_id == disk.disk_id && last_data == Some(disk) {
                Ok(ElasticAddAdmission::Resume)
            } else {
                Err(ElasticRefusal::AttentionAddDisk)
            }
        }
        Some(ElasticAttention::ParityRun { .. }) => Err(ElasticRefusal::AttentionParityFault),
        Some(ElasticAttention::Other) => Err(ElasticRefusal::AttentionOther),
        None if facts.pending => Err(ElasticRefusal::OperationPending),
        None if facts.stage == ElasticStage::Ready => Ok(ElasticAddAdmission::Fresh),
        None if facts.stage == ElasticStage::NeedsAttention => Err(ElasticRefusal::AttentionOther),
        None => Err(ElasticRefusal::OperationPending),
    }
}

/// Whether an unfinished add may be undone (H13, I4): the disk provably never
/// served a file, which only the JOURNAL can prove. `joined` is written
/// durably before the branch is appended to the live union, so
/// `joined == false` means no client could ever have reached the disk
/// through the share. Once `joined` is true the add goes forward only,
/// whatever a live read says: a union that is not mounted (after a reboot,
/// or when it failed) says nothing about the files the branch received
/// while it was. The live read may only ADD a refusal - a branch the running
/// union serves refuses even a journal that says it never joined.
pub fn add_undo_admission(joined: bool, in_union: Option<bool>) -> Result<(), ElasticRefusal> {
    if joined || in_union == Some(true) {
        return Err(ElasticRefusal::AddJoined);
    }
    Ok(())
}

/// One file a stuck mover record left in two versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticConflict {
    pub operation_id: String,
    /// The file's path relative to the array, as the stuck record keeps it.
    pub path: String,
    /// Where clients see the file: its path under the union.
    pub visible: String,
    /// Where the other version sits, on a branch no share exposes.
    pub kept: String,
}

/// Which snapraid operation a run records.
///
/// `Fix` carries the disk BECAUSE the run record has to name it: a repair is
/// scoped to one data disk (`snapraid fix -d <disk>`), and a history row
/// saying only "fix" would leave an operator unable to tell which disk was
/// rebuilt from parity. That is also why this enum is not `Copy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticSnapraidKind {
    Sync,
    Scrub,
    Fix { disk: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticSnapraidOutcome {
    Running,
    Succeeded,
    Failed,
    NeedsAttention,
    Refused,
    /// A Sync that ran to its end while files changed under it: snapraid
    /// skipped exactly the blocks of the files that changed or disappeared
    /// ("Unexpected attribute change", "Open ENOENT") and wrote parity for the
    /// rest. Parity stays marked out of date and those files wait for the next
    /// Sync; nothing about the array is wrong.
    Partial,
    /// A repair that wrote NOTHING: it ran to its end and recovered zero
    /// blocks. Measured (rig11, snapraid 13.0-1): `-e fix` with no scrub
    /// behind it reports `summary:error:0`, `error_recovered:0`,
    /// `summary:exit:ok` and "Everything OK" - a clean log for a repair that
    /// did not repair. It is NOT a success: the fault it was started for is
    /// still there, so the array keeps its state and its unresolved operation
    /// while the run says what it could not do.
    NothingRepaired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticSnapraidRun {
    pub operation_id: String,
    pub kind: ElasticSnapraidKind,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub outcome: ElasticSnapraidOutcome,
    pub exit_code: Option<i32>,
    pub total_blocks: Option<u64>,
    pub checked_blocks: Option<u64>,
    pub accessed_mb: Option<u64>,
    pub errors_file: Option<u64>,
    pub errors_io: Option<u64>,
    pub errors_data: Option<u64>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticSnapraidResult {
    pub state: ElasticResult,
    pub run: ElasticSnapraidRun,
}

/// What a disk replacement did: the array's state afterwards, the rebuild that
/// wrote the new disk from parity, and the Sync that recorded it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticReplaceResult {
    pub state: ElasticResult,
    /// The branch whose disk was replaced (`d1`, `d2`, …).
    pub branch: String,
    /// The identity now recorded for that slot.
    pub disk: ElasticDiskSpec,
    pub rebuild: ElasticSnapraidRun,
    pub sync: ElasticSnapraidRun,
}

/// What a dissolve released, and what it deliberately did not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticDissolveResult {
    pub array_id: String,
    pub operation_id: String,
    pub owner: ElasticOwner,
    pub name: String,
    /// Mountpoints this node no longer serves, the union first.
    pub released: Vec<String>,
    /// The journal, the snapraid config and the parity file stayed on the
    /// node, and so did every filesystem. It is ON THE WIRE rather than
    /// assumed by the caller because it is the promise the dialog makes: this
    /// is the one destructive array operation that is reversible, and the
    /// array import is what reverses it. A helper that ever stopped keeping
    /// them would have to say so here.
    pub data_kept: bool,
    /// The plan, rendered, for the job log.
    pub steps: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticMoverPhase {
    /// The run is recorded and has not walked the cache yet. An older helper
    /// wrote this phase as `holding` (the write that also entered its Hold); a
    /// journal it left in that phase must still load.
    #[serde(alias = "holding")]
    Announced,
    Moving,
    Syncing,
    NeedsAttention,
    Complete,
}

/// Why one file stayed on the cache: `Skipped` by rule (another process held
/// it open), `Refused` because moving it is unsupported or unsafe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticMoverIssueKind {
    Skipped,
    Refused,
    /// Needs the admin: a source removed by identity after a read error, or
    /// a record that could be neither finished nor withdrawn.
    Attention,
}

/// One file the mover left behind, by path. The list is bounded; the counters
/// of `ElasticMoverRun` stay exact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticMoverIssue {
    pub path: String,
    pub kind: ElasticMoverIssueKind,
    pub reason: String,
}

/// An inode pin as a stuck record keeps it. `size` and `sha256` are absent
/// for a temporary whose copy was never confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticFilePin {
    pub device: u64,
    pub inode: u64,
    pub size: Option<u64>,
    pub sha256: Option<String>,
}

/// A file record the mover could neither finish nor withdraw. Both copies
/// stay on disk: the helper never deletes anything for it, and every later
/// run leaves its path on the cache. Nothing clears one yet; an admin
/// acknowledgement is a later command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticStuckRecord {
    pub operation_id: String,
    /// Relative path on the cache and on `target`, bounded for display.
    pub path: String,
    /// SHA-256 of the exact path: what later runs match on.
    pub path_sha256: String,
    /// The data branch (`d1`...) the record was moving to.
    pub target: Option<String>,
    /// The temporary name on `target`, when the record had one.
    pub temporary: Option<String>,
    pub source: ElasticFilePin,
    pub temporary_copy: Option<ElasticFilePin>,
    pub destination: Option<ElasticFilePin>,
    pub reason: String,
    /// Whether the mover still skips this path. A record whose digest was
    /// evicted from the skip set is still shown, but nothing keeps a later
    /// run off its path any more. Derived on every read, so it costs the
    /// journal nothing while it is true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticMoverRun {
    pub operation_id: String,
    pub resume_operation_id: String,
    pub phase: ElasticMoverPhase,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub moved_files: u64,
    pub moved_bytes: u64,
    pub skipped_files: u64,
    pub skipped_bytes: u64,
    pub refused_files: u64,
    pub issues: Vec<ElasticMoverIssue>,
    pub counts_known: bool,
    pub detail: Option<String>,
    pub coupled_sync: Option<ElasticSnapraidRun>,
    /// Every stuck record of the array, this run's included, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stuck_records: Vec<ElasticStuckRecord>,
    /// Stuck paths the mover still skips whose full record is no longer shown.
    #[serde(default)]
    pub stuck_hidden: u64,
    /// Stuck paths dropped from the skip set to make room for a newer one.
    /// Such a path is NO LONGER skipped: the mover may meet it again.
    #[serde(default)]
    pub stuck_evicted: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticMoverResult {
    pub state: ElasticResult,
    pub run: ElasticMoverRun,
}

/// The cache as a mover run would see it at this moment, measured without
/// moving anything (`ElasticCacheAge`).
///
/// `due_*` is what a run started now would move: every eager-folder file and
/// every other file at least `min_age_secs` old, minus the files a run skips
/// (open, or on a stuck record's path). `held_files` is that skipped part, so
/// the core can tell "nothing is old enough" from "old files are there and a
/// run could not touch them" without starting a run to find out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticCacheAge {
    pub due_files: u64,
    pub due_bytes: u64,
    pub held_files: u64,
    /// How long, in whole seconds, the OLDEST file outside pinned folders has
    /// been on the cache by its mtime, whether or not a run could move it.
    /// `None` = there is no such file.
    pub oldest_secs: Option<u64>,
}

/// The most folders one usage measurement names - the core's own bound on
/// the folders one array publishes (`FOLDERS_MAX_ROWS`).
pub const USAGE_FOLDERS_MAX: usize = 256;

/// Entries one usage measurement may visit, over every folder and branch.
///
/// MEASURED (2026-09-25, XFS on NVMe, 303 031 entries in 3 000 directories):
/// 0.27-0.49 s warm, 0.9-1.6 µs per entry - the same as `du -s`. At that rate
/// this cap is 5-10 s of a warm walk; its real job is to bound the memory the
/// walk holds (one open directory's names per level, and the inodes of every
/// file with more than one link). Names are charged as each directory is
/// read (`folder_usage::list`), so one huge directory is bounded too.
pub const USAGE_ENTRY_LIMIT: u64 = 5_000_000;

/// The wall-clock bound of one usage measurement. A cold walk of HDD branches
/// costs a seek per directory and per inode cluster instead of a microsecond
/// per entry, and that is the case the deadline exists for: past it, every
/// folder not yet finished answers "too large to measure" rather than a sum
/// of whatever was read by then. The walk holds no Elastic lock (see
/// `probe_folder_usage`), so this bounds I/O load, not anybody's wait.
pub const USAGE_DEADLINE_SECS: u64 = 5 * 60;

/// Why a folder has no figure in an `ElasticFolderUsage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElasticFolderGap {
    /// The entry budget or the deadline ran out before the folder was counted.
    OverBudget,
    /// An entry under the folder could not be read.
    Unreadable,
    /// A data or cache branch was not mounted, so its share of every folder
    /// is unknown.
    NotMounted,
}

/// One folder of an `ElasticFolderUsage`: its bytes, or why there are none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticFolderBytes {
    pub name: String,
    /// Allocated bytes over every data and cache branch. `None` exactly when
    /// `gap` says why.
    pub bytes: Option<u64>,
    pub gap: Option<ElasticFolderGap>,
}

/// Every folder the core named, in the order it named them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticFolderUsage {
    pub folders: Vec<ElasticFolderBytes>,
}

/// A usage request names top-level folders of the union: each one directory
/// name, bounded, unique.
pub fn validate_usage_folders(folders: &[String]) -> Result<(), CatalogError> {
    if folders.is_empty() || folders.len() > USAGE_FOLDERS_MAX {
        return Err(invalid(format!("folder usage names 1..={USAGE_FOLDERS_MAX} folders")));
    }
    let mut seen = std::collections::BTreeSet::new();
    for folder in folders {
        if folder.is_empty()
            || folder.len() > 255
            || folder == "."
            || folder == ".."
            || folder.contains('/')
            || folder.chars().any(char::is_control)
        {
            return Err(invalid("a usage folder must be one directory name"));
        }
        if !seen.insert(folder.as_str()) {
            return Err(invalid("a usage folder is named twice"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticClaim {
    pub disk_id: String,
    pub wwn: Option<String>,
    pub serial: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticClaimsResult {
    pub name_claimed: Option<bool>,
    pub namespace_clear: Option<bool>,
    pub disks: Vec<ElasticClaim>,
}

/// One signature `wipefs` reports on a device: what it is, where it sits, and
/// the label and UUID that say WHICH filesystem it is rather than merely what
/// kind. Reported before the erase and again after it, so the result can
/// prove the medium came back blank instead of assuming it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct WipedSignature {
    /// `wipefs`' `type`: 'xfs', 'ext4', 'gpt', 'zfs_member', 'linux_raid_member'…
    pub kind: String,
    /// Byte offset on the device, as `wipefs` prints it.
    pub offset: String,
    pub label: Option<String>,
    pub uuid: Option<String>,
}

/// The outcome of clearing one disk. Only ever produced for a disk that came
/// back blank: the erase is verified by re-reading the device, and signatures
/// still there make the operation fail rather than qualify its result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DiskWipeResult {
    pub device: String,
    /// Signatures the device carried when the exclusive open succeeded - what
    /// this operation removed.
    pub removed: Vec<WipedSignature>,
    /// The Elastic Array whose journal was dropped to release this disk's
    /// claim, when the request acknowledged one. That array can no longer be
    /// taken back by an import.
    pub journal_released: Option<String>,
    /// The privileged sequence as it ran, for the job log.
    pub steps: Vec<String>,
}

/// One journal this node holds, as an import scan reads it.
///
/// The journals live under `/var/lib/tentanas`, which is `0700 root`, so an
/// unprivileged core cannot read them at all - this is the only way it learns
/// that an array exists whose database record it has lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticJournalEntry {
    /// The persisted intention, owner included - the owner the journal was
    /// written with, which is precisely what an import may have to change.
    pub spec: ElasticCreateSpec,
    /// Whether the union is published on the host right now: the array is
    /// serving even though nothing in the product can reach it. `None` when
    /// the mount table could not be read - unknown, never "not mounted".
    pub union_mounted: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticJournalsResult {
    pub arrays: Vec<ElasticJournalEntry>,
    /// Journals that cannot be operated: every command that loads one fails.
    /// A journal whose spec could still be read is ALSO listed in `arrays`
    /// (it claims its disks and its name); one nothing could be read from is
    /// only here. Either way the import scan shows it with the reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<ElasticUnreadableJournal>,
}

/// A journal file the helper cannot load, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElasticUnreadableJournal {
    /// The file's name: the array id it was written for.
    pub array_id: String,
    pub reason: String,
}

/// How the helper refuses a command because another Elastic command holds the
/// node or the array lock. It is the first thing a command does, before it
/// reads a device or writes a journal, so a refusal carrying it proves nothing
/// ran - the core closes such an operation as merely failed.
pub const ELASTIC_BUSY: &str = "Elastic busy:";

/// Whether the helper runs `command` for a private array whose journal was
/// written in an earlier boot. Only these two bring an array back; every
/// other command is refused until one of them has run in this boot, so a job
/// that must work after a reboot - the startup Restore - may send nothing else
/// first. The helper's own admission check is this function.
pub fn runs_after_a_boot(command: &crate::HelperCommand) -> bool {
    matches!(
        command,
        crate::HelperCommand::ElasticRestore { .. }
            | crate::HelperCommand::ElasticResume { .. }
            // An array whose data disk is gone cannot be restored at all until
            // the disk is replaced, so the replacement is one of the commands
            // that brings an array back after a boot. It runs a Restore of its
            // own, once the replacement is formatted.
            | crate::HelperCommand::ElasticReplaceDisk { .. }
    )
}

pub fn validate_elastic_uuid(value: &str) -> Result<(), CatalogError> {
    if value.len() != 36
        || !value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
        || value == "00000000-0000-0000-0000-000000000000"
    {
        return Err(invalid("invalid Elastic UUID"));
    }
    Ok(())
}

fn identity_text(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.trim() == value
        && !value.chars().any(char::is_control)
}

/// The same rule as an owner field or a disk identity inside a spec, for the
/// disk identities that arrive OUTSIDE one - the WWN and serial a wipe
/// carries so the privileged side can re-resolve the device it was told about.
pub fn validate_identity_text(value: &str) -> Result<(), CatalogError> {
    if identity_text(value) {
        Ok(())
    } else {
        Err(invalid("invalid device identity"))
    }
}

impl ElasticOwner {
    pub fn validate(&self) -> Result<(), CatalogError> {
        if !identity_text(&self.org_id) || !identity_text(&self.addon_id) {
            return Err(invalid("invalid Elastic owner"));
        }
        Ok(())
    }
}

impl ElasticCreateSpec {
    pub fn validate(&self) -> Result<(), CatalogError> {
        validate_elastic_uuid(&self.array_id)?;
        validate_elastic_uuid(&self.operation_id)?;
        self.owner.validate()?;
        validate_array_name(&self.name)?;
        if matches!(self.name.as_str(), "tentanas" | "tentanas-branches") {
            return Err(invalid("the name takes a fixed mount path of the app"));
        }
        if self.data.is_empty() || self.data.len() + usize::from(self.cache.is_some()) + self.parity.len() > 32 || self.parity.len() > 2 {
            return Err(invalid("Elastic needs data disks, at most 2 parity disks and 32 devices in all"));
        }
        let disks: Vec<_> = self.data.iter().chain(self.cache.iter()).chain(&self.parity).collect();
        for (i, disk) in disks.iter().enumerate() {
            validate_elastic_uuid(&disk.expected_uuid)?;
            if !identity_text(&disk.disk_id) || disk.bytes == 0
                || (disk.wwn.is_none() && disk.serial.is_none())
                || disk.wwn.as_deref().is_some_and(|s| !identity_text(s))
                || disk.serial.as_deref().is_some_and(|s| !identity_text(s))
            {
                return Err(invalid("incomplete Elastic disk identity"));
            }
            for previous in &disks[..i] {
                if disk.disk_id == previous.disk_id || disk.expected_uuid == previous.expected_uuid
                    || disk.wwn.as_ref().is_some_and(|v| previous.wwn.as_ref() == Some(v))
                    || disk.serial.as_ref().is_some_and(|v| previous.serial.as_ref() == Some(v))
                {
                    return Err(invalid("repeated Elastic disk identity"));
                }
            }
        }
        let largest = self.data.iter().map(|disk| disk.bytes).max().unwrap_or(0);
        if self.parity.iter().any(|disk| disk.bytes < largest) {
            return Err(invalid("parity is smaller than the largest data disk"));
        }
        let encoded = serde_json::to_vec(self).map_err(|e| invalid(e.to_string()))?;
        if encoded.len() > 15 * 1024 {
            return Err(invalid("Elastic specification too large"));
        }
        Ok(())
    }
}

/// mergerfs create policies the wizard offers. `mfs` (most free space) is the
/// default §5.3 names.
///
/// MEASURED (2026-09-06, mergerfs 2.42.0): these seven names are exactly the
/// ones the running binary ACCEPTS on `category.create`. The list used to
/// carry `lus`, which this build does not know, and lacked `lfs` and
/// `msplfs`, which it does - so the wizard offered one policy that would have
/// failed the mount and hid two that work.
///
/// Two behaviours of the policies themselves were measured and both matter to
/// the mover:
///   * `ff` puts consecutive new files on the FIRST branch, consistently. So
///     "new files land on the cache" is obtainable from branch ORDER alone,
///     without branch modes - see `ElasticSpec::branch_specs`.
///   * `mfs` with equal free space on every branch is DETERMINISTIC, not
///     random: three files in a row all landed on the LAST branch. A model
///     that expected it to spread writes across equal disks would be wrong.
pub const CREATE_POLICIES: &[&str] =
    &["mfs", "epmfs", "ff", "lfs", "epff", "rand", "msplfs"];

// =============================================================================
// Paths
// =============================================================================

/// The union mountpoint: the same namespace ZFS pools live in, because n05
/// lists an Elastic Array as one row next to them and a share must not have to
/// know which kind of pool it sits on.
pub fn union_path(array: &str) -> String {
    format!("{MOUNT_ROOT}{array}")
}

pub fn branch_root(array: &str) -> String {
    format!("{BRANCH_ROOT}{array}")
}

pub fn data_branch_path(array: &str, disk: &str) -> String {
    format!("{BRANCH_ROOT}{array}/data/{disk}")
}

pub fn cache_branch_path(array: &str, disk: &str) -> String {
    format!("{BRANCH_ROOT}{array}/cache/{disk}")
}

/// A parity disk is mounted like the others but is NOT a branch of the union:
/// snapraid writes one big file on it, and a union that could hand that file
/// to a client would let a share delete the array's own protection.
pub fn parity_mount_path(array: &str, index: u8) -> String {
    format!("{BRANCH_ROOT}{array}/parity/{index}")
}

/// snapraid names the first parity file `snapraid.parity` and the second
/// `snapraid.2-parity`; the directive that points at them differs the same way
/// (`parity` / `2-parity`), which is why both are derived from the index here
/// rather than spelled out twice.
pub fn parity_file_path(array: &str, index: u8) -> String {
    let name = if index <= 1 {
        "snapraid.parity".to_string()
    } else {
        format!("snapraid.{index}-parity")
    };
    format!("{}/{name}", parity_mount_path(array, index))
}

pub fn config_path(array: &str) -> String {
    format!("{CONFIG_DIR}snapraid-{array}.conf")
}

/// Whether a path is INSIDE the branch tree rather than on the union.
///
/// It exists for the share layer to call, and the reason is the §3.4 trap in
/// its sharpest form: a share exported from `/mnt/tentanas-branches/media/data/sdg`
/// would show a client one disk of the array instead of the array, would write
/// past the mover's back, and - once the mover moved a file off that disk -
/// would make the file vanish from the client's view while the union still had
/// it. A share on an Elastic Array must name the union path.
pub fn is_branch_path(path: &str) -> bool {
    path.starts_with(BRANCH_ROOT)
}

/// Every role a persisted intention carries, data first, then the cache, then
/// parity - the order the create plan builds them in.
pub fn roles(spec: &ElasticCreateSpec) -> Vec<ElasticRole> {
    (1..=spec.data.len())
        .map(|i| ElasticRole::Data(i as u16))
        .chain(spec.cache.as_ref().map(|_| ElasticRole::Cache))
        .chain((1..=spec.parity.len()).map(|i| ElasticRole::Parity(i as u8)))
        .collect()
}

/// Where one role of a persisted intention is mounted.
///
/// THE one place that turns a slot into the `d1` / `c1` / `p1` branch name, so
/// the executor, the observation and the dissolve cannot disagree about which
/// directory a disk lives under. A second copy of this mapping would let a
/// dissolve unmount a path no branch was ever mounted at and report success.
pub fn mount_path(spec: &ElasticCreateSpec, role: ElasticRole) -> String {
    match role {
        ElasticRole::Data(i) => data_branch_path(&spec.name, &format!("d{i}")),
        ElasticRole::Cache => cache_branch_path(&spec.name, "c1"),
        ElasticRole::Parity(i) => parity_mount_path(&spec.name, i),
    }
}

/// The branch name of one data slot, as `snapraid fix -d` and the repair
/// request name it.
pub fn data_branch_name(slot: usize) -> String {
    format!("d{slot}")
}

/// A data-disk name arriving from outside - a repair request naming the disk
/// to rebuild. It is spliced into a snapraid argv, so it is held to the shape
/// `layout_with` produces and nothing wider.
pub fn validate_data_branch_name(disk: &str) -> Result<(), CatalogError> {
    let ok = (2..=6).contains(&disk.len())
        && disk.starts_with('d')
        && disk[1..].bytes().all(|b| b.is_ascii_digit())
        && disk[1..] != *"0";
    if ok {
        Ok(())
    } else {
        Err(invalid(format!("data disk name '{disk}'")))
    }
}

// =============================================================================
// Desired state
// =============================================================================

/// One data or cache disk of the array.
///
/// `device` is what mkfs and mount are pointed at. `disk` is the kernel name
/// (`sdg`) and is what names the branch directory and the snapraid data entry,
/// so the config file stays readable by a human standing in front of the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Branch {
    pub disk: String,
    pub device: String,
}

/// One parity disk. `index` is 1-based and decides both the directive and the
/// file name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ParityDisk {
    pub index: u8,
    pub disk: String,
    pub device: String,
}

/// Every mergerfs option this app sets on the union.
///
/// Taken apart with NO `..` rest pattern in `mergerfs_options`, for the reason
/// `block::host_object_attrs` is: a field added here must be classified - into
/// the mount options or explicitly out of them - before the crate compiles
/// again. A setting that lands in the struct, reaches the UI and never reaches
/// the mount is the exact defect that guard exists for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergerfsOptions {
    /// One of `CREATE_POLICIES`. With a cache branch present it only ever
    /// chooses among the data branches (they are `=NC`), which is where it
    /// decides which disk the mover fills next.
    pub create_policy: String,
    /// mergerfs `minfreespace`: a branch with less than this is skipped by the
    /// create policy. A size with a unit suffix, as mergerfs spells it.
    /// UNVERIFIED, including whether the percentage form this validator
    /// accepts is understood by the binary.
    pub min_free_space: String,
    /// mergerfs `moveonenospc`: when a write hits ENOSPC, move the open file
    /// to another branch and carry on instead of failing the client's write.
    pub move_on_enospc: bool,
    /// mergerfs `cache.files`. UNVERIFIED which value this array wants and
    /// UNVERIFIED that `off` is accepted by this build; `off` is mergerfs'
    /// own documented default and the one that cannot show a client stale
    /// contents after the mover moved a file underneath it.
    pub cache_files: String,
    /// FUSE `allow_other`. Required: smbd and nfsd run as other users and
    /// would otherwise get EACCES on the whole union.
    pub allow_other: bool,
    /// mergerfs `func.getattr=newest`. UNVERIFIED, and it matters here: during
    /// a mover run one file exists on two branches for a moment, and `newest`
    /// is what decides which one a `stat` reports.
    ///
    /// What IS measured about that moment (2026-09-06, mergerfs 2.42.0) is
    /// the outcome an admin cares about: moving a file from one branch to
    /// another underneath a LIVE union does not disturb the union path - the
    /// same path went on reading the same contents across the move. That is
    /// the §5.3 foundation, confirmed.
    pub getattr_newest: bool,
}

impl Default for MergerfsOptions {
    fn default() -> Self {
        Self {
            create_policy: "mfs".to_string(),
            min_free_space: "20G".to_string(),
            move_on_enospc: true,
            cache_files: "off".to_string(),
            allow_other: true,
            getattr_newest: true,
        }
    }
}

/// Everything this app puts in - or deliberately keeps out of - the array's
/// snapraid config.
///
/// Same no-`..` destructuring rule as `MergerfsOptions`, and here it has
/// already earned its keep twice over: `scrub_percent` and
/// `scrub_older_than_days` are NOT config directives, they are arguments of
/// `snapraid scrub`. A field added to this struct has to be classified into
/// one of those two places, and `snapraid_directives` is where that decision
/// is written down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapraidOptions {
    /// `blocksize` in KiB. snapraid's own default is 256.
    pub block_size_kib: u32,
    /// `autosave` in GiB: how much a long sync may process before it writes
    /// the content file, so an interrupted sync does not start from zero.
    pub autosave_gib: u32,
    /// `exclude` patterns. The defaults are the ones snapraid's own manual
    /// recommends; an admin may add to them.
    pub excludes: Vec<String>,
    /// `nohidden`.
    pub nohidden: bool,
    /// `snapraid scrub -p <percent>` - an ARGUMENT, never a directive.
    pub scrub_percent: u8,
    /// `snapraid scrub -o <days>` - an ARGUMENT, never a directive.
    pub scrub_older_than_days: u32,
}

impl Default for SnapraidOptions {
    fn default() -> Self {
        Self {
            block_size_kib: 256,
            autosave_gib: 500,
            excludes: default_excludes(),
            nohidden: false,
            scrub_percent: 8,
            scrub_older_than_days: 10,
        }
    }
}

/// What snapraid must not try to protect: directories no filesystem owns and
/// files that are recreated rather than restored. Leaving `lost+found` in
/// makes every fsck a parity change.
pub fn default_excludes() -> Vec<String> {
    vec![
        "/lost+found/".to_string(),
        "/tmp/".to_string(),
        "*.unrecoverable".to_string(),
        ".AppleDouble".to_string(),
        "._AppleDouble".to_string(),
        ".DS_Store".to_string(),
    ]
}

/// The whole desired state of one array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ElasticSpec {
    pub name: String,
    /// One of `FILESYSTEMS`, for the data and cache disks.
    pub filesystem: String,
    pub data: Vec<Branch>,
    pub cache: Vec<Branch>,
    pub parity: Vec<ParityDisk>,
    pub mergerfs: MergerfsOptions,
    pub snapraid: SnapraidOptions,
}

impl ElasticSpec {
    pub fn union_path(&self) -> String {
        union_path(&self.name)
    }

    pub fn config_path(&self) -> String {
        config_path(&self.name)
    }

    /// Whether this array has parity at all. An array with none is legal
    /// (§5.3 allows 0 parity disks) and gets NO snapraid config and NO sync
    /// step - writing a config with no `parity` line would produce a file
    /// snapraid refuses on every run.
    pub fn has_parity(&self) -> bool {
        !self.parity.is_empty()
    }

    /// The branch list in mount order, cache FIRST.
    ///
    /// Order is not cosmetic: `ff`-family create policies take the first
    /// branch that fits, and the mover reads the same order to know which way
    /// "down" is.
    pub fn branch_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .cache
            .iter()
            .map(|b| cache_branch_path(&self.name, &b.disk))
            .collect();
        out.extend(self.data.iter().map(|b| data_branch_path(&self.name, &b.disk)));
        out
    }

    /// The mode every DATA branch of this array is mounted with.
    ///
    /// ONE function, called by `branch_specs` (the mount) and by
    /// `plan_add_data_disk` (the online add), because the two used to decide
    /// it separately and the second one did not decide it at all. A disk
    /// added to a live union went in with no mode - i.e. `RW` - while every
    /// other data branch was `NC`, so the empty new disk won `mfs` on
    /// practically every write and NEW FILES SILENTLY STOPPED GOING TO THE
    /// CACHE. After the next reboot `plan_mount` mounted the same disk `NC`
    /// again, so the array behaved one way before a restart and another after
    /// it. The knock-on was worse than the cause: those writes landed on data
    /// disks outside the last sync, while `protection()` only counts the
    /// cache - so the array reported itself protected over unsynced files.
    pub fn data_branch_mode(&self) -> &'static str {
        if self.cache.is_empty() {
            "RW"
        } else {
            "NC"
        }
    }

    /// The mergerfs branch entry for one data disk of this array, mode
    /// included. The online add sends exactly this string.
    pub fn data_branch_spec(&self, disk: &str) -> String {
        format!(
            "{}={}",
            data_branch_path(&self.name, disk),
            self.data_branch_mode()
        )
    }

    /// The same list with the mergerfs branch MODE appended to each.
    ///
    /// `=NC` on the data branches when a cache exists is what makes new files
    /// land on the cache - see the file header for why this mechanism was
    /// picked over branch order, and for the ENOSPC question it leaves open.
    /// Without a cache every data branch is `=RW` and the create policy
    /// chooses among them.
    ///
    /// The ORDER is measured to matter even so. MEASURED (2026-09-06,
    /// mergerfs 2.42.0): `ff` takes the first branch and `mfs` takes the last
    /// one when free space is equal, both deterministically - so the cache
    /// coming first is what makes an `ff` array behave like a cached array
    /// even if `=NC` turns out to mean something else than assumed.
    pub fn branch_specs(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .cache
            .iter()
            .map(|b| format!("{}=RW", cache_branch_path(&self.name, &b.disk)))
            .collect();
        out.extend(self.data.iter().map(|b| self.data_branch_spec(&b.disk)));
        out
    }
}

// =============================================================================
// The plan
// =============================================================================

/// One privileged operation. Everything an Elastic Array needs fits in these
/// verbs, which is what lets a whole create - three disks wiped, three
/// filesystems made, a union mounted and a first sync started - be shown to an
/// admin before a single byte moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElasticStep {
    /// A line for the log and nothing else. It is how a plan says why it did
    /// NOT do something - a coupled sync that is switched off, an array with
    /// no parity - instead of leaving a silence that reads as "nothing to do".
    Note(String),
    /// Create a directory (parents included). Idempotent.
    Mkdir { path: String },
    /// DESTRUCTIVE: makes a filesystem, wiping whatever the disk held. The one
    /// step in this plan that loses data, which is why `wiped_devices` exists
    /// and why the wizard's red button counts its output rather than the
    /// disks the admin ticked.
    Mkfs {
        /// Absolute path of the mkfs binary. Resolved by `Tools`, never left
        /// to `PATH` - the wrapper runs as root with a sanitized environment
        /// and a relative program name there is a different program.
        program: String,
        device: String,
        filesystem: String,
        label: String,
    },
    /// Mount one branch, parity disk included.
    Mount {
        source: String,
        mountpoint: String,
        filesystem: String,
        options: Vec<String>,
    },
    /// Mount the union over the branches. Separate from `Mount` because its
    /// source is a branch LIST and its options are mergerfs', not a
    /// filesystem's.
    MergerfsMount {
        program: String,
        branches: Vec<String>,
        mountpoint: String,
        options: Vec<String>,
    },
    Unmount { mountpoint: String },
    /// Add one branch to a union that is ALREADY MOUNTED, without taking it
    /// down.
    ///
    /// MEASURED (2026-09-06, mergerfs 2.42.0):
    /// `setfattr -n user.mergerfs.srcmounts -v "+<path>" <union>` succeeds on
    /// a live mount. That turns §5.3's headline - "add one disk at any
    /// moment" - from a remount into a genuinely online operation, and it is
    /// why `plan_add_data_disk` contains no `Unmount`: clients keep their
    /// handles and the shares never blink.
    ///
    /// The value is the leading `+` plus the branch path; `render` shows the
    /// whole xattr write, because "a branch was added to a live union" is the
    /// line an admin looks for when the new disk does not appear.
    AddBranch {
        union: String,
        branch: String,
    },
    /// Replace a file the app owns. `secret` is `false` for everything this
    /// module writes today - a snapraid config holds no credential - and the
    /// flag exists so that if one ever does, the redaction is in the ONLY
    /// renderer there is rather than in whichever caller remembered.
    WriteFile {
        path: String,
        content: String,
        secret: bool,
    },
    /// Move files from the cache branches down onto the data branches.
    ///
    /// Its own verb rather than a shell line, because it is not one: it is a
    /// walk that has to skip open and locked files, honour an age rule and a
    /// free-space rule, and report what it SKIPPED. Having it in the plan is
    /// what makes the coupled job - mover, then `snapraid sync`, one sequence
    /// - inspectable as one thing.
    MoveFiles {
        from: Vec<String>,
        to: Vec<String>,
        rules: MoverRules,
    },
    /// Run one allowlisted program with a fully built argv. No shell.
    Run { program: String, args: Vec<String> },
}

/// When the mover may move a file, and what it must leave alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MoverRules {
    /// Move nothing younger than this. 0 = no age limit. Fresh files staying
    /// on the cache is the point of having one.
    pub min_age_secs: u64,
    /// A trigger only: the core's scheduler starts a run outside the schedule
    /// when the cache has less free space than this. A run itself moves every
    /// aged file; the helper validates this value and never gates on it.
    pub min_free_pct: u8,
    /// Folders whose files are never moved down ("use cache: only"). Names are
    /// relative to the union root.
    pub pinned_folders: Vec<String>,
    /// Folders whose files are moved down on the first run whatever their age
    /// ("use cache: no"). mergerfs cannot keep them off the cache in the first
    /// place - see the file header - so this is where that policy lives.
    pub eager_folders: Vec<String>,
    /// A file another process holds open is SKIPPED and reported, never moved
    /// underneath it. §5.3, and it is why a run reports `skipped` instead of
    /// claiming it moved everything.
    ///
    /// MEASURED (2026-09-06, mergerfs 2.42.0), and it CORRECTS the reason
    /// this rule was written for. An already-open file descriptor SURVIVES
    /// the move - it holds the branch's inode, and reads through it keep
    /// working - so the danger is not that a reader breaks. It is WRITE
    /// SEMANTICS: a process that still holds the old inode goes on appending
    /// to a file the mover has already copied away, and everything it writes
    /// after the copy is lost when the old copy is unlinked. Silent data loss
    /// on exactly the file somebody was busy with, which is why this is not
    /// negotiable rather than merely polite.
    pub skip_open_files: bool,
}

/// The JSON cost of a text, which is what the journal actually pays for it.
pub(crate) fn json_size(value: &str) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |encoded| encoded.len())
}

/// The folder rules travel in the helper journal with every mover run;
/// together they stay far below its read limit.
const MOVER_FOLDER_LIMIT: usize = 128;
const MOVER_FOLDER_BYTES: usize = 16 * 1024;

fn mover_folder_valid(folder: &str) -> bool {
    !folder.is_empty()
        && folder.len() <= 4096
        && !folder.chars().any(char::is_control)
        && !folder
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
}

impl MoverRules {
    pub fn validate(&self) -> Result<(), CatalogError> {
        if self.min_free_pct > 100 {
            return Err(invalid(format!("minimum free space {}% is outside 0..=100", self.min_free_pct)));
        }
        if self.pinned_folders.len() + self.eager_folders.len() > MOVER_FOLDER_LIMIT
            // Bounded as the journal stores them: escaped, a byte can cost two.
            || self
                .pinned_folders
                .iter()
                .chain(&self.eager_folders)
                .map(|folder| json_size(folder))
                .sum::<usize>()
                > MOVER_FOLDER_BYTES
        {
            return Err(invalid("mover folder rules exceed their bound"));
        }
        if !self.pinned_folders.iter().all(|folder| mover_folder_valid(folder)) {
            return Err(invalid("pinned folder must be a bounded relative path"));
        }
        if !self.eager_folders.iter().all(|folder| mover_folder_valid(folder)) {
            return Err(invalid("eager folder must be a bounded relative path"));
        }
        if self.pinned_folders.iter().any(|folder| self.eager_folders.iter().any(|other| folder == other)) {
            return Err(invalid("pinned and eager folders overlap"));
        }
        Ok(())
    }
}

impl ElasticStep {
    /// Whether this step destroys data. Exactly `Mkfs` today.
    pub fn is_destructive(&self) -> bool {
        matches!(self, Self::Mkfs { .. })
    }

    /// The path or device the step acts on - what an error message names.
    /// `Note` acts on nothing and says so rather than returning its prose.
    pub fn subject(&self) -> &str {
        match self {
            Self::Note(_) => "",
            Self::Mkdir { path } => path,
            Self::Mkfs { device, .. } => device,
            Self::Mount { mountpoint, .. } => mountpoint,
            Self::MergerfsMount { mountpoint, .. } => mountpoint,
            Self::Unmount { mountpoint } => mountpoint,
            Self::AddBranch { union, .. } => union,
            Self::WriteFile { path, .. } => path,
            Self::MoveFiles { .. } => "",
            Self::Run { program, .. } => program,
        }
    }
}

/// Every device a plan would WIPE.
///
/// The wizard's red button says "Utwórz pulę (wymaż 3 dyski)" and the number
/// has to come from the plan that will run, not from the checkboxes: a plan
/// that reformats a disk the admin thought was being kept, or that says 3 and
/// wipes 4, is the one mistake in this whole file that cannot be undone.
pub fn wiped_devices(steps: &[ElasticStep]) -> Vec<String> {
    steps
        .iter()
        .filter_map(|s| match s {
            ElasticStep::Mkfs { device, .. } => Some(device.clone()),
            _ => None,
        })
        .collect()
}

/// The plan as text: one line per step, secret file contents replaced by
/// `***`. The only rendering there is, so nothing can reach a job log through
/// a caller that forgot to redact.
pub fn render(steps: &[ElasticStep]) -> String {
    let mut out = String::new();
    for step in steps {
        match step {
            ElasticStep::Note(text) => out.push_str(&format!("note: {text}\n")),
            ElasticStep::Mkdir { path } => out.push_str(&format!("mkdir {path}\n")),
            // Loud, and first in the sentence: this is the line an admin reads
            // to find out which disks are about to be emptied.
            ElasticStep::Mkfs {
                program,
                device,
                filesystem,
                label,
            } => out.push_str(&format!(
                "WIPE {program} {device} filesystem={filesystem} label={label}\n"
            )),
            ElasticStep::Mount {
                source,
                mountpoint,
                filesystem,
                options,
            } => out.push_str(&format!(
                "mount -t {filesystem} -o {} {source} {mountpoint}\n",
                options.join(",")
            )),
            ElasticStep::MergerfsMount {
                program,
                branches,
                mountpoint,
                options,
            } => out.push_str(&format!(
                "{program} -o {} {} {mountpoint}\n",
                options.join(","),
                branches.join(":")
            )),
            ElasticStep::Unmount { mountpoint } => out.push_str(&format!("umount {mountpoint}\n")),
            // The mode is part of `branch` and is printed with it: "did the
            // new disk join as NC or as RW" is the question this line has to
            // be able to answer months later.
            ElasticStep::AddBranch { union, branch } => out.push_str(&format!(
                "setfattr -n user.mergerfs.srcmounts -v +{branch} {union}\n"
            )),
            ElasticStep::WriteFile {
                path,
                content,
                secret,
            } => {
                if *secret {
                    out.push_str(&format!("write {path} = ***\n"));
                } else {
                    out.push_str(&format!("write {path}:\n"));
                    for line in content.lines() {
                        out.push_str(&format!("    {line}\n"));
                    }
                }
            }
            ElasticStep::MoveFiles { from, to, rules } => {
                out.push_str(&format!(
                    "move {} -> {} (older than {}s, extra run below {}% cache free, {})\n",
                    from.join(":"),
                    to.join(":"),
                    rules.min_age_secs,
                    rules.min_free_pct,
                    if rules.skip_open_files {
                        "skipping open files"
                    } else {
                        "NOT skipping open files"
                    }
                ));
                for folder in &rules.pinned_folders {
                    out.push_str(&format!("    keep on cache: {folder}\n"));
                }
                for folder in &rules.eager_folders {
                    out.push_str(&format!("    move at once: {folder}\n"));
                }
            }
            ElasticStep::Run { program, args } => {
                out.push_str(&format!("run {program} {}\n", args.join(" ")));
            }
        }
    }
    out
}

// =============================================================================
// Options and directives - the two enumerations
// =============================================================================

/// The mergerfs `-o` list this app mounts a union with.
///
/// `MergerfsOptions` is destructured with NO `..`: a new field does not
/// compile until somebody decides here whether it becomes a mount option.
///
/// PARTLY MEASURED. `category.create` and the seven policy names it accepts
/// are MEASURED (2026-09-06, mergerfs 2.42.0) - see `CREATE_POLICIES`.
/// `minfreespace`, `cache.files`, `moveonenospc`, `allow_other` and
/// `func.getattr` are still UNVERIFIED: their spellings come from mergerfs'
/// documentation and no mount has been made with them on a live node. A
/// single unaccepted option fails the WHOLE mount, so this is the list to
/// measure first.
pub fn mergerfs_options(options: &MergerfsOptions) -> Result<Vec<String>, CatalogError> {
    let MergerfsOptions {
        create_policy,
        min_free_space,
        move_on_enospc,
        cache_files,
        allow_other,
        getattr_newest,
    } = options;

    if !CREATE_POLICIES.contains(&create_policy.as_str()) {
        return Err(invalid(format!("unknown create policy '{create_policy}'")));
    }
    if !matches!(cache_files.as_str(), "off" | "partial" | "full" | "auto-full") {
        return Err(invalid(format!("unknown cache.files value '{cache_files}'")));
    }
    validate_size(min_free_space)?;

    let mut out = vec![
        format!("category.create={create_policy}"),
        format!("minfreespace={min_free_space}"),
        format!("cache.files={cache_files}"),
    ];
    if *move_on_enospc {
        out.push("moveonenospc=true".to_string());
    }
    if *allow_other {
        out.push("allow_other".to_string());
    }
    if *getattr_newest {
        out.push("func.getattr=newest".to_string());
    }
    Ok(out)
}

/// Every `(directive, value)` pair of the array's snapraid config, in file
/// order.
///
/// `SnapraidOptions` is destructured with NO `..` for the same reason
/// `mergerfs_options` destructures its own struct, and the two `scrub_*`
/// fields show why it is worth the noise: they are bound and dropped HERE,
/// with a comment saying where they really go, instead of quietly failing to
/// appear in a file they never belonged in.
///
/// MEASURED (2026-09-06, snapraid 14.7): a configuration in exactly this
/// shape - `parity`, `content`, `data <name> <path>` - was accepted by the
/// running binary with no warnings. `data` replaced `disk` in snapraid 11, so
/// a node running something older would still need `disk`; that older shape
/// is UNVERIFIED and unsupported here.
///
/// MEASURED (2026-09-06, snapraid 14.7), and it is a REFUSAL this file cannot
/// make: snapraid rejects a configuration whose data directories sit on the
/// same device - `Disks 'X' and 'Y' are on the same device.` The helper only
/// sees device STRINGS and cannot tell two paths on one disk apart from two
/// disks, so the check lives where the inventory does
/// (`tentanas::elastic::layout_refusals`, code `data_disks_same_device`).
pub fn snapraid_directives(spec: &ElasticSpec) -> Result<Vec<(String, String)>, CatalogError> {
    let SnapraidOptions {
        block_size_kib,
        autosave_gib,
        excludes,
        nohidden,
        // Arguments of `snapraid scrub`, not directives of the config file.
        // `snapraid_args` is where they are used; they are bound here so that
        // this enumeration covers the whole struct and a future field cannot
        // slip past both places.
        scrub_percent: _,
        scrub_older_than_days: _,
    } = &spec.snapraid;

    if !spec.has_parity() {
        return Err(invalid(
            "an array with no parity disk has no snapraid configuration".to_string(),
        ));
    }
    if *block_size_kib == 0 || *block_size_kib > 65_536 {
        return Err(invalid(format!("blocksize {block_size_kib} KiB")));
    }

    let mut out = Vec::new();
    for parity in &spec.parity {
        out.push((
            parity_directive(parity.index)?.to_string(),
            parity_file_path(&spec.name, parity.index),
        ));
    }
    // Kopie na systemowym FS i każdym parity dają parity_count + 1 nośników;
    // poza branchami unii klient nie może usunąć mapy ochrony przez share.
    out.push(("content".to_string(), format!("{CONFIG_DIR}{}-{CONTENT_FILE}", spec.name)));
    for parity in &spec.parity {
        out.push((
            "content".to_string(),
            format!(
                "{}/{CONTENT_FILE}",
                parity_mount_path(&spec.name, parity.index)
            ),
        ));
    }
    // The DATA disks only. The cache is deliberately absent: files on it are
    // not covered by parity, which is the whole unprotected window §5.3 makes
    // the admin look at. A cache listed here would make snapraid claim to
    // protect bytes that move out from under it on every mover run.
    for branch in &spec.data {
        out.push((
            "data".to_string(),
            format!(
                "{} {}",
                branch.disk,
                data_branch_path(&spec.name, &branch.disk)
            ),
        ));
    }
    for pattern in excludes {
        out.push(("exclude".to_string(), pattern.clone()));
    }
    out.push(("blocksize".to_string(), block_size_kib.to_string()));
    if *autosave_gib > 0 {
        out.push(("autosave".to_string(), autosave_gib.to_string()));
    }
    if *nohidden {
        out.push(("nohidden".to_string(), String::new()));
    }
    Ok(out)
}

fn parity_directive(index: u8) -> Result<&'static str, CatalogError> {
    match index {
        1 => Ok("parity"),
        2 => Ok("2-parity"),
        other => Err(invalid(format!(
            "parity index {other} is outside 1..={MAX_PARITY}"
        ))),
    }
}

/// The array's snapraid config file, rendered.
pub fn snapraid_config(spec: &ElasticSpec) -> Result<String, CatalogError> {
    let mut out = format!(
        "# Managed by TentaNas - Elastic Array '{}'. Do not edit: the app\n\
         # rewrites this file from tentanas.db on every change (plan-02 §3.4).\n",
        spec.name
    );
    for (directive, value) in snapraid_directives(spec)? {
        if value.is_empty() {
            out.push_str(&format!("{directive}\n"));
        } else {
            out.push_str(&format!("{directive} {value}\n"));
        }
    }
    Ok(out)
}

// =============================================================================
// snapraid commands
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapraidAction {
    /// Bring parity up to date with what is on the data disks.
    Sync,
    /// Re-read a percentage of the oldest blocks and compare them with parity.
    Scrub,
    /// Report what parity knows, without touching anything.
    ///
    /// MEASURED (2026-09-06, snapraid 14.7) - and the measurement is a
    /// WARNING, not a feature. `status` does NOT report unsynced data: 12 MiB
    /// were written to a data disk without a sync and the output came back
    /// byte for byte identical to the run before the write. So nothing in
    /// this command can answer "how much is unprotected", and a model that
    /// parsed it for that would report a protected array over unprotected
    /// bytes. `diff` is what sees a change; the cache figure is ours.
    ///
    /// The output shape, recorded here so the parser that eventually reads it
    /// has a fixture from a real binary rather than an invented one - columns
    /// `Files | Fragmented Files | Excess Fragments | Wasted GB | Used GB |
    /// Free GB | Use% | Name`, a summary row after a rule, a scrub-age
    /// histogram, and the sentences `The oldest block was scrubbed N days
    /// ago, the median M, the newest K.`, `No sync is in progress.`, `100% of
    /// the array is not scrubbed.`, `No file has a zero sub-second
    /// timestamp.` Before the first sync it also prints `WARNING! Free space
    /// info will be valid after the first sync.` and `The array is empty.` -
    /// so a parser must not read the free-space columns of a fresh array.
    Status,
    /// What has changed since the last sync, without touching anything.
    ///
    /// MEASURED (2026-09-06, snapraid 14.7): this - not `status` - is where a
    /// difference shows up. It prints `add <path>` per changed file, then a
    /// counted summary (`5 equal / 1 added / 0 removed / 0 updated / 0 moved
    /// / 0 copied / 0 relocated / 0 restored`) and `There are differences!`,
    /// and it EXITS 2. See `snapraid_outcome`.
    Diff,
    /// Repair one named data disk from parity, with the filter `scope`
    /// allows. There is no unfiltered repair: see `FixScope`.
    Fix { disk: String, scope: FixScope },
}

/// Which blocks a repair may write. `MarkedBlocks` is the ONLY form a manual
/// repair runs; `ReplacedDisk` belongs to the disk-replacement flow, which
/// formats the disk first, so there is nothing on it to overwrite.
///
/// MEASURED (rig11, 2026-09-17, snapraid 13.0-1, scratch arrays with a synced
/// state, then on the data disk: a file rewritten, a file deleted, a file
/// created, a file silently corrupted with its size and mtime kept, and in
/// other runs a single file removed or the whole disk emptied). The manual says
/// it and the runs showed it: `fix` "does not differentiate between errors and
/// intentional modifications. It unconditionally reverts the file state to the
/// last 'sync'."
///
/// * `-d <disk> fix` (what this app ran until now) and `fix` REVERTED the
///   rewritten file and BROUGHT BACK the deleted one; on a replaced disk they
///   also overwrote a file written to it before the repair.
/// * `-m fix` and `-d <disk> -m fix` kept the rewritten file but brought back
///   the deleted one, and left the corruption.
/// * `-e fix` after a full scrub repaired ONLY the corrupted blocks the scrub
///   marked bad, kept the rewrite, the delete and the new file, and skipped a
///   file rewritten between the scrub and the repair. Without a scrub it
///   repaired nothing. It does not restore missing files, and snapraid refuses
///   it together with `-d`.
/// * On an emptied disk `-d <disk> -m fix` restored every file and kept a file
///   written there before the repair; `-e fix` restored nothing.
///
/// No invocation restores a file missing from a disk that is present and in
/// use without also bringing back what users deleted since the last Sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixScope {
    /// `-e fix`: blocks a Scrub marked bad, in files unchanged since the last
    /// Sync. The repair of a disk that holds files, and the only one offered.
    MarkedBlocks,
    /// `-d <disk> fix`: everything parity says belongs on one disk, written
    /// back. ONLY the disk-replacement flow runs it, on a disk it has just
    /// formatted and proved empty (`fresh_branch`) - so there is nothing on it
    /// to overwrite and nothing of a user's to revert.
    ///
    /// MEASURED (rig11, 2026-09-17, snapraid 13.0-1) against `-d <disk> -m
    /// fix`, which writes only files that are ABSENT: on a freshly emptied
    /// disk the two are identical (313 of 313 blocks recovered, exit 0,
    /// `lost+found` untouched by either), but after an INTERRUPTED rebuild
    /// they differ - `-m` left a half-written file corrupt and still reported
    /// "Everything OK" with exit 0, while the plain form repaired both the
    /// truncated file and the missing one. A rebuild has to be re-runnable,
    /// so the plain form is the one that runs.
    ReplacedDisk,
}

/// Whether a data branch is a FRESHLY FORMATTED one: it holds nothing but the
/// `lost+found` an ext4 mkfs leaves. The replacement flow asks this right
/// before it rebuilds, and that question is what makes `FixScope::ReplacedDisk`
/// safe: on any other branch the same invocation would revert every file
/// changed since the last Sync.
pub fn fresh_branch(branch: &std::path::Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(branch)? {
        if entry?.file_name() != "lost+found" {
            return Ok(false);
        }
    }
    Ok(true)
}


/// What a snapraid exit code MEANS for the action that produced it.
///
/// This exists because of one measured code. MEASURED (2026-09-06, snapraid
/// 14.7): `status` = 0, `sync` = 0, `scrub` = 0, **`diff` = 2**, `check` = 1.
/// A job runner that treats non-zero as failure would report every successful
/// `diff` as a failed job - and `diff` is the only command that can answer
/// "what is not yet in parity", so the one thing this app needs most would be
/// permanently red.
///
/// The `check` = 1 reading is recorded but NOT interpreted: it was taken on an
/// array that had a difference, so it does not establish what `check` returns
/// on a clean array, and there is no `Check` action here to hang it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapraidOutcome {
    /// The run did what it was asked to and found nothing to report.
    Ok,
    /// The run SUCCEEDED and found differences. Not a failure.
    Differences,
    /// The run failed, or was killed.
    Failed,
}

pub fn snapraid_outcome(action: &SnapraidAction, code: i32) -> SnapraidOutcome {
    if code == 0 {
        return SnapraidOutcome::Ok;
    }
    // A negative code is `broker::run_unprivileged`'s stand-in for "no exit
    // status", i.e. killed by a signal. That is never "differences" - see the
    // segfaulting build in `tentanas::elastic::snapraid_health`.
    if code < 0 {
        return SnapraidOutcome::Failed;
    }
    match (action, code) {
        (SnapraidAction::Diff, 2) => SnapraidOutcome::Differences,
        _ => SnapraidOutcome::Failed,
    }
}

/// The argv snapraid is run with. Options come BEFORE the command word, which
/// is snapraid's own order.
///
/// MEASURED (2026-09-06, snapraid 14.7) for `-c <conf>` with `status`, `sync`,
/// `scrub` and `diff`: all four ran and returned the codes `snapraid_outcome`
/// classifies. The two repairs were measured on snapraid 13.0-1 (`FixScope`).
pub fn snapraid_args(spec: &ElasticSpec, action: &SnapraidAction) -> Result<Vec<String>, CatalogError> {
    let mut args = vec!["-c".to_string(), spec.config_path()];
    match action {
        SnapraidAction::Sync => args.push("sync".to_string()),
        SnapraidAction::Status => args.push("status".to_string()),
        SnapraidAction::Diff => args.push("diff".to_string()),
        SnapraidAction::Scrub => {
            args.push("-p".to_string());
            args.push("full".to_string());
            args.push("scrub".to_string());
        }
        SnapraidAction::Fix { disk, scope } => {
            // The disk must be one THIS array carries. A `fix -d` naming
            // anything else would either do nothing or, with a name snapraid
            // does know from another config, rebuild the wrong disk from the
            // wrong parity.
            if !spec.data.iter().any(|b| b.disk == *disk) {
                return Err(invalid(format!(
                    "'{disk}' is not a data disk of array '{}'",
                    spec.name
                )));
            }
            // Never an unfiltered `fix`: it reverts every file changed since
            // the last Sync and brings deleted files back (`FixScope`).
            match scope {
                FixScope::MarkedBlocks => args.push("-e".to_string()),
                FixScope::ReplacedDisk => {
                    args.push("-d".to_string());
                    args.push(disk.clone());
                }
            }
            args.push("fix".to_string());
        }
    }
    Ok(args)
}

// =============================================================================
// Validation
// =============================================================================

/// An array name. It becomes a directory under `/mnt/`, a directory under the
/// branch root and a file name in `/etc/tentanas/`, so it has the same shape a
/// pool name has.
pub fn validate_array_name(name: &str) -> Result<(), CatalogError> {
    if !component_ok(name) || name.contains('/') || name.len() > 64 {
        return Err(invalid(format!("array name '{name}'")));
    }
    if !name.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric()) {
        return Err(invalid(format!(
            "array name '{name}' must start with a letter or a digit"
        )));
    }
    Ok(())
}

/// A device an array may format or mount.
///
/// Wider than `validate_device` on purpose, and narrow in a different
/// direction: `/dev/disk/by-id/<link>` is accepted because a branch mount has
/// to survive a reboot that renames `sdg` to `sdh`, and a mount table keyed on
/// kernel names would then mount a data disk in another disk's place - with
/// mergerfs happily serving the result. `/dev/sdg` stays accepted for the
/// nodes and the tests that have no by-id links.
pub fn validate_branch_device(device: &str) -> Result<(), CatalogError> {
    if let Some(link) = device.strip_prefix("/dev/disk/by-id/") {
        return if component_ok(link) && link.len() <= 200 {
            Ok(())
        } else {
            Err(invalid(format!("device link '{device}'")))
        };
    }
    crate::validate_device(device)
}

/// A mergerfs/mount size such as `20G`. Digits and one unit letter - anything
/// else would travel into an option string this app builds.
fn validate_size(value: &str) -> Result<(), CatalogError> {
    let ok = (1..=16).contains(&value.len())
        && value.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'K' | b'M' | b'G' | b'T' | b'%'));
    if ok {
        Ok(())
    } else {
        Err(invalid(format!("size '{value}'")))
    }
}

/// Everything about a spec that can be judged without looking at the node.
///
/// Sizes are NOT judged here - the helper does not know how big a disk is, and
/// the parity rule of §5.3 ("parity ≥ the largest data disk") is a HARD
/// REFUSAL computed in the core, where the inventory lives
/// (`tentanas::elastic::layout_refusals`).
///
/// MEASURED (2026-09-06, snapraid 14.7), and it is why that refusal has to be
/// ours: snapraid does NOT validate parity capacity up front. A 64 MiB parity
/// file was configured against a 200 MiB data disk holding 40 MiB and the
/// sync succeeded, printing `Resizing...`. What that establishes is narrow -
/// no capacity check at configuration time, and none at sync time while the
/// data still fits - not that snapraid would accept a genuinely short parity.
/// The consequence for the admin is the same either way: nothing warns them
/// when they build it, and snapraid refuses only later, once the data has
/// grown past the parity disk, which is the worst moment to find out.
pub fn validate_spec(spec: &ElasticSpec) -> Result<(), CatalogError> {
    validate_array_name(&spec.name)?;
    if !FILESYSTEMS.contains(&spec.filesystem.as_str()) {
        return Err(invalid(format!(
            "'{}' is not a filesystem this app makes",
            spec.filesystem
        )));
    }
    if spec.data.is_empty() {
        return Err(invalid("an Elastic Array needs at least one data disk"));
    }
    if spec.parity.len() > MAX_PARITY {
        return Err(invalid(format!(
            "{} parity disks: the wizard offers at most {MAX_PARITY}",
            spec.parity.len()
        )));
    }
    // A disk in two roles would be formatted twice by the same plan and would
    // then hold either parity or data, whichever step ran last.
    let mut claimed: Vec<(&str, &'static str)> = Vec::new();
    for branch in &spec.data {
        validate_branch_device(&branch.device)?;
        if !component_ok(&branch.disk) {
            return Err(invalid(format!("disk name '{}'", branch.disk)));
        }
        claimed.push((branch.device.as_str(), "data"));
    }
    for branch in &spec.cache {
        validate_branch_device(&branch.device)?;
        if !component_ok(&branch.disk) {
            return Err(invalid(format!("disk name '{}'", branch.disk)));
        }
        claimed.push((branch.device.as_str(), "cache"));
    }
    for parity in &spec.parity {
        validate_branch_device(&parity.device)?;
        parity_directive(parity.index)?;
        claimed.push((parity.device.as_str(), "parity"));
    }
    for i in 0..claimed.len() {
        for j in (i + 1)..claimed.len() {
            if claimed[i].0 == claimed[j].0 {
                return Err(invalid(format!(
                    "device {} is claimed as {} and as {} in the same array",
                    claimed[i].0, claimed[i].1, claimed[j].1
                )));
            }
        }
    }
    let mut indexes: Vec<u8> = spec.parity.iter().map(|p| p.index).collect();
    indexes.sort_unstable();
    indexes.dedup();
    if indexes.len() != spec.parity.len() {
        return Err(invalid("two parity disks share one index"));
    }
    mergerfs_options(&spec.mergerfs)?;
    if spec.has_parity() {
        snapraid_directives(spec)?;
    }
    Ok(())
}

// =============================================================================
// Plans
// =============================================================================

/// What this node can see about an array right now.
///
/// `known` is the difference between "no branch is mounted" and "this node
/// could not read the mount table". Acting on the first is a reconcile; acting
/// on the second would mount a union over branches that are already mounted,
/// or worse, mount a union over EMPTY directories and let every write land on
/// the root filesystem - the §3.4 empty-share trap with the array's whole data
/// path behind it. So an unknown mount table refuses to produce a plan.
/// What a REPEATED add-disk has already achieved on this node.
///
/// A power cut between the mkfs and the sync leaves the journal naming the new
/// slot and the work half done; the way out is to run the same operation
/// again, and the plan it renders then has to be the work that is actually
/// left. Without this the second attempt would try to format a disk that is
/// already a mounted branch of the array.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AddedDiskState {
    /// The disk already carries the filesystem and the UUID the journal
    /// recorded for this slot.
    pub formatted: bool,
    pub mounted: bool,
    /// The live union is already serving the branch.
    pub in_union: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Observed {
    pub known: bool,
    /// Absolute path -> whether a filesystem is mounted there.
    pub mounted: BTreeMap<String, bool>,
}

impl Observed {
    /// A reading where everything is unmounted - the state of a node that has
    /// just booted, and the only shape a caller may construct by hand.
    pub fn nothing_mounted() -> Self {
        Self {
            known: true,
            mounted: BTreeMap::new(),
        }
    }

    fn is_mounted(&self, path: &str) -> bool {
        self.mounted.get(path).copied().unwrap_or(false)
    }
}

/// The mkfs label of one branch. XFS caps a label at 12 bytes.
///
/// UNIQUE BY CONSTRUCTION, and it was not. The first version was
/// `tn-{array}-{role}-{disk}` truncated to 12, which made every data disk of
/// `media` come out as `tn-media-dat` - every label in a multi-disk array
/// identical, which is the one property a label has to have. Twelve bytes
/// cannot hold the array, the role AND the disk, so the array name is what
/// goes: `tnd1-sdg`, `tnd2-sdh`, `tnc1-nvme2n1`, `tnp1-sdj`. Role and index
/// occupy the first four bytes and differ before any truncation can reach
/// them, so two labels of one array can never collide however long the disk
/// names are; the disk suffix is a hint for a human with a rescue shell and
/// may truncate harmlessly.
///
/// Losing the array name costs nothing that matters: nothing mounts by label
/// (the plan uses the device), and which array a disk belongs to is answered
/// by `tentanas.db` and by the snapraid config on the disk itself.
fn branch_label(role: char, index: usize, disk: &str) -> String {
    let mut label = format!("tn{role}{index}-{disk}");
    label.truncate(12);
    label
}

fn mount_options(filesystem: &str) -> Vec<String> {
    // `noatime`: every read of a media file would otherwise be a metadata
    // write, and on a snapraid array a metadata write is a parity change the
    // next sync has to carry.
    let mut opts = vec!["noatime".to_string()];
    if filesystem == "ext4" {
        opts.push("user_xattr".to_string());
    }
    opts
}

fn find(name: &'static str, candidates: &[&str]) -> Result<String, CatalogError> {
    candidates
        .iter()
        .find(|p| std::path::Path::new(p).is_file())
        .map(|p| (*p).to_string())
        .ok_or(CatalogError::ToolMissing(name))
}

/// Tool paths a plan needs, resolved once.
///
/// Injected rather than looked up inside each builder so the plans are
/// testable on a machine with neither mergerfs nor snapraid - the same reason
/// `targets::target_state` takes `installed` as a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tools {
    pub mkfs_xfs: String,
    pub mkfs_ext4: String,
    pub mergerfs: String,
    pub snapraid: String,
}

impl Tools {
    /// The paths as they exist on THIS node. A missing tool is an error with
    /// the tool's name, never a silent fallback to `PATH`.
    pub fn resolve(spec: &ElasticSpec) -> Result<Self, CatalogError> {
        Ok(Self {
            mkfs_xfs: if spec.filesystem == "xfs" {
                find("mkfs.xfs", MKFS_XFS)?
            } else {
                String::new()
            },
            mkfs_ext4: if spec.filesystem == "ext4" {
                find("mkfs.ext4", MKFS_EXT4)?
            } else {
                String::new()
            },
            mergerfs: find("mergerfs", MERGERFS)?,
            snapraid: if spec.has_parity() {
                find("snapraid", SNAPRAID)?
            } else {
                String::new()
            },
        })
    }

    fn mkfs(&self, filesystem: &str) -> Result<&str, CatalogError> {
        match filesystem {
            "xfs" => Ok(&self.mkfs_xfs),
            "ext4" => Ok(&self.mkfs_ext4),
            other => Err(invalid(format!("no mkfs for '{other}'"))),
        }
    }

    /// Placeholder paths for a preview rendered on a node that may not have
    /// the tools installed. The preview is a document, not an execution, and
    /// refusing to SHOW an admin the plan because snapraid is not installed
    /// yet is exactly backwards - the plan is what tells them to install it.
    pub fn for_preview() -> Self {
        Self {
            mkfs_xfs: "mkfs.xfs".to_string(),
            mkfs_ext4: "mkfs.ext4".to_string(),
            mergerfs: "mergerfs".to_string(),
            snapraid: "snapraid".to_string(),
        }
    }
}

/// Creating the array: format every disk, mount every branch, write the
/// snapraid config, mount the union, take the first parity sync.
///
/// The sync is LAST and it is part of the plan, not a follow-up: until it has
/// run, an array with parity disks is an array whose parity protects nothing,
/// and an admin who closed the wizard would have no way to know that.
pub fn plan_create(spec: &ElasticSpec, tools: &Tools) -> Result<Vec<ElasticStep>, CatalogError> {
    validate_spec(spec)?;
    let mut steps = Vec::new();

    for (role, branches) in [('d', &spec.data), ('c', &spec.cache)] {
        for (i, branch) in branches.iter().enumerate() {
            let mountpoint = if role == 'd' {
                data_branch_path(&spec.name, &branch.disk)
            } else {
                cache_branch_path(&spec.name, &branch.disk)
            };
            steps.push(ElasticStep::Mkfs {
                program: tools.mkfs(&spec.filesystem)?.to_string(),
                device: branch.device.clone(),
                filesystem: spec.filesystem.clone(),
                label: branch_label(role, i + 1, &branch.disk),
            });
            steps.push(ElasticStep::Mkdir {
                path: mountpoint.clone(),
            });
            steps.push(ElasticStep::Mount {
                source: branch.device.clone(),
                mountpoint,
                filesystem: spec.filesystem.clone(),
                options: mount_options(&spec.filesystem),
            });
        }
    }

    for parity in &spec.parity {
        let mountpoint = parity_mount_path(&spec.name, parity.index);
        steps.push(ElasticStep::Mkfs {
            program: tools.mkfs(&spec.filesystem)?.to_string(),
            device: parity.device.clone(),
            filesystem: spec.filesystem.clone(),
            label: branch_label('p', parity.index as usize, &parity.disk),
        });
        steps.push(ElasticStep::Mkdir {
            path: mountpoint.clone(),
        });
        steps.push(ElasticStep::Mount {
            source: parity.device.clone(),
            mountpoint,
            filesystem: spec.filesystem.clone(),
            options: mount_options(&spec.filesystem),
        });
    }

    if spec.has_parity() {
        steps.push(ElasticStep::Mkdir {
            path: CONFIG_DIR.trim_end_matches('/').to_string(),
        });
        steps.push(ElasticStep::WriteFile {
            path: spec.config_path(),
            content: snapraid_config(spec)?,
            secret: false,
        });
    } else {
        steps.push(ElasticStep::Note(
            "no parity disk: nothing in this array is protected against a disk failure, \
             and no snapraid configuration is written"
                .to_string(),
        ));
    }

    steps.extend(union_steps(spec, tools)?);

    if spec.has_parity() {
        steps.push(ElasticStep::Run {
            program: tools.snapraid.clone(),
            args: snapraid_args(spec, &SnapraidAction::Sync)?,
        });
    }
    Ok(steps)
}

fn union_steps(spec: &ElasticSpec, tools: &Tools) -> Result<Vec<ElasticStep>, CatalogError> {
    Ok(vec![
        ElasticStep::Mkdir {
            path: spec.union_path(),
        },
        ElasticStep::MergerfsMount {
            program: tools.mergerfs.clone(),
            branches: spec.branch_specs(),
            mountpoint: spec.union_path(),
            options: mergerfs_options(&spec.mergerfs)?,
        },
    ])
}

/// Putting an existing array back after a reboot, or repairing a partial
/// state: mount the branches that are not mounted, then the union.
///
/// It NEVER contains an `Mkfs` step - there is a test pinning exactly that -
/// because this plan runs unattended (§3.4: mounts come back through TentaNas
/// and nothing else), and an unattended plan that could format a disk is one
/// misjudged observation away from destroying the array it was restoring.
///
/// The ONE thing it refuses is an unreadable mount table (`Observed::known`),
/// and that is all - a sentence here used to promise a refusal for a branch
/// whose device is absent, which this function has never made and should not:
/// whether a disk is on the node is a question the CORE answers, with the
/// inventory, before it asks for a plan at all
/// (`tentanas::elastic::array_state`, `BranchProbe::device_present`). A
/// promise in a comment that the code does not keep is worse than no comment,
/// because the next reader stops looking for the guard.
pub fn plan_mount(
    spec: &ElasticSpec,
    observed: &Observed,
    tools: &Tools,
) -> Result<Vec<ElasticStep>, CatalogError> {
    validate_spec(spec)?;
    if !observed.known {
        return Err(invalid(
            "this node could not read its mount table, so it will not mount anything: \
             a union mounted over unmounted branches writes to the root filesystem"
                .to_string(),
        ));
    }
    let mut steps = Vec::new();
    let mut mount_branch = |source: &str, mountpoint: String| {
        if observed.is_mounted(&mountpoint) {
            return;
        }
        steps.push(ElasticStep::Mkdir {
            path: mountpoint.clone(),
        });
        steps.push(ElasticStep::Mount {
            source: source.to_string(),
            mountpoint,
            filesystem: spec.filesystem.clone(),
            options: mount_options(&spec.filesystem),
        });
    };
    for branch in &spec.data {
        mount_branch(&branch.device, data_branch_path(&spec.name, &branch.disk));
    }
    for branch in &spec.cache {
        mount_branch(&branch.device, cache_branch_path(&spec.name, &branch.disk));
    }
    for parity in &spec.parity {
        mount_branch(&parity.device, parity_mount_path(&spec.name, parity.index));
    }
    if observed.is_mounted(&spec.union_path()) {
        steps.push(ElasticStep::Note(format!(
            "{} is already mounted",
            spec.union_path()
        )));
    } else {
        steps.extend(union_steps(spec, tools)?);
    }
    Ok(steps)
}

/// The ONE step a disk replacement adds to what a Restore already does:
/// format the replacement as the array's filesystem, with the identity the
/// journal has already recorded for that slot.
///
/// Everything else the replacement needs is the mount plan: the branch is
/// mounted at the SAME path the old disk used, so the union's branch list does
/// not change and `plan_mount` needs no special case.
///
/// DORMANT: disk replacement is withdrawn - see the banner on
/// `execution::replace_data_disk`.
pub fn plan_replace_data_disk(
    spec: &ElasticSpec,
    replaced: &Branch,
    tools: &Tools,
) -> Result<Vec<ElasticStep>, CatalogError> {
    validate_spec(spec)?;
    if !spec.has_parity() {
        return Err(invalid(format!(
            "array '{}' has no parity disk, so a replaced disk cannot be rebuilt",
            spec.name
        )));
    }
    if !spec.data.iter().any(|branch| branch.disk == replaced.disk) {
        return Err(invalid(format!(
            "'{}' is not a data disk of array '{}'",
            replaced.disk, spec.name
        )));
    }
    let slot = spec
        .data
        .iter()
        .position(|branch| branch.disk == replaced.disk)
        .ok_or_else(|| invalid("replaced branch is not a data disk".to_string()))?;
    Ok(vec![ElasticStep::Mkfs {
        program: tools.mkfs(&spec.filesystem)?.to_string(),
        device: replaced.device.clone(),
        filesystem: spec.filesystem.clone(),
        // The slot's own label, so a replaced disk carries what a create would
        // have given it.
        label: branch_label('d', slot + 1, &replaced.disk),
    }])
}

/// Splits a mount plan where the UNION begins: every step that mounts a
/// branch first, then the steps that create, mount and publish the union.
///
/// W-A of the third review. The mergerfs step PUBLISHES the union
/// (`execute_steps` calls `publish_private`), and publishing is refused while
/// a mover record is unsettled - so a Restore that ran the whole plan in one
/// go could never reach the settle it was supposed to do first, and failed
/// instead. The record's files live on the branches alone, so the plan is run
/// in two halves with the settle in between.
pub fn split_before_union(steps: Vec<ElasticStep>, union_path: &str) -> (Vec<ElasticStep>, Vec<ElasticStep>) {
    let union_step = |step: &ElasticStep| match step {
        ElasticStep::Mkdir { path } => path == union_path,
        ElasticStep::MergerfsMount { mountpoint, .. } => mountpoint == union_path,
        ElasticStep::Note(text) => text.starts_with(union_path),
        _ => false,
    };
    let at = steps.iter().position(union_step).unwrap_or(steps.len());
    let mut branches = steps;
    let union = branches.split_off(at);
    (branches, union)
}

/// The array's headline feature: one more disk, at any time, ONLINE.
///
/// The branch is added to the running union rather than remounted into a new
/// one (see `ElasticStep::AddBranch` for the measurement); the config is
/// rewritten because snapraid must learn the disk exists; and the sync comes
/// last because until it runs the new disk is outside parity. The mkfs is
/// here - this is the one non-create plan that formats anything, and it
/// formats exactly the disk being added.
pub fn plan_add_data_disk(
    spec_after: &ElasticSpec,
    added: &Branch,
    done: &AddedDiskState,
    tools: &Tools,
) -> Result<Vec<ElasticStep>, CatalogError> {
    validate_spec(spec_after)?;
    if !spec_after.data.iter().any(|b| b.disk == added.disk) {
        return Err(invalid(format!(
            "'{}' is not among the data disks of the array it is being added to",
            added.disk
        )));
    }
    let mountpoint = data_branch_path(&spec_after.name, &added.disk);
    let mut steps = Vec::new();
    if done.formatted {
        steps.push(ElasticStep::Note(format!(
            "{} already carries this array's filesystem",
            added.device
        )));
    } else {
        steps.push(ElasticStep::Mkfs {
            program: tools.mkfs(&spec_after.filesystem)?.to_string(),
            device: added.device.clone(),
            filesystem: spec_after.filesystem.clone(),
            label: branch_label(
                'd',
                // The index it will hold in the array it is joining, so an
                // added disk gets the same label a rebuild from scratch would
                // give it.
                spec_after
                    .data
                    .iter()
                    .position(|b| b.disk == added.disk)
                    .map(|i| i + 1)
                    .unwrap_or(spec_after.data.len()),
                &added.disk,
            ),
        });
    }
    if done.mounted {
        steps.push(ElasticStep::Note(format!("{mountpoint} is already mounted")));
    } else {
        steps.push(ElasticStep::Mkdir {
            path: mountpoint.clone(),
        });
        steps.push(ElasticStep::Mount {
            source: added.device.clone(),
            mountpoint: mountpoint.clone(),
            filesystem: spec_after.filesystem.clone(),
            options: mount_options(&spec_after.filesystem),
        });
    }
    // The union stays UP. This used to be an unmount followed by a fresh
    // mergerfs mount, on the assumption that a branch list is fixed at mount
    // time; MEASURED (2026-09-06, mergerfs 2.42.0) it is not, and the xattr
    // write below adds the branch to a running union. The difference is not
    // cosmetic: the remount version dropped every SMB and NFS client's handles
    // on the array's headline operation.
    //
    // The branch is mounted BEFORE it is added, in that order, for the same
    // reason the create plan mounts branches before the union: a branch added
    // while its filesystem is not mounted would hand the union an empty
    // directory on the root filesystem.
    if done.in_union {
        steps.push(ElasticStep::Note(format!(
            "{} is already a branch of {}",
            mountpoint,
            spec_after.union_path()
        )));
    } else {
        steps.push(ElasticStep::AddBranch {
            union: spec_after.union_path(),
            // The MODE travels with it. Without it the disk joins as `RW`
            // while every other data branch is `NC`, and new files stop going
            // to the cache from that moment until the next reboot mounts the
            // union again - see `ElasticSpec::data_branch_mode`.
            branch: spec_after.data_branch_spec(&added.disk),
        });
    }
    if spec_after.has_parity() {
        steps.push(ElasticStep::WriteFile {
            path: spec_after.config_path(),
            content: snapraid_config(spec_after)?,
            secret: false,
        });
        steps.push(ElasticStep::Run {
            program: tools.snapraid.clone(),
            args: snapraid_args(spec_after, &SnapraidAction::Sync)?,
        });
    }
    Ok(steps)
}

/// One snapraid operation on its own - the "Sync teraz" / "Scrub teraz"
/// buttons and the recovery wizard.
pub fn plan_snapraid(
    spec: &ElasticSpec,
    action: &SnapraidAction,
    tools: &Tools,
) -> Result<Vec<ElasticStep>, CatalogError> {
    validate_spec(spec)?;
    if !spec.has_parity() {
        return Err(invalid(format!(
            "array '{}' has no parity disk, so there is nothing to sync, scrub or fix",
            spec.name
        )));
    }
    Ok(vec![ElasticStep::Run {
        program: tools.snapraid.clone(),
        args: snapraid_args(spec, action)?,
    }])
}

/// The mover, and - when it is coupled - the sync that follows it, as ONE
/// plan.
///
/// §5.3 makes the coupling a requirement, not a convenience: a file the mover
/// has just put on a data disk is covered by parity only after the next sync,
/// so a mover run without one moves bytes OUT of the window this app reports
/// and into a window it does not. Rendering both as one plan is what makes
/// "one sequential job" a fact of the code instead of a sentence in a plan.
///
/// With `coupled_sync` off the plan carries a `Note` saying so - the admin
/// switched it off in the schedule dialog and the job log has to show which
/// choice was in force for THIS run.
pub fn plan_mover(
    spec: &ElasticSpec,
    rules: &MoverRules,
    coupled_sync: bool,
    tools: &Tools,
) -> Result<Vec<ElasticStep>, CatalogError> {
    validate_spec(spec)?;
    if spec.cache.is_empty() {
        return Err(invalid(format!(
            "array '{}' has no cache disk, so the mover has nothing to move",
            spec.name
        )));
    }
    rules.validate()?;
    let mut steps = vec![ElasticStep::MoveFiles {
        from: spec
            .cache
            .iter()
            .map(|b| cache_branch_path(&spec.name, &b.disk))
            .collect(),
        to: spec
            .data
            .iter()
            .map(|b| data_branch_path(&spec.name, &b.disk))
            .collect(),
        rules: rules.clone(),
    }];
    match (coupled_sync, spec.has_parity()) {
        (true, true) => steps.push(ElasticStep::Run {
            program: tools.snapraid.clone(),
            args: snapraid_args(spec, &SnapraidAction::Sync)?,
        }),
        (true, false) => steps.push(ElasticStep::Note(
            "coupled sync is on, but this array has no parity disk: the moved files are \
             not protected by anything"
                .to_string(),
        )),
        (false, _) => steps.push(ElasticStep::Note(
            "coupled sync is OFF: the moved files stay outside parity until the next sync"
                .to_string(),
        )),
    }
    Ok(steps)
}

/// Dissolving the array: unmount the union, then every branch, and touch NO
/// filesystem.
///
/// The danger zone's promise is precise - "dane na dyskach XFS pozostają
/// czytelne osobno" - so this plan must contain no `Mkfs` and no removal of a
/// data disk's contents. The union goes; the disks and what is on them stay,
/// each mountable on its own. The snapraid config and the parity file are
/// left where they are: they cost nothing, and together with the journal they
/// are what lets the array import take a dissolved array back whole.
///
/// It takes the PERSISTED INTENTION rather than a resolved layout, because
/// the case a dissolve exists for is the one where a member disk is no longer
/// on the node: resolving devices first would refuse to take apart exactly
/// the array that has to be taken apart. Every mountpoint here comes from
/// `mount_path`, which needs no device at all.
pub fn plan_dissolve(spec: &ElasticCreateSpec) -> Result<Vec<ElasticStep>, CatalogError> {
    spec.validate()?;
    let mut steps = vec![
        ElasticStep::Note(
            "the disks keep their filesystems and their files: every data disk stays \
             mountable on its own"
                .to_string(),
        ),
        // The union goes FIRST. Taking a branch out from under a mounted
        // union would leave mergerfs serving a directory on the root
        // filesystem, which is the §3.4 trap the create plan orders against.
        ElasticStep::Unmount {
            mountpoint: union_path(&spec.name),
        },
    ];
    for role in roles(spec) {
        steps.push(ElasticStep::Unmount {
            mountpoint: mount_path(spec, role),
        });
    }
    Ok(steps)
}

#[cfg(unix)]
pub(crate) mod execution {
    use super::*;
    use std::ffi::CString;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};
    use std::io::{BufRead, BufReader};
    use std::sync::atomic::{AtomicU64, Ordering};
    use crate::elastic_namespace::{self, Anchor, Entry, Paths, Worker};
    use std::collections::BTreeSet;
    use crate::elastic_transfer::{path_digest, transfer_file, ScanEntry, ScanFile, TransferEnd, TransferFile, TransferFilePhase};

    const ROOT: &str = "/var/lib/tentanas/elastic";
    const JOURNAL_LIMIT: u64 = 128 * 1024;
    /// The one in-flight file record, serialized with every identity pinned.
    /// With the bounded rules, issues and detail it keeps a journal carrying a
    /// transfer well below `JOURNAL_LIMIT`, whatever the number of files.
    const TRANSFER_RECORD_LIMIT: usize = 48 * 1024;
    const TRANSFER_ISSUE_LIMIT: usize = 16;
    const TRANSFER_TEXT_LIMIT: usize = 256;
    const TRANSFER_DETAIL_LIMIT: usize = 1024;
    /// The mergerfs branch string of the anchor, as the journal stores it.
    const ANCHOR_SOURCE_BYTES: usize = 16 * 1024;
    /// Full stuck records the journal shows. When the list is full the
    /// OLDEST record is summarised away: its digest stays in the skip set, so
    /// the path is still skipped, and the result reports how many stuck paths
    /// it no longer shows in full. Worst case, with every text at its bound
    /// and JSON-escaped, the list costs about 16 KiB of `JOURNAL_LIMIT`.
    const STUCK_LIMIT: usize = 8;
    /// Digits a transfer temporary's sequence may carry, in the journal and on
    /// the branch. A `u64` prints up to 20, but 10 already allows 10 000 000 000
    /// files inside ONE operation - far beyond anything reachable - and every
    /// digit is paid for by each skip entry, each ring entry and each stuck
    /// record. Ten costs nothing reachable and buys about 1 KB of worst case.
    const TEMPORARY_SEQUENCE_DIGITS: usize = 10;
    /// Paths the mover skips because a record stuck on them. This set is what
    /// later runs consult; it never refuses an operation. It is counted in the
    /// plan-time size check, so a full set narrows what one file's record may
    /// cost, never the right to start an operation.
    ///
    /// COST, measured by
    /// `the_plan_time_check_keeps_every_later_write_inside_the_journal_limit`
    /// on a fixture built AT the validator bounds: a full entry - digest,
    /// operation and a maximal temporary name - is about 209 B of JSON, of
    /// which the temporary field alone is the marginal 91 B. A full set of 64
    /// therefore costs about 13 KB of `JOURNAL_LIMIT`, not 7 KB.
    ///
    /// Kept at 64 with full names (owner, 2026-09-12). Re-run that test after
    /// changing this; it prints state, projection, record headroom and margin.
    const STUCK_PATH_LIMIT: usize = 64;
    /// Identities of evicted paths the journal keeps, so a path that stops
    /// being skipped can still be named. The system log keeps every eviction;
    /// this ring is what an operator sees without leaving the UI.
    ///
    /// Raised 4 → 8 (owner, 2026-09-12) to hold a full rotation of the display
    /// history. COST, on the same measurement and with the ring AT this size:
    /// about 209 B per entry, so eight cost about 1.6 KB. Re-run the plan-time
    /// test after changing this.
    const EVICTED_RING: usize = 8;
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Pending {
        Format(ElasticRole),
        Mount(ElasticRole),
        Config,
        Union,
        Sync,
        Maintenance { operation_id: String, kind: ElasticSnapraidKind },
    }

    /// One mover operation in the array journal. Its size does not depend on
    /// the number of files: only the file in flight is recorded, and every
    /// invocation walks the cache again (moved files have left it).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct TransferJournal {
        operation_id: String,
        /// Reserved by the core with the run. Movers no longer enter a Hold; it
        /// names a restart of the same operation, and it is the UUID the Resume
        /// of a Hold an older helper's run left must carry.
        resume_operation_id: String,
        started_at: String,
        /// Set at Complete, or when the next run (or the Resume of an older
        /// helper's Hold) closes an unfinished run. An unfinished transfer
        /// blocks EnterService and a Sync, Scrub or Fix until then.
        finished_at: Option<String>,
        rules: MoverRules,
        coupled_sync: bool,
        coupled_sync_result: Option<ElasticSnapraidRun>,
        sync_attempt: u64,
        phase: ElasticMoverPhase,
        /// Data branch (`d1`...) chosen on the first walk; every resume keeps it.
        target: Option<String>,
        /// Files handed to the per-file state machine; names the temporaries.
        sequence: u64,
        current: Option<TransferFile>,
        /// Digests this RUN evicted from the skip set. Per run, like every
        /// other counter here, so a clean later run reports nothing.
        #[serde(default, skip_serializing_if = "is_zero")]
        evicted: u64,
        /// Why the in-flight record's last attempt could neither finish nor
        /// withdraw it. A restart of the same operation tries it again; the
        /// next operation closes it into the stuck history instead.
        current_failed: Option<String>,
        moved_files: u64,
        moved_bytes: u64,
        /// Measured by the latest walk; reset when an invocation starts one.
        skipped_files: u64,
        skipped_bytes: u64,
        refused_files: u64,
        issues: Vec<ElasticMoverIssue>,
        walked: bool,
        detail: Option<String>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PrivateTopology {
        anchor: Option<Anchor>,
        published: bool,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_service")]
        service: Option<ElasticServiceState>,
    }

    fn deserialize_service<'de, D>(deserializer: D) -> Result<Option<ElasticServiceState>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct ServiceVisitor;

        impl<'de> serde::de::Visitor<'de> for ServiceVisitor {
            type Value = Option<ElasticServiceState>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("non-empty Elastic service record")
            }

            fn visit_none<E>(self) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                Err(E::custom("service cannot be null"))
            }

            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                ElasticServiceState::deserialize(deserializer).map(Some)
            }
        }

        deserializer.deserialize_option(ServiceVisitor)
    }

    /// UNKNOWN FIELDS ARE IGNORED HERE, and that is deliberate (round 4).
    ///
    /// Every other type in this catalog is `deny_unknown_fields`, because it
    /// decodes something an outside caller sent. The journal is different: this
    /// helper is its only writer, and the file is the one durable record of an
    /// array. With the strict attribute, any field a NEWER helper added made
    /// every journal undecodable for an older one - so rolling the binary back
    /// after a single write took out not only the Elastic arrays but every
    /// zpool and zfs guard on the node, which all read the claims through
    /// `Root::claims`. Rejecting a field nobody understands buys nothing: it
    /// cannot make the older helper handle the state that field describes.
    ///
    /// THE INVARIANTS ARE THE GUARD, not the field list: `decode_journal`
    /// pins the schema against the presence of `private`, and
    /// `validate_topology`, `validate_operation_record` and
    /// `ElasticCreateSpec::validate` are re-run on every load and every save.
    /// A journal that does not describe a legal array is still refused; one
    /// that merely carries a field from a later version loads, and its arrays
    /// keep serving.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct Journal {
        schema: u8,
        spec: ElasticCreateSpec,
        stage: ElasticStage,
        formatted: Vec<ElasticRole>,
        pending: Option<Pending>,
        boot_id: String,
        sync_completed_at: Option<String>,
        detail: Option<String>,
        last_run: Option<ElasticSnapraidRun>,
        #[serde(skip_serializing_if = "Option::is_none")]
        private: Option<PrivateTopology>,
        /// ALWAYS SERIALISED, like the three fields below it: see
        /// `fields_complete`. An absent key here is what let `forgettable`
        /// delete the journal of an array with a file record in flight.
        #[serde(default)]
        transfer: Option<TransferJournal>,
        /// Bytes the mover put on data branches after the last confirmed Sync:
        /// `Some` means parity is out of date. Only a successful Sync clears it.
        /// ALWAYS SERIALISED: absent, it reports parity as current.
        #[serde(default)]
        stale_parity_bytes: Option<u64>,
        /// The Sync that ended without making parity current and left it marked
        /// stale: a mover's coupled Sync that failed, or any Sync that met files
        /// changing under it (`Partial`). Its finished run is the one operation
        /// record that may stand without a pending; a successful Sync clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stale_sync_operation: Option<String>,
        /// A Scrub or a Fix that a reboot or a killed helper left Running and
        /// that Restore closed as interrupted: its finished run may stand
        /// without a pending. A Sync uses `stale_sync_operation` instead.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interrupted_operation: Option<String>,
        /// WHY the array needs attention (H1). Written only by
        /// `enter_attention`, by the growth of an add, and cleared by the
        /// success that resolves it; never present on a Ready array. Absent in
        /// every journal an older helper wrote: such a `NeedsAttention` has no
        /// recorded cause and admits only a Restore, and a parity run it left
        /// pinned is converted on first touch (`normalise_pinned_parity_run`).
        /// A 0.13.0 helper keeps the key verbatim in `extra`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attention: Option<ElasticAttention>,
        /// Full stuck records of closed operations, oldest first, capped at
        /// `STUCK_LIMIT`; the oldest is summarised away when a newer one
        /// arrives. Its path stays in `stuck_paths`.
        /// ALWAYS SERIALISED: absent, the two-version conflict history simply
        /// vanishes.
        #[serde(default)]
        stuck: Vec<ElasticStuckRecord>,
        /// Every path a record stuck on: what a walk skips. FIFO at
        /// `STUCK_PATH_LIMIT` - an insert may evict the oldest digest, so the
        /// newest stuck path is always the one protected.
        /// ALWAYS SERIALISED: absent, the skip set empties and the mover
        /// walks a path it must not touch again.
        #[serde(default)]
        stuck_paths: Vec<StuckPath>,
        /// How many digests have been evicted over this array's LIFE. Those
        /// paths are no longer skipped. This figure never decays, so it
        /// belongs to the array state, never to one run's result.
        ///
        /// ALWAYS SERIALISED and pinned by `fields_complete`: dropped together
        /// with `evicted_paths` below, the pair silently RESET a counter this
        /// doc calls lifelong (the fourth review's F5) - each alone is caught
        /// by the two invariants that relate them, but neither invariant can
        /// see both go.
        #[serde(default)]
        stuck_evicted: u64,
        /// The identity of the last `EVICTED_RING` evictions. The ring is
        /// bounded; the system log keeps every one. ALWAYS SERIALISED, with
        /// `stuck_evicted`.
        #[serde(default)]
        evicted_paths: Vec<StuckPath>,
        /// THIS JOURNAL WAS WRITTEN WITH EVERY CONTEXT-CRITICAL KEY PRESENT,
        /// which is what lets `decode_journal` tell a field that is MISSING
        /// from a field that is EMPTY.
        ///
        /// WHAT IT DOES NOT DO, stated because it was described too widely
        /// once (the fourth review's F6): the check is over key PRESENCE, so a
        /// journal edited to `"transfer": null` - or `"stuck": []` - passes it
        /// and reads as "that never happened", exactly as a deleted key did
        /// before the marker existed. That is a tampering scenario, not a
        /// version-skew one (the file is 0600, single-link, uid-checked in a
        /// 0700 directory), and the only defence against it is a value
        /// invariant: `stuck_evicted` has one below, `transfer` and
        /// `stale_parity_bytes` have none that is sound (a mover's coupled Sync
        /// legitimately clears the stale marker with moved bytes still on the
        /// branches, and an array can legitimately have no transfer at all).
        ///
        /// Ignoring unknown fields (round 4) left four `#[serde(default)]`
        /// fields - `transfer`, `stale_parity_bytes`, `stuck`, `stuck_paths` -
        /// passing every invariant when their key was absent, each absence
        /// reading as "that never happened". The worst is `transfer`:
        /// `forgettable` then lets a wipe delete the journal of an array with a
        /// file record in flight, and Sync, Scrub, Fix and EnterService all run
        /// over it, orphaning the transfer copy and the quarantined original
        /// with nothing left that could finish or reverse them.
        ///
        /// The four cannot simply be made mandatory: a journal an EARLIER build
        /// wrote omits them when they are empty, and refusing one journal takes
        /// out every storage guard on the node (`Claims::complete`), not just
        /// its own array. So the writer says whether it wrote them. It is
        /// serialised as `true` unconditionally (`always_true`), while the
        /// decoded value records what was READ - so a journal from a build that
        /// did not write the keys stays readable, and every journal written
        /// from here on is checked strictly. A journal already on disk is
        /// therefore covered from its FIRST save on this build (the startup
        /// Restore is one), and not before.
        ///
        /// WHAT THIS STILL DOES NOT COVER, stated rather than implied:
        ///
        /// * Roll back to a build that does not know a field, let it save, and
        ///   the field and this marker go together - the newer build then reads
        ///   a journal that is honestly incomplete and cannot tell. No field in
        ///   a file an older program rewrites can survive that; only the core's
        ///   own row can, and that is where the operation record lives.
        /// * A ROLLBACK IS NOT A BINARY SWAP. The build now on the node keeps
        ///   `#[serde(deny_unknown_fields)]` on this struct, so it cannot read a
        ///   journal this build wrote AT ALL - and its `journals()` fails whole
        ///   when one journal fails, which its zpool/zfs guard and its disk
        ///   wipe both call. Rolling the binary back after one save therefore
        ///   refuses every storage operation on the node until the journals are
        ///   restored too. Copy `ROOT/*.json` (with modes and ownership) before
        ///   deploying, and write the rollback plan as "binary AND journals".
        #[serde(default, serialize_with = "always_true")]
        fields_complete: bool,
        /// EVERY FIELD THIS HELPER DOES NOT KNOW, kept verbatim so a load and
        /// a save give it back unchanged.
        ///
        /// Ignoring unknown fields (round 4) is what makes a helper rollback
        /// survivable, but ignoring them on the way IN and dropping them on the
        /// way OUT is not a rollback - it is a slower deletion: roll back, run
        /// one operation, roll forward, and the newer version's state is gone.
        /// `save` serialises this map back into the same object, so a field a
        /// LATER helper added outlives every operation this one performs.
        ///
        /// It is not a place for anything this helper means: nothing reads it,
        /// no invariant is expressed over it, and `JOURNAL_LIMIT` bounds it
        /// together with the rest of the file.
        #[serde(flatten)]
        extra: serde_json::Map<String, serde_json::Value>,
    }

    /// A journal that may be dropped: not publishing and nothing in flight.
    /// A half-finished operation is a state a later Restore has to read.
    fn forgettable(journal: &Journal) -> Result<(), String> {
        if journal.private.as_ref().is_some_and(|private| private.anchor.is_some()) {
            return Err("the array still publishes its union".into());
        }
        if journal.pending.is_some()
            || journal
                .transfer
                .as_ref()
                .is_some_and(|transfer| transfer.finished_at.is_none())
        {
            return Err("the journal has an open array operation".into());
        }
        Ok(())
    }

    fn is_zero(value: &u64) -> bool {
        *value == 0
    }

    /// Serialises `fields_complete` as `true` whatever the in-memory value is:
    /// what it claims is that THIS write carried every context-critical key,
    /// and this writer always does.
    fn always_true<S>(_value: &bool, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_bool(true)
    }

    /// One array's claim on this node's disks, names and paths.
    struct Claim {
        spec: ElasticCreateSpec,
        /// Whether its private union is anchored in the journal. `None` when
        /// only the spec of the journal could be read.
        anchored: Option<bool>,
        /// Why the whole journal did not load, when it did not.
        load_error: Option<String>,
    }

    #[derive(Default)]
    struct Claims {
        arrays: Vec<Claim>,
        /// Journal files nothing could be recovered from, with the reason.
        unreadable: Vec<String>,
    }

    impl Claims {
        /// The claims a guard may decide on. A journal nothing could be read
        /// from might claim the very disk or name in question, so every guard
        /// refuses while one exists - naming the file - rather than proving a
        /// disk free against an incomplete list.
        fn complete(self) -> Result<Vec<Claim>, String> {
            if !self.unreadable.is_empty() {
                return Err(crate::refusal::wire(
                    "elastic_journal_unreadable",
                    &[],
                    format!(
                        "an array journal cannot be read, so the reservations cannot be checked: {}",
                        self.unreadable.join("; ")
                    ),
                ));
            }
            Ok(self.arrays)
        }
    }

    /// Every journal no command can load, for the import scan: those only a
    /// spec could be read from and those nothing could be read from.
    fn unreadable_journals(claims: &Claims) -> Vec<ElasticUnreadableJournal> {
        claims
            .arrays
            .iter()
            .filter_map(|claim| {
                claim.load_error.as_ref().map(|reason| ElasticUnreadableJournal {
                    array_id: claim.spec.array_id.clone(),
                    reason: bounded_text(reason, TRANSFER_TEXT_LIMIT),
                })
            })
            .chain(claims.unreadable.iter().map(|line| {
                let (id, reason) = line.split_once(": ").unwrap_or((line.as_str(), ""));
                ElasticUnreadableJournal { array_id: id.to_string(), reason: bounded_text(reason, TRANSFER_TEXT_LIMIT) }
            }))
            .collect()
    }

    /// One path the mover no longer touches, by digest, and the operation that
    /// left it. Cheap enough that the set outlives the full records.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct StuckPath {
        path_sha256: String,
        operation_id: String,
        /// The temporary this record left on the branch. An evicted path can
        /// then still name the copy no later run will refuse.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        temporary: Option<String>,
    }

    fn validate_topology(journal: &Journal) -> Result<(), String> {
        // Every writer bounds this text; a journal that carries more than the
        // bound was not written by this helper, and it would travel on into
        // the observation the core reads.
        if journal.detail.as_ref().is_some_and(|detail| detail.len() > TRANSFER_DETAIL_LIMIT) {
            return Err("array state description too long".into());
        }
        validate_attention(journal)?;
        match (journal.schema, &journal.private) {
            (1, None)
                if journal.spec.cache.is_none()
                    && journal.transfer.is_none()
                    && journal.stuck.is_empty()
                    && journal.stuck_paths.is_empty()
                    && journal.evicted_paths.is_empty()
                    && journal.stuck_evicted == 0
                    && journal.stale_sync_operation.is_none() =>
            {
                Ok(())
            }
            (1, None) => Err("schema 1 does not support an Elastic cache".into()),
            (2, Some(private)) => {
                if private.published && private.anchor.is_none() {
                    return Err("publication without an anchor".into());
                }
                if let Some(anchor) = &private.anchor {
                    if anchor.boot_id != journal.boot_id
                        || anchor.pid <= 1
                        || anchor.start_ticks == 0
                        || anchor.mount_ns_inode == 0
                        || anchor.exe_inode == 0
                        || anchor.union_device == 0
                        || anchor.union_source.is_empty()
                        // Bounded as the journal stores it: escaped, a byte can
                        // cost two.
                        || json_size(&anchor.union_source) > ANCHOR_SOURCE_BYTES
                        || anchor.union_source.chars().any(char::is_control)
                        || anchor.exe_sha256.len() != 64
                        || !anchor
                            .exe_sha256
                            .bytes()
                            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                        || anchor.exe_sha256.bytes().all(|c| c == b'0')
                    {
                        return Err("invalid anchor identity".into());
                    }
                }
                if let Some(service) = &private.service {
                    validate_elastic_uuid(&service.operation_id).map_err(|e| e.to_string())?;
                    if service.operation_id == journal.spec.operation_id {
                        return Err("service uses the Create id".into());
                    }
                }
                if journal.stage == ElasticStage::Ready
                    && (!private.published || private.anchor.is_none()
                        || private.service.as_ref().is_some_and(|service| {
                            service.mode == ElasticServiceMode::Hold || service.pending
                        }))
                {
                    return Err("Ready without a confirmed publication".into());
                }
                if let Some(transfer) = &journal.transfer {
                    validate_elastic_uuid(&transfer.operation_id).map_err(|e| e.to_string())?;
                    validate_elastic_uuid(&transfer.resume_operation_id).map_err(|e| e.to_string())?;
                    transfer.rules.validate().map_err(|e| e.to_string())?;
                    let temporary_prefix = format!(".tentanas-transfer-{}-", transfer.operation_id);
                    if transfer.operation_id == journal.spec.operation_id
                        || transfer.resume_operation_id == journal.spec.operation_id
                        || transfer.operation_id == transfer.resume_operation_id
                        || transfer.target.as_ref().is_some_and(|disk| {
                            !(1..=journal.spec.data.len()).any(|index| disk == &format!("d{index}"))
                        })
                        || (transfer.current.is_some() && transfer.target.is_none())
                        || transfer
                            .current
                            .as_ref()
                            .is_some_and(|file| !valid_transfer_record(file, &temporary_prefix))
                        || transfer.moved_files > transfer.sequence
                        || transfer.issues.len() > TRANSFER_ISSUE_LIMIT
                        || transfer.issues.iter().any(|issue| {
                            issue.path.len() > TRANSFER_TEXT_LIMIT || issue.reason.len() > TRANSFER_TEXT_LIMIT
                        })
                        || transfer.detail.as_ref().is_some_and(|detail| detail.len() > TRANSFER_DETAIL_LIMIT)
                        || transfer.current_failed.as_ref().is_some_and(|reason| reason.len() > TRANSFER_DETAIL_LIMIT)
                        || (transfer.current_failed.is_some() && transfer.current.is_none())
                    {
                        return Err("invalid durable transfer journal".into());
                    }
                    if (transfer.phase == ElasticMoverPhase::Complete && transfer.current.is_some())
                        || (transfer.finished_at.is_some()
                        && ((transfer.current.is_some() && transfer.current_failed.is_none())
                            || !matches!(
                                transfer.phase,
                                ElasticMoverPhase::Complete | ElasticMoverPhase::NeedsAttention
                            )))
                        || (transfer.phase == ElasticMoverPhase::Complete
                            && (transfer.finished_at.is_none() || transfer_sync_owed(journal, transfer)))
                    {
                        return Err("finished transfer without a consistent state".into());
                    }
                }
                if journal
                    .stale_sync_operation
                    .as_ref()
                    .is_some_and(|operation| validate_elastic_uuid(operation).is_err())
                    || (journal.stale_sync_operation.is_some() && journal.stale_parity_bytes.is_none())
                {
                    return Err("invalid marker of a failed mover Sync".into());
                }
                // A digest is evicted only when the skip set is FULL, and
                // nothing else ever removes a path, so a non-zero eviction
                // count cannot stand over an empty set. A value invariant, so
                // it holds whether the list went missing as a dropped key or
                // as an edit - unlike the key-presence rule in
                // `decode_journal`, which can only speak for journals this
                // helper family wrote.
                if journal.stuck_evicted > 0 && journal.stuck_paths.is_empty() {
                    return Err("evicted paths without a skip list".into());
                }
                if journal.stuck.len() > STUCK_LIMIT
                    || !journal.stuck.iter().all(|record| valid_stuck_record(&journal.spec, record))
                {
                    return Err("invalid stuck record history".into());
                }
                let digest = |value: &str| {
                    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                };
                let valid_path = |path: &StuckPath| {
                    digest(&path.path_sha256)
                        && validate_elastic_uuid(&path.operation_id).is_ok()
                        && path.operation_id != journal.spec.operation_id
                        && path.temporary.as_deref().is_none_or(|name| {
                            name.strip_prefix(&format!(".tentanas-transfer-{}-", path.operation_id))
                                .is_some_and(|sequence| {
                                    !sequence.is_empty()
                                        && sequence.len() <= TEMPORARY_SEQUENCE_DIGITS
                                        && sequence.bytes().all(|b| b.is_ascii_digit())
                                })
                        })
                };
                if journal.evicted_paths.len() > EVICTED_RING
                    || !journal.evicted_paths.iter().all(valid_path)
                    || journal.evicted_paths.len() as u64 > journal.stuck_evicted
                {
                    return Err("invalid ring of evicted paths".into());
                }
                if journal.stuck_paths.len() > STUCK_PATH_LIMIT
                    || !journal.stuck_paths.iter().enumerate().all(|(index, path)| {
                        valid_path(path)
                            && !journal.stuck_paths[..index]
                                .iter()
                                .any(|earlier| earlier.path_sha256 == path.path_sha256)
                    })
                    // Every full record is one of the skipped paths, unless
                    // the skip set was already full when it was kept.
                    || !(journal.stuck_paths.len() >= STUCK_PATH_LIMIT
                        || journal.stuck.iter().all(|record| {
                            journal
                                .stuck_paths
                                .iter()
                                .any(|path| path.path_sha256 == record.path_sha256)
                        }))
                {
                    return Err("invalid skip list".into());
                }
                Ok(())
            }
            _ => Err("journal schema and topology disagree".into()),
        }
    }

    /// The recorded cause and the state it explains. A cause never stands on
    /// a Ready array, and an add's cause names the journal's last data slot -
    /// the one slot an undo may remove.
    fn validate_attention(journal: &Journal) -> Result<(), String> {
        let Some(attention) = &journal.attention else {
            return Ok(());
        };
        if journal.stage == ElasticStage::Ready {
            return Err("attention cause on a Ready array".into());
        }
        match attention {
            ElasticAttention::ParityRun { operation_id, kind } => {
                validate_elastic_uuid(operation_id).map_err(|e| e.to_string())?;
                if operation_id == &journal.spec.operation_id {
                    return Err("attention cause carrying the Create id".into());
                }
                if let ElasticSnapraidKind::Fix { disk } = kind {
                    validate_data_branch_name(disk).map_err(|e| e.to_string())?;
                }
            }
            ElasticAttention::AddDisk { disk_id, .. } => {
                if journal.spec.data.len() < 2
                    || journal.spec.data.last().is_none_or(|last| &last.disk_id != disk_id)
                {
                    return Err("the add cause does not name the last data slot".into());
                }
            }
            ElasticAttention::Other => (),
        }
        Ok(())
    }

    /// THE ONE WRITER of `NeedsAttention` with a cause (H1). A recorded fact -
    /// a failed parity run, an unfinished add - outranks `Other`: a Restore
    /// or a dissolve that fails over it does not make the fault go away, so
    /// the fact stays and only the detail says what happened last.
    fn enter_attention(journal: &mut Journal, cause: ElasticAttention, detail: &str) {
        let keep = cause == ElasticAttention::Other
            && matches!(
                journal.attention,
                Some(ElasticAttention::ParityRun { .. } | ElasticAttention::AddDisk { .. })
            );
        if !keep {
            journal.attention = Some(cause);
        }
        journal.stage = ElasticStage::NeedsAttention;
        journal.detail = Some(bounded_text(detail, TRANSFER_DETAIL_LIMIT));
    }

    /// The admission facts of a journal.
    fn journal_admission(journal: &Journal) -> ElasticAdmission<'_> {
        ElasticAdmission {
            stage: journal.stage,
            pending: journal.pending.is_some(),
            transfer_open: journal
                .transfer
                .as_ref()
                .is_some_and(|transfer| transfer.finished_at.is_none()),
            attention: journal.attention.as_ref(),
        }
    }

    /// A Sync that failed may have rewritten part of parity: the stale marker
    /// says so, and on a schema-2 journal the run that left it is named. A
    /// schema-1 journal carries no such name (`validate_topology`); the
    /// recorded cause names the run there.
    fn mark_failed_sync(journal: &mut Journal, operation_id: &str) {
        journal.stale_parity_bytes.get_or_insert(0);
        if journal.private.is_some() {
            journal.stale_sync_operation = Some(operation_id.to_string());
        }
    }

    /// H6: a Sync, Scrub or Fix a 0.13.0 helper recorded as failed kept its
    /// `Pending::Maintenance` next to the finished run, and nothing ever
    /// cleared it - every operation refused the array, Restore included. The
    /// run finished and its verdict is recorded, so the intent is settled
    /// here into the cause it always was. A run still `Running` is NOT
    /// touched: that one is an interrupted attempt Restore closes as such.
    /// Returns whether the journal changed; the caller saves it under the
    /// array lock.
    fn normalise_pinned_parity_run(journal: &mut Journal) -> bool {
        let Some(Pending::Maintenance { operation_id, kind }) = journal.pending.clone() else {
            return false;
        };
        if !journal.last_run.as_ref().is_some_and(|run| {
            run.operation_id == operation_id
                && run.kind == kind
                && run.finished_at.is_some()
                && matches!(run.outcome, ElasticSnapraidOutcome::Failed | ElasticSnapraidOutcome::NeedsAttention)
        }) {
            return false;
        }
        journal.pending = None;
        if kind == ElasticSnapraidKind::Sync {
            mark_failed_sync(journal, &operation_id);
        }
        let detail = journal.detail.clone().unwrap_or_else(|| "failed SnapRAID operation".into());
        enter_attention(journal, ElasticAttention::ParityRun { operation_id, kind }, &detail);
        true
    }

    fn valid_stuck_record(spec: &ElasticCreateSpec, record: &ElasticStuckRecord) -> bool {
        let hex = |value: &str| {
            value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        let text = |value: &str| {
            !value.is_empty() && value.len() <= TRANSFER_TEXT_LIMIT && !value.chars().any(char::is_control)
        };
        let pin = |pin: &ElasticFilePin| pin.sha256.as_deref().is_none_or(hex);
        let prefix = format!(".tentanas-transfer-{}-", record.operation_id);
        validate_elastic_uuid(&record.operation_id).is_ok()
            && record.operation_id != spec.operation_id
            && text(&record.path)
            && hex(&record.path_sha256)
            && text(&record.reason)
            && record
                .target
                .as_ref()
                .is_none_or(|disk| (1..=spec.data.len()).any(|index| disk == &format!("d{index}")))
            && record.temporary.as_deref().is_none_or(|name| {
                name.strip_prefix(&prefix).is_some_and(|sequence| {
                    !sequence.is_empty()
                        && sequence.len() <= TEMPORARY_SEQUENCE_DIGITS
                        && sequence.bytes().all(|b| b.is_ascii_digit())
                })
            })
            && pin(&record.source)
            && record.temporary_copy.as_ref().is_none_or(pin)
            && record.destination.as_ref().is_none_or(pin)
    }

    /// The operation record and the pending that must go with it. `load` and
    /// `save` run the same check, so no state is written that could not be
    /// read back.
    fn validate_operation_record(journal: &Journal) -> Result<(), String> {
        if let Some(run) = &journal.last_run {
            validate_elastic_uuid(&run.operation_id).map_err(|e| e.to_string())?;
            if run.operation_id == journal.spec.operation_id || run.outcome == ElasticSnapraidOutcome::Refused {
                return Err("foreign operation record".into());
            }
            let pending = Some(Pending::Maintenance { operation_id: run.operation_id.clone(), kind: run.kind.clone() });
            // Only the mover's own coupled Sync that ended without success
            // pins no pending: it left parity marked stale instead, so the
            // array may mount (and remount after a boot) around it.
            let stale_mover_sync = (run.kind == ElasticSnapraidKind::Sync
                && run.finished_at.is_some()
                && journal.stale_parity_bytes.is_some()
                && journal.stale_sync_operation.as_deref() == Some(run.operation_id.as_str()))
                || (run.kind != ElasticSnapraidKind::Sync
                    && run.outcome == ElasticSnapraidOutcome::NeedsAttention
                    && run.finished_at.is_some()
                    && journal.interrupted_operation.as_deref() == Some(run.operation_id.as_str()))
                // A failed run whose verdict is recorded as the array's cause
                // holds no intent: nothing of it is still in flight (I1).
                || (run.finished_at.is_some()
                    && journal.attention.as_ref().is_some_and(|attention| {
                        matches!(attention, ElasticAttention::ParityRun { operation_id, kind }
                            if *operation_id == run.operation_id && *kind == run.kind)
                    }));
            // A repair that wrote nothing changed nothing, so it holds no
            // intent: it is terminal with no pending, like a success.
            if run.outcome == ElasticSnapraidOutcome::NothingRepaired {
                if run.finished_at.is_none() || journal.pending == pending {
                    return Err("operation result and pending disagree".into());
                }
                return Ok(());
            }
            if (run.outcome == ElasticSnapraidOutcome::Running && (run.finished_at.is_some() || journal.pending != pending))
                || (matches!(run.outcome, ElasticSnapraidOutcome::Failed | ElasticSnapraidOutcome::NeedsAttention)
                    && journal.pending != pending
                    && !stale_mover_sync)
                || (run.outcome == ElasticSnapraidOutcome::Succeeded && (run.finished_at.is_none() || journal.pending == pending))
                // A Sync that skipped changing files is finished, pins nothing,
                // and is exactly what left parity marked out of date.
                || (run.outcome == ElasticSnapraidOutcome::Partial
                    && (!stale_mover_sync || journal.pending == pending)) {
                return Err("operation result and pending disagree".into());
            }
        }
        if let Some(Pending::Maintenance { operation_id, kind }) = &journal.pending {
            if !journal.last_run.as_ref().is_some_and(|run| &run.operation_id == operation_id && &run.kind == kind) {
                return Err("pending without a matching operation record".into());
            }
        }
        Ok(())
    }

    fn decode_journal(bytes: &[u8]) -> Result<Journal, String> {
        let raw: serde_json::Value =
            serde_json::from_slice(bytes).map_err(|e| format!("journal: {e}"))?;
        let object = raw.as_object().ok_or("the journal is not an object")?;
        match object.get("schema").and_then(serde_json::Value::as_u64) {
            Some(1) if !object.contains_key("private") => (),
            Some(2)
                if object
                    .get("private")
                    .and_then(serde_json::Value::as_object)
                    .is_some_and(|private| {
                        private.contains_key("anchor") && private.contains_key("published")
                    }) =>
            {}
            _ => return Err("schema and private section disagree".into()),
        }
        // A journal whose writer says it wrote every context-critical key must
        // still have all of them: for those journals an absent key is a field
        // that was REMOVED, and `#[serde(default)]` would turn it into "that
        // never happened" - no transfer in flight, parity current, no stuck
        // history, an empty skip set. `fields_complete` explains the rest.
        if object.get("fields_complete").and_then(serde_json::Value::as_bool) == Some(true) {
            if let Some(missing) = [
                "transfer",
                "stale_parity_bytes",
                "stuck",
                "stuck_paths",
                "stuck_evicted",
                "evicted_paths",
            ]
            .into_iter()
            .find(|key| !object.contains_key(*key))
            {
                return Err(format!("journal without the required field '{missing}'"));
            }
        }
        let journal: Journal = serde_json::from_slice(bytes).map_err(|e| format!("journal: {e}"))?;
        validate_topology(&journal)?;
        Ok(journal)
    }

    struct Root {
        path: PathBuf,
        uid: u32,
        node_lock: File,
    }

    fn private_file(path: &Path, uid: u32) -> Result<File, String> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file()
            || metadata.uid() != uid
            || metadata.nlink() != 1
            || metadata.mode() & 0o777 != 0o600
        {
            return Err(format!("foreign file or permissions {}", path.display()));
        }
        Ok(file)
    }

    fn directory(path: &Path, private: bool, uid: u32) -> Result<(), String> {
        let mut current = PathBuf::from("/");
        for component in path.components().skip(1) {
            if !matches!(component, std::path::Component::Normal(_)) {
                return Err("invalid directory path".into());
            }
            current.push(component);
            match std::fs::symlink_metadata(&current) {
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::DirBuilder::new()
                        .mode(0o700)
                        .create(&current)
                        .map_err(|e| format!("directory {}: {e}", current.display()))?;
                    File::open(current.parent().ok_or("no parent")?)
                        .and_then(|f| f.sync_all())
                        .map_err(|e| e.to_string())?;
                }
                Err(e) => return Err(e.to_string()),
            }
            let metadata = std::fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || (metadata.uid() != 0 && metadata.uid() != uid)
                || (metadata.mode() & 0o022 != 0 && metadata.mode() as libc::mode_t & libc::S_ISVTX == 0)
                || (private
                    && current == path
                    && (metadata.uid() != uid || metadata.mode() & 0o777 != 0o700))
            {
                return Err(format!("unsafe directory {}", current.display()));
            }
        }
        Ok(())
    }

    fn lock(path: &Path, uid: u32) -> Result<File, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|e| e.to_string())?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file()
            || metadata.uid() != uid
            || metadata.nlink() != 1
            || metadata.mode() & 0o777 != 0o600
        {
            return Err("foreign Elastic lock file".into());
        }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(format!("{ELASTIC_BUSY} {}", std::io::Error::last_os_error()));
        }
        Ok(file)
    }

    impl Root {
        fn open(path: &Path, uid: u32) -> Result<Self, String> {
            directory(path, true, uid)?;
            let node_lock = lock(&path.join(".storage.lock"), uid)?;
            // The node lock is held: nothing else writes here, so every
            // journal temporary in this private directory is a leftover of a
            // write that never finished. Only those are removed.
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    if entry.file_name().to_str().is_some_and(own_temporary) {
                        let _ = remove_stale_temporary(&entry.path(), uid);
                    }
                }
            }
            Ok(Self {
                path: path.to_path_buf(),
                uid,
                node_lock,
            })
        }

        fn array_lock(&self, id: &str) -> Result<File, String> {
            validate_elastic_uuid(id).map_err(|e| e.to_string())?;
            lock(&self.path.join(format!("{id}.lock")), self.uid)
        }

        fn load(&self, id: &str) -> Result<Journal, String> {
            validate_elastic_uuid(id).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            private_file(&self.path.join(format!("{id}.json")), self.uid)?
                .take(JOURNAL_LIMIT + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() as u64 > JOURNAL_LIMIT {
                return Err("journal too large".into());
            }
            let journal = decode_journal(&bytes)?;
            journal.spec.validate().map_err(|e| e.to_string())?;
            validate_elastic_uuid(&journal.boot_id).map_err(|e| e.to_string())?;
            if journal.spec.array_id != id
                || journal.formatted.iter().enumerate().any(|(i, role)| {
                    role_disk(&journal.spec, *role).is_err()
                        || journal.formatted[..i].contains(role)
                })
            {
                return Err("inconsistent Elastic journal".into());
            }
            validate_operation_record(&journal)?;
            Ok(journal)
        }

        /// What every journal on this node claims, read so that ONE journal
        /// this helper cannot load as a whole does not take the node down.
        ///
        /// A journal whose full decode fails (a phase an older helper wrote, a
        /// broken invariant) still carries a readable `spec`, and the spec is
        /// all a claim needs: the array's name, its disks and its paths. That
        /// journal keeps its own per-array error on every command that loads
        /// it. Only a file whose spec cannot be recovered at all is listed as
        /// `unreadable`: it names its array id and why.
        fn claims(&self) -> Result<Claims, String> {
            let mut claims = Claims::default();
            for entry in std::fs::read_dir(&self.path).map_err(|e| e.to_string())? {
                let path = entry.map_err(|e| e.to_string())?.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let id = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or("journal name")?
                    .to_string();
                match self.load(&id) {
                    Ok(journal) => claims.arrays.push(Claim {
                        anchored: Some(journal.private.as_ref().is_some_and(|private| private.anchor.is_some())),
                        spec: journal.spec,
                        load_error: None,
                    }),
                    Err(error) => match self.recover_spec(&id) {
                        Ok(spec) => claims.arrays.push(Claim { spec, anchored: None, load_error: Some(error) }),
                        Err(recovery) => claims.unreadable.push(format!("{id}: {error}; {recovery}")),
                    },
                }
            }
            Ok(claims)
        }

        /// The persisted intention alone, from a journal whose whole decode
        /// failed. It is held to the same checks as a loaded one: our own
        /// private file, the spec's validation, and the file's name.
        fn recover_spec(&self, id: &str) -> Result<ElasticCreateSpec, String> {
            validate_elastic_uuid(id).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            private_file(&self.path.join(format!("{id}.json")), self.uid)?
                .take(JOURNAL_LIMIT + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() as u64 > JOURNAL_LIMIT {
                return Err("journal too large".into());
            }
            let value: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(|e| format!("journal: {e}"))?;
            let spec: ElasticCreateSpec = serde_json::from_value(
                value.get("spec").cloned().ok_or("journal without a specification")?,
            )
            .map_err(|e| format!("specification: {e}"))?;
            spec.validate().map_err(|e| e.to_string())?;
            if spec.array_id != id {
                return Err("specification of another array".into());
            }
            Ok(spec)
        }

        fn save(&self, journal: &Journal) -> Result<(), String> {
            journal.spec.validate().map_err(|e| e.to_string())?;
            validate_topology(journal)?;
            validate_operation_record(journal)?;
            let target = self.path.join(format!("{}.json", journal.spec.array_id));
            if target.try_exists().map_err(|e| e.to_string())? {
                let old = self.load(&journal.spec.array_id)?;
                if old.spec != journal.spec {
                    return Err("change of the durable Elastic specification".into());
                }
                if old.schema != journal.schema || old.private.is_some() != journal.private.is_some() {
                    return Err("change of the durable Elastic topology".into());
                }
                if old
                    .private
                    .as_ref()
                    .and_then(|private| private.service.as_ref())
                    .is_some()
                    && journal
                        .private
                        .as_ref()
                        .and_then(|private| private.service.as_ref())
                        .is_none()
                {
                    return Err("removal of the Elastic service state".into());
                }
                transfer_transition(&old, journal)?;
            }
            let bytes = serde_json::to_vec(journal).map_err(|e| e.to_string())?;
            // Never persist a state `load` would refuse to read back.
            if bytes.len() as u64 > JOURNAL_LIMIT {
                return Err("the journal would exceed its read limit".into());
            }
            atomic_write(&target, &bytes, self.uid)
        }

        /// Drops one journal, so this node stops claiming the array's disks
        /// and its name.
        ///
        /// IRREVERSIBLE in the one way that matters: the journal is what an
        /// array import reads, so an array whose journal is gone cannot be
        /// taken back even though its disks still carry their filesystems,
        /// their files, the parity file and the snapraid config. That is why
        /// nothing calls this on its own - only a wipe that has been given an
        /// explicit acknowledgement naming this very array, and only for a
        /// journal that is not serving.
        ///
        /// It refuses a journal with an operation in flight for the same
        /// reason `destroy` does: a half-finished mover or transfer is a state
        /// a later Restore has to be able to read.
        fn forget(&self, journal: &Journal) -> Result<(), String> {
            let _array_lock = self.array_lock(&journal.spec.array_id)?;
            forgettable(journal)?;
            self.remove_journal(&journal.spec.array_id)
        }

        /// Whether a wipe's acknowledgement may release this array's journal:
        /// asked BEFORE the disk is erased, so a journal that cannot be
        /// released refuses the wipe instead of outliving it. A journal only
        /// its spec can be read from (W2 of the second review) is releasable:
        /// nothing can operate it - Restore, Destroy and Adopt all need the
        /// whole journal - and without this its disks and its name stay
        /// reserved for good. Whether it still serves is the wipe verdict's
        /// question, answered from the mount table.
        fn releasable(&self, array_id: &str) -> Result<(), String> {
            match self.load(array_id) {
                Ok(journal) => forgettable(&journal),
                Err(error) => self.recover_spec(array_id).map(|_| ()).map_err(|recovery| format!("{error}; {recovery}")),
            }
        }

        /// Releases the journal a wipe was acknowledged for.
        fn release(&self, array_id: &str) -> Result<(), String> {
            match self.load(array_id) {
                Ok(journal) => self.forget(&journal),
                Err(_) => {
                    let _array_lock = self.array_lock(array_id)?;
                    self.recover_spec(array_id)?;
                    self.remove_journal(array_id)
                }
            }
        }

        fn remove_journal(&self, array_id: &str) -> Result<(), String> {
            let target = self.path.join(format!("{array_id}.json"));
            // Validated as ours before it is removed, exactly as a journal
            // write validates its target: a foreign file, a symlink or a mode
            // we did not write is not a journal and is never deleted.
            private_file(&target, self.uid)?;
            std::fs::remove_file(&target).map_err(|e| format!("journal removal: {e}"))?;
            self.remove_walk_registration(array_id);
            File::open(&self.path)
                .and_then(|f| f.sync_all())
                .map_err(|e| e.to_string())
        }

        /// Removes the folder-walk registration (`<id>.walk`) of an array
        /// whose journal is gone (critic wave 7, R2-2 c): nothing can walk
        /// that array again. Best effort, and only a file that is ours and
        /// not held: the node lock is held, so no walk can register
        /// meanwhile (a walk registers under it), and a walk that still holds
        /// the file keeps it.
        fn remove_walk_registration(&self, array_id: &str) {
            let path = self.path.join(format!("{array_id}.walk"));
            let Ok(file) = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&path)
            else {
                return;
            };
            let Ok(metadata) = file.metadata() else { return };
            if !metadata.is_file() || metadata.uid() != self.uid || metadata.nlink() != 1 || metadata.mode() & 0o777 != 0o600 {
                return;
            }
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                let _ = std::fs::remove_file(&path);
            }
        }

        /// Rewrites ONE field of a persisted spec: the owner.
        ///
        /// It cannot go through `save`, and that is the point of it existing -
        /// `save` refuses any spec change ("zmiana trwałej specyfikacji
        /// Elastic"), which is what keeps every other writer from reshaping an
        /// array underneath its own journal. Re-provisioning the addon gives it
        /// a new `org_id`/`addon_id`, and every privileged Elastic command
        /// checks `journal.spec.owner` against the caller's owner before it
        /// acts; an adoption that only wrote the database would therefore be
        /// cosmetic - the array would appear in the UI and every Inspect,
        /// Restore, Sync and mover on it would answer "macierz niedostępna dla
        /// właściciela". So the journal is re-owned here, under the array lock,
        /// with every other invariant `save` checks still enforced.
        ///
        /// Idempotent: a journal that already carries `owner` is not rewritten,
        /// so a retry after a failed database insert is safe.
        fn reown(&self, mut journal: Journal, owner: &ElasticOwner) -> Result<ElasticCreateSpec, String> {
            owner.validate().map_err(|e| e.to_string())?;
            if journal.spec.owner == *owner {
                return Ok(journal.spec);
            }
            journal.spec.owner = owner.clone();
            journal.spec.validate().map_err(|e| e.to_string())?;
            validate_topology(&journal)?;
            validate_operation_record(&journal)?;
            let bytes = serde_json::to_vec(&journal).map_err(|e| e.to_string())?;
            if bytes.len() as u64 > JOURNAL_LIMIT {
                return Err("the journal would exceed its read limit".into());
            }
            atomic_write(
                &self.path.join(format!("{}.json", journal.spec.array_id)),
                &bytes,
                self.uid,
            )?;
            Ok(journal.spec)
        }

        /// Appends ONE data disk to a persisted spec, and nothing else.
        ///
        /// Like `reown` it cannot go through `save`, and for the same reason:
        /// `save` refuses every spec change ("zmiana trwałej specyfikacji
        /// Elastic"), which is what stops any other writer from reshaping an
        /// array underneath its own journal. The array's headline operation is
        /// a spec change, so it needs a road of its own - narrow enough that
        /// "append one data disk" is the only thing it can possibly do.
        ///
        /// WHAT MAKES IT NARROW is that the caller hands over no spec. The
        /// stored journal is re-read here, under the array lock the caller
        /// already holds, and the only edit is a push onto `data` - so there
        /// is no in-memory spec that could have drifted, and no comparison to
        /// get wrong. Every invariant `save` enforces is then re-checked:
        /// `ElasticCreateSpec::validate` is what refuses a 33rd device, a
        /// repeated disk identity and a parity smaller than the array's
        /// largest data disk, all judged on the array the add would produce.
        ///
        /// Idempotent: a journal whose last data disk is already this one is
        /// returned unchanged, so a retry after an interrupted add resumes
        /// instead of appending the same disk twice.
        ///
        /// Returns the journal as it now stands on disk, because the caller
        /// must go on saving THAT: a later `save` still compares against the
        /// stored spec, and an in-memory copy from before the growth would be
        /// refused by the very rule this function exists beside.
        fn grow_data(
            &self,
            array_id: &str,
            disk: &ElasticDiskSpec,
        ) -> Result<Journal, String> {
            let mut journal = self.load(array_id)?;
            if journal.spec.data.last() == Some(disk) {
                return Ok(journal);
            }
            // A disk already present in ANY role is refused by `validate`
            // below as a repeated identity; this says so in the caller's terms
            // first, because "repeated Elastic disk identity" reads as a
            // corrupted journal rather than as "that disk is already yours".
            if journal
                .spec
                .data
                .iter()
                .chain(journal.spec.cache.iter())
                .chain(&journal.spec.parity)
                .any(|member| member.disk_id == disk.disk_id)
            {
                return Err("the disk is already a member of this array".into());
            }
            journal.spec.data.push(disk.clone());
            // THE SAME WRITE records the add as the array's cause (H9). A
            // helper killed anywhere after this point leaves a journal that
            // names the unfinished add, which is what admits its resume and
            // its undo; written separately, a crash in between would leave a
            // grown spec that nothing admits.
            enter_attention(
                &mut journal,
                ElasticAttention::AddDisk { disk_id: disk.disk_id.clone(), joined: false },
                "a data disk addition is in progress",
            );
            journal.spec.validate().map_err(|e| e.to_string())?;
            validate_topology(&journal)?;
            validate_operation_record(&journal)?;
            let bytes = serde_json::to_vec(&journal).map_err(|e| e.to_string())?;
            if bytes.len() as u64 > JOURNAL_LIMIT {
                return Err("the journal would exceed its read limit".into());
            }
            atomic_write(
                &self.path.join(format!("{}.json", journal.spec.array_id)),
                &bytes,
                self.uid,
            )?;
            Ok(journal)
        }

        /// The mirror of `grow_data`, for the undo of an add (H13): removes
        /// ONE data slot - the last, and only while the journal records the
        /// unfinished add of exactly that disk. Like `grow_data` it re-reads
        /// the stored journal under the caller's array lock, so nothing but
        /// the slot, its `formatted` entry, the add's intent and its cause can
        /// change.
        ///
        /// The array goes back to what it was before the add: Ready when its
        /// union is published, otherwise waiting for a Restore.
        fn shrink_data(&self, array_id: &str, disk: &ElasticDiskSpec) -> Result<Journal, String> {
            let mut journal = self.load(array_id)?;
            let slot = journal.spec.data.len();
            if journal.spec.data.last() != Some(disk)
                || !matches!(&journal.attention, Some(ElasticAttention::AddDisk { disk_id, .. }) if *disk_id == disk.disk_id)
                || slot < 2
            {
                return Err("only the unfinished addition of this disk can be undone".into());
            }
            if journal
                .pending
                .as_ref()
                .is_some_and(|pending| !add_owned_pending(pending, slot))
            {
                return Err("undoing an addition needs no other intent".into());
            }
            let role = ElasticRole::Data(u16::try_from(slot).map_err(|_| "slot number")?);
            journal.spec.data.pop();
            journal.formatted.retain(|formatted| *formatted != role);
            journal.pending = None;
            journal.attention = None;
            journal.stage = settled_stage(&journal);
            if journal.stage == ElasticStage::Ready {
                journal.detail = None;
            } else {
                enter_attention(
                    &mut journal,
                    ElasticAttention::Other,
                    "disk addition undone; the array waits for a Restore",
                );
            }
            journal.spec.validate().map_err(|e| e.to_string())?;
            validate_topology(&journal)?;
            validate_operation_record(&journal)?;
            let bytes = serde_json::to_vec(&journal).map_err(|e| e.to_string())?;
            if bytes.len() as u64 > JOURNAL_LIMIT {
                return Err("the journal would exceed its read limit".into());
            }
            atomic_write(
                &self.path.join(format!("{}.json", journal.spec.array_id)),
                &bytes,
                self.uid,
            )?;
            Ok(journal)
        }

        /// DORMANT: disk replacement is withdrawn - see the banner on
        /// `execution::replace_data_disk` for why and for what is outstanding.
        ///
        /// Swaps the identity of exactly ONE data slot: the disk that died for
        /// the one that replaces it. Nothing else about the spec can change -
        /// the function reads the stored journal again under the caller's array
        /// lock, writes the five identity fields of one slot and re-runs every
        /// invariant, so a caller holding a stale copy of the journal cannot
        /// smuggle anything else in (and `save` refuses that copy afterwards,
        /// because it refuses any spec change).
        ///
        /// The slot also leaves `formatted`: the replacement carries no
        /// filesystem of this array yet, and that list is what gates the mkfs.
        /// JOURNAL FIRST, DURABLY - a crash between this write and the format
        /// comes back to a journal that names the new disk and calls it
        /// unformatted, which is exactly the state a repeat of the command
        /// resumes from.
        fn replace_data_disk(
            &self,
            array_id: &str,
            slot: usize,
            disk: &ElasticDiskSpec,
        ) -> Result<Journal, String> {
            let mut journal = self.load(array_id)?;
            let role = ElasticRole::Data(u16::try_from(slot + 1).map_err(|_| "slot number")?);
            let old = journal.spec.data.get(slot).ok_or("the array has no such data slot")?.clone();
            if &old == disk {
                // A repeat: the swap is already durable. The mkfs is gated by
                // `formatted`, so the caller goes on from wherever it stopped.
                return Ok(journal);
            }
            if journal
                .spec
                .data
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != slot)
                .map(|(_, member)| member)
                .chain(journal.spec.cache.iter())
                .chain(&journal.spec.parity)
                .any(|member| member.disk_id == disk.disk_id)
            {
                return Err("the disk is already a member of this array".into());
            }
            let slot_spec = journal.spec.data.get_mut(slot).ok_or("the array has no such data slot")?;
            slot_spec.disk_id = disk.disk_id.clone();
            slot_spec.wwn = disk.wwn.clone();
            slot_spec.serial = disk.serial.clone();
            slot_spec.bytes = disk.bytes;
            slot_spec.expected_uuid = disk.expected_uuid.clone();
            journal.formatted.retain(|formatted| *formatted != role);
            journal.spec.validate().map_err(|e| e.to_string())?;
            validate_topology(&journal)?;
            validate_operation_record(&journal)?;
            let bytes = serde_json::to_vec(&journal).map_err(|e| e.to_string())?;
            if bytes.len() as u64 > JOURNAL_LIMIT {
                return Err("the journal would exceed its read limit".into());
            }
            atomic_write(
                &self.path.join(format!("{}.json", journal.spec.array_id)),
                &bytes,
                self.uid,
            )?;
            Ok(journal)
        }

        fn reserve(
            &self,
            spec: &ElasticCreateSpec,
            boot_id: String,
            guard: impl FnOnce() -> Result<(), String>,
        ) -> Result<Journal, String> {
            spec.validate().map_err(|e| e.to_string())?;
            let journals = self.claims()?.complete()?;
            if journals.iter().any(|j| j.spec.array_id == spec.array_id) {
                return Err("the array already has a journal; Create is not repeated".into());
            }
            claims_guard(&journals, spec)?;
            guard()?;
            let journal = Journal {
                schema: 2,
                spec: spec.clone(),
                stage: ElasticStage::Prepared,
                formatted: Vec::new(),
                pending: None,
                boot_id,
                sync_completed_at: None,
                detail: None,
                last_run: None,
                private: Some(PrivateTopology { anchor: None, published: false, service: None }),
                transfer: None,
                stale_parity_bytes: None,
                stale_sync_operation: None,
                interrupted_operation: None,
                attention: None,
                stuck: Vec::new(),
                stuck_paths: Vec::new(),
                stuck_evicted: 0,
                evicted_paths: Vec::new(),
                fields_complete: true,
                extra: serde_json::Map::new(),
            };
            self.save(&journal)?;
            Ok(journal)
        }
    }

    /// Journal writes land through a private temporary in the same private
    /// directory, named after this process and the write.
    const TEMP_PREFIX: &str = ".elastic-";
    const TEMP_SUFFIX: &str = ".new";

    /// Whether a name is one of our own journal temporaries.
    fn own_temporary(name: &str) -> bool {
        name.strip_prefix(TEMP_PREFIX)
            .and_then(|rest| rest.strip_suffix(TEMP_SUFFIX))
            .is_some_and(|middle| {
                let mut parts = middle.split('-');
                let attributed = |part: Option<&str>| {
                    part.is_some_and(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                };
                attributed(parts.next()) && attributed(parts.next()) && parts.next().is_none()
            })
    }

    /// Removes a leftover journal temporary this executor can attribute to
    /// itself: our name pattern, in our own private directory, a plain 0600
    /// file of ours with one link. Nothing else is ever removed, and the
    /// exclusive node lock means no other executor can be writing one.
    fn remove_stale_temporary(path: &Path, uid: u32) -> Result<(), String> {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if !metadata.is_file()
            || metadata.file_type().is_symlink()
            || metadata.uid() != uid
            || metadata.nlink() != 1
            || metadata.mode() & 0o777 != 0o600
        {
            return Err(format!("a write leftover does not belong to the executor: {}", path.display()));
        }
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }

    fn atomic_write(target: &Path, bytes: &[u8], uid: u32) -> Result<(), String> {
        let parent = target.parent().ok_or("no directory to write in")?;
        directory(parent, false, uid)?;
        match std::fs::symlink_metadata(target) {
            Ok(_) => {
                private_file(target, uid)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.to_string()),
        }
        let sequence = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            "{TEMP_PREFIX}{}-{sequence}{TEMP_SUFFIX}",
            std::process::id()
        ));
        let create = || {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&candidate)
        };
        let mut file = match create() {
            Ok(file) => file,
            // A hard reset can leave a temporary behind and a later boot can
            // reuse its pid. Nothing live owns that name: this process is the
            // only one holding this pid, this write is the only user of this
            // sequence, and the node lock excludes every other executor.
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                remove_stale_temporary(&candidate, uid)?;
                create().map_err(|e| e.to_string())?
            }
            Err(error) => return Err(error.to_string()),
        };
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| e.to_string())?;
        std::fs::rename(&candidate, target).map_err(|e| e.to_string())?;
        File::open(parent)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())
    }

    fn role_disk(spec: &ElasticCreateSpec, role: ElasticRole) -> Result<&ElasticDiskSpec, String> {
        match role {
            ElasticRole::Data(i) => spec.data.get(usize::from(i).wrapping_sub(1)),
            ElasticRole::Cache => spec.cache.as_ref(),
            ElasticRole::Parity(i) => spec.parity.get(usize::from(i).wrapping_sub(1)),
        }
        .ok_or_else(|| "unknown journal role".into())
    }

    fn boot_id() -> Result<String, String> {
        let value = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_err(|e| e.to_string())?;
        let value = value.trim().to_string();
        validate_elastic_uuid(&value).map_err(|e| e.to_string())?;
        Ok(value)
    }

    fn tool(candidates: &[&str]) -> Result<PathBuf, String> {
        candidates
            .iter()
            .map(Path::new)
            .find(|p| p.is_file())
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("tool missing: {}", candidates[0]))
    }

    fn process_command(
        program: &Path,
        args: &[String],
        with_stdin: bool,
        locks: &[RawFd],
    ) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("LC_ALL", "C")
            .stdin(if with_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let inherited = locks.to_vec();
        unsafe {
            command.pre_exec(move || {
                for fd in &inherited {
                    if libc::fcntl(*fd, libc::F_SETFD, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        command
    }

    fn run(
        program: &Path,
        args: &[String],
        payload: Option<&[u8]>,
        locks: &[RawFd],
    ) -> Result<Output, String> {
        let mut child = process_command(program, args, payload.is_some(), locks)
            .spawn()
            .map_err(|e| format!("{}: {e}", program.display()))?;
        std::thread::scope(|scope| {
            let writer = payload.map(|payload| {
                let stdin = child.stdin.take();
                scope.spawn(move || {
                    stdin
                        .ok_or_else(|| "no child stdin".to_string())?
                        .write_all(payload)
                        .map_err(|e| format!("stdin: {e}"))
                })
            });
            let output = child.wait_with_output().map_err(|e| e.to_string());
            if let Some(writer) = writer {
                writer.join().map_err(|_| "stdin thread failed")??;
            }
            output
        })
    }

    fn success(output: Output) -> Result<String, String> {
        if !output.status.success() {
            return Err(format!(
                "tool {:?}: {}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        String::from_utf8(output.stdout).map_err(|e| e.to_string())
    }

    #[derive(Clone, Debug)]
    struct Device {
        path: String,
        kernel: String,
        bytes: u64,
        wwn: Option<String>,
        serial: Option<String>,
        major_minor: String,
        occupied: bool,
    }

    fn field(node: &serde_json::Value, key: &str) -> Option<String> {
        node.get(key)
            .and_then(|v| v.as_str())
            .filter(|v| !v.trim().is_empty())
            .map(|s| s.trim().to_string())
    }

    fn inventory() -> Result<Vec<Device>, String> {
        let output = run(
            &tool(&["/usr/bin/lsblk", "/bin/lsblk"])?,
            &[
                "--json".into(),
                "--bytes".into(),
                "--paths".into(),
                "--output".into(),
                "NAME,KNAME,PATH,TYPE,SIZE,WWN,SERIAL,MAJ:MIN,RO,MOUNTPOINTS".into(),
            ],
            None,
            &[],
        )?;
        let value: serde_json::Value =
            serde_json::from_str(&success(output)?).map_err(|e| e.to_string())?;
        let nodes = value
            .get("blockdevices")
            .and_then(|v| v.as_array())
            .ok_or("no inventory")?;
        let mut result = Vec::new();
        for node in nodes {
            if field(node, "type").as_deref() != Some("disk") {
                continue;
            }
            let path = field(node, "path").ok_or("no device path")?;
            validate_branch_device(&path).map_err(|e| e.to_string())?;
            let kernel = Path::new(&path)
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or("no device name")?
                .to_string();
            let bytes = node
                .get("size")
                .and_then(|v| v.as_u64())
                .ok_or("no device size")?;
            let major_minor = field(node, "maj:min").ok_or("no maj:min")?;
            let mounts = node
                .get("mountpoints")
                .and_then(|v| v.as_array())
                .ok_or("no mountpoints list")?;
            let ro = node
                .get("ro")
                .and_then(|v| v.as_bool())
                .ok_or("no ro flag")?;
            let occupied = ro
                || mounts.iter().any(|v| !v.is_null())
                || node
                    .get("children")
                    .and_then(|v| v.as_array())
                    .is_some_and(|v| !v.is_empty());
            result.push(Device {
                path,
                kernel,
                bytes,
                major_minor,
                occupied,
                wwn: field(node, "wwn"),
                serial: field(node, "serial"),
            });
        }
        Ok(result)
    }

    /// The ONE device of this node that answers to a (WWN, serial, size)
    /// identity. Shared by the Elastic branch resolver and the wipe, because
    /// both exist to make "the device that used to be called this" impossible:
    /// the whole point is that a kernel name is not an identity.
    ///
    /// A WWN or a serial the caller gave must MATCH, not merely not
    /// contradict: a device that answers on the serial while reporting a
    /// different WWN is a different disk wearing a familiar name.
    fn device_by_identity<'a>(
        devices: &'a [Device],
        wwn: Option<&String>,
        serial: Option<&String>,
        bytes: u64,
    ) -> Result<&'a Device, String> {
        let matches: Vec<_> = devices
            .iter()
            .filter(|d| {
                wwn.is_some_and(|v| d.wwn.as_ref() == Some(v))
                    || serial.is_some_and(|v| d.serial.as_ref() == Some(v))
            })
            .collect();
        if matches.len() != 1 {
            return Err(crate::refusal::wire(
                "elastic_disk_missing",
                &[],
                "a disk of the array is absent, or its identity matches more than one device",
            ));
        }
        let d = matches[0];
        if d.bytes != bytes
            || wwn.is_some_and(|v| d.wwn.as_ref() != Some(v))
            || serial.is_some_and(|v| d.serial.as_ref() != Some(v))
        {
            return Err(crate::refusal::wire(
                "elastic_disk_changed",
                &[("disk", &d.kernel)],
                "the device reports another identity or size than the journal records",
            ));
        }
        Ok(d)
    }

    fn identity_device<'a>(
        disk: &ElasticDiskSpec,
        devices: &'a [Device],
    ) -> Result<&'a Device, String> {
        device_by_identity(devices, disk.wwn.as_ref(), disk.serial.as_ref(), disk.bytes)
    }

    /// The inventory row still describes the device node it was read from: a
    /// block device, and the same `maj:min`. Checked apart from the identity
    /// match so the wipe can run it on a device it resolved by identity
    /// WITHOUT inventing an `ElasticDiskSpec` to ask with.
    fn confirm_device(d: &Device) -> Result<(), String> {
        let metadata = std::fs::metadata(&d.path).map_err(|e| e.to_string())?;
        let actual = format!(
            "{}:{}",
            libc::major(metadata.rdev() as libc::dev_t),
            libc::minor(metadata.rdev() as libc::dev_t)
        );
        if !metadata.file_type().is_block_device() || actual != d.major_minor {
            return Err("the device changed while it was read".into());
        }
        Ok(())
    }

    fn resolve<'a>(disk: &ElasticDiskSpec, devices: &'a [Device]) -> Result<&'a Device, String> {
        let d = identity_device(disk, devices)?;
        confirm_device(d)?;
        Ok(d)
    }

    fn probe_fs(device: &Device) -> Result<BTreeMap<String, String>, String> {
        let output = run(
            &tool(&["/usr/sbin/blkid", "/sbin/blkid", "/usr/bin/blkid"])?,
            &[
                "-p".into(),
                "-o".into(),
                "export".into(),
                device.path.clone(),
            ],
            None,
            &[],
        )?;
        parse_blkid(output)
    }

    fn parse_blkid(output: Output) -> Result<BTreeMap<String, String>, String> {
        if output.status.code() == Some(2) && output.stdout.is_empty() && output.stderr.is_empty() {
            return Ok(BTreeMap::new());
        }
        if !output.stderr.is_empty() {
            return Err("blkid read diagnostics".into());
        }
        let text = success(output)?;
        let mut fields = BTreeMap::new();
        for line in text.lines() {
            let (key, value) = line.split_once('=').ok_or("unreadable blkid output")?;
            if key.is_empty()
                || value.is_empty()
                || fields.insert(key.into(), value.into()).is_some()
            {
                return Err("ambiguous blkid output".into());
            }
        }
        if fields.is_empty() {
            return Err("empty output of a successful blkid".into());
        }
        Ok(fields)
    }

    /// Every signature `wipefs --no-act --json` reports, in the order it
    /// prints them. A document without the `signatures` array is not an empty
    /// device, it is an answer this code does not understand, and it errors -
    /// which is what keeps "wipefs said nothing" from reading as "the disk is
    /// blank".
    fn parse_wipefs_signatures(output: Output) -> Result<Vec<WipedSignature>, String> {
        if !output.stderr.is_empty() {
            return Err("wipefs read diagnostics".into());
        }
        let value: serde_json::Value = serde_json::from_str(&success(output)?)
            .map_err(|e| format!("unreadable wipefs output: {e}"))?;
        let rows = value
            .get("signatures")
            .and_then(|v| v.as_array())
            .ok_or("wipefs without a signature list")?;
        let mut out = Vec::new();
        for row in rows {
            let text = |key: &str| row.get(key).and_then(|v| v.as_str()).map(str::to_string);
            out.push(WipedSignature {
                kind: text("type").ok_or("wipefs signature without a type")?,
                offset: text("offset").unwrap_or_default(),
                label: text("label"),
                uuid: text("uuid"),
            });
        }
        Ok(out)
    }

    fn parse_blank_wipefs(output: Output) -> Result<(), String> {
        if parse_wipefs_signatures(output)?.is_empty() {
            Ok(())
        } else {
            Err("wipefs did not confirm a blank device".into())
        }
    }

    fn clean_device(device: &Device) -> Result<(), String> {
        let busy = |why: &str| crate::refusal::wire("elastic_disk_busy", &[("disk", &device.kernel)], why);
        if device.occupied {
            return Err(busy("the device has partitions or a mount, or is read-only"));
        }
        if std::fs::read_dir(format!("/sys/class/block/{}/holders", device.kernel))
            .map_err(|e| e.to_string())?
            .next()
            .transpose()
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err(busy("the device has active holders"));
        }
        if !probe_fs(device)?.is_empty() {
            return Err(crate::refusal::wire(
                "elastic_disk_has_signature",
                &[("disk", &device.kernel)],
                "the device carries a data signature",
            ));
        }
        parse_blank_wipefs(run(
            &tool(&["/usr/sbin/wipefs", "/sbin/wipefs", "/usr/bin/wipefs"])?,
            &["--no-act".into(), "--json".into(), device.path.clone()],
            None,
            &[],
        )?)?;
        let swap = std::fs::read_to_string("/proc/swaps").map_err(|e| e.to_string())?;
        for line in swap.lines().skip(1) {
            let source = line.split_whitespace().next().ok_or("unreadable /proc/swaps")?;
            let metadata = std::fs::metadata(source).map_err(|e| e.to_string())?;
            if metadata.file_type().is_block_device()
                && format!(
                    "{}:{}",
                    libc::major(metadata.rdev() as libc::dev_t),
                    libc::minor(metadata.rdev() as libc::dev_t)
                ) == device.major_minor
            {
                return Err(busy("the device is in use as swap"));
            }
        }
        Ok(())
    }

    fn overlaps(a: &Path, b: &Path) -> bool {
        a.starts_with(b) || b.starts_with(a)
    }

    #[derive(Debug)]
    pub(crate) struct MountRow {
        pub(crate) id: u64,
        pub(crate) path: String,
        pub(crate) major_minor: String,
        pub(crate) root: String,
        pub(crate) filesystem: String,
        pub(crate) source: String,
        pub(crate) mount_options: Vec<String>,
        pub(crate) super_options: Vec<String>,
    }

    pub(crate) fn mount_rows() -> Result<Vec<MountRow>, String> {
        let text = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| e.to_string())?;
        text.lines()
            .map(|line| {
                let (left, right) = line.split_once(" - ").ok_or("unreadable mountinfo")?;
                let left: Vec<_> = left.split_whitespace().collect();
                let right: Vec<_> = right.split_whitespace().collect();
                if left.len() < 6 || right.len() < 3 {
                    return Err("incomplete mountinfo".into());
                }
                let path = left[4]
                    .replace("\\040", " ")
                    .replace("\\011", "\t")
                    .replace("\\012", "\n")
                    .replace("\\134", "\\");
                Ok(MountRow {
                    id: left[0].parse().map_err(|_| "invalid mount id")?,
                    path,
                    major_minor: left[2].into(),
                    root: left[3]
                        .replace("\\040", " ")
                        .replace("\\011", "\t")
                        .replace("\\012", "\n")
                        .replace("\\134", "\\"),
                    filesystem: right[0].into(),
                    source: right[1]
                        .replace("\\040", " ")
                        .replace("\\011", "\t")
                        .replace("\\012", "\n")
                        .replace("\\134", "\\"),
                    mount_options: left[5].split(',').map(str::to_owned).collect(),
                    super_options: right[2].split(',').map(str::to_owned).collect(),
                })
            })
            .collect()
    }

    fn zfs_namespace_clear(name: &str) -> Result<bool, String> {
        let mounts = mount_rows()?;
        let targets = [union_path(name), branch_root(name)];
        if mounts.iter().any(|m| {
            m.filesystem == "zfs"
                && targets
                    .iter()
                    .any(|p| overlaps(Path::new(&m.path), Path::new(p)))
        }) {
            return Ok(false);
        }
        match tool(&["/usr/sbin/zpool", "/sbin/zpool", "/usr/bin/zpool"]) {
            Ok(zpool) => {
                let names = success(run(
                    &zpool,
                    &["list".into(), "-H".into(), "-o".into(), "name".into()],
                    None,
                    &[],
                )?)?;
                if names.lines().any(|n| n == name) {
                    return Ok(false);
                }
                let zfs = tool(&["/usr/sbin/zfs", "/sbin/zfs", "/usr/bin/zfs"])?;
                let output = success(run(
                    &zfs,
                    &[
                        "list".into(),
                        "-H".into(),
                        "-o".into(),
                        "mountpoint".into(),
                        "-t".into(),
                        "filesystem".into(),
                    ],
                    None,
                    &[],
                )?)?;
                Ok(!output
                    .lines()
                    .filter(|p| p.starts_with('/'))
                    .any(|p| targets.iter().any(|t| overlaps(Path::new(p), Path::new(t)))))
            }
            Err(_) => {
                let modules =
                    std::fs::read_to_string("/proc/modules").map_err(|e| e.to_string())?;
                if modules
                    .lines()
                    .any(|l| l.split_whitespace().next() == Some("zfs"))
                    || Path::new("/sys/module/zfs")
                        .try_exists()
                        .map_err(|e| e.to_string())?
                    || mounts.iter().any(|m| m.filesystem == "zfs")
                {
                    return Err("no zfs tool and an unconfirmed ZFS state".into());
                }
                Ok(true)
            }
        }
    }

    fn vacant_namespace(spec: &ElasticCreateSpec, worker: Option<&Worker>) -> Result<(), String> {
        if !zfs_namespace_clear(&spec.name)? {
            return Err(crate::refusal::wire(
                "elastic_name_unavailable",
                &[("array", &spec.name)],
                "a ZFS pool or dataset already uses this name",
            ));
        }
        for path in [
            union_path(&spec.name),
            branch_root(&spec.name),
            config_path(&spec.name),
            format!("{CONFIG_DIR}{}-{CONTENT_FILE}", spec.name),
        ] {
            match std::fs::symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.to_string()),
                Ok(_) => {
                    return Err(crate::refusal::wire(
                        "elastic_name_unavailable",
                        &[("array", &spec.name)],
                        format!("the path {path} already exists"),
                    ))
                }
            }
        }
        let mounts = mount_rows()?;
        if mounts.iter().any(|m| {
            (m.path != "/" && m.path != "/mnt")
                && !(worker.is_some() && m.path == BRANCH_ROOT.trim_end_matches('/') && m.filesystem == "tmpfs")
                && [union_path(&spec.name), branch_root(&spec.name)]
                    .iter()
                    .any(|p| overlaps(Path::new(p), Path::new(&m.path)))
        }) {
            return Err(crate::refusal::wire(
                "elastic_name_unavailable",
                &[("array", &spec.name)],
                "a foreign mount covers the array's paths",
            ));
        }
        Ok(())
    }

    fn layout(spec: &ElasticCreateSpec, devices: &[Device]) -> Result<ElasticSpec, String> {
        layout_with(spec, |disk| resolve(disk, devices).map(|device| device.path.clone()))
    }

    /// The array's layout with every disk resolved to its device path by `path_of`.
    fn layout_with(
        spec: &ElasticCreateSpec,
        mut path_of: impl FnMut(&ElasticDiskSpec) -> Result<String, String>,
    ) -> Result<ElasticSpec, String> {
        let mut value = ElasticSpec {
            name: spec.name.clone(),
            filesystem: spec.filesystem.as_str().into(),
            data: Vec::new(),
            cache: Vec::new(),
            parity: Vec::new(),
            mergerfs: MergerfsOptions::default(),
            snapraid: SnapraidOptions::default(),
        };
        for (i, disk) in spec.data.iter().enumerate() {
            value.data.push(Branch {
                disk: format!("d{}", i + 1),
                device: path_of(disk)?,
            });
        }
        if let Some(disk) = &spec.cache {
            value.cache.push(Branch {
                disk: "c1".into(),
                device: path_of(disk)?,
            });
        }
        for (i, disk) in spec.parity.iter().enumerate() {
            value.parity.push(ParityDisk {
                index: (i + 1) as u8,
                disk: format!("p{}", i + 1),
                device: path_of(disk)?,
            });
        }
        validate_spec(&value).map_err(|e| e.to_string())?;
        Ok(value)
    }

    fn filesystem_matches(
        spec: &ElasticCreateSpec,
        role: ElasticRole,
        device: &Device,
    ) -> Result<(), String> {
        let fields = probe_fs(device)?;
        if fields.get("UUID") != Some(&role_disk(spec, role)?.expected_uuid)
            || fields.get("TYPE").map(String::as_str) != Some(spec.filesystem.as_str())
        {
            return Err(crate::refusal::wire(
                "elastic_disk_foreign_filesystem",
                &[("disk", &device.kernel)],
                "the filesystem UUID or type does not match the journal",
            ));
        }
        Ok(())
    }

    fn branch_mounted(
        spec: &ElasticCreateSpec,
        role: ElasticRole,
        device: &Device,
    ) -> Result<bool, String> {
        let path = mount_path(spec, role);
        let rows = mount_rows()?;
        let found: Vec<_> = rows.iter().filter(|m| m.path == path).collect();
        if found.is_empty() {
            if rows.iter().any(|m| m.major_minor == device.major_minor) {
                return Err(crate::refusal::wire(
                    "elastic_disk_mounted_elsewhere",
                    &[("disk", &device.kernel)],
                    format!("the device is mounted outside {path}"),
                ));
            }
            return Ok(false);
        }
        if found.len() != 1
            || found[0].major_minor != device.major_minor
            || found[0].filesystem != spec.filesystem.as_str()
        {
            return Err("a foreign mount on the branch path".into());
        }
        Ok(true)
    }

    fn union_mounted(spec: &ElasticSpec) -> Result<bool, String> {
        let rows = mount_rows()?;
        let found: Vec<_> = rows
            .iter()
            .filter(|m| m.path == spec.union_path())
            .collect();
        if found.is_empty() {
            return Ok(false);
        }
        if found.len() != 1 || found[0].filesystem != "fuse.mergerfs" {
            return Err("a foreign mount on the union path".into());
        }
        let values: BTreeMap<String, String> = [
            "branches",
            "category.create",
            "cache.files",
            "minfreespace",
            "moveonenospc",
        ]
        .into_iter()
        .map(|key| read_union_option(spec, key).map(|value| (key.into(), value)))
        .collect::<Result<_, _>>()?;
        validate_union_options(spec, &values)?;
        Ok(true)
    }

    /// One runtime option of a LIVE union, read from its `.mergerfs` control
    /// file. Taking the union path rather than a layout is what lets the
    /// add-disk executor ask a running union what it is serving without first
    /// resolving every device of the array.
    fn union_option(union: &Path, option: &str) -> Result<String, String> {
        let path = CString::new(format!("{}/.mergerfs", union.display()))
            .map_err(|e| e.to_string())?;
        let key = CString::new(format!("user.mergerfs.{option}")).map_err(|e| e.to_string())?;
        let mut bytes = vec![0u8; 16384];
        let size = unsafe {
            libc::getxattr(
                path.as_ptr(),
                key.as_ptr(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
                #[cfg(target_vendor = "apple")]
                0,
                #[cfg(target_vendor = "apple")]
                0,
            )
        };
        if size < 0 {
            return Err(format!(
                "branch read: {}",
                std::io::Error::last_os_error()
            ));
        }
        bytes.truncate(size as usize);
        String::from_utf8(bytes).map_err(|e| e.to_string())
    }

    fn read_union_option(spec: &ElasticSpec, option: &str) -> Result<String, String> {
        union_option(Path::new(&spec.union_path()), option)
    }

    /// Branch specs a live union is serving, in its own order. Each entry is
    /// `<path>=<mode>` exactly as mergerfs reports it.
    fn read_union_branches(union: &Path) -> Result<Vec<String>, String> {
        Ok(union_option(union, "srcmounts")?
            .split(':')
            .filter(|entry| !entry.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Adds one branch to a union that is ALREADY MOUNTED, and confirms the
    /// live union came back carrying it.
    ///
    /// MEASURED (2026-09-06, mergerfs 2.42.0): the `+` form of
    /// `user.mergerfs.srcmounts` appends to a running mount - see
    /// `ElasticStep::AddBranch`. Idempotent by reading first, because the xattr
    /// itself is not: a second `+` of the same path would leave the branch in
    /// the list twice, and a retried add-disk must not do that.
    fn add_union_branch(union: &Path, branch: &str) -> Result<(), String> {
        let wanted = branch
            .split_once('=')
            .map(|(path, _)| path)
            .unwrap_or(branch)
            .to_string();
        let present = |branches: &[String]| {
            branches.iter().any(|entry| {
                entry.split_once('=').map(|(path, _)| path).unwrap_or(entry) == wanted
            })
        };
        if present(&read_union_branches(union)?) {
            return Ok(());
        }
        let path = CString::new(format!("{}/.mergerfs", union.display()))
            .map_err(|e| e.to_string())?;
        let key = CString::new("user.mergerfs.srcmounts").map_err(|e| e.to_string())?;
        let value = format!("+{branch}");
        if unsafe {
            libc::setxattr(
                path.as_ptr(),
                key.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                #[cfg(target_vendor = "apple")]
                0,
                0,
            )
        } != 0
        {
            return Err(format!(
                "adding the branch to the union: {}",
                std::io::Error::last_os_error()
            ));
        }
        // POSITIVE evidence, not the return code: a union that accepted the
        // write and did not grow would leave the new disk outside the array
        // while every later check said the add had succeeded.
        if !present(&read_union_branches(union)?) {
            return Err("the union did not take the new branch".into());
        }
        Ok(())
    }

    /// Unmounts one mountpoint, or says why it could not.
    ///
    /// NOT `MNT_DETACH`. A lazy unmount returns success while every process
    /// that still holds the mount goes on using it, so a dissolve would report
    /// an array taken apart while SMB clients kept writing into the union. A
    /// busy mountpoint has to be an error the admin reads.
    fn unmount_path(mountpoint: &Path) -> Result<(), String> {
        let path = cpath_at(mountpoint)?;
        #[cfg(target_vendor = "apple")]
        let result = unsafe { libc::unmount(path.as_ptr(), 0) };
        #[cfg(not(target_vendor = "apple"))]
        let result = unsafe { libc::umount2(path.as_ptr(), 0) };
        if result == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        // Already gone is the state the caller asked for. `EINVAL` is what
        // the kernel answers for "not a mountpoint", which is what a branch
        // of an array that never came up after a reboot looks like.
        if matches!(error.raw_os_error(), Some(libc::EINVAL) | Some(libc::ENOENT)) {
            return Ok(());
        }
        Err(format!("umount {}: {error}", mountpoint.display()))
    }

    fn cpath_at(path: &Path) -> Result<CString, String> {
        CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())
    }

    /// mergerfs `minfreespace` in bytes: the floor every data branch keeps.
    fn min_free_space_bytes(spec: &ElasticSpec) -> Result<u64, String> {
        let size = &spec.mergerfs.min_free_space;
        let digits = size.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let multiplier = match &size[digits.len()..] {
            "" => 1u64,
            "K" => 1 << 10,
            "M" => 1 << 20,
            "G" => 1 << 30,
            "T" => 1 << 40,
            _ => return Err("unsupported runtime minfreespace".into()),
        };
        digits
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_mul(multiplier))
            .ok_or_else(|| "invalid minfreespace".into())
    }

    fn validate_union_options(
        spec: &ElasticSpec,
        values: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let bytes = min_free_space_bytes(spec)?;
        for (key, expected) in [
            ("branches", spec.branch_specs().join(":")),
            ("category.create", spec.mergerfs.create_policy.clone()),
            ("cache.files", spec.mergerfs.cache_files.clone()),
            ("minfreespace", bytes.to_string()),
            (
                "moveonenospc",
                if spec.mergerfs.move_on_enospc {
                    "mfs"
                } else {
                    "false"
                }
                .to_string(),
            ),
        ] {
            if values.get(key) != Some(&expected) {
                return Err(format!("another union option: {key}"));
            }
        }
        Ok(())
    }

    fn capacity(path: &str) -> Result<(u64, u64, u64), String> {
        let path = CString::new(path).map_err(|e| e.to_string())?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let stat = unsafe { stat.assume_init() };
        let unit = stat.f_frsize as u64;
        Ok((
            (stat.f_blocks as u64).saturating_mul(unit),
            (stat.f_blocks as u64)
                .saturating_sub(stat.f_bfree as u64)
                .saturating_mul(unit),
            (stat.f_bavail as u64).saturating_mul(unit),
        ))
    }

    fn observe(journal: &Journal, worker: Option<&Worker>) -> ElasticResult {
        let devices = if journal.private.is_some() && worker.is_none() {
            Err("no verified private mount namespace".into())
        } else {
            inventory()
        };
        let mut disks = Vec::new();
        for role in roles(&journal.spec) {
            let mut row = ElasticDiskObservation {
                role,
                kernel_name: None,
                device: None,
                observed_uuid: None,
                filesystem: None,
                device_present: None,
                mounted: None,
                size_bytes: None,
                used_bytes: None,
                free_bytes: None,
                detail: None,
            };
            let result = (|| -> Result<(), String> {
                let devices = devices.as_ref().map_err(Clone::clone)?;
                let wanted = role_disk(&journal.spec, role)?;
                if !devices.iter().any(|d| {
                    wanted
                        .wwn
                        .as_ref()
                        .is_some_and(|w| d.wwn.as_ref() == Some(w))
                        || wanted
                            .serial
                            .as_ref()
                            .is_some_and(|s| d.serial.as_ref() == Some(s))
                }) {
                    row.device_present = Some(false);
                    return Ok(());
                }
                let device = resolve(wanted, devices)?;
                row.device_present = Some(true);
                row.device = Some(device.path.clone());
                row.kernel_name = Some(device.kernel.clone());
                let fields = probe_fs(device)?;
                row.observed_uuid = fields.get("UUID").cloned();
                row.filesystem = fields.get("TYPE").cloned();
                filesystem_matches(&journal.spec, role, device)?;
                let mounted = branch_mounted(&journal.spec, role, device)?;
                row.mounted = Some(mounted);
                if mounted {
                    let (size, used, free) = capacity(&mount_path(&journal.spec, role))?;
                    row.size_bytes = Some(size);
                    row.used_bytes = Some(used);
                    row.free_bytes = Some(free);
                }
                Ok(())
            })();
            if let Err(error) = result {
                row.detail = Some(error);
            }
            disks.push(row);
        }
        let adding = unfinished_add(journal);
        let union = devices
            .as_ref()
            .ok()
            .and_then(|d| layout(&journal.spec, d).ok())
            .and_then(|s| {
                union_mounted(&s).ok().filter(|mounted| *mounted).or_else(|| {
                    // An unfinished add may serve the union it started from:
                    // the branch joins only at its own step.
                    if adding.is_none() {
                        return union_mounted(&s).ok();
                    }
                    let mut before = s.clone();
                    before.data.pop();
                    union_mounted(&before).ok()
                })
            })
            .map(|mounted| mounted && worker.is_none_or(|worker| worker.public_mount().is_some()));
        let union_readonly = worker.and_then(|worker| worker.union_readonly().ok());
        let stuck = stuck_records(journal);
        let hidden = stuck_hidden(journal);
        let pending_add = adding.map(|(disk, joined)| {
            let slot = journal.spec.data.len();
            let role = ElasticRole::Data(slot as u16);
            let mounted = disks.iter().find(|row| row.role == role).and_then(|row| row.mounted);
            let in_union = if journal.private.is_none() || worker.is_some() {
                live_union_has_branch(&journal.spec.name, &data_branch_name(slot))
            } else {
                None
            };
            let formatted = journal.formatted.contains(&role);
            ElasticPendingAdd {
                disk_id: disk.disk_id.clone(),
                branch: data_branch_name(slot),
                formatted,
                mounted,
                in_union,
                joined,
                step: add_step(formatted, mounted, in_union),
                undo_possible: add_undo_admission(joined, in_union).is_ok(),
            }
        });
        ElasticResult {
            array_id: journal.spec.array_id.clone(),
            operation_id: journal.spec.operation_id.clone(),
            owner: journal.spec.owner.clone(),
            stage: journal.stage,
            disks,
            union_mounted: union,
            service: journal.private.as_ref().and_then(|private| private.service.clone()),
            union_readonly,
            sync_completed_at: journal.sync_completed_at.clone(),
            detail: journal.detail.clone(),
            last_run: journal.last_run.clone(),
            last_mover: journal
                .transfer
                .as_ref()
                // The run reports what IT evicted; the array carries the
                // figure that never decays.
                .map(|transfer| mover_run(transfer, &stuck, hidden, transfer.evicted)),
            stale_parity_bytes: journal.stale_parity_bytes,
            parity_stale: journal.stale_parity_bytes.is_some(),
            stuck_records: stuck,
            stuck_hidden: hidden,
            stuck_evicted: journal.stuck_evicted,
            restart_required: false,
            conflicts: if journal.spec.cache.is_some() && (journal.private.is_none() || worker.is_some()) {
                conflicts(journal, Path::new(&mount_path(&journal.spec, ElasticRole::Cache)), &|disk| {
                    PathBuf::from(data_branch_path(&journal.spec.name, disk))
                })
            } else {
                Vec::new()
            },
            attention: journal.attention.clone(),
            operation_pending: journal.pending.is_some(),
            transfer_open: journal
                .transfer
                .as_ref()
                .is_some_and(|transfer| transfer.finished_at.is_none()),
            pending_add,
            refused: None,
        }
    }

    /// The disk of the add the journal records as unfinished, with its
    /// durable join intent.
    fn unfinished_add(journal: &Journal) -> Option<(&ElasticDiskSpec, bool)> {
        match &journal.attention {
            Some(ElasticAttention::AddDisk { disk_id, joined }) => journal
                .spec
                .data
                .last()
                .filter(|last| &last.disk_id == disk_id)
                .map(|last| (last, *joined)),
            _ => None,
        }
    }

    /// The step a resume of an add would run first.
    fn add_step(formatted: bool, mounted: Option<bool>, in_union: Option<bool>) -> ElasticAddStep {
        if !formatted {
            ElasticAddStep::Format
        } else if in_union == Some(true) {
            ElasticAddStep::Sync
        } else if mounted != Some(true) {
            ElasticAddStep::Mount
        } else {
            ElasticAddStep::Join
        }
    }

    /// Whether the union this process sees serves `branch` of `array`.
    /// `Some(false)` when no union is mounted at the array's path at all;
    /// `None` when the answer could not be read.
    fn live_union_has_branch(array: &str, branch: &str) -> Option<bool> {
        let union = union_path(array);
        let rows = mount_rows().ok()?;
        if !rows.iter().any(|row| row.path == union && row.filesystem == "fuse.mergerfs") {
            return Some(false);
        }
        let wanted = data_branch_path(array, branch);
        let branches = read_union_branches(Path::new(&union)).ok()?;
        Some(branches.iter().any(|entry| entry.split_once('=').map(|(path, _)| path).unwrap_or(entry) == wanted))
    }

    /// The versions stuck records left beside the file's own, found on the
    /// branches: a quarantined original still in the cache root, or a copy
    /// still pinned under the path on its data branch while the cache holds
    /// the path too (the union then shows the cache's). A record whose path
    /// was cut for display cannot be looked up by path; its quarantine name
    /// still can.
    fn conflicts(journal: &Journal, cache: &Path, data: &dyn Fn(&str) -> PathBuf) -> Vec<ElasticConflict> {
        let mut found = Vec::new();
        for record in stuck_records(journal) {
            let visible = format!("{}/{}", union_path(&journal.spec.name), record.path);
            let quarantine = record
                .temporary
                .as_deref()
                .and_then(|temporary| crate::elastic_transfer::quarantine_name(temporary).ok())
                .map(|name| cache.join(name));
            if let Some(quarantine) = quarantine.filter(|path| std::fs::symlink_metadata(path).is_ok()) {
                found.push(ElasticConflict {
                    operation_id: record.operation_id.clone(),
                    path: record.path.clone(),
                    visible,
                    kept: quarantine.display().to_string(),
                });
                continue;
            }
            let (Some(target), Some(pin)) = (record.target.as_deref(), record.destination.as_ref()) else {
                continue;
            };
            let copy = data(target).join(&record.path);
            let hidden = std::fs::symlink_metadata(&copy)
                .is_ok_and(|stat| stat.dev() == pin.device && stat.ino() == pin.inode)
                && std::fs::symlink_metadata(cache.join(&record.path)).is_ok();
            if hidden {
                found.push(ElasticConflict {
                    operation_id: record.operation_id.clone(),
                    path: record.path.clone(),
                    visible,
                    kept: copy.display().to_string(),
                });
            }
        }
        found
    }

    /// The array in this boot without an anchor: a recovery after a boot
    /// stopped part-way. Only the next boot retries it; the state is reported
    /// as it is, with the restart it waits for.
    fn restart_required_state(journal: &Journal) -> ElasticResult {
        let mut state = observe(journal, None);
        // The flag says the array waits for a restart; the detail keeps the
        // cause. No reader has to recognise a sentence to learn the state.
        state.restart_required = true;
        state
    }

    fn pending_operation(
        journal: &mut Journal,
        pending: Pending,
        stage: ElasticStage,
        persist: impl FnOnce(&Journal) -> Result<(), String>,
        operation: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        journal.pending = Some(pending);
        journal.stage = stage;
        persist(journal)?;
        operation()
    }

    /// Branch mountpoints and measurements one mover invocation acts on.
    /// Production derives them from the verified layout; tests point them at
    /// private directories and feed the measurements.
    struct MoverEnv<'a> {
        cache: PathBuf,
        data: Vec<MoverTarget>,
        min_free_bytes: u64,
        space: &'a dyn Fn(&Path) -> Result<(u64, u64), String>,
        /// Descriptors other processes hold open; the argument is the private
        /// mergerfs daemon, whose descriptors must be readable.
        open_files: &'a dyn Fn(u32) -> Result<BTreeSet<(u64, u64)>, String>,
        now_ns: i128,
        boot_id: String,
    }

    struct MoverTarget {
        disk: String,
        disk_id: String,
        path: PathBuf,
    }

    /// One typed mover request together with the proof of the held array lock.
    struct MoverRequest<'a> {
        operation_id: &'a str,
        resume_operation_id: &'a str,
        rules: &'a MoverRules,
        coupled_sync: bool,
        array_lock: &'a File,
    }

    /// What a mover run needs beyond the branch directories and the journal:
    /// the branch check and the SnapRAID guard and argv. Every journal
    /// decision stays in this module.
    trait MoverHost {
        /// The paths the walk acts on are the array's own mounted branches.
        fn verify_branches(&mut self, journal: &Journal) -> Result<(), String>;
        /// Everything that must hold before SnapRAID starts: its guard over
        /// branches, union, config and parity files, the layout, the program
        /// and its argv.
        fn prepare_sync(&mut self, root: &Root, journal: &Journal) -> Result<(ElasticSpec, String, Vec<String>), String>;
        /// The same guard after SnapRAID; `Ok(true)` when parity is empty.
        fn sync_guard(&mut self, root: &Root, journal: &Journal) -> Result<bool, String>;
        /// Called after every durable write of the in-flight record.
        fn checkpoint(&mut self, _record: &TransferFile) -> Result<(), String> {
            Ok(())
        }
    }

    fn transfer_ref(journal: &Journal) -> Result<&TransferJournal, String> {
        journal.transfer.as_ref().ok_or_else(|| "no transfer".to_string())
    }

    fn transfer_mut(journal: &mut Journal) -> Result<&mut TransferJournal, String> {
        journal.transfer.as_mut().ok_or_else(|| "no transfer".to_string())
    }

    fn bounded_text(value: &str, limit: usize) -> String {
        let mut text: String = value
            .chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect();
        if text.len() > limit {
            let mut end = limit;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        text
    }

    fn under_folder(path: &str, folder: &str) -> bool {
        path.strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    fn note_issue(
        transfer: &mut TransferJournal,
        path: &str,
        kind: ElasticMoverIssueKind,
        reason: &str,
        bytes: u64,
    ) {
        match kind {
            ElasticMoverIssueKind::Skipped => {
                transfer.skipped_files = transfer.skipped_files.saturating_add(1);
                transfer.skipped_bytes = transfer.skipped_bytes.saturating_add(bytes);
            }
            ElasticMoverIssueKind::Refused => {
                transfer.refused_files = transfer.refused_files.saturating_add(1);
            }
            ElasticMoverIssueKind::Attention => {}
        }
        if transfer.issues.len() < TRANSFER_ISSUE_LIMIT {
            transfer.issues.push(ElasticMoverIssue {
                path: bounded_text(path, TRANSFER_TEXT_LIMIT),
                kind,
                reason: bounded_text(reason, TRANSFER_TEXT_LIMIT),
            });
        }
    }

    fn valid_transfer_record(file: &TransferFile, temporary_prefix: &str) -> bool {
        let relative = |path: &str| {
            !path.is_empty()
                && !path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        };
        relative(&file.source)
            && file.destination == file.source
            && file.temporary.as_deref().is_some_and(|name| {
                name.strip_prefix(temporary_prefix).is_some_and(|sequence| {
                    !sequence.is_empty()
                        && sequence.len() <= TEMPORARY_SEQUENCE_DIGITS
                        && sequence.bytes().all(|b| b.is_ascii_digit())
                })
            })
            && file.directory_intent.as_deref().is_none_or(|intent| {
                relative(intent)
                    && file
                        .destination
                        .strip_prefix(intent)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            && file
                .unread_source
                .as_ref()
                .is_none_or(|error| error.len() <= crate::elastic_transfer::UNREAD_SOURCE_LIMIT)
            && serde_json::to_vec(file).is_ok_and(|bytes| bytes.len() <= TRANSFER_RECORD_LIMIT)
    }

    /// Whether this run owes a coupled Sync: parity is out of date and no
    /// Sync of this operation has settled it yet. A new run owes it even when
    /// it moves nothing. A Sync that met files changing under it settles the
    /// run too: those files wait for the next run's Sync, and running the same
    /// Sync again at once would meet the same writers.
    fn transfer_sync_owed(journal: &Journal, transfer: &TransferJournal) -> bool {
        transfer.coupled_sync
            && !journal.spec.parity.is_empty()
            && journal.stale_parity_bytes.is_some()
            && !transfer
                .coupled_sync_result
                .as_ref()
                .is_some_and(|run| coupled_sync_settled(run, &transfer.operation_id))
    }

    /// Whether this transfer forbids a Resume under `operation_id`. Movers no
    /// longer enter a Hold; this answers for a Hold an older helper left, which
    /// is released only by the Resume UUID that run announced. An unfinished
    /// run blocks it only while a file is in flight that its last attempt did
    /// not give up on; an owed Sync never does.
    fn transfer_blocks_resume(journal: &Journal, transfer: &TransferJournal, operation_id: &str) -> bool {
        let own_hold = journal
            .private
            .as_ref()
            .and_then(|private| private.service.as_ref())
            .is_some_and(|service| service.operation_id == transfer.operation_id);
        if transfer.finished_at.is_some() {
            return own_hold && operation_id != transfer.resume_operation_id;
        }
        // A file the run left in flight does not block its own Resume: at every
        // phase of a record exactly one copy owns the path, so the union may
        // serve read-write around it, and the next run finishes or reverses it.
        operation_id != transfer.resume_operation_id
    }

    /// The Resume UUID that releases a Hold an older helper's mover left, or
    /// `None` when the array is not in such a Hold.
    ///
    /// The helper before this one entered a Hold for every mover run and
    /// released it only to the Resume UUID that run declared, which nothing in
    /// the product ever sent. The Hold is the run's when the service names the
    /// run's operation; the UUID is the one the run recorded. Restore and the
    /// mover release it themselves, finished run or not, so neither a reboot
    /// nor an upgrade leaves such an array read-only or unrestorable.
    fn legacy_mover_hold(journal: &Journal) -> Option<String> {
        let service = journal
            .private
            .as_ref()
            .and_then(|private| private.service.as_ref())
            .filter(|service| service.mode == ElasticServiceMode::Hold)?;
        let transfer = journal.transfer.as_ref()?;
        (service.operation_id == transfer.operation_id).then(|| transfer.resume_operation_id.clone())
    }

    /// Closes the journal's unfinished run: the next run does it before it
    /// starts its own, and a Resume of an older helper's Hold does it for the
    /// run that declared it. It stays NeedsAttention in the history, with a
    /// stuck record kept as it was and appended to the array's stuck history,
    /// which outlives every later operation.
    /// Returns the identity the write evicted from the skip set, if any: the
    /// caller says so only once the write is durable, because this may run on
    /// a CLONE and a refused save drops it.
    fn close_transfer(journal: &mut Journal) -> Result<Option<StuckPath>, String> {
        let Some(transfer) = journal.transfer.as_mut().filter(|transfer| transfer.finished_at.is_none()) else {
            return Ok(None);
        };
        if transfer.current.is_some() && transfer.current_failed.is_none() {
            return Err("the transfer has a file in flight".into());
        }
        let stuck = stuck_entry(transfer);
        transfer.phase = ElasticMoverPhase::NeedsAttention;
        transfer.finished_at = Some(timestamp()?);
        let carried_detail = transfer.detail.clone();
        if let Some(record) = stuck {
            // The skip set is what later runs consult, so it is kept first, and
            // the NEWEST stuck path is always the one protected: when the set is
            // full its oldest digest is evicted to make room. A path that leaves
            // the set is no longer skipped - a record stuck before its rename
            // has no destination to refuse a later run, which would move the
            // file again and orphan the copy already on the branch - so the
            // eviction is counted and said in the run's detail, which nothing
            // drops, rather than in an issue list that is bounded.
            let known = journal
                .stuck_paths
                .iter()
                .any(|path| path.path_sha256 == record.path_sha256);
            let mut evicted = None;
            if !known {
                if journal.stuck_paths.len() >= STUCK_PATH_LIMIT {
                    // The evicted path keeps its identity: the ring holds the
                    // last few, and the log holds every one. Without it the
                    // temporary left on the branch has no name, and a record
                    // stuck before its rename has no destination to refuse a
                    // later run, so nobody could ever acknowledge the orphan.
                    let dropped = journal.stuck_paths.remove(0);
                    journal.stuck_evicted = journal.stuck_evicted.saturating_add(1);
                    evicted = Some(dropped.clone());
                    journal.evicted_paths.push(dropped);
                    while journal.evicted_paths.len() > EVICTED_RING {
                        journal.evicted_paths.remove(0);
                    }
                }
                journal.stuck_paths.push(StuckPath {
                    path_sha256: record.path_sha256.clone(),
                    operation_id: record.operation_id.clone(),
                    temporary: record.temporary.clone(),
                });
            }
            push_stuck_record(journal, record);
            if evicted.is_some() {
                let total = journal.stuck_evicted;
                let transfer = journal.transfer.as_mut().ok_or("no transfer")?;
                transfer.evicted = transfer.evicted.saturating_add(1);
                let notice = format!(
                    "skip list full ({STUCK_PATH_LIMIT}): the oldest path is no longer skipped (evicted in all: {total})"
                );
                // Prefixed, never appended: the bound truncates at the tail, so
                // an appended notice would be the first thing a long carried
                // detail cuts away.
                transfer.detail = Some(bounded_text(
                    &match carried_detail {
                        Some(detail) => format!("{notice}; {detail}"),
                        None => notice,
                    },
                    TRANSFER_DETAIL_LIMIT,
                ));
            }
            return Ok(evicted);
        }
        Ok(None)
    }

    /// A text of `limit` bytes that costs the most a bounded text can cost in
    /// the journal. Every text the journal holds passes `bounded_text` or a
    /// validation that refuses control characters, so a byte escapes to at
    /// most two.
    fn worst_text(limit: usize) -> String {
        "\"".repeat(limit)
    }

    /// The journal this operation could still be asked to write before it can
    /// end: the record at its worst case, the failure text a stuck record
    /// writes, every detail and the issue list at their bounds, and the entry
    /// the closing write appends to the history and to the skip set. A save
    /// the limit refuses in mid-record cannot be retried away, so a file whose
    /// projection does not fit is refused before it is started.
    /// A finished Sync record at its largest, for pricing a run that has not
    /// written one yet.
    fn worst_case_run(operation_id: &str) -> ElasticSnapraidRun {
        ElasticSnapraidRun {
            operation_id: operation_id.to_string(),
            kind: ElasticSnapraidKind::Sync,
            started_at: "2026-12-31T23:59:59Z".into(),
            finished_at: Some("2026-12-31T23:59:59Z".into()),
            outcome: ElasticSnapraidOutcome::Failed,
            exit_code: Some(i32::MIN),
            total_blocks: Some(u64::MAX),
            checked_blocks: Some(u64::MAX),
            accessed_mb: Some(u64::MAX),
            errors_file: Some(u64::MAX),
            errors_io: Some(u64::MAX),
            errors_data: Some(u64::MAX),
            detail: Some(worst_text(TRANSFER_DETAIL_LIMIT)),
        }
    }

    fn worst_case_journal_size(journal: &Journal, record: &TransferFile) -> Result<usize, String> {
        let mut projected = journal.clone();
        let operation = transfer_ref(&projected)?.operation_id.clone();
        projected.detail = Some(worst_text(TRANSFER_DETAIL_LIMIT));
        // The coupled Sync this run still owes is priced even when nothing has
        // been written yet: at plan time `coupled_sync_result` is always None
        // (a new transfer may not carry one), and the run then writes the whole
        // record, the stale markers included.
        *projected.last_run.get_or_insert_with(|| worst_case_run(&operation)) =
            worst_case_run(&operation);
        projected.stale_parity_bytes = Some(u64::MAX);
        projected.stale_sync_operation = Some(operation.clone());
        let digest = path_digest(&record.source);
        let worst_pin = ElasticFilePin {
            device: u64::MAX,
            inode: u64::MAX,
            size: Some(u64::MAX),
            sha256: Some("f".repeat(64)),
        };
        let transfer = transfer_mut(&mut projected)?;
        transfer.current = Some(crate::elastic_transfer::worst_case_record(record));
        transfer.current_failed = Some(worst_text(TRANSFER_DETAIL_LIMIT));
        transfer.detail = Some(worst_text(TRANSFER_DETAIL_LIMIT));
        *transfer.coupled_sync_result.get_or_insert_with(|| worst_case_run(&operation)) =
            worst_case_run(&operation);
        // The closing write moves these two as well.
        transfer.phase = ElasticMoverPhase::NeedsAttention;
        transfer.finished_at = Some("2026-12-31T23:59:59Z".into());
        transfer.issues = (0..TRANSFER_ISSUE_LIMIT)
            .map(|_| ElasticMoverIssue {
                path: worst_text(TRANSFER_TEXT_LIMIT),
                kind: ElasticMoverIssueKind::Attention,
                reason: worst_text(TRANSFER_TEXT_LIMIT),
            })
            .collect();
        let entry = ElasticStuckRecord {
            operation_id: transfer.operation_id.clone(),
            path: worst_text(TRANSFER_TEXT_LIMIT),
            path_sha256: digest.clone(),
            target: transfer.target.clone(),
            temporary: record.temporary.clone(),
            source: worst_pin.clone(),
            temporary_copy: Some(worst_pin.clone()),
            destination: Some(worst_pin),
            reason: worst_text(TRANSFER_TEXT_LIMIT),
            skipped: false,
        };
        let operation_id = entry.operation_id.clone();
        push_stuck_record(&mut projected, entry);
        if !projected.stuck_paths.iter().any(|path| path.path_sha256 == digest) {
            // The closing write may also evict, which moves one identity into
            // the ring and costs its digest, operation and temporary there.
            if projected.stuck_paths.len() >= STUCK_PATH_LIMIT {
                let dropped = projected.stuck_paths.remove(0);
                projected.stuck_evicted = projected.stuck_evicted.saturating_add(1);
                projected.evicted_paths.push(dropped);
                while projected.evicted_paths.len() > EVICTED_RING {
                    projected.evicted_paths.remove(0);
                }
            }
            projected.stuck_paths.push(StuckPath {
                path_sha256: digest,
                operation_id,
                temporary: record.temporary.clone(),
            });
        }
        if let Some(transfer) = projected.transfer.as_mut() {
            transfer.evicted = transfer.evicted.saturating_add(1);
        }
        // What this projection models, so the next reader can check it against
        // the journal's fields: the in-flight record at its worst, the failure
        // text, every detail and the issue list at their bounds, the entry the
        // closing write appends to the history and to the skip set (with the
        // eviction it may force, into the ring), both eviction counters, the
        // coupled Sync record and `last_run` at their worst, and the two stale
        // markers.
        //
        // ...the phase and the finish time the closing write sets, too.
        //
        // What it does NOT cover. Every one of these is bounded, and the list
        // is meant to be COMPLETE - a reader checks it against the journal's
        // fields, so an omission here reads as "already priced" and quietly
        // eats the cushion:
        //   - `transfer.target`, null to "dNN" with the first moved file (+3 B),
        //     and the temporary's `sequence` gaining a digit (+1 B, never more
        //     than `TEMPORARY_SEQUENCE_DIGITS`);
        //   - `journal.stage`, whose longest value is `needs_attention` (at
        //     most +11 B over the shortest);
        //   - `journal.sync_completed_at`, null to an RFC3339 instant (+22 B),
        //     which only a successful coupled Sync writes;
        //   - `journal.pending`, null to a `Pending::Maintenance` naming an
        //     operation UUID and a kind (under +90 B);
        //   - `private.service.pending`, a bool flipped by the closing write
        //     (at most +1 B, `false` being the longer spelling);
        //   - `transfer.walked`, the same shape (at most +1 B);
        //   - the five run counters (`moved_files`, `moved_bytes`,
        //     `skipped_files`, `skipped_bytes`, `refused_files`), each growing
        //     by digits alone and each bounded by `u64::MAX` at 20 digits, so
        //     under +100 B for all five together;
        //   - `journal.interrupted_operation`, null to an operation UUID
        //     (+38 B), which only `close_interrupted_maintenance` writes - from
        //     Restore, so never between this projection and a mover's closing
        //     write;
        //   - `journal.fields_complete`, a constant `true` in the projection
        //     and in every write (+0 B);
        //   - `journal.extra`, the unknown fields of a LATER helper: they ride
        //     in the `journal.clone()` this projection starts from, so they are
        //     already priced here - and nothing in this build ever adds to
        //     them.
        // (The three above were added after this list was written; the fourth
        // review found them missing from it, which is exactly the omission the
        // paragraph below warns about.)
        // That is under 230 B in total, against a cushion worth about 2,050 B:
        // this projection prices `journal.detail` at its bound while `finish`
        // writes `detail = None` on the very write it prices. Any FIELD added
        // to the journal from here on must be added HERE too, or it will eat
        // that slack unseen.
        serde_json::to_vec(&projected)
            .map(|bytes| bytes.len())
            .map_err(|e| e.to_string())
    }

    /// Adds a full record to the display history, summarising the oldest away
    /// when the list is full. Its path stays in the skip set.
    fn push_stuck_record(journal: &mut Journal, record: ElasticStuckRecord) {
        journal.stuck.push(record);
        while journal.stuck.len() > STUCK_LIMIT {
            journal.stuck.remove(0);
        }
    }

    /// Stuck paths the journal still skips but no longer shows in full. A
    /// record whose own digest has been evicted is shown without being skipped,
    /// so it is not one of these.
    fn stuck_hidden(journal: &Journal) -> u64 {
        journal
            .stuck_paths
            .iter()
            .filter(|path| {
                !journal
                    .stuck
                    .iter()
                    .any(|record| record.path_sha256 == path.path_sha256)
            })
            .count() as u64
    }

    /// What an eviction must say where no bound can drop it: which path
    /// stopped being skipped, the operation that left it, and the temporary it
    /// abandoned on the data branch.
    fn log_eviction(dropped: &StuckPath) {
        emit_notice(&format!(
            "elastic mover: path evicted from the skip list: sha256={} operation={} temporary copy={}",
            dropped.path_sha256,
            dropped.operation_id,
            dropped.temporary.as_deref().unwrap_or("unknown"),
        ));
    }

    /// Where a line no bounded field may drop goes. One call site: the system
    /// log in every real build, and a capturing sink under test - installed by
    /// DEFAULT, so no test run can ever write to the host's system log.
    fn emit_notice(text: &str) {
        #[cfg(test)]
        {
            EVICTION_LOG.with(|log| log.borrow_mut().get_or_insert_with(Vec::new).push(text.to_string()));
            return;
        }
        #[cfg(not(test))]
        crate::syslog_notice(text);
    }

    /// The production sink still type-checks in a test build, where nothing
    /// calls it.
    #[cfg(test)]
    const _: fn(&str) = crate::syslog_notice;

    #[cfg(test)]
    thread_local! {
        /// Everything `emit_notice` said on this thread.
        static EVICTION_LOG: std::cell::RefCell<Option<Vec<String>>> =
            const { std::cell::RefCell::new(None) };
    }

    fn file_pin(pin: &crate::elastic_transfer::TransferPin) -> ElasticFilePin {
        ElasticFilePin {
            device: pin.device,
            inode: pin.inode,
            size: Some(pin.size),
            sha256: Some(pin.sha256.clone()),
        }
    }

    /// The transfer's in-flight record as a stuck record, when its last
    /// attempt gave up on it.
    fn stuck_entry(transfer: &TransferJournal) -> Option<ElasticStuckRecord> {
        let (file, reason) = (transfer.current.as_ref()?, transfer.current_failed.as_ref()?);
        Some(ElasticStuckRecord {
            operation_id: transfer.operation_id.clone(),
            path: bounded_text(&file.source, TRANSFER_TEXT_LIMIT),
            path_sha256: path_digest(&file.source),
            target: transfer.target.clone(),
            // The orphan this record left was verified as ours and deleted, so
            // the record must stop naming it: nothing downstream - this list,
            // the skip set built from it, or the eviction log line - may report
            // an orphan the helper already cleaned up.
            temporary: (!file.temporary_removed).then(|| file.temporary.clone()).flatten(),
            source: ElasticFilePin {
                device: file.source_identity.device,
                inode: file.source_identity.inode,
                size: Some(file.source_identity.size),
                sha256: Some(file.source_identity.sha256.clone()),
            },
            temporary_copy: match (&file.temporary_identity, file.temporary_pin) {
                _ if file.temporary_removed => None,
                (Some(pin), _) => Some(file_pin(pin)),
                (None, Some((device, inode))) => Some(ElasticFilePin { device, inode, size: None, sha256: None }),
                (None, None) => None,
            },
            destination: file.destination_identity.as_ref().map(file_pin),
            reason: bounded_text(reason, TRANSFER_TEXT_LIMIT),
            // Recomputed by `stuck_records` on every read, so the journal
            // stores the value that costs it nothing.
            skipped: false,
        })
    }

    /// The array's stuck records: the closed history, then the running
    /// operation's own record if its last attempt gave up on it.
    fn stuck_records(journal: &Journal) -> Vec<ElasticStuckRecord> {
        let mut records = journal.stuck.clone();
        if let Some(transfer) = journal.transfer.as_ref().filter(|transfer| transfer.finished_at.is_none()) {
            records.extend(stuck_entry(transfer));
        }
        // Whether a shown record is still skipped is a fact about the skip set
        // now, never about what was written when the record was kept.
        for record in &mut records {
            record.skipped = journal
                .stuck_paths
                .iter()
                .any(|path| path.path_sha256 == record.path_sha256);
        }
        records
    }

    fn file_phase_rank(phase: TransferFilePhase) -> u8 {
        match phase {
            TransferFilePhase::CopyIntent => 0,
            TransferFilePhase::CopyConfirmed => 1,
            TransferFilePhase::RenameIntent => 2,
            TransferFilePhase::RenameConfirmed => 3,
            TransferFilePhase::QuarantineIntent => 4,
            TransferFilePhase::QuarantineConfirmed => 5,
            TransferFilePhase::UnlinkIntent => 6,
            TransferFilePhase::UnlinkConfirmed => 7,
            TransferFilePhase::Done => 8,
            TransferFilePhase::RestoreIntent => 9,
            TransferFilePhase::Restored => 10,
        }
    }

    /// The durable transfer only moves forward: `Root::save` refuses a write
    /// that contradicts the state already on disk.
    fn transfer_transition(old: &Journal, new: &Journal) -> Result<(), String> {
        use ElasticMoverPhase as Phase;
        let refuse = |why: &str| -> Result<(), String> {
            Err(format!("contradictory transfer transition: {why}"))
        };
        match (&old.transfer, &new.transfer) {
            (None, None) => {}
            (Some(_), None) => return refuse("transfer removal"),
            (Some(previous), Some(next)) if previous.operation_id == next.operation_id => {
                if previous.resume_operation_id != next.resume_operation_id
                    || previous.started_at != next.started_at
                    || previous.rules != next.rules
                    || previous.coupled_sync != next.coupled_sync
                {
                    return refuse("change of the operation constants");
                }
                if previous.finished_at.is_some() && previous != next {
                    return refuse("change of a finished transfer");
                }
                if previous.target.is_some() && previous.target != next.target {
                    return refuse("change of the target branch");
                }
                if next.sequence < previous.sequence
                    || next.moved_files < previous.moved_files
                    || next.moved_bytes < previous.moved_bytes
                    || next.sync_attempt < previous.sync_attempt
                {
                    return refuse("counter went back");
                }
                let phase_allowed = previous.phase == next.phase
                    || matches!(
                        (previous.phase, next.phase),
                        (Phase::Announced, Phase::Moving | Phase::NeedsAttention)
                            | (Phase::Moving, Phase::Syncing | Phase::Complete | Phase::NeedsAttention)
                            | (Phase::Syncing, Phase::Moving | Phase::Complete | Phase::NeedsAttention)
                            | (Phase::NeedsAttention, Phase::Moving)
                    );
                if !phase_allowed {
                    return refuse("forbidden phase change");
                }
                match (&previous.current, &next.current) {
                    (None, None) => {}
                    (None, Some(file)) => {
                        if file.phase != TransferFilePhase::CopyIntent
                            || previous.sequence.checked_add(1) != Some(next.sequence)
                        {
                            return refuse("in-flight file without an announcement");
                        }
                    }
                    (Some(before), Some(after)) => {
                        if before.source != after.source
                            || before.destination != after.destination
                            || before.temporary != after.temporary
                            || before.source_identity != after.source_identity
                            || next.sequence != previous.sequence
                            || (before.temporary_pin.is_some() && before.temporary_pin != after.temporary_pin)
                            || (before.temporary_identity.is_some()
                                && before.temporary_identity != after.temporary_identity)
                            || (before.destination_identity.is_some()
                                && before.destination_identity != after.destination_identity)
                            // Only one step goes back in rank: a reversal that
                            // found the quarantined original removed by
                            // somebody else ends as the move it then is.
                            || (file_phase_rank(after.phase) < file_phase_rank(before.phase)
                                && !(before.phase == TransferFilePhase::RestoreIntent
                                    && after.phase == TransferFilePhase::Done))
                            // A released original cannot be brought back, and
                            // a finished reversal does not become a move.
                            || (file_phase_rank(before.phase) >= file_phase_rank(TransferFilePhase::UnlinkConfirmed)
                                && file_phase_rank(before.phase) <= file_phase_rank(TransferFilePhase::Done)
                                && file_phase_rank(after.phase) > file_phase_rank(TransferFilePhase::Done))
                        {
                            return refuse("in-flight file went back or was replaced");
                        }
                    }
                    (Some(before), None) => {
                        let completed = before.phase == TransferFilePhase::Done
                            && previous.moved_files.checked_add(1) == Some(next.moved_files);
                        let withdrawn = before.phase == TransferFilePhase::Restored
                            && next.moved_files == previous.moved_files;
                        if !completed && !withdrawn {
                            return refuse("in-flight file vanished without a confirmation");
                        }
                    }
                }
            }
            (previous, Some(next)) => {
                if previous.as_ref().is_some_and(|previous| previous.finished_at.is_none()) {
                    return refuse("replacement of an unfinished transfer");
                }
                if next.phase != Phase::Announced
                    || next.finished_at.is_some()
                    || next.current.is_some()
                    || next.evicted != 0
                    || next.current_failed.is_some()
                    || next.target.is_some()
                    || next.sequence != 0
                    || next.moved_files != 0
                    || next.moved_bytes != 0
                    || next.coupled_sync_result.is_some()
                    || next.sync_attempt != 0
                {
                    return refuse("a new transfer starts with an announcement");
                }
            }
        }
        // Nothing removes a skipped path, and a record is appended only by the
        // write that closes the operation that left it. The display history
        // keeps the newest records: when it is full its oldest is summarised
        // away, and the skip set keeps that path.
        let paths_changed = new.stuck_paths != old.stuck_paths;
        let paths_appended = new.stuck_paths.len() == old.stuck_paths.len() + 1
            && new.stuck_paths.starts_with(&old.stuck_paths);
        // A skipped path is removed ONLY as the eviction that makes room for an
        // insert in the same write: the newest stuck path is always protected.
        let paths_evicted = old.stuck_paths.len() == STUCK_PATH_LIMIT
            && new.stuck_paths.len() == STUCK_PATH_LIMIT
            && new.stuck_paths[..STUCK_PATH_LIMIT - 1] == old.stuck_paths[1..];
        if paths_changed && !paths_appended && !paths_evicted {
            return refuse("change of the skip list");
        }
        // Both counters move with the eviction, and only with it.
        if new.stuck_evicted != old.stuck_evicted.saturating_add(u64::from(paths_evicted)) {
            return refuse("the evicted-path counter does not match the eviction");
        }
        let run_evicted = |journal: &Journal| journal.transfer.as_ref().map_or(0, |transfer| transfer.evicted);
        let same_operation = match (&old.transfer, &new.transfer) {
            (Some(before), Some(after)) => before.operation_id == after.operation_id,
            _ => false,
        };
        if same_operation
            && run_evicted(new) != run_evicted(old).saturating_add(u64::from(paths_evicted))
        {
            return refuse("the run's eviction counter does not match the eviction");
        }
        // The ring grows only with an eviction, and only by the identity that
        // actually left the skip set.
        let ring_ok = match (paths_evicted, old.evicted_paths.len()) {
            (false, _) => new.evicted_paths == old.evicted_paths,
            (true, len) if len < EVICTED_RING => {
                new.evicted_paths.len() == len + 1 && new.evicted_paths.starts_with(&old.evicted_paths)
            }
            (true, _) => {
                new.evicted_paths.len() == EVICTED_RING
                    && new.evicted_paths[..EVICTED_RING - 1] == old.evicted_paths[1..]
            }
        };
        if !ring_ok || (paths_evicted && new.evicted_paths.last() != old.stuck_paths.first()) {
            return refuse("the ring of evicted paths does not match the eviction");
        }
        let kept = old.stuck.len().min(STUCK_LIMIT.saturating_sub(1));
        let appended = new.stuck.len() == old.stuck.len() + 1 && new.stuck.starts_with(&old.stuck);
        let rolled = old.stuck.len() == STUCK_LIMIT
            && new.stuck.len() == STUCK_LIMIT
            && new.stuck[..kept] == old.stuck[old.stuck.len() - kept..];
        if new.stuck != old.stuck && !appended && !rolled {
            return refuse("change of the stuck record history");
        }
        if let Some(added) = new.stuck.last().filter(|_| new.stuck != old.stuck) {
            let closes = matches!(
                (&old.transfer, &new.transfer),
                (Some(before), Some(after))
                    if before.finished_at.is_none()
                        && before.current_failed.is_some()
                        && after.finished_at.is_some()
                        && after.operation_id == before.operation_id
                        && added.operation_id == before.operation_id
            );
            if !closes {
                return refuse("stuck record outside the close of its operation");
            }
        }
        // The same holds for a skipped path: it appears - and evicts - only in
        // the write that closes the operation whose record stuck on it.
        if let Some(added) = new.stuck_paths.last().filter(|_| paths_changed) {
            let closes = matches!(
                (&old.transfer, &new.transfer),
                (Some(before), Some(after))
                    if before.finished_at.is_none()
                        && before.current_failed.is_some()
                        && after.finished_at.is_some()
                        && after.operation_id == before.operation_id
                        && added.operation_id == before.operation_id
            );
            if !closes {
                return refuse("stuck record outside the close of its operation");
            }
        }
        match (old.stale_parity_bytes, new.stale_parity_bytes) {
            (Some(before), Some(after)) if after < before => refuse("stale parity figure went down"),
            // Only the write that records a successful Sync may clear the marker.
            (Some(_), None)
                if new.last_run == old.last_run
                    || !new.last_run.as_ref().is_some_and(|run| {
                        run.kind == ElasticSnapraidKind::Sync
                            && run.outcome == ElasticSnapraidOutcome::Succeeded
                            && run.finished_at.is_some()
                            && run.finished_at == new.sync_completed_at
                    }) =>
            {
                refuse("parity marked current without a successful Sync")
            }
            _ => Ok(()),
        }
    }

    fn mover_run(
        transfer: &TransferJournal,
        stuck: &[ElasticStuckRecord],
        hidden: u64,
        evicted: u64,
    ) -> ElasticMoverRun {
        ElasticMoverRun {
            operation_id: transfer.operation_id.clone(),
            resume_operation_id: transfer.resume_operation_id.clone(),
            phase: transfer.phase,
            started_at: transfer.started_at.clone(),
            finished_at: transfer.finished_at.clone(),
            moved_files: transfer.moved_files,
            moved_bytes: transfer.moved_bytes,
            skipped_files: transfer.skipped_files,
            skipped_bytes: transfer.skipped_bytes,
            refused_files: transfer.refused_files,
            issues: transfer.issues.clone(),
            counts_known: transfer.walked,
            detail: transfer.detail.clone().or_else(|| transfer.current_failed.clone()),
            coupled_sync: transfer.coupled_sync_result.clone(),
            stuck_records: stuck.to_vec(),
            stuck_hidden: hidden,
            stuck_evicted: evicted,
        }
    }

    fn persisted_target(data: &[MoverTarget], transfer: &TransferJournal) -> Result<PathBuf, String> {
        let disk = transfer
            .target
            .as_deref()
            .ok_or("in-flight transfer without a durable target branch")?;
        data
            .iter()
            .find(|target| target.disk == disk)
            .map(|target| target.path.clone())
            .ok_or_else(|| "the durable target branch does not belong to the array".into())
    }

    fn now_ns() -> Result<i128, String> {
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        i128::try_from(elapsed.as_nanos()).map_err(|e| e.to_string())
    }

    /// Records why an unfinished transfer stopped, over its last durable
    /// state, so an error never leaves the run looking like it still moves.
    fn mark_attention(root: &Root, array_id: &str, operation_id: &str, error: String) -> String {
        let mut stored = match root.load(array_id) {
            Ok(stored) => stored,
            Err(load) => return format!("{error}; state read: {load}"),
        };
        let Some(transfer) = stored.transfer.as_mut().filter(|transfer| {
            transfer.operation_id == operation_id && transfer.finished_at.is_none()
        }) else {
            return error;
        };
        // The RUN needs attention, not the array: the union serves read-write
        // at every phase of a record, and the next run finishes or reverses
        // what this one left. An array stage of NeedsAttention here would
        // outlive that run and refuse the settling run's own result.
        transfer.phase = ElasticMoverPhase::NeedsAttention;
        transfer.detail = Some(bounded_text(&error, TRANSFER_DETAIL_LIMIT));
        match root.save(&stored) {
            Ok(()) => error,
            Err(save) => {
                // The detail may be what the limit refused: retry short.
                if let Some(transfer) = stored.transfer.as_mut() {
                    transfer.detail = Some(SHORT_ATTENTION.into());
                    transfer.issues.clear();
                }
                match root.save(&stored) {
                    Ok(()) => format!("{error}; {save}"),
                    Err(second) => format!("{error}; state write: {second}"),
                }
            }
        }
    }

    /// The stage an array returns to when a Sync of it ends without making
    /// parity current: `Ready` where the journal may say so - the union was
    /// published and no service state holds it - because stale parity is
    /// recorded on its own marker and is no reason to call the array broken.
    /// Anything else keeps it `NeedsAttention`.
    fn settled_stage(journal: &Journal) -> ElasticStage {
        // A recorded cause is a reason, and it is resolved only by its own
        // success (I2).
        if journal.attention.is_some() {
            return ElasticStage::NeedsAttention;
        }
        let ready = journal.private.as_ref().is_none_or(|private| {
            private.published
                && private.anchor.is_some()
                && !private
                    .service
                    .as_ref()
                    .is_some_and(|service| service.mode == ElasticServiceMode::Hold || service.pending)
        });
        if ready { ElasticStage::Ready } else { ElasticStage::NeedsAttention }
    }

    /// The detail of a Sync a gone process left Running, closed by `by`.
    fn interrupted_sync_note(by: &str) -> String {
        crate::refusal::wire("elastic_sync_interrupted", &[], format!("the Sync was interrupted and closed by {by}"))
    }

    /// Closes this operation's Sync that a gone process left Running: the
    /// history keeps it as an interrupted attempt, parity is marked stale and
    /// no pending remains. Returns whether there was one.
    fn close_interrupted_sync(journal: &mut Journal, operation_id: &str, detail: &str) -> Result<bool, String> {
        let Some(run) = journal.last_run.as_mut().filter(|run| {
            run.operation_id == operation_id
                && run.kind == ElasticSnapraidKind::Sync
                && run.outcome == ElasticSnapraidOutcome::Running
        }) else {
            return Ok(false);
        };
        run.outcome = ElasticSnapraidOutcome::NeedsAttention;
        run.finished_at = Some(timestamp()?);
        run.detail = Some(bounded_text(detail, TRANSFER_DETAIL_LIMIT));
        let run = run.clone();
        journal.pending = None;
        journal.stale_parity_bytes.get_or_insert(0);
        journal.stale_sync_operation = Some(operation_id.to_string());
        if journal.stage == ElasticStage::SyncPending {
            journal.stage = settled_stage(journal);
        }
        if let Some(transfer) = journal
            .transfer
            .as_mut()
            .filter(|transfer| transfer.operation_id == operation_id)
        {
            transfer.coupled_sync_result = Some(run);
        }
        Ok(true)
    }

    /// After a Sync attempt failed past `begin_coupled_sync`, the durable
    /// state must not keep it Running.
    fn close_attempt(root: &Root, array_id: &str, operation_id: &str, error: String) -> String {
        let mut stored = match root.load(array_id) {
            Ok(stored) => stored,
            Err(load) => return format!("{error}; state read: {load}"),
        };
        match close_interrupted_sync(&mut stored, operation_id, &error) {
            Ok(true) => match root.save(&stored) {
                Ok(()) => error,
                Err(save) => format!("{error}; state write: {save}"),
            },
            Ok(false) => error,
            Err(close) => format!("{error}; {close}"),
        }
    }

    /// What became of the in-flight record.
    enum FileOutcome {
        Moved,
        /// A syscall failed and the move was reversed; the file stays on the
        /// cache.
        RolledBack(String),
        /// The file was opened or changed while it moved, and the move was
        /// reversed; it waits for a later run.
        Skipped(String),
    }

    /// The in-flight record could be neither finished nor withdrawn. It stays
    /// exactly as it is and both copies stay on disk; parity is marked stale,
    /// and the next run closes this one with the record in its stuck history.
    /// Gives up on one record, and takes its orphaned copy with it.
    ///
    /// ORDERING: the delete happens BEFORE the durable write, and that
    /// direction is chosen, not incidental. A crash in this window leaves a
    /// record naming a temporary that is already gone - and that reads as
    /// CLEAN: at `CopyIntent` a missing temporary is recreated (ENOENT ->
    /// O_CREAT|O_EXCL), and past it the next run sticks the record again and
    /// repeats this cleanup, which is idempotent because an absent file is a
    /// success here. The reverse order cannot be made safe: a crash between
    /// the write and the unlink would leave a file on the branch that the
    /// journal has already declared removed - an orphan nothing names and
    /// nobody can attribute, which is the exact failure the skip set exists to
    /// prevent.
    ///
    /// `array_lock` DOCUMENTS that the caller holds the array lock for the whole
    /// run; it does not enforce it. Any `&File` satisfies the parameter, so a
    /// caller that moved this work outside the lock would still compile. Real
    /// enforcement would need a token only `Root::array_lock` can mint, which
    /// is deliberately not built here - the parameter is a signpost, and it is
    /// recorded as one rather than counted as a guarantee.
    fn stick_record(
        root: &Root,
        journal: &mut Journal,
        destination_root: &Path,
        array_lock: &File,
        file: &TransferFile,
        error: String,
    ) -> String {
        let _ = array_lock;
        // Cleanup never decides whether the run goes on. A file we could not
        // prove is ours stays exactly where it is, the path stays skipped, and
        // the run continues - a stuck file stopping the run is the thing the
        // skip set was built to avoid.
        // ONLY a delete this run performed clears the record's claim. `Absent`
        // looks like "nothing is there", but it conflates two different facts:
        // the orphan was already cleaned up, OR this record got past its rename
        // and its copy is alive under the DESTINATION name. Clearing the claim
        // in the second case would make the record stop naming a file that is
        // still on the branch - constraint 6 inverted, and the worse direction.
        let (cleanup, unnamed) = match crate::elastic_transfer::remove_orphan_temporary(destination_root, file) {
            Ok(crate::elastic_transfer::OrphanCleanup::Removed { fsync }) => {
                let mut said = format!(
                    "removed an abandoned temporary copy: {} operation={}",
                    file.temporary.as_deref().unwrap_or("unknown"),
                    journal.transfer.as_ref().map_or("", |t| t.operation_id.as_str()),
                );
                // The file IS gone; only the durability of the directory entry
                // is in doubt. Said as an extra clause, never as a retraction.
                if let Some(error) = fsync {
                    said.push_str(&format!("; directory entry unconfirmed: {error}"));
                }
                emit_notice(&format!("elastic mover: {said}"));
                (Some(said), true)
            }
            Ok(crate::elastic_transfer::OrphanCleanup::Absent) => (None, false),
            Err(failure) => {
                let said = format!("an abandoned temporary copy was not removed: {failure}");
                emit_notice(&format!("elastic mover: {said}"));
                (Some(said), false)
            }
        };
        let reason = bounded_text(
            &match &cleanup {
                Some(said) => format!("unresolved record: {error}; {said}"),
                None => format!("unresolved record: {error}"),
            },
            TRANSFER_DETAIL_LIMIT,
        );
        let parity = !journal.spec.parity.is_empty();
        let removed = unnamed;
        if let Some(transfer) = journal.transfer.as_mut() {
            transfer.current_failed = Some(reason.clone());
            // The record the journal keeps is the one that must stop claiming
            // the deleted copy; `file` is the caller's own snapshot.
            if removed {
                if let Some(current) = transfer.current.as_mut() {
                    current.temporary_removed = true;
                }
            }
            note_issue(transfer, &file.source, ElasticMoverIssueKind::Attention, &reason, 0);
        }
        if parity {
            journal.stale_parity_bytes.get_or_insert(file.source_identity.size);
        }
        match root.save(journal) {
            Ok(()) => reason,
            Err(save) => format!("{reason}; state write: {save}"),
        }
    }

    /// A journal write the size limit refused leaves the record exactly as
    /// the disk holds it, with nothing saying its attempt gave up - and the
    /// next run would retry a record that cannot be written. The last durable
    /// state gets a SHORT, FIXED failure text instead, never the error itself
    /// (which may be what overflowed), and the next run can close it.
    const SHORT_STUCK_REASON: &str = "unresolved record: the journal write was refused";
    const SHORT_ATTENTION: &str = "operation stopped; its details did not fit in the journal";

    fn stick_short_record(root: &Root, journal: &mut Journal, error: String) -> String {
        let array_id = journal.spec.array_id.clone();
        let mut stored = match root.load(&array_id) {
            Ok(stored) => stored,
            Err(load) => return format!("{error}; state read: {load}"),
        };
        let parity = !stored.spec.parity.is_empty();
        let Some(transfer) = stored.transfer.as_mut().filter(|transfer| {
            transfer.finished_at.is_none() && transfer.current.is_some() && transfer.current_failed.is_none()
        }) else {
            return error;
        };
        let size = transfer.current.as_ref().map_or(0, |file| file.source_identity.size);
        transfer.current_failed = Some(SHORT_STUCK_REASON.into());
        transfer.phase = ElasticMoverPhase::NeedsAttention;
        transfer.detail = Some(SHORT_STUCK_REASON.into());
        // Every byte counts on this write: a re-run measures the issues again.
        transfer.issues.clear();
        if parity {
            stored.stale_parity_bytes.get_or_insert(size);
        }
        match root.save(&stored) {
            Ok(()) => {
                *journal = stored;
                format!("{error}; {SHORT_STUCK_REASON}")
            }
            Err(save) => format!("{error}; state write: {save}"),
        }
    }

    /// Drives the one in-flight record to `Done` or `Restored`: parents first,
    /// then the per-file state machine. Every durable step goes through
    /// `Root::save`.
    fn finish_file(
        root: &Root,
        journal: &mut Journal,
        source: &Path,
        target: &Path,
        array_lock: &File,
        mut file: TransferFile,
        host: &mut dyn MoverHost,
    ) -> Result<FileOutcome, String> {
        let durable = std::cell::Cell::new(true);
        // A refused journal write and a failed checkpoint are different: the
        // first leaves the durable record looking healthy, the second does not.
        let save_refused = std::cell::Cell::new(false);
        let mut persist = |record: &TransferFile| -> Result<(), String> {
            let saved = transfer_mut(&mut *journal)
                .map(|transfer| transfer.current = Some(record.clone()))
                .and_then(|()| root.save(&*journal));
            if let Err(error) = saved {
                durable.set(false);
                save_refused.set(true);
                return Err(error);
            }
            let checked = host.checkpoint(record);
            if checked.is_err() {
                durable.set(false);
            }
            checked
        };
        let mut executed = Ok(());
        if file_phase_rank(file.phase) <= file_phase_rank(TransferFilePhase::RenameIntent) {
            executed = crate::elastic_transfer::prepare_parents(source, target, &mut file, &mut persist);
        }
        let executed = executed.and_then(|()| transfer_file(source, target, &mut file, &mut persist));
        match executed {
            Ok(end) => record_end(root, journal, &file, end, None),
            // A refused journal write is a crash for the state machine, with
            // one difference: the durable record still looks healthy, so it
            // gets the short fixed failure text the next run can close.
            Err(error) if save_refused.get() => Err(stick_short_record(root, journal, error)),
            // A failed checkpoint leaves the record exactly as persisted.
            Err(error) if !durable.get() => Err(error),
            // A syscall failed: reverse the move from wherever it got to, unless
            // the original is already gone or the reversal itself is what failed.
            Err(error)
                if file_phase_rank(file.phase) < file_phase_rank(TransferFilePhase::UnlinkConfirmed) =>
            {
                match crate::elastic_transfer::withdraw_record(source, target, &mut file, &mut persist) {
                    Ok(end) => record_end(root, journal, &file, end, Some(error)),
                    Err(_) if save_refused.get() => Err(stick_short_record(root, journal, error)),
                    Err(_) if !durable.get() => Err(error),
                    Err(rollback) => Err(stick_record(
                        root,
                        journal,
                        target,
                        array_lock,
                        &file,
                        format!("{error}; withdrawal failed: {rollback}"),
                    )),
                }
            }
            Err(error) => Err(stick_record(root, journal, target, array_lock, &file, error)),
        }
    }

    /// Records how a record ended: a move is counted and marks parity stale, a
    /// reversal only clears the record. `failure` is the syscall error a
    /// reversal answered. Every notice of the end is an Attention issue.
    fn record_end(
        root: &Root,
        journal: &mut Journal,
        file: &TransferFile,
        end: TransferEnd,
        failure: Option<String>,
    ) -> Result<FileOutcome, String> {
        let (outcome, notices) = match end {
            TransferEnd::Moved { unreadable, mut notices } if file.phase == TransferFilePhase::Done => {
                if let Some(error) = unreadable {
                    notices.insert(0, format!("source removed by identity after a read error: {error}"));
                }
                let size = file.source_identity.size;
                let transfer = transfer_mut(journal)?;
                transfer.moved_files = transfer
                    .moved_files
                    .checked_add(1)
                    .ok_or("file counter overflow")?;
                transfer.moved_bytes = transfer.moved_bytes.saturating_add(size);
                // Parity no longer describes a data branch that just gained a file.
                if !journal.spec.parity.is_empty() {
                    journal.stale_parity_bytes =
                        Some(journal.stale_parity_bytes.unwrap_or(0).saturating_add(size));
                }
                (FileOutcome::Moved, notices)
            }
            TransferEnd::Withdrawn { reason, notices } if file.phase == TransferFilePhase::Restored => (
                match failure {
                    Some(error) => FileOutcome::RolledBack(error),
                    None => FileOutcome::Skipped(reason),
                },
                notices,
            ),
            _ => return Err("file transfer without a confirmation".into()),
        };
        let transfer = transfer_mut(journal)?;
        transfer.current = None;
        transfer.current_failed = None;
        for notice in notices {
            note_issue(transfer, &file.source, ElasticMoverIssueKind::Attention, &notice, 0);
        }
        root.save(journal)?;
        Ok(outcome)
    }

    /// The files one walk wants to move, in move order: every "no" (eager)
    /// file, then every "yes" file at least `min_age_secs` old, oldest first.
    /// Pinned subtrees never reach this list. `min_free_pct` only triggers an
    /// extra run in the core and plays no part here.
    fn select_candidates(
        entries: Vec<ScanEntry>,
        rules: &MoverRules,
        now_ns: i128,
    ) -> (Vec<ScanFile>, Vec<(String, String)>) {
        let min_age_ns = i128::from(rules.min_age_secs) * 1_000_000_000;
        let mut eager = Vec::new();
        let mut aged = Vec::new();
        let mut refused = Vec::new();
        for entry in entries {
            match entry {
                ScanEntry::Refused { path, reason } => refused.push((path, reason)),
                ScanEntry::File(file) if quarantined(&file.path) => refused.push((
                    file.path,
                    "set-aside original of an unresolved move; left for the administrator".into(),
                )),
                ScanEntry::File(file)
                    if rules
                        .eager_folders
                        .iter()
                        .any(|folder| under_folder(&file.path, folder)) =>
                {
                    eager.push(file)
                }
                ScanEntry::File(file) if now_ns.saturating_sub(file.mtime_ns) >= min_age_ns => aged.push(file),
                ScanEntry::File(_) => {}
            }
        }
        aged.sort_by(|left, right| {
            left.mtime_ns
                .cmp(&right.mtime_ns)
                .then_with(|| left.path.cmp(&right.path))
        });
        eager.extend(aged);
        (eager, refused)
    }

    /// What a walk of the cache means for the next run, without a target or a
    /// write: the same selection `plan_walk` makes, with the files a run would
    /// skip counted apart. Age is taken by mtime like the selection itself, and
    /// an mtime in the future counts as zero seconds old.
    fn cache_age(
        entries: Vec<ScanEntry>,
        rules: &MoverRules,
        stuck: &BTreeSet<String>,
        open: &BTreeSet<(u64, u64)>,
        now_ns: i128,
    ) -> ElasticCacheAge {
        let oldest_ns = entries
            .iter()
            .filter_map(|entry| match entry {
                ScanEntry::File(file) => Some(now_ns.saturating_sub(file.mtime_ns).max(0)),
                ScanEntry::Refused { .. } => None,
            })
            .max();
        let mut age = ElasticCacheAge {
            oldest_secs: oldest_ns.map(|ns| u64::try_from(ns / 1_000_000_000).unwrap_or(u64::MAX)),
            held_files: entries
                .iter()
                .filter(|entry| matches!(entry, ScanEntry::File(file) if quarantined(&file.path)))
                .count() as u64,
            ..ElasticCacheAge::default()
        };
        let (candidates, _) = select_candidates(entries, rules, now_ns);
        for file in candidates {
            if open.contains(&(file.device, file.inode)) || stuck.contains(&path_digest(&file.path)) {
                age.held_files += 1;
            } else {
                age.due_files += 1;
                age.due_bytes = age.due_bytes.saturating_add(file.size);
            }
        }
        age
    }

    /// The entries a mover walk never reaches: the branch filesystem's own
    /// lost+found and every pinned ("use cache: only") subtree.
    fn walk_prunes(rules: &MoverRules) -> impl Fn(&str) -> bool + '_ {
        |path| path == "lost+found" || rules.pinned_folders.iter().any(|folder| under_folder(path, folder))
    }

    /// An original a record left under its quarantine name in the cache root:
    /// never moved as a file of its own, but still a file on the unprotected
    /// cache, so the age probe counts it and the walk reports it.
    fn quarantined(path: &str) -> bool {
        !path.contains('/') && path.starts_with(crate::elastic_transfer::QUARANTINE_PREFIX)
    }

    /// Another data branch holding the same path would shadow the moved file
    /// in the union, or be shadowed by it.
    fn shadowing_branch(env: &MoverEnv, target: &MoverTarget, path: &str) -> Option<String> {
        for other in env.data.iter().filter(|other| other.disk != target.disk) {
            match crate::elastic_transfer::entry_exists(&other.path, path) {
                Ok(false) => {}
                Ok(true) => return Some(format!("the path already exists on branch {}", other.disk)),
                Err(error) => return Some(format!("branch {}: {error}", other.disk)),
            }
        }
        None
    }

    /// The owed coupled Sync through the host's guard and argv. A failure
    /// before SnapRAID starts records no attempt; parity stays marked stale
    /// and a later run owes the Sync.
    fn run_owed_sync(
        root: &Root,
        journal: &mut Journal,
        request: &MoverRequest,
        host: &mut impl MoverHost,
    ) -> Result<(), String> {
        let (spec, program, args) = host.prepare_sync(root, journal)?;
        run_coupled_sync(
            root,
            journal,
            &spec,
            request.operation_id,
            |directory, label| capture_snapraid(root, request.array_lock, directory, label, &program, &args),
            |journal| host.sync_guard(root, journal),
        )
    }

    /// What one walk acts on, measured before anything is written: the
    /// candidates in move order, the refused entries, the descriptors other
    /// processes hold open and the target with its free space.
    struct Walk<'e> {
        candidates: Vec<ScanFile>,
        refused: Vec<(String, String)>,
        open: BTreeSet<(u64, u64)>,
        target: Option<(&'e MoverTarget, u64)>,
    }

    /// The read-only half of a walk. An error here stops the walk as a whole:
    /// the cache root, the open-file scan or a free-space probe failed. One
    /// unreadable directory or entry never does; it comes back refused.
    fn plan_walk<'e>(journal: &Journal, env: &'e MoverEnv<'_>, rules: &MoverRules) -> Result<Walk<'e>, String> {
        let entries = crate::elastic_transfer::scan_cache(&env.cache, walk_prunes(rules))?;
        let open = open_identities(journal, rules, env.open_files)?;
        let (candidates, refused) = select_candidates(entries, rules, env.now_ns);
        let target = if candidates.is_empty() {
            None
        } else {
            Some(match transfer_ref(journal)?.target.clone() {
                Some(disk) => {
                    let target = env
                        .data
                        .iter()
                        .find(|target| target.disk == disk)
                        .ok_or("the durable target branch does not belong to the array")?;
                    (target, (env.space)(&target.path)?.1)
                }
                None => {
                    // MostFree among the data branches; equal free space goes
                    // to the lower disk_id.
                    let mut chosen: Option<(&MoverTarget, u64)> = None;
                    for target in &env.data {
                        let (_, free) = (env.space)(&target.path)?;
                        if chosen.is_none_or(|(best, best_free)| {
                            free > best_free || (free == best_free && target.disk_id < best.disk_id)
                        }) {
                            chosen = Some((target, free));
                        }
                    }
                    chosen.ok_or("array without a data branch")?
                }
            })
        };
        Ok(Walk { candidates, refused, open, target })
    }

    /// The descriptors a run must not move files out from under, when its rules
    /// ask for that. The private mergerfs daemon has to be readable among them.
    fn open_identities(
        journal: &Journal,
        rules: &MoverRules,
        open_files: &dyn Fn(u32) -> Result<BTreeSet<(u64, u64)>, String>,
    ) -> Result<BTreeSet<(u64, u64)>, String> {
        if !rules.skip_open_files {
            return Ok(BTreeSet::new());
        }
        let daemon = journal
            .private
            .as_ref()
            .and_then(|private| private.anchor.as_ref())
            .map(|anchor| anchor.pid)
            .ok_or("skip_open_files needs the anchor of the private mergerfs")?;
        open_files(daemon)
    }

    /// The writing half of a walk: every candidate that passes its checks and
    /// fits is moved, one durable record at a time.
    fn move_walk(
        root: &Root,
        journal: &mut Journal,
        request: &MoverRequest,
        env: &MoverEnv,
        host: &mut impl MoverHost,
        walk: Walk<'_>,
    ) -> Result<(), String> {
        for (path, reason) in walk.refused {
            note_issue(transfer_mut(journal)?, &path, ElasticMoverIssueKind::Refused, &reason, 0);
        }
        let Some((target, free)) = walk.target else {
            return Ok(());
        };
        // A path a record stuck on stays where it is, and so does its copy on
        // the data branch: no later run touches either. The skip set answers
        // for every such path, those whose full record is no longer shown
        // included.
        let stuck: std::collections::BTreeMap<String, String> = journal
            .stuck_paths
            .iter()
            .map(|path| (path.path_sha256.clone(), path.operation_id.clone()))
            .collect();
        // Room is reserved only by a file that passed every other check,
        // oldest first; what does not fit waits for a later run.
        let mut room = free.saturating_sub(env.min_free_bytes);
        for file in walk.candidates {
            if let Some(operation) = stuck.get(&path_digest(&file.path)) {
                note_issue(
                    transfer_mut(journal)?,
                    &file.path,
                    ElasticMoverIssueKind::Refused,
                    &format!("the record is stuck in operation {operation}; the mover leaves it alone"),
                    0,
                );
                continue;
            }
            if walk.open.contains(&(file.device, file.inode)) {
                note_issue(
                    transfer_mut(journal)?,
                    &file.path,
                    ElasticMoverIssueKind::Skipped,
                    "file open in another process",
                    file.size,
                );
                continue;
            }
            if let Some(reason) = shadowing_branch(env, target, &file.path) {
                note_issue(transfer_mut(journal)?, &file.path, ElasticMoverIssueKind::Refused, &reason, 0);
                continue;
            }
            let needed = file.allocated.max(file.size);
            if needed > room {
                note_issue(
                    transfer_mut(journal)?,
                    &file.path,
                    ElasticMoverIssueKind::Skipped,
                    "no space on the target branch above minfreespace",
                    file.size,
                );
                continue;
            }
            // The name the journal will carry must stay inside the bound the
            // validators enforce; nothing reachable comes near it.
            let sequence = transfer_ref(journal)?.sequence;
            if sequence.to_string().len() > TEMPORARY_SEQUENCE_DIGITS {
                note_issue(
                    transfer_mut(journal)?,
                    &file.path,
                    ElasticMoverIssueKind::Refused,
                    "the operation counter exceeds the temporary name length",
                    0,
                );
                continue;
            }
            let temporary = format!(".tentanas-transfer-{}-{sequence}", request.operation_id);
            let planned = crate::elastic_transfer::plan_file(
                &env.cache,
                &target.path,
                &file.path,
                (file.device, file.inode),
                &temporary,
            )
            .and_then(|record| {
                if crate::elastic_transfer::worst_case_record_size(&record)? > TRANSFER_RECORD_LIMIT {
                    return Err("the file record would exceed the journal limit".into());
                }
                // Everything this operation could still write for the file,
                // including the entry its closing write appends, must fit.
                if worst_case_journal_size(journal, &record)? > JOURNAL_LIMIT as usize {
                    return Err("the journal with this file would exceed its read limit".into());
                }
                Ok(record)
            });
            let record = match planned {
                Ok(record) => record,
                Err(reason) => {
                    note_issue(transfer_mut(journal)?, &file.path, ElasticMoverIssueKind::Refused, &reason, 0);
                    continue;
                }
            };
            room -= needed;
            let transfer = transfer_mut(journal)?;
            transfer.sequence = transfer
                .sequence
                .checked_add(1)
                .ok_or("transfer counter overflow")?;
            // The target becomes the operation's target with its first file.
            transfer.target.get_or_insert_with(|| target.disk.clone());
            transfer.current = Some(record.clone());
            root.save(journal)?;
            host.checkpoint(&record)?;
            let outcome = finish_file(root, journal, &env.cache, &target.path, request.array_lock, record, host)?;
            note_outcome(journal, &file.path, file.size, outcome)?;
        }
        Ok(())
    }

    /// Counts a record that ended without moving its file.
    fn note_outcome(journal: &mut Journal, path: &str, size: u64, outcome: FileOutcome) -> Result<(), String> {
        let transfer = transfer_mut(journal)?;
        match outcome {
            FileOutcome::Moved => {}
            FileOutcome::RolledBack(reason) => note_issue(
                transfer,
                path,
                ElasticMoverIssueKind::Refused,
                &format!("copy withdrawn: {reason}"),
                0,
            ),
            FileOutcome::Skipped(reason) => note_issue(transfer, path, ElasticMoverIssueKind::Skipped, &reason, size),
        }
        Ok(())
    }

    /// One walk of the cache with the union serving: finish the file in
    /// flight, move the selected files that fit the target and run the Sync
    /// owed. A walk that cannot go on is reported on the run, and the Sync its
    /// operation owes still runs.
    fn transfer_all(
        root: &Root,
        journal: &mut Journal,
        request: &MoverRequest,
        env: &MoverEnv,
        host: &mut impl MoverHost,
    ) -> Result<(), String> {
        let transfer = transfer_mut(journal)?;
        transfer.phase = ElasticMoverPhase::Moving;
        transfer.walked = false;
        transfer.skipped_files = 0;
        transfer.skipped_bytes = 0;
        transfer.refused_files = 0;
        transfer.issues.clear();
        transfer.detail = None;
        root.save(journal)?;
        if let Some(file) = transfer_ref(journal)?.current.clone() {
            let target = persisted_target(&env.data, transfer_ref(journal)?)?;
            let (path, size) = (file.source.clone(), file.source_identity.size);
            let outcome = finish_file(root, journal, &env.cache, &target, request.array_lock, file, host)?;
            note_outcome(journal, &path, size, outcome)?;
        }
        // The rules the operation announced: a restart runs under them
        // whatever its request carries.
        let rules = transfer_ref(journal)?.rules.clone();
        let walk_error = match plan_walk(journal, env, &rules) {
            Ok(walk) => {
                move_walk(root, journal, request, env, host, walk)?;
                None
            }
            Err(error) => {
                note_issue(
                    transfer_mut(journal)?,
                    ".",
                    ElasticMoverIssueKind::Refused,
                    &format!("cache walk stopped: {error}"),
                    0,
                );
                Some(error)
            }
        };
        transfer_mut(journal)?.walked = walk_error.is_none();
        root.save(journal)?;
        if transfer_sync_owed(journal, transfer_ref(journal)?) {
            transfer_mut(journal)?.phase = ElasticMoverPhase::Syncing;
            root.save(journal)?;
            let synced = run_owed_sync(root, journal, request, host).and_then(|()| {
                if transfer_sync_owed(journal, transfer_ref(journal)?) {
                    return Err("the coupled Sync did not confirm parity".to_string());
                }
                Ok(())
            });
            if let Err(error) = synced {
                return Err(match walk_error {
                    Some(walk) => crate::refusal::reword(&error, |error| format!("{walk}; {error}")),
                    None => error,
                });
            }
        }
        // Nothing is left in flight and nothing is inconsistent: a walk that
        // stopped part-way is a partial run, reported on its issues and its
        // unknown counts, and the next run walks again.
        let transfer = transfer_mut(journal)?;
        transfer.phase = ElasticMoverPhase::Complete;
        transfer.finished_at = Some(timestamp()?);
        transfer.detail = transfer
            .coupled_sync_result
            .as_ref()
            .filter(|run| run.outcome == ElasticSnapraidOutcome::Partial)
            .map(|_| partial_sync_note());
        journal.detail = None;
        root.save(journal)
    }

    /// What a run whose coupled Sync met files changing under it says.
    fn partial_sync_note() -> String {
        crate::refusal::wire(
            "elastic_sync_files_changed",
            &[],
            "files changed during the Sync; the next Sync covers them in parity",
        )
    }

    /// Whether the journal holds a file record a run left in flight that no
    /// attempt has given up on: a record that must be finished or reversed
    /// before clients may use the union. A stuck record (`current_failed`) is
    /// no such thing: nothing ever reverses it, so nothing can later put an
    /// old copy over what clients do meanwhile.
    fn unsettled_record(journal: &Journal) -> bool {
        journal.transfer.as_ref().is_some_and(|transfer| {
            transfer.finished_at.is_none() && transfer.current.is_some() && transfer.current_failed.is_none()
        })
    }

    /// D1 (second review): the union is never published, and never switched
    /// read-write, over an unsettled record. Until the record is settled the
    /// phase on disk is the only witness of what happened to its files; clients
    /// using the union meanwhile could replace or delete the file the record
    /// would later reverse.
    fn serving_guard(journal: &Journal) -> Result<(), String> {
        if unsettled_record(journal) {
            return Err("a file move stopped unresolved; the union will not be published".into());
        }
        Ok(())
    }

    /// Settles the record a run left in flight, on the mounted branches, while
    /// no client can reach them: Restore calls it after mounting and before it
    /// publishes the union. The record ends moved, reversed, or stuck with both
    /// copies kept; anything else leaves it unsettled and the union
    /// unpublished (`serving_guard`), and the next Restore tries again.
    fn settle_before_serving(
        root: &Root,
        journal: &mut Journal,
        cache: &Path,
        data: &[MoverTarget],
        array_lock: &File,
        host: &mut dyn MoverHost,
    ) -> Result<(), String> {
        if !unsettled_record(journal) {
            return Ok(());
        }
        let transfer = transfer_ref(journal)?;
        let file = transfer.current.clone().ok_or("no in-flight record")?;
        let target = persisted_target(data, transfer)?;
        let (path, size) = (file.source.clone(), file.source_identity.size);
        match finish_file(root, journal, cache, &target, array_lock, file, host) {
            Ok(outcome) => note_outcome(journal, &path, size, outcome),
            Err(_) if !unsettled_record(journal) => Ok(()),
            Err(error) => Err(crate::refusal::reword(&error, |error| format!("settling a stopped move: {error}"))),
        }
    }

    /// The branch roots a record's files live under, as the mover sees them.
    fn record_branches(spec: &ElasticSpec, journal: &Journal) -> Result<(PathBuf, Vec<MoverTarget>), String> {
        let cache = spec.cache.first().ok_or("the array has no cache")?;
        Ok((
            PathBuf::from(cache_branch_path(&spec.name, &cache.disk)),
            spec.data
                .iter()
                .zip(&journal.spec.data)
                .map(|(branch, disk)| MoverTarget {
                    disk: branch.disk.clone(),
                    disk_id: disk.disk_id.clone(),
                    path: PathBuf::from(data_branch_path(&spec.name, &branch.disk)),
                })
                .collect(),
        ))
    }

    /// Closes an unfinished run an interruption or a stuck record left, before
    /// a new operation starts: its record in flight is finished or reversed
    /// first, unless its last attempt already gave up on it, and whatever it
    /// could not resolve goes to the stuck history. The Sync it owed is owed by
    /// the journal's stale-parity marker, which the new run's Sync settles.
    fn close_previous_run(
        root: &Root,
        journal: &mut Journal,
        request: &MoverRequest,
        env: &MoverEnv,
        host: &mut impl MoverHost,
    ) -> Result<(), String> {
        let previous = transfer_ref(journal)?.clone();
        // Its Sync cannot still run: SnapRAID would hold the array lock this
        // run holds. It closes as an interrupted attempt with parity stale.
        let mut interrupted = journal.clone();
        if close_interrupted_sync(&mut interrupted, &previous.operation_id, &interrupted_sync_note("the next mover run"))? {
            root.save(&interrupted)?;
            *journal = interrupted;
        }
        if let Some(file) = previous.current.clone().filter(|_| previous.current_failed.is_none()) {
            let target = persisted_target(&env.data, &previous)?;
            let (path, size) = (file.source.clone(), file.source_identity.size);
            match finish_file(root, journal, &env.cache, &target, request.array_lock, file, host) {
                Ok(outcome) => note_outcome(journal, &path, size, outcome)?,
                // A record that stuck is closed below with its failure kept.
                Err(_) if transfer_ref(journal)?.current_failed.is_some() => {}
                Err(error) => return Err(error),
            }
        }
        let mut closed = journal.clone();
        let evicted = close_transfer(&mut closed)?;
        root.save(&closed)?;
        if let Some(dropped) = evicted {
            log_eviction(&dropped);
        }
        *journal = closed;
        Ok(())
    }

    /// The whole mover operation under the one held array lock, with the union
    /// published read-write throughout: the per-file transfer, the coupled
    /// Sync and Complete. Everything beyond the branches goes through `host`.
    fn run_mover(
        root: &Root,
        journal: &mut Journal,
        request: &MoverRequest,
        env: &MoverEnv,
        host: &mut impl MoverHost,
    ) -> Result<(), String> {
        request.rules.validate().map_err(|error| error.to_string())?;
        validate_elastic_uuid(request.operation_id).map_err(|e| e.to_string())?;
        validate_elastic_uuid(request.resume_operation_id).map_err(|e| e.to_string())?;
        if request.operation_id == journal.spec.operation_id
            || request.resume_operation_id == journal.spec.operation_id
            || request.operation_id == request.resume_operation_id
        {
            return Err("invalid mover UUID".into());
        }
        if journal.spec.cache.is_none() {
            return Err("the array has no cache".into());
        }
        // I3 ON THE HELPER'S SIDE. A new mover run ends in a Sync nobody
        // acknowledged, so it does not start over a recorded Scrub or Fix
        // fault; and it does not start while an add is unfinished, whose own
        // Sync is the one owed. The core never sends one there
        // (`mover_admission`); this is the backstop. Neither cause can stand
        // next to an open transfer - both are recorded only by runs that
        // refuse one - so no run this refuses is left unfinished by it.
        if !journal.transfer.as_ref().is_some_and(|transfer| transfer.operation_id == request.operation_id) {
            match &journal.attention {
                Some(ElasticAttention::ParityRun { kind, .. }) if *kind != ElasticSnapraidKind::Sync => {
                    return Err(crate::refusal::wire(
                        "elastic_attention_parity_fault",
                        &[("array", &journal.spec.name)],
                        "the mover ends in a Sync, and the array has an unresolved scrub or repair fault",
                    ));
                }
                Some(ElasticAttention::AddDisk { .. }) => {
                    return Err(crate::refusal::wire(
                        "elastic_attention_add_disk",
                        &[("array", &journal.spec.name)],
                        "the mover waits until the disk addition is finished or undone",
                    ));
                }
                _ => (),
            }
        }
        // A restart is the same operation under the same declared UUIDs. It
        // runs with the rules and coupling that operation announced, so a core
        // that lost its own intent can still finish it.
        let restarting = journal.transfer.as_ref().is_some_and(|transfer| {
            transfer.operation_id == request.operation_id
                && transfer.resume_operation_id == request.resume_operation_id
        });
        if journal.transfer.as_ref().is_some_and(|transfer| {
            (transfer.operation_id == request.operation_id) != restarting
        }) {
            return Err("the mover operation does not match its announced Resume".into());
        }
        if journal.boot_id != env.boot_id {
            return Err(crate::refusal::wire(
                "elastic_restore_after_boot",
                &[("array", &journal.spec.name)],
                "the node restarted since the array was mounted; a Restore comes before the mover",
            ));
        }
        // The only intent a run may find is a Sync of the mover operation it
        // continues: its own on a restart, the unfinished one it closes first
        // otherwise.
        let continued_sync = journal
            .transfer
            .as_ref()
            .filter(|transfer| restarting || transfer.finished_at.is_none())
            .map(|transfer| Pending::Maintenance {
                operation_id: transfer.operation_id.clone(),
                kind: ElasticSnapraidKind::Sync,
            });
        if journal.pending.as_ref().is_some_and(|pending| Some(pending) != continued_sync.as_ref()) {
            return Err("the mover needs no other pending intent".into());
        }
        // An older helper's mover left the union read-only under a Hold only
        // its Resume releases. Nothing moves until that has happened.
        if journal
            .private
            .as_ref()
            .and_then(|private| private.service.as_ref())
            .is_some_and(|service| service.mode == ElasticServiceMode::Hold || service.pending)
        {
            return Err("the array is in a service Hold; a Resume comes before the mover".into());
        }
        host.verify_branches(journal)?;
        let array_id = journal.spec.array_id.clone();
        if restarting {
            let transfer = transfer_ref(journal)?;
            if transfer.phase == ElasticMoverPhase::Complete {
                return Ok(());
            }
            if transfer.finished_at.is_some() {
                return Err("the mover operation is already closed".into());
            }
        } else {
            if let Some(previous) = journal
                .transfer
                .as_ref()
                .filter(|transfer| transfer.finished_at.is_none())
                .map(|transfer| transfer.operation_id.clone())
            {
                if let Err(error) = close_previous_run(root, journal, request, env, host) {
                    let error = mark_attention(root, &array_id, &previous, error);
                    if let Ok(stored) = root.load(&array_id) {
                        *journal = stored;
                    }
                    return Err(error);
                }
            }
            let mut announced = journal.clone();
            announced.transfer = Some(TransferJournal {
                operation_id: request.operation_id.into(),
                resume_operation_id: request.resume_operation_id.into(),
                started_at: timestamp()?,
                finished_at: None,
                rules: request.rules.clone(),
                coupled_sync: request.coupled_sync,
                coupled_sync_result: None,
                sync_attempt: 0,
                phase: ElasticMoverPhase::Announced,
                target: None,
                sequence: 0,
                current: None,
                evicted: 0,
                current_failed: None,
                moved_files: 0,
                moved_bytes: 0,
                skipped_files: 0,
                skipped_bytes: 0,
                refused_files: 0,
                issues: Vec::new(),
                walked: false,
                detail: None,
            });
            root.save(&announced)?;
            *journal = announced;
        }
        if let Err(error) = transfer_all(root, journal, request, env, host) {
            let error = mark_attention(root, &array_id, request.operation_id, error);
            if let Ok(stored) = root.load(&array_id) {
                *journal = stored;
            }
            return Err(error);
        }
        Ok(())
    }

    fn begin_coupled_sync(root: &Root, journal: &mut Journal, run_record: &ElasticSnapraidRun) -> Result<u64, String> {
        let mut prepared = journal.clone();
        let transfer = prepared.transfer.as_ref().ok_or("no transfer")?;
        let owned = Pending::Maintenance {
            operation_id: run_record.operation_id.clone(),
            kind: ElasticSnapraidKind::Sync,
        };
        if transfer.operation_id != run_record.operation_id
            || run_record.kind != ElasticSnapraidKind::Sync
            || run_record.outcome != ElasticSnapraidOutcome::Running
            || transfer.current.is_some()
            // Never overwrite another operation's intent.
            || prepared.pending.as_ref().is_some_and(|pending| *pending != owned)
        {
            return Err("a coupled Sync needs its own transfer after the files finished".into());
        }
        let attempt = transfer.sync_attempt
            .checked_add(1).ok_or("sync attempt counter overflow")?;
        prepared.transfer.as_mut().ok_or("no transfer")?.phase = ElasticMoverPhase::Syncing;
        prepared.transfer.as_mut().ok_or("no transfer")?.coupled_sync_result = Some(run_record.clone());
        prepared.transfer.as_mut().ok_or("no transfer")?.sync_attempt = attempt;
        prepared.last_run = Some(run_record.clone());
        prepared.pending = Some(owned);
        prepared.stage = ElasticStage::SyncPending;
        root.save(&prepared)?;
        *journal = prepared;
        Ok(attempt)
    }

    /// The Sync a mover owes, as one more attempt of the same operation. It
    /// runs only with parity and never after this operation confirmed one.
    fn run_coupled_sync(
        root: &Root,
        journal: &mut Journal,
        spec: &ElasticSpec,
        operation_id: &str,
        process: impl FnOnce(&Path, &str) -> Result<(Option<i32>, Result<SnapraidLog, String>), String>,
        post_guard: impl FnOnce(&Journal) -> Result<bool, String>,
    ) -> Result<(), String> {
        if spec.parity.is_empty()
            || journal
                .transfer
                .as_ref()
                .and_then(|transfer| transfer.coupled_sync_result.as_ref())
                .is_some_and(|run| coupled_sync_settled(run, operation_id))
        {
            return Ok(());
        }
        // The run directory first: a failure here leaves no attempt behind.
        let runs = root.path.join(format!("{}.runs", journal.spec.array_id));
        directory(&runs, true, root.uid)?;
        let operation = runs.join(format!("mover-{operation_id}"));
        directory(&operation, true, root.uid)?;
        File::open(&runs)
            .and_then(|file| file.sync_all())
            .map_err(|e| e.to_string())?;
        let run_record = ElasticSnapraidRun {
            operation_id: operation_id.to_string(),
            kind: ElasticSnapraidKind::Sync,
            started_at: timestamp()?,
            finished_at: None,
            outcome: ElasticSnapraidOutcome::Running,
            exit_code: None,
            total_blocks: None,
            checked_blocks: None,
            accessed_mb: None,
            errors_file: None,
            errors_io: None,
            errors_data: None,
            detail: None,
        };
        let attempt = begin_coupled_sync(root, journal, &run_record)?;
        let label = format!("sync-{attempt}");
        let guard_journal = journal.clone();
        match perform_maintenance(
            root,
            journal,
            run_record,
            spec,
            || process(&operation, &label),
            || post_guard(&guard_journal),
            true,
        ) {
            Ok(run) if matches!(run.outcome, ElasticSnapraidOutcome::Succeeded | ElasticSnapraidOutcome::Partial) => Ok(()),
            Ok(run) => Err(run.detail.unwrap_or_else(|| "the SnapRAID process did not succeed".into())),
            Err(error) => {
                // An attempt recorded as Running must not outlive this call.
                let array_id = journal.spec.array_id.clone();
                let error = close_attempt(root, &array_id, operation_id, error);
                if let Ok(stored) = root.load(&array_id) {
                    *journal = stored;
                }
                Err(error)
            }
        }
    }

    /// The live system is also the mover's production host: the same worker
    /// serves the mount steps and the per-file transfer, so the settle between
    /// the halves of a Restore's mount plan can ask for it
    /// (`StepSystem::settle_host`).
    impl MoverHost for LiveSteps<'_, '_> {
        fn verify_branches(&mut self, journal: &Journal) -> Result<(), String> {
            // An unmounted mountpoint would hand the walk an empty directory
            // of the root filesystem.
            let devices = inventory()?;
            for role in roles(&journal.spec) {
                if matches!(role, ElasticRole::Parity(_)) {
                    continue;
                }
                let device = resolve(role_disk(&journal.spec, role)?, &devices)?;
                filesystem_matches(&journal.spec, role, device)?;
                if !branch_mounted(&journal.spec, role, device)? {
                    return Err("the mover needs the array's branches mounted".into());
                }
            }
            Ok(())
        }

        fn prepare_sync(&mut self, root: &Root, journal: &Journal) -> Result<(ElasticSpec, String, Vec<String>), String> {
            maintenance_guard(root, journal)?;
            let spec = layout(&journal.spec, &inventory()?)?;
            let tools = Tools::resolve(&spec).map_err(|e| e.to_string())?;
            let args = snapraid_args(&spec, &SnapraidAction::Sync).map_err(|e| e.to_string())?;
            Ok((spec, tools.snapraid.clone(), args))
        }

        fn sync_guard(&mut self, root: &Root, journal: &Journal) -> Result<bool, String> {
            maintenance_guard(root, journal).map(|(_, empty)| empty)
        }
    }

    /// The read-only half of a mover walk, run inside the array's namespace
    /// where its cache branch is mounted.
    fn probe_cache_age(journal: &Journal, rules: &MoverRules) -> Result<ElasticCacheAge, String> {
        rules.validate().map_err(|error| error.to_string())?;
        if journal.spec.cache.is_none() {
            return Err("the array has no cache".into());
        }
        let cache = PathBuf::from(mount_path(&journal.spec, ElasticRole::Cache));
        let entries = crate::elastic_transfer::scan_cache(&cache, walk_prunes(rules))?;
        let open = open_identities(journal, rules, &crate::elastic_transfer::open_file_identities)?;
        let stuck = journal
            .stuck_paths
            .iter()
            .map(|path| path.path_sha256.clone())
            .collect();
        Ok(cache_age(entries, rules, &stuck, &open, now_ns()?))
    }

    /// Per-folder bytes over the array's data and cache branches, walked
    /// inside its namespace (`folder_usage`).
    ///
    /// A branch whose directory sits on the same device as its parent is NOT
    /// mounted - its folders there would read as empty - so every folder is
    /// reported `NotMounted` instead; the check runs again after the walk, so
    /// a branch unmounted during it cannot leave a short figure behind.
    #[cfg(target_os = "linux")]
    fn probe_folder_usage(spec: &ElasticCreateSpec, folders: &[String]) -> Result<ElasticFolderUsage, String> {
        let branches: Vec<PathBuf> = roles(spec)
            .into_iter()
            .filter(|role| !matches!(role, ElasticRole::Parity(_)))
            .map(|role| PathBuf::from(mount_path(spec, role)))
            .collect();
        let mounted = |branches: &[PathBuf]| -> Result<bool, String> {
            for branch in branches {
                let parent = branch.parent().ok_or("branch without a parent directory")?;
                match (crate::folder_usage::device_of(branch), crate::folder_usage::device_of(parent)) {
                    (Ok(own), Ok(above)) if own != above => {}
                    _ => return Ok(false),
                }
            }
            Ok(true)
        };
        let all = |gap| ElasticFolderUsage {
            folders: folders
                .iter()
                .map(|name| ElasticFolderBytes { name: name.clone(), bytes: None, gap: Some(gap) })
                .collect(),
        };
        if !mounted(&branches)? {
            return Ok(all(ElasticFolderGap::NotMounted));
        }
        let mut budget = crate::folder_usage::Budget::new(
            USAGE_ENTRY_LIMIT,
            std::time::Instant::now() + std::time::Duration::from_secs(USAGE_DEADLINE_SECS),
        );
        let usage = ElasticFolderUsage { folders: folder_usage_over(&branches, folders, &mut budget) };
        if !mounted(&branches)? {
            return Ok(all(ElasticFolderGap::NotMounted));
        }
        Ok(usage)
    }

    #[cfg(not(target_os = "linux"))]
    fn probe_folder_usage(_: &ElasticCreateSpec, _: &[String]) -> Result<ElasticFolderUsage, String> {
        Err("folder usage needs Linux".into())
    }

    /// Each folder summed over `branches`, sharing one budget: a folder with
    /// any branch unreadable or over budget has no figure at all.
    #[cfg(target_os = "linux")]
    pub(crate) fn folder_usage_over(
        branches: &[PathBuf],
        folders: &[String],
        budget: &mut crate::folder_usage::Budget,
    ) -> Vec<ElasticFolderBytes> {
        folders
            .iter()
            .map(|name| {
                let mut total = 0u64;
                for branch in branches {
                    if budget.spent() {
                        return ElasticFolderBytes { name: name.clone(), bytes: None, gap: Some(ElasticFolderGap::OverBudget) };
                    }
                    match crate::folder_usage::folder_bytes(branch, name, budget) {
                        Ok(bytes) => total = total.saturating_add(bytes),
                        Err(gap) => {
                            let gap = match gap {
                                crate::folder_usage::Gap::OverBudget => ElasticFolderGap::OverBudget,
                                crate::folder_usage::Gap::Unreadable => ElasticFolderGap::Unreadable,
                            };
                            return ElasticFolderBytes { name: name.clone(), bytes: None, gap: Some(gap) };
                        }
                    }
                }
                ElasticFolderBytes { name: name.clone(), bytes: Some(total), gap: None }
            })
            .collect()
    }

    /// The usage walk, entered WITHOUT the Elastic locks.
    ///
    /// The journal is read under them like every command's, and the array
    /// must be private, restored in this boot and anchored; then the locks
    /// are released before the namespace is entered. The walk only reads, and
    /// holding the node lock for up to `USAGE_DEADLINE_SECS` would refuse
    /// every other Elastic command on the node as busy for that long - the
    /// n11 read of this very array included. What the locks would have kept
    /// out is a mover or a Restore running meanwhile: a file in flight may
    /// then be counted on both branches or on neither, the same imprecision a
    /// client writing during the walk already brings, and a branch unmounted
    /// meanwhile is caught by `probe_folder_usage`'s second mount check.
    ///
    /// The walk is REGISTERED before the locks go (critic wave 7, MAJOR 1):
    /// its worker holds descriptors on the branch filesystems and sits in the
    /// array's namespace for up to `USAGE_DEADLINE_SECS`, so an unmount (a
    /// replace, an add-disk abort) would get `EBUSY` and a dissolve would find
    /// a live process in the namespace it is releasing. Every command that may
    /// change the array stops a registered walk first (`stop_folder_walk`),
    /// and a new walk cannot start meanwhile because it needs the node lock
    /// that command holds.
    fn folder_usage_unlocked(root: Root, journal: Journal, folders: &[String]) -> Result<serde_json::Value, String> {
        if journal.boot_id != boot_id()? {
            return Err(crate::refusal::wire(
                "elastic_restore_after_boot",
                &[("array", &journal.spec.name)],
                "the node restarted since the array was mounted; folder usage is measured after a Restore",
            ));
        }
        let anchor = journal
            .private
            .as_ref()
            .and_then(|private| private.anchor.clone())
            .ok_or("no array anchor; folder usage cannot be measured")?;
        let spec = journal.spec.clone();
        let walk = walk_lock(&root.path, &spec.array_id, root.uid)?;
        let walk_fd = walk.as_raw_fd();
        drop(root);
        let result = elastic_namespace::run(
            &private_paths(&spec),
            Entry::Existing(&anchor),
            &[walk_fd],
            |_| {
                // The worker is what holds the branches: its pid is what a
                // stopping command kills.
                record_walker(walk_fd)?;
                let measured = probe_folder_usage(&spec, folders).map(PrivateResponse::FolderUsage);
                // The pid is blanked before the worker ends (critic wave 7,
                // R2-2 b): the parent still holds the registration for a
                // moment after this process is gone, and in that window a
                // stopping command must not find a pid the kernel may already
                // have given to someone else.
                forget_walker(walk_fd);
                measured
            },
            |_| Err("folder usage does not publish the union".into()),
        )?;
        drop(walk);
        result.value.public_result(false)
    }

    /// The registration of a running folder walk of array `id`: an exclusive
    /// lock on `<root>/<id>.walk`, emptied, into which the walk's worker writes
    /// its pid. A second walk of the same array is refused as busy.
    fn walk_lock(root: &Path, id: &str, uid: u32) -> Result<File, String> {
        validate_elastic_uuid(id).map_err(|e| e.to_string())?;
        let file = lock(&root.join(format!("{id}.walk")), uid)?;
        file.set_len(0).map_err(|e| e.to_string())?;
        Ok(file)
    }

    /// Writes this process's pid into the walk registration (in the worker).
    fn record_walker(fd: RawFd) -> Result<(), String> {
        let pid = std::process::id().to_string();
        let written = unsafe { libc::pwrite(fd, pid.as_ptr().cast(), pid.len(), 0) };
        if written != pid.len() as isize {
            return Err(format!("walk registration: {}", std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Blanks the pid in the walk registration (in the worker, as it ends).
    fn forget_walker(fd: RawFd) {
        unsafe { libc::ftruncate(fd, 0) };
    }

    /// How long a stopping command waits for a killed walk to let go.
    const WALK_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

    /// Stops a folder walk of array `id` that is running right now, and waits
    /// until it has let go of the branches. Called with the node lock held by
    /// every command that may unmount, replace, add, remove or dissolve.
    ///
    /// No walk (the registration is free): returns at once. A walk: its worker
    /// - named by the pid it wrote, and killed only if that pid is a process
    /// running THIS helper binary, so a stale or reused pid is never shot - is
    /// sent SIGKILL. The walk's own helper then sees its worker die, answers
    /// the core with an error (the core retries the measurement later) and
    /// releases the registration, which is what this waits for. A walk that
    /// does not let go within `wait` refuses the command as busy rather than
    /// letting it meet `EBUSY` halfway through.
    fn stop_folder_walk(root: &Path, id: &str, uid: u32, wait: std::time::Duration) -> Result<(), String> {
        validate_elastic_uuid(id).map_err(|e| e.to_string())?;
        let path = root.join(format!("{id}.walk"));
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("walk registration: {e}")),
        };
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.uid() != uid || metadata.nlink() != 1 || metadata.mode() & 0o777 != 0o600 {
            return Err("foreign walk registration file".into());
        }
        let deadline = std::time::Instant::now() + wait;
        let mut killed = None;
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
                return Ok(());
            }
            if let Some(pid) = registered_walker(&file) {
                if killed != Some(pid) && same_executable(pid) {
                    unsafe { libc::kill(pid, libc::SIGKILL) };
                    killed = Some(pid);
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(format!("{ELASTIC_BUSY} the array's folder usage walk did not end"));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn registered_walker(file: &File) -> Option<libc::pid_t> {
        let mut text = [0u8; 16];
        let read = unsafe { libc::pread(file.as_raw_fd(), text.as_mut_ptr().cast(), text.len(), 0) };
        if read <= 0 {
            return None;
        }
        std::str::from_utf8(&text[..read as usize]).ok()?.trim().parse().ok().filter(|pid| *pid > 1)
    }

    /// Whether `pid` runs the same binary as this process.
    ///
    /// After an in-place helper upgrade a walk started by the old binary
    /// reads `<path> (deleted)` (critic wave 7, R2-2 a): it is still this
    /// helper at this path, and it must be stopped like any other walk, or
    /// every array command would be refused as busy until it ends.
    fn same_executable(pid: libc::pid_t) -> bool {
        match (std::fs::read_link(format!("/proc/{pid}/exe")), std::fs::read_link("/proc/self/exe")) {
            (Ok(theirs), Ok(ours)) => same_binary_path(&theirs, &ours),
            _ => false,
        }
    }

    /// `theirs` names the binary `ours` does, also when the kernel marks it
    /// replaced on disk with its ` (deleted)` suffix.
    fn same_binary_path(theirs: &Path, ours: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        const REPLACED: &str = " (deleted)";
        let bare = |path: &Path| -> std::ffi::OsString {
            let bytes = path.as_os_str().as_bytes();
            std::ffi::OsStr::from_bytes(bytes.strip_suffix(REPLACED.as_bytes()).unwrap_or(bytes)).to_os_string()
        };
        bare(theirs) == bare(ours)
    }

    fn mover(
        root: &Root,
        journal: &mut Journal,
        request: &MoverRequest,
        worker: &mut Worker<'_>,
    ) -> Result<ElasticMoverResult, String> {
        let spec = layout(&journal.spec, &inventory()?)?;
        let (cache, data) = record_branches(&spec, journal)?;
        let space = |path: &Path| -> Result<(u64, u64), String> {
            let (size, _, free) = capacity(path.to_str().ok_or("the branch path is not UTF-8")?)?;
            Ok((size, free))
        };
        let env = MoverEnv {
            cache,
            data,
            min_free_bytes: min_free_space_bytes(&spec)?,
            space: &space,
            open_files: &crate::elastic_transfer::open_file_identities,
            now_ns: now_ns()?,
            boot_id: boot_id()?,
        };
        let mut host = LiveSteps { worker: Some(worker) };
        run_mover(root, journal, request, &env, &mut host)?;
        let state = observe(journal, host.worker.as_deref());
        let run = state.last_mover.clone().ok_or("no mover result")?;
        Ok(ElasticMoverResult { state, run })
    }

    fn timestamp() -> Result<String, String> {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs() as libc::time_t;
        let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
        if unsafe { libc::gmtime_r(&seconds, time.as_mut_ptr()) }.is_null() {
            return Err("no UTC time".into());
        }
        let time = unsafe { time.assume_init() };
        Ok(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            time.tm_year + 1900,
            time.tm_mon + 1,
            time.tm_mday,
            time.tm_hour,
            time.tm_min,
            time.tm_sec
        ))
    }

    fn valid_timestamp(value: &str) -> bool {
        let bytes = value.as_bytes();
        if bytes.len() != 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' || bytes[13] != b':' || bytes[16] != b':' || bytes[19] != b'Z' {
            return false;
        }
        if (0..20).any(|index| ![4, 7, 10, 13, 16, 19].contains(&index) && !bytes[index].is_ascii_digit()) {
            return false;
        }
        let number = |start: usize, end: usize| value[start..end].parse::<u32>().ok();
        let (year, month, day, hour, minute, second) = match (number(0, 4), number(5, 7), number(8, 10), number(11, 13), number(14, 16), number(17, 19)) {
            (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) => (year, month, day, hour, minute, second),
            _ => return false,
        };
        if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 { return false; }
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        day >= 1 && day <= days[(month - 1) as usize]
    }

    /// A coupled Sync of this operation that left parity current, or that ran
    /// to its end with only files changing under it (`Partial`).
    fn coupled_sync_settled(run: &ElasticSnapraidRun, operation_id: &str) -> bool {
        coupled_sync_success(run, operation_id)
            || (run.operation_id == operation_id
                && run.kind == ElasticSnapraidKind::Sync
                && run.outcome == ElasticSnapraidOutcome::Partial
                && run.finished_at.as_ref().is_some_and(|finished| {
                    valid_timestamp(finished) && valid_timestamp(&run.started_at) && finished.as_str() >= run.started_at.as_str()
                })
                && run.exit_code == Some(1)
                && run.errors_file.is_some_and(|value| value > 0)
                && run.errors_io == Some(0)
                && run.errors_data == Some(0))
    }

    fn coupled_sync_success(run: &ElasticSnapraidRun, operation_id: &str) -> bool {
        run.operation_id == operation_id
            && run.kind == ElasticSnapraidKind::Sync
            && run.outcome == ElasticSnapraidOutcome::Succeeded
            && run.finished_at.as_ref().is_some_and(|finished| valid_timestamp(finished) && valid_timestamp(&run.started_at) && finished.as_str() >= run.started_at.as_str())
            && run.exit_code == Some(0)
            && !run.errors_file.is_some_and(|value| value > 0)
            && !run.errors_io.is_some_and(|value| value > 0)
            && !run.errors_data.is_some_and(|value| value > 0)
    }

    fn plan_role(plan: &ElasticSpec, device: &str) -> Result<ElasticRole, String> {
        if let Some(index) = plan.data.iter().position(|d| d.device == device) {
            return Ok(ElasticRole::Data((index + 1) as u16));
        }
        if plan.cache.iter().any(|d| d.device == device) {
            return Ok(ElasticRole::Cache);
        }
        plan.parity
            .iter()
            .find(|d| d.device == device)
            .map(|d| ElasticRole::Parity(d.index))
            .ok_or_else(|| "a plan device outside the specification".into())
    }

    /// What one `execute_steps` call may do beyond mounting.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum StepMode {
        /// Create: may format and run the first Sync; publishes the union.
        Create,
        /// Restore: never formats; publishes the union.
        Restore,
        /// Adding one data disk to a LIVE array: formats exactly the slot the
        /// journal has just gained, mounts it, adds it to the running union
        /// and syncs. It never mounts a union of its own - the one that is
        /// already serving is the point - so `MergerfsMount` stays refused.
        AddDisk,
        /// Replacing the disk of one data slot: formats exactly that slot,
        /// whose role the identity swap took out of `formatted`. It mounts
        /// nothing and syncs nothing - the Restore that follows mounts every
        /// branch and publishes the union, and the rebuild and the Sync run as
        /// their own recorded operations.
        Replace,
    }

    /// The effects below `execute_steps`: devices, filesystems, mounts, tools
    /// and the private mergerfs. The executor keeps every pending intent,
    /// save and mode decision; tests replace only this boundary.
    trait StepSystem {
        /// The array disk as a present block device.
        fn device(&mut self, disk: &ElasticDiskSpec) -> Result<Device, String>;
        fn filesystem_matches(
            &mut self,
            spec: &ElasticCreateSpec,
            role: ElasticRole,
            device: &Device,
        ) -> Result<(), String>;
        fn branch_mounted(
            &mut self,
            spec: &ElasticCreateSpec,
            role: ElasticRole,
            device: &Device,
        ) -> Result<bool, String>;
        fn union_mounted(&mut self, spec: &ElasticSpec) -> Result<bool, String>;
        fn directory_empty(&mut self, path: &str) -> Result<bool, String>;
        fn make_directory(&mut self, path: &str, uid: u32) -> Result<(), String>;
        fn clean_device(&mut self, device: &Device) -> Result<(), String>;
        fn mount(
            &mut self,
            filesystem: &str,
            options: &[String],
            device: &Device,
            mountpoint: &str,
            locks: &[RawFd],
        ) -> Result<(), String>;
        fn run_tool(&mut self, program: &Path, args: &[String], locks: &[RawFd]) -> Result<(), String>;
        /// SnapRAID with its log captured, as `capture_snapraid` runs it.
        fn run_snapraid(
            &mut self,
            root: &Root,
            array_lock: &File,
            directory: &Path,
            label: &str,
            program: &Path,
            args: &[String],
        ) -> Result<(Option<i32>, Result<SnapraidLog, String>), String>;
        fn write_file(&mut self, path: &str, content: &str, uid: u32) -> Result<(), String>;
        /// Add one branch to a union that is already mounted.
        fn add_branch(&mut self, union: &str, branch: &str) -> Result<(), String>;
        /// The branch specs the live union at `union` serves, or `None` when
        /// no union is mounted there. An error when it cannot be read.
        fn union_branches(&mut self, union: &str) -> Result<Option<Vec<String>>, String>;
        /// The names in a directory.
        fn directory_entries(&mut self, path: &str) -> Result<Vec<String>, String>;
        fn unmount(&mut self, mountpoint: &str) -> Result<(), String>;
        /// Every signature `wipefs --no-act` reports on the device.
        fn signatures(&mut self, device: &Device) -> Result<Vec<WipedSignature>, String>;
        /// Erases every signature, behind the exclusive open, and verifies
        /// the device reads blank afterwards.
        fn wipe(&mut self, device: &Device) -> Result<(), String>;
        /// Whether every parity file of `plan` is still empty - parity no
        /// Sync has written yet. SnapRAID's log of a Sync over such parity has
        /// its own shape, which `SnapraidLog::apply` accepts only when told.
        fn parity_empty(&mut self, plan: &ElasticSpec) -> Result<bool, String>;
        /// Whether a private worker hosts the union.
        fn has_worker(&self) -> bool;
        fn start_mergerfs(&mut self, program: &Path, args: &[String], log: &File) -> Result<Anchor, String>;
        fn publish(&mut self, anchor: &Anchor) -> Result<(), String>;
        /// The mover host over this same system, when it has a private worker:
        /// what the settle between the halves of a mount plan drives the
        /// per-file transfer through. `None` means there is no private array
        /// here, and so no record to settle.
        fn settle_host(&mut self) -> Option<&mut dyn MoverHost>;
    }

    /// The live system: real devices and tools, and the private worker if any.
    struct LiveSteps<'a, 'w> {
        worker: Option<&'a mut Worker<'w>>,
    }

    impl StepSystem for LiveSteps<'_, '_> {
        fn device(&mut self, disk: &ElasticDiskSpec) -> Result<Device, String> {
            let devices = inventory()?;
            resolve(disk, &devices).cloned()
        }

        fn filesystem_matches(
            &mut self,
            spec: &ElasticCreateSpec,
            role: ElasticRole,
            device: &Device,
        ) -> Result<(), String> {
            filesystem_matches(spec, role, device)
        }

        fn branch_mounted(
            &mut self,
            spec: &ElasticCreateSpec,
            role: ElasticRole,
            device: &Device,
        ) -> Result<bool, String> {
            branch_mounted(spec, role, device)
        }

        fn union_mounted(&mut self, spec: &ElasticSpec) -> Result<bool, String> {
            union_mounted(spec)
        }

        fn directory_empty(&mut self, path: &str) -> Result<bool, String> {
            Ok(std::fs::read_dir(path).map_err(|e| e.to_string())?.next().is_none())
        }

        fn make_directory(&mut self, path: &str, uid: u32) -> Result<(), String> {
            if self.worker.is_some() && Path::new(path).starts_with(BRANCH_ROOT) {
                private_directory(Path::new(BRANCH_ROOT), Path::new(path), uid)
            } else {
                directory(Path::new(path), false, uid)
            }
        }

        fn clean_device(&mut self, device: &Device) -> Result<(), String> {
            clean_device(device)
        }

        fn mount(
            &mut self,
            filesystem: &str,
            options: &[String],
            device: &Device,
            mountpoint: &str,
            locks: &[RawFd],
        ) -> Result<(), String> {
            success(run(
                &tool(&["/usr/bin/mount", "/bin/mount"])?,
                &[
                    "-t".into(),
                    filesystem.into(),
                    "-o".into(),
                    options.join(","),
                    device.path.clone(),
                    mountpoint.into(),
                ],
                None,
                locks,
            )?)
            .map(|_| ())
        }

        fn run_tool(&mut self, program: &Path, args: &[String], locks: &[RawFd]) -> Result<(), String> {
            success(run(program, args, None, locks)?).map(|_| ())
        }

        fn run_snapraid(
            &mut self,
            root: &Root,
            array_lock: &File,
            directory: &Path,
            label: &str,
            program: &Path,
            args: &[String],
        ) -> Result<(Option<i32>, Result<SnapraidLog, String>), String> {
            capture_snapraid(root, array_lock, directory, label, program.to_str().ok_or("program path")?, args)
        }

        fn write_file(&mut self, path: &str, content: &str, uid: u32) -> Result<(), String> {
            atomic_write(Path::new(path), content.as_bytes(), uid)
        }

        fn add_branch(&mut self, union: &str, branch: &str) -> Result<(), String> {
            add_union_branch(Path::new(union), branch)
        }

        fn union_branches(&mut self, union: &str) -> Result<Option<Vec<String>>, String> {
            if !mount_rows()?.iter().any(|row| row.path == union && row.filesystem == "fuse.mergerfs") {
                return Ok(None);
            }
            read_union_branches(Path::new(union)).map(Some)
        }

        fn directory_entries(&mut self, path: &str) -> Result<Vec<String>, String> {
            std::fs::read_dir(path)
                .map_err(|e| format!("{path}: {e}"))?
                .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()).map_err(|e| e.to_string()))
                .collect()
        }

        fn unmount(&mut self, mountpoint: &str) -> Result<(), String> {
            unmount_path(Path::new(mountpoint))
        }

        fn signatures(&mut self, device: &Device) -> Result<Vec<WipedSignature>, String> {
            wipefs_probe(&device.path)
        }

        fn parity_empty(&mut self, plan: &ElasticSpec) -> Result<bool, String> {
            parity_files_empty(plan)
        }

        fn wipe(&mut self, device: &Device) -> Result<(), String> {
            // The same gate the disk wipe is built around: no holder, no
            // mount in any namespace (the exclusive open), and `wipefs`
            // WITHOUT `--force`, which would skip its own exclusive open.
            if !device_holders(device)?.is_empty() {
                return Err(format!("{}: the device has active holders", device.path));
            }
            drop(open_exclusive(&device.path)?);
            let wipefs = tool(&["/usr/sbin/wipefs", "/sbin/wipefs", "/usr/bin/wipefs"])?;
            success(run(&wipefs, &["--all".into(), device.path.clone()], None, &[])?)?;
            let remaining = wipefs_probe(&device.path)?;
            if !remaining.is_empty() {
                return Err(format!(
                    "{}: after the clear the device still reports signatures ({})",
                    device.path,
                    remaining.iter().map(|s| s.kind.as_str()).collect::<Vec<_>>().join(", ")
                ));
            }
            Ok(())
        }

        fn has_worker(&self) -> bool {
            self.worker.is_some()
        }

        fn settle_host(&mut self) -> Option<&mut dyn MoverHost> {
            self.worker.is_some().then(|| self as &mut dyn MoverHost)
        }

        fn start_mergerfs(&mut self, program: &Path, args: &[String], log: &File) -> Result<Anchor, String> {
            self.worker
                .as_deref_mut()
                .ok_or("no private executor")?
                .start_mergerfs(program, args, log)
        }

        fn publish(&mut self, anchor: &Anchor) -> Result<(), String> {
            self.worker
                .as_deref_mut()
                .ok_or("no private executor")?
                .publish(anchor)
                .map(|_| ())
        }

    }

    /// The Restore's mount sequence: the branch mounts, then `settle` on those
    /// branches, then the union - whose step publishes it. The ORDER is the
    /// guarantee: `publish_private` refuses an unsettled record, so a Restore
    /// that published first would fail instead of settling (W-A of the third
    /// review), and one Restore has to be enough.
    fn mount_then_settle(
        root: &Root,
        array_lock: &File,
        journal: &mut Journal,
        plan: &ElasticSpec,
        steps: Vec<ElasticStep>,
        system: &mut dyn StepSystem,
        settle: &mut dyn FnMut(&mut Journal, &mut dyn StepSystem) -> Result<(), String>,
    ) -> Result<(), String> {
        let (branches, union) = split_before_union(steps, &plan.union_path());
        execute_steps(root, array_lock, journal, plan, branches, StepMode::Restore, system)?;
        settle(journal, system)?;
        execute_steps(root, array_lock, journal, plan, union, StepMode::Restore, system)
    }

    fn execute_steps(
        root: &Root,
        array_lock: &File,
        journal: &mut Journal,
        plan: &ElasticSpec,
        steps: Vec<ElasticStep>,
        mode: StepMode,
        system: &mut dyn StepSystem,
    ) -> Result<(), String> {
        let locks = [root.node_lock.as_raw_fd(), array_lock.as_raw_fd()];
        for step in steps {
            match step {
                ElasticStep::Note(_) => (),
                ElasticStep::Mkdir { path } => system.make_directory(&path, root.uid)?,
                ElasticStep::Mkfs {
                    program,
                    device,
                    filesystem,
                    label,
                } => {
                    // Create formats every role; an add formats exactly the
                    // slot the journal has just gained, which the `formatted`
                    // check below is what actually enforces - every older
                    // slot is already in it.
                    if !matches!(mode, StepMode::Create | StepMode::AddDisk | StepMode::Replace) {
                        return Err("only Create, a disk addition and a replacement format".into());
                    }
                    let role = plan_role(plan, &device)?;
                    if journal.formatted.contains(&role) || journal.pending.is_some() {
                        return Err("formatting already started".into());
                    }
                    let disk = role_disk(&journal.spec, role)?.clone();
                    let current = system.device(&disk)?;
                    system.clean_device(&current).map_err(|error| {
                        // H11: an add never formats over a signature, not even
                        // the partial filesystem its own interrupted mkfs may
                        // have left. The undo can wipe exactly that one
                        // (`own_signatures_only`). MEASURED (M1, rig11): an
                        // interrupted mkfs leaves either no signature or only
                        // the slot's own type with its own UUID - never a
                        // foreign one - and mkfs or `wipefs --all` over it is
                        // always clean, so the undo's rule covers every state
                        // it leaves.
                        if mode == StepMode::AddDisk {
                            crate::refusal::wire(
                                "elastic_add_disk_signed",
                                &[("disk", &current.kernel)],
                                format!(
                                    "{}; the disk may carry the signature of an unfinished format of this \
                                     addition; undo the addition, then add the disk again",
                                    crate::refusal::sentence(&error)
                                ),
                            )
                        } else {
                            error
                        }
                    })?;
                    let expected_uuid = disk.expected_uuid.clone();
                    let args = if filesystem == "ext4" {
                        vec![
                            "-F".into(),
                            "-U".into(),
                            expected_uuid,
                            "-L".into(),
                            label,
                            current.path.clone(),
                        ]
                    } else {
                        vec![
                            "-f".into(),
                            "-m".into(),
                            format!("uuid={expected_uuid}"),
                            "-L".into(),
                            label,
                            current.path.clone(),
                        ]
                    };
                    pending_operation(
                        journal,
                        Pending::Format(role),
                        ElasticStage::Formatting,
                        |journal| root.save(journal),
                        || system.run_tool(Path::new(&program), &args, &locks),
                    )?;
                    let refreshed = system.device(&disk)?;
                    system.filesystem_matches(&journal.spec, role, &refreshed)?;
                    journal.formatted.push(role);
                    journal.pending = None;
                    root.save(journal)?;
                }
                ElasticStep::Mount {
                    source,
                    mountpoint,
                    filesystem,
                    options,
                } => {
                    let role = plan_role(plan, &source)?;
                    if mountpoint != mount_path(&journal.spec, role) {
                        return Err("mountpoint does not match the role".into());
                    }
                    let device = system.device(role_disk(&journal.spec, role)?)?;
                    system.filesystem_matches(&journal.spec, role, &device)?;
                    if system.branch_mounted(&journal.spec, role, &device)? {
                        continue;
                    }
                    if !system.directory_empty(&mountpoint)? {
                        return Err("the branch directory is not empty".into());
                    }
                    pending_operation(
                        journal,
                        Pending::Mount(role),
                        ElasticStage::Mounting,
                        |journal| root.save(journal),
                        || system.mount(&filesystem, &options, &device, &mountpoint, &locks),
                    )?;
                    if !system.branch_mounted(&journal.spec, role, &device)? {
                        return Err("no mount after the step".into());
                    }
                    journal.pending = None;
                    root.save(journal)?;
                }
                ElasticStep::WriteFile { path, content, .. } => {
                    pending_operation(
                        journal,
                        Pending::Config,
                        ElasticStage::Mounting,
                        |journal| root.save(journal),
                        || system.write_file(&path, &content, root.uid),
                    )?;
                    journal.pending = None;
                    root.save(journal)?;
                }
                ElasticStep::MergerfsMount {
                    program,
                    branches,
                    mountpoint,
                    options,
                } => {
                    // The members the PLAN serves: the journal's spec, or the
                    // array before an add that never joined (`serving_spec`).
                    for role in plan_roles(plan) {
                        let device = system.device(role_disk(&journal.spec, role)?)?;
                        system.filesystem_matches(&journal.spec, role, &device)?;
                        if !system.branch_mounted(&journal.spec, role, &device)? {
                            return Err("no confirmed branch".into());
                        }
                    }
                    if system.union_mounted(plan)? {
                        continue;
                    }
                    if !system.directory_empty(&mountpoint)? {
                        return Err("the union directory is not empty".into());
                    }
                    let args = vec!["-o".into(), options.join(","), branches.join(":"), mountpoint];
                    if system.has_worker() {
                        journal.pending = Some(Pending::Union);
                        journal.stage = ElasticStage::Mounting;
                        root.save(journal)?;
                        let log_path = root.path.join(format!(
                            "{}.mergerfs-{}-{}.log",
                            journal.spec.array_id,
                            std::process::id(),
                            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
                        ));
                        let log = OpenOptions::new()
                            .write(true).create_new(true).mode(0o600)
                            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                            .open(log_path).map_err(|e| e.to_string())?;
                        File::open(&root.path).and_then(|file| file.sync_all()).map_err(|e| e.to_string())?;
                        let anchor = system.start_mergerfs(Path::new(&program), &args, &log)?;
                        let private = journal.private.as_mut().ok_or("worker without a private journal")?;
                        private.anchor = Some(anchor);
                        private.published = false;
                        root.save(journal)?;
                        if !system.union_mounted(plan)? {
                            return Err("no confirmed private union".into());
                        }
                        publish_private(root, journal, |anchor| system.publish(anchor))?;
                        continue;
                    }
                    // Demon FUSE nie dziedziczy blokad krótkich operacji dyskowych.
                    pending_operation(
                        journal,
                        Pending::Union,
                        ElasticStage::Mounting,
                        |journal| root.save(journal),
                        || system.run_tool(Path::new(&program), &args, &[]),
                    )?;
                    if !system.union_mounted(plan)? {
                        return Err("no confirmed union".into());
                    }
                    journal.pending = None;
                    root.save(journal)?;
                }
                ElasticStep::Run { program, args } => {
                    if !matches!(mode, StepMode::Create | StepMode::AddDisk)
                        || journal.spec.parity.is_empty()
                    {
                        return Err("unexpected sync".into());
                    }
                    if mode == StepMode::AddDisk {
                        add_sync(root, array_lock, journal, plan, &program, &args, system)?;
                        continue;
                    }
                    pending_operation(
                        journal,
                        Pending::Sync,
                        ElasticStage::SyncPending,
                        |journal| root.save(journal),
                        || system.run_tool(Path::new(&program), &args, &locks),
                    )?;
                    journal.sync_completed_at = Some(timestamp()?);
                    journal.pending = None;
                    root.save(journal)?;
                }
                ElasticStep::AddBranch { union, branch } => {
                    if mode != StepMode::AddDisk {
                        return Err("only a disk addition extends a live union".into());
                    }
                    if union != plan.union_path() {
                        return Err("foreign union in the AddBranch step".into());
                    }
                    // The union stays UP, so there is no mount intent to
                    // record and nothing to resume: the xattr write either
                    // took or it did not, and `add_union_branch` reads the
                    // live union back to find out which.
                    //
                    // WHAT IS RECORDED FIRST is that it may take: from here on
                    // the disk may serve files, and only a live read of this
                    // union can prove it does not (I4). Durable before the
                    // write, so no crash can leave a joined disk that the
                    // journal still calls safe to undo.
                    if let Some(ElasticAttention::AddDisk { joined, .. }) = journal.attention.as_mut() {
                        if !*joined {
                            *joined = true;
                            root.save(journal)?;
                        }
                    }
                    system.add_branch(&union, &branch)?;
                }
                _ => return Err("forbidden executor step".into()),
            }
        }
        Ok(())
    }

    /// The roles a mount plan serves, in `roles` order.
    fn plan_roles(plan: &ElasticSpec) -> Vec<ElasticRole> {
        (1..=plan.data.len())
            .map(|slot| ElasticRole::Data(slot as u16))
            .chain((!plan.cache.is_empty()).then_some(ElasticRole::Cache))
            .chain(plan.parity.iter().map(|parity| ElasticRole::Parity(parity.index)))
            .collect()
    }

    /// H12: the Sync that ends an add, judged by its LOG exactly as a manual
    /// Sync is (`SnapraidLog::apply`), never by the exit code alone. The
    /// union serves throughout, so files change under this Sync as under
    /// any other, and snapraid exits 1 for that.
    ///
    /// * `Complete` - parity covers the grown array; the checkpoint moves.
    /// * `FilesChanged` - the add is done; parity is marked out of date, as
    ///   after a manual `Partial`, and the next Sync covers those files.
    /// * anything else - the intent is cleared (the verdict is known, I1),
    ///   parity is marked stale, and the error fails the add, which keeps
    ///   its cause so the resume runs this Sync again.
    /// Whether every parity file of `spec` is still empty, as
    /// `maintenance_guard` decides it for a manual Sync: a parity file of
    /// length zero is parity no Sync has written.
    fn parity_files_empty(spec: &ElasticSpec) -> Result<bool, String> {
        for (directive, path) in snapraid_directives(spec).map_err(|e| e.to_string())? {
            if directive == "content" || !directive.ends_with("parity") {
                continue;
            }
            if std::fs::metadata(&path).map_err(|e| format!("{path}: {e}"))?.len() != 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn add_sync(
        root: &Root,
        array_lock: &File,
        journal: &mut Journal,
        plan: &ElasticSpec,
        program: &str,
        args: &[String],
        system: &mut dyn StepSystem,
    ) -> Result<(), String> {
        let runs = root.path.join(format!("{}.runs", journal.spec.array_id));
        directory(&runs, true, root.uid)?;
        let disk = journal.spec.data.last().ok_or("no disk being added")?;
        let directory_path = runs.join(format!("add-{}", disk.expected_uuid));
        directory(&directory_path, true, root.uid)?;
        // Every attempt keeps its own log: a resume after a failed Sync
        // must not refuse to start over the evidence of the first one.
        let attempt = std::fs::read_dir(&directory_path)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.ends_with(".log")))
            .count()
            + 1;
        let label = format!("sync-{attempt}");
        let mut run = ElasticSnapraidRun {
            operation_id: disk.expected_uuid.clone(),
            kind: ElasticSnapraidKind::Sync,
            started_at: timestamp()?,
            finished_at: None,
            outcome: ElasticSnapraidOutcome::Running,
            exit_code: None,
            total_blocks: None,
            checked_blocks: None,
            accessed_mb: None,
            errors_file: None,
            errors_io: None,
            errors_data: None,
            detail: None,
        };
        // M3 of the release review: an array whose parity no Sync has written
        // yet (created, never filled) answers this Sync with SnapRAID's
        // "nothing to do on empty parity" log, which the log check accepts
        // only when told - exactly as the manual Sync is told by
        // `maintenance_guard`. Measured before the run: the run is what
        // writes it.
        let empty_parity = system.parity_empty(plan)?;
        journal.pending = Some(Pending::Sync);
        journal.stage = ElasticStage::SyncPending;
        root.save(journal)?;
        let verdict = system
            .run_snapraid(root, array_lock, &directory_path, &label, Path::new(program), args)
            .and_then(|(code, parsed)| {
                let log = parsed?;
                match (log.apply(&mut run, plan, empty_parity), code) {
                    (Ok(SnapraidVerdict::Complete), Some(0)) => Ok(SnapraidVerdict::Complete),
                    (Ok(SnapraidVerdict::FilesChanged), Some(1)) => Ok(SnapraidVerdict::FilesChanged),
                    (Err(error), _) => Err(error),
                    _ => Err("the SnapRAID process did not succeed".to_string()),
                }
            });
        journal.pending = None;
        match verdict {
            // The stale marker is NOT cleared here: only a write that records
            // a successful Sync run may clear it (`transfer_transition`), and
            // the add's Sync is not a recorded run. A marker an earlier
            // attempt left stays until the next recorded Sync - conservative.
            Ok(SnapraidVerdict::Complete) => {
                journal.sync_completed_at = Some(timestamp()?);
                root.save(journal)
            }
            Ok(SnapraidVerdict::FilesChanged) => {
                journal.stale_parity_bytes.get_or_insert(0);
                root.save(journal)
            }
            other => {
                let error = other.err().unwrap_or_else(|| "unexpected verdict".into());
                journal.stale_parity_bytes.get_or_insert(0);
                root.save(journal)?;
                Err(bounded_text(
                    &crate::refusal::reword(&error, |error| format!("sync after the disk addition: {error}")),
                    TRANSFER_DETAIL_LIMIT,
                ))
            }
        }
    }

    fn private_directory(base: &Path, path: &Path, uid: u32) -> Result<(), String> {
        let relative = path
            .strip_prefix(base)
            .map_err(|_| "directory outside the private overlay")?;
        directory(base, false, uid)?;
        let overlay_device = std::fs::metadata(base).map_err(|e| e.to_string())?.dev();
        let mut current = base.to_path_buf();
        for component in relative.components() {
            if !matches!(component, std::path::Component::Normal(_)) {
                return Err("invalid private branch directory".into());
            }
            current.push(component);
            let created = match std::fs::DirBuilder::new().mode(0o711).create(&current) {
                Ok(()) => true,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(error) => return Err(error.to_string()),
            };
            let directory = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_CLOEXEC)
                .open(&current)
                .map_err(|e| e.to_string())?;
            let metadata = directory.metadata().map_err(|e| e.to_string())?;
            if metadata.uid() != uid || metadata.mode() & 0o022 != 0 {
                return Err("foreign private branch directory".into());
            }
            if created {
                if unsafe { libc::fchmod(directory.as_raw_fd(), 0o711) } != 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                directory.sync_all().map_err(|e| e.to_string())?;
                File::open(current.parent().ok_or("no branch parent")?)
                    .and_then(|file| file.sync_all())
                    .map_err(|e| e.to_string())?;
            } else if metadata.dev() == overlay_device && metadata.mode() & 0o111 != 0o111 {
                return Err("untraversable directory in the private overlay".into());
            }
        }
        Ok(())
    }

    fn finish(
        root: &Root,
        journal: &mut Journal,
        outcome: Result<(), String>,
        worker: Option<&Worker>,
    ) -> Result<ElasticResult, String> {
        match outcome {
            Ok(()) => {
                let mut completed = journal.clone();
                let mut evicted = None;
                if let Some(service) = completed.private.as_ref().and_then(|private| private.service.as_ref()) {
                    if service.mode != ElasticServiceMode::Online {
                        return Err("a service Hold cannot end as Ready".into());
                    }
                    let worker = worker.ok_or("service Online needs a worker")?;
                    if worker.public_mount().is_none() || worker.union_readonly()? {
                        return Err("service Online without a confirmed RW publication".into());
                    }
                    let service_operation_id = service.operation_id.clone();
                    completed.private.as_mut().ok_or("no private topology")?.service.as_mut()
                        .ok_or("no service state")?.pending = false;
                    // The run the released Hold belonged to is closed, unless a
                    // file of it is still in flight: the next run finishes or
                    // reverses that record and closes the run itself.
                    if completed.transfer.as_ref().is_some_and(|transfer| {
                        transfer.resume_operation_id == service_operation_id
                            && !(transfer.current.is_some() && transfer.current_failed.is_none())
                    }) {
                        evicted = close_transfer(&mut completed)?;
                    }
                }
                // H7: the operations that finish here remount and publish;
                // they do not repair parity and they do not finish an add. A
                // cause that names either stays, and the array with it (I7).
                if matches!(
                    completed.attention,
                    Some(ElasticAttention::ParityRun { .. } | ElasticAttention::AddDisk { .. })
                ) {
                    completed.stage = ElasticStage::NeedsAttention;
                } else {
                    completed.attention = None;
                    completed.stage = ElasticStage::Ready;
                    completed.detail = None;
                }
                root.save(&completed)?;
                // Only now: a refused save drops the clone, and an eviction
                // that never reached the disk must not appear in the log.
                if let Some(dropped) = evicted {
                    log_eviction(&dropped);
                }
                *journal = completed;
            }
            Err(error) => {
                let mut failed = journal.clone();
                enter_attention(&mut failed, ElasticAttention::Other, &error);
                root.save(&failed)?;
                *journal = failed;
            }
        }
        Ok(observe(journal, worker))
    }

    fn publish_private(
        root: &Root,
        journal: &mut Journal,
        publish: impl FnOnce(&Anchor) -> Result<(), String>,
    ) -> Result<(), String> {
        serving_guard(journal)?;
        let private = journal.private.as_mut().ok_or("no private journal")?;
        let anchor = private.anchor.clone().ok_or("no durable anchor")?;
        private.published = false;
        journal.pending = Some(Pending::Union);
        journal.stage = ElasticStage::Mounting;
        root.save(journal)?;
        publish(&anchor)?;
        let mut completed = journal.clone();
        completed
            .private
            .as_mut()
            .ok_or("no private journal")?
            .published = true;
        completed.pending = None;
        root.save(&completed)?;
        *journal = completed;
        Ok(())
    }

    /// What a log that passed its contract says the run did.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum SnapraidVerdict {
        Complete,
        /// A repair that ran to its end and wrote nothing: it is reported as
        /// `NothingRepaired`, which is not a success (see that outcome).
        NothingWritten,
        /// A Sync that ran to its end and skipped only files that changed or
        /// disappeared while it ran. snapraid 13.0 (`cmdline/sync.c`) reports
        /// each such block as `error:<block>:<disk>:<file>: Unexpected attribute
        /// change` or `...: Open ENOENT error.`, counts it in
        /// `summary:error_file`, ends with `summary:exit:error`, prints
        /// "WARNING! Unexpected file errors!" and exits 1 - while the source
        /// calls it "not a serious error ... Rerun the sync command". Measured
        /// on rig11 (2026-09-17): a Sync over files being appended to logged
        /// 9 815 such tags, `summary:error_file:9815`, `error_io:0`,
        /// `error_data:0`, "100% completed" and exit 1, and the next Sync of
        /// the unchanged files ended "Everything OK" with exit 0.
        FilesChanged,
    }

    /// `msg:error:` lines snapraid writes next to a changed-file tag, and
    /// only there.
    const CHANGED_FILE_MESSAGES: [&str; 6] = [
        "msg:error: Unexpected size change at file '",
        "msg:error: Unexpected time change at file '",
        "msg:error: Unexpected inode change from ",
        "msg:error: WARNING! You cannot modify files during a sync.",
        "msg:error: Rerun the sync command when finished.",
        "msg:error: Missing file '",
    ];

    #[derive(Default)]
    struct SnapraidLog {
        fields: BTreeMap<String, Vec<String>>,
        progress: Vec<(u8, u64)>,
        nothing: usize,
        nothing_status: usize,
        clean: usize,
        /// `error:` tags of a file that changed or vanished during the run.
        changed_files: u64,
        /// The `argv:` lines: what the tool was actually invoked with.
        argv: Vec<String>,
        /// A verdict marker that is anything else.
        other_fault: bool,
        /// Markers in the tool's OWN log that are a verdict - `error:`,
        /// `parity_error:`, `msg:error:` - verbatim and bounded, so a run can
        /// say what the tool actually reported instead of only that something
        /// was reported.
        fault: Option<String>,
        /// `msg:fatal:` lines, verbatim and bounded. DESPITE THE SPELLING THIS
        /// IS NOT A VERDICT. Measured on rig11 (2026-09-13), three different
        /// texts arrive under this marker on runs that finished perfectly -
        /// exit 0, complete summary, parity written: the two-parity
        /// recommendation, a content file read from its second copy, and a
        /// first sync assuming an empty content file. Genuine faults carrying
        /// the same marker died before snapraid wrote any summary at all. So
        /// the summary contract below decides the outcome and this text only
        /// travels with the run.
        advisory: Option<String>,
        /// What the tool wrote to stderr, bounded and on one line, or `None`
        /// when it wrote nothing. This is EVIDENCE, never a verdict: snapraid
        /// prints configuration advice there on a perfectly healthy run - an
        /// array with six or more data disks and one parity gets "WARNING! For
        /// N disks, it's recommended to use two parity levels." on EVERY run.
        /// Reading that as failure left a correct array read-only and its
        /// parity marked stale (rig11, 2026-09-12).
        warning: Option<String>,
    }

    /// Keeps a marker line the log carried, verbatim, joined and bounded. The
    /// text is evidence an operator reads, so it is never summarised away -
    /// only cut at the bound every journal text is cut at.
    fn record_marker(slot: &mut Option<String>, line: &str) {
        let text = slot.get_or_insert_with(String::new);
        if text.len() >= TRANSFER_DETAIL_LIMIT {
            return;
        }
        if !text.is_empty() {
            text.push_str("; ");
        }
        text.push_str(&bounded_text(line, TRANSFER_DETAIL_LIMIT));
    }

    fn read_lines(
        file: File,
        mut consume: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut reader = BufReader::new(file);
        loop {
            let mut bytes = Vec::new();
            let count = reader
                .by_ref()
                .take(1024 * 1024 + 1)
                .read_until(b'\n', &mut bytes)
                .map_err(|e| e.to_string())?;
            if count == 0 {
                return Ok(());
            }
            if count > 1024 * 1024 {
                return Err("log line too long".into());
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| "the log is not UTF-8")?;
            for line in text.trim_end_matches('\n').split('\r') {
                if !line.is_empty() {
                    consume(line)?;
                }
            }
        }
    }

    impl SnapraidLog {
        /// Everything the tool said that is EVIDENCE rather than a verdict:
        /// its `msg:fatal:` lines and whatever it wrote to stderr, as one
        /// bounded line for the run's detail.
        fn notes(&self) -> Option<String> {
            let joined = [self.advisory.as_deref(), self.warning.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("; ");
            (!joined.is_empty()).then(|| bounded_text(&joined, TRANSFER_DETAIL_LIMIT))
        }

        fn field(&self, key: &str) -> &[String] {
            self.fields.get(key).map(Vec::as_slice).unwrap_or(&[])
        }

        fn number(&self, key: &str) -> Result<Option<u64>, String> {
            match self.field(key) {
                [] => Ok(None),
                [value] => value
                    .parse()
                    .map(Some)
                    .map_err(|_| format!("invalid counter {key}")),
                _ => Err(format!("repeated counter {key}")),
            }
        }

        fn parse(log: File, stdout: File) -> Result<Self, String> {
            let mut result = Self::default();
            read_lines(log, |line| {
                if line == "msg:status: Nothing to do" {
                    result.nothing_status += 1;
                }
                if let Some((_, value)) = line.strip_prefix("argv:").and_then(|rest| rest.split_once(':')) {
                    if result.argv.len() >= 64 {
                        return Err("too many arguments in the log".into());
                    }
                    result.argv.push(value.to_string());
                }
                let prefix = if line.starts_with("summary:") {
                    "summary:"
                } else if line.starts_with("conf:file:") {
                    "conf:file:"
                } else {
                    ""
                };
                let (key, value) = line[prefix.len()..].split_once(':').unwrap_or(("", ""));
                let key = if prefix == "conf:file:" {
                    "conf:file".to_string()
                } else {
                    format!("{prefix}{key}")
                };
                let value = if prefix == "conf:file:" {
                    &line[prefix.len()..]
                } else {
                    value
                };
                if key.starts_with("summary:")
                    || matches!(
                        key.as_str(),
                        "command"
                            | "conf:file"
                            | "blocksize"
                            | "mode"
                            | "block_count"
                            | "info_count"
                    )
                {
                    let values = result.fields.entry(key).or_default();
                    if values.len() >= 3 {
                        return Err("duplicated log field".into());
                    }
                    values.push(value.to_string());
                }
                if line.starts_with("error:")
                    || line.starts_with("parity_error:")
                    || line.starts_with("msg:error:")
                {
                    record_marker(&mut result.fault, line);
                    // A tag is `error:<block>:<disk>:<file>: <message>`; the
                    // file is escaped, so the message follows the last ": ".
                    let changed_tag = line.starts_with("error:")
                        && line.rsplit_once(": ").is_some_and(|(_, message)| {
                            message == "Unexpected attribute change" || message.starts_with("Open ENOENT error.")
                        });
                    if changed_tag {
                        result.changed_files += 1;
                    } else if !CHANGED_FILE_MESSAGES.iter().any(|message| line.starts_with(message)) {
                        result.other_fault = true;
                    }
                }
                // `msg:fatal:` is snapraid's marker for "something you should
                // know", not for "this run failed": it carries advice and
                // successful recoveries as well as faults. It is kept as text
                // and judged by the summary contract, never on its own.
                if line.starts_with("msg:fatal:") {
                    record_marker(&mut result.advisory, line);
                }
                Ok(())
            })?;
            read_lines(stdout, |line| {
                let line = line.trim();
                if line == "Nothing to do" {
                    result.nothing += 1;
                }
                if line == "Everything OK" {
                    result.clean += 1;
                }
                if let Some((percent, rest)) = line.split_once("% completed, ") {
                    let (mb, _) = rest.split_once(" MB accessed").ok_or("incomplete progress")?;
                    if result.progress.len() >= 2 {
                        return Err("repeated final progress".into());
                    }
                    result.progress.push((
                        percent.parse().map_err(|_| "invalid progress")?,
                        mb.parse().map_err(|_| "invalid MB reading")?,
                    ));
                }
                Ok(())
            })?;
            Ok(result)
        }

        fn identity(&self, spec: &ElasticSpec, command: &str) -> Result<(), String> {
            for key in self.fields.keys().filter(|key| key.starts_with("summary:")) {
                if !matches!(
                    key.as_str(),
                    "summary:exit"
                        | "summary:error_file"
                        | "summary:error_io"
                        | "summary:error_data"
                        | "summary:equal"
                        | "summary:added"
                        | "summary:removed"
                        | "summary:updated"
                        | "summary:moved"
                        | "summary:copied"
                        | "summary:restored"
                ) && !(command == "fix"
                    && matches!(key.as_str(), "summary:error" | "summary:error_recovered" | "summary:error_unrecoverable"))
                {
                    return Err("unknown tool summary".into());
                }
            }
            for (key, expected) in [
                ("command", command.to_string()),
                ("conf:file", spec.config_path()),
                (
                    "blocksize",
                    (u64::from(spec.snapraid.block_size_kib) * 1024).to_string(),
                ),
                ("mode", format!("par{}", spec.parity.len())),
            ] {
                if self.field(key) != [expected] {
                    return Err(format!("foreign or incomplete log: {key}"));
                }
            }
            Ok(())
        }

        fn scan(&self) -> Result<bool, String> {
            let mut changed = false;
            for key in [
                "equal", "added", "removed", "updated", "moved", "copied", "restored",
            ] {
                let value = self
                    .number(&format!("summary:{key}"))?
                    .ok_or("incomplete scan summary")?;
                if key != "equal" && value != 0 {
                    changed = true;
                }
            }
            Ok(changed)
        }

        fn apply(
            &self,
            run: &mut ElasticSnapraidRun,
            spec: &ElasticSpec,
            empty_parity: bool,
        ) -> Result<SnapraidVerdict, String> {
            let command = match &run.kind {
                ElasticSnapraidKind::Sync => "sync",
                ElasticSnapraidKind::Scrub => "scrub",
                ElasticSnapraidKind::Fix { .. } => "fix",
            };
            self.identity(spec, command)?;
            run.total_blocks = self.number("block_count")?;
            run.errors_file = self.number("summary:error_file")?;
            run.errors_io = self.number("summary:error_io")?;
            run.errors_data = self.number("summary:error_data")?;
            if let ElasticSnapraidKind::Fix { disk } = run.kind.clone() {
                return self.repair(run, spec, &disk);
            }
            if run.kind == ElasticSnapraidKind::Sync && self.changed_files > 0 && !self.other_fault {
                return self.changed_files_sync(run);
            }
            // Only the markers that ARE a verdict stop the run here, and the
            // reason names what the tool said. A `msg:fatal:` advisory does
            // NOT short-circuit: everything needed to judge the run is the
            // contract below - the summary, one 100% progress entry, exactly
            // one `Everything OK` and three zeroed counters - and that
            // contract demands positive evidence, so a run that died part-way
            // still fails whatever it printed.
            if let Some(fault) = &self.fault {
                return Err(bounded_text(
                    &format!("fault diagnostics in the log: {fault}"),
                    TRANSFER_DETAIL_LIMIT,
                ));
            }
            let errors = [run.errors_file, run.errors_io, run.errors_data];
            if errors.iter().flatten().any(|v| *v != 0) {
                return Err(crate::refusal::wire(
                    "elastic_snapraid_reported_errors",
                    &[],
                    "the tool reported errors; the run's error counters say which",
                ));
            }
            if run.kind == ElasticSnapraidKind::Sync {
                let scan = if self.scan()? { "diff" } else { "equal" };
                if errors == [None; 3]
                    && empty_parity
                    && self.nothing == 1
                    && self.clean == 0
                    && self.progress.is_empty()
                    && self.field("summary:exit") == [scan]
                {
                    run.total_blocks = Some(0);
                    return Ok(SnapraidVerdict::Complete);
                }
                if self.field("summary:exit") != [scan, "ok"] {
                    return Err("incomplete sync end".into());
                }
                let idle = self.nothing == 1
                    && self.nothing_status == 1
                    && self.progress.is_empty()
                    && self.clean == 0;
                let worked = self.nothing == 0
                    && self.nothing_status == 0
                    && matches!(self.progress.as_slice(), [(100, _)])
                    && self.clean == 1;
                if !idle && !worked {
                    return Err("incomplete sync work".into());
                }
            } else {
                let checked = self
                    .number("info_count")?
                    .ok_or("no scrub block count")?;
                if checked == 0
                    || run.total_blocks.is_none_or(|total| checked > total)
                    || !matches!(self.progress.as_slice(), [(100, _)])
                    || self.clean != 1
                    || self.nothing != 0
                    || self.field("summary:exit") != ["ok"]
                {
                    return Err("incomplete full scrub".into());
                }
                run.checked_blocks = Some(checked);
            }
            if errors != [Some(0); 3] {
                return Err("no error counters".into());
            }
            run.accessed_mb = self.progress.first().map(|(_, mb)| *mb);
            Ok(SnapraidVerdict::Complete)
        }

        /// The contract of a repair, from its own log.
        ///
        /// The invocation is read back from the log's `argv:` lines and must be
        /// one of the two filtered repairs `FixScope` allows: a log of any other
        /// `fix` fails the run whatever it recovered. A repair REPORTS the
        /// errors it met, so its `error:` lines are its work, not its failure;
        /// the verdict is the summary. MEASURED (snapraid 13.0-1): the summary
        /// is `summary:error`, `summary:error_recovered`,
        /// `summary:error_unrecoverable` and `summary:exit` - `ok` with nothing
        /// to do, otherwise `recovered` EVEN WHEN NOTHING WAS RECOVERED (a
        /// block of a file rewritten since the last Sync is counted and
        /// skipped), so the counters decide.
        fn repair(&self, run: &mut ElasticSnapraidRun, spec: &ElasticSpec, disk: &str) -> Result<SnapraidVerdict, String> {
            let config = spec.config_path();
            let invoked: Vec<&str> = self.argv.iter().skip(1).map(String::as_str).collect();
            let args = match invoked.as_slice() {
                ["-l", _, args @ ..] => args,
                _ => return Err("repair log without its invocation".into()),
            };
            let scope = if args == ["-c", config.as_str(), "-e", "fix"] {
                FixScope::MarkedBlocks
            } else if args == ["-c", config.as_str(), "-d", disk, "fix"] {
                FixScope::ReplacedDisk
            } else {
                return Err("repair started without a safe filter".into());
            };
            let count = |key: &str| -> Result<u64, String> {
                self.number(key)?.ok_or_else(|| format!("incomplete fix summary: {key}"))
            };
            let (errors, recovered, unrecoverable) =
                (count("summary:error")?, count("summary:error_recovered")?, count("summary:error_unrecoverable")?);
            if unrecoverable != 0 {
                return Err(crate::refusal::wire(
                    "elastic_fix_unrecoverable",
                    &[("count", &unrecoverable.to_string())],
                    format!("repair: {unrecoverable} errors cannot be recovered from parity"),
                ));
            }
            if recovered > errors {
                return Err("inconsistent repair counters".into());
            }
            let exit: Vec<&str> = self.field("summary:exit").iter().map(String::as_str).collect();
            if !matches!(self.progress.as_slice(), [] | [(100, _)]) {
                return Err("incomplete fix work".into());
            }
            run.accessed_mb = self.progress.first().map(|(_, mb)| *mb);
            // A REPAIR THAT WROTE NOTHING IS NOT A SUCCESS. snapraid says
            // "Everything OK" and exits 0 for it - measured with `-e fix` and
            // no scrub behind it, and with `-e fix` over a file rewritten
            // since the Sync - so only the counters tell the two apart.
            let verdict = match (exit.as_slice(), scope) {
                (["ok"], _) if errors == 0 => {
                    run.detail = Some(crate::refusal::wire(
                        "elastic_fix_nothing_marked",
                        &[],
                        "nothing was repaired: parity has no marked errors; run a scrub, which marks them, \
                         or replace the disk",
                    ));
                    SnapraidVerdict::NothingWritten
                }
                (["recovered"], _) if recovered == 0 => {
                    run.detail = Some(crate::refusal::wire(
                        "elastic_fix_nothing_unchanged",
                        &[("errors", &errors.to_string())],
                        format!(
                            "nothing was repaired: all {errors} marked blocks belong to files changed since \
                             the last Sync, which a repair does not touch"
                        ),
                    ));
                    SnapraidVerdict::NothingWritten
                }
                (["recovered"], _) if recovered == errors => {
                    run.detail = Some(crate::refusal::wire(
                        "elastic_fix_recovered",
                        &[("recovered", &recovered.to_string())],
                        format!("{recovered} blocks repaired"),
                    ));
                    SnapraidVerdict::Complete
                }
                // `-e` repairs only files unchanged since the last Sync; the
                // rest of what the Scrub marked belongs to files users have
                // rewritten since, which the next Sync covers.
                (["recovered"], FixScope::MarkedBlocks) => {
                    run.detail = Some(crate::refusal::wire(
                        "elastic_fix_partly_recovered",
                        &[("recovered", &recovered.to_string()), ("errors", &errors.to_string())],
                        format!(
                            "{recovered} of {errors} blocks repaired; the rest belong to files changed since the last Sync"
                        ),
                    ));
                    SnapraidVerdict::Complete
                }
                _ => return Err("incomplete fix end".into()),
            };
            Ok(verdict)
        }

        /// The contract of a Sync that skipped files changing under it, with
        /// the same demand for positive evidence as a clean one: the whole
        /// summary, the run carried to 100%, file errors only, and none of the
        /// markers that mean anything else.
        fn changed_files_sync(&self, run: &mut ElasticSnapraidRun) -> Result<SnapraidVerdict, String> {
            let scan = if self.scan()? { "diff" } else { "equal" };
            if self.field("summary:exit") != [scan, "error"]
                || run.errors_io != Some(0)
                || run.errors_data != Some(0)
                || !run.errors_file.is_some_and(|count| count > 0)
                || !matches!(self.progress.as_slice(), [(100, _)])
                || self.clean != 0
                || self.nothing != 0
            {
                return Err(bounded_text(
                    &format!(
                        "incomplete end of a sync with changed files: {}",
                        self.fault.as_deref().unwrap_or("")
                    ),
                    TRANSFER_DETAIL_LIMIT,
                ));
            }
            run.accessed_mb = self.progress.first().map(|(_, mb)| *mb);
            Ok(SnapraidVerdict::FilesChanged)
        }
    }

    fn maintenance_guard(root: &Root, journal: &Journal) -> Result<(ElasticSpec, bool), String> {
        if journal.spec.parity.is_empty() {
            return Err("no_parity".into());
        }
        if journal.formatted.len() != roles(&journal.spec).len() {
            return Err("unfinished formatting".into());
        }
        if journal.sync_completed_at.is_none() {
            return Err("unconfirmed first sync".into());
        }
        let devices = inventory()?;
        let spec = layout(&journal.spec, &devices)?;
        for role in roles(&journal.spec) {
            let device = resolve(role_disk(&journal.spec, role)?, &devices)?;
            filesystem_matches(&journal.spec, role, device)?;
            if !branch_mounted(&journal.spec, role, device)? {
                return Err("unmounted branch".into());
            }
        }
        if !union_mounted(&spec)? {
            return Err("unmounted union".into());
        }
        let mut config = String::new();
        private_file(Path::new(&spec.config_path()), root.uid)?
            .take(JOURNAL_LIMIT + 1)
            .read_to_string(&mut config)
            .map_err(|e| e.to_string())?;
        if config != snapraid_config(&spec).map_err(|e| e.to_string())? {
            return Err("config does not match the UUIDs and the journal".into());
        }
        let mut empty = true;
        for (directive, path) in snapraid_directives(&spec).map_err(|e| e.to_string())? {
            if directive != "content" && !directive.ends_with("parity") {
                continue;
            }
            let path = Path::new(&path);
            directory(
                path.parent().ok_or("no metadata directory")?,
                false,
                root.uid,
            )?;
            let file = private_file(path, root.uid)?;
            let metadata = file.metadata().map_err(|e| e.to_string())?;
            let expected = spec
                .parity
                .iter()
                .find(|p| path.starts_with(parity_mount_path(&spec.name, p.index)))
                .map(|p| parity_mount_path(&spec.name, p.index))
                .unwrap_or_else(|| CONFIG_DIR.trim_end_matches('/').into());
            if metadata.dev()
                != std::fs::metadata(&expected)
                    .map_err(|e| e.to_string())?
                    .dev()
            {
                return Err("metadata on a foreign filesystem".into());
            }
            if directive != "content" && metadata.len() != 0 {
                empty = false;
            }
        }
        Ok((spec, empty))
    }

    /// How the run's detail introduces text the tool wrote to stderr, so an
    /// operator reading a run can tell the tool's own words from ours.
    const SNAPRAID_WARNING_PREFIX: &str = "snapraid warning: ";
    /// What is read back from a captured stderr. The text is bounded again to
    /// `TRANSFER_DETAIL_LIMIT` afterwards; this only stops a runaway tool from
    /// making the read itself unbounded.
    const STDERR_CAPTURE_BYTES: u64 = 8 * 1024;

    /// The text the tool wrote to stderr, as one bounded line, or `None` when
    /// it wrote nothing printable. Reopened through `private_file` like the
    /// log and the stdout capture, so the same ownership and mode check covers
    /// it, and whitespace is collapsed so a multi-line advisory still reads as
    /// one sentence in a run's detail.
    fn captured_stderr(path: &Path, uid: u32) -> Result<Option<String>, String> {
        let file = private_file(path, uid)?;
        if file.metadata().map_err(|e| e.to_string())?.len() == 0 {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.take(STDERR_CAPTURE_BYTES)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&bytes);
        let text = bounded_text(
            &text.split_whitespace().collect::<Vec<_>>().join(" "),
            TRANSFER_DETAIL_LIMIT,
        );
        Ok((!text.is_empty()).then_some(text))
    }

    fn capture_snapraid(
        root: &Root,
        array_lock: &File,
        directory: &Path,
        label: &str,
        program: &str,
        args: &[String],
    ) -> Result<(Option<i32>, Result<SnapraidLog, String>), String> {
        let open = |suffix: &str| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(directory.join(format!("{label}.{suffix}")))
                .map_err(|e| e.to_string())
        };
        let log = open("log")?;
        let stdout = open("stdout")?;
        let stderr = open("stderr")?;
        File::open(directory)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        let mut argv = vec![
            "-l".to_string(),
            format!("/proc/self/fd/{}", log.as_raw_fd()),
        ];
        argv.extend_from_slice(args);
        let mut command = process_command(
            Path::new(program),
            &argv,
            false,
            &[
                root.node_lock.as_raw_fd(),
                array_lock.as_raw_fd(),
                log.as_raw_fd(),
            ],
        );
        command
            .current_dir("/")
            .stdout(stdout.try_clone().map_err(|e| e.to_string())?)
            .stderr(stderr.try_clone().map_err(|e| e.to_string())?);
        let result = command.spawn().and_then(|mut child| child.wait());
        for file in [&log, &stdout, &stderr] {
            file.sync_all().map_err(|e| e.to_string())?;
        }
        let status = result.map_err(|e| e.to_string())?;
        let mut parsed = SnapraidLog::parse(
            private_file(&directory.join(format!("{label}.log")), root.uid)?,
            private_file(&directory.join(format!("{label}.stdout")), root.uid)?,
        );
        // stderr DOES NOT decide the outcome. The exit code and the markers
        // the parser recognises in the log and on stdout do; what the tool
        // wrote to stderr travels with the run as evidence, so an advisory
        // printed by a healthy run is read by the operator instead of holding
        // the array.
        if let Some(warning) = captured_stderr(&directory.join(format!("{label}.stderr")), root.uid)?
        {
            match &mut parsed {
                Ok(log) => log.warning = Some(warning),
                // A log this helper cannot parse is a failure on its own, and
                // the reason may well be in what the tool said on stderr: keep
                // the text on that path too rather than swallowing it.
                Err(error) => {
                    *error = bounded_text(
                        &format!("{error}; {SNAPRAID_WARNING_PREFIX}{warning}"),
                        TRANSFER_DETAIL_LIMIT,
                    )
                }
            }
        }
        Ok((status.code(), parsed))
    }

    /// A manual SnapRAID operation. A repair started by an admin only ever
    /// fixes the blocks a Scrub marked bad (`FixScope::MarkedBlocks`); the
    /// whole-disk rebuild belongs to the replacement flow, which asks for it
    /// by name.
    fn maintenance(
        root: &Root,
        journal: Journal,
        operation_id: &str,
        kind: ElasticSnapraidKind,
        acknowledged_fault: Option<&str>,
        worker: Option<&Worker>,
        held_array_lock: Option<&File>,
    ) -> Result<ElasticSnapraidResult, String> {
        maintenance_with_scope(
            root,
            journal,
            operation_id,
            kind,
            FixScope::MarkedBlocks,
            acknowledged_fault,
            worker,
            held_array_lock,
        )
    }

    /// A SnapRAID run record that never started: the gate or a precondition
    /// refused it, and `detail` is the closed-vocabulary reason. It is
    /// returned, never saved - the journal stays exactly as it was (I5).
    fn refused_run(operation_id: &str, kind: &ElasticSnapraidKind, detail: &str) -> Result<ElasticSnapraidRun, String> {
        let now = timestamp()?;
        Ok(ElasticSnapraidRun {
            operation_id: operation_id.into(),
            kind: kind.clone(),
            started_at: now.clone(),
            finished_at: Some(now),
            outcome: ElasticSnapraidOutcome::Refused,
            exit_code: None,
            total_blocks: None,
            checked_blocks: None,
            accessed_mb: None,
            errors_file: None,
            errors_io: None,
            errors_data: None,
            detail: Some(detail.into()),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn maintenance_with_scope(
        root: &Root,
        mut journal: Journal,
        operation_id: &str,
        kind: ElasticSnapraidKind,
        scope: FixScope,
        acknowledged_fault: Option<&str>,
        worker: Option<&Worker>,
        held_array_lock: Option<&File>,
    ) -> Result<ElasticSnapraidResult, String> {
        let owned_array_lock;
        let array_lock = match held_array_lock {
            Some(lock) => lock,
            None => {
                owned_array_lock = root.array_lock(&journal.spec.array_id)?;
                &owned_array_lock
            }
        };
        if journal.private.is_some() && !worker.is_some_and(|worker| worker.public_mount().is_some()) {
            return Err("no confirmed publication of the private array".into());
        }
        // H6: a failed run an older helper left pinned is settled into its
        // cause first, under the lock this process now holds, so the gate
        // below judges the array by what happened rather than refusing it
        // for an intent nothing will ever clear.
        let mut stored = journal.clone();
        if normalise_pinned_parity_run(&mut stored) {
            root.save(&stored)?;
            journal = stored;
        }
        // H3 + H5: the gate is a pure function over the journal, and its
        // refusal is an ANSWER, not an error: the core closes it as a run
        // that did not start, with nothing about the array touched.
        if let Err(refusal) = maintenance_admission(&journal_admission(&journal), &kind, acknowledged_fault) {
            return Ok(ElasticSnapraidResult {
                state: observe(&journal, worker),
                run: refused_run(operation_id, &kind, refusal.as_str())?,
            });
        }
        if operation_id == journal.spec.operation_id
            || journal
                .last_run
                .as_ref()
                .is_some_and(|run| run.operation_id == operation_id)
        {
            return Err("reuse of the Create id".into());
        }
        let mut run = ElasticSnapraidRun {
            operation_id: operation_id.into(),
            kind: kind.clone(),
            started_at: timestamp()?,
            finished_at: None,
            outcome: ElasticSnapraidOutcome::Running,
            exit_code: None,
            total_blocks: None,
            checked_blocks: None,
            accessed_mb: None,
            errors_file: None,
            errors_io: None,
            errors_data: None,
            detail: None,
        };
        let (spec, empty) = match maintenance_guard(root, &journal) {
            Ok(value) => value,
            Err(error) => {
                run.outcome = ElasticSnapraidOutcome::Refused;
                run.finished_at = Some(timestamp()?);
                run.detail = Some(
                    if error == "no_parity" {
                        "no_parity"
                    } else {
                        "precondition_failed"
                    }
                    .into(),
                );
                return Ok(ElasticSnapraidResult {
                    state: observe(&journal, worker),
                    run,
                });
            }
        };
        let path = root.path.join(format!("{}.runs", journal.spec.array_id));
        directory(&path, true, root.uid)?;
        let path = path.join(operation_id);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| format!("operation already used or directory unavailable: {e}"))?;
        File::open(path.parent().ok_or("no operation directory")?)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        let tools = Tools::resolve(&spec).map_err(|e| e.to_string())?;
        if kind == ElasticSnapraidKind::Scrub {
            let (code, diff) = capture_snapraid(
                root,
                &array_lock,
                &path,
                "diff",
                &tools.snapraid,
                &snapraid_args(&spec, &SnapraidAction::Diff).map_err(|e| e.to_string())?,
            )?;
            let diff = diff?;
            diff.identity(&spec, "diff")?;
            // A verdict marker only: neither stderr nor a `msg:fatal:`
            // advisory blocks the pre-diff, which is judged by its exit code
            // and its `summary:exit` below. Both appear on every invocation on
            // an array like rig11's, and they would otherwise block every
            // scrub. The diff's own notes are not carried into the run: a
            // refusal's detail is a closed vocabulary the core validates, and
            // the scrub that follows prints the same advisory itself, where
            // the run does record it.
            if diff.fault.is_some() {
                return Err("read-only pre-diff failed".into());
            }
            let changed = diff.scan()?;
            if code != Some(if changed { 2 } else { 0 })
                || diff.field("summary:exit") != [if changed { "diff" } else { "equal" }]
            {
                return Err("incomplete pre-diff result".into());
            }
            if changed || empty {
                run.outcome = ElasticSnapraidOutcome::Refused;
                run.finished_at = Some(timestamp()?);
                run.detail = Some(
                    if changed {
                        "unsynced_changes"
                    } else {
                        "empty_parity"
                    }
                    .into(),
                );
                return Ok(ElasticSnapraidResult {
                    state: observe(&journal, worker),
                    run,
                });
            }
        }
        if maintenance_guard(root, &journal).is_err() {
            run.outcome = ElasticSnapraidOutcome::Refused;
            run.finished_at = Some(timestamp()?);
            run.detail = Some("precondition_failed".into());
            return Ok(ElasticSnapraidResult {
                state: observe(&journal, worker),
                run,
            });
        }
        let action = match &kind {
            ElasticSnapraidKind::Sync => SnapraidAction::Sync,
            ElasticSnapraidKind::Scrub => SnapraidAction::Scrub,
            ElasticSnapraidKind::Fix { disk } => SnapraidAction::Fix { disk: disk.clone(), scope },
        };
        // `snapraid_args` refuses a disk this array does not carry, and that
        // refusal is a hard error rather than a recorded refusal on purpose:
        // the core validated the disk name against the array before spawning,
        // so reaching here with a foreign one means something bypassed it.
        let steps = plan_snapraid(&spec, &action, &tools).map_err(|e| e.to_string())?;
        let [ElasticStep::Run { program, args }] = steps.as_slice() else {
            return Err("invalid manual operation plan".into());
        };
        let guard_journal = journal.clone();
        let run = perform_maintenance(
            root,
            &mut journal,
            run,
            &spec,
            || capture_snapraid(root, &array_lock, &path, "run", program, args),
            || maintenance_guard(root, &guard_journal).map(|(_, empty)| empty),
            false,
        )?;
        Ok(ElasticSnapraidResult {
            state: observe(&journal, worker),
            run,
        })
    }

    fn perform_maintenance(
        root: &Root,
        journal: &mut Journal,
        mut run: ElasticSnapraidRun,
        spec: &ElasticSpec,
        operation: impl FnOnce() -> Result<(Option<i32>, Result<SnapraidLog, String>), String>,
        post_guard: impl FnOnce() -> Result<bool, String>,
        coupled: bool,
    ) -> Result<ElasticSnapraidRun, String> {
        let kind = run.kind.clone();
        // What the array looked like before this run: a repair that wrote
        // nothing puts it back exactly, because nothing about the array
        // changed and the fault it was started for is still there.
        let stage_before = journal.stage;
        let detail_before = journal.detail.clone();
        if coupled {
            let transfer = journal.transfer.as_ref().ok_or("a mover Sync needs a durable transfer")?;
            let owned = Pending::Maintenance {
                operation_id: run.operation_id.clone(),
                kind: ElasticSnapraidKind::Sync,
            };
            if transfer.operation_id != run.operation_id
                || run.kind != ElasticSnapraidKind::Sync
                || run.outcome != ElasticSnapraidOutcome::Running
                || journal.pending.as_ref().is_some_and(|pending| *pending != owned)
                || transfer.current.is_some()
            {
                return Err("a mover Sync needs a matching transfer".into());
            }
        }
        journal.last_run = Some(run.clone());
        let mut captured = None;
        let outcome = pending_operation(
            journal,
            Pending::Maintenance {
                operation_id: run.operation_id.clone(),
                kind: kind.clone(),
            },
            ElasticStage::SyncPending,
            |journal| root.save(journal),
            || {
                captured = Some(operation()?);
                Ok(())
            },
        );
        let outcome = outcome.and_then(|()| {
            let (code, parsed) = captured.as_ref().ok_or("no process result")?;
            run.exit_code = *code;
            let log = parsed.as_ref().map_err(Clone::clone)?;
            let checked = post_guard();
            let verdict = log.apply(&mut run, spec, checked.as_ref().copied().unwrap_or(false));
            checked?;
            // The exit code is read together with the log: snapraid exits 1
            // for a Sync that skipped files changing under it, and only the
            // log says that this is all it did.
            match (verdict, *code) {
                (Ok(SnapraidVerdict::FilesChanged), Some(1)) => Ok(SnapraidVerdict::FilesChanged),
                (Ok(SnapraidVerdict::Complete), Some(0)) => Ok(SnapraidVerdict::Complete),
                (Ok(SnapraidVerdict::NothingWritten), Some(0)) => Ok(SnapraidVerdict::NothingWritten),
                (Err(error), Some(0)) => Err(error),
                _ => Err("the SnapRAID process did not succeed".to_string()),
            }
        });
        // What the tool said on stderr or under `msg:fatal:`, whatever the
        // verdict was. It rides in the RUN's detail, where an operator reads
        // the run; the ARRAY's detail stays clean on success, because advice
        // is not a reason to hold an array whose parity is complete.
        let warning = captured
            .as_ref()
            .and_then(|(_, parsed)| parsed.as_ref().ok())
            .and_then(|log| log.notes());
        run.finished_at = Some(timestamp()?);
        let outcome = match (outcome, &warning) {
            // A failure keeps its own reason first: the stderr text explains
            // it, it does not replace it.
            (Err(error), Some(warning)) => Err(format!("{error}; {SNAPRAID_WARNING_PREFIX}{warning}")),
            (outcome, _) => outcome,
        };
        let with_warning = |text: Option<String>| {
            let text = match (text, &warning) {
                (Some(text), Some(warning)) => Some(format!("{text}; {SNAPRAID_WARNING_PREFIX}{warning}")),
                (None, Some(warning)) => Some(format!("{SNAPRAID_WARNING_PREFIX}{warning}")),
                (text, None) => text,
            };
            text.map(|text| bounded_text(&text, TRANSFER_DETAIL_LIMIT))
        };
        match outcome {
            Ok(SnapraidVerdict::Complete) => {
                run.outcome = ElasticSnapraidOutcome::Succeeded;
                // Only a repair says what it did here (`SnapraidLog::repair`).
                run.detail = with_warning(run.detail.take());
                if kind == ElasticSnapraidKind::Sync {
                    journal.sync_completed_at = run.finished_at.clone();
                    journal.stale_parity_bytes = None;
                    journal.stale_sync_operation = None;
                }
                journal.pending = None;
                // The success that resolves a recorded parity fault clears
                // it; the admission gate let this run start only because it
                // is such a success.
                journal.attention = None;
                journal.stage = ElasticStage::Ready;
                journal.detail = None;
            }
            // The union was serving throughout, so files may change under a
            // Sync; snapraid then skips exactly their blocks. Parity is not
            // current, which the stale marker says, and the checkpoint stays
            // where the last complete Sync put it. Nothing needs an admin.
            Ok(SnapraidVerdict::FilesChanged) => {
                run.outcome = ElasticSnapraidOutcome::Partial;
                run.detail = with_warning(Some(partial_sync_note()));
                journal.stale_parity_bytes.get_or_insert(0);
                journal.stale_sync_operation = Some(run.operation_id.clone());
                journal.pending = None;
                journal.attention = None;
                journal.stage = ElasticStage::Ready;
                journal.detail = None;
            }
            // A REPAIR THAT WROTE NOTHING. The run says what it could not do
            // and the array is left exactly as it was: the scrub row that
            // reported the fault still holds it, so the product keeps offering
            // the way forward instead of declaring the array healthy.
            Ok(SnapraidVerdict::NothingWritten) => {
                run.outcome = ElasticSnapraidOutcome::NothingRepaired;
                run.detail = with_warning(run.detail.take());
                journal.pending = None;
                journal.stage = stage_before;
                journal.detail = detail_before.clone();
            }
            Err(error) => {
                run.outcome = if run.exit_code.is_some_and(|code| code != 0) {
                    ElasticSnapraidOutcome::Failed
                } else {
                    ElasticSnapraidOutcome::NeedsAttention
                };
                run.detail = Some(bounded_text(&error, TRANSFER_DETAIL_LIMIT));
                // A manual run that failed is the array's to resolve. A mover's
                // coupled Sync that failed is its run's: parity is marked stale
                // below and the next run owes the Sync again.
                if coupled {
                    journal.stage = settled_stage(journal);
                    journal.detail = None;
                } else {
                    // H2: FAILED AND RECORDED, not failed and pinned. The run
                    // finished and its verdict is known, so no intent remains
                    // (I1); the verdict becomes the array's cause, which
                    // admits exactly the runs that resolve it (I2). A Sync
                    // that failed may have rewritten part of parity, which the
                    // stale marker says, exactly as for a mover's failed Sync.
                    journal.pending = None;
                    if kind == ElasticSnapraidKind::Sync {
                        mark_failed_sync(journal, &run.operation_id);
                    }
                    enter_attention(
                        journal,
                        ElasticAttention::ParityRun { operation_id: run.operation_id.clone(), kind: kind.clone() },
                        &error,
                    );
                }
            }
        }
        journal.last_run = Some(run.clone());
        if coupled {
            if let Some(transfer) = journal.transfer.as_mut() {
                transfer.coupled_sync_result = Some(run.clone());
                if !matches!(run.outcome, ElasticSnapraidOutcome::Succeeded | ElasticSnapraidOutcome::Partial) {
                    transfer.phase = ElasticMoverPhase::NeedsAttention;
                    transfer.detail = run
                        .detail
                        .as_deref()
                        .map(|detail| bounded_text(detail, TRANSFER_DETAIL_LIMIT));
                }
            }
            // A mover's failed Sync does not pin a pending: the array records
            // parity as out of date, so the next run can owe and retry it.
            if run.outcome != ElasticSnapraidOutcome::Succeeded {
                journal.pending = None;
                journal.stale_parity_bytes.get_or_insert(0);
                journal.stale_sync_operation = Some(run.operation_id.clone());
            }
        }
        root.save(journal)?;
        Ok(run)
    }

    fn create(root: &Root, spec: &ElasticCreateSpec, mut worker: Option<&mut Worker>) -> Result<ElasticResult, String> {
        if worker.is_none() {
            return Err("a new Create needs the private executor".into());
        }
        let array_lock = root.array_lock(&spec.array_id)?;
        let devices = inventory()?;
        let layout = layout(spec, &devices)?;
        let tools = Tools::resolve(&layout).map_err(|e| e.to_string())?;
        let steps = plan_create(&layout, &tools).map_err(|e| e.to_string())?;
        let mut journal = root.reserve(spec, boot_id()?, || {
            vacant_namespace(spec, worker.as_deref())?;
            for disk in spec.data.iter().chain(spec.cache.iter()).chain(&spec.parity) {
                clean_device(resolve(disk, &devices)?)?;
            }
            directory(Path::new(CONFIG_DIR.trim_end_matches('/')), false, root.uid)?;
            directory(
                Path::new(BRANCH_ROOT.trim_end_matches('/')),
                false,
                root.uid,
            )?;
            Ok(())
        })?;
        let outcome = execute_steps(root, &array_lock, &mut journal, &layout, steps, StepMode::Create, &mut LiveSteps { worker: worker.as_deref_mut() });
        finish(root, &mut journal, outcome, worker.as_deref())
    }

    fn restore_checkpoint_guard(journal: &Journal) -> Result<(), String> {
        // A Hold an older helper's mover left is released by this Restore
        // (`legacy_mover_hold`); any other Hold is its own operation's.
        if journal.private.as_ref().and_then(|private| private.service.as_ref())
            .is_some_and(|service| service.mode == ElasticServiceMode::Hold)
            && legacy_mover_hold(journal).is_none()
        {
            return Err("Restore does not consume a durable service Hold".into());
        }
        // An unfinished mover run does not keep the union down: Restore settles
        // the record it left in flight on the mounted branches before it
        // publishes the union (`settle_before_serving`), and never publishes
        // over one it could not settle (`serving_guard`).
        // A Sync, a Scrub or a Fix left Running is closed as interrupted under
        // the array lock (`settle_interrupted_sync`); the first Sync of a
        // Create still stops it.
        let interrupted_maintenance = matches!(&journal.pending, Some(Pending::Maintenance { .. }));
        // The final Sync of an unfinished add is the add's own intent: the
        // array lock proves no snapraid runs, Restore settles it with parity
        // marked stale, and the add's resume runs the Sync again.
        let add_sync = journal.pending == Some(Pending::Sync) && unfinished_add(journal).is_some();
        if (matches!(journal.pending, Some(Pending::Sync | Pending::Maintenance { .. }))
            && !interrupted_maintenance
            && !add_sync)
            || (!journal.spec.parity.is_empty() && journal.sync_completed_at.is_none())
        {
            return Err("sync unconfirmed; Restore does not run a sync".into());
        }
        Ok(())
    }

    /// Closes a Sync, a Scrub or a Fix a reboot or a killed helper left
    /// Running, before Restore brings the array back. None can still run:
    /// every one holds the array lock - its snapraid child inherits it - and
    /// the caller holds it now. The attempt stays in the history as
    /// interrupted and the intent is cleared.
    ///
    /// * A Sync marks parity out of date; snapraid picks the Sync up again on
    ///   its next run.
    /// * A Scrub changed nothing on the disks: only its verdict is missing, and
    ///   the next Scrub gives one.
    /// * A Fix may have rewritten part of what it was repairing. It closes
    ///   the same way, and the repair can be asked again: the core keeps an
    ///   interrupted repair as the unresolved operation it is.
    fn settle_interrupted_sync(root: &Root, journal: &mut Journal, _array_lock: &File) -> Result<(), String> {
        let Some(Pending::Maintenance { operation_id, kind }) = journal.pending.clone() else {
            return Ok(());
        };
        let mut settled = journal.clone();
        let closed = match kind {
            ElasticSnapraidKind::Sync => close_interrupted_sync(&mut settled, &operation_id, &interrupted_sync_note("the Restore"))?,
            ElasticSnapraidKind::Scrub | ElasticSnapraidKind::Fix { .. } => {
                close_interrupted_maintenance(&mut settled, &operation_id, &kind)?
            }
        };
        if !closed {
            return Err("SnapRAID intent without a recorded attempt".into());
        }
        root.save(&settled)?;
        *journal = settled;
        Ok(())
    }

    /// Closes a Scrub or a Fix a gone process left Running. Returns whether
    /// there was one.
    fn close_interrupted_maintenance(journal: &mut Journal, operation_id: &str, kind: &ElasticSnapraidKind) -> Result<bool, String> {
        let Some(run) = journal.last_run.as_mut().filter(|run| {
            run.operation_id == operation_id && &run.kind == kind && run.outcome == ElasticSnapraidOutcome::Running
        }) else {
            return Ok(false);
        };
        run.outcome = ElasticSnapraidOutcome::NeedsAttention;
        run.finished_at = Some(timestamp()?);
        run.detail = Some(match kind {
            ElasticSnapraidKind::Fix { .. } => crate::refusal::wire(
                "elastic_fix_interrupted",
                &[],
                "the repair was interrupted and closed by the Restore; it can be started again",
            ),
            _ => crate::refusal::wire(
                "elastic_scrub_interrupted",
                &[],
                "the scrub was interrupted and closed by the Restore",
            ),
        });
        journal.pending = None;
        journal.interrupted_operation = Some(operation_id.to_string());
        journal.stage = settled_stage(journal);
        Ok(true)
    }

    fn service_guard(journal: &Journal, operation_id: &str) -> Result<(), String> {
        let private = journal.private.as_ref().ok_or("service needs a private topology")?;
        validate_elastic_uuid(operation_id).map_err(|e| e.to_string())?;
        if operation_id == journal.spec.operation_id {
            return Err("a service operation cannot replace Create".into());
        }
        // An unfinished mover run blocks a service operation until the next run
        // closes it, and a Hold an older helper's run left belongs to that run
        // until its declared Resume, finished or not.
        let hold_owner = journal
            .private
            .as_ref()
            .and_then(|private| private.service.as_ref())
            .filter(|service| service.mode == ElasticServiceMode::Hold)
            .map(|service| service.operation_id.as_str());
        if journal.transfer.as_ref().is_some_and(|transfer| {
            transfer.operation_id != operation_id
                && (transfer.finished_at.is_none() || hold_owner == Some(transfer.operation_id.as_str()))
        }) {
            return Err("a mover transfer holds the service Hold".into());
        }
        if journal.private.as_ref().and_then(|private| private.service.as_ref())
            .is_some_and(|service| service.operation_id == operation_id)
        {
            return Err("the service operation was already used".into());
        }
        if journal.pending.is_some()
            || journal.formatted.len() != roles(&journal.spec).len()
            || (!journal.spec.parity.is_empty() && journal.sync_completed_at.is_none())
        {
            return Err("service needs a finished Create and a sync with nothing pending".into());
        }
        match private.service.as_ref() {
            None if journal.stage == ElasticStage::Ready => Ok(()),
            Some(service) if service.mode == ElasticServiceMode::Hold
                && matches!(journal.stage, ElasticStage::NeedsAttention | ElasticStage::Mounting) => Ok(()),
            Some(service) if service.mode == ElasticServiceMode::Online
                && !service.pending && journal.stage == ElasticStage::Ready => Ok(()),
            _ => Err("invalid durable service state".into()),
        }
    }

    fn enter_service_with(
        root: &Root,
        mut journal: Journal,
        operation_id: &str,
        _array_lock: &File,
        set_readonly: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        service_guard(&journal, operation_id)?;
        journal.private.as_mut().ok_or("no private topology")?.service = Some(ElasticServiceState {
            mode: ElasticServiceMode::Hold,
            operation_id: operation_id.to_string(),
            pending: true,
        });
        journal.stage = ElasticStage::Mounting;
        root.save(&journal)?;
        if let Err(error) = set_readonly() {
            enter_attention(
                &mut journal,
                ElasticAttention::Other,
                &crate::refusal::reword(&error, |error| format!("service: {error}")),
            );
            root.save(&journal)?;
            return Err(error);
        }
        let mut completed = journal;
        completed.pending = None;
        enter_attention(&mut completed, ElasticAttention::Other, "service Hold: union confirmed globally read-only");
        completed.private.as_mut().ok_or("no private topology")?.service.as_mut()
            .ok_or("no service state")?.pending = false;
        root.save(&completed)?;
        Ok(())
    }

    fn authorize_resume(
        root: &Root,
        journal: &mut Journal,
        operation_id: &str,
    ) -> Result<(), String> {
        validate_elastic_uuid(operation_id).map_err(|e| e.to_string())?;
        let mut online = journal.clone();
        // A Sync of this mover left Running cannot still run: its SnapRAID
        // process would hold the array lock this Resume holds. It closes as an
        // interrupted attempt and the array is released with parity stale.
        if let Some(transfer) = journal.transfer.as_ref().filter(|transfer| {
            transfer.finished_at.is_none() && transfer.resume_operation_id == operation_id
        }) {
            close_interrupted_sync(&mut online, &transfer.operation_id, &interrupted_sync_note("the Resume"))?;
        }
        let private = online.private.as_ref().ok_or("Resume needs a private topology")?;
        if operation_id == online.spec.operation_id
            || private.service.as_ref().is_some_and(|service| service.operation_id == operation_id)
            || online
                .transfer
                .as_ref()
                .is_some_and(|transfer| transfer_blocks_resume(&online, transfer, operation_id))
            || online.pending.is_some()
            || online.formatted.len() != roles(&online.spec).len()
            || (!online.spec.parity.is_empty() && online.sync_completed_at.is_none())
            || !private.service.as_ref().is_some_and(|service| service.mode == ElasticServiceMode::Hold)
            || !matches!(online.stage, ElasticStage::NeedsAttention | ElasticStage::Mounting)
        {
            return Err("Resume needs a durable service Hold with no other pending intent".into());
        }
        online.private.as_mut().ok_or("no private topology")?.service = Some(ElasticServiceState {
            mode: ElasticServiceMode::Online,
            operation_id: operation_id.to_string(),
            pending: true,
        });
        online.stage = ElasticStage::Mounting;
        root.save(&online)?;
        *journal = online;
        Ok(())
    }

    fn restore_mount_guard(
        journal: &Journal,
        current_boot: &str,
        union_mounted: impl FnOnce() -> Result<bool, String>,
    ) -> Result<(), String> {
        if matches!(journal.pending, Some(Pending::Union))
            && current_boot == journal.boot_id
            && !union_mounted()?
        {
            return Err(crate::refusal::wire(
                "elastic_restart_required",
                &[("array", &journal.spec.name)],
                "a mount of this boot has an unconfirmed end; the node has to restart",
            ));
        }
        let serving = serving_spec(journal);
        if !roles(&serving).iter().all(|role| journal.formatted.contains(role)) {
            return Err("unfinished formatting; Restore does not format".into());
        }
        Ok(())
    }

    /// The array a Restore brings up. It is the journal's spec, except while
    /// an add that never tried to join the union is unfinished: then it is
    /// the array as it was before that add, so a reboot neither puts a disk
    /// into the share behind the admin's back nor fails on a slot that may
    /// not even carry a filesystem yet. The add's resume or its undo decides
    /// the slot afterwards.
    fn serving_spec(journal: &Journal) -> ElasticCreateSpec {
        let mut spec = journal.spec.clone();
        if matches!(unfinished_add(journal), Some((_, false))) {
            spec.data.pop();
        }
        spec
    }

    /// Whether `pending` is an intent the add of data slot `slot` itself
    /// writes: the format and the mount of its own slot, the config rewrite
    /// and the final Sync.
    fn add_owned_pending(pending: &Pending, slot: usize) -> bool {
        let own = u16::try_from(slot).ok().map(ElasticRole::Data);
        match pending {
            Pending::Format(role) | Pending::Mount(role) => Some(*role) == own,
            Pending::Config | Pending::Sync => true,
            Pending::Union | Pending::Maintenance { .. } => false,
        }
    }

    /// H10: settles the intent an unfinished add left, before anything
    /// plans. Each of its steps is idempotent against a durable fact - the
    /// `formatted` list gates mkfs, the mount table gates the mount, the live
    /// union gates the join, the config write is atomic - and the array lock
    /// held here proves no snapraid of it still runs, so its intent is only
    /// "this step may have happened", which the next step's own check
    /// answers. A Sync that may have run part-way leaves parity stale. An
    /// intent any other operation wrote is refused: it is not this add's to
    /// settle. Returns whether the journal changed.
    fn settle_add_pending(journal: &mut Journal) -> Result<bool, String> {
        let Some(pending) = journal.pending.clone() else {
            return Ok(false);
        };
        if unfinished_add(journal).is_none() || !add_owned_pending(&pending, journal.spec.data.len()) {
            return Err("an intent of an operation other than the unfinished disk addition".into());
        }
        if pending == Pending::Sync {
            journal.stale_parity_bytes.get_or_insert(0);
        }
        journal.pending = None;
        Ok(true)
    }

    fn restore(root: &Root, mut journal: Journal, mut worker: Option<&mut Worker>, held_array_lock: Option<&File>) -> Result<ElasticResult, String> {
        let owned_array_lock;
        let array_lock = match held_array_lock {
            Some(lock) => lock,
            None => {
                owned_array_lock = root.array_lock(&journal.spec.array_id)?;
                &owned_array_lock
            }
        };
        let outcome = (|| -> Result<(), String> {
            let current_boot = boot_id()?;
            // H6 and H10 first, each saved under the array lock: a parity run
            // an older helper left pinned becomes its recorded cause, and the
            // intent an unfinished add left is settled - neither is a
            // reason for a Restore to refuse, and neither is laundered by it.
            let mut settled = journal.clone();
            let normalised = normalise_pinned_parity_run(&mut settled);
            let add_settled = if unfinished_add(&settled).is_some() {
                settle_add_pending(&mut settled)?
            } else {
                false
            };
            if normalised || add_settled {
                root.save(&settled)?;
                journal = settled;
            }
            settle_interrupted_sync(root, &mut journal, array_lock)?;
            restore_checkpoint_guard(&journal)?;
            let devices = inventory()?;
            let serving = serving_spec(&journal);
            let spec = layout(&serving, &devices)?;
            for role in roles(&serving) {
                filesystem_matches(
                    &serving,
                    role,
                    resolve(role_disk(&serving, role)?, &devices)?,
                )?;
            }
            restore_mount_guard(&journal, &current_boot, || union_mounted(&spec))?;
            let mut observed = Observed::default();
            observed.known = true;
            for role in roles(&serving) {
                if branch_mounted(
                    &journal.spec,
                    role,
                    resolve(role_disk(&journal.spec, role)?, &devices)?,
                )? {
                    observed
                        .mounted
                        .insert(mount_path(&journal.spec, role), true);
                }
            }
            if union_mounted(&spec)? {
                observed.mounted.insert(spec.union_path(), true);
            }
            if spec.has_parity() {
                let mut content = String::new();
                private_file(Path::new(&spec.config_path()), root.uid)?
                    .read_to_string(&mut content)
                    .map_err(|e| e.to_string())?;
                // An add that may have joined rewrites the config as its own
                // later step, so either the config of the array before it or
                // the one after it is this array's.
                let before_add = matches!(unfinished_add(&journal), Some((_, true))).then(|| {
                    let mut before = spec.clone();
                    before.data.pop();
                    before
                });
                let expected = std::iter::once(&spec)
                    .chain(before_add.as_ref())
                    .map(|spec| snapraid_config(spec).map_err(|e| e.to_string()))
                    .collect::<Result<Vec<_>, _>>()?;
                if !expected.contains(&content) {
                    return Err("configuration does not match the journal".into());
                }
            }
            if journal.boot_id != current_boot {
                if let Some(private) = journal.private.as_mut() {
                    private.anchor = None;
                    private.published = false;
                    journal.stage = ElasticStage::Mounting;
                }
            }
            journal.boot_id = current_boot;
            journal.pending = None;
            root.save(&journal)?;
            let tools = Tools::resolve(&spec).map_err(|e| e.to_string())?;
            let plan = plan_mount(&spec, &observed, &tools).map_err(|e| e.to_string())?;
            let settling = spec.clone();
            mount_then_settle(
                root,
                &array_lock,
                &mut journal,
                &spec,
                plan,
                &mut LiveSteps { worker: worker.as_deref_mut() },
                &mut |journal, system| {
                    // The branches are mounted and nothing has published the
                    // union yet: the record a run left in flight is settled
                    // here, before any client can reach its files.
                    if !unsettled_record(journal) {
                        return Ok(());
                    }
                    let Some(host) = system.settle_host() else {
                        return Ok(());
                    };
                    let (cache, data) = record_branches(&settling, journal)?;
                    host.verify_branches(journal)?;
                    settle_before_serving(root, journal, &cache, &data, array_lock, host)
                },
            )?;
            if let Some(worker) = worker.as_deref_mut() {
                let private = journal.private.as_ref().ok_or("worker without a private journal")?;
                if !private.published || worker.public_mount().is_none() {
                    publish_private(root, &mut journal, |anchor| worker.publish(anchor).map(|_| ()))?;
                }
            }
            if journal.private.as_ref().and_then(|private| private.service.as_ref())
                .is_some_and(|service| service.mode == ElasticServiceMode::Online)
            {
                let worker = worker.as_deref_mut().ok_or("Resume needs a worker")?;
                if worker.public_mount().is_none() {
                    return Err("Resume did not confirm the RW publication".into());
                }
                serving_guard(&journal)?;
                worker.set_union_readonly(false)?;
                if worker.union_readonly()? {
                    return Err("Resume did not confirm the RW publication".into());
                }
            }
            Ok(())
        })();
        finish(root, &mut journal, outcome, worker.as_deref())
    }

    /// One more data disk on a LIVE array - §5.3's headline operation.
    ///
    /// The journal gains the slot BEFORE anything is formatted, and that order
    /// is the whole recovery story: the journal is the only durable record of
    /// which slot a half-finished add belongs to and of the filesystem UUID
    /// the mkfs was given. A node that loses power between the format and the
    /// sync therefore comes back able to finish the add - a repeat of this
    /// very command - instead of holding a disk nothing can account for.
    /// Every step is idempotent against that record: `formatted` gates the
    /// mkfs, the mount table gates the mount, and the live union is read
    /// before the branch is appended to it.
    ///
    /// The union is never taken down. `union_mounted` is checked against BOTH
    /// shapes the array may legitimately be in - N branches before the xattr
    /// write, N+1 after it - because a retry arrives with the branch already
    /// there.
    fn add_data_disk(
        root: &Root,
        journal: Journal,
        disk: &ElasticDiskSpec,
        mut worker: Option<&mut Worker>,
        held_array_lock: Option<&File>,
    ) -> Result<ElasticResult, String> {
        let owned_array_lock;
        let array_lock = match held_array_lock {
            Some(lock) => lock,
            None => {
                owned_array_lock = root.array_lock(&journal.spec.array_id)?;
                &owned_array_lock
            }
        };
        let verdict = if journal.private.is_some()
            && !worker.as_deref().is_some_and(|worker| worker.public_mount().is_some())
        {
            AddVerdict::Refused(
                journal,
                ElasticRefusal::PreconditionFailed,
                "no confirmed publication of the private array".into(),
            )
        } else {
            add_disk_steps(
                root,
                array_lock,
                journal,
                disk,
                &mut LiveSteps { worker: worker.as_deref_mut() },
                |journal| {
                    let spec_after = layout(&journal.spec, &inventory()?)?;
                    Tools::resolve(&spec_after).map_err(|e| e.to_string())
                },
            )?
        };
        match verdict {
            AddVerdict::Refused(journal, refusal, why) => {
                let mut state = observe(&journal, worker.as_deref());
                state.refused = Some(refusal);
                state.detail = Some(bounded_text(&why, TRANSFER_DETAIL_LIMIT));
                Ok(state)
            }
            AddVerdict::Ran(mut journal, outcome) => finish(root, &mut journal, outcome, worker.as_deref()),
        }
    }

    /// What an add request came to.
    enum AddVerdict {
        /// H8: A REFUSAL IS NOT A FAULT. The journal is handed back exactly as
        /// it was read - not written, its stage not touched (I5) - with the
        /// rule that said no and why.
        Refused(Journal, ElasticRefusal, String),
        /// The add ran, from the growth of the spec (or the resume of it) on;
        /// its outcome goes through `finish`, which keeps the add's cause on a
        /// failure.
        Ran(Journal, Result<(), String>),
    }

    /// The admission of an add and everything after it, over the step
    /// system. `tools` is asked only once the add is admitted and the spec
    /// has grown.
    fn add_disk_steps(
        root: &Root,
        array_lock: &File,
        mut journal: Journal,
        disk: &ElasticDiskSpec,
        system: &mut dyn StepSystem,
        tools: impl FnOnce(&Journal) -> Result<Tools, String>,
    ) -> Result<AddVerdict, String> {
        let refuse = |journal: Journal, refusal: ElasticRefusal, why: &str| {
            Ok(AddVerdict::Refused(journal, refusal, why.to_string()))
        };
        let admission = match add_disk_admission(&journal_admission(&journal), journal.spec.data.last(), disk) {
            Ok(admission) => admission,
            Err(refusal) => {
                let why = match refusal {
                    ElasticRefusal::AttentionAddDisk => {
                        "the array has an unfinished addition of another disk; finish it or undo it"
                    }
                    ElasticRefusal::AttentionParityFault => {
                        "the array has an unresolved parity fault; repair, scrub or Sync first"
                    }
                    ElasticRefusal::AttentionOther => "the array needs attention; restore it first",
                    _ => "a disk addition needs a Ready array with no operation running",
                };
                return refuse(journal, refusal, why);
            }
        };
        match admission {
            ElasticAddAdmission::Resume => {
                // H10, saved before anything plans: the step this add
                // stopped in is answered by the next step's own check.
                let mut settled = journal.clone();
                match settle_add_pending(&mut settled) {
                    Ok(true) => {
                        root.save(&settled)?;
                        journal = settled;
                    }
                    Ok(false) => (),
                    Err(error) => return refuse(journal, ElasticRefusal::OperationPending, &error),
                }
            }
            ElasticAddAdmission::Fresh => {
                if journal.formatted.len() != roles(&journal.spec).len() {
                    return refuse(journal, ElasticRefusal::PreconditionFailed, "unfinished formatting of the array");
                }
                if !journal.spec.parity.is_empty() && journal.sync_completed_at.is_none() {
                    return refuse(journal, ElasticRefusal::PreconditionFailed, "unconfirmed first sync");
                }
                match journal.spec.data.iter().position(|old| old.disk_id == disk.disk_id) {
                    // A repeat of an add this node already finished and the
                    // core did not get to record (E9). The stored entry is
                    // what everything below goes on against, so it has to be
                    // the SAME disk down to the filesystem UUID the mkfs was
                    // given - a different UUID would mean formatting a member
                    // of the array a second time.
                    Some(index) => {
                        if journal.spec.data[index] != *disk || index + 1 != journal.spec.data.len() {
                            return refuse(
                                journal,
                                ElasticRefusal::DiskClaimed,
                                "the disk is already another member of this array",
                            );
                        }
                        // It has served the union already: forward only.
                        enter_attention(
                            &mut journal,
                            ElasticAttention::AddDisk { disk_id: disk.disk_id.clone(), joined: true },
                            "a data disk addition is in progress",
                        );
                        root.save(&journal)?;
                    }
                    None => {
                        if journal
                            .spec
                            .cache
                            .iter()
                            .chain(&journal.spec.parity)
                            .any(|old| old.disk_id == disk.disk_id)
                        {
                            return refuse(journal, ElasticRefusal::DiskClaimed, "the disk has another role in this array");
                        }
                        let others: Vec<Claim> = match root.claims().and_then(Claims::complete) {
                            Ok(claims) => claims
                                .into_iter()
                                .filter(|other| other.spec.array_id != journal.spec.array_id)
                                .collect(),
                            Err(error) => return refuse(journal, ElasticRefusal::PreconditionFailed, &error),
                        };
                        let mut candidate = journal.spec.clone();
                        candidate.data = vec![disk.clone()];
                        candidate.cache = None;
                        candidate.parity = Vec::new();
                        candidate.name = String::new();
                        // `claims_guard` is the node-wide reservation check the
                        // create path uses, and it is reused rather than copied
                        // so a disk cannot be admitted here under a rule create
                        // refuses. The name is blanked because THIS array's
                        // name is legitimately taken - by this array.
                        if let Err(error) = claims_guard(&others, &candidate) {
                            return refuse(journal, ElasticRefusal::DiskClaimed, &error);
                        }
                        // The ONE road a persisted spec may grow by, and the
                        // same write records the add as the array's cause. A
                        // failure writes nothing (the write is atomic and every
                        // invariant is checked first), so it is a refusal too:
                        // a parity smaller than the new disk, a 33rd device.
                        journal = match root.grow_data(&journal.spec.array_id, disk) {
                            Ok(grown) => grown,
                            Err(error) => return refuse(journal, ElasticRefusal::PreconditionFailed, &error),
                        };
                    }
                }
            }
        }
        let outcome = tools(&journal).and_then(|tools| continue_add(root, array_lock, &mut journal, &tools, system));
        // The add's own success is the one thing that resolves its cause.
        if outcome.is_ok() {
            journal.attention = None;
        }
        Ok(AddVerdict::Ran(journal, outcome))
    }

    /// Everything an admitted add does after the spec grew, over the step
    /// system - so every stop point and every resume of it is reachable with
    /// the fakes, and the executor arm is what the tests drive.
    ///
    /// The union is never taken down. It is checked against BOTH shapes the
    /// array may legitimately be in - N branches before the join, N+1 after -
    /// because a resume arrives with the branch already there.
    fn continue_add(
        root: &Root,
        array_lock: &File,
        journal: &mut Journal,
        tools: &Tools,
        system: &mut dyn StepSystem,
    ) -> Result<(), String> {
        let slot = journal.spec.data.len();
        let role = ElasticRole::Data(u16::try_from(slot).map_err(|_| "slot number")?);
        let spec_after = layout_with(&journal.spec, |disk| system.device(disk).map(|device| device.path))?;
        let mut spec_before = spec_after.clone();
        spec_before.data.pop();
        for other in roles(&journal.spec) {
            if other == role {
                continue;
            }
            let device = system.device(role_disk(&journal.spec, other)?)?;
            system.filesystem_matches(&journal.spec, other, &device)?;
            if !system.branch_mounted(&journal.spec, other, &device)? {
                return Err("unmounted array branch".into());
            }
        }
        // `union_mounted` is strict by design - any difference from the spec
        // is an error rather than a `false` - so the shape a resume leaves is
        // tried first and only the failure of the shape a FIRST attempt
        // expects is reported.
        let in_union = system.union_mounted(&spec_after).unwrap_or(false);
        if !in_union && !system.union_mounted(&spec_before)? {
            return Err("a disk addition needs a running array union".into());
        }
        let added = spec_after.data.last().ok_or("no added branch")?.clone();
        let device = system.device(role_disk(&journal.spec, role)?)?;
        let done = AddedDiskState {
            formatted: journal.formatted.contains(&role),
            mounted: system.branch_mounted(&journal.spec, role, &device)?,
            in_union,
        };
        execute_steps(
            root,
            array_lock,
            journal,
            &spec_after,
            plan_add_data_disk(&spec_after, &added, &done, tools).map_err(|e| e.to_string())?,
            StepMode::AddDisk,
            system,
        )?;
        // POSITIVE evidence that the array really grew: the live union must
        // now report exactly the branch list the journal describes, new disk
        // included.
        if !system.union_mounted(&spec_after)? {
            return Err("the union did not confirm the new branch".into());
        }
        Ok(())
    }

    /// Whether every signature on the disk is the filesystem this add's slot
    /// was given (I4): `Ok(false)` for a blank disk, `Ok(true)` when all of
    /// them are `filesystem` with `expected_uuid` and the undo may erase
    /// them, and a refusal naming the first signature that is not.
    fn own_signatures_only(
        signatures: &[WipedSignature],
        expected_uuid: &str,
        filesystem: &str,
    ) -> Result<bool, String> {
        if let Some(foreign) = signatures
            .iter()
            .find(|signature| signature.kind != filesystem || signature.uuid.as_deref() != Some(expected_uuid))
        {
            // The kind only: a filesystem UUID is an identifier, and this text
            // travels to the core as an answer's detail.
            return Err(format!(
                "the disk carries a {} signature this addition did not write; an undo does not clear foreign data",
                foreign.kind,
            ));
        }
        Ok(!signatures.is_empty())
    }

    /// Why an undo stopped: a refusal leaves the journal exactly as it was; a
    /// failure happened after the first effect.
    enum UndoStop {
        Refused(ElasticRefusal, String),
        Failed(String),
    }

    impl From<String> for UndoStop {
        fn from(error: String) -> Self {
            Self::Failed(error)
        }
    }

    /// H13: undoes an unfinished add whose disk provably never served a
    /// file. Every refusal comes before the first effect. The order of the
    /// effects is the order a repeat can resume from: the new branch is
    /// unmounted (only if it holds nothing but `lost+found`), the SnapRAID
    /// config is written back for the array without the disk, the disk loses
    /// the filesystem THIS add gave it and nothing else, and only then does
    /// the journal lose the slot. A crash anywhere leaves the add still
    /// recorded, and the next undo finds its effects already done.
    fn undo_add(
        root: &Root,
        journal: &mut Journal,
        disk: &ElasticDiskSpec,
        system: &mut dyn StepSystem,
    ) -> Result<(), UndoStop> {
        let joined = match unfinished_add(journal) {
            Some((last, joined)) if last == disk => joined,
            _ => {
                return Err(UndoStop::Refused(
                    ElasticRefusal::PreconditionFailed,
                    "the array has no unfinished addition of this disk".into(),
                ))
            }
        };
        if journal_admission(journal).transfer_open
            || journal
                .pending
                .as_ref()
                .is_some_and(|pending| !add_owned_pending(pending, journal.spec.data.len()))
        {
            return Err(UndoStop::Refused(
                ElasticRefusal::OperationPending,
                "another array operation is running".into(),
            ));
        }
        let slot = journal.spec.data.len();
        let role = ElasticRole::Data(u16::try_from(slot).map_err(|_| "slot number".to_string())?);
        let union = union_path(&journal.spec.name);
        let branch = mount_path(&journal.spec, role);
        let in_union = system.union_branches(&union).ok().map(|branches| {
            branches.is_some_and(|branches| {
                branches
                    .iter()
                    .any(|entry| entry.split_once('=').map(|(path, _)| path).unwrap_or(entry) == branch)
            })
        });
        if let Err(refusal) = add_undo_admission(joined, in_union) {
            return Err(UndoStop::Refused(
                refusal,
                "the disk may already have joined the share; the addition can only be finished".into(),
            ));
        }
        // Still before the first effect: a disk that is not here is a
        // refusal, not a failed undo.
        let device = system
            .device(disk)
            .map_err(|why| UndoStop::Refused(ElasticRefusal::DiskAbsent, why))?;
        let wipe = own_signatures_only(&system.signatures(&device)?, &disk.expected_uuid, journal.spec.filesystem.as_str())
            .map_err(|why| UndoStop::Refused(ElasticRefusal::DiskClaimed, why))?;
        let mounted = system.branch_mounted(&journal.spec, role, &device)?;
        if mounted
            && system
                .directory_entries(&branch)?
                .iter()
                .any(|entry| entry != "lost+found")
        {
            return Err(UndoStop::Refused(
                ElasticRefusal::AddJoined,
                "the new branch holds files; the addition can only be finished".into(),
            ));
        }
        // First effect.
        if mounted {
            system.unmount(&branch)?;
            if system.branch_mounted(&journal.spec, role, &device)? {
                return Err(UndoStop::Failed("the new branch is still mounted".into()));
            }
        }
        if !journal.spec.parity.is_empty() {
            let mut before = journal.spec.clone();
            before.data.pop();
            let spec_before = layout_with(&before, |member| system.device(member).map(|device| device.path))?;
            system.write_file(
                &spec_before.config_path(),
                &snapraid_config(&spec_before).map_err(|e| e.to_string())?,
                root.uid,
            )?;
        }
        if wipe {
            system.wipe(&device)?;
        }
        *journal = root.shrink_data(&journal.spec.array_id, disk)?;
        Ok(())
    }

    /// The undo command's answer: the array without the slot on success, the
    /// unchanged array with `refused` on a refusal, and the add still
    /// recorded with the failure as its detail otherwise.
    fn add_disk_abort(
        root: &Root,
        mut journal: Journal,
        disk: &ElasticDiskSpec,
        mut worker: Option<&mut Worker>,
        held_array_lock: Option<&File>,
    ) -> Result<ElasticResult, String> {
        let owned_array_lock;
        let _array_lock = match held_array_lock {
            Some(lock) => lock,
            None => {
                owned_array_lock = root.array_lock(&journal.spec.array_id)?;
                &owned_array_lock
            }
        };
        let outcome = undo_add(root, &mut journal, disk, &mut LiveSteps { worker: worker.as_deref_mut() });
        match outcome {
            Ok(()) => Ok(observe(&journal, worker.as_deref())),
            Err(UndoStop::Refused(refusal, why)) => {
                let mut state = observe(&journal, worker.as_deref());
                state.refused = Some(refusal);
                state.detail = Some(bounded_text(&why, TRANSFER_DETAIL_LIMIT));
                Ok(state)
            }
            Err(UndoStop::Failed(error)) => {
                let mut failed = root.load(&journal.spec.array_id)?;
                enter_attention(
                    &mut failed,
                    ElasticAttention::Other,
                    &crate::refusal::reword(&error, |error| format!("undoing the addition: {error}")),
                );
                root.save(&failed)?;
                Ok(observe(&failed, worker.as_deref()))
            }
        }
    }

    /// One typed disk-replacement request: the operation ids of the three
    /// recorded steps, the slot, the replacement and the admin's explicit
    /// acknowledgement of a rebuild from parity that is not current.
    struct ReplaceRequest<'a> {
        operation_id: &'a str,
        rebuild_operation_id: &'a str,
        sync_operation_id: &'a str,
        branch: &'a str,
        disk: &'a ElasticDiskSpec,
        accept_stale_parity: bool,
    }

    /// WITHDRAWN (round 4, the owner's decision): this code is DORMANT and no
    /// caller reaches it. The core refuses the request in
    /// `dispatch::tentanas::elastic_replace_disk` before it writes anything,
    /// `db::insert_job` refuses the intent so no `replace_disk` operation can
    /// be opened, and `actions::run` refuses the command. It is kept, rather
    /// than deleted, because the measurements it is built on (which snapraid
    /// invocation rebuilds a replaced disk, and what `-m fix` leaves behind)
    /// cost real runs, and because the shape of the journal-first swap is the
    /// part that was reviewed and found sound.
    ///
    /// WHAT THE NEXT TASK MUST SOLVE BEFORE IT IS OFFERED AGAIN (from the
    /// fourth review, so it is not rediscovered):
    /// * `private_operation`'s fresh-boot block resolves EVERY member, so the
    ///   dead disk fails it before this function runs; and `replaceable_slot`
    ///   refuses while `anchor.is_some()` although `private_operation` demands
    ///   an anchor whenever the boot is not fresh - two guards that cannot both
    ///   be satisfied, the second of which also ignores the anchor's boot id
    ///   (findings 5/W4).
    /// * The journal swap is durable while the core's row is rewritten only on
    ///   full success, so a failure in between desynchronises them and every
    ///   later Restore and Inspect of that array fails validation: the close
    ///   has to be recoverable from the journal alone (finding 4/W1).
    /// * A repeat hard-errors on the `Mkfs` step ("formatowanie już
    ///   rozpoczęte") instead of skipping it the way `plan_add_data_disk` does,
    ///   so an interrupted replacement cannot be finished (finding 7/W2).
    /// * `accept_stale_parity` admits a rebuild whose own verdict then rejects
    ///   the `error_unrecoverable > 0` result that rebuild produces - one of
    ///   the two has to give (finding 6/W3).
    /// * The union stays read-write across the multi-hour rebuild, so on a
    ///   cacheless array `mfs` can send new client files onto the very branch
    ///   snapraid is rebuilding (DL1).
    /// * A failed attempt must not cost the array everything else: the row has
    ///   to end `failed` when nothing ran, or be supersedable (W3b/W7).
    /// * The approval surface is incomplete: no entry in the UI's
    ///   `approvals.js` allowlist, no `jobs.kind_elastic_replace_disk` string
    ///   in the five locales, no `approvals::without_secret` arm, and the
    ///   parked record names the array but not the slot, the replacement or the
    ///   acknowledgement.
    ///
    /// REPLACING A DEAD DATA DISK, and rebuilding the array onto the new one.
    ///
    /// Until this existed a genuinely replaced disk could not be rebuilt at
    /// all: every command resolves a member by the filesystem UUID the journal
    /// recorded (`filesystem_matches`), and a new disk does not carry it. So
    /// the identity has to change in the journal first, and that is the whole
    /// risk of the operation - a swap that touched anything else would point
    /// the array at storage that is not its own. `Root::replace_data_disk`
    /// writes exactly five fields of exactly one data slot and re-runs every
    /// invariant.
    ///
    /// ORDER, and what a crash in each window leaves:
    /// 1. The guards below, which write nothing.
    /// 2. The journal swap, durable. A crash here leaves the new identity
    ///    recorded and its slot unformatted, which is where a repeat resumes.
    /// 3. `mkfs` on the replacement, gated by `formatted`. A crash leaves
    ///    either an unformatted disk (step 3 again) or a formatted one whose
    ///    role is recorded (step 4).
    /// 4. The Restore: every branch mounted, the union published, and the file
    ///    record a mover left in flight settled before anything serves.
    /// 5. The rebuild, `-d <branch> fix`, recorded as its own operation, and
    ///    only after `fresh_branch` proves the branch holds nothing but what
    ///    mkfs left. That check is what makes the invocation safe.
    /// 6. The Sync, recorded as its own operation: the rebuild restores files
    ///    parity knew, and the content file has to learn their new inodes.
    ///
    /// THE UNION IS NOT PUBLISHED IN THIS BOOT while this runs, and the guard
    /// insists on it. A filesystem mounted under a live mergerfs is not
    /// reliably seen by it - it resolved its branch paths when it started -
    /// so a rebuild under a serving union could write into a directory of the
    /// ROOT filesystem that the new mount now shadows. After a boot an array
    /// with a missing member cannot be restored anyway, so the natural order
    /// is: the disk dies, the node restarts, the disk is replaced.
    fn replace_data_disk(
        root: &Root,
        journal: Journal,
        request: &ReplaceRequest<'_>,
        worker: &mut Worker<'_>,
        array_lock: &File,
    ) -> Result<ElasticReplaceResult, String> {
        validate_elastic_uuid(request.operation_id).map_err(|e| e.to_string())?;
        validate_elastic_uuid(request.rebuild_operation_id).map_err(|e| e.to_string())?;
        validate_elastic_uuid(request.sync_operation_id).map_err(|e| e.to_string())?;
        validate_data_branch_name(request.branch).map_err(|e| e.to_string())?;
        let distinct = [request.operation_id, request.rebuild_operation_id, request.sync_operation_id];
        if distinct.iter().any(|id| *id == journal.spec.operation_id)
            || distinct[0] == distinct[1]
            || distinct[1] == distinct[2]
            || distinct[0] == distinct[2]
        {
            return Err("invalid disk replacement UUID".into());
        }
        let array_id = journal.spec.array_id.clone();
        let slot = replaceable_slot(&journal, request)?;
        let role = ElasticRole::Data(u16::try_from(slot + 1).map_err(|_| "slot number")?);
        if journal.spec.data[slot].disk_id != request.disk.disk_id
            && old_disk_is_healthy(&journal, slot, &inventory()?)
        {
            return Err(format!(
                "disk {} is present and still carries this array's filesystem; use a repair, not a replacement",
                request.branch
            ));
        }
        // 2. The journal first, and nothing else of the spec with it.
        let journal = root.replace_data_disk(&array_id, slot, request.disk)?;
        let devices = inventory()?;
        let spec = layout(&journal.spec, &devices)?;
        let replaced = spec.data.get(slot).ok_or("no branch of the replaced disk")?.clone();
        let tools = Tools::resolve(&spec).map_err(|e| e.to_string())?;
        // 3. The format, which `formatted` gates, so a repeat does not redo it.
        let mut formatting = journal.clone();
        execute_steps(
            root,
            array_lock,
            &mut formatting,
            &spec,
            plan_replace_data_disk(&spec, &replaced, &tools).map_err(|e| e.to_string())?,
            StepMode::Replace,
            &mut LiveSteps { worker: Some(worker) },
        )?;
        // 4. The Restore: mounts, union, publication, and the settle.
        let restored = restore(root, root.load(&array_id)?, Some(worker), Some(array_lock))?;
        if restored.stage != ElasticStage::Ready {
            return Err(restored
                .detail
                .unwrap_or_else(|| "disk replacement: the array did not return to Ready".into()));
        }
        // 5. The rebuild, on a branch proved empty first.
        let branch = mount_path(&journal.spec, role);
        if !fresh_branch(Path::new(&branch)).map_err(|error| format!("reading the new branch: {error}"))? {
            return Err("the new branch is not empty; a rebuild does not overwrite data".into());
        }
        let rebuild = maintenance_with_scope(
            root,
            root.load(&array_id)?,
            request.rebuild_operation_id,
            ElasticSnapraidKind::Fix { disk: replaced.disk.clone() },
            FixScope::ReplacedDisk,
            None,
            Some(worker),
            Some(array_lock),
        )?;
        if rebuild.run.outcome != ElasticSnapraidOutcome::Succeeded {
            return Err(rebuild
                .run
                .detail
                .unwrap_or_else(|| "the rebuild of the disk from parity did not succeed".into()));
        }
        // 6. The Sync: the restored files are the same bytes with new inodes,
        // and the content file has to say so.
        let synced = maintenance_with_scope(
            root,
            root.load(&array_id)?,
            request.sync_operation_id,
            ElasticSnapraidKind::Sync,
            FixScope::MarkedBlocks,
            None,
            Some(worker),
            Some(array_lock),
        )?;
        if !matches!(synced.run.outcome, ElasticSnapraidOutcome::Succeeded | ElasticSnapraidOutcome::Partial) {
            return Err(synced
                .run
                .detail
                .unwrap_or_else(|| "the sync after the rebuild did not succeed".into()));
        }
        Ok(ElasticReplaceResult {
            state: synced.state,
            branch: replaced.disk.clone(),
            disk: request.disk.clone(),
            rebuild: rebuild.run,
            sync: synced.run,
        })
    }

    /// Whether the disk a slot records is still there AND still carries this
    /// array's filesystem. Such a disk is not a replacement case: the repair
    /// is, and swapping the identity would abandon a working disk's data. It
    /// takes the inventory as an argument because the caller has already read
    /// it - and because the rest of the guard is a question about the journal
    /// alone.
    fn old_disk_is_healthy(journal: &Journal, slot: usize, devices: &[Device]) -> bool {
        let Some(old) = journal.spec.data.get(slot) else {
            return false;
        };
        let Ok(role) = u16::try_from(slot + 1).map(ElasticRole::Data) else {
            return false;
        };
        resolve(old, devices).is_ok_and(|device| filesystem_matches(&journal.spec, role, device).is_ok())
    }

    /// The slot a replacement may take, with every reason it may not - all of
    /// them answered from the journal and the request, so nothing here depends
    /// on what the node's inventory happens to say.
    fn replaceable_slot(journal: &Journal, request: &ReplaceRequest<'_>) -> Result<usize, String> {
        let private = journal.private.as_ref().ok_or("disk replacement needs a private topology")?;
        // The union must not be serving in this boot (see the note above).
        if private.anchor.is_some() {
            return Err("the array publishes its union in this boot; restart the node before replacing a disk".into());
        }
        if journal.spec.parity.is_empty() {
            return Err("an array without parity has nothing to rebuild a disk from".into());
        }
        if journal.sync_completed_at.is_none() {
            return Err("an array without a confirmed sync has nothing to rebuild a disk from".into());
        }
        if matches!(journal.pending, Some(Pending::Sync | Pending::Maintenance { .. })) {
            return Err("an interrupted SnapRAID operation; a disk replacement needs it closed".into());
        }
        // A rebuild writes the disk back to its state at the LAST SYNC. With
        // parity out of date the blocks changed elsewhere since cannot be
        // recovered: MEASURED (rig11, snapraid 13.0-1) an in-place rewrite on
        // another disk left 10 blocks unrecoverable and the files behind them
        // as `*.unrecoverable`. It is refused unless the admin says otherwise,
        // and it CAN only be an acknowledgement rather than a precondition,
        // because a Sync needs every disk and a dead disk is why we are here.
        if journal.stale_parity_bytes.is_some() && !request.accept_stale_parity {
            return Err(
                "parity is not current: a rebuild restores the disk to the state of the last Sync, and blocks \
                 changed on other disks since then cannot be recovered; this needs an explicit consent"
                    .into(),
            );
        }
        let slot = journal
            .spec
            .data
            .iter()
            .enumerate()
            .position(|(index, _)| data_branch_name(index + 1) == request.branch)
            .ok_or("the array has no such data disk")?;
        let old = &journal.spec.data[slot];
        if old.disk_id == request.disk.disk_id {
            // A repeat of this very replacement: the recorded identity must be
            // the SAME disk down to the filesystem UUID the mkfs was given.
            if old != request.disk {
                return Err("the slot already has another identity of this disk".into());
            }
            return Ok(slot);
        }
        if journal
            .spec
            .data
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != slot)
            .map(|(_, member)| member)
            .chain(journal.spec.cache.iter())
            .chain(&journal.spec.parity)
            .any(|member| member.disk_id == request.disk.disk_id)
        {
            return Err("the disk has another role in this array".into());
        }
        if request.disk.bytes < old.bytes {
            return Err(format!(
                "the new disk has {} bytes and the slot needs at least {}",
                request.disk.bytes, old.bytes
            ));
        }
        if let Some(parity) = journal.spec.parity.iter().map(|parity| parity.bytes).min() {
            if request.disk.bytes > parity {
                return Err("the new disk is larger than the array's parity; parity would not cover all of it".into());
            }
        }
        Ok(slot)
    }

    /// Taking the array apart without taking the data apart.
    ///
    /// The union goes down and the branches are released; NOTHING is
    /// formatted, the journal stays, and so do the snapraid config and the
    /// parity file. That is what makes this the one destructive array
    /// operation that is reversible: the array import finds the journal again
    /// and adopts the array back whole.
    ///
    /// A private array's branches are NOT unmounted one by one. They live in
    /// the mergerfs process's own mount namespace, which this process cannot
    /// reach and which the kernel destroys with its last member - so stopping
    /// that process IS the release, and `elastic_namespace::stop` is what
    /// proves the process it stopped was ours.
    ///
    /// The journal STAYS, and so do the disks' filesystem signatures. Both
    /// have a visible consequence a caller has to know about: `ElasticClaims`
    /// reads the journals, so the members and the NAME of a dissolved array go
    /// on reading as reserved on this node until the journal is adopted away
    /// by an import - and until a wipe primitive exists the disks read as
    /// `used` rather than `free`. That is the price of the operation being
    /// reversible, and it is what the dialog promises.
    ///
    /// The anchor is cleared, so an array taken back by the import in the SAME
    /// boot reports "wymagany restart" until the node restarts and the startup
    /// Restore stands a fresh namespace up. That is the module's existing rule
    /// for a private array with no anchor, not a new one: starting a second
    /// mergerfs beside one that might still be alive is the risk it exists to
    /// refuse.
    fn destroy(
        root: &Root,
        mut journal: Journal,
        operation_id: &str,
    ) -> Result<ElasticDissolveResult, String> {
        validate_elastic_uuid(operation_id).map_err(|e| e.to_string())?;
        if operation_id == journal.spec.operation_id {
            return Err("reuse of the Create id".into());
        }
        let _array_lock = root.array_lock(&journal.spec.array_id)?;
        if journal.pending.is_some()
            || journal
                .transfer
                .as_ref()
                .is_some_and(|transfer| transfer.finished_at.is_none())
        {
            return Err(crate::refusal::wire(
                "elastic_operation_pending",
                &[("array", &journal.spec.name)],
                "a dissolve needs every operation of the array closed",
            ));
        }
        let mut steps = plan_dissolve(&journal.spec).map_err(|e| e.to_string())?;
        let union = union_path(&journal.spec.name);
        let anchor = journal.private.as_ref().and_then(|private| private.anchor.clone());
        if anchor.is_some() {
            // The rendered plan has to say how the branch unmounts below it are
            // actually reached, or a job log would show this process unmounting
            // paths it cannot even see. They go with the namespace.
            steps.insert(
                1,
                ElasticStep::Note(format!(
                    "branch mounts live in the union process's own mount namespace \
                     (pid {}); stopping it releases every one of them",
                    anchor.as_ref().map(|a| a.pid).unwrap_or_default()
                )),
            );
        }
        let rendered = render(&steps);
        let mut released = Vec::new();
        for step in &steps {
            match step {
                ElasticStep::Note(_) => (),
                ElasticStep::Unmount { mountpoint } => {
                    if *mountpoint == union {
                        // The PUBLISHED union first and in this namespace: it
                        // is the only mount of a private array the host can
                        // see, and taking it down is what stops every SMB and
                        // NFS client. A busy union refuses HERE, before
                        // anything else has been touched.
                        unmount_path(Path::new(mountpoint))?;
                        released.push(mountpoint.clone());
                    } else if anchor.is_none() {
                        // A journal from before the private topology: its
                        // branches are mounted right here, so the plan runs as
                        // written.
                        unmount_path(Path::new(mountpoint))?;
                        released.push(mountpoint.clone());
                    }
                }
                _ => return Err("unexpected dissolve step".into()),
            }
        }
        if let Some(anchor) = &anchor {
            elastic_namespace::stop(anchor)?;
            released.extend(
                roles(&journal.spec)
                    .into_iter()
                    .map(|role| mount_path(&journal.spec, role)),
            );
            let private = journal.private.as_mut().ok_or("no private topology")?;
            private.anchor = None;
            private.published = false;
        }
        // The journal records that this node no longer serves the array, so a
        // startup Restore cannot put it back up behind the admin's back and
        // the import scan finds it in a state that explains itself.
        enter_attention(
            &mut journal,
            ElasticAttention::Other,
            "array dissolved: the disks kept their filesystems and data, \
             and an array import brings it back whole",
        );
        root.save(&journal)?;
        Ok(ElasticDissolveResult {
            array_id: journal.spec.array_id.clone(),
            operation_id: operation_id.to_string(),
            owner: journal.spec.owner.clone(),
            name: journal.spec.name.clone(),
            released,
            data_kept: true,
            steps: rendered,
        })
    }

    #[derive(Serialize, Deserialize)]
    enum PrivateResponse {
        State(Box<ElasticResult>),
        Maintenance(Box<ElasticSnapraidResult>),
        Mover(Box<ElasticMoverResult>),
        Replace(Box<ElasticReplaceResult>),
        CacheAge(ElasticCacheAge),
        FolderUsage(ElasticFolderUsage),
    }

    impl PrivateResponse {
        fn public_result(mut self, published: bool) -> Result<serde_json::Value, String> {
            let state = match &mut self {
                Self::State(state) => state.as_mut(),
                Self::Maintenance(result) => &mut result.state,
                Self::Mover(result) => &mut result.state,
                Self::Replace(result) => &mut result.state,
                // No array state travels with it, so there is no publication
                // to mask.
                Self::CacheAge(age) => return serde_json::to_value(*age).map_err(|e| e.to_string()),
                Self::FolderUsage(usage) => return serde_json::to_value(&*usage).map_err(|e| e.to_string()),
            };
            state.union_mounted = state.union_mounted.map(|mounted| mounted && published);
            match self {
                Self::State(state) => serde_json::to_value(state),
                Self::Maintenance(result) => serde_json::to_value(result),
                Self::Mover(result) => serde_json::to_value(result),
                Self::Replace(result) => serde_json::to_value(result),
                Self::CacheAge(age) => serde_json::to_value(age),
                Self::FolderUsage(usage) => serde_json::to_value(usage),
            }
            .map_err(|e| e.to_string())
        }
    }

    fn private_paths(spec: &ElasticCreateSpec) -> Paths {
        Paths {
            branch_root: PathBuf::from(BRANCH_ROOT.trim_end_matches('/')),
            union_path: PathBuf::from(union_path(&spec.name)),
        }
    }

    fn authorize_publication(
        root: &Root,
        spec: &ElasticCreateSpec,
        anchor: &Anchor,
    ) -> Result<(), String> {
        let stored = root.load(&spec.array_id)?;
        let private = stored
            .private
            .as_ref()
            .ok_or("public journal at a private publication")?;
        if private.service.as_ref().is_some_and(|service| service.mode == ElasticServiceMode::Hold) {
            return Err("publication blocked by a service Hold".into());
        }
        if stored.spec != *spec
            || stored.pending != Some(Pending::Union)
            || private.published
            || private.anchor.as_ref() != Some(anchor)
            || stored.boot_id != boot_id()?
        {
            return Err("no exact durable publication intent".into());
        }
        Ok(())
    }

    fn private_create(root: &Root, spec: &ElasticCreateSpec) -> Result<serde_json::Value, String> {
        let journals = root.claims()?.complete()?;
        if journals
            .iter()
            .any(|journal| journal.spec.array_id == spec.array_id)
        {
            return Err("the array already has a journal; Create is not repeated".into());
        }
        claims_guard(&journals, spec)?;
        vacant_namespace(spec, None)?;
        let devices = inventory()?;
        let layout = layout(spec, &devices)?;
        let tools = Tools::resolve(&layout).map_err(|e| e.to_string())?;
        let paths = private_paths(spec);
        directory(&paths.branch_root, true, root.uid)?;
        elastic_namespace::preflight(&paths, Path::new(&tools.mergerfs))?;
        let result = elastic_namespace::run(
            &paths,
            Entry::Fresh,
            &[root.node_lock.as_raw_fd()],
            |worker| {
                create(root, spec, Some(worker)).map(|state| PrivateResponse::State(Box::new(state)))
            },
            |anchor| authorize_publication(root, spec, anchor),
        )?;
        result.value.public_result(result.public_after.is_some())
    }

    fn private_operation(
        root: &Root,
        mut journal: Journal,
        command: &crate::HelperCommand,
    ) -> Result<serde_json::Value, String> {
        let spec = journal.spec.clone();
        let current_boot = boot_id()?;
        let fresh = current_boot != journal.boot_id;
        let restoring = matches!(command, crate::HelperCommand::ElasticRestore { .. });
        let add_disk_command = matches!(
            command,
            crate::HelperCommand::ElasticAddDisk { .. } | crate::HelperCommand::ElasticAddDiskAbort { .. }
        );
        let service_command = matches!(command,
            crate::HelperCommand::ElasticEnterService { .. } | crate::HelperCommand::ElasticResume { .. });
        if fresh && matches!(command, crate::HelperCommand::ElasticInspect { .. })
            && journal.private.as_ref().and_then(|private| private.service.as_ref())
                .is_some_and(|service| service.mode == ElasticServiceMode::Hold)
        {
            return PrivateResponse::State(Box::new(observe(&journal, None))).public_result(false);
        }
        if service_command && fresh && !matches!(command, crate::HelperCommand::ElasticResume { .. }) {
            return Err("service needs an existing anchor".into());
        }
        if matches!(
            command,
            crate::HelperCommand::ElasticSync { .. }
                | crate::HelperCommand::ElasticScrub { .. }
                | crate::HelperCommand::ElasticFix { .. }
                | crate::HelperCommand::ElasticAddDisk { .. }
                | crate::HelperCommand::ElasticAddDiskAbort { .. }
        ) {
            if let Some(service) = journal.private.as_ref().and_then(|private| private.service.as_ref()) {
                if service.mode == ElasticServiceMode::Hold || service.pending {
                    return Err("SnapRAID is unavailable during a service Hold or pending service".into());
                }
            }
        }
        if restoring {
            restore_checkpoint_guard(&journal)?;
        }
        if fresh {
            if !runs_after_a_boot(command) {
                return Err(crate::refusal::wire(
                    "elastic_restore_after_boot",
                    &[("array", &spec.name)],
                    "the node restarted since the array was mounted; a Restore comes first",
                ));
            }
            if add_disk_command {
                return Err(crate::refusal::wire(
                    "elastic_restore_after_boot",
                    &[("array", &spec.name)],
                    "the node restarted since the array was mounted; a Restore comes before a disk addition",
                ));
            }
            let devices = inventory()?;
            let serving = serving_spec(&journal);
            let layout = layout(&serving, &devices)?;
            for role in roles(&serving) {
                filesystem_matches(&serving, role, resolve(role_disk(&serving, role)?, &devices)?)?;
            }
            restore_mount_guard(&journal, &current_boot, || {
                Err("union probe before a private Restore".into())
            })?;
            let tools = Tools::resolve(&layout).map_err(|e| e.to_string())?;
            let paths = private_paths(&spec);
            directory(&paths.branch_root, true, root.uid)?;
            elastic_namespace::preflight(&paths, Path::new(&tools.mergerfs))?;
        }
        let anchor = journal
            .private
            .as_ref()
            .ok_or("no private topology")?
            .anchor
            .clone();
        // A Restore after a boot that stopped before its new anchor waits for
        // the next boot, and every other command is refused for it, so Inspect
        // reports the state with the restart instead of failing.
        if !fresh
            && anchor.is_none()
            && matches!(command, crate::HelperCommand::ElasticInspect { .. })
        {
            return PrivateResponse::State(Box::new(restart_required_state(&journal))).public_result(false);
        }
        let entry = if fresh {
            Entry::Fresh
        } else {
            Entry::Existing(
                anchor
                    .as_ref()
                    .ok_or_else(|| {
                        crate::refusal::wire(
                            "elastic_restart_required",
                            &[("array", &spec.name)],
                            "no namespace anchor in this boot; the node has to restart",
                        )
                    })?,
            )
        };
        let array_lock = root.array_lock(&spec.array_id)?;
        if let crate::HelperCommand::ElasticResume { operation_id, .. } = command {
            authorize_resume(root, &mut journal, operation_id)?;
        }
        // Restore and the mover release a Hold an older helper's mover left,
        // with the Resume UUID that run recorded; the Restore below (or the one
        // the mover runs first) then publishes the union read-write.
        let releasing = match command {
            crate::HelperCommand::ElasticRestore { .. } | crate::HelperCommand::ElasticMover { .. } => {
                legacy_mover_hold(&journal)
            }
            _ => None,
        };
        if let Some(resume_operation_id) = &releasing {
            if fresh && matches!(journal.pending, Some(Pending::Mount(_) | Pending::Union | Pending::Config)) {
                // A new boot took every earlier mount with it; Restore plans
                // the mounts again.
                journal.pending = None;
            }
            authorize_resume(root, &mut journal, resume_operation_id)?;
        }
        let result = elastic_namespace::run(
            &private_paths(&spec),
            entry,
            &[root.node_lock.as_raw_fd(), array_lock.as_raw_fd()],
            |worker| match command {
                crate::HelperCommand::ElasticRestore { .. } => {
                    restore(root, journal, Some(worker), Some(&array_lock))
                        .map(|state| PrivateResponse::State(Box::new(state)))
                }
                crate::HelperCommand::ElasticEnterService { operation_id, .. } => enter_service_with(
                    root,
                    journal,
                    operation_id,
                    &array_lock,
                    || worker.set_union_readonly(true),
                )
                .and_then(|()| root.load(&spec.array_id))
                .map(|stored| PrivateResponse::State(Box::new(observe(&stored, Some(worker))))),
                crate::HelperCommand::ElasticResume { .. } => restore(root, journal, Some(worker), Some(&array_lock))
                    .map(|state| PrivateResponse::State(Box::new(state))),
                crate::HelperCommand::ElasticMover { operation_id, resume_operation_id, rules, coupled_sync, .. } => {
                    (|| -> Result<PrivateResponse, String> {
                        let mut journal = journal;
                        if releasing.is_some() {
                            let released = restore(root, journal, Some(&mut *worker), Some(&array_lock))?;
                            if released.stage != ElasticStage::Ready {
                                return Err(released
                                    .detail
                                    .unwrap_or_else(|| "releasing the old service Hold did not bring the array back".into()));
                            }
                            journal = root.load(&spec.array_id)?;
                        }
                        mover(
                            root,
                            &mut journal,
                            &MoverRequest {
                                operation_id,
                                resume_operation_id,
                                rules,
                                coupled_sync: *coupled_sync,
                                array_lock: &array_lock,
                            },
                            worker,
                        )
                        .map(|run| PrivateResponse::Mover(Box::new(run)))
                    })()
                }
                crate::HelperCommand::ElasticReplaceDisk {
                    operation_id,
                    rebuild_operation_id,
                    sync_operation_id,
                    branch,
                    disk,
                    accept_stale_parity,
                    ..
                } => replace_data_disk(
                    root,
                    journal,
                    &ReplaceRequest {
                        operation_id,
                        rebuild_operation_id,
                        sync_operation_id,
                        branch,
                        disk,
                        accept_stale_parity: *accept_stale_parity,
                    },
                    worker,
                    &array_lock,
                )
                .map(|result| PrivateResponse::Replace(Box::new(result))),
                crate::HelperCommand::ElasticInspect { .. } => {
                    Ok(PrivateResponse::State(Box::new(observe(&journal, Some(worker)))))
                }
                crate::HelperCommand::ElasticCacheAge { rules, .. } => {
                    probe_cache_age(&journal, rules).map(PrivateResponse::CacheAge)
                }
                crate::HelperCommand::ElasticSync { operation_id, acknowledge_parity_fault, .. } => maintenance(
                    root,
                    journal,
                    operation_id,
                    ElasticSnapraidKind::Sync,
                    acknowledge_parity_fault.as_deref(),
                    Some(worker),
                    Some(&array_lock),
                )
                .map(|result| PrivateResponse::Maintenance(Box::new(result))),
                crate::HelperCommand::ElasticScrub { operation_id, .. } => maintenance(
                    root,
                    journal,
                    operation_id,
                    ElasticSnapraidKind::Scrub,
                    None,
                    Some(worker),
                    Some(&array_lock),
                )
                .map(|result| PrivateResponse::Maintenance(Box::new(result))),
                crate::HelperCommand::ElasticFix { operation_id, disk, .. } => maintenance(
                    root,
                    journal,
                    operation_id,
                    ElasticSnapraidKind::Fix { disk: disk.clone() },
                    None,
                    Some(worker),
                    Some(&array_lock),
                )
                .map(|result| PrivateResponse::Maintenance(Box::new(result))),
                crate::HelperCommand::ElasticAddDisk { disk, .. } => {
                    add_data_disk(root, journal, disk, Some(worker), Some(&array_lock))
                        .map(|state| PrivateResponse::State(Box::new(state)))
                }
                crate::HelperCommand::ElasticAddDiskAbort { disk, .. } => {
                    add_disk_abort(root, journal, disk, Some(worker), Some(&array_lock))
                        .map(|state| PrivateResponse::State(Box::new(state)))
                }
                _ => Err("invalid private array operation".into()),
            },
            |anchor| authorize_publication(root, &spec, anchor),
        )?;
        result.value.public_result(result.public_after.is_some())
    }

    pub(crate) fn execute(command: &crate::HelperCommand) -> Result<String, String> {
        if unsafe { libc::geteuid() } != 0 {
            return Err("the Elastic executor needs root".into());
        }
        let root = Root::open(Path::new(ROOT), 0)?;
        // Everything that may unmount, replace, add, remove or dissolve a
        // branch stops that array's running folder walk first (MAJOR 1,
        // wave 7); the reads do not, and neither do Sync, Scrub, Fix and the
        // mover (critic wave 7, R2-5): they work on the mounted branches and
        // never unmount one, so a walk beside them meets no `EBUSY`, and
        // killing it for them would let a busy mover starve the measurement.
        match command {
            crate::HelperCommand::ElasticEnterService { array_id, .. }
            | crate::HelperCommand::ElasticResume { array_id, .. }
            | crate::HelperCommand::ElasticReplaceDisk { array_id, .. }
            | crate::HelperCommand::ElasticAddDisk { array_id, .. }
            | crate::HelperCommand::ElasticAddDiskAbort { array_id, .. }
            | crate::HelperCommand::ElasticDestroy { array_id, .. }
            | crate::HelperCommand::ElasticRestore { array_id, .. }
            | crate::HelperCommand::ElasticAdopt { array_id, .. } => {
                stop_folder_walk(&root.path, array_id, root.uid, WALK_STOP_WAIT)?;
            }
            _ => {}
        }
        let value = match command {
            crate::HelperCommand::ElasticCreate { operation } => {
                return serde_json::to_string(&private_create(&root, operation)?).map_err(|e| e.to_string());
            }
            crate::HelperCommand::ElasticFolderUsage { array_id, owner, folders } => {
                let journal = root.load(array_id)?;
                if &journal.spec.owner != owner { return Err("the array is not available to this owner".into()); }
                if journal.private.is_none() {
                    return Err("folder usage needs a private topology".into());
                }
                return serde_json::to_string(&folder_usage_unlocked(root, journal, folders)?).map_err(|e| e.to_string());
            }
            crate::HelperCommand::ElasticEnterService { array_id, owner, .. }
            | crate::HelperCommand::ElasticResume { array_id, owner, .. }
            | crate::HelperCommand::ElasticMover { array_id, owner, .. }
            | crate::HelperCommand::ElasticReplaceDisk { array_id, owner, .. }
            | crate::HelperCommand::ElasticCacheAge { array_id, owner, .. } => {
                let journal = root.load(array_id)?;
                if &journal.spec.owner != owner { return Err("the array is not available to this owner".into()); }
                if journal.private.is_none() {
                    return Err("service needs a private topology".into());
                }
                serde_json::to_value(private_operation(&root, journal, command)?)
            }
            crate::HelperCommand::ElasticSync { array_id, owner, operation_id, .. }
            | crate::HelperCommand::ElasticScrub { array_id, owner, operation_id }
            | crate::HelperCommand::ElasticFix { array_id, owner, operation_id, .. } => {
                let journal = root.load(array_id)?;
                if &journal.spec.owner != owner { return Err("the array is not available to this owner".into()); }
                if journal.private.is_some() {
                    return serde_json::to_string(&private_operation(&root, journal, command)?).map_err(|e| e.to_string());
                }
                let kind = match command {
                    crate::HelperCommand::ElasticSync { .. } => ElasticSnapraidKind::Sync,
                    crate::HelperCommand::ElasticScrub { .. } => ElasticSnapraidKind::Scrub,
                    crate::HelperCommand::ElasticFix { disk, .. } => {
                        ElasticSnapraidKind::Fix { disk: disk.clone() }
                    }
                    _ => return Err("not a SnapRAID operation".into()),
                };
                let acknowledged_fault = match command {
                    crate::HelperCommand::ElasticSync { acknowledge_parity_fault, .. } => acknowledge_parity_fault.as_deref(),
                    _ => None,
                };
                serde_json::to_value(maintenance(&root, journal, operation_id, kind, acknowledged_fault, None, None)?)
            }
            crate::HelperCommand::ElasticAddDisk { array_id, owner, disk, .. } => {
                let journal = root.load(array_id)?;
                if &journal.spec.owner != owner { return Err("the array is not available to this owner".into()); }
                if journal.private.is_some() {
                    return serde_json::to_string(&private_operation(&root, journal, command)?).map_err(|e| e.to_string());
                }
                serde_json::to_value(add_data_disk(&root, journal, disk, None, None)?)
            }
            // The undo enters the array's namespace only where its branch
            // mounts can still exist: this boot, with a live anchor. After a
            // boot, or once the union process is gone, nothing of the array
            // is mounted anywhere, and the undo runs here - which is what
            // lets it be the way out of an add a reboot interrupted, before
            // any Restore could bring the array back.
            crate::HelperCommand::ElasticAddDiskAbort { array_id, owner, disk, .. } => {
                let journal = root.load(array_id)?;
                if &journal.spec.owner != owner { return Err("the array is not available to this owner".into()); }
                let in_namespace = journal.private.as_ref().is_some_and(|private| private.anchor.is_some())
                    && journal.boot_id == boot_id()?;
                if in_namespace {
                    return serde_json::to_string(&private_operation(&root, journal, command)?).map_err(|e| e.to_string());
                }
                serde_json::to_value(add_disk_abort(&root, journal, disk, None, None)?)
            }
            // The dissolve NEVER enters the private namespace. It stops the
            // mergerfs process that owns it, and re-entering a namespace in
            // order to tear it down would mean running this code inside the
            // very namespace whose last member it is about to kill.
            crate::HelperCommand::ElasticDestroy { array_id, owner, operation_id } => {
                let journal = root.load(array_id)?;
                if &journal.spec.owner != owner { return Err("the array is not available to this owner".into()); }
                serde_json::to_value(destroy(&root, journal, operation_id)?)
            }
            crate::HelperCommand::ElasticInspect { array_id, owner }
            | crate::HelperCommand::ElasticRestore { array_id, owner } => {
                let journal = root.load(array_id)?;
                if &journal.spec.owner != owner {
                    return Err("the array is not available to this owner".into());
                }
                if journal.private.is_some() {
                    return serde_json::to_string(&private_operation(&root, journal, command)?).map_err(|e| e.to_string());
                }
                let result = if matches!(command, crate::HelperCommand::ElasticRestore { .. }) {
                    restore(&root, journal, None, None)?
                } else {
                    observe(&journal, None)
                };
                serde_json::to_value(result)
            }
            crate::HelperCommand::ElasticJournals {} => {
                // An import scan lists what can be listed: a journal nothing
                // can be read from is left out here and keeps failing on its
                // own, instead of hiding every other array from the scan.
                let claims = root.claims()?;
                let unreadable = unreadable_journals(&claims);
                let journals = claims.arrays;
                // The mount table is read ONCE for the whole scan, and only
                // for the union path: `union_mounted` resolves every device of
                // the layout and validates the mergerfs options, which answers
                // "is this array mounted the way its spec says" and errors on
                // anything else. A scan asks the smaller question - is
                // something publishing this path right now - because a lost
                // array is exactly the case where the fuller answer is not
                // available.
                let rows = mount_rows().ok();
                serde_json::to_value(ElasticJournalsResult {
                    arrays: journals
                        .into_iter()
                        .map(|journal| ElasticJournalEntry {
                            union_mounted: rows.as_ref().map(|rows| {
                                rows.iter().any(|row| {
                                    row.path == union_path(&journal.spec.name)
                                        && row.filesystem == "fuse.mergerfs"
                                })
                            }),
                            spec: journal.spec,
                        })
                        .collect(),
                    unreadable,
                })
            }
            crate::HelperCommand::ElasticAdopt { array_id, owner } => {
                let _array_lock = root.array_lock(array_id)?;
                let journal = root.load(array_id)?;
                serde_json::to_value(root.reown(journal, owner)?)
            }
            crate::HelperCommand::ElasticClaims { name } => {
                let journals = root.claims()?.complete()?;
                let disks = journals
                    .iter()
                    .flat_map(|j| j.spec.data.iter().chain(j.spec.cache.iter()).chain(&j.spec.parity))
                    .map(|d| ElasticClaim {
                        disk_id: d.disk_id.clone(),
                        wwn: d.wwn.clone(),
                        serial: d.serial.clone(),
                    })
                    .collect();
                serde_json::to_value(ElasticClaimsResult {
                    name_claimed: name
                        .as_ref()
                        .map(|n| journals.iter().any(|j| &j.spec.name == n)),
                    namespace_clear: name.as_ref().and_then(|n| zfs_namespace_clear(n).ok()),
                    disks,
                })
            }
            _ => return Err("not an Elastic command".into()),
        }
        .map_err(|e| e.to_string())?;
        serde_json::to_string(&value).map_err(|e| e.to_string())
    }

    fn claims_guard(journals: &[Claim], spec: &ElasticCreateSpec) -> Result<(), String> {
        for journal in journals {
            if journal.spec.name == spec.name {
                return Err(crate::refusal::wire(
                    "elastic_name_unavailable",
                    &[("array", &spec.name)],
                    "another array journal on this node reserves this name",
                ));
            }
            for disk in spec.data.iter().chain(spec.cache.iter()).chain(&spec.parity) {
                if journal
                    .spec
                    .data
                    .iter()
                    .chain(journal.spec.cache.iter())
                    .chain(&journal.spec.parity)
                    .any(|old| {
                        old.disk_id == disk.disk_id
                            || old.expected_uuid == disk.expected_uuid
                            || disk
                                .wwn
                                .as_ref()
                                .is_some_and(|v| old.wwn.as_ref() == Some(v))
                            || disk
                                .serial
                                .as_ref()
                                .is_some_and(|v| old.serial.as_ref() == Some(v))
                    })
                {
                    return Err(crate::refusal::wire(
                        "elastic_disk_claimed",
                        &[],
                        "another array journal on this node reserves a picked disk",
                    ));
                }
            }
        }
        Ok(())
    }

    fn zfs_name_guard(journals: &[Claim], name: &str) -> Result<(), String> {
        let pool = name.split('/').next().ok_or("no pool name")?;
        if journals.iter().any(|j| j.spec.name == pool) {
            return Err(crate::refusal::wire(
                "zfs_name_reserved",
                &[("pool", pool)],
                "an Elastic Array on this node reserves this name",
            ));
        }
        Ok(())
    }

    fn zfs_path_guard(journals: &[Claim], path: &str) -> Result<(), String> {
        if path == "none" || path == "legacy" || path == "-" {
            return Ok(());
        }
        let path = Path::new(path);
        if !path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err("ambiguous ZFS mountpoint".into());
        }
        if journals.iter().any(|j| {
            [union_path(&j.spec.name), branch_root(&j.spec.name)]
                .iter()
                .any(|reserved| overlaps(path, Path::new(reserved)))
        }) {
            return Err(crate::refusal::wire(
                "zfs_mountpoint_reserved",
                &[],
                format!("the mountpoint {} overlaps the paths an Elastic Array reserves", path.display()),
            ));
        }
        Ok(())
    }

    fn physical_device(path: &str, devices: &[Device]) -> Result<Device, String> {
        let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
        if !metadata.file_type().is_block_device() {
            return Err("ZFS: the source is not a block device".into());
        }
        let major_minor = format!(
            "{}:{}",
            libc::major(metadata.rdev() as libc::dev_t),
            libc::minor(metadata.rdev() as libc::dev_t)
        );
        let mut sys = std::fs::canonicalize(format!("/sys/dev/block/{major_minor}"))
            .map_err(|e| e.to_string())?;
        if sys
            .join("partition")
            .try_exists()
            .map_err(|e| e.to_string())?
        {
            sys = sys.parent().ok_or("no partition parent")?.to_path_buf();
        }
        let kernel = sys
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or("no kernel name")?;
        let found: Vec<_> = devices.iter().filter(|d| d.kernel == kernel).collect();
        if found.len() != 1 {
            return Err("unknown physical identity of the ZFS device".into());
        }
        Ok(found[0].clone())
    }

    fn zfs_disk_guard(journals: &[Claim], device: &Device) -> Result<(), String> {
        if device.wwn.is_none() && device.serial.is_none() && !journals.is_empty() {
            return Err("no identity to compare against the ZFS reservations".into());
        }
        if journals
            .iter()
            .flat_map(|j| j.spec.data.iter().chain(j.spec.cache.iter()).chain(&j.spec.parity))
            .any(|disk| {
                disk.wwn
                    .as_ref()
                    .is_some_and(|v| device.wwn.as_ref() == Some(v))
                    || disk
                        .serial
                        .as_ref()
                        .is_some_and(|v| device.serial.as_ref() == Some(v))
            })
        {
            return Err(crate::refusal::wire(
                "zfs_disk_reserved",
                &[("disk", &device.kernel)],
                "an Elastic Array on this node reserves this disk",
            ));
        }
        Ok(())
    }

    #[derive(Debug)]
    struct ZfsDataset {
        name: String,
        mountpoint: String,
        canmount: String,
    }

    fn zfs_datasets(zfs: &Path) -> Result<Vec<ZfsDataset>, String> {
        let text = success(run(
            zfs,
            &[
                "list".into(),
                "-H".into(),
                "-o".into(),
                "name,mountpoint,canmount".into(),
                "-t".into(),
                "filesystem".into(),
            ],
            None,
            &[],
        )?)?;
        text.lines()
            .map(|line| {
                let fields: Vec<_> = line.split('\t').collect();
                if fields.len() != 3 || !["on", "off", "noauto"].contains(&fields[2]) {
                    return Err("unreadable ZFS properties".into());
                }
                crate::validate_dataset_name(fields[0]).map_err(|e| e.to_string())?;
                Ok(ZfsDataset {
                    name: fields[0].into(),
                    mountpoint: fields[1].into(),
                    canmount: fields[2].into(),
                })
            })
            .collect()
    }

    fn dataset_under(name: &str, root: &str) -> bool {
        name == root || name.starts_with(&format!("{root}/"))
    }

    fn child_mountpoint(name: &str, datasets: &[ZfsDataset]) -> Result<String, String> {
        let (parent, child) = name.rsplit_once('/').ok_or("no dataset parent")?;
        let parent = datasets
            .iter()
            .find(|d| d.name == parent)
            .ok_or("no parent properties")?;
        if parent.mountpoint == "none" || parent.mountpoint == "legacy" {
            return Ok(parent.mountpoint.clone());
        }
        Ok(format!(
            "{}/{child}",
            parent.mountpoint.trim_end_matches('/')
        ))
    }

    fn zfs_namespace_command(
        command: &crate::HelperCommand,
        journals: &[Claim],
        zfs: &Path,
    ) -> Result<(), String> {
        use crate::HelperCommand::*;
        match command {
            ZpoolCreate {
                pool, mountpoint, ..
            } => {
                zfs_name_guard(journals, pool)?;
                zfs_path_guard(journals, mountpoint)
            }
            ZpoolAdd { pool, .. } | ZpoolAttach { pool, .. } | ZpoolReplace { pool, .. } => {
                zfs_name_guard(journals, pool)
            }
            ZfsCreate {
                name,
                kind,
                properties,
                ..
            } => {
                zfs_name_guard(journals, name)?;
                if *kind == crate::DatasetKind::Volume {
                    return Ok(());
                }
                let mountpoint = match properties.iter().find(|(key, _)| key == "mountpoint") {
                    Some((_, value)) => value.clone(),
                    None => child_mountpoint(name, &zfs_datasets(zfs)?)?,
                };
                zfs_path_guard(journals, &mountpoint)
            }
            ZfsClone { target, .. } => {
                zfs_name_guard(journals, target)?;
                zfs_path_guard(journals, &child_mountpoint(target, &zfs_datasets(zfs)?)?)
            }
            ZfsMount { dataset } => {
                zfs_name_guard(journals, dataset)?;
                let datasets = zfs_datasets(zfs)?;
                let row = datasets
                    .iter()
                    .find(|d| &d.name == dataset)
                    .ok_or("no dataset")?;
                zfs_path_guard(journals, &row.mountpoint)
            }
            ZfsSet { name, property, .. } | ZfsInherit { name, property } => {
                zfs_name_guard(journals, name)?;
                let datasets = zfs_datasets(zfs)?;
                let root = datasets
                    .iter()
                    .find(|d| &d.name == name)
                    .ok_or("no dataset")?;
                let replacement = if property == "mountpoint" {
                    Some(match command {
                        ZfsSet { value, .. } => value.clone(),
                        _ => child_mountpoint(name, &datasets)?,
                    })
                } else {
                    None
                };
                for row in datasets.iter().filter(|d| dataset_under(&d.name, name)) {
                    zfs_path_guard(journals, &row.mountpoint)?;
                    if let Some(new) = &replacement {
                        zfs_path_guard(journals, new)?;
                        if let Ok(suffix) =
                            Path::new(&row.mountpoint).strip_prefix(&root.mountpoint)
                        {
                            zfs_path_guard(
                                journals,
                                &Path::new(new).join(suffix).to_string_lossy(),
                            )?;
                        }
                    }
                }
                Ok(())
            }
            _ => Err("unsupported ZFS namespace guard".into()),
        }
    }

    struct Importable {
        name: String,
        guid: String,
        leaves: Vec<String>,
    }

    fn mount_imported(
        name: &str,
        journals: &[Claim],
        datasets: &[ZfsDataset],
        mut mount: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<String, String> {
        let outcome = (|| -> Result<String, String> {
            let rows: Vec<_> = datasets
                .iter()
                .filter(|d| dataset_under(&d.name, name))
                .collect();
            if rows.is_empty() {
                return Err("no properties of the imported pool".into());
            }
            for row in &rows {
                zfs_path_guard(journals, &row.mountpoint)?;
            }
            for row in rows
                .into_iter()
                .filter(|d| d.canmount == "on" && d.mountpoint.starts_with('/'))
            {
                mount(&row.name)?;
            }
            Ok("Pool imported; mountpoints checked".into())
        })();
        outcome.map_err(|e| {
            crate::refusal::reword(&e, |e| format!("The pool stays imported after import -N; mounting did not finish: {e}"))
        })
    }

    fn import_scan(text: &str, guid: &str) -> Result<Importable, String> {
        let mut rows: Vec<Importable> = Vec::new();
        let mut config = false;
        for line in text.lines() {
            let line = line.trim();
            if let Some(name) = line.strip_prefix("pool:") {
                rows.push(Importable {
                    name: name.trim().into(),
                    guid: String::new(),
                    leaves: Vec::new(),
                });
                config = false;
            } else if let Some(row) = rows.last_mut() {
                if let Some(id) = line.strip_prefix("id:") {
                    row.guid = id.trim().into();
                } else if line == "config:" {
                    config = true;
                } else if config && !line.is_empty() {
                    let fields: Vec<_> = line.split_whitespace().collect();
                    let name = fields[0];
                    if name == row.name
                        || ["logs", "cache", "spares", "special", "dedup"].contains(&name)
                        || ["mirror-", "raidz", "draid", "replacing-", "spare-"]
                            .iter()
                            .any(|p| name.starts_with(p))
                    {
                        continue;
                    }
                    if fields.len() < 2
                        || !["ONLINE", "DEGRADED", "AVAIL", "INUSE"].contains(&fields[1])
                    {
                        return Err("unknown or unavailable import scan entry".into());
                    }
                    crate::validate_vdev_name(name).map_err(|e| e.to_string())?;
                    row.leaves.push(if name.starts_with('/') {
                        name.into()
                    } else {
                        format!("/dev/{name}")
                    });
                }
            }
        }
        let mut matches: Vec<_> = rows.into_iter().filter(|r| r.guid == guid).collect();
        if matches.len() != 1 || matches[0].leaves.is_empty() {
            return Err("ambiguous import scan".into());
        }
        Ok(matches.remove(0))
    }

    // =========================================================================
    // Clearing a disk
    // =========================================================================
    //
    // WHY THIS LIVES HERE, beside the Elastic executor rather than in a module
    // of its own: the wipe has to consult the Elastic journals (a disk left
    // over from a dissolved array is claimed by one, and releasing that claim
    // means dropping the journal under its array lock), and it re-uses this
    // module's device inventory, mount-table reader, tool resolution and
    // `wipefs` parsing. `guarded_zfs` is here for the same reason: it is not a
    // ZFS module, it is a ZFS command the Elastic journals have to approve.
    //
    // THE SAFETY MODEL, and it is the reason the operation exists at all.
    // Three user-space guards once passed 17 live members of two Elastic
    // Arrays as free disks: a serial denylist built from the application
    // database (which did not know those arrays), an `lsblk -o MOUNTPOINTS`
    // check, and a filesystem-type check (a plain `xfs` signature reads as
    // "nothing of ours"). Only the kernel refused.
    //
    // `lsblk` is BLIND here by design: Elastic Array branches are mounted
    // inside the union process's own mount namespace (see
    // `elastic_namespace`), and only the union is published to the host. From
    // a host shell `/proc/mounts` showed no xfs at all while nine branches
    // were mounted.
    //
    // So the authoritative gate is an exclusive open of the block device,
    // which the kernel refuses with EBUSY whenever the device - or ANY of its
    // partitions - carries a filesystem mounted in ANY namespace, or is
    // claimed by a device-mapper or md holder. `open_exclusive` is the LAST
    // thing that happens before anything is written, and its refusal is the
    // answer: there is no force flag and nothing retries past it. Every other
    // check below exists only to produce a legible reason BEFORE that point.

    /// What the wipe decides over, gathered before anything is written.
    ///
    /// `exclusive` is the outcome of the exclusive open, already classified.
    /// It is a FIELD rather than a call inside `wipe_verdict` so the decision
    /// stays pure and every refusal - the kernel's EBUSY included, which no
    /// unit test can provoke without a real mounted device - can be exercised
    /// directly.
    pub(crate) struct WipeFacts {
        pub(crate) device: String,
        /// Holder names from `/sys/class/block/<kernel>/holders`: an assembled
        /// md array, a device-mapper table, a mounted LUKS.
        pub(crate) holders: Vec<String>,
        /// Mounts this node's OWN namespace shows for the disk or any of its
        /// partitions. Never trusted when empty - see the note above.
        pub(crate) host_mounts: Vec<String>,
        pub(crate) swap: bool,
        /// Everything `wipefs --no-act` found, i.e. what the erase would take.
        pub(crate) signatures: Vec<WipedSignature>,
        pub(crate) claim: Option<WipeClaim>,
        /// The array name the request acknowledged losing, when it did.
        pub(crate) acknowledged: Option<String>,
        pub(crate) exclusive: Result<(), String>,
    }

    /// The Elastic journal that still claims this disk.
    pub(crate) struct WipeClaim {
        pub(crate) array_id: String,
        pub(crate) name: String,
        /// Whether the array is serving right now: the union is published, or
        /// the journal still holds a namespace anchor. `None` means the mount
        /// table could not be read - unknown, never "not serving".
        pub(crate) serving: Option<bool>,
    }

    pub(crate) enum WipeVerdict {
        /// Erase, and drop the journal of this array_id first when set.
        Erase { release: Option<String> },
        Refuse(String),
    }

    /// The whole decision, as one pure function over gathered facts.
    ///
    /// The order IS the guard order, and the exclusive open is last: no
    /// combination of the other facts can reach `Erase` while `exclusive` is
    /// an error, which is the invariant the tests pin.
    pub(crate) fn wipe_verdict(facts: &WipeFacts) -> WipeVerdict {
        use crate::refusal::wire;
        use WipeVerdict::*;
        // The kernel name is the parameter (never an id); the sentence names
        // the device as the request did.
        let disk = kernel_name_of(&facts.device);
        if !facts.holders.is_empty() {
            return Refuse(wire(
                "disk_wipe_holders",
                &[("disk", disk)],
                format!(
                    "{}: the device has active holders ({}); stop the md array or device-mapper \
                     device that holds it and try again",
                    facts.device,
                    facts.holders.join(", ")
                ),
            ));
        }
        if !facts.host_mounts.is_empty() {
            return Refuse(wire(
                "disk_wipe_mounted",
                &[("disk", disk)],
                format!(
                    "{}: the device is mounted ({}); unmount it and try again",
                    facts.device,
                    facts.host_mounts.join(", ")
                ),
            ));
        }
        if facts.swap {
            return Refuse(wire(
                "disk_wipe_swap",
                &[("disk", disk)],
                format!("{}: the device is in use as swap; turn it off (swapoff) and try again", facts.device),
            ));
        }
        for signature in &facts.signatures {
            let label = signature.label.as_deref().unwrap_or_default();
            let named = if label.is_empty() { String::new() } else { format!(" {label}") };
            if signature.kind == "zfs_member" {
                return Refuse(wire(
                    "disk_wipe_zfs_member",
                    &[("disk", disk), ("pool", label)],
                    format!(
                        "{}: the device carries the signature of a member of ZFS pool{named}; \
                         destroy or export the pool and try again",
                        facts.device
                    ),
                ));
            }
            if signature.kind == "linux_raid_member" {
                return Refuse(wire(
                    "disk_wipe_md_member",
                    &[("disk", disk), ("name", label)],
                    format!(
                        "{}: the device carries the signature of a member of md array{named}; \
                         stop the array (mdadm --stop) and try again",
                        facts.device
                    ),
                ));
            }
        }
        let release = match &facts.claim {
            None => None,
            Some(claim) if claim.serving != Some(false) => {
                return Refuse(wire(
                    "disk_wipe_elastic_serving",
                    &[("disk", disk), ("array", &claim.name)],
                    format!(
                        "{}: the disk belongs to Elastic Array {}, which {}; dissolve the array and \
                         try again",
                        facts.device,
                        claim.name,
                        if claim.serving == Some(true) {
                            "still serves its union"
                        } else {
                            "has a mount state that cannot be read"
                        }
                    ),
                ));
            }
            Some(claim) if facts.acknowledged.as_deref() != Some(claim.name.as_str()) => {
                return Refuse(wire(
                    "disk_wipe_journal_unacknowledged",
                    &[("array", &claim.name)],
                    format!(
                        "{}: the journal of the dissolved Elastic Array {} still reserves this disk; \
                         confirm the loss of that array, or bring it back with an array import",
                        facts.device, claim.name
                    ),
                ));
            }
            Some(claim) => Some(claim.array_id.clone()),
        };
        // LAST. Nothing below it, and nothing above it may reach the erase.
        if let Err(reason) = &facts.exclusive {
            return Refuse(reason.clone());
        }
        Erase { release }
    }

    /// A device's kernel name (`sdc` of `/dev/sdc`): what a refusal names a
    /// disk by.
    fn kernel_name_of(device: &str) -> &str {
        device.rsplit('/').next().unwrap_or(device)
    }

    /// The exclusive open's outcome, as a refusal naming cause and remedy.
    ///
    /// Pure over the errno so the kernel's veto is testable: EBUSY is the one
    /// branch that matters and the one a unit test cannot provoke without a
    /// real mounted block device.
    pub(crate) fn exclusive_open_refusal(device: &str, errno: Option<i32>) -> Result<(), String> {
        use crate::refusal::wire;
        let disk = kernel_name_of(device);
        Err(match errno {
            None => return Ok(()),
            // THE VETO. The kernel holds this against a filesystem mounted in
            // ANY mount namespace, which is the only way an Elastic Array
            // branch is ever seen from outside the union process.
            Some(libc::EBUSY) => wire(
                "disk_wipe_busy",
                &[("disk", disk)],
                format!(
                    "{device}: the device is busy: the kernel refused the exclusive open, so it \
                     carries a mounted filesystem (possibly in the private mount namespace of an \
                     Elastic Array) or an active holder; unmount it and try again"
                ),
            ),
            Some(libc::EROFS) | Some(libc::EACCES) | Some(libc::EPERM) => wire(
                "disk_wipe_readonly",
                &[("disk", disk)],
                format!(
                    "{device}: the device cannot be opened for writing; check that it is not \
                     read-only (blockdev --setrw) and that the permission channel works"
                ),
            ),
            Some(libc::ENOENT) | Some(libc::ENXIO) | Some(libc::ENODEV) => wire(
                "disk_not_found",
                &[("disk", disk)],
                format!("{device}: the device is gone; refresh the disk list and try again"),
            ),
            Some(other) => format!(
                "{device}: the exclusive open of the device failed: {}",
                std::io::Error::from_raw_os_error(other)
            ),
        })
    }

    /// Opens the block device the way the erase needs it - for writing, and
    /// EXCLUSIVELY. `O_EXCL` on a block device is not the file-creation flag:
    /// the kernel takes it as a claim on the whole device and refuses it while
    /// anything else holds the device or any of its partitions, mounts
    /// included, in any namespace.
    ///
    /// `O_NOFOLLOW` because the path came from an inventory and a symlink
    /// there would be a redirect to a device nobody picked; the caller has
    /// already checked that it is the block device it resolved.
    fn open_exclusive(device: &str) -> Result<File, String> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NOCTTY)
            .open(device)
            .map_err(|e| {
                exclusive_open_refusal(device, Some(e.raw_os_error().unwrap_or(libc::EIO)))
                    .expect_err("an open error always classifies as a refusal")
            })
    }

    /// `maj:min` of the disk and of every partition on it, from sysfs. The
    /// mount and swap checks need the partitions too: the system disk is
    /// almost never mounted itself - its partitions are.
    fn device_numbers(device: &Device) -> Result<Vec<String>, String> {
        let mut out = vec![device.major_minor.clone()];
        let base = PathBuf::from(format!("/sys/class/block/{}", device.kernel));
        for entry in std::fs::read_dir(&base).map_err(|e| format!("{}: {e}", base.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if !path.join("partition").is_file() {
                continue;
            }
            let dev = std::fs::read_to_string(path.join("dev")).map_err(|e| e.to_string())?;
            out.push(dev.trim().to_string());
        }
        Ok(out)
    }

    fn device_holders(device: &Device) -> Result<Vec<String>, String> {
        let path = format!("/sys/class/block/{}/holders", device.kernel);
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&path).map_err(|e| format!("{path}: {e}"))? {
            out.push(
                entry
                    .map_err(|e| e.to_string())?
                    .file_name()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        out.sort();
        Ok(out)
    }

    fn swap_holds(numbers: &[String]) -> Result<bool, String> {
        let text = std::fs::read_to_string("/proc/swaps").map_err(|e| e.to_string())?;
        for line in text.lines().skip(1) {
            let source = line.split_whitespace().next().ok_or("unreadable /proc/swaps")?;
            let Ok(metadata) = std::fs::metadata(source) else {
                // A swap FILE, not a device: it has no bearing on this disk's
                // exclusivity and must not fail the read of the ones that do.
                continue;
            };
            if metadata.file_type().is_block_device()
                && numbers.contains(&format!(
                    "{}:{}",
                    libc::major(metadata.rdev() as libc::dev_t),
                    libc::minor(metadata.rdev() as libc::dev_t)
                ))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn wipefs_probe(path: &str) -> Result<Vec<WipedSignature>, String> {
        parse_wipefs_signatures(run(
            &tool(&["/usr/sbin/wipefs", "/sbin/wipefs", "/usr/bin/wipefs"])?,
            &["--no-act".into(), "--json".into(), path.to_string()],
            None,
            &[],
        )?)
    }

    /// Clears one disk. Root-side, behind the same catalog validation as every
    /// other entry.
    ///
    /// `wipefs --all` is run WITHOUT `--force`, deliberately and permanently:
    /// `--force` is precisely what makes util-linux skip its own exclusive
    /// open, and that open is the second half of the gate this operation is
    /// built around. A refusal from it is honoured, never worked around.
    pub(crate) fn guarded_wipe(command: &crate::HelperCommand) -> Result<String, String> {
        if unsafe { libc::geteuid() } != 0 {
            return Err("clearing a disk needs root".into());
        }
        let crate::HelperCommand::DiskWipe { device, wwn, serial, bytes, release_journal } = command
        else {
            return Err("not a disk clear command".into());
        };
        command.plan().map_err(|e| e.to_string())?;
        let root = Root::open(Path::new(ROOT), 0)?;
        let devices = inventory()?;
        let disk = kernel_name_of(device);
        let resolved = device_by_identity(&devices, wwn.as_ref(), serial.as_ref(), *bytes).map_err(|error| {
            // The array's words for "the disk is not here" and "it changed"
            // are the wipe's own here: this disk is no array's member.
            if error.starts_with("refusal:elastic_disk_missing") {
                crate::refusal::wire(
                    "disk_not_found",
                    &[("disk", disk)],
                    format!("{device}: no single device has this identity any more; refresh the disk list and try again"),
                )
            } else {
                crate::refusal::wire(
                    "disk_wipe_plan_changed",
                    &[("disk", disk)],
                    format!("{device}: the device reports another identity or size than the plan was read for"),
                )
            }
        })?;
        // The name the caller asked for must still BE this disk. It is checked
        // rather than silently corrected: an admin who confirmed "sdc" and a
        // node that would then clear "sdf" is the accident this whole
        // operation is shaped around.
        if resolved.path != *device {
            return Err(crate::refusal::wire(
                "disk_wipe_plan_changed",
                &[("disk", disk)],
                format!("{device}: the identity now points at {}; refresh the disk list and try again", resolved.path),
            ));
        }
        confirm_device(resolved)?;
        let numbers = device_numbers(resolved)?;
        let journals = root.claims()?.complete()?;
        let rows = mount_rows().ok();
        let claiming = journals.iter().find(|journal| {
            journal
                .spec
                .data
                .iter()
                .chain(journal.spec.cache.iter())
                .chain(&journal.spec.parity)
                .any(|disk| {
                    wwn.is_some() && disk.wwn == *wwn || serial.is_some() && disk.serial == *serial
                })
        });
        let facts = WipeFacts {
            device: device.clone(),
            holders: device_holders(resolved)?,
            host_mounts: rows
                .as_ref()
                .map(|rows| {
                    rows.iter()
                        .filter(|row| numbers.contains(&row.major_minor))
                        .map(|row| row.path.clone())
                        .collect()
                })
                .unwrap_or_default(),
            swap: swap_holds(&numbers)?,
            signatures: wipefs_probe(&resolved.path)?,
            claim: claiming.map(|journal| WipeClaim {
                array_id: journal.spec.array_id.clone(),
                name: journal.spec.name.clone(),
                serving: if journal.anchored == Some(true) {
                    Some(true)
                } else {
                    rows.as_ref().map(|rows| {
                        rows.iter().any(|row| {
                            row.path == union_path(&journal.spec.name)
                                && row.filesystem == "fuse.mergerfs"
                        })
                    })
                },
            }),
            acknowledged: None,
            exclusive: Ok(()),
        };
        let acknowledged = release_journal.as_ref().and_then(|array_id| {
            claiming
                .filter(|journal| &journal.spec.array_id == array_id)
                .map(|journal| journal.spec.name.clone())
        });
        // An acknowledgement that names an array_id no journal claiming THIS
        // device carries is refused outright rather than ignored: it means the
        // caller and this node disagree about what the disk belongs to, and
        // the disagreement is exactly what must not be resolved by acting.
        if release_journal.is_some() && acknowledged.is_none() {
            return Err(crate::refusal::wire(
                "disk_wipe_plan_changed",
                &[("disk", disk)],
                format!(
                    "{device}: the confirmation names another array than the one that reserves \
                     this disk; read the plan again"
                ),
            ));
        }
        let mut facts = WipeFacts { acknowledged, ..facts };
        // THE GATE. Held open across the journal drop and released only for
        // `wipefs`, whose own exclusive open re-takes it; between the two
        // there is no window in which a mount could be established and go
        // unnoticed, because the second open would then fail the same way.
        let gate = open_exclusive(&resolved.path);
        facts.exclusive = gate.as_ref().map(|_| ()).map_err(Clone::clone);
        let release = match wipe_verdict(&facts) {
            WipeVerdict::Refuse(reason) => return Err(reason),
            WipeVerdict::Erase { release } => release,
        };
        let gate = gate?;
        if let Some(array_id) = &release {
            root.releasable(array_id).map_err(|error| {
                crate::refusal::wire(
                    "disk_wipe_release_failed",
                    &[("disk", disk), ("array", facts.acknowledged.as_deref().unwrap_or_default())],
                    format!("{device}: the array journal cannot be released ({error}); the disk was not cleared"),
                )
            })?;
        }
        // The steps are the privileged operations AS THEY RAN, in order, for
        // the job log. They are commands, not prose: the sentence explaining
        // what the admin lost belongs to the core, which owns the UI language.
        let mut steps = vec![format!("open(O_RDWR|O_EXCL) {}", resolved.path)];
        // The journal is released AFTER the verified erase, never before. Held
        // the other way round, a `wipefs` that then failed - an absent tool, a
        // device that went away, a refusal - left the array permanently
        // unimportable AND disarmed the acknowledgement guard on every sibling
        // disk, because no journal claimed them any more. That is a regression
        // of the exact guard the 2026-09-15 near-miss motivated.
        //
        // `drop(gate)` stays here and is not an oversight: `wipefs` takes its
        // own `O_EXCL`, so holding ours would make it fail with EBUSY. The gate
        // did its job - it is the thing that proved no namespace holds this
        // device - and the window between the two opens belongs to the kernel,
        // not to us.
        drop(gate);
        let wipefs = tool(&["/usr/sbin/wipefs", "/sbin/wipefs", "/usr/bin/wipefs"])?;
        steps.push(format!("wipefs --all {}", resolved.path));
        success(run(&wipefs, &["--all".into(), resolved.path.clone()], None, &[])?)?;
        // The erase is VERIFIED, not assumed: the same read-only probe that
        // produced the signature list runs again, and anything still there
        // fails the operation.
        steps.push(format!("wipefs --no-act --json {}", resolved.path));
        let remaining = wipefs_probe(&resolved.path)?;
        if !remaining.is_empty() {
            return Err(crate::refusal::wire(
                "disk_wipe_signatures_remain",
                &[("disk", disk)],
                format!(
                    "{}: after the clear the device still reports signatures ({}); run it again",
                    resolved.path,
                    remaining.iter().map(|s| s.kind.as_str()).collect::<Vec<_>>().join(", ")
                ),
            ));
        }
        let mut journal_released = None;
        if let Some(array_id) = &release {
            let name = facts.acknowledged.clone().unwrap_or_else(|| array_id.clone());
            // The disk is already erased at this point, so a failure here is
            // NOT "nothing happened". Say both halves: the operation did not
            // complete, and what it did do is irreversible.
            root.release(array_id).map_err(|e| {
                crate::refusal::wire(
                    "disk_wipe_journal_kept",
                    // Never the id the name falls back to.
                    &[("disk", disk), ("array", facts.acknowledged.as_deref().unwrap_or_default())],
                    format!(
                        "{}: the device was cleared, but the journal of array '{}' was not \
                         released ({e}); the disk is blank and the reservation remains; release it \
                         again",
                        resolved.path, name
                    ),
                )
            })?;
            steps.push(format!("rm {ROOT}/{array_id}.json"));
            journal_released = Some(name);
        }
        serde_json::to_string(&DiskWipeResult {
            device: resolved.path.clone(),
            removed: facts.signatures,
            journal_released,
            steps,
        })
        .map_err(|e| e.to_string())
    }

    pub(crate) fn guarded_zfs(
        command: &crate::HelperCommand,
        payload: &[u8],
    ) -> Result<String, String> {
        if unsafe { libc::geteuid() } != 0 {
            return Err("the ZFS guard needs root".into());
        }
        let root = Root::open(Path::new(ROOT), 0)?;
        let journals = root.claims()?.complete()?;
        let resolved = command.resolve_exec().map_err(|e| e.to_string())?;
        let zfs = tool(&["/usr/sbin/zfs", "/sbin/zfs", "/usr/bin/zfs"])?;
        let locks = [root.node_lock.as_raw_fd()];
        use crate::HelperCommand::*;
        if let ZpoolImport { guid, new_name, .. } = command {
            let scan = success(run(&resolved.program, &["import".into()], None, &[])?)?;
            let scan = import_scan(&scan, guid)?;
            zfs_name_guard(&journals, &scan.name)?;
            let name = if new_name.is_empty() {
                &scan.name
            } else {
                new_name
            };
            zfs_name_guard(&journals, name)?;
            let devices = inventory()?;
            for path in &scan.leaves {
                zfs_disk_guard(&journals, &physical_device(path, &devices)?)?;
            }
            let mut args = resolved.args.clone();
            args.insert(1, "-N".into());
            success(run(&resolved.program, &args, None, &locks)?)?;
            let outcome = (|| -> Result<String, String> {
                let actual_guid = success(run(
                    &resolved.program,
                    &[
                        "get".into(),
                        "-H".into(),
                        "-o".into(),
                        "value".into(),
                        "guid".into(),
                        name.clone(),
                    ],
                    None,
                    &[],
                )?)?;
                if actual_guid.trim() != guid {
                    return Err("another identity of the imported pool".into());
                }
                let datasets = zfs_datasets(&zfs)?;
                mount_imported(name, &journals, &datasets, |dataset| {
                    success(run(&zfs, &["mount".into(), dataset.into()], None, &locks)?).map(|_| ())
                })
            })();
            return outcome.map_err(|e| {
                crate::refusal::reword(&e, |e| format!("The pool stays imported after import -N; mounting did not finish: {e}"))
            });
        }
        zfs_namespace_command(command, &journals, &zfs)?;
        let paths: Vec<&str> = match command {
            ZpoolCreate { vdevs, .. } => vdevs
                .iter()
                .flat_map(|v| v.devices.iter().map(String::as_str))
                .collect(),
            ZpoolAdd { vdev, .. } => vdev.devices.iter().map(String::as_str).collect(),
            ZpoolAttach { device, .. } => vec![device],
            ZpoolReplace { new, .. } => vec![new],
            _ => Vec::new(),
        };
        if !paths.is_empty() {
            let devices = inventory()?;
            for path in paths {
                zfs_disk_guard(&journals, &physical_device(path, &devices)?)?;
            }
        }
        success(run(
            &resolved.program,
            &resolved.args,
            if payload.is_empty() {
                None
            } else {
                Some(payload)
            },
            &locks,
        )?)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) mod tests {
        use super::*;
        use std::os::unix::fs::{symlink, PermissionsExt};

        // Fork zachowuje cudze deskryptory CLOEXEC aż do exec, więc nie może nakładać się na pomiar drop/reopen.
        pub(crate) static FORK_REOPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());

        struct Temp(PathBuf);
        impl Temp {
            fn new() -> Self {
                let path = std::env::temp_dir().join(format!(
                    "tentanas-elastic-test-{}-{}",
                    std::process::id(),
                    NEXT_FILE.fetch_add(1, Ordering::Relaxed)
                ));
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&path)
                    .expect("prywatny katalog");
                Self(path)
            }
        }
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        fn spec() -> ElasticCreateSpec {
            ElasticCreateSpec {
                array_id: "11111111-1111-4111-8111-111111111111".into(),
                operation_id: "22222222-2222-4222-8222-222222222222".into(),
                owner: ElasticOwner {
                    org_id: "org".into(),
                    addon_id: "nas".into(),
                },
                name: "media".into(),
                filesystem: ElasticFilesystem::Ext4,
                data: vec![ElasticDiskSpec {
                    disk_id: "serial:test".into(),
                    serial: Some("test".into()),
                    wwn: None,
                    bytes: 32 << 30,
                    expected_uuid: "33333333-3333-4333-8333-333333333333".into(),
                }],
                cache: None,
                parity: Vec::new(),
            }
        }

        fn cache_disk() -> ElasticDiskSpec {
            ElasticDiskSpec {
                disk_id: "serial:cache".into(),
                serial: Some("cache".into()),
                wwn: None,
                bytes: 16 << 30,
                expected_uuid: "66666666-6666-4666-8666-666666666666".into(),
            }
        }

        fn boot() -> String {
            "44444444-4444-4444-8444-444444444444".into()
        }

        fn legacy_journal(root: &Root) -> Journal {
            legacy_journal_of(root, &spec(), "prepared", serde_json::json!([]), serde_json::Value::Null)
        }

        /// A schema-1 journal of any spec, written the way a node from before
        /// the private topology wrote one.
        ///
        /// It exists so the lifecycle refusals can be reached with no worker:
        /// a schema-2 journal carries a private topology, and every operation
        /// on one demands a confirmed publication before it looks at anything
        /// else - which is the first refusal and would hide all the others.
        fn legacy_journal_of(
            root: &Root,
            spec: &ElasticCreateSpec,
            stage: &str,
            formatted: serde_json::Value,
            sync_completed_at: serde_json::Value,
        ) -> Journal {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "schema": 1, "spec": spec, "stage": stage, "formatted": formatted,
                "pending": null, "boot_id": boot(), "sync_completed_at": sync_completed_at,
                "detail": null, "last_run": null
            }))
            .expect("publiczny historyczny format");
            atomic_write(
                &root.path.join(format!("{}.json", spec.array_id)),
                &bytes,
                root.uid,
            )
            .expect("historyczny journal");
            root.load(&spec.array_id).expect("odczyt schema 1")
        }

        // ----- clearing a disk -------------------------------------------------

        fn wipe_facts() -> WipeFacts {
            WipeFacts {
                device: "/dev/sdc".into(),
                holders: Vec::new(),
                host_mounts: Vec::new(),
                swap: false,
                signatures: vec![WipedSignature {
                    kind: "xfs".into(),
                    offset: "0x0".into(),
                    label: Some("d3".into()),
                    uuid: Some("33333333-3333-4333-8333-333333333333".into()),
                }],
                claim: None,
                acknowledged: None,
                exclusive: Ok(()),
            }
        }

        fn refusal(facts: &WipeFacts) -> String {
            match wipe_verdict(facts) {
                WipeVerdict::Refuse(reason) => reason,
                WipeVerdict::Erase { .. } => panic!("czyszczenie miało zostać odrzucone"),
            }
        }

        /// THE GATE. The exclusive open is the LAST decision, and no
        /// combination of otherwise-clean facts can reach the erase past it.
        ///
        /// The kernel's EBUSY cannot be provoked in a unit test without a real
        /// mounted block device, so the gate is a pure decision over the
        /// injected open result: `exclusive_open_refusal` classifies the errno
        /// (tested below) and `wipe_verdict` honours the verdict. The real
        /// path has no other route to the erase - `guarded_wipe` assigns
        /// `facts.exclusive` from `open_exclusive` and calls `wipe_verdict`
        /// immediately after.
        #[test]
        fn the_exclusive_open_is_the_last_gate_and_its_refusal_is_final() {
            let busy = exclusive_open_refusal("/dev/sdc", Some(libc::EBUSY))
                .expect_err("EBUSY jest odmową");
            let facts = WipeFacts { exclusive: Err(busy.clone()), ..wipe_facts() };
            assert_eq!(refusal(&facts), busy, "odmowa jądra jest odpowiedzią, nie ostrzeżeniem");

            // Every other fact clean, an acknowledged journal released - still
            // refused, and refused with the KERNEL's reason rather than any
            // earlier one.
            let acknowledged = WipeFacts {
                claim: Some(WipeClaim {
                    array_id: spec().array_id.clone(),
                    name: "media".into(),
                    serving: Some(false),
                }),
                acknowledged: Some("media".into()),
                exclusive: Err(busy.clone()),
                ..wipe_facts()
            };
            assert_eq!(refusal(&acknowledged), busy, "potwierdzenie nie omija jądra");

            // And an EARLIER cause still wins, so the gate is last and not
            // merely present: the admin gets the legible reason when there is
            // one.
            let also_mounted = WipeFacts {
                host_mounts: vec!["/srv".into()], ..acknowledged
            };
            assert!(refusal(&also_mounted).contains("/srv"), "czytelna przyczyna ma pierwszeństwo");
        }

        fn anchor_fixture() -> Anchor {
            Anchor {
                boot_id: boot(),
                pid: 42,
                start_ticks: 100,
                mount_ns_inode: 1000,
                exe_device: 1,
                exe_inode: 2000,
                exe_sha256: "a".repeat(64),
                union_device: 99,
                union_source: "data/d1".into(),
            }
        }

        fn snap_spec() -> ElasticSpec {
            ElasticSpec {
                name: "media".into(),
                filesystem: "xfs".into(),
                data: vec![Branch {
                    disk: "d1".into(),
                    device: "/dev/vdb".into(),
                }],
                cache: vec![],
                parity: vec![ParityDisk {
                    index: 1,
                    disk: "p1".into(),
                    device: "/dev/vdc".into(),
                }],
                mergerfs: MergerfsOptions::default(),
                snapraid: SnapraidOptions::default(),
            }
        }

        fn log_text(command: &str, body: &str) -> String {
            format!(
                "command:{command}\nconf:file:{}\nblocksize:262144\nmode:par1\n{body}",
                snap_spec().config_path()
            )
        }

        fn scan_text(changed: bool) -> String {
            format!(
                "summary:equal:0\nsummary:added:{}\nsummary:removed:0\nsummary:updated:0\nsummary:moved:0\nsummary:copied:0\nsummary:restored:0\nsummary:exit:{}\n",
                u8::from(changed),
                if changed { "diff" } else { "equal" }
            )
        }

        // Repairs as snapraid 13.0-1 logged them on rig11 (2026-09-17), against
        // scratch arrays under `/home/critix/snapraid-fix-probe` (deleted
        // afterwards). Kept verbatim from `selftest:` on, except for the run's
        // own header - `log_text` supplies `command`, `conf:file`, `blocksize`
        // and `mode` for the fixture array, and each test writes the `argv:`
        // lines of the invocation it claims - and, in the two long runs, the
        // repeated per-block tags cut to the first six.

        /// An older helper wrote the announcing phase as `holding`. A journal it
        /// left there loads, and the node's claims still read every array.
        #[test]
        fn a_journal_an_older_helper_left_in_holding_still_loads() {
            let dir = Temp::new();
            let root = Root::open(&dir.0, unsafe { libc::geteuid() }).expect("root");
            let mut journal = ready_service_journal(&root);
            journal.stage = ElasticStage::NeedsAttention;
            journal.private.as_mut().unwrap().service = Some(ElasticServiceState {
                mode: ElasticServiceMode::Hold,
                operation_id: "66666666-6666-4666-8666-666666666666".into(),
                pending: true,
            });
            journal.transfer = Some(transfer_fixture("66666666-6666-4666-8666-666666666666", ElasticMoverPhase::Announced, true));
            let bytes = serde_json::to_string(&journal).expect("json");
            assert!(bytes.contains("\"phase\":\"announced\""));
            let legacy = bytes.replace("\"phase\":\"announced\"", "\"phase\":\"holding\"");
            atomic_write(&dir.0.join(format!("{}.json", spec().array_id)), legacy.as_bytes(), root.uid).expect("zapis");
            let loaded = root.load(&spec().array_id).expect("the legacy phase loads");
            assert_eq!(loaded.transfer.expect("transfer").phase, ElasticMoverPhase::Announced);
            assert_eq!(root.claims().expect("lista").complete().expect("lista").len(), 1);
        }

        #[test]
        fn journals_refuse_symlinks_hardlinks_modes_and_corrupt_json() {
            for kind in ["symlink", "hardlink", "mode", "json"] {
                let dir = Temp::new();
                let root = Root::open(&dir.0, unsafe { libc::geteuid() }).expect("root");
                root.reserve(&spec(), boot(), || Ok(())).expect("reserve");
                let path = dir.0.join(format!("{}.json", spec().array_id));
                match kind {
                    "symlink" => {
                        std::fs::rename(&path, dir.0.join("original")).expect("move");
                        symlink(dir.0.join("original"), &path).expect("symlink");
                    }
                    "hardlink" => std::fs::hard_link(&path, dir.0.join("other")).expect("hardlink"),
                    "mode" => {
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                            .expect("mode")
                    }
                    _ => std::fs::write(&path, b"{").expect("corrupt"),
                }
                assert!(root.claims().expect("lista").complete().is_err(), "{kind}");
            }
        }

        // ----- adding a data disk: resume, sync verdict, undo ------------------

        #[test]
        fn legacy_journal_load_is_byte_stable_and_topology_cannot_change() {
            let _isolation = FORK_REOPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let dir = Temp::new();
            let uid = unsafe { libc::geteuid() };
            let root = Root::open(&dir.0, uid).expect("root");
            let mut journal = legacy_journal(&root);
            let path = dir.0.join(format!("{}.json", journal.spec.array_id));
            let before = std::fs::read(&path).expect("schema 1");
            drop(root);
            let root = Root::open(&dir.0, uid).expect("reopen");
            let stored = root
                .load(&journal.spec.array_id)
                .expect("publiczny journal");
            assert_eq!(stored.schema, 1);
            assert!(stored.private.is_none());
            assert_eq!(std::fs::read(&path).expect("po odczycie"), before);
            journal.schema = 2;
            journal.private = Some(PrivateTopology {
                anchor: None,
                published: false,
                service: None,
            });
            assert_eq!(
                root.save(&journal).expect_err("bez adopcji"),
                "change of the durable Elastic topology"
            );
            assert_eq!(std::fs::read(&path).expect("po odmowie"), before);
            assert!(root
                .reserve(&spec(), boot(), || panic!("ponowny Create"))
                .is_err());
            let mut other = spec();
            other.array_id = "88888888-8888-4888-8888-888888888888".into();
            other.name = "other".into();
            assert!(claims_guard(&root.claims().expect("obie topologie").complete().expect("obie topologie"), &other).is_err());
        }

        fn ready_service_journal(root: &Root) -> Journal {
            let mut journal = root.reserve(&spec(), boot(), || Ok(())).expect("reserve");
            journal.formatted = vec![ElasticRole::Data(1)];
            journal.stage = ElasticStage::Ready;
            journal.private.as_mut().unwrap().anchor = Some(anchor_fixture());
            journal.private.as_mut().unwrap().published = true;
            journal.transfer = None;
            root.save(&journal).expect("ready");
            journal
        }

        fn transfer_fixture(operation_id: &str, phase: ElasticMoverPhase, coupled_sync: bool) -> TransferJournal {
            TransferJournal {
                operation_id: operation_id.into(),
                resume_operation_id: "77777777-7777-4777-8777-777777777777".into(),
                started_at: "2026-01-01T00:00:00Z".into(),
                finished_at: None,
                rules: MoverRules::default(),
                coupled_sync,
                coupled_sync_result: None,
                sync_attempt: 0,
                phase,
                target: None,
                sequence: 0,
                current: None,
                current_failed: None,
                moved_files: 0,
                moved_bytes: 0,
                skipped_files: 0,
                skipped_bytes: 0,
                refused_files: 0,
                issues: Vec::new(),
                walked: false,
                detail: None,
                evicted: 0,
            }
        }

        /// Writes a crafted journal state directly, the way a crash leaves one:
        /// the load-time validation applies, the save-time transition check not.
        fn seed(root: &Root, journal: &Journal) {
            validate_topology(journal).expect("spójny stan testowy");
            atomic_write(
                &root.path.join(format!("{}.json", journal.spec.array_id)),
                &serde_json::to_vec(journal).expect("json"),
                root.uid,
            )
            .expect("zapis testowy");
            root.load(&journal.spec.array_id).expect("stan testowy czytelny");
        }

        const MOVER_OPERATION: &str = "a1a1a1a1-a1a1-4a1a-8a1a-a1a1a1a1a1a1";
        const MOVER_RESUME: &str = "b2b2b2b2-b2b2-4b2b-8b2b-b2b2b2b2b2b2";
        const NEXT_OPERATION: &str = "d4d4d4d4-d4d4-4d4d-8d4d-d4d4d4d4d4d4";
        const NEXT_RESUME: &str = "e5e5e5e5-e5e5-4e5e-8e5e-e5e5e5e5e5e5";

        /// Private cache and data directories standing in for mounted branches,
        /// next to a real `Root` whose array has a cache and, usually, parity.
        struct MoverBench {
            dir: Temp,
            cache: PathBuf,
            data: Vec<PathBuf>,
            spec: ElasticCreateSpec,
        }

        impl MoverBench {
            fn env<'a>(
                &self,
                space: &'a dyn Fn(&Path) -> Result<(u64, u64), String>,
                open: &'a dyn Fn(u32) -> Result<BTreeSet<(u64, u64)>, String>,
            ) -> MoverEnv<'a> {
                self.env_at(space, open, &boot())
            }

            fn env_at<'a>(
                &self,
                space: &'a dyn Fn(&Path) -> Result<(u64, u64), String>,
                open: &'a dyn Fn(u32) -> Result<BTreeSet<(u64, u64)>, String>,
                boot_id: &str,
            ) -> MoverEnv<'a> {
                MoverEnv {
                    cache: self.cache.clone(),
                    data: self
                        .data
                        .iter()
                        .zip(&self.spec.data)
                        .enumerate()
                        .map(|(index, (path, disk))| MoverTarget {
                            disk: format!("d{}", index + 1),
                            disk_id: disk.disk_id.clone(),
                            path: path.clone(),
                        })
                        .collect(),
                    min_free_bytes: 20 << 30,
                    space,
                    open_files: open,
                    now_ns: now_ns().expect("czas"),
                    boot_id: boot_id.into(),
                }
            }
        }

        fn mover_bench(data_disks: usize) -> (MoverBench, Root, Journal) {
            mover_bench_with(data_disks, true)
        }

        fn mover_bench_with(data_disks: usize, parity: bool) -> (MoverBench, Root, Journal) {
            let dir = Temp::new();
            let mut spec = spec();
            spec.cache = Some(cache_disk());
            if data_disks > 1 {
                spec.data.push(ElasticDiskSpec {
                    disk_id: "serial:data2".into(),
                    serial: Some("data2".into()),
                    wwn: None,
                    bytes: 32 << 30,
                    expected_uuid: "dededede-dede-4ede-8ede-dededededede".into(),
                });
            }
            if parity {
                spec.parity.push(ElasticDiskSpec {
                    disk_id: "serial:parity".into(),
                    serial: Some("parity".into()),
                    wwn: None,
                    bytes: 32 << 30,
                    expected_uuid: "99999999-9999-4999-8999-999999999999".into(),
                });
            }
            let root = Root::open(&dir.0.join("root"), unsafe { libc::geteuid() }).expect("root");
            let mut journal = root.reserve(&spec, boot(), || Ok(())).expect("reserve");
            journal.formatted = roles(&spec);
            journal.stage = ElasticStage::Ready;
            if parity {
                journal.sync_completed_at = Some("2026-09-08T11:00:00Z".into());
            }
            let private = journal.private.as_mut().expect("private");
            private.anchor = Some(anchor_fixture());
            private.published = true;
            root.save(&journal).expect("ready");
            let cache = dir.0.join("cache");
            std::fs::create_dir(&cache).expect("cache");
            let data = (1..=data_disks)
                .map(|index| {
                    let path = dir.0.join(format!("d{index}"));
                    std::fs::create_dir(&path).expect("data");
                    path
                })
                .collect();
            (MoverBench { dir, cache, data, spec }, root, journal)
        }

        fn write_aged(path: &Path, bytes: &[u8], age_secs: u64) {
            std::fs::create_dir_all(path.parent().expect("rodzic")).expect("katalog");
            std::fs::write(path, bytes).expect("plik");
            File::options()
                .write(true)
                .open(path)
                .expect("plik")
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs))
                .expect("mtime");
        }

        fn set_user_xattr(path: &Path, name: &str, value: &[u8]) {
            let path = CString::new(path.as_os_str().as_encoded_bytes()).expect("ścieżka");
            let name = CString::new(name).expect("nazwa");
            assert_eq!(
                unsafe {
                    libc::setxattr(path.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0)
                },
                0,
                "{}",
                std::io::Error::last_os_error()
            );
        }

        /// Relative paths of every non-directory entry below `root`, sorted.
        fn tree(root: &Path) -> Vec<String> {
            let mut files = Vec::new();
            let mut pending = vec![(root.to_path_buf(), String::new())];
            while let Some((directory, prefix)) = pending.pop() {
                for entry in std::fs::read_dir(&directory).expect("katalog") {
                    let entry = entry.expect("wpis");
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let relative = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                    if entry.file_type().expect("typ").is_dir() {
                        pending.push((entry.path(), relative));
                    } else {
                        files.push(relative);
                    }
                }
            }
            files.sort();
            files
        }

        fn roomy(_: &Path) -> Result<(u64, u64), String> {
            Ok((100 << 30, 60 << 30))
        }

        fn nothing_open(_: u32) -> Result<BTreeSet<(u64, u64)>, String> {
            Ok(BTreeSet::new())
        }

        fn move_everything_aged() -> MoverRules {
            MoverRules {
                min_age_secs: 3600,
                min_free_pct: 100,
                pinned_folders: Vec::new(),
                eager_folders: Vec::new(),
                skip_open_files: true,
            }
        }

        fn mover_request<'a>(rules: &'a MoverRules, array_lock: &'a File) -> MoverRequest<'a> {
            MoverRequest {
                operation_id: MOVER_OPERATION,
                resume_operation_id: MOVER_RESUME,
                rules,
                coupled_sync: true,
                array_lock,
            }
        }

        /// One shared stand-in `snapraid` for the whole test binary, written
        /// once: rewriting an executable per test would race exec with other
        /// test threads' forks (ETXTBSY). Each test steers it through its own
        /// control files, passed as the first argument after `-l <log>`.
        const FAKE_SNAPRAID: &str = "#!/bin/sh\n\
            control=\"$3\"\n\
            n=$(cat \"$control.attempts\" 2>/dev/null || echo 0)\n\
            n=$((n + 1))\n\
            echo \"$n\" > \"$control.attempts\"\n\
            if [ -f \"$control.before\" ]; then . \"$control.before\"; fi\n\
            code=$(sed -n \"${n}p\" \"$control.codes\")\n\
            cat \"$control.log\" > \"$2\"\n\
            if [ -f \"$control.stdout\" ]; then cat \"$control.stdout\"; else echo 'Nothing to do'; fi\n\
            exit \"${code:-1}\"\n";

        fn fake_snapraid_program() -> &'static Path {
            static PROGRAM: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
            PROGRAM.get_or_init(|| {
                let dir = std::env::temp_dir().join(format!("tentanas-fake-snapraid-{}", std::process::id()));
                std::fs::create_dir_all(&dir).expect("katalog");
                let program = dir.join("snapraid");
                std::fs::write(&program, FAKE_SNAPRAID).expect("skrypt");
                std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).expect("mode");
                program
            })
        }

        /// The control files of one test's SnapRAID: attempt N exits with
        /// `codes[N - 1]` after writing a log `capture_snapraid` parses.
        #[derive(Clone)]
        struct FakeSnapraid {
            control: PathBuf,
        }

        impl FakeSnapraid {
            fn new(dir: &Path, codes: &[i32]) -> Self {
                let snapraid = Self {
                    control: dir.join(format!("snapraid-{}", NEXT_FILE.fetch_add(1, Ordering::Relaxed))),
                };
                let codes: String = codes.iter().map(|code| format!("{code}\n")).collect();
                std::fs::write(snapraid.part("codes"), codes).expect("kody");
                let body = scan_text(false)
                    + "msg:status: Nothing to do\nsummary:error_file:0\nsummary:error_io:0\nsummary:error_data:0\nsummary:exit:ok\n";
                std::fs::write(snapraid.part("log"), log_text("sync", &body)).expect("log");
                snapraid
            }

            fn part(&self, name: &str) -> PathBuf {
                PathBuf::from(format!("{}.{name}", self.control.display()))
            }
        }

        /// The lowest level below `execute_steps`: devices, mount table, mount
        /// calls and the private mergerfs of one namespace. Every pending
        /// intent, save and mode decision above it runs for real.
        struct FakeSteps {
            devices: Vec<Device>,
            mounted: BTreeSet<String>,
            union: bool,
            boot: String,
            fail_mount: Option<String>,
            /// Whether a private worker hosts the union.
            worker: bool,
            log: Vec<String>,
            published: usize,
            /// Branch specs the executor appended to the live union, in order.
            branches: Vec<String>,
            /// The array the namespace serves: names the live union's branches.
            name: String,
            /// Data branches the live union served before any append; `None`
            /// accepts a union check of any shape.
            union_data: Option<usize>,
            /// The disk may be formatted: `clean_device` and mkfs succeed.
            format: bool,
            /// SnapRAID as a real process over its control files.
            snapraid: Option<FakeSnapraid>,
            /// What `wipefs --no-act` reports on every device.
            signatures: Vec<WipedSignature>,
            /// What a branch directory holds.
            entries: Vec<String>,
            wiped: usize,
            /// No Sync has written parity yet.
            parity_empty: bool,
        }

        impl FakeSteps {
            /// A namespace after a boot: the array's disks, nothing mounted.
            fn fresh(spec: &ElasticCreateSpec, boot: &str) -> Self {
                let devices = spec
                    .data
                    .iter()
                    .chain(spec.cache.iter())
                    .chain(&spec.parity)
                    .enumerate()
                    .map(|(index, disk)| {
                        let letter = (b'b' + index as u8) as char;
                        Device {
                            path: format!("/dev/vd{letter}"),
                            kernel: format!("vd{letter}"),
                            bytes: disk.bytes,
                            wwn: disk.wwn.clone(),
                            serial: disk.serial.clone(),
                            major_minor: format!("252:{}", index * 16),
                            occupied: false,
                        }
                    })
                    .collect();
                FakeSteps {
                    devices,
                    mounted: BTreeSet::new(),
                    union: false,
                    boot: boot.into(),
                    fail_mount: None,
                    worker: true,
                    log: Vec::new(),
                    published: 0,
                    branches: Vec::new(),
                    name: spec.name.clone(),
                    union_data: None,
                    format: false,
                    snapraid: None,
                    signatures: Vec::new(),
                    entries: Vec::new(),
                    wiped: 0,
                    parity_empty: false,
                }
            }

            /// The running array's namespace: every branch and the union mounted.
            fn live(spec: &ElasticCreateSpec, boot: &str) -> Self {
                let mut steps = Self::fresh(spec, boot);
                steps.mounted = roles(spec).into_iter().map(|role| mount_path(spec, role)).collect();
                steps.union = true;
                steps
            }
        }

        impl StepSystem for FakeSteps {
            fn device(&mut self, disk: &ElasticDiskSpec) -> Result<Device, String> {
                self.devices
                    .iter()
                    .find(|device| device.serial == disk.serial)
                    .cloned()
                    .ok_or_else(|| "brak urządzenia macierzy".into())
            }

            fn filesystem_matches(&mut self, _: &ElasticCreateSpec, _: ElasticRole, _: &Device) -> Result<(), String> {
                Ok(())
            }

            fn branch_mounted(&mut self, spec: &ElasticCreateSpec, role: ElasticRole, _: &Device) -> Result<bool, String> {
                Ok(self.mounted.contains(&mount_path(spec, role)))
            }

            fn union_mounted(&mut self, spec: &ElasticSpec) -> Result<bool, String> {
                Ok(self.union
                    && self
                        .union_data
                        .is_none_or(|data| data + self.branches.len() == spec.data.len()))
            }

            fn directory_empty(&mut self, _: &str) -> Result<bool, String> {
                Ok(true)
            }

            fn make_directory(&mut self, path: &str, _: u32) -> Result<(), String> {
                self.log.push(format!("mkdir {path}"));
                Ok(())
            }

            fn clean_device(&mut self, _: &Device) -> Result<(), String> {
                if self.format && self.signatures.is_empty() {
                    return Ok(());
                }
                if self.format {
                    return Err("urządzenie zawiera podpis danych".into());
                }
                Err("test nie formatuje".into())
            }

            fn mount(&mut self, _: &str, _: &[String], _: &Device, mountpoint: &str, _: &[RawFd]) -> Result<(), String> {
                self.log.push(format!("mount {mountpoint}"));
                if self.fail_mount.as_deref() == Some(mountpoint) {
                    return Err("mount: Input/output error".into());
                }
                self.mounted.insert(mountpoint.into());
                Ok(())
            }

            fn run_tool(&mut self, program: &Path, args: &[String], _: &[RawFd]) -> Result<(), String> {
                if self.format && program.to_string_lossy().contains("mkfs") {
                    self.log.push(format!("mkfs {}", args.last().cloned().unwrap_or_default()));
                    return Ok(());
                }
                Err(format!("nieoczekiwane narzędzie {}", program.display()))
            }

            fn run_snapraid(
                &mut self,
                root: &Root,
                array_lock: &File,
                directory: &Path,
                label: &str,
                _: &Path,
                args: &[String],
            ) -> Result<(Option<i32>, Result<SnapraidLog, String>), String> {
                let snapraid = self.snapraid.clone().ok_or("test nie uruchamia SnapRAID")?;
                self.log.push(format!("snapraid {label}"));
                let mut argv = vec![snapraid.control.display().to_string()];
                argv.extend_from_slice(args);
                capture_snapraid(
                    root,
                    array_lock,
                    directory,
                    label,
                    fake_snapraid_program().to_str().expect("program"),
                    &argv,
                )
            }

            fn write_file(&mut self, path: &str, _: &str, _: u32) -> Result<(), String> {
                self.log.push(format!("write {path}"));
                Ok(())
            }

            fn add_branch(&mut self, union: &str, branch: &str) -> Result<(), String> {
                if !self.union {
                    return Err("brak żywej unii".into());
                }
                self.log.push(format!("addbranch {union} {branch}"));
                self.branches.push(branch.into());
                Ok(())
            }

            fn union_branches(&mut self, _: &str) -> Result<Option<Vec<String>>, String> {
                if !self.union {
                    return Ok(None);
                }
                let before = self.union_data.ok_or("kształt unii nieznany")?;
                Ok(Some(
                    (1..=before)
                        .map(|slot| format!("{}=NC", data_branch_path(&self.name, &data_branch_name(slot))))
                        .chain(self.branches.iter().cloned())
                        .collect(),
                ))
            }

            fn directory_entries(&mut self, _: &str) -> Result<Vec<String>, String> {
                Ok(self.entries.clone())
            }

            fn unmount(&mut self, mountpoint: &str) -> Result<(), String> {
                self.log.push(format!("umount {mountpoint}"));
                self.mounted.remove(mountpoint);
                Ok(())
            }

            fn signatures(&mut self, _: &Device) -> Result<Vec<WipedSignature>, String> {
                Ok(self.signatures.clone())
            }

            fn parity_empty(&mut self, _: &ElasticSpec) -> Result<bool, String> {
                Ok(self.parity_empty)
            }

            fn wipe(&mut self, device: &Device) -> Result<(), String> {
                self.log.push(format!("wipefs {}", device.path));
                self.signatures.clear();
                self.wiped += 1;
                Ok(())
            }

            fn has_worker(&self) -> bool {
                self.worker
            }

            /// The fake system never settles anything itself: the test that
            /// drives `mount_then_settle` passes its own settle closure.
            fn settle_host(&mut self) -> Option<&mut dyn MoverHost> {
                None
            }

            fn start_mergerfs(&mut self, _: &Path, _: &[String], _: &File) -> Result<Anchor, String> {
                self.log.push("mergerfs".into());
                self.union = true;
                Ok(Anchor { boot_id: self.boot.clone(), pid: 4242, ..anchor_fixture() })
            }

            fn publish(&mut self, _: &Anchor) -> Result<(), String> {
                self.published += 1;
                Ok(())
            }

        }

        /// The mover's host over fakes: the step system above, the branch
        /// check on its mount table and SnapRAID as a real process.
        struct TestHost<'a> {
            steps: FakeSteps,
            snapraid: FakeSnapraid,
            prepare_error: Option<String>,
            guard_error: Option<String>,
            on_checkpoint: Box<dyn FnMut(&TransferFile) -> Result<(), String> + 'a>,
        }

        impl<'a> TestHost<'a> {
            fn new(bench: &MoverBench, snapraid: &FakeSnapraid) -> Self {
                TestHost {
                    steps: FakeSteps::live(&bench.spec, &boot()),
                    snapraid: snapraid.clone(),
                    prepare_error: None,
                    guard_error: None,
                    on_checkpoint: Box::new(|_| Ok(())),
                }
            }

            fn with_checkpoint(mut self, hook: impl FnMut(&TransferFile) -> Result<(), String> + 'a) -> Self {
                self.on_checkpoint = Box::new(hook);
                self
            }
        }

        impl MoverHost for TestHost<'_> {
            fn verify_branches(&mut self, journal: &Journal) -> Result<(), String> {
                for role in roles(&journal.spec) {
                    if matches!(role, ElasticRole::Parity(_)) {
                        continue;
                    }
                    if !self.steps.mounted.contains(&mount_path(&journal.spec, role)) {
                        return Err("the mover needs the array's branches mounted".into());
                    }
                }
                Ok(())
            }

            fn prepare_sync(&mut self, _: &Root, _: &Journal) -> Result<(ElasticSpec, String, Vec<String>), String> {
                if let Some(error) = &self.prepare_error {
                    return Err(error.clone());
                }
                let spec = snap_spec();
                let mut args = vec![self.snapraid.control.display().to_string()];
                args.extend(snapraid_args(&spec, &SnapraidAction::Sync).map_err(|e| e.to_string())?);
                Ok((spec, fake_snapraid_program().display().to_string(), args))
            }

            fn sync_guard(&mut self, _: &Root, _: &Journal) -> Result<bool, String> {
                match &self.guard_error {
                    Some(error) => Err(error.clone()),
                    None => Ok(false),
                }
            }

            fn checkpoint(&mut self, record: &TransferFile) -> Result<(), String> {
                (self.on_checkpoint)(record)
            }
        }

        /// Runs until the first file record of `source` reaches `phase`, then
        /// stops the run there (a failed checkpoint, not a failed syscall).
        fn stop_at(source: &'static str, phase: TransferFilePhase) -> impl FnMut(&TransferFile) -> Result<(), String> {
            let mut stopped = false;
            move |record| {
                if record.source == source && record.phase == phase && !stopped {
                    stopped = true;
                    return Err("przerwanie testowe".into());
                }
                Ok(())
            }
        }

        /// The product never restarts an operation: the NEXT run finishes or
        /// reverses the record an interruption left, closes that run, and moves
        /// on. Whatever phase the record reached, exactly one copy of the file
        /// ends under its path.
        #[test]
        fn the_next_run_settles_an_interrupted_record_at_every_phase() {
            let _isolation = FORK_REOPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            for stop in [
                TransferFilePhase::CopyIntent,
                TransferFilePhase::CopyConfirmed,
                TransferFilePhase::RenameIntent,
                TransferFilePhase::RenameConfirmed,
                TransferFilePhase::QuarantineIntent,
                TransferFilePhase::QuarantineConfirmed,
                TransferFilePhase::UnlinkIntent,
                TransferFilePhase::UnlinkConfirmed,
                TransferFilePhase::Done,
            ] {
              // Without parity there is no Sync to put the array back to
              // Ready: the stopped run must not have taken it away.
              for parity in [true, false] {
                let (bench, root, mut journal) = mover_bench_with(1, parity);
                write_aged(&bench.cache.join("a.bin"), b"first", 9000);
                let rules = move_everything_aged();
                let array_lock = root.array_lock(&bench.spec.array_id).expect("lock");
                let snapraid = FakeSnapraid::new(&bench.dir.0, &[0]);
                run_mover(
                    &root,
                    &mut journal,
                    &mover_request(&rules, &array_lock),
                    &bench.env(&roomy, &nothing_open),
                    &mut TestHost::new(&bench, &snapraid).with_checkpoint(stop_at("a.bin", stop)),
                )
                .expect_err("przerwany mover");
                let next = MoverRequest {
                    operation_id: NEXT_OPERATION,
                    resume_operation_id: NEXT_RESUME,
                    ..mover_request(&rules, &array_lock)
                };
                run_mover(&root, &mut journal, &next, &bench.env(&roomy, &nothing_open), &mut TestHost::new(&bench, &snapraid))
                    .unwrap_or_else(|error| panic!("{stop:?}: {error}"));
                let on_cache = bench.cache.join("a.bin").exists();
                let on_data = bench.data[0].join("a.bin").exists();
                assert!(!on_cache && on_data, "{stop:?}: the next run moved it");
                assert_eq!(std::fs::read(bench.data[0].join("a.bin")).expect("plik"), b"first");
                assert!(tree(&bench.cache).is_empty() && tree(&bench.data[0]) == vec!["a.bin"], "{stop:?}: nothing left behind");
                let transfer = journal.transfer.clone().expect("transfer");
                assert_eq!((transfer.operation_id.as_str(), transfer.phase), (NEXT_OPERATION, ElasticMoverPhase::Complete));
                assert!(journal.stuck.is_empty(), "{stop:?}");
                assert_eq!(journal.stage, ElasticStage::Ready, "{stop:?} parity={parity}");
              }
            }
        }

        #[test]
        fn mover_refuses_a_file_whose_target_parent_is_a_symlink() {
            let _isolation = FORK_REOPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let (bench, root, mut journal) = mover_bench(1);
            write_aged(&bench.cache.join("nested/x.bin"), b"nested", 9000);
            write_aged(&bench.cache.join("plain.bin"), b"plain", 9000);
            let outside = bench.dir.0.join("outside");
            std::fs::create_dir(&outside).expect("outside");
            symlink(&outside, bench.data[0].join("nested")).expect("symlink");
            let rules = move_everything_aged();
            let array_lock = root.array_lock(&bench.spec.array_id).expect("lock");
            let snapraid = FakeSnapraid::new(&bench.dir.0, &[0]);
            run_mover(
                &root,
                &mut journal,
                &mover_request(&rules, &array_lock),
                &bench.env(&roomy, &nothing_open),
                &mut TestHost::new(&bench, &snapraid),
            )
            .expect("mover");
            assert_eq!(tree(&bench.data[0]), vec!["nested", "plain.bin"]);
            assert!(std::fs::symlink_metadata(bench.data[0].join("nested"))
                .expect("symlink")
                .file_type()
                .is_symlink());
            assert_eq!(std::fs::read_dir(&outside).expect("outside").count(), 0);
            assert_eq!(std::fs::read(bench.cache.join("nested/x.bin")).expect("źródło"), b"nested");
            let transfer = journal.transfer.clone().expect("transfer");
            assert_eq!(transfer.refused_files, 1);
            assert_eq!(transfer.issues[0].path, "nested/x.bin");
            assert!(
                transfer.issues[0].reason.starts_with("target directory nested"),
                "{}",
                transfer.issues[0].reason
            );
            assert_eq!(transfer.sequence, 1, "odmowa zapada przed rekordem w journalu");
        }

        /// The longest temporary name the validators admit for `operation_id`:
        /// the prefix they require plus the most digits they allow. Fixtures
        /// that must reach the bound take it from here, never from a literal.
        fn bound_temporary(operation_id: &str) -> String {
            format!(
                ".tentanas-transfer-{operation_id}-{}",
                "9".repeat(TEMPORARY_SEQUENCE_DIGITS)
            )
        }

        /// `count` stuck records with the skip set that must accompany them.
        fn stuck_seed(count: usize) -> (Vec<ElasticStuckRecord>, Vec<StuckPath>) {
            let records: Vec<ElasticStuckRecord> = (0..count).map(stuck_fixture).collect();
            let paths = records
                .iter()
                .map(|record| StuckPath {
                    path_sha256: record.path_sha256.clone(),
                    operation_id: record.operation_id.clone(),
                    temporary: None,
                })
                .collect();
            (records, paths)
        }

        fn stuck_fixture(index: usize) -> ElasticStuckRecord {
            let operation_id = format!("{:08x}-aaaa-4aaa-8aaa-aaaaaaaaaaaa", index + 1);
            let path = format!("stuck/{index}.bin");
            ElasticStuckRecord {
                temporary: Some(format!(".tentanas-transfer-{operation_id}-0")),
                operation_id,
                path_sha256: path_digest(&path),
                path,
                target: Some("d1".into()),
                source: ElasticFilePin { device: 1, inode: index as u64 + 1, size: Some(1), sha256: Some("b".repeat(64)) },
                temporary_copy: None,
                destination: None,
                reason: "rekord nierozwiązany: test".into(),
                skipped: false,
            }
        }

        /// A journal carrying everything validation lets it carry, with its
        /// in-flight record grown until only `spare` bytes are left. Reaching
        /// the limit needs the record: without one, every other field together
        /// stays far below it.
        fn near_limit_journal(root: &Root, cache: &Path, target: &Path, spare: usize) -> Journal {
            // The record is a real file's, so the state machine can act on it.
            let plan = || {
                let scanned = crate::elastic_transfer::scan_cache(cache, |_| false)
                    .expect("skan")
                    .into_iter()
                    .find_map(|entry| match entry {
                        ScanEntry::File(file) if file.path == "w.bin" => Some(file),
                        _ => None,
                    })
                    .expect("plik skanu");
                crate::elastic_transfer::plan_file(
                    cache,
                    target,
                    "w.bin",
                    (scanned.device, scanned.inode),
                    &format!(".tentanas-transfer-{MOVER_OPERATION}-1"),
                )
                .expect("rekord pliku")
            };
            std::fs::write(cache.join("w.bin"), b"w").expect("plik");
            set_user_xattr(&cache.join("w.bin"), "user.blob", b"x");
            let quoted = |count: usize| "\"".repeat(count);
            let disk = |index: usize| ElasticDiskSpec {
                disk_id: format!("serial:{index:02}{}", "d".repeat(100)),
                wwn: Some(format!("wwn-{index:02}{}", "w".repeat(100))),
                serial: Some(format!("serial-{index:02}{}", "s".repeat(100))),
                bytes: 32 << 40,
                expected_uuid: format!("{index:08x}-cccc-4ccc-8ccc-cccccccccccc"),
            };
            let mut spec = spec();
            // Its own array, so this fixture can stand beside another one
            // in the same root.
            spec.array_id = "abababab-abab-4aba-8aba-abababababab".into();
            spec.name = "media-heavy".into();
            spec.data = (1..=29).map(disk).collect();
            spec.cache = Some(disk(30));
            spec.parity = vec![disk(31), disk(32)];
            spec.validate().expect("najcięższa dopuszczalna specyfikacja");
            let mut journal = root.reserve(&spec, boot(), || Ok(())).expect("reserve");
            journal.formatted = roles(&spec);
            journal.stage = ElasticStage::NeedsAttention;
            let private = journal.private.as_mut().expect("private");
            private.anchor = Some(Anchor {
                union_source: "b".repeat(ANCHOR_SOURCE_BYTES - 2),
                ..anchor_fixture()
            });
            let worst_pin = ElasticFilePin {
                device: u64::MAX,
                inode: u64::MAX,
                size: Some(u64::MAX),
                sha256: Some("f".repeat(64)),
            };
            let (records, paths) = stuck_seed(STUCK_LIMIT);
            journal.stuck = records
                .iter()
                .map(|base| ElasticStuckRecord {
                    path: quoted(TRANSFER_TEXT_LIMIT),
                    temporary: Some(bound_temporary(&base.operation_id)),
                    source: worst_pin.clone(),
                    temporary_copy: Some(worst_pin.clone()),
                    destination: Some(worst_pin.clone()),
                    reason: "\\".repeat(TRANSFER_TEXT_LIMIT),
                    ..base.clone()
                })
                .collect();
            journal.stuck_paths = (0..STUCK_PATH_LIMIT)
                .map(|index| {
                    paths.get(index).cloned().unwrap_or_else(|| StuckPath {
                        path_sha256: path_digest(&format!("more/{index}.bin")),
                        operation_id: MOVER_RESUME.into(),
                        temporary: None,
                    })
                })
                .collect();
            journal.transfer = Some(TransferJournal {
                resume_operation_id: MOVER_RESUME.into(),
                rules: MoverRules {
                    pinned_folders: (0..128)
                        .map(|index| format!("{index:03}{}", quoted(8 * 1024 / 128 - 3)))
                        .collect(),
                    ..move_everything_aged()
                },
                target: Some("d1".into()),
                sequence: 1,
                current: Some(plan()),
                issues: (0..TRANSFER_ISSUE_LIMIT)
                    .map(|_| ElasticMoverIssue {
                        path: quoted(TRANSFER_TEXT_LIMIT),
                        kind: ElasticMoverIssueKind::Attention,
                        reason: "\\".repeat(TRANSFER_TEXT_LIMIT),
                    })
                    .collect(),
                detail: Some("krótko".into()),
                ..transfer_fixture(MOVER_OPERATION, ElasticMoverPhase::Moving, false)
            });
            let size = serde_json::to_vec(&journal).expect("json").len();
            let room = (JOURNAL_LIMIT as usize - size).saturating_sub(spare) / 2;
            set_user_xattr(&cache.join("w.bin"), "user.blob", &vec![b'x'; room]);
            journal.transfer.as_mut().expect("transfer").current = Some(plan());
            journal
        }

        /// A private cache and one data branch for a crafted record.
        fn record_dirs(dir: &Temp) -> (PathBuf, PathBuf) {
            let cache = dir.0.join("cache");
            let target = dir.0.join("d1");
            std::fs::create_dir(&cache).expect("cache");
            std::fs::create_dir(&target).expect("target");
            (cache, target)
        }

        #[test]
        fn save_never_writes_a_journal_that_load_would_refuse() {
            let dir = Temp::new();
            let root = Root::open(&dir.0, unsafe { libc::geteuid() }).expect("root");
            let journal = ready_service_journal(&root);
            let path = root.path.join(format!("{}.json", journal.spec.array_id));
            let before = std::fs::read(&path).expect("bytes");
            let mut oversized = journal.clone();
            oversized.detail = Some("x".repeat(JOURNAL_LIMIT as usize));
            assert_eq!(
                root.save(&oversized).expect_err("zbyt długi opis"),
                "array state description too long"
            );
            // And a journal whose every field is within its own bound, but
            // which together no longer fits.
            let (cache, target) = record_dirs(&dir);
            let mut heavy = near_limit_journal(&root, &cache, &target, 300);
            seed(&root, &heavy);
            heavy.detail = Some("x".repeat(TRANSFER_DETAIL_LIMIT));
            assert_eq!(
                root.save(&heavy).expect_err("zbyt duży journal"),
                "the journal would exceed its read limit"
            );
            let mut foreign_target = journal.clone();
            foreign_target.transfer = Some(TransferJournal {
                target: Some("d9".into()),
                ..transfer_fixture("66666666-6666-4666-8666-666666666666", ElasticMoverPhase::Announced, false)
            });
            assert!(root.save(&foreign_target).is_err());
            assert_eq!(std::fs::read(&path).expect("bytes"), before);
            root.load(&journal.spec.array_id).expect("poprzedni journal pozostaje czytelny");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> ElasticSpec {
        ElasticSpec {
            name: "media".to_string(),
            filesystem: "xfs".to_string(),
            data: vec![
                Branch {
                    disk: "sdg".to_string(),
                    device: "/dev/sdg".to_string(),
                },
                Branch {
                    disk: "sdh".to_string(),
                    device: "/dev/sdh".to_string(),
                },
            ],
            cache: vec![Branch {
                disk: "nvme2n1".to_string(),
                device: "/dev/nvme2n1".to_string(),
            }],
            parity: vec![ParityDisk {
                index: 1,
                disk: "sdj".to_string(),
                device: "/dev/sdj".to_string(),
            }],
            mergerfs: MergerfsOptions::default(),
            snapraid: SnapraidOptions::default(),
        }
    }

    fn tools() -> Tools {
        Tools::for_preview()
    }

    /// A device link is accepted, a partition and a traversal are not.
    #[test]
    fn only_whole_disks_and_stable_links_may_be_formatted() {
        assert!(validate_branch_device("/dev/sdg").is_ok());
        assert!(validate_branch_device("/dev/nvme2n1").is_ok());
        assert!(validate_branch_device("/dev/disk/by-id/ata-ST8000NM_ZR18AB3F").is_ok());
        assert!(validate_branch_device("/dev/sdg1").is_err());
        assert!(validate_branch_device("/dev/disk/by-id/../../sda").is_err());
        assert!(validate_branch_device("/dev/disk/by-id/a b").is_err());
        assert!(validate_branch_device("sdg").is_err());
    }

    /// The renderer is the only renderer, and it redacts.
    #[test]
    fn a_secret_file_is_never_rendered() {
        let steps = vec![ElasticStep::WriteFile {
            path: "/etc/tentanas/secret".to_string(),
            content: "swordfish".to_string(),
            secret: true,
        }];
        let text = render(&steps);
        assert!(!text.contains("swordfish"), "{text}");
        assert!(text.contains("***"), "{text}");
        // A non-secret file is shown in full, because the snapraid config is
        // the document an admin has to be able to read before it is written.
        let steps = plan_create(&spec(), &tools()).expect("plan");
        let text = render(&steps);
        assert!(text.contains("    parity /mnt/tentanas-branches/media/parity/1/"), "{text}");
    }
}
