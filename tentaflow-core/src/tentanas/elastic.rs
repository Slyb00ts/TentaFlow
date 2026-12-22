// =============================================================================
// File: tentanas/elastic.rs - the Elastic Array model (plan-02 §5.3): mergerfs
// over cache + data disks, SnapRAID parity over the data disks, and a mover
// that carries files from one to the other underneath a path that never
// changes.
//
// What lives here and what does not:
//   * here - the model, the layout refusals, the state/verdict function the
//     apply path filters on, the protection window, and when the mover is due;
//   * `tentanas_helper::elastic` - the privileged plan those decisions produce
//     (mkfs, mounts, the snapraid config, sync/scrub), rendered by one
//     function so the preview and the action cannot disagree;
//   * create/restore korzystają z transakcji NAS i journala helpera; odczyt
//     łączy trwałą intencję z aktualnym pomiarem bez zgadywania brakujących danych.
//
// THE THREE FACTS THAT SHAPE EVERY DECISION BELOW
//
// 1. ONE union, and the cache is inside it. mergerfs spans the cache disk AND
//    the data disks as branches of a single mount at `/mnt/<array>`. Shares
//    and folders name that path and nothing else, so the mover moves files
//    BETWEEN BRANCHES under it and no client ever sees a path change. Every
//    function here that touches paths goes through
//    `tentanas_helper::elastic`'s path helpers rather than building one, so
//    there is exactly one place that could get this wrong.
//
// 2. Parity is what the last `sync` saw. SnapRAID is not RAID: it protects
//    the state of the data disks at the moment of the last sync, it never
//    covers the cache at all, and a file the mover has just moved down is
//    outside parity until the next sync runs. That gap has a size in bytes,
//    it is the first thing n11 shows, and `protection` computes it.
//
// 3. Unknown is not zero. Every measured quantity is an `Option`, and a
//    verdict that would ACT on a missing measurement refuses instead. The
//    sharpest case is `BranchProbe::mounted`: reading `None` as "not mounted"
//    would mount a union over empty directories and send every client write to
//    the root filesystem - the §3.4 empty-share trap with the whole data path
//    behind it.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use super::refusal::{require, DiskWords, Refusal};
use super::{db as store, jobs, CodedText};
use crate::db::DbPool;
use crate::profiling::collectors::elevation::ElevationToken;
use anyhow::{anyhow, ensure, Result};
use std::sync::{Arc, Mutex, OnceLock};
use tentaflow_protocol::features::FeatureState;
use tentaflow_protocol::tentanas::{
    NasDisk, NasElasticArray, NasElasticBranch, NasElasticCapabilities, NasElasticFolder,
    NasElasticImportCandidate, NasElasticImportMember, NasElasticParity, NasElasticPendingAdd,
    NasElasticPlan, NasElasticProtection, NasElasticRefusal, NasHealthReason, NasMoverRun,
    NasMoverSettings, NasSchedule, NasSnapraidRun, NasSnapraidState,
};
use tentanas_helper::elastic::{
    cache_branch_path, config_path, data_branch_path, parity_file_path, parity_mount_path,
    union_path, Branch as SpecBranch, ElasticSpec, MergerfsOptions, MoverRules,
    ParityDisk as SpecParity, SnapraidOptions, Tools,
};
use tentanas_helper::elastic::{
    ElasticCacheAge, ElasticDissolveResult, ElasticMoverIssueKind, ElasticMoverPhase,
    ElasticMoverResult, ElasticMoverRun, ElasticSnapraidKind, ElasticSnapraidOutcome,
    ElasticSnapraidResult,
};
use tentanas_helper::elastic::{
    ElasticClaimsResult, ElasticConflict, ElasticCreateSpec, ElasticDiskSpec, ElasticJournalEntry,
    ElasticJournalsResult, ElasticOwner, ElasticResult, ElasticRole, ElasticServiceMode,
    ElasticStage, ElasticUnreadableJournal,
};
use tentanas_helper::HelperCommand;

/// The machine kind of §5.3, next to a ZFS pool's `zfs`. The SPEC fixes the
/// spelling: "Elastic Array" in prose, `elastic-array` on the wire, and never
/// the trademarked name of the product this resembles.
pub const KIND: &str = "elastic-array";

/// Environment feature ids of the two tools an array needs.
pub const MERGERFS_FEATURE_ID: &str = "mergerfs";
pub const SNAPRAID_FEATURE_ID: &str = "snapraid";

/// How long an automatic mover run waits before it may fire again, and how
/// often the node may probe an array's cache for aged files.
///
/// TWENTY MINUTES IS A JUDGEMENT, not a measurement. The trigger it guards is
/// "the cache fell below its minimum free space", and the failure mode without
/// a cooldown is real and cheap to reach: a cache full of files that are all
/// open, or all younger than the age rule, cannot be drained, so every tick
/// would see the same threshold crossed, start another mover job, and get the
/// same nothing - a job list full of no-ops hammering the disks. The direction
/// of the guess is what makes it acceptable: too long only delays a move the
/// scheduled run would make anyway, too short costs disk churn during exactly
/// the period the array is under pressure.
///
/// The age probe (`ElasticCacheAge`) is paced by the same interval: it walks
/// the whole cache and scans every process's descriptors, as root, and a file
/// that became old enough a few minutes ago loses nothing by waiting for the
/// next probe - it is on the cache either way.
pub const MOVER_RETRIGGER_COOLDOWN: Duration = Duration::from_secs(20 * 60);

/// How many age thresholds a file may wait on the cache before the node calls
/// the cache stuck (`cache_stuck_after_secs`).
///
/// A healthy automatic mover takes a file at most one probe interval plus one
/// cooldown after it becomes old enough, i.e. well inside two thresholds at the
/// default 2 h. Four leaves room for a long run and a failed coupled sync
/// without letting a genuinely stuck file go unreported past half a day.
pub const CACHE_STUCK_AGE_MULTIPLE: u64 = 4;

/// The window the card promises. n11 renders the row „Błędy parity (30 dni)"
/// and the wire carries this number beside the count, so the sum below and the
/// label the UI reads come from ONE place and can never drift apart.
pub const PARITY_ERRORS_WINDOW_DAYS: u32 = 30;

/// The most rows the parity window may return. The window itself is selected
/// BY DATE (`db::elastic_arrays`), so this is only a guard against a
/// pathological array pulling an unbounded result set - it never decides the
/// window, and it is not the display history's retention.
///
/// Why it cannot cut into the window: the fastest cadence the product
/// schedules is a nightly sync plus a weekly scrub, about 1.14 runs a day, so
/// 30 days holds roughly 34 runs. 200 rows is about 5.8x that - some 175 days
/// at the same cadence - so an array would have to run maintenance nearly six
/// times faster than the fastest supported schedule before the cap could reach
/// the far edge of a 30-day window.
///
/// And if it ever did, nothing green is invented: a result AT the cap is read
/// as a possibly truncated window and answers unknown, never zero.
pub const PARITY_ERRORS_MAX_ROWS: u32 = 200;

/// How many recorded mover runs n11's history strip carries.
pub const MOVER_HISTORY_ROWS: u32 = 20;

// =============================================================================
// The model
// =============================================================================

/// One data or cache disk of an array, as the node remembers it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BranchRow {
    pub disk_id: String,
    /// Kernel name, e.g. `sdg`.
    pub name: String,
    /// What mkfs and mount are pointed at. Preferably a
    /// `/dev/disk/by-id/…` link: a branch mounted by kernel name would move
    /// to another disk after a rename, with mergerfs serving the result.
    pub device: String,
    /// 'data' | 'cache'.
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParityRow {
    pub disk_id: String,
    pub name: String,
    pub device: String,
    /// 1-based.
    pub index: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderRow {
    pub name: String,
    /// 'yes' | 'no' | 'only' - see `CachePolicy`.
    pub cache_policy: String,
    pub share_id: String,
    pub share_label: String,
}

/// What "use cache" means for one folder.
///
/// It is a MOVER policy and not a mergerfs one, and that is not a shortcut: a
/// mergerfs create policy is mount-wide, so there is no mergerfs setting that
/// can keep ONE folder's new files off the cache while another folder's go on
/// it. §5.3 reads as though the per-folder switch were partly a mergerfs
/// create policy; mechanically it cannot be, and pretending otherwise would
/// mean a folder set to "no" silently still receiving every new file on the
/// cache. So: new files always land on the cache while a cache exists, and
/// what the folder decides is how fast - or whether - they leave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CachePolicy {
    /// The default: the age and free-space rules decide.
    Yes,
    /// Moved down on the first run whatever the age rule says.
    No,
    /// Never moved down. The bytes stay on the cache, and therefore stay
    /// outside parity for as long as the folder exists - which is why
    /// `protection` counts them separately and says so.
    Only,
}

impl CachePolicy {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "yes" => Some(Self::Yes),
            "no" => Some(Self::No),
            "only" => Some(Self::Only),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::No => "no",
            Self::Only => "only",
        }
    }
}

/// The most top-level folders one array may publish.
///
/// The bound is not cosmetic: `MoverRules::validate` refuses more than 128
/// folder rules and 16 KiB of names, and the wire carries this list on every
/// read of the array. A union with more entries than this is a union nobody
/// can administer one row at a time, and a truncated list would be read as
/// "these are the folders" - so the listing answers UNKNOWN at the cap, the
/// same way `PARITY_ERRORS_MAX_ROWS` refuses to report a possibly truncated
/// window as a count.
pub const FOLDERS_MAX_ROWS: usize = 256;

/// Whether `name` can be ONE top-level folder of a union.
///
/// It is the single-segment half of the helper's own `mover_folder_valid`,
/// which is what finally accepts these names as mover rules - a name this
/// accepts and the helper refuses would be a policy an admin could store and
/// no run could honour.
pub fn folder_name_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.chars().any(char::is_control)
}

/// The top-level directory names under `union`, or `None` when this node
/// cannot say what they are.
///
/// AN EMPTY READ IS `None`, AND THAT IS THE WHOLE POINT. §3.4 forbids fstab,
/// so TentaNas is the only thing that mounts an array's branches: before the
/// mounts are made `/mnt/<array>` is an ordinary, empty directory of the ROOT
/// filesystem, and `read_dir` on it succeeds and yields nothing. Reading that
/// as "this array has no folders" would publish an empty Foldery table for an
/// array that is full of them - the §3.4 empty-share trap, one screen up.
/// A union that genuinely holds nothing reads unknown too, which costs an
/// admin one sentence and cannot cost anybody a folder.
///
/// A name this node cannot publish faithfully - not UTF-8, or past the cap -
/// also yields `None` rather than a list with a hole in it: a hole is exactly
/// where a pinned folder would go missing.
fn read_union_folders(union: &std::path::Path) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir(union).ok()? {
        let entry = entry.ok()?;
        if !entry.file_type().ok()?.is_dir() {
            continue;
        }
        let name = entry.file_name().into_string().ok()?;
        // Every ext4 branch carries one at its root and the union merges them
        // all into a single entry. It is the filesystem's, not the admin's,
        // and offering to pin it would offer a cache policy for a directory
        // the mover has no business walking.
        if name == "lost+found" {
            continue;
        }
        if !folder_name_valid(&name) {
            return None;
        }
        names.insert(name);
        if names.len() > FOLDERS_MAX_ROWS {
            return None;
        }
    }
    (!names.is_empty()).then_some(names)
}

/// The array's folders: its real top-level directories joined with the cache
/// policies this node has STORED, and whether the first half could be read.
///
/// The two halves are not symmetric, and that asymmetry is the safety rule:
/// * a folder with a stored policy is ALWAYS listed, whatever the union says.
///   The policy is a persisted intention, `mover_rules` turns it into what the
///   next run may and may not touch, and dropping it because a mount is not up
///   yet would quietly unpin a folder whose bytes were pinned on purpose;
/// * a folder with no stored policy is listed only because it was FOUND, at
///   the default `yes`. That is what lets an admin discover what there is to
///   pin instead of having to guess a name.
///
/// `shares` maps a folder name to the `(share_id, label)` serving it.
pub fn folders_of(
    union: &std::path::Path,
    stored: &BTreeMap<String, String>,
    shares: &BTreeMap<String, (String, String)>,
) -> (Vec<FolderRow>, bool) {
    let discovered = read_union_folders(union);
    let mut names: BTreeSet<&str> = stored.keys().map(String::as_str).collect();
    if let Some(found) = discovered.as_ref() {
        names.extend(found.iter().map(String::as_str));
    }
    let folders = names
        .into_iter()
        .map(|name| {
            let (share_id, share_label) = shares.get(name).cloned().unwrap_or_default();
            FolderRow {
                name: name.to_string(),
                cache_policy: stored
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| CachePolicy::Yes.as_str().to_string()),
                share_id,
                share_label,
            }
        })
        .collect();
    (folders, discovered.is_some())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoverConfig {
    /// Whether the saved schedule is switched ON. Automatic moving does NOT
    /// depend on it: every enabled array with a cache moves its aged files by
    /// itself (`MoverTrigger::FilesAged`), like any cache. A schedule that is
    /// on RESTRICTS those moves to its own slots, for an admin who wants the
    /// data disks woken only at certain hours; cache pressure still overrides
    /// it. Off, or no schedule at all, is the unrestricted default.
    pub schedule_enabled: bool,
    pub schedule: Option<NasSchedule>,
    pub min_age_secs: u64,
    pub cache_min_free_pct: u8,
    pub coupled_sync: bool,
    /// Whether these values were chosen for this array or are the defaults
    /// below. True exactly when a settings row exists for this array, which is
    /// why the settings live in a table of their own: a stored `7200` is
    /// indistinguishable from a column nobody wrote, but a MISSING ROW is not.
    pub configured: bool,
}

impl Default for MoverConfig {
    fn default() -> Self {
        Self {
            schedule_enabled: false,
            schedule: None,
            min_age_secs: 7_200,
            cache_min_free_pct: 20,
            // §5.3 makes this the default and the wizard explains it: without
            // the coupling the mover moves bytes out of one unprotected
            // window and into another.
            coupled_sync: true,
            configured: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapraidConfig {
    pub sync_schedule: Option<NasSchedule>,
    pub scrub_schedule: Option<NasSchedule>,
    /// Whether each cadence fires. A disabled schedule stays SAVED, so the
    /// schedule and the switch are two separate facts and the card must be
    /// able to tell them apart.
    pub sync_enabled: bool,
    pub scrub_enabled: bool,
    pub scrub_percent: u8,
    pub scrub_older_than_days: u32,
}

/// Why one folder of an array cannot be given a cache policy.
///
/// Two arms and not one boolean, because the two are the difference this
/// whole feature keeps having to make: a folder the node LOOKED FOR and did
/// not find is a typo an admin should fix, while a folder nobody could look
/// for is a mount that is not up - and answering the second as the first
/// would tell an admin their folder does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderPolicyRefusal {
    NoSuchFolder,
    FoldersUnknown,
}

/// Whether `folder` may be given a cache policy on this array. `None` = it may.
///
/// A folder that already CARRIES a stored policy passes even while the union
/// is unreadable: it is in `folders` either way (see `folders_of`), so an
/// admin can always take a pin back off, which is the one edit that must not
/// depend on a mount being up.
pub fn folder_policy_refusal(array: &ElasticArrayRow, folder: &str) -> Option<FolderPolicyRefusal> {
    if array.folders.iter().any(|f| f.name == folder) {
        return None;
    }
    Some(if array.folders_known {
        FolderPolicyRefusal::NoSuchFolder
    } else {
        FolderPolicyRefusal::FoldersUnknown
    })
}

/// One array's desired state, the shape a store row will carry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ElasticArrayRow {
    pub snapraid_history: Vec<tentaflow_protocol::tentanas::NasSnapraidRun>,
    /// The sync and scrub runs that finished inside `PARITY_ERRORS_WINDOW_DAYS`,
    /// selected BY DATE rather than by count, so rotation of the display
    /// history above can never hide an error that is still inside the window.
    /// Bounded by `PARITY_ERRORS_MAX_ROWS`; at that bound the window is read as
    /// truncated and the count answers unknown.
    pub parity_window_runs: Vec<tentaflow_protocol::tentanas::NasSnapraidRun>,
    pub last_sync_run: Option<tentaflow_protocol::tentanas::NasSnapraidRun>,
    pub last_scrub_run: Option<tentaflow_protocol::tentanas::NasSnapraidRun>,
    pub create_spec: Option<tentanas_helper::elastic::ElasticCreateSpec>,
    pub name: String,
    pub enabled: bool,
    /// 'xfs' | 'ext4'.
    pub filesystem: String,
    pub create_policy: String,
    pub branches: Vec<BranchRow>,
    pub parity: Vec<ParityRow>,
    pub folders: Vec<FolderRow>,
    /// Whether `folders` is the array's real top level - see `folders_of`.
    /// `false` is unknown, never "none", and `Default` starts there because a
    /// row nobody has looked at has looked at nothing.
    pub folders_known: bool,
    pub mover: MoverConfig,
    /// The mover runs this node has RECORDED, newest first - n11's history
    /// strip. Empty means "nothing recorded", which is why the strip says that
    /// in words rather than printing a zero beside a populated last run.
    pub mover_history: Vec<NasMoverRun>,
    /// An operation of this array is closed `needs_attention` and unresolved.
    pub unresolved_operation: bool,
    /// The array was never brought to life: its create is still running, or
    /// ended without success and no Restore has finished it since
    /// (`store::CREATION_UNFINISHED`). Nothing unattended runs on it.
    pub creation_unfinished: bool,
    /// Every unresolved operation is a mover run that stopped with something
    /// left, and the next mover run settles it. The scheduler starts that run
    /// on its own; nothing waits for a `fix` that could not run.
    pub mover_settles_unresolved: bool,
    /// Mover runs that ended needing attention since the last one that
    /// succeeded, newest first and counted until that success. A run refused
    /// before it started (`failed`) is not counted: nothing ran.
    pub mover_failed_runs: u32,
    /// Whether a Sync or a full Scrub may start right now: an array with
    /// nothing unresolved, or one whose only unresolved operations are parity
    /// runs a Sync settles (W5/W6 of the fourth review).
    pub parity_run_available: bool,
    pub snapraid: SnapraidConfig,
    /// The data disk an add has pinned and not finished
    /// (`db::unfinished_elastic_add_disk`): the identity its resume and its
    /// undo must reuse, and the one disk a helper answer may count beyond the
    /// spec (`answered_spec`).
    pub pending_add: Option<ElasticDiskSpec>,
    /// The last state this node persisted, and why - carried the way
    /// `TargetRow::state`/`state_detail` are, so an array switched off by an
    /// import keeps the sentence that explains it.
    pub state: String,
    pub state_detail: String,
    /// `state_detail` as codes (migration 23): the stored sentence is an
    /// operation's error or the node's own words, and the screen words the
    /// code and shows the sentence only as its tooltip.
    pub state_reasons: Vec<NasHealthReason>,
    pub created_at: String,
    pub updated_at: String,
}

impl ElasticArrayRow {
    pub fn persisted_spec(&self) -> Result<&ElasticCreateSpec> {
        self.create_spec
            .as_ref()
            .ok_or_else(|| anyhow!("The array has no persisted intent"))
    }

    pub fn data(&self) -> impl Iterator<Item = &BranchRow> {
        self.branches.iter().filter(|b| b.role == "data")
    }

    pub fn cache(&self) -> impl Iterator<Item = &BranchRow> {
        self.branches.iter().filter(|b| b.role == "cache")
    }

    pub fn union_path(&self) -> String {
        union_path(&self.name)
    }

    /// The identity every other Elastic table keys on. `None` for a row whose
    /// persisted intention could not be read - such a row has no schedule to
    /// match either, so the scheduler skips it rather than guessing.
    pub fn array_id(&self) -> Option<&str> {
        self.create_spec.as_ref().map(|s| s.array_id.as_str())
    }

    /// The helper's spec for this row - the single bridge between the model
    /// and the plan. Every plan, preview and privileged step goes through it,
    /// so the row and the thing that runs cannot describe two different
    /// arrays.
    pub fn spec(&self) -> ElasticSpec {
        ElasticSpec {
            name: self.name.clone(),
            filesystem: self.filesystem.clone(),
            data: self
                .data()
                .map(|b| SpecBranch {
                    disk: b.name.clone(),
                    device: b.device.clone(),
                })
                .collect(),
            cache: self
                .cache()
                .map(|b| SpecBranch {
                    disk: b.name.clone(),
                    device: b.device.clone(),
                })
                .collect(),
            parity: self
                .parity
                .iter()
                .map(|p| SpecParity {
                    index: p.index,
                    disk: p.name.clone(),
                    device: p.device.clone(),
                })
                .collect(),
            mergerfs: MergerfsOptions {
                create_policy: if self.create_policy.is_empty() {
                    MergerfsOptions::default().create_policy
                } else {
                    self.create_policy.clone()
                },
                ..MergerfsOptions::default()
            },
            snapraid: SnapraidOptions {
                // A zero here is "never configured", not "scrub nothing":
                // `snapraid scrub -p 0` is a run that reads no block, so a
                // row that has not been through the schedule dialog would
                // otherwise get a scrub job that does nothing and reports
                // success.
                scrub_percent: if self.snapraid.scrub_percent == 0 {
                    SnapraidOptions::default().scrub_percent
                } else {
                    self.snapraid.scrub_percent
                },
                scrub_older_than_days: self.snapraid.scrub_older_than_days,
                ..SnapraidOptions::default()
            },
        }
    }

    /// The rules one mover run is carried out under, derived from the mover
    /// settings and the folders' cache policies.
    pub fn mover_rules(&self) -> MoverRules {
        MoverRules {
            min_age_secs: self.mover.min_age_secs,
            min_free_pct: self.mover.cache_min_free_pct,
            pinned_folders: self
                .folders
                .iter()
                .filter(|f| CachePolicy::parse(&f.cache_policy) == Some(CachePolicy::Only))
                .map(|f| f.name.clone())
                .collect(),
            eager_folders: self
                .folders
                .iter()
                .filter(|f| CachePolicy::parse(&f.cache_policy) == Some(CachePolicy::No))
                .map(|f| f.name.clone())
                .collect(),
            // Never negotiable. §5.3: a file another process holds open is
            // skipped and reported, never moved out from under its writer.
            skip_open_files: true,
        }
    }
}

// =============================================================================
// Observation
// =============================================================================

/// What this node could measure about one mountpoint and the device behind it.
///
/// Every field is an `Option` because every one of them can genuinely fail to
/// be readable, and a `0` or a `false` in any of them would be a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BranchProbe {
    /// Whether a filesystem is mounted here. `None` = the mount table could
    /// not be read.
    pub mounted: Option<bool>,
    /// Whether the block device this branch names EXISTS on the node right
    /// now. `None` = nothing looked.
    ///
    /// THIS FIELD IS THE DIFFERENCE BETWEEN AN ARRAY THAT COMES BACK AFTER A
    /// REBOOT AND ONE THAT NEVER DOES, and it was missing.
    ///
    /// §3.4 forbids fstab: TentaNas is the only thing that mounts these
    /// branches, so after every reboot all of them are unmounted. With
    /// `mounted` as the only fact, `Some(false)` meant "cold start" and "the
    /// disk is dead" at once - and the verdict, unable to tell them apart,
    /// had to freeze. `Apply` was reachable only once every branch was
    /// already mounted, which is the one state in which there is nothing left
    /// to mount. The plan that exists to mount them could never be run.
    ///
    /// That is `targets::kernel_can_serve` again, exactly: "the modules load
    /// only once the modules are loaded". The fix is the same one §5.5 made -
    /// the verdict asks whether this node CAN do the thing, not whether it
    /// has already been done. Here that question is "is the disk there?".
    pub device_present: Option<bool>,
    pub size_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
}

impl BranchProbe {
    /// A branch whose disk is present and whose filesystem is not mounted -
    /// the state of every branch of every array right after a reboot.
    pub fn cold() -> Self {
        Self {
            mounted: Some(false),
            device_present: Some(true),
            ..Self::default()
        }
    }

    /// A branch whose disk is NOT on this node. Not the same thing as `cold`,
    /// and the whole point of `device_present`.
    pub fn device_gone() -> Self {
        Self {
            mounted: Some(false),
            device_present: Some(false),
            ..Self::default()
        }
    }

    pub fn free_pct(&self) -> Option<u8> {
        match (self.size_bytes, self.free_bytes) {
            (Some(size), Some(free)) if size > 0 => {
                Some(((free.min(size) * 100) / size).min(100) as u8)
            }
            _ => None,
        }
    }
}

/// Everything this node can see about one array right now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArrayObservation {
    /// Whether the mount table was readable at all. `false` makes every
    /// verdict `Freeze`: this node does not know what it is looking at.
    pub mount_table_known: bool,
    /// Keyed by mountpoint, branches and parity disks alike.
    pub probes: BTreeMap<String, BranchProbe>,
    /// Whether the union itself is mounted, and NOTHING ELSE about it.
    ///
    /// MEASURED (2026-09-06, mergerfs 2.42.0), and it is why this is a bare
    /// `Option<bool>` rather than a `BranchProbe` like every other row here:
    /// `df` on a mergerfs mountpoint reports ONE BRANCH, not the sum of them.
    /// A union of three 4 TB disks does not report 12 TB. So there is no
    /// capacity, no used and no free figure that may be read from the union,
    /// and the way to make sure nobody reads one is to leave nowhere to put
    /// it. Capacity is summed per branch, in `to_protocol`.
    pub union_mounted: Option<bool>,
    /// The last successful `snapraid sync`, ISO-8601.
    pub last_sync_at: Option<String>,
    /// Errors the last scrub found. `None` = nothing has scrubbed.
    pub parity_errors: Option<u64>,
    /// Bytes on the DATA disks the last sync did not cover, when something
    /// measured it (`snapraid diff` is the only thing that can, and it is
    /// expensive, so this is usually `None`).
    pub moved_unsynced_bytes: Option<u64>,
    /// The helper's explicit verdict that parity does not cover what the
    /// mover moved. It alone decides; a byte count never reads as protected.
    pub parity_stale: bool,
    pub last_mover: Option<ElasticMoverRun>,
    /// What a mover run would find on the cache, when the scheduler's age
    /// probe measured it. `None` = not measured this time, never "empty".
    pub cache_age: Option<ElasticCacheAge>,
    /// Files a stuck mover record left in two versions, as the helper found
    /// them on the branches (A3 of the second review).
    pub conflicts: Vec<ElasticConflict>,
    /// The kernel name the helper resolved each member's device to in this
    /// very read, keyed by mountpoint like `probes`. A LIVE name: it is the
    /// device as it is now, so it names a member the node's inventory does
    /// not hold yet (right after a core start, before the first sampler
    /// pass) - see the naming rule at `disks::ShownDiskName`.
    pub kernel_names: BTreeMap<String, String>,
}

impl ArrayObservation {
    fn probe(&self, mountpoint: &str) -> BranchProbe {
        self.probes.get(mountpoint).copied().unwrap_or_default()
    }

    /// Files what the helper measured for each disk under its mountpoint.
    ///
    /// Shared by the full read and by the scheduler's cache-pressure check so
    /// the two cannot disagree about which path a branch's free space is
    /// filed under - `mover_trigger` looks the cache up by exactly the path
    /// this writes, and a second copy of this mapping that drifted would make
    /// the trigger read every cache as unmeasured and silently never fire.
    fn record_disks(
        &mut self,
        array_name: &str,
        disks: Vec<tentanas_helper::elastic::ElasticDiskObservation>,
    ) {
        for disk in disks {
            let path = match disk.role {
                ElasticRole::Data(i) => data_branch_path(array_name, &format!("d{i}")),
                ElasticRole::Cache => cache_branch_path(array_name, "c1"),
                ElasticRole::Parity(i) => parity_mount_path(array_name, i),
            };
            if let Some(name) = disk
                .kernel_name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
            {
                self.kernel_names.insert(path.clone(), name.to_string());
            }
            self.probes.insert(
                path,
                BranchProbe {
                    mounted: disk.mounted,
                    device_present: disk.device_present,
                    size_bytes: disk.size_bytes,
                    used_bytes: disk.used_bytes,
                    free_bytes: disk.free_bytes,
                },
            );
        }
    }
}

// =============================================================================
// State and verdict
// =============================================================================

/// What the apply path must DO with an array once `array_state` has judged it.
///
/// The same three-way shape `targets::Disposition` has, and for the same
/// reason: a state string is not enough, because two different errors want
/// opposite actions. An array the admin switched off has to come down; an
/// array whose data disk is missing must NOT come down and must NOT go up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// Mount the branches and the union, keep them mounted.
    Apply,
    /// Take the union and the branches down. The admin disabled the array -
    /// and that is the ONLY thing that produces this verdict. Nothing about a
    /// disk, a tool or a measurement unmounts a live union: taking the union
    /// down cuts every share on it, so it happens because a person asked.
    Remove,
    /// Report it and touch NOTHING: do not mount it, do not unmount it.
    ///
    /// This is where every error goes, and the asymmetry is deliberate.
    ///   * A branch that is not mounted must stop the union from being
    ///     mounted, because a union over an empty branch directory sends
    ///     client writes to the root filesystem, where they are invisible and
    ///     are shadowed the moment the real disk is mounted (§3.4).
    ///   * The same branch must NOT bring a union that is already up down,
    ///     because that takes working shares away from clients over a fault
    ///     that snapraid can repair with the array running.
    ///   * A measurement that failed must do neither, because a node that
    ///     cannot see its own mounts cannot be trusted to change them.
    /// One verdict covers all three: report, alert, wait for an admin.
    Freeze,
}

/// Whether an array reaches the union, why not when it does not, and what the
/// apply path should do about it.
///
/// `installed` is injected exactly the way `targets::target_state` injects it,
/// so this table is testable on a host with neither mergerfs nor snapraid.
pub fn array_state(
    array: &ElasticArrayRow,
    observed: &ArrayObservation,
    installed: &dyn Fn(&str) -> bool,
) -> (&'static str, CodedText, Disposition) {
    if !array.enabled {
        // A row that ARRIVED disabled keeps the sentence it arrived with -
        // the config import writes reasons an admin has to read into exactly
        // this field. A row an admin STOPPED keeps nothing: its old detail
        // described a running array. The carried sentence is the importer's
        // and has no code: the screen shows it as written.
        let carried = if array.state == "disabled" {
            CodedText {
                text: array.state_detail.clone(),
                reasons: array.state_reasons.clone(),
            }
        } else {
            CodedText::default()
        };
        return ("disabled", carried, Disposition::Remove);
    }

    if !observed.mount_table_known {
        return (
            "unknown",
            CodedText::new(
                "mount_table_unknown",
                &[],
                "this node could not read its mount table, so it will not mount or unmount \
                 anything: a union mounted over branches it cannot see would send every client \
                 write to the root filesystem",
            ),
            Disposition::Freeze,
        );
    }

    if !installed(MERGERFS_FEATURE_ID) {
        // Freeze, not Remove. A union that is already mounted keeps serving
        // - the mount does not need the binary any more - and unmounting a
        // live array because a package check came back negative would take
        // every share on it away for nothing.
        return (
            "error",
            CodedText::new(
                "mergerfs_missing",
                &[],
                "mergerfs is not installed on this node, so the union cannot be mounted",
            ),
            Disposition::Freeze,
        );
    }
    if !array.parity.is_empty() && !installed(SNAPRAID_FEATURE_ID) {
        return (
            "error",
            CodedText::new(
                "snapraid_unusable",
                &[],
                "snapraid is not usable on this node - it is missing, or installed and not \
                 working (see the Environment tab) - so the parity disks of this array protect \
                 nothing until it is",
            ),
            Disposition::Freeze,
        );
    }

    // The branch check, and it is the one that matters.
    //
    // THREE readings, three different sentences, two different verdicts. The
    // version that had only `mounted` collapsed the first two into one and
    // deadlocked the whole feature - see `BranchProbe::device_present`.
    //
    //   mounted            nothing to do
    //   not mounted, disk present   this node CAN mount it: Apply
    //   not mounted, disk gone      a fault an admin has to answer: Freeze
    //   nothing measured            this node cannot judge: Freeze
    let mut unknown = Vec::new();
    let mut gone = Vec::new();
    let mut mountable = Vec::new();
    for member in mountpoints_of(array, observed) {
        let probe = observed.probe(&member.mountpoint);
        match (probe.mounted, probe.device_present) {
            (Some(true), _) => {}
            (Some(false), Some(true)) => mountable.push(member),
            (Some(false), Some(false)) => gone.push(member),
            // Not mounted and nobody looked at the disk, or the mount table
            // itself was unreadable. Both are "this node does not know".
            (Some(false), None) | (None, _) => unknown.push(member),
        }
    }
    if !unknown.is_empty() {
        return (
            "unknown",
            CodedText::new(
                "branches_unknown",
                &members_params(&unknown),
                format!(
                    "this node could not tell whether {} {} there, and will not mount the union \
                     until it can",
                    members_text(&unknown),
                    if unknown.len() == 1 { "is" } else { "are" }
                ),
            ),
            Disposition::Freeze,
        );
    }
    // A disk that is genuinely absent freezes the array, and it freezes it in
    // BOTH directions: the union must not come up over a hole (client writes
    // would land on the root filesystem) and a union that is already up must
    // not come down (that takes working shares away over a fault snapraid can
    // repair with the array running). Only an admin resolves this one.
    if !gone.is_empty() {
        let serving = observed.union_mounted == Some(true);
        let consequence = if serving {
            "the union is still serving the disks it has, and the files on the missing one \
             are not visible in it"
        } else {
            "the union stays down: mounting it over an unmounted branch would send client \
             writes to the root filesystem"
        };
        let mut params = members_params(&gone);
        params.push((
            "union",
            if serving { "serving" } else { "down" }.to_string(),
        ));
        return (
            "error",
            CodedText::new(
                "branches_gone",
                &params,
                format!(
                    "{} {} not on this node - {consequence}",
                    members_text(&gone),
                    if gone.len() == 1 { "is" } else { "are" }
                ),
            ),
            Disposition::Freeze,
        );
    }
    // Everything the array needs is present and some of it is not mounted:
    // ordinary, and it is the state of every array on every boot. `Apply` is
    // what lets `plan_mount` run at all.
    if !mountable.is_empty() {
        return (
            "pending",
            CodedText::new(
                "branches_mountable",
                &members_params(&mountable),
                format!(
                    "{} {} present and not mounted yet - the next reconcile mounts {} and then \
                     the union",
                    members_text(&mountable),
                    if mountable.len() == 1 { "is" } else { "are" },
                    if mountable.len() == 1 { "it" } else { "them" }
                ),
            ),
            Disposition::Apply,
        );
    }

    if observed.union_mounted != Some(true) {
        // Not an error: nothing is wrong, this node simply has not done it
        // yet - the array was saved a moment ago, or the node has just
        // booted. The next reconcile mounts it.
        return (
            "pending",
            CodedText::new(
                "union_not_mounted",
                &[],
                "saved, but this node is not serving the union yet - the next reconcile mounts it",
            ),
            Disposition::Apply,
        );
    }

    let detail = if array.parity.is_empty() {
        CodedText::new(
            "no_parity",
            &[],
            "no parity disk: a disk failure loses that disk's files",
        )
    } else {
        CodedText::default()
    };
    ("active", detail, Disposition::Apply)
}

/// One mountpoint the array needs: where it is, which part of the array it
/// serves ('data' | 'cache' | 'parity') and the member's shown name
/// (`member_shown_name`).
struct ArrayMember {
    mountpoint: String,
    role: &'static str,
    name: String,
}

/// Every mountpoint the array needs, with the member it belongs to.
fn mountpoints_of(array: &ElasticArrayRow, observed: &ArrayObservation) -> Vec<ArrayMember> {
    let mut out = Vec::new();
    let member =
        |mountpoint: String, role: &'static str, disk_id: &str, slot: &str, number: usize| {
            let name = member_shown_name(
                observed.kernel_names.get(&mountpoint).map(String::as_str),
                disk_id,
                slot,
                number,
            );
            ArrayMember {
                mountpoint,
                role,
                name,
            }
        };
    for (i, branch) in array.data().enumerate() {
        out.push(member(
            data_branch_path(&array.name, &branch.name),
            "data",
            &branch.disk_id,
            &branch.name,
            i + 1,
        ));
    }
    for (i, branch) in array.cache().enumerate() {
        out.push(member(
            cache_branch_path(&array.name, &branch.name),
            "cache",
            &branch.disk_id,
            &branch.name,
            i + 1,
        ));
    }
    for parity in &array.parity {
        out.push(member(
            parity_mount_path(&array.name, parity.index),
            "parity",
            &parity.disk_id,
            &parity.name,
            usize::from(parity.index),
        ));
    }
    out
}

/// The name a state sentence gives one member: the kernel name its mount
/// was found under, else the one the live inventory has for its disk. A
/// stored array's branch is keyed by its SLOT ('d1', 'c1', 'parity1' - the
/// directory under the branch root), and a slot is not a name an admin has
/// ever seen: a member neither knows by a kernel name is "#<its number>",
/// which the screen words as "data disk no. 2". A branch row that already
/// carries a kernel name (the wizard's plan) keeps it.
fn member_shown_name(mounted_as: Option<&str>, disk_id: &str, slot: &str, number: usize) -> String {
    if let Some(name) = mounted_as.filter(|n| !n.is_empty()) {
        return name.to_string();
    }
    if let Some(name) = super::disks::disk_name(disk_id).filter(|n| !n.is_empty()) {
        return name;
    }
    if is_slot_name(slot) || slot.is_empty() {
        format!("#{number}")
    } else {
        slot.to_string()
    }
}

/// Whether a branch or parity name is a stored SLOT ('d3', 'c1', 'parity2')
/// rather than a kernel name.
fn is_slot_name(name: &str) -> bool {
    let digits = |rest: &str| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix("parity").is_some_and(digits)
        || name.strip_prefix('d').is_some_and(digits)
        || name.strip_prefix('c').is_some_and(digits)
}

/// The members of a state sentence, the way the English names them:
/// "data disk sdb, cache disk nvme0n1".
fn members_text(members: &[ArrayMember]) -> String {
    members
        .iter()
        .map(|m| format!("{} disk {}", m.role, m.name))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Where every array's branch directories live (`<root><array>/<role>/<slot>`).
const BRANCH_ROOT: &str = tentanas_helper::elastic::BRANCH_ROOT;

/// How a sentence names one member instead of its branch directory: "data
/// disk sdb", or "data disk no. 2" for a member no source can name
/// (`member_shown_name`'s "#2").
fn branch_member_label(role: &str, name: &str) -> String {
    match name.strip_prefix('#') {
        Some(number) => format!("{role} disk no. {number}"),
        None => format!("{role} disk {name}"),
    }
}

/// Every branch directory of the node's arrays with the member it belongs to,
/// so a sentence a helper or an operation wrote with a branch PATH in it
/// (`rename failed: /mnt/tentanas-branches/media/data/d1/film.mkv`) can name
/// the disk instead of its slot (R2-3). The slot (`d1`, `c1`, `parity/1`) is
/// a directory name nobody has ever seen on a shelf, and the owner's rule is
/// that the GUI names a disk by its name, tooltips included.
///
/// Built once per response from the node's own array rows; the names follow
/// `member_shown_name` exactly as the state sentences do (the live
/// inventory's kernel name, else the member's number).
pub struct BranchNames {
    /// (mountpoint, label), longest mountpoint first.
    members: Vec<(String, String)>,
}

impl BranchNames {
    pub fn load(db: &DbPool) -> Self {
        Self::of(&store::elastic_arrays_all(db).unwrap_or_default())
    }

    pub fn of(arrays: &[ElasticArrayRow]) -> Self {
        let observed = ArrayObservation::default();
        Self::from_members(arrays.iter().flat_map(|a| mountpoints_of(a, &observed)))
    }

    /// One array, named by what this read observed as well: the kernel name
    /// a member's mount was found under comes first, as in its state sentence.
    pub fn for_array(array: &ElasticArrayRow, observed: &ArrayObservation) -> Self {
        Self::from_members(mountpoints_of(array, observed))
    }

    fn from_members(members: impl IntoIterator<Item = ArrayMember>) -> Self {
        let mut members: Vec<(String, String)> = members
            .into_iter()
            .map(|m| (m.mountpoint, branch_member_label(m.role, &m.name)))
            .collect();
        members.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
        Self { members }
    }

    /// `text` with every branch path's directory part replaced by the
    /// member's label: `…/media/data/d1/film.mkv` → `data disk sdb:/film.mkv`,
    /// a bare `…/media/data/d1` → `data disk sdb`. A branch path of an array
    /// or member this node has no row for keeps no slot either: it reads
    /// "a data disk of media".
    pub fn name(&self, text: &str) -> String {
        if !text.contains(BRANCH_ROOT) {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(BRANCH_ROOT) {
            out.push_str(&rest[..at]);
            let tail = &rest[at..];
            let known = self.members.iter().find(|(path, _)| {
                tail.starts_with(path.as_str()) && !continues_path_segment(&tail[path.len()..])
            });
            let (label, used) = match known {
                Some((path, label)) => (label.clone(), path.len()),
                None => unknown_branch(tail),
            };
            out.push_str(&label);
            rest = &tail[used..];
            if rest.starts_with('/') {
                out.push(':');
            }
        }
        out.push_str(rest);
        out
    }
}

/// Whether `rest` (what follows a matched branch path) goes on in the same
/// path segment - `…/data/d1_old`, `…/data/d1-bak`, `…/data/d1.bak` - so the
/// match was a PREFIX of another directory, not the branch (critic wave 7,
/// MINOR 12). A '.' ending a sentence does not continue it.
fn continues_path_segment(rest: &str) -> bool {
    let mut chars = rest.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '-' => true,
        Some('.') => chars
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
        _ => false,
    }
}

/// A branch path no array row explains: `<root><array>/<role>/<slot>` becomes
/// "a <role> disk of <array>"; anything shorter is the branch root of an
/// array, said as "the branches of <array>". Returns the words and how many
/// bytes of `tail` they replace.
fn unknown_branch(tail: &str) -> (String, usize) {
    let body = &tail[BRANCH_ROOT.len()..];
    let end = body
        .find(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ',' | ';' | ')'))
        .unwrap_or(body.len());
    let parts: Vec<&str> = body[..end].splitn(4, '/').collect();
    let array = parts.first().copied().unwrap_or_default();
    match parts.as_slice() {
        [_, role @ ("data" | "cache" | "parity"), slot, ..] if !slot.is_empty() => {
            let used = BRANCH_ROOT.len() + array.len() + 1 + role.len() + 1 + slot.len();
            (format!("a {role} disk of {array}"), used)
        }
        _ => (
            format!("the branches of {array}"),
            BRANCH_ROOT.len() + array.len(),
        ),
    }
}

/// The same members as parameters of a state code: one key per role
/// ('data', 'cache', 'parity'), the names comma-separated, a role with no
/// member left out. The screen words each role and joins them.
fn members_params(members: &[ArrayMember]) -> Vec<(&'static str, String)> {
    ["data", "cache", "parity"]
        .into_iter()
        .filter_map(|role| {
            let names: Vec<&str> = members
                .iter()
                .filter(|m| m.role == role)
                .map(|m| m.name.as_str())
                .collect();
            (!names.is_empty()).then(|| (role, names.join(",")))
        })
        .collect()
}

// =============================================================================
// Alerts
// =============================================================================

/// One array's branch alert: a data, cache or parity disk that is not where
/// the array expects it. One open row per DISK, not per array, so two failed
/// disks do not overwrite each other's story.
pub fn branch_alert_key(array: &str, disk: &str) -> String {
    format!("elastic:{array}:branch:{disk}")
}

/// The protection alert: files have waited on the cache, outside parity, past
/// `cache_stuck_after_secs`, and the node is not moving them. Pending files on
/// their own never raise it - see `cache_stuck_verdict`.
pub fn protection_alert_key(array: &str) -> String {
    format!("elastic:{array}:protection")
}

/// The alert for files a stuck mover record left in two versions.
pub fn conflict_alert_key(array: &str) -> String {
    format!("elastic:{array}:conflict")
}

/// What the conflict alert says, or `None` when there is nothing to say: one
/// line per file, naming where clients see it and where the other version is.
/// The alert stands for as long as the helper still finds a second version.
///
/// Coded 'elastic_conflict' {array, count}, with one 'conflict_file'
/// {path, visible, kept_kind, kept_disk?, kept_path?} line per file: the
/// paths are data, the sentence around them is the screen's.
///
/// WHERE the other version is is WORDED as a place, not as the helper's path
/// (wave-4 critic M2): a quarantined original sits in the cache root under
/// `.tentanas-quarantine-<operation uuid>-<seq>`, and that uuid is not
/// something a screen may show. The file's own path (`path`) is what the
/// admin knows it by. The helper's path does travel as `kept_path`, for one
/// use only: the row's deliberate "copy path" control puts it on the
/// clipboard, the one way to find a quarantined copy, and no screen renders
/// it. Only for a place inside THIS array's branches (`kept_place` found a
/// disk): any other path could name another array.
pub fn conflict_alert(array: &str, conflicts: &[ElasticConflict]) -> Option<store::AlertText> {
    if conflicts.is_empty() {
        return None;
    }
    let files = conflicts
        .iter()
        .map(|conflict| {
            let (kind, disk) = kept_place(array, &conflict.kept);
            let mut params: BTreeMap<String, String> = [
                ("path".to_string(), conflict.path.clone()),
                ("visible".to_string(), conflict.visible.clone()),
                ("kept_kind".to_string(), kind.to_string()),
            ]
            .into_iter()
            .collect();
            if let Some(disk) = disk {
                params.insert("kept_disk".to_string(), disk);
                params.insert("kept_path".to_string(), conflict.kept.clone());
            }
            tentaflow_protocol::tentanas::NasHealthReason {
                code: "conflict_file".to_string(),
                params,
            }
        })
        .collect();
    let lines = conflicts
        .iter()
        .map(|conflict| {
            let other = match kept_place(array, &conflict.kept) {
                ("quarantine", Some(disk)) => format!("a quarantined copy on cache disk {disk}"),
                ("data", Some(disk)) => format!("at the same path on data disk {disk}"),
                _ => "on one of the array's disks".to_string(),
            };
            format!(
                "{}: visible version {}, the other version: {other}",
                conflict.path, conflict.visible
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    Some(
        store::AlertText::new(
            "elastic_conflict",
            format!("Files kept in two versions: {}", conflicts.len()),
            format!(
                "An interrupted move left two versions of these files and neither was deleted. \
                 Compare them and delete the one you do not need; the alert goes when one is left. {lines}"
            ),
        )
        .param("array", array)
        .param("count", conflicts.len())
        .reasons(files),
    )
}

/// The prefix the helper gives a quarantined original in the cache root
/// (`tentanas_helper::elastic_transfer::QUARANTINE_PREFIX`, which is not
/// public outside the helper).
const QUARANTINE_PREFIX: &str = ".tentanas-quarantine-";

/// Where the other version of a conflicted file is, as the helper's `kept`
/// path says it: `('quarantine', cache disk)` for a quarantined original in
/// a cache branch's root, `('data', data disk)` for a copy under a data
/// branch, and `('branch', None)` for a path of any other shape - still
/// said to be on the array's disks, and still never shown.
fn kept_place(array: &str, kept: &str) -> (&'static str, Option<String>) {
    let root = format!("{}{array}/", tentanas_helper::elastic::BRANCH_ROOT);
    let Some(rest) = kept.strip_prefix(&root) else {
        return ("branch", None);
    };
    let mut parts = rest.splitn(3, '/');
    let (Some(role), Some(disk), Some(tail)) = (parts.next(), parts.next(), parts.next()) else {
        return ("branch", None);
    };
    if disk.is_empty() || tail.is_empty() {
        return ("branch", None);
    }
    match role {
        "cache" if !tail.contains('/') && tail.starts_with(QUARANTINE_PREFIX) => {
            ("quarantine", Some(disk.to_string()))
        }
        "data" => ("data", Some(disk.to_string())),
        _ => ("branch", None),
    }
}

/// Raises or resolves the conflict alert from one observation of the array.
pub fn record_conflict_alert(
    db: &DbPool,
    array: &str,
    conflicts: &[ElasticConflict],
) -> Result<()> {
    let key = conflict_alert_key(array);
    match conflict_alert(array, conflicts) {
        Some(text) => {
            store::raise_coded_alert(db, &key, "warning", "elastic-array", array, &text).map(|_| ())
        }
        None => store::resolve_alert(db, &key),
    }
}

/// The parity alert: a scrub found errors.
pub fn parity_alert_key(array: &str) -> String {
    format!("elastic:{array}:parity")
}

/// Every alert key an array owns.
///
/// The delete path closes each of them. Without this an array that is
/// dissolved leaves its alerts open forever, with a drill-down to something
/// that no longer exists - the same defect `targets::forget_alerts` was added
/// for, and the reason this returns the WHOLE set rather than the ones that
/// happen to be open.
pub fn alert_keys(array: &ElasticArrayRow) -> Vec<String> {
    let mut keys = vec![
        protection_alert_key(&array.name),
        parity_alert_key(&array.name),
    ];
    for branch in &array.branches {
        keys.push(branch_alert_key(&array.name, &branch.name));
    }
    for parity in &array.parity {
        keys.push(branch_alert_key(&array.name, &parity.name));
    }
    keys
}

// =============================================================================
// The protection window
// =============================================================================

/// How much of this array is protected right now, and by how much it is not.
///
/// The sentence this feeds is fixed by the SPEC and is a SIZE, never a
/// duration: "18 GiB na cache bez parity (czeka na mover)". "Unsynced for 3 h"
/// is banned there and the reason is worth writing down - it says nothing
/// about how much is at risk, and it reads as an alarm on a perfectly healthy
/// array whose mover runs hourly, which is the state such an array is in most
/// of the time.
///
/// OPEN DISAGREEMENT BETWEEN TWO DOCUMENTS, RECORDED HERE AND NOT SETTLED.
/// n11 shows 18 GiB beside a cache the same screen reports as 218 GiB used,
/// and labels the 18 "świeże zapisy, reguła wieku > 2 h" - i.e. the SLICE the
/// next mover run would take. This function returns ALL used cache bytes,
/// which on that same array is 218 GiB: twelve times more.
///
/// Both readings are defensible and they answer different questions. Ours is
/// "how much of this array is outside parity right now", and the honest
/// answer is all of it: the 200 GiB too young to move is no better protected
/// than the 18 GiB about to be. n11's is "how much will the next mover run
/// rescue". Read ours as n11's and the urgency is badly overstated; read
/// n11's as ours and the EXPOSURE is badly understated, which is the worse
/// direction and the reason this one is left as it is.
///
/// The coordinator is settling it with the owner. Whoever closes it: the
/// tests below use fixtures where the two numbers coincide - an empty cache,
/// or a cache holding only fresh writes - so nothing in this repository
/// currently fails whichever reading is wrong. Whichever wins, give it a
/// fixture where the two differ.
///
/// `fault_tolerance` opisuje dane ostatniego `protected_as_of`; nowe dane i cache
/// pozostają poza tą odpornością, co opisują status i liczniki niechronionych bajtów.
pub fn protection(array: &ElasticArrayRow, observed: &ArrayObservation) -> NasElasticProtection {
    // Cache bytes are unprotected BY CONSTRUCTION: the cache is not a snapraid
    // data disk (it cannot be - the mover moves blocks out from under it), so
    // nothing on it is covered whatever the last sync did.
    //
    // This figure is OURS, and MEASURED (2026-09-06, snapraid 14.7) it has to
    // be: 12 MiB were written to a data disk without a sync and `snapraid
    // status` came back byte for byte identical to the run before the write.
    // snapraid simply does not report unsynced data there - only `diff` sees
    // a change, and it is expensive. So an implementation that asked snapraid
    // "how much is unprotected" would get a confident, unchanged, WRONG
    // answer, which is the worst shape this model can take.
    // `Some(0)`, not `None`, and the difference is a whole card.
    //
    // The cache is OPTIONAL (§5.3). Starting this at `None` and only ever
    // writing it inside the loop meant an array with no cache disk fell out
    // with `None` - "not measured" - for a quantity that needs no
    // measurement: zero cache disks hold zero unprotected bytes, and that is
    // a fact, not a gap. The whole array then rendered `unknown`: a grey card
    // and a dash on the Protection KPI, with a sentence blaming a measurement
    // nobody ever had to take. The loop below still collapses the sum to
    // `None` the moment a cache disk that EXISTS cannot be read, which is the
    // case the `None` is actually for.
    let mut cache_bytes: Option<u64> = Some(0);
    for branch in array.cache() {
        let probe = observed.probe(&cache_branch_path(&array.name, &branch.name));
        match probe.used_bytes {
            Some(used) => cache_bytes = Some(cache_bytes.unwrap_or(0) + used),
            // One unreadable cache disk makes the whole figure unknown. A
            // partial sum presented as the total is exactly the confident
            // number this model exists to avoid: it would UNDERSTATE the
            // risk, which is the wrong direction to be wrong in.
            None => {
                cache_bytes = None;
                break;
            }
        }
    }

    let parity_present = !array.parity.is_empty();
    let fault_tolerance = if !parity_present {
        // A measurement, not a gap: an array with no parity disk survives no
        // failures, and this is the one place `Some(0)` is the honest answer.
        Some(0)
    } else if !observed.mount_table_known
        || observed.parity_errors != Some(0)
        || observed.last_sync_at.is_none()
    {
        None
    } else {
        // Counted on the DISK BEING THERE, not on it being mounted.
        // Resilience is a property of the hardware: a parity disk this node
        // has not got round to mounting still holds the parity that would
        // rebuild a failed data disk. Counting mounts would drop every array
        // on the node to "survives 0 failures" for the length of every boot,
        // which is both false and exactly when an admin is most likely to be
        // looking.
        let mut healthy = 0u8;
        let mut known = true;
        for parity in &array.parity {
            match observed
                .probe(&parity_mount_path(&array.name, parity.index))
                .device_present
            {
                Some(true) => healthy = healthy.saturating_add(1),
                Some(false) => {}
                None => known = false,
            }
        }
        if known {
            Some(healthy)
        } else {
            None
        }
    };

    // The open-window clause is built BEFORE the status chain, because the
    // arms below that report an UNMEASURED fault tolerance must be able to
    // carry it too. 18 GiB measured on cache is a certain figure; "parity
    // availability could not be measured" is an uncertain one, and letting
    // the uncertain one silence the certain one is the same mistake this
    // model refuses everywhere else. The status still says `unknown` there -
    // nothing confirmed parity, and that stands - but the sentence no longer
    // drops what this node does know.
    let window_clause: Option<String> = if cache_bytes.is_some_and(|bytes| bytes > 0)
        || observed.parity_stale
    {
        // Both halves can be open at once, and either may be open while the
        // other is merely unmeasured. A known-bad fact outranks an unmeasured
        // one, so this arm sits ABOVE the unknown cache: saying only "the
        // cache could not be measured" would drop what this node does know,
        // next to a byte figure the card already shows.
        //
        // Wording canon (plan §5.3b), in English since wave 15: a size and a
        // mechanism, never a duration. Naming only the cache half would promise
        // the next sync closes the window, which is false for files whose
        // coupled sync already failed.
        //
        // BOTH halves are chosen by their own FIGURE, never by the flag or by
        // "was it measured": a half measured as ZERO has nothing sitting in it,
        // and a sentence that claims otherwise beside a 0 B figure is exactly
        // the confident-zero this model exists to refuse (protocol: a confident
        // 0 next to "unprotected bytes" is worse than no answer). `parity_stale`
        // still guards the arm - an unconfirmed sync is not "protected" - but
        // it no longer selects a sentence that asserts a quantity.
        let waiting =
            "on the cache without parity (waiting for the mover): the next sync, which the \
             mover starts right after moving, closes the protection";
        let unmeasured = "this node has not measured how much waits on the cache";
        let moved = "files the mover already moved are outside parity too: their coupled sync did \
             not confirm protection, and only the next successful sync closes it";
        let unconfirmed =
            "the coupled sync did not confirm protection; only the next successful sync closes it";
        let cache_clause = if cache_bytes.is_some_and(|bytes| bytes > 0) {
            Some(waiting)
        } else if cache_bytes.is_none() {
            Some(unmeasured)
        } else {
            // Measured empty: nothing waits there.
            None
        };
        let moved_clause = observed.parity_stale.then(|| {
            match observed.moved_unsynced_bytes.filter(|bytes| *bytes > 0) {
                // Bytes are known to sit outside parity.
                Some(_) => moved,
                // Stale, but nothing measured as moved: say only that.
                None => unconfirmed,
            }
        });
        let detail = match (cache_clause, moved_clause) {
            (Some(cache), Some(moved)) => format!("{cache}; {moved}"),
            (Some(cache), None) => cache.to_string(),
            (None, Some(moved)) => moved.to_string(),
            (None, None) => {
                // Unreachable: the arm is entered only when a half is open. A
                // future guard edit must degrade the wording of one card, never
                // panic the whole array listing.
                debug_assert!(false, "a window with no open half");
                unconfirmed.to_string()
            }
        };
        Some(detail)
    } else {
        None
    };
    // PLACEMENT IS DELIBERATE AND OWNER-APPROVED (2026-09-12). This arm is
    // tested BEFORE `cache_bytes.is_none()` below, so an array whose cache
    // could not be measured but whose parity the helper confirms is STALE
    // renders `window_open` - a confirmed open window - rather than `unknown`.
    // A known bad fact outranks an unmeasured one, and hiding a confirmed open
    // window behind "unknown" is less honest to the operator, not more.
    //
    // This DIFFERS from the last committed behaviour, where `cache_bytes
    // .is_none()` sat above both halves and won. The change came with merging
    // the two halves into one arm, it was accepted knowingly, and
    // `a_confirmed_stale_parity_outranks_an_unmeasured_cache` pins it so it
    // cannot drift back unnoticed in either direction.
    //
    // Appended, never prepended: the arm's own sentence names the reason the
    // card is in that state, and the window clause qualifies it.
    let with_window = |base: &str| match window_clause.as_deref() {
        Some(clause) => format!("{base}; {clause}"),
        None => base.to_string(),
    };
    let (status, detail) = if !parity_present {
        (
            "unprotected",
            "this array has no parity disk: a failed disk loses its files".to_string(),
        )
    } else if observed.last_sync_at.is_none() {
        (
            "window_open",
            "no confirmed sync: parity protection has not been confirmed".to_string(),
        )
    } else if observed.parity_errors.is_some_and(|errors| errors > 0) {
        (
            "unknown",
            "parity errors were found; data protection cannot be confirmed".to_string(),
        )
    } else if fault_tolerance.is_none() {
        (
            "unknown",
            with_window("parity availability and correctness are not fully measured"),
        )
    } else if fault_tolerance.map(usize::from) != Some(array.parity.len()) {
        (
            "unknown",
            with_window(
                "a parity disk is missing; the full configured protection is not available",
            ),
        )
    } else if let Some(detail) = window_clause.clone() {
        ("window_open", detail)
    } else if cache_bytes.is_none() {
        (
            "unknown",
            "this node has not measured how much waits on the cache".to_string(),
        )
    } else if observed.moved_unsynced_bytes.is_some_and(|bytes| bytes > 0) {
        (
            "window_open",
            "data on the data disks is not covered by the last sync; emptying the cache does not close the unprotected window".to_string(),
        )
    } else if observed.moved_unsynced_bytes.is_none() {
        // NOT a live path in production: the producer sets this from
        // `parity_stale`, and the helper keeps `parity_stale` true exactly when
        // `stale_parity_bytes` is `Some`, so a `None` here cannot arrive from a
        // real observation. It is reachable only from a directly-constructed
        // `ArrayObservation` - kept so a hand-built one degrades to "unknown"
        // rather than borrowing the sentence below.
        (
            "unknown",
            "changes on the data disks since the last sync were not measured".to_string(),
        )
    } else {
        (
            // THE HONEST FLOOR. `moved_unsynced_bytes == Some(0)` means exactly
            // one thing: the MOVER left nothing outside the last sync - it is
            // derived from `!parity_stale`, and `stale_parity_bytes` is written
            // by the mover and by nobody else. It is NOT a measurement of the
            // array's contents. mergerfs `create` is mount-wide MFS (§5.3
            // SPROSTOWANIE), so a share write lands straight on a data branch,
            // outside parity, and NOTHING in `ArrayObservation` sees it: the
            // measurement recorded at the top of this function (12 MiB written
            // to a data disk, `snapraid status` byte-identical afterwards) is
            // that same blindness from the other side. So the sentence says
            // what was measured and stops there, and names the vintage of the
            // protection instead of implying it covers this moment.
            "protected",
            "the mover left no data outside the last sync, the cache is empty and parity is \
             available with no reported errors; protection covers the state of the last sync"
                .to_string(),
        )
    };

    NasElasticProtection {
        cache_unprotected_bytes: cache_bytes,
        moved_unsynced_bytes: observed.moved_unsynced_bytes,
        status: status.to_string(),
        detail,
        fault_tolerance,
        protected_as_of: observed.last_sync_at.clone(),
    }
}

// =============================================================================
// The mover trigger
// =============================================================================

/// Why a mover run should start now, or why it should not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoverTrigger {
    /// The cache fell below its minimum free space. §5.3: below the threshold
    /// the mover runs whether or not the schedule says so.
    CacheLow,
    /// Files old enough to move are waiting on the cache and nothing restricts
    /// moving them now. This is the ordinary cache behaviour the owner asked
    /// for (2026-09-17): nobody has to configure or press anything.
    FilesAged,
    /// A mover run stopped with something unresolved (`mover_settles_unresolved`)
    /// and nothing else is: the next run finishes or reverses what it left,
    /// whatever the cache holds and whatever window a schedule sets, because
    /// until it runs the array's Sync and Scrub stay refused.
    Settle,
    /// Nothing to do - or nothing this node is allowed to conclude.
    None,
}

/// Automatic settling runs after which the node stops and asks an admin
/// (A2 of the second review).
pub const SETTLE_ATTEMPTS: u32 = 4;

/// Whether the node may start a settling run now. Each failed run doubles the
/// wait - one cooldown, then two, then four - and after `SETTLE_ATTEMPTS`
/// failures in a row nothing more starts on its own: a coupled Sync failing on
/// a dying disk would otherwise read the whole array every twenty minutes,
/// for ever. A run that succeeds resets the count; so does an admin's run.
pub fn settling_due(array: &ElasticArrayRow, clock: &MoverClock) -> bool {
    if array.mover_failed_runs >= SETTLE_ATTEMPTS {
        return false;
    }
    let wait = MOVER_RETRIGGER_COOLDOWN
        .saturating_mul(1 << array.mover_failed_runs.saturating_sub(1).min(8));
    clock.idle_for(&array.name, wait)
}

/// The alert of an array whose automatic settling stopped.
pub fn settle_alert_key(array: &str) -> String {
    format!("elastic:{array}:settle")
}

/// Whether a switched-on schedule confines automatic moves to its slots.
pub fn restricted_to_schedule(array: &ElasticArrayRow) -> bool {
    array.mover.schedule_enabled && array.mover.schedule.is_some()
}

/// The age of a file at which the pace of automatic moving no longer explains
/// it being on the cache. Never below one cooldown per multiple, so an array
/// with no age rule (`min_age_secs = 0`) is not called stuck within minutes.
fn automatic_move_budget_secs(array: &ElasticArrayRow) -> u64 {
    CACHE_STUCK_AGE_MULTIPLE.saturating_mul(
        array
            .mover
            .min_age_secs
            .max(MOVER_RETRIGGER_COOLDOWN.as_secs()),
    )
}

/// How long the oldest file may wait on the cache before the stuck alert.
///
/// `CACHE_STUCK_AGE_MULTIPLE` age thresholds (each at least one cooldown), plus
/// one full period of the schedule when a schedule restricts moving: under a
/// daily window a file written just after the slot legitimately waits a day.
pub fn cache_stuck_after_secs(array: &ElasticArrayRow) -> u64 {
    let window = restricted_to_schedule(array)
        .then(|| {
            array
                .mover
                .schedule
                .as_ref()
                .and_then(super::scheduler::cadence_minutes)
        })
        .flatten()
        .map(|minutes| u64::try_from(minutes).unwrap_or(0).saturating_mul(60))
        .unwrap_or(0);
    automatic_move_budget_secs(array).saturating_add(window)
}

/// Whether the last recorded run finished having moved nothing.
///
/// Such a run is evidence that what the probe calls due cannot be moved right
/// now - the data disks have no room above minfreespace, or a path collides
/// with another branch - and those are facts the probe does not see. Starting
/// the same run every cooldown would walk the cache, scan every process's
/// descriptors and wake the data disks three times an hour to move nothing, so
/// the age trigger backs off (`mover_trigger`).
fn last_run_moved_nothing(array: &ElasticArrayRow) -> bool {
    array
        .mover_history
        .first()
        .is_some_and(|run| matches!(run.outcome.as_str(), "ok" | "partial") && run.moved_files == 0)
}

/// Whether a mover run should start for this array right now.
///
/// The clock is a PARAMETER, not a wall-clock read, for the reason
/// `targets::removal_is_due_with` takes one: the process-wide clock is shared
/// state and `cargo test` runs tests in parallel, so a test that wound the
/// global clock would decide another test's outcome. It is also what makes the
/// cooldown testable without waiting twenty minutes.
///
/// Returns `MoverTrigger::None` for every uncertainty. A mover run is a
/// privileged job that moves files; starting one because a free-space figure
/// or the cache's age could not be read would be acting on a measurement that
/// does not exist.
pub fn mover_trigger(
    array: &ElasticArrayRow,
    observed: &ArrayObservation,
    clock: &MoverClock,
) -> MoverTrigger {
    if !array.enabled {
        return MoverTrigger::None;
    }
    if array.cache().next().is_none() {
        return MoverTrigger::None;
    }
    // Below the cooldown nothing fires, whatever the cache says: the run that
    // just happened is the answer to this threshold, and if it did not help
    // (every file open, every file too young) running it again in twenty
    // seconds will not help either.
    if !clock.cooled_down(&array.name) {
        return MoverTrigger::None;
    }
    if array.mover_settles_unresolved {
        return if settling_due(array, clock) {
            MoverTrigger::Settle
        } else {
            MoverTrigger::None
        };
    }
    for branch in array.cache() {
        let probe = observed.probe(&cache_branch_path(&array.name, &branch.name));
        // Unknown free space is not low free space.
        let Some(free_pct) = probe.free_pct() else {
            continue;
        };
        if free_pct < array.mover.cache_min_free_pct {
            return MoverTrigger::CacheLow;
        }
    }
    let aged = observed.cache_age.is_some_and(|age| age.due_files > 0);
    let backing_off = last_run_moved_nothing(array)
        && !clock.idle_for(
            &array.name,
            Duration::from_secs(automatic_move_budget_secs(array)),
        );
    if aged && !restricted_to_schedule(array) && !backing_off {
        return MoverTrigger::FilesAged;
    }
    MoverTrigger::None
}

/// What the stuck-cache alert should do after one age probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheStuckVerdict {
    /// A file has waited past `cache_stuck_after_secs` and nothing was started
    /// to move it. Coded 'elastic_cache_stuck' (see `NasAlert::code`).
    Raise(store::AlertText),
    /// Nothing on the cache has waited that long.
    Clear,
    /// A run was just started for these files; the next probe after it is the
    /// answer, so the alert neither opens nor closes on this one.
    Keep,
}

/// The stuck-cache alert, decided from one age probe.
///
/// It fires on AGE, never on the pending byte count: fresh files on the cache
/// are the normal state of an array with a cache and must not look like a
/// fault. It fires only when the oldest file outside pinned folders is older
/// than `cache_stuck_after_secs` AND this pass did not start a run for it, and
/// it clears on the first probe that finds no file that old - including an
/// empty cache. The detail names the most likely reason, so the admin knows
/// whether to free space, close a file, or resolve an operation.
pub fn cache_stuck_verdict(
    array: &ElasticArrayRow,
    age: &ElasticCacheAge,
    run_started: bool,
) -> CacheStuckVerdict {
    let limit = cache_stuck_after_secs(array);
    let Some(oldest) = age.oldest_secs.filter(|secs| *secs >= limit) else {
        return CacheStuckVerdict::Clear;
    };
    if run_started {
        return CacheStuckVerdict::Keep;
    }
    let (cause, reason) = if array.unresolved_operation {
        (
            "unresolved_operation",
            "an unresolved operation of this array holds the mover back",
        )
    } else if age.due_files == 0 {
        (
            "files_busy",
            "the oldest files are open or tied to a failed move, so they cannot be moved",
        )
    } else if restricted_to_schedule(array) {
        (
            "schedule_window",
            "moving is restricted to the schedule's window",
        )
    } else if last_run_moved_nothing(array) {
        ("last_run_moved_nothing", "the last move took no file off the cache (check its result in the task history, e.g. no space on the data disks)")
    } else {
        (
            "not_started",
            "the automatic move could not start (check the array's state)",
        )
    };
    CacheStuckVerdict::Raise(
        store::AlertText::new(
            "elastic_cache_stuck",
            format!("Files have waited too long on the cache of array {}", array.name),
            format!(
                "The oldest file has waited on the cache disk for {} (alarm after {}), and until it is moved to the data disks parity does not protect it: {reason}.",
                wait_text(oldest),
                wait_text(limit)
            ),
        )
        .param("array", &array.name)
        .param("oldest_secs", coarse_wait_secs(oldest))
        .param("limit_secs", coarse_wait_secs(limit))
        .param("cause", cause),
    )
}

/// A waiting time for the alert sentence, coarse on purpose: the sentence is
/// rewritten on every probe, and minute precision would rewrite it every time.
fn wait_text(secs: u64) -> String {
    match secs {
        s if s >= 2 * 86_400 => format!("{} days", s / 86_400),
        s if s >= 3_600 => format!("{} h", s / 3_600),
        s => format!("{} min", s / 60),
    }
}

/// `wait_text`'s rounding as seconds, for the alert's parameters: cut down to
/// the unit the sentence shows, so the coded row changes exactly when the
/// sentence does and a refresh does not rewrite it on every probe.
fn coarse_wait_secs(secs: u64) -> u64 {
    match secs {
        s if s >= 2 * 86_400 => s / 86_400 * 86_400,
        s if s >= 3_600 => s / 3_600 * 3_600,
        s => s / 60 * 60,
    }
}

/// When each array last started an automatic mover run, and when its cache was
/// last probed for aged files.
///
/// One instance per caller-supplied clock; `global()` is the process-wide one
/// the tick uses, and a test makes its own.
#[derive(Debug, Default)]
pub struct MoverClock {
    started: std::sync::Mutex<BTreeMap<String, Instant>>,
    probed: std::sync::Mutex<BTreeMap<String, Instant>>,
}

impl MoverClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn global() -> &'static Self {
        static CLOCK: std::sync::OnceLock<MoverClock> = std::sync::OnceLock::new();
        CLOCK.get_or_init(MoverClock::new)
    }

    /// Records that a run has just been started for this array.
    pub fn started(&self, array: &str) {
        if let Ok(mut at) = self.started.lock() {
            at.insert(array.to_string(), Instant::now());
        }
    }

    /// Records that this array's cache has just been probed for aged files.
    pub fn probed(&self, array: &str) {
        if let Ok(mut at) = self.probed.lock() {
            at.insert(array.to_string(), Instant::now());
        }
    }

    /// Whether the age probe may run again: at most once per cooldown per
    /// array. A poisoned mutex answers `false`, for the reason `cooled_down`
    /// gives - an unknown clock must not turn the pacing off.
    pub fn probe_due(&self, array: &str) -> bool {
        let Ok(at) = self.probed.lock() else {
            return false;
        };
        at.get(array)
            .map(|t| t.elapsed() >= MOVER_RETRIGGER_COOLDOWN)
            .unwrap_or(true)
    }

    /// Whether no run has started for this array within `quiet`.
    pub fn idle_for(&self, array: &str, quiet: Duration) -> bool {
        let Ok(at) = self.started.lock() else {
            return false;
        };
        at.get(array).map(|t| t.elapsed() >= quiet).unwrap_or(true)
    }

    /// Whether the cooldown has expired. An array that has never run is
    /// cooled down - the first trigger must not wait.
    ///
    /// A POISONED MUTEX ANSWERS `false`, not `true`. The two "no answer"
    /// cases here are not the same: a missing mark means "this array has
    /// never run", which is a fact and lets the first trigger through, while
    /// a poisoned lock means a thread panicked holding it and this clock's
    /// contents are unknown. Answering `true` there would DISABLE the
    /// cooldown for every array from that moment on - a panic anywhere would
    /// turn the guard against retrigger storms off, permanently, and the
    /// symptom would be a node spawning mover jobs in a loop with nothing in
    /// the log to connect it to the panic. Failing closed only ever delays a
    /// move the scheduled run makes anyway.
    pub fn cooled_down(&self, array: &str) -> bool {
        self.idle_for(array, MOVER_RETRIGGER_COOLDOWN)
    }
}

// =============================================================================
// Folder usage (n11 "Foldery", column "Użycie")
// =============================================================================

/// How often an array's folders are measured.
///
/// A folder's bytes are known only by a WALK of every data and cache branch
/// (XFS/ext4 keep no per-directory total), and the walk is not free: measured
/// (2026-09-25, XFS on NVMe) at 0.9-1.6 µs per entry warm, i.e. ~0.5 s per
/// 300 000 files, while a cold walk of HDD branches costs a seek per
/// directory and per inode cluster - minutes for a large library, and every
/// sleeping data disk spun up. Six hours keeps the figure within one working
/// day of the truth without waking an idle array's disks more than four
/// times a day. A mover run does not make it stale: it moves a folder's
/// bytes between that folder's branches, and the sum is over all of them.
pub const FOLDER_USAGE_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How soon a folder the last measurement did not know (created since), or a
/// measurement that failed, is measured again.
pub const FOLDER_USAGE_RETRY: Duration = Duration::from_secs(30 * 60);

/// The core's wait for one measurement: the helper's own deadline plus the
/// time to enter the namespace and answer.
const FOLDER_USAGE_TIMEOUT: Duration =
    Duration::from_secs(tentanas_helper::elastic::USAGE_DEADLINE_SECS + 120);

/// One folder's figure from a measurement. Serialized only into the node's
/// own settings (`FOLDER_USAGE_SETTING`), never onto the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderFigure {
    Bytes(u64),
    Gap(tentanas_helper::elastic::ElasticFolderGap),
    /// A folder whose NAME the helper's walk refuses (a control character,
    /// over 255 bytes - an NFS client can create one). It is left out of the
    /// request so it cannot take the other folders' figures down with it.
    NameRefused,
}

/// What the node last measured of one array's folders.
#[derive(Debug, Clone, Default)]
struct FolderUsageReading {
    /// The last SUCCESSFUL measurement: when (process clock, and RFC 3339 for
    /// the wire) and each folder's figure. A later failure keeps it - an old
    /// figure with its date is truer than none.
    measured: Option<(Instant, String, BTreeMap<String, FolderFigure>)>,
    /// When the last attempt failed, and it failed after `measured`.
    failed_at: Option<Instant>,
}

/// The settings key the last successful measurement of an array is kept
/// under (critic wave 7, MINOR 8), followed by the array id.
const FOLDER_USAGE_SETTING: &str = "folder_usage:";

/// The persisted form of a successful measurement: its date and figures.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct StoredFolderUsage {
    measured_at: String,
    figures: BTreeMap<String, FolderFigure>,
}

/// Whether a reading holds a gap that says a branch was not mounted - a
/// passing state, measured again after `FOLDER_USAGE_RETRY` (MINOR 5).
fn has_unmounted_gap(figures: &BTreeMap<String, FolderFigure>) -> bool {
    figures
        .values()
        .any(|f| *f == FolderFigure::Gap(tentanas_helper::elastic::ElasticFolderGap::NotMounted))
}

/// The per-array folder measurements of this process, keyed by array id (a
/// name can be reused by a new array; its id cannot).
///
/// Held in memory, and each successful measurement is also written to the
/// node's settings (critic wave 7, MINOR 8): a restart would otherwise walk
/// every array again on its first pass - each deploy spinning up every HDD
/// branch. The pass seeds an array it has no reading of from that record
/// (`seed`), with the record's own age, so the six-hour pacing survives the
/// restart. A READ NEVER MEASURES - `fill_folder_usage` only copies what is
/// here onto the wire, and only the scheduler's pass (`run_folder_usage_pass`)
/// walks, at most once per `FOLDER_USAGE_EVERY`.
#[derive(Debug, Default)]
pub struct FolderUsageCache {
    readings: Mutex<BTreeMap<String, FolderUsageReading>>,
    /// One pass at a time: a pass can outlive the tick that started it.
    running: std::sync::atomic::AtomicBool,
}

impl FolderUsageCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn global() -> &'static Self {
        static CACHE: OnceLock<FolderUsageCache> = OnceLock::new();
        CACHE.get_or_init(FolderUsageCache::new)
    }

    /// Whether `folders` of this array should be measured now: never measured,
    /// the last measurement older than `every`, or a folder it did not cover
    /// (or its own failure) older than `retry`. A poisoned lock answers
    /// `false` - an unknown cache must not turn the pacing off.
    pub fn due(
        &self,
        array_id: &str,
        folders: &BTreeSet<String>,
        every: Duration,
        retry: Duration,
    ) -> bool {
        let Ok(readings) = self.readings.lock() else {
            return false;
        };
        let Some(reading) = readings.get(array_id) else {
            return true;
        };
        if reading.failed_at.is_some_and(|at| at.elapsed() < retry) {
            return false;
        }
        match &reading.measured {
            None => true,
            Some((at, _, figures)) => {
                at.elapsed() >= every
                    || (at.elapsed() >= retry && folders.iter().any(|f| !figures.contains_key(f)))
                    || reading.failed_at.is_some()
            }
        }
    }

    /// Records a pass's outcome; a successful one is returned in its
    /// persisted form for the caller to store.
    fn record(
        &self,
        array_id: &str,
        outcome: Result<BTreeMap<String, FolderFigure>, ()>,
    ) -> Option<StoredFolderUsage> {
        let Ok(mut readings) = self.readings.lock() else {
            return None;
        };
        let reading = readings.entry(array_id.to_string()).or_default();
        match outcome {
            Ok(figures) => {
                // A branch that was not mounted is a passing state (a
                // Restore, a disk being replaced), not a measurement: the
                // folders it covered are measured again after
                // `FOLDER_USAGE_RETRY`, not after six hours (MINOR 5).
                let unmounted = has_unmounted_gap(&figures);
                let measured_at = super::db::now();
                let stored = StoredFolderUsage {
                    measured_at: measured_at.clone(),
                    figures: figures.clone(),
                };
                reading.measured = Some((Instant::now(), measured_at, figures));
                reading.failed_at = unmounted.then(Instant::now);
                Some(stored)
            }
            Err(()) => {
                reading.failed_at = Some(Instant::now());
                None
            }
        }
    }

    /// Gives an array this process has no reading of the last measurement
    /// the node stored, aged by its date. Nothing when the process already
    /// has a reading, the record is missing or unreadable, or its date is in
    /// the future (a clock step): the array is then simply measured.
    fn seed(&self, db: &DbPool, array_id: &str) {
        if self
            .readings
            .lock()
            .map_or(true, |readings| readings.contains_key(array_id))
        {
            return;
        }
        let Ok(Some(text)) = store::setting(db, &format!("{FOLDER_USAGE_SETTING}{array_id}"))
        else {
            return;
        };
        let Ok(stored) = serde_json::from_str::<StoredFolderUsage>(&text) else {
            return;
        };
        let Ok(at) = chrono::DateTime::parse_from_rfc3339(&stored.measured_at) else {
            return;
        };
        let Ok(age) = (chrono::Utc::now() - at.with_timezone(&chrono::Utc)).to_std() else {
            return;
        };
        let Some(instant) = Instant::now().checked_sub(age) else {
            return;
        };
        let Ok(mut readings) = self.readings.lock() else {
            return;
        };
        let reading = readings.entry(array_id.to_string()).or_default();
        if reading.measured.is_none() && reading.failed_at.is_none() {
            reading.failed_at = has_unmounted_gap(&stored.figures).then_some(instant);
            reading.measured = Some((instant, stored.measured_at, stored.figures));
        }
    }
}

/// One folder's usage as the wire carries it: (bytes, measured at, reasons).
fn folder_usage_wire(
    cache: &FolderUsageCache,
    array_id: Option<&str>,
    folder: &str,
) -> (Option<u64>, Option<String>, Vec<NasHealthReason>) {
    let pending = || vec![super::disks::coded_reason("folder_usage_pending", &[])];
    let readings = match cache.readings.lock() {
        Ok(readings) => readings,
        Err(_) => return (None, None, pending()),
    };
    let reading = array_id.and_then(|id| readings.get(id));
    let measured = reading.and_then(|r| r.measured.as_ref());
    match measured.and_then(|(_, at, figures)| figures.get(folder).map(|f| (at, f))) {
        Some((at, FolderFigure::Bytes(bytes))) => (Some(*bytes), Some(at.clone()), Vec::new()),
        Some((_, FolderFigure::Gap(gap))) => {
            use tentanas_helper::elastic::ElasticFolderGap as G;
            let reason = match gap {
                G::OverBudget => super::disks::coded_reason(
                    "folder_usage_over_budget",
                    &[
                        (
                            "entries",
                            tentanas_helper::elastic::USAGE_ENTRY_LIMIT.to_string(),
                        ),
                        (
                            "minutes",
                            (tentanas_helper::elastic::USAGE_DEADLINE_SECS / 60).to_string(),
                        ),
                    ],
                ),
                G::Unreadable => super::disks::coded_reason("folder_usage_unreadable", &[]),
                G::NotMounted => super::disks::coded_reason("folder_usage_not_mounted", &[]),
            };
            (None, None, vec![reason])
        }
        Some((_, FolderFigure::NameRefused)) => (
            None,
            None,
            vec![super::disks::coded_reason("folder_usage_name_refused", &[])],
        ),
        // Not covered by any measurement: a failure says so; otherwise the
        // folder simply waits for its first one.
        None if reading.is_some_and(|r| r.failed_at.is_some()) => (
            None,
            None,
            vec![super::disks::coded_reason("folder_usage_failed", &[])],
        ),
        None => (None, None, pending()),
    }
}

/// Copies the cached measurement of `array` onto its wire folders. Reads the
/// cache and nothing else - it is on the n11 poll.
pub fn fill_folder_usage(
    wire: &mut NasElasticArray,
    array: &ElasticArrayRow,
    cache: &FolderUsageCache,
) {
    for folder in wire.folders.iter_mut() {
        let (bytes, at, reasons) = folder_usage_wire(cache, array.array_id(), &folder.name);
        folder.used_bytes = bytes;
        folder.used_measured_at = at;
        folder.used_reasons = reasons;
    }
}

/// The helper's walk behind `run_folder_usage_pass`. A trait so the pass is
/// tested against a real database with canned answers: a unit test has no
/// helper to ask.
pub(crate) trait FolderUsageProber {
    async fn measure(
        &self,
        array: &ElasticArrayRow,
        folders: &[String],
    ) -> Result<tentanas_helper::elastic::ElasticFolderUsage>;
}

pub(crate) struct HelperFolderUsageProber<'a> {
    pub db: &'a DbPool,
}

impl FolderUsageProber for HelperFolderUsageProber<'_> {
    async fn measure(
        &self,
        array: &ElasticArrayRow,
        folders: &[String],
    ) -> Result<tentanas_helper::elastic::ElasticFolderUsage> {
        let spec = array.persisted_spec()?;
        let command = HelperCommand::ElasticFolderUsage {
            array_id: spec.array_id.clone(),
            owner: spec.owner.clone(),
            folders: folders.to_vec(),
        };
        let (out, _) =
            super::broker::run_privileged(self.db, &command, None, FOLDER_USAGE_TIMEOUT).await?;
        ensure!(
            out.success() && out.stdout.len() < 256 * 1024,
            "The array's folders could not be measured (code {})",
            out.code
        );
        Ok(serde_json::from_str(&out.stdout)?)
    }
}

/// The helper's answer, held to the question: one entry per folder asked, in
/// order, each with exactly one of a figure and a gap. Anything else is not a
/// measurement of these folders.
fn folder_figures(
    folders: &[String],
    usage: tentanas_helper::elastic::ElasticFolderUsage,
) -> Result<BTreeMap<String, FolderFigure>> {
    ensure!(
        usage.folders.len() == folders.len(),
        "the folder measurement does not answer the question asked"
    );
    let mut figures = BTreeMap::new();
    for (asked, answer) in folders.iter().zip(usage.folders) {
        ensure!(
            &answer.name == asked,
            "the folder measurement does not answer the question asked"
        );
        let figure = match (answer.bytes, answer.gap) {
            (Some(bytes), None) => FolderFigure::Bytes(bytes),
            (None, Some(gap)) => FolderFigure::Gap(gap),
            _ => anyhow::bail!("the measurement of folder {asked} contradicts itself"),
        };
        figures.insert(answer.name, figure);
    }
    Ok(figures)
}

/// Measures the folders of every array that is due (`FolderUsageCache::due`).
///
/// Skipped: a disabled array, one whose create has not completed, one whose
/// folder list is unknown or empty, and one with an operation running - a
/// Restore or a disk replacement changes the very mounts the walk reads.
pub(crate) async fn run_folder_usage_pass(
    db: &DbPool,
    arrays: &[ElasticArrayRow],
    cache: &FolderUsageCache,
    prober: &impl FolderUsageProber,
) {
    for array in arrays {
        let Some(array_id) = array.array_id() else {
            continue;
        };
        if !array.enabled
            || array.state == "creating"
            || array.creation_unfinished
            || !array.folders_known
            || array.folders.is_empty()
        {
            continue;
        }
        cache.seed(db, array_id);
        let all: Vec<String> = array.folders.iter().map(|f| f.name.clone()).collect();
        let set: BTreeSet<String> = all.iter().cloned().collect();
        // A name the helper would refuse is asked about by nobody: one such
        // folder used to make the helper refuse the whole request, so the
        // array had no figures at all, retried every 30 min for ever
        // (MINOR 6). It gets a reason of its own; the others are measured.
        let (folders, refused): (Vec<String>, Vec<String>) = all.into_iter().partition(|name| {
            tentanas_helper::elastic::validate_usage_folders(std::slice::from_ref(name)).is_ok()
        });
        if !cache.due(array_id, &set, FOLDER_USAGE_EVERY, FOLDER_USAGE_RETRY) {
            continue;
        }
        match store::elastic_operation_running(db, array_id) {
            Ok(false) => {}
            Ok(true) => continue,
            Err(e) => {
                tracing::warn!(
                    "tentanas folder usage: operations of {} unreadable: {e}",
                    array.name
                );
                continue;
            }
        }
        let measured = if folders.is_empty() {
            Ok(BTreeMap::new())
        } else {
            prober
                .measure(array, &folders)
                .await
                .and_then(|usage| folder_figures(&folders, usage))
        };
        let outcome = match measured {
            Ok(mut figures) => {
                figures.extend(
                    refused
                        .iter()
                        .map(|name| (name.clone(), FolderFigure::NameRefused)),
                );
                Ok(figures)
            }
            Err(e) => {
                tracing::warn!(
                    "tentanas folder usage: folders of {} not measured: {e}",
                    array.name
                );
                Err(())
            }
        };
        if let Some(stored) = cache.record(array_id, outcome) {
            let stored = serde_json::to_string(&stored)
                .map_err(anyhow::Error::from)
                .and_then(|text| {
                    store::set_setting(db, &format!("{FOLDER_USAGE_SETTING}{array_id}"), &text)
                });
            if let Err(e) = stored {
                tracing::warn!(
                    "tentanas folder usage: reading of {} not stored: {e}",
                    array.name
                );
            }
        }
    }
}

/// Starts `run_folder_usage_pass` in the background unless one still runs.
/// A cold walk can take minutes, and the scheduler's tick must not wait for it.
pub fn spawn_folder_usage_pass(db: &DbPool, arrays: Vec<ElasticArrayRow>) {
    use std::sync::atomic::Ordering;
    let cache = FolderUsageCache::global();
    if cache.running.swap(true, Ordering::SeqCst) {
        return;
    }
    // Cleared on drop, so a pass that panics does not stop every later one.
    struct Running(&'static FolderUsageCache);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.running.store(false, Ordering::SeqCst);
        }
    }
    let running = Running(cache);
    let db = db.clone();
    tokio::spawn(async move {
        let _running = running;
        run_folder_usage_pass(&db, &arrays, cache, &HelperFolderUsageProber { db: &db }).await;
    });
}

// =============================================================================
// The wizard: refusals, warnings and the plan
// =============================================================================

/// The device a branch is mounted by: `/dev/disk/by-id/…` when this node
/// publishes one, the kernel name only as a fallback.
///
/// `BranchRow::device` documented this and `plan_layout` did not do it - it
/// copied `NasDisk::path`, which is `/dev/sdg`. Kernel names are assigned in
/// discovery order and a controller that enumerates differently after a
/// reboot renames them. `plan_mount` runs unattended on exactly that reboot,
/// would mount whatever now answers to `sdg` into the branch directory of the
/// disk that used to, and mergerfs would serve the result as part of the
/// array - with snapraid's parity computed against the disk that is no longer
/// there. The ZFS path in this same application has gone through
/// `zfs::stable_device_path` from the start; there is no reason for this one
/// to be the exception, and every reason for it not to be.
fn branch_device(disk: &NasDisk) -> String {
    super::zfs::stable_device_path(&disk.name)
}

/// A refusal, built where the rule lives so the sentence and the machine code
/// cannot drift apart.
fn refuse(
    code: &str,
    disk: &NasDisk,
    params: &[(&str, String)],
    detail: String,
) -> NasElasticRefusal {
    NasElasticRefusal {
        code: code.to_string(),
        disk_id: disk.disk_id.clone(),
        disk_name: disk.name.clone(),
        detail,
        params: refusal_params(params),
    }
}

/// A refusal's parameters, as the wire carries them.
fn refusal_params(params: &[(&str, String)]) -> BTreeMap<String, String> {
    params
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

/// `conflicting_owner` as a code the wizard words: the kind of owner
/// ('spare' | 'pool' | 'md' | 'system' | 'mounted' | 'used' | 'remote') and the name it
/// goes by ('' when it has none). One rule, two spellings - kept beside the
/// sentence so the two cannot drift.
pub fn conflicting_owner_code(disk: &NasDisk) -> Option<(&'static str, String)> {
    let named = |name: Option<&String>| name.cloned().unwrap_or_default();
    if disk.vdev_role == "spare" {
        return Some(("spare", named(disk.member_of.as_ref())));
    }
    match disk.role.as_str() {
        "pool_member" => Some(("pool", named(disk.member_of.as_ref()))),
        "array_member" => Some(("md", named(disk.member_of.as_ref()))),
        "system" => Some(("system", String::new())),
        "mounted" => Some(("mounted", named(disk.mountpoints.first()))),
        "used" => Some(("used", String::new())),
        // A LUN another target serves to this node (`disks::mark_remote`).
        super::disks::ROLE_REMOTE => Some(("remote", String::new())),
        _ => None,
    }
}

/// Whether a disk is already owned by something else, and by what.
///
/// §5.3: a disk in an Elastic Array cannot be in a ZFS pool or be a spare. The
/// conflicting owner is NAMED, because "this disk is in use" sends an admin
/// hunting and "this disk is in the pool tank" does not. The inventory's
/// `role` is the authority - it is derived from what `lsblk` and `zpool`
/// actually report, not from what this app remembers writing.
///
/// ONE rule (wave-6 critic MINOR 9): the sentence is worded from
/// `conflicting_owner_code`, the rule itself, so the refusal and its words
/// cannot disagree about whether a disk is in use.
pub fn conflicting_owner(disk: &NasDisk) -> Option<String> {
    let (kind, name) = conflicting_owner_code(disk)?;
    let named = |with: String, without: &str| {
        if name.is_empty() {
            without.to_string()
        } else {
            with
        }
    };
    Some(match kind {
        "spare" => named(format!("a hot spare of pool {name}"), "a hot spare"),
        "pool" => named(
            format!("a member of ZFS pool {name}"),
            "a member of a ZFS pool",
        ),
        "md" => named(
            format!("a member of md array {name}"),
            "a member of an md array",
        ),
        "system" => "carrying this node's running system".to_string(),
        "mounted" => named(format!("mounted at {name}"), "mounted"),
        "remote" => {
            "a remote disk (an iSCSI/NVMe-oF LUN this node reaches as a client)".to_string()
        }
        _ => "holding a filesystem or partitions".to_string(),
    })
}

/// Whether two inventory rows are the same piece of hardware, and by which
/// identity they were recognised as one.
///
/// Identity, in falling order of how much it proves: a WWN is assigned by the
/// device itself, a serial by its maker, and the `/dev` path is the weakest of
/// the three but catches a list that simply repeats an entry. Empty strings
/// prove nothing and are skipped - two disks that both report no serial are
/// not the same disk, and a check that concluded they were would refuse
/// perfectly good arrays on cheap hardware.
pub fn same_device(a: &NasDisk, b: &NasDisk) -> Option<String> {
    match (a.wwn.as_deref(), b.wwn.as_deref()) {
        (Some(x), Some(y)) if !x.is_empty() && x == y => return Some(format!("WWN {x}")),
        _ => {}
    }
    if !a.serial.is_empty() && a.serial == b.serial {
        return Some(format!("serial {}", a.serial));
    }
    if !a.path.is_empty() && a.path == b.path {
        return Some(format!("device {}", a.path));
    }
    None
}

/// Everything that stops this layout from being created.
///
/// A hard refusal with a named reason, never a warning - §5.3 is explicit
/// about the parity rule, and a warning an admin can click past on a parity
/// disk that is too small produces an array whose parity silently protects
/// nothing.
///
/// `taken` is the disk ids already claimed by other arrays on this node, which
/// the inventory cannot know until the store exists. `reserved` is every name
/// already mounted under `/mnt/` - the ZFS pools and the other arrays.
pub fn layout_refusals(
    name: &str,
    data: &[NasDisk],
    parity: &[NasDisk],
    cache: &[NasDisk],
    taken: &BTreeSet<String>,
    reserved: &BTreeSet<String>,
) -> Vec<NasElasticRefusal> {
    let mut out = Vec::new();

    if cache.len() > 1 {
        out.push(NasElasticRefusal {
            code: "too_many_cache_disks".to_string(),
            detail: "an Elastic Array takes at most one cache disk".to_string(),
            params: refusal_params(&[("count", cache.len().to_string())]),
            ..Default::default()
        });
    }

    if !name.is_empty()
        && (tentanas_helper::elastic::validate_array_name(name).is_err()
            || matches!(name, "tentanas" | "tentanas-branches"))
    {
        out.push(NasElasticRefusal {
            code: "name_invalid".to_string(),
            detail: format!(
                "'{name}' cannot be an array name: it becomes a directory under /mnt, a \
                 directory under the branch root and a file name"
            ),
            params: refusal_params(&[("name", name.to_string())]),
            ..Default::default()
        });
    }
    // An array and a ZFS pool share ONE mountpoint namespace, which is what
    // lets n05 list them in one table and lets a share name either without
    // knowing which it is. It is also why this is a refusal and not a
    // warning: mounting a mergerfs union at `/mnt/media` over a mounted pool
    // called `media` hides the pool's data behind the union and sends every
    // subsequent write into the union instead of the pool.
    if !name.is_empty() && reserved.contains(name) {
        out.push(NasElasticRefusal {
            code: "name_taken".to_string(),
            detail: format!(
                "'{name}' is already mounted at {}: a pool and an array cannot share a \
                 mountpoint, and the union would hide what is under it",
                union_path(name)
            ),
            params: refusal_params(&[("name", name.to_string()), ("path", union_path(name))]),
            ..Default::default()
        });
    }
    if data.is_empty() {
        out.push(NasElasticRefusal {
            code: "no_data_disks".to_string(),
            detail: "an Elastic Array needs at least one data disk".to_string(),
            ..Default::default()
        });
    }
    if parity.len() > tentanas_helper::elastic::MAX_PARITY {
        out.push(NasElasticRefusal {
            code: "too_many_parity".to_string(),
            detail: format!(
                "{} parity disks: this array supports at most {}",
                parity.len(),
                tentanas_helper::elastic::MAX_PARITY
            ),
            params: refusal_params(&[
                ("count", parity.len().to_string()),
                ("max", tentanas_helper::elastic::MAX_PARITY.to_string()),
            ]),
            ..Default::default()
        });
    }

    // One disk in two roles would be formatted twice by the same plan.
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for (role, disks) in [("data", data), ("parity", parity), ("cache", cache)] {
        for disk in disks {
            if let Some(previous) = seen.insert(disk.disk_id.as_str(), role) {
                out.push(refuse(
                    "disk_repeated",
                    disk,
                    &[
                        ("first_role", previous.to_string()),
                        ("role", role.to_string()),
                    ],
                    format!("{} is picked as {previous} and as {role}", disk.name),
                ));
            }
        }
    }

    // Różne identyfikatory inwentarza mogą wskazywać ten sam nośnik; jego
    // powtórne użycie w dowolnej roli pozwoliłoby formatować go wielokrotnie.
    let selected: Vec<(&str, &NasDisk)> = [("data", data), ("parity", parity), ("cache", cache)]
        .into_iter()
        .flat_map(|(role, disks)| disks.iter().map(move |disk| (role, disk)))
        .collect();
    for (i, (a_role, a)) in selected.iter().enumerate() {
        for (b_role, b) in selected.iter().skip(i + 1) {
            if a.disk_id == b.disk_id {
                continue;
            }
            let Some(shared) = same_device(a, b) else {
                continue;
            };
            out.push(refuse(
                if *a_role == "data" && *b_role == "data" {
                    "data_disks_same_device"
                } else {
                    "disk_repeated"
                },
                b,
                // The shared identity (a WWN, a serial) stays in the node's
                // sentence: the screen names the two disks, not the id.
                &[
                    ("other", a.name.clone()),
                    ("other_role", a_role.to_string()),
                    ("role", b_role.to_string()),
                ],
                format!(
                    "{} ({a_role}) and {} ({b_role}) are the same device ({shared}): \
                     one device cannot take two places in an array",
                    a.name, b.name
                ),
            ));
        }
    }

    for (role, disks) in [("data", data), ("parity", parity), ("cache", cache)] {
        for disk in disks {
            if taken.contains(&disk.disk_id) {
                out.push(refuse(
                    "disk_in_use",
                    disk,
                    &[("owner", "elastic".to_string()), ("role", role.to_string())],
                    format!("{} already belongs to another Elastic Array", disk.name),
                ));
                continue;
            }
            // Keyed on the rule alone: the sentence is worded from it.
            if let Some((kind, owner_name)) = conflicting_owner_code(disk) {
                let owner = conflicting_owner(disk).unwrap_or_default();
                out.push(refuse(
                    "disk_in_use",
                    disk,
                    &[("owner", kind.to_string()), ("owner_name", owner_name), ("role", role.to_string())],
                    format!("{} is {owner} - a disk belongs to one of them, not both (the {role} role of this array would erase it)", disk.name),
                ));
            }
        }
    }

    // THE parity rule of §5.3. Every parity disk must be at least as large as
    // the LARGEST data disk, because SnapRAID's parity is computed block for
    // block across the data disks and a parity file cannot be shorter than
    // the longest one it covers.
    //
    // MEASURED (2026-09-06, snapraid 14.7): snapraid does NOT check this. A
    // 64 MiB parity file was configured against a 200 MiB data disk holding
    // 40 MiB, and the sync succeeded (`Resizing...`). The measurement is
    // narrow - it shows there is no capacity check at configuration time and
    // none at sync time while the data still fits - but the consequence is
    // not: THIS REFUSAL IS THE ONLY WARNING THE ADMIN EVER GETS. snapraid
    // will refuse once the data outgrows the parity disk, months later, at
    // the moment the array most needs to be protected. Hence a refusal here
    // and never a warning somebody can click past.
    if let Some(largest) = data.iter().map(|d| d.size_bytes).max() {
        for disk in parity {
            if disk.size_bytes < largest {
                out.push(refuse(
                    "parity_too_small",
                    disk,
                    &[
                        ("size", disk.size_bytes.to_string()),
                        ("largest", largest.to_string()),
                    ],
                    format!(
                        "{} holds {} and the largest data disk holds {}: a parity disk must be \
                         at least as large as the largest data disk, or it cannot cover it",
                        disk.name,
                        human_bytes(disk.size_bytes),
                        human_bytes(largest)
                    ),
                ));
            }
        }
    }
    out
}

/// Things an admin should know and may still choose, as the node's English
/// (`warnings`, for an older screen) - one sentence per code of
/// `layout_warning_codes`.
fn layout_warnings(data: &[NasDisk], parity: &[NasDisk], cache: &[NasDisk]) -> Vec<String> {
    layout_warning_codes(data, parity, cache)
        .iter()
        .map(layout_warning_sentence)
        .collect()
}

/// The same warnings as CODES the wizard words in the reader's language:
/// - `no_parity` {} - no protection at all;
/// - `parity_tight` {disk} - a parity disk only just as large as the largest
///   data disk;
/// - `no_cache` {} - nothing for the mover to do;
/// - `unhealthy_disks` {disks} - kernel names SMART warns about, comma-separated;
/// - `mixed_sizes` {} - the data disks differ in size, which is the point of
///   this array kind.
pub fn layout_warning_codes(
    data: &[NasDisk],
    parity: &[NasDisk],
    cache: &[NasDisk],
) -> Vec<NasHealthReason> {
    let mut out = Vec::new();
    if parity.is_empty() {
        out.push(super::disks::coded_reason("no_parity", &[]));
    }
    // A parity disk exactly the size of the largest data disk passes the hard
    // rule and can still come up short: the parity FILE lives on a
    // filesystem, and the filesystem's own metadata takes space the file
    // cannot have. Not a refusal - it may well fit - but it is the failure an
    // admin discovers weeks later, on the first sync that fills the disk.
    if let Some(largest) = data.iter().map(|d| d.size_bytes).max() {
        for disk in parity {
            if disk.size_bytes >= largest && disk.size_bytes < largest + largest / 100 {
                out.push(super::disks::coded_reason(
                    "parity_tight",
                    &[("disk", disk.name.clone())],
                ));
            }
        }
    }
    if cache.is_empty() {
        out.push(super::disks::coded_reason("no_cache", &[]));
    }
    let unhealthy: Vec<&str> = data
        .iter()
        .chain(parity.iter())
        .chain(cache.iter())
        .filter(|d| matches!(d.health.as_str(), "warning" | "critical"))
        .map(|d| d.name.as_str())
        .collect();
    if !unhealthy.is_empty() {
        out.push(super::disks::coded_reason(
            "unhealthy_disks",
            &[("disks", unhealthy.join(", "))],
        ));
    }
    // Mixed sizes are the POINT of this array kind, so they are not warned
    // about the way a ZFS vdev warns about them - the note says the opposite
    // of the ZFS one on purpose.
    if data.len() > 1 {
        let smallest = data.iter().map(|d| d.size_bytes).min().unwrap_or(0);
        let largest = data.iter().map(|d| d.size_bytes).max().unwrap_or(0);
        if largest > smallest {
            out.push(super::disks::coded_reason("mixed_sizes", &[]));
        }
    }
    out
}

/// The English of one `layout_warning_codes` entry, as the wizard used to
/// show it.
fn layout_warning_sentence(code: &NasHealthReason) -> String {
    let param = |key: &str| super::disks::reason_param(code, key).to_string();
    match code.code.as_str() {
        "no_parity" => {
            "no parity disk: this array has no protection at all, and losing one data disk \
             loses that disk's files"
                .to_string()
        }
        "parity_tight" => format!(
            "{} is only just as large as the largest data disk: the parity file has to \
             fit on a filesystem, and its metadata may leave too little room",
            param("disk")
        ),
        "no_cache" => {
            "no cache disk: there is nothing for the mover to do, and new files are written \
             straight to the data disks"
                .to_string()
        }
        "unhealthy_disks" => format!(
            "SMART warnings on {}: building an array on a disk that is already failing starts \
             it degraded",
            param("disks")
        ),
        "mixed_sizes" => {
            "the data disks are different sizes, and every byte of each of them is used: \
             that is what this array kind is for"
                .to_string()
        }
        other => other.to_string(),
    }
}

/// The wizard's whole answer for a set of picked disks.
///
/// `tools` is injected so a preview can be rendered on a node that does not
/// have mergerfs or snapraid installed yet - refusing to SHOW an admin the
/// plan because the tool is missing is backwards, since the plan is what tells
/// them to install it.
#[allow(clippy::too_many_arguments)]
pub fn plan_layout(
    name: &str,
    filesystem: &str,
    data: &[NasDisk],
    parity: &[NasDisk],
    cache: &[NasDisk],
    taken: &BTreeSet<String>,
    reserved: &BTreeSet<String>,
    // `available_filesystems`: what this node can actually make, from
    // `capabilities().filesystems`. Empty means "nobody asked", and the
    // availability check is then skipped rather than refusing everything.
    available_filesystems: &[String],
    tools: &Tools,
) -> NasElasticPlan {
    let mut refusals = layout_refusals(name, data, parity, cache, taken, reserved);
    // THE FILESYSTEM WAS NEVER CHECKED, and an empty refusal list is the
    // protocol's word for "the create button is live". A request naming
    // `btrfs` used to sail past every rule here, fail inside `plan_create`,
    // land in the `Err` arm below - and come back with NO refusals and an
    // enabled button over a plan that cannot run.
    let wanted = if filesystem.is_empty() {
        "xfs"
    } else {
        filesystem
    };
    if !tentanas_helper::elastic::FILESYSTEMS.contains(&wanted) {
        refusals.push(NasElasticRefusal {
            code: "filesystem_invalid".to_string(),
            params: refusal_params(&[("filesystem", wanted.to_string())]),
            detail: format!(
                "'{wanted}' is not a filesystem this app makes: an Elastic Array data disk \
                 carries {} so it stays readable on its own",
                tentanas_helper::elastic::FILESYSTEMS.join(" or ")
            ),
            ..Default::default()
        });
    } else if !available_filesystems.is_empty()
        && !available_filesystems.iter().any(|f| f == wanted)
    {
        refusals.push(NasElasticRefusal {
            code: "filesystem_unavailable".to_string(),
            params: refusal_params(&[("filesystem", wanted.to_string())]),
            detail: format!(
                "mkfs.{wanted} is not installed on this node, so no disk of this array can \
                 be prepared"
            ),
            ..Default::default()
        });
    }
    let warnings = layout_warnings(data, parity, cache);
    let warning_codes = layout_warning_codes(data, parity, cache);

    let usable: u64 = data.iter().map(|d| d.size_bytes).sum();
    let parity_bytes: u64 = parity.iter().map(|d| d.size_bytes).sum();
    let cache_bytes: u64 = cache.iter().map(|d| d.size_bytes).sum();

    let array_name = if name.is_empty() { "array" } else { name };
    let row = ElasticArrayRow {
        name: array_name.to_string(),
        enabled: true,
        filesystem: if filesystem.is_empty() {
            "xfs".to_string()
        } else {
            filesystem.to_string()
        },
        branches: data
            .iter()
            .map(|d| BranchRow {
                disk_id: d.disk_id.clone(),
                name: d.name.clone(),
                device: branch_device(d),
                role: "data".to_string(),
            })
            .chain(cache.iter().map(|d| BranchRow {
                disk_id: d.disk_id.clone(),
                name: d.name.clone(),
                device: branch_device(d),
                role: "cache".to_string(),
            }))
            .collect(),
        parity: parity
            .iter()
            .enumerate()
            .map(|(i, d)| ParityRow {
                disk_id: d.disk_id.clone(),
                name: d.name.clone(),
                device: branch_device(d),
                index: (i + 1) as u8,
            })
            .collect(),
        mover: MoverConfig::default(),
        ..Default::default()
    };

    // A refused layout gets NO plan and NO wipe list. The two are the same
    // decision: the plan is what would run, and nothing would run - offering
    // the steps next to the refusal invites the reading that they are one
    // click away.
    let (steps_preview, wiped) = if refusals.is_empty() {
        match tentanas_helper::elastic::plan_create(&row.spec(), tools) {
            Ok(steps) => (
                tentanas_helper::elastic::render(&steps),
                tentanas_helper::elastic::wiped_devices(&steps),
            ),
            // A spec the helper refuses after the model accepted it is a
            // disagreement between the two - and it has to become a REFUSAL,
            // not a sentence in the preview box. The protocol says an empty
            // `refusals` means the create button is live, so leaving this arm
            // without one offered the admin a button over a plan the node had
            // already declined to build. The admin still sees the helper's
            // own words, in the place that stops the button.
            Err(e) => {
                refusals.push(NasElasticRefusal {
                    code: "plan_failed".to_string(),
                    detail: format!("this layout cannot be turned into a plan: {e}"),
                    ..Default::default()
                });
                (String::new(), Vec::new())
            }
        }
    } else {
        (String::new(), Vec::new())
    };

    NasElasticPlan {
        usable_bytes: usable,
        raw_bytes: usable + parity_bytes + cache_bytes,
        parity_bytes,
        cache_bytes,
        fault_tolerance: parity.len().min(u8::MAX as usize) as u8,
        refusals,
        warnings,
        union_path: union_path(array_name),
        wiped_devices: wiped,
        steps_preview,
        warning_codes,
    }
}

/// `4.0 TB` - decimal, the way a disk is sold and the way the wizard names it.
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

// =============================================================================
// "Installed" is not "working": the snapraid health probe
// =============================================================================

/// What a health probe of the snapraid binary concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolHealth {
    /// It ran and did the work.
    Working,
    /// It is on the node and it does NOT work, with the reason
    /// ('snapraid_killed' {signal?}).
    Broken(CodedText),
    /// The answer does not settle whether the tool works
    /// ('snapraid_probe_unconfirmed' {code}).
    Unknown(CodedText),
}

/// The smallest snapraid configuration that makes the binary do real work.
///
/// WHY THIS EXISTS AT ALL, and it is the same defect family as a measured
/// zero. MEASURED (2026-09-06, snapraid 14.7): a build made with this
/// machine's default flags (`-march=native -O3 -flto`) SEGFAULTS on `status`
/// and on `sync`, while `snapraid --version` answers perfectly happily. So
/// "the binary is present and prints a version" is not evidence that parity
/// works - and a snapraid that crashes is a snapraid that never reports a
/// parity error, which means an array that LOOKS protected and is not. That
/// is the worst thing this application can display. Rebuilding at plain `-O2`
/// fixed it completely, and the AUR package's own self-test caught it, which
/// is the shape this probe copies: run something that computes.
///
/// `--version` is therefore NOT the probe. `status` against a minimal but
/// VALID configuration is, because that is what was measured crashing.
///
/// This is deliberately not `tentanas_helper::elastic::snapraid_config`: that
/// one describes a real array on real branch paths, and the probe must not
/// need either. Kept next to it in spirit, separate in fact.
pub fn probe_config(dir: &std::path::Path) -> String {
    let dir = dir.display();
    // One `push_str` per line, not a multi-line `format!`.
    //
    // The `format!` version indented every directive by nine spaces - the
    // continuation's own leading whitespace, which is inside the literal.
    // MEASURED (2026-09-06, snapraid 14.7): snapraid parses an indented
    // config exactly as it parses a flush one, so nothing would ever have
    // gone wrong at run time and nothing would ever have said so. The only
    // thing it broke was the assertion sharp enough to see it - a
    // `starts_with("data ")` count, which read 0. The loop beside it used
    // `contains("data probe ")`, which indentation is invisible to. That is
    // the lesson worth more than the fix: `contains` passes, `starts_with`
    // catches.
    let mut out = String::new();
    out.push_str("# TentaNas snapraid health probe. Throwaway: nothing here is an array.\n");
    out.push_str(&format!("parity {dir}/parity/snapraid.parity\n"));
    out.push_str(&format!("content {dir}/snapraid.content\n"));
    out.push_str(&format!("data probe {dir}/data\n"));
    out.push_str("blocksize 256\n");
    out
}

/// The argv of the health probe.
pub fn probe_args(config: &std::path::Path) -> Vec<String> {
    vec![
        "-c".to_string(),
        config.display().to_string(),
        "status".to_string(),
    ]
}

/// Co oznacza wynik sondy działającej na minimalnej konfiguracji.
/// Kod 1 jest oczekiwany tylko z diagnostyką braku kopii content na różnych
/// dyskach. Sam komunikat Self-test pojawia się również przed awarią binarki.
pub fn probe_verdict(code: i32, stdout: &str, stderr: &str) -> ToolHealth {
    // Two spellings of "killed by a signal" reach us: `broker::run_unprivileged`
    // reports -1 when the child had no exit status, and a shell-style wrapper
    // reports 128 + signo - 139 for SIGSEGV, which is what was measured.
    if code < 0 || code >= 128 {
        let signal = (code >= 128).then(|| (code - 128).to_string());
        let words = signal
            .as_ref()
            .map(|n| format!(" by signal {n}"))
            .unwrap_or_default();
        let params: Vec<(&str, String)> = signal.into_iter().map(|n| ("signal", n)).collect();
        return ToolHealth::Broken(CodedText::new("snapraid_killed", &params, format!(
            "snapraid is installed but was killed{words} while reading a trivial configuration. A build made with -march=native -O3 -flto is known to segfault on `status` and `sync`; rebuilding at -O2 fixes it. Until then this node cannot sync or scrub and its parity would never report an error, so the array would look protected and would not be."
        )));
    }
    let expected_diagnostic = "You must have at least 2 'content' files in different disks.";
    if code == 0
        || (code == 1
            && stdout
                .lines()
                .chain(stderr.lines())
                .any(|line| line.trim() == expected_diagnostic))
    {
        ToolHealth::Working
    } else {
        ToolHealth::Unknown(CodedText::new(
            "snapraid_probe_unconfirmed",
            &[("code", code.to_string())],
            format!("the SnapRAID probe exited with code {code} without a recognised sign that it works"),
        ))
    }
}

// =============================================================================
// Capabilities
// =============================================================================

// The output borrows from `features`, never from `id`, and with two input
// lifetimes the compiler cannot guess that - E0106. Naming it is the fix;
// eliding it broke the whole crate for every session sharing this tree.
fn feature<'a>(features: &'a [FeatureState], id: &str) -> Option<&'a FeatureState> {
    features.iter().find(|f| f.id == id)
}

/// Whether this node can run an Elastic Array, from the Environment probes
/// rather than from an assumption.
pub fn capabilities(
    features: &[FeatureState],
    has_mkfs: &dyn Fn(&str) -> bool,
) -> NasElasticCapabilities {
    let mergerfs = feature(features, MERGERFS_FEATURE_ID);
    let snapraid = feature(features, SNAPRAID_FEATURE_ID);
    // Only `ok` counts. A row the health probe downgraded to `broken` is
    // present, versioned and unusable, and it must not read as a capability -
    // see `probe_verdict` for why a snapraid that crashes is worse than one
    // that is missing.
    let ok = |f: Option<&FeatureState>| f.is_some_and(|f| f.status == "ok");
    let filesystems: Vec<String> = tentanas_helper::elastic::FILESYSTEMS
        .iter()
        .copied()
        .filter(|fs| has_mkfs(fs))
        .map(String::from)
        .collect();

    // One coded part per missing capability, and the node's English beside
    // it for the tooltip. A tool's part names the tool and its Environment
    // status ('missing', 'broken', …) - the words the Environment tab already
    // has for that row - rather than carrying the row's own sentence, which
    // the tab words from its own codes.
    let mut detail = CodedText::default();
    for (tool, row) in [
        (MERGERFS_FEATURE_ID, mergerfs),
        (SNAPRAID_FEATURE_ID, snapraid),
    ] {
        if ok(row) {
            continue;
        }
        detail = detail.and(match row {
            Some(f) => CodedText::new(
                "elastic_tool_unavailable",
                &[("tool", tool.to_string()), ("status", f.status.clone())],
                format!(
                    "{tool}: {}",
                    if f.detail.is_empty() {
                        f.status.as_str()
                    } else {
                        f.detail.as_str()
                    }
                ),
            ),
            None => CodedText::new(
                "elastic_tool_not_probed",
                &[("tool", tool.to_string())],
                format!("{tool}: not probed"),
            ),
        });
    }
    if filesystems.is_empty() {
        detail = detail.and(CodedText::new(
            "elastic_no_mkfs",
            &[],
            "neither mkfs.xfs nor mkfs.ext4 is installed, so no data disk can be prepared",
        ));
    }

    NasElasticCapabilities {
        mergerfs: ok(mergerfs),
        mergerfs_version: mergerfs.and_then(|f| f.version.clone()).unwrap_or_default(),
        snapraid: ok(snapraid),
        snapraid_version: snapraid.and_then(|f| f.version.clone()).unwrap_or_default(),
        filesystems,
        detail: detail.text,
        reasons: detail.reasons,
    }
}

/// A disk with no other owner: the wizard's candidate list.
pub fn free_disks(disks: &[NasDisk], taken: &BTreeSet<String>) -> Vec<NasDisk> {
    disks
        .iter()
        .filter(|d| conflicting_owner(d).is_none() && !taken.contains(&d.disk_id))
        .cloned()
        .collect()
}

// =============================================================================
// To the wire
// =============================================================================

/// What the screen calls a member: a LIVE kernel name, or nothing.
///
/// The naming rule is `disks::pick_shown_name`: the inventory's name for the
/// `disk_id` first, then the name the helper observed for the member's device
/// in this same read (`observed`). An empty answer means neither source has
/// the disk now; the last-known name then travels separately
/// (`disk_last_name`), so the screen can mark it as last-known instead of
/// presenting it as the current device.
///
/// The rows name members by slot (`d1`, `parity1`) because that is what the
/// branch directory and the snapraid entry are called, and `device` is a
/// by-uuid path - neither is a disk anybody can find in a shelf, and both
/// used to be printed as the disk's name.
fn member_disk_name(
    disks: &BTreeMap<String, NasDisk>,
    disk_id: &str,
    observed: Option<&str>,
) -> String {
    let inventory = disks.get(disk_id).map(|d| d.name.clone());
    match super::disks::pick_shown_name(inventory, observed, || None) {
        super::disks::ShownDiskName::Live(name) => name,
        _ => String::new(),
    }
}

/// Adds the name a member was LAST seen under to every member no live source
/// could name - the third step of the naming rule. The screen marks it as
/// last-known; it is never put into `disk_name`, which is the device now.
pub(crate) fn fill_last_known_names(
    array: &mut NasElasticArray,
    last_known: impl Fn(&str) -> Option<String>,
) {
    let fill = |disk_name: &str, disk_id: &str, into: &mut String| {
        if disk_name.is_empty() {
            *into = last_known(disk_id)
                .map(|n| n.trim().to_string())
                .unwrap_or_default();
        }
    };
    for branch in array
        .data_disks
        .iter_mut()
        .chain(array.cache_disks.iter_mut())
    {
        fill(
            &branch.disk_name,
            &branch.disk_id,
            &mut branch.disk_last_name,
        );
    }
    for parity in array.parity_disks.iter_mut() {
        fill(
            &parity.disk_name,
            &parity.disk_id,
            &mut parity.disk_last_name,
        );
    }
    if let Some(pending) = array.pending_add_disk.as_mut() {
        fill(
            &pending.disk_name,
            &pending.disk_id,
            &mut pending.disk_last_name,
        );
    }
}

fn branch_to_protocol(
    array: &ElasticArrayRow,
    branch: &BranchRow,
    disks: &BTreeMap<String, NasDisk>,
    observed: &ArrayObservation,
) -> NasElasticBranch {
    let mountpoint = if branch.role == "cache" {
        cache_branch_path(&array.name, &branch.name)
    } else {
        data_branch_path(&array.name, &branch.name)
    };
    let probe = observed.probe(&mountpoint);
    let disk = disks.get(&branch.disk_id);
    NasElasticBranch {
        disk_id: branch.disk_id.clone(),
        name: branch.name.clone(),
        device: branch.device.clone(),
        disk_name: member_disk_name(
            disks,
            &branch.disk_id,
            observed.kernel_names.get(&mountpoint).map(String::as_str),
        ),
        disk_last_name: String::new(),
        kind: disk
            .map(|d| d.kind.clone())
            .unwrap_or_else(|| "unknown".to_string()),
        role: branch.role.clone(),
        filesystem: array.filesystem.clone(),
        mountpoint,
        size_bytes: probe.size_bytes,
        used_bytes: probe.used_bytes,
        free_bytes: probe.free_bytes,
        mounted: probe.mounted,
        device_present: probe.device_present,
        // The disk's health is the DISK's, and a disk this node has never
        // read SMART from is 'unknown' rather than 'ok'.
        health: disk
            .map(|d| d.health.clone())
            .unwrap_or_else(|| "unknown".to_string()),
    }
}

pub(crate) fn mover_to_protocol(run: &ElasticMoverRun) -> NasMoverRun {
    let outcome = match run.phase {
        ElasticMoverPhase::Announced | ElasticMoverPhase::Moving | ElasticMoverPhase::Syncing => {
            "running"
        }
        // Stopped with something unresolved; the union keeps serving, and the
        // next run finishes or reverses what it left.
        ElasticMoverPhase::NeedsAttention if run.finished_at.is_none() => "needs_attention",
        // Closed without finishing, by the run after it (or by the Resume of a
        // Hold an older helper left).
        ElasticMoverPhase::NeedsAttention => "failed",
        ElasticMoverPhase::Complete
            if run.skipped_files > 0
                || run.refused_files > 0
                || run.issues.iter().any(|issue| issue.kind == ElasticMoverIssueKind::Attention)
                // Its Sync skipped files that changed while it ran.
                || run.coupled_sync.as_ref().is_some_and(|sync| sync.outcome == ElasticSnapraidOutcome::Partial) =>
        {
            "partial"
        }
        ElasticMoverPhase::Complete => "ok",
    };
    // The wire has no per-file list: refusals and the first reported paths
    // travel in the detail, so a partial run says what it left behind.
    let mut detail = run.detail.clone().unwrap_or_default();
    if run.refused_files > 0 || !run.issues.is_empty() {
        let issues = run
            .issues
            .iter()
            .take(3)
            .map(|issue| format!("{}: {}", issue.path, issue.reason))
            .collect::<Vec<_>>()
            .join("; ");
        let summary = format!(
            "skipped {}, refused {}: {issues}",
            run.skipped_files, run.refused_files
        );
        detail = if detail.is_empty() {
            summary
        } else {
            format!("{detail}; {summary}")
        };
    }
    // Records the helper could neither finish nor withdraw stay listed until
    // an admin acknowledges them; the wire carries them in the detail.
    if !run.stuck_records.is_empty() || run.stuck_hidden > 0 {
        let records = run
            .stuck_records
            .iter()
            .take(3)
            .map(|record| format!("{} (operation {})", record.path, record.operation_id))
            .collect::<Vec<_>>()
            .join("; ");
        // Paths whose full record the helper no longer shows are still skipped.
        let hidden = if run.stuck_hidden > 0 {
            format!(" (+{} without a full record)", run.stuck_hidden)
        } else {
            String::new()
        };
        // What THIS run evicted: a path that left the skip set is no longer
        // skipped at all. The array's lifetime figure lives on the state, not
        // here, so a later clean run says nothing.
        let evicted = if run.stuck_evicted > 0 {
            format!("; evicted from the skip list: {}", run.stuck_evicted)
        } else {
            String::new()
        };
        let listed = if records.is_empty() {
            String::new()
        } else {
            format!(": {records}")
        };
        let summary = format!(
            "stuck records: {}{hidden}{listed}{evicted}",
            run.stuck_records.len()
        );
        detail = if detail.is_empty() {
            summary
        } else {
            format!("{detail}; {summary}")
        };
    }
    NasMoverRun {
        started_at: run.started_at.clone(),
        finished_at: run.finished_at.clone(),
        outcome: outcome.to_string(),
        moved_bytes: run.moved_bytes,
        moved_files: run.moved_files,
        skipped_files: run.skipped_files,
        skipped_bytes: run.skipped_bytes,
        counts_known: run.counts_known,
        detail,
        coupled_sync: run.coupled_sync.as_ref().map(|sync| NasSnapraidRun {
            operation_id: Some(sync.operation_id.clone()),
            kind: snapraid_kind_to_protocol(&sync.kind),
            started_at: sync.started_at.clone(),
            finished_at: sync.finished_at.clone(),
            outcome: snapraid_outcome_to_protocol(sync.outcome),
            detail: sync.detail.clone().unwrap_or_default(),
            errors: None,
            exit_code: sync.exit_code,
            total_blocks: sync.total_blocks,
            checked_blocks: sync.checked_blocks,
            accessed_mb: sync.accessed_mb,
            errors_file: sync.errors_file,
            errors_io: sync.errors_io,
            errors_data: sync.errors_data,
            ..Default::default()
        }),
    }
}

fn snapraid_kind_to_protocol(kind: &ElasticSnapraidKind) -> String {
    snapraid_kind(kind).to_string()
}

pub(crate) fn snapraid_outcome_to_protocol(outcome: ElasticSnapraidOutcome) -> String {
    match outcome {
        ElasticSnapraidOutcome::Running => "running",
        ElasticSnapraidOutcome::Succeeded => "ok",
        ElasticSnapraidOutcome::Failed => "failed",
        ElasticSnapraidOutcome::NeedsAttention => "needs_attention",
        ElasticSnapraidOutcome::Refused => "refused",
        ElasticSnapraidOutcome::Partial => "partial",
        ElasticSnapraidOutcome::NothingRepaired => "nothing_repaired",
    }
    .to_string()
}

/// One array as the wire carries it.
pub fn to_protocol(
    array: &ElasticArrayRow,
    disks: &BTreeMap<String, NasDisk>,
    observed: &ArrayObservation,
    snapraid_installed: bool,
    snapraid_version: &str,
    state: (&str, &str),
) -> NasElasticArray {
    let data_disks: Vec<NasElasticBranch> = array
        .data()
        .map(|b| branch_to_protocol(array, b, disks, observed))
        .collect();
    let cache_disks: Vec<NasElasticBranch> = array
        .cache()
        .map(|b| branch_to_protocol(array, b, disks, observed))
        .collect();
    let parity_disks: Vec<NasElasticParity> = array
        .parity
        .iter()
        .map(|p| {
            let mountpoint = parity_mount_path(&array.name, p.index);
            let probe = observed.probe(&mountpoint);
            NasElasticParity {
                disk_id: p.disk_id.clone(),
                name: p.name.clone(),
                device: p.device.clone(),
                disk_name: member_disk_name(
                    disks,
                    &p.disk_id,
                    observed.kernel_names.get(&mountpoint).map(String::as_str),
                ),
                disk_last_name: String::new(),
                index: p.index,
                mountpoint,
                parity_file: parity_file_path(&array.name, p.index),
                size_bytes: probe.size_bytes,
                used_bytes: probe.used_bytes,
                mounted: probe.mounted,
                device_present: probe.device_present,
                health: disks
                    .get(&p.disk_id)
                    .map(|d| d.health.clone())
                    .unwrap_or_else(|| "unknown".to_string()),
            }
        })
        .collect();

    // Capacity is the DATA branches and nothing else: parity adds none (the
    // explain box in the wizard says so in one sentence) and the cache is a
    // staging area, not capacity an admin can plan with. A sum over branches
    // one of which could not be read is `None`, not a smaller number.
    //
    // It is summed PER BRANCH, and that is not a style choice. MEASURED
    // (2026-09-06, mergerfs 2.42.0): `df` on the union reports one branch,
    // not the total - so the obvious implementation, one `statfs` on
    // `/mnt/<array>`, would understate a three-disk array by two thirds and
    // look perfectly plausible doing it. `ArrayObservation` has no field to
    // hold a union statfs, so this is the only sum there can be.
    let sum = |branches: &[NasElasticBranch], f: fn(&NasElasticBranch) -> Option<u64>| {
        branches
            .iter()
            .try_fold(0u64, |acc, b| f(b).map(|v| acc + v))
    };

    let protection = protection(array, observed);
    let health = health_of(
        &protection,
        &data_disks,
        &cache_disks,
        &parity_disks,
        state.0,
        observed.conflicts.len(),
    );

    NasElasticArray {
        name: array.name.clone(),
        kind: KIND.to_string(),
        state: state.0.to_string(),
        // A stored or helper sentence may carry a branch path; the slot in it
        // is not a disk name (R2-3).
        state_detail: BranchNames::for_array(array, observed).name(state.1),
        health: health.0.to_string(),
        health_reason: health.1,
        enabled: array.enabled,
        union_path: array.union_path(),
        create_policy: array.spec().mergerfs.create_policy,
        filesystem: array.filesystem.clone(),
        usable_bytes: sum(&data_disks, |b| b.size_bytes),
        used_bytes: sum(&data_disks, |b| b.used_bytes),
        cache_size_bytes: sum(&cache_disks, |b| b.size_bytes),
        cache_used_bytes: sum(&cache_disks, |b| b.used_bytes),
        data_disks,
        cache_disks,
        parity_disks,
        folders: array
            .folders
            .iter()
            .map(|f| NasElasticFolder {
                name: f.name.clone(),
                path: format!("{}/{}", array.union_path(), f.name),
                cache_policy: f.cache_policy.clone(),
                // Filled from the node's last walk by `fill_folder_usage`;
                // this function never measures.
                used_bytes: None,
                used_measured_at: None,
                used_reasons: Vec::new(),
                share_id: f.share_id.clone(),
                share_label: f.share_label.clone(),
            })
            .collect(),
        folders_known: array.folders_known,
        mover: NasMoverSettings {
            enabled: array.mover.schedule_enabled,
            schedule: array.mover.schedule.clone(),
            min_age_secs: array.mover.min_age_secs,
            cache_min_free_pct: array.mover.cache_min_free_pct,
            coupled_sync: array.mover.coupled_sync,
            configured: array.mover.configured,
            last_run: observed.last_mover.as_ref().map(mover_to_protocol),
            // The RECORDED runs. Observation never invents one: what the
            // helper reports live is `last_run` above, and the strip below it
            // shows only what this node persisted.
            history: array.mover_history.clone(),
        },
        snapraid: NasSnapraidState {
            installed: snapraid_installed,
            version: snapraid_version.to_string(),
            config_path: if array.parity.is_empty() {
                String::new()
            } else {
                config_path(&array.name)
            },
            last_sync: array.last_sync_run.clone().or_else(|| {
                observed.last_sync_at.as_ref().map(|at| {
                    tentaflow_protocol::tentanas::NasSnapraidRun {
                        kind: "sync".to_string(),
                        started_at: String::new(),
                        finished_at: Some(at.clone()),
                        outcome: "ok".to_string(),
                        detail:
                            "The helper's confirmed checkpoint; not a measurement of later writes"
                                .to_string(),
                        errors: None,
                        ..Default::default()
                    }
                })
            }),
            last_scrub: array.last_scrub_run.clone(),
            history: array.snapraid_history.clone(),
            sync_schedule: array.snapraid.sync_schedule.clone(),
            scrub_schedule: array.snapraid.scrub_schedule.clone(),
            sync_schedule_enabled: array.snapraid.sync_enabled,
            scrub_schedule_enabled: array.snapraid.scrub_enabled,
            scrub_percent: array.snapraid.scrub_percent,
            scrub_older_than_days: array.snapraid.scrub_older_than_days,
            parity_errors: observed.parity_errors,
            parity_errors_window_days: PARITY_ERRORS_WINDOW_DAYS,
        },
        protection,
        unresolved_operation: array.unresolved_operation,
        mover_settles_unresolved: array.mover_settles_unresolved,
        parity_run_available: array.parity_run_available,
        attention: String::new(),
        sync_needs_acknowledgement: sync_acknowledgement_needed(&array.snapraid_history),
        sync_fault_id: unacknowledged_fault(&array.snapraid_history)
            .and_then(|run| run.operation_id.clone())
            .unwrap_or_default(),
        pending_add_disk: array.pending_add.as_ref().map(|disk| NasElasticPendingAdd {
            disk_id: disk.disk_id.clone(),
            disk_name: member_disk_name(disks, &disk.disk_id, None),
            ..Default::default()
        }),
        created_at: array.created_at.clone(),
        updated_at: array.updated_at.clone(),
        // `observed_protocol` sets the codes of the detail it chose.
        state_reasons: Vec::new(),
    }
}

/// Whether a manual Sync on this history needs the admin's acknowledgement,
/// from the recorded runs alone: a Scrub that marked blocks nothing has
/// repaired (`unresolved_parity_fault`), or a Repair that failed and that no
/// later Repair or full Scrub settled. The helper's own recorded cause is
/// added by `observed_protocol`; either one asks for the confirm, and the
/// helper is what enforces it.
pub fn sync_acknowledgement_needed(history: &[NasSnapraidRun]) -> bool {
    unacknowledged_fault(history).is_some()
}

/// The recorded run a Sync's acknowledgement has to name, from the history
/// alone: the unresolved Scrub fault, or else the Repair that failed and
/// that no later Repair or full Scrub settled.
pub fn unacknowledged_fault(history: &[NasSnapraidRun]) -> Option<&NasSnapraidRun> {
    if let Some(run) = unresolved_parity_fault(history) {
        return Some(run);
    }
    for run in history {
        match (run.kind.as_str(), run.outcome.as_str()) {
            ("fix" | "scrub", "ok") => return None,
            ("fix", "failed" | "needs_attention") => return Some(run),
            _ => (),
        }
    }
    None
}

/// The code of the helper's recorded cause, as `NasElasticArray::attention`
/// spells it. An array that needs attention with no recorded cause (a
/// journal an older helper wrote) admits only a Restore, exactly like
/// `Other`, and reads the same.
fn attention_code(result: &ElasticResult) -> &'static str {
    use tentanas_helper::elastic::ElasticAttention;
    match (&result.attention, result.stage) {
        (Some(ElasticAttention::ParityRun { kind, .. }), _) => match kind {
            ElasticSnapraidKind::Sync => "sync_failed",
            ElasticSnapraidKind::Scrub => "scrub_failed",
            ElasticSnapraidKind::Fix { .. } => "fix_failed",
        },
        (Some(ElasticAttention::AddDisk { .. }), _) => "add_disk",
        (Some(ElasticAttention::Other), _) | (None, ElasticStage::NeedsAttention) => "other",
        (None, _) => "",
    }
}

/// The wire's step code of a helper's add step.
fn add_step_code(step: tentanas_helper::elastic::ElasticAddStep) -> &'static str {
    use tentanas_helper::elastic::ElasticAddStep;
    match step {
        ElasticAddStep::Format => "format",
        ElasticAddStep::Mount => "mount",
        ElasticAddStep::Join => "join",
        ElasticAddStep::Sync => "sync",
    }
}

/// What the helper's own answer adds to the wire (K6): its recorded cause,
/// the gates it will enforce, and the state of an add it has not finished.
///
/// THE CORE OFFERS EXACTLY WHAT THE HELPER ACCEPTS. `parity_run_available`
/// is the core's own admission (`db::parity_admission`) AND the helper's
/// (`maintenance_admission`) over the very facts this answer reports - a
/// Scrub admitted means a Sync admitted with the acknowledgement, the
/// helper's gate being one rule for both. The acknowledgement is asked for
/// whenever the helper would refuse the Sync without it.
fn apply_helper_gates(wire: &mut NasElasticArray, result: &ElasticResult) {
    use tentanas_helper::elastic::{maintenance_admission, ElasticRefusal};
    let facts = result.admission();
    wire.attention = attention_code(result).to_string();
    wire.parity_run_available = wire.parity_run_available
        && maintenance_admission(&facts, &ElasticSnapraidKind::Scrub, None).is_ok();
    // The helper's own recorded fault is THE fault an acknowledgement names
    // (its gate compares exactly this id); the history's only when the
    // helper records none.
    if maintenance_admission(&facts, &ElasticSnapraidKind::Sync, None)
        == Err(ElasticRefusal::FaultUnacknowledged)
    {
        wire.sync_needs_acknowledgement = true;
        if let Some(tentanas_helper::elastic::ElasticAttention::ParityRun {
            operation_id, ..
        }) = &result.attention
        {
            wire.sync_fault_id = operation_id.clone();
        }
    }
    if let Some(pending) = wire.pending_add_disk.as_mut() {
        if let Some(add) = result
            .pending_add
            .as_ref()
            .filter(|add| add.disk_id == pending.disk_id)
        {
            pending.step = add_step_code(add.step).to_string();
            pending.in_union = add.in_union;
            pending.undo_possible = add.undo_possible;
        }
    }
}

/// Parity errors over the COMPLETED sync and scrub runs that finished inside
/// `PARITY_ERRORS_WINDOW_DAYS` - the same window the wire advertises.
///
/// All three counters are summed. The helper parses the same three keys for
/// both kinds (`summary:error_file|error_io|error_data`) and already treats any
/// of them being non-zero as a failed run (`coupled_sync_success`), so counting
/// only one of them would hide errors the helper itself calls disqualifying.
///
/// `None` when no completed run falls inside the window: an array nothing has
/// checked lately has not been measured, and an absent measurement is unknown
/// here, never a confident zero. A run still going, or one cancelled or refused
/// before it read a block, is not evidence either way; nor is one that finished
/// without reporting any counter at all.
///
/// The runs come from `parity_window_runs`, which the store selects by DATE -
/// `snapraid_history` is the short display list and would let an error that is
/// still inside the window rotate out behind newer clean runs, turning this
/// into a green zero that nothing measured. If that date query ever comes back
/// AT `PARITY_ERRORS_MAX_ROWS` its oldest rows may have been cut off, and a
/// window that may be incomplete cannot prove a zero: the answer is `None`.
fn parity_errors_in_window(
    array: &ElasticArrayRow,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<u64> {
    if array.parity_window_runs.len() >= PARITY_ERRORS_MAX_ROWS as usize {
        return None;
    }
    let since = now - chrono::Duration::days(i64::from(PARITY_ERRORS_WINDOW_DAYS));
    let mut total: Option<u64> = None;
    for run in &array.parity_window_runs {
        // A REPAIR is excluded on purpose: the errors it reports are the ones
        // it just rebuilt from parity, so counting them would leave a
        // successfully repaired array reading damaged for the whole window.
        if !matches!(run.kind.as_str(), "sync" | "scrub") {
            continue;
        }
        if matches!(run.outcome.as_str(), "running" | "cancelled" | "refused") {
            continue;
        }
        let Some(finished) = run.finished_at.as_deref() else {
            continue;
        };
        let Ok(finished) = chrono::DateTime::parse_from_rfc3339(finished) else {
            continue;
        };
        if finished.with_timezone(&chrono::Utc) < since {
            continue;
        }
        // A partial Sync's file errors are the files that changed while it ran,
        // not damage: only its io and data counters say anything about parity.
        let file_errors = if run.outcome == "partial" {
            Some(0)
        } else {
            run.errors_file
        };
        let counted = [file_errors, run.errors_io, run.errors_data];
        if counted.iter().all(Option::is_none) {
            continue;
        }
        let found = counted
            .into_iter()
            .flatten()
            .fold(0u64, u64::saturating_add);
        total = Some(total.unwrap_or(0).saturating_add(found));
    }
    total
}

/// Why a repair cannot run right now, or `None` when the array is in a shape
/// `snapraid fix` can work on.
///
/// SEPARATE from `repair_evidence` because the two answer opposite questions:
/// this one is about whether the operation is POSSIBLE, that one about whether
/// it is WARRANTED. A repair writes back the blocks a scrub marked bad, and
/// `maintenance_guard` requires every data disk present and mounted to do it -
/// so a dead data disk, which is the very situation a repair is reached for, is
/// the one situation in which it cannot run at all. Disk replacement is
/// WITHDRAWN (round 4), so the honest answer is to say what has to happen first
/// rather than to offer a button whose only possible outcome is
/// `precondition_failed` from the helper's own guard.
pub fn repair_blocker(array: &NasElasticArray) -> Option<Refusal> {
    // The helper's recorded cause first: a repair is admitted over a parity
    // fault, never over an unfinished add or a cause only a Restore
    // addresses (`maintenance_admission`), and a button it then refuses
    // reads to an admin as a fault.
    let refuse =
        |code, text: String| Refusal::not_available(code, text).param("array", &array.name);
    match array.attention.as_str() {
        "add_disk" => {
            return Some(refuse(
                "elastic_repair_add_unfinished",
                "The array has an unfinished disk add: finish or undo it first".into(),
            ))
        }
        "other" => {
            return Some(refuse(
                "elastic_repair_needs_restore",
                "The array needs a Restore first".into(),
            ))
        }
        _ => (),
    }
    for member in &array.data_disks {
        // Named as the screen names it - `sdg`, or the member's part in the
        // array when the inventory lost it - never by the slot key.
        let words = DiskWords::member(&member.name, &member.disk_name);
        if member.device_present == Some(false) {
            return Some(
                refuse(
                    "elastic_repair_disk_absent",
                    format!(
                        "{} is not visible on this node: connect it again, because a repair from parity \
                         writes exactly that disk",
                        words.english()
                    ),
                )
                .disk(words),
            );
        }
        if member.mounted == Some(false) {
            return Some(
                refuse(
                    "elastic_repair_disk_unmounted",
                    format!(
                        "{} is not mounted: restore the array's mounts, because a repair would write the \
                         branch directory onto the node's own filesystem",
                        words.english()
                    ),
                )
                .disk(words),
            );
        }
    }
    None
}

/// The SCRUB that marked blocks for a repair to write back, if one still
/// stands: a `scrub` that ended without success AND counted errors, with no
/// successful repair after it.
///
/// It reads the SnapRAID HISTORY rather than `unresolved_operation`, and that
/// difference is the point: `unresolved_operation` is equally true for a mover
/// that stopped part-way and for an add-disk that failed, and neither is
/// something parity can repair.
///
/// WHY ONLY A SCRUB, and only one that counted errors: a repair writes back
/// the blocks snapraid has MARKED as bad in its content file, and a scrub (or a
/// check) is what marks them. MEASURED (rig11, snapraid 13.0-1): `-e fix` with
/// no scrub behind it reports `summary:error:0`, `exit:ok` and "Everything OK"
/// while writing nothing at all; a failed Sync marks nothing either. Offering
/// a repair on that evidence was offering an operation that could only do
/// nothing and then report success.
///
/// The history arrives newest first, so a successful repair seen BEFORE an
/// unsuccessful run is one that came after it - the same rule
/// `db::UNRESOLVED_ELASTIC_OPERATION` applies in SQL, over the same rows.
fn unresolved_parity_run(array: &NasElasticArray) -> Option<&NasSnapraidRun> {
    unresolved_parity_fault(&array.snapraid.history)
}

/// The same rule over the history alone, so the two callers that hold
/// different shapes of the same rows - the protocol array the UI and the
/// dispatch read, and the store row the scheduler holds - cannot drift apart.
///
/// The SCHEDULER needs it to keep an unattended Sync off an array whose scrub
/// reported errors nothing has repaired. MEASURED on rig11 (snapraid 13.0-1,
/// `scratchpad/f1probe/run3.sh`, cases f1-f3): a Sync does NOT cost the marked
/// blocks their repairability - it sees an unchanged file as `equal`, writes no
/// parity for it, and `-e fix` still recovers the block afterwards
/// (`error_recovered:1`). An unchanged file the scrub could not READ (EIO)
/// survives it too: the Sync ends `equal`, the content file still lists it,
/// and `fix -f` restores it afterwards (M3 f4, raw logs in the design
/// repository's reviews/artifacts/elastic-measurements-2026-09-24). An earlier
/// probe that reported such files "removed from the content file" had DELETED
/// the file - ordinary Sync behaviour, not a cost of the fault. What a Sync
/// DOES finalise is the state of every file deleted or changed since the
/// previous Sync, a damaged one included: its earlier version can no longer be
/// restored from parity, and cases stay unmeasured (an unreadable file that
/// also changed, a disk degrading during the Sync). That is why an unattended
/// Sync is refused here while a manual one is not - an admin who is told can
/// decide, the cadence cannot.
///
/// WHAT ENDS IT (M2 of the release review): the cure, never the passing of
/// time. A successful repair (`fix` ok), or a clean full scrub (`scrub` ok) -
/// positive evidence that nothing is marked any more. And for a scrub that
/// counted FILE errors only (no data errors), a later successful Sync - the
/// same rule `db::UNRESOLVED_ELASTIC_OPERATION` applies to the operation row.
/// Such an error marks no block, so `-e fix` has nothing to recover; the
/// Sync over it keeps the file in content (M3 f4), and a later `fix -f`
/// still restores it, so ending the fault there hides no lost file. A Sync
/// does NOT end data errors: their marks stay repairable across it
/// (measured, f1-f3), which is what keeps the repair on offer.
pub fn unresolved_parity_fault(history: &[NasSnapraidRun]) -> Option<&NasSnapraidRun> {
    let mut synced_since = false;
    for run in history {
        match (run.kind.as_str(), run.outcome.as_str()) {
            ("fix" | "scrub", "ok") => return None,
            ("sync", "ok") => synced_since = true,
            ("scrub", "failed" | "needs_attention")
                if run.errors.is_some_and(|errors| errors > 0) =>
            {
                if synced_since && run.errors_data == Some(0) {
                    return None;
                }
                return Some(run);
            }
            _ => (),
        }
    }
    None
}

/// Why the CADENCE must not start a Sync on this array, or `None` when it may,
/// as the code the schedule row records (`pominięto: reason:<code>`) and the
/// screen words (`schedules.skip_<code>`), so an admin reading the schedule
/// sees why a slot did nothing instead of finding a silent gap:
/// - `elastic_scrub_errors_unrepaired` - a scrub counted errors nothing has
///   repaired (`unresolved_parity_fault`);
/// - `elastic_parity_fault_unacknowledged` - a scrub that failed without
///   counting anything (its log broke), or a repair that failed. The helper
///   records both as the array's cause and refuses every Sync that does not
///   acknowledge it (minor 8 of the release review): starting one per slot
///   only added a refused run to the history each time.
/// Either ends as the fault does - a successful repair or a clean scrub -
/// and the uncounted one also with a successful (confirmed) Sync, after
/// which the helper holds no cause.
pub fn scheduled_sync_blocker(history: &[NasSnapraidRun]) -> Option<&'static str> {
    if unresolved_parity_fault(history).is_some() {
        return Some("elastic_scrub_errors_unrepaired");
    }
    for run in history {
        match (run.kind.as_str(), run.outcome.as_str()) {
            ("fix" | "scrub", "ok") | ("sync", "ok" | "partial") => return None,
            ("scrub" | "fix", "failed" | "needs_attention") => {
                return Some("elastic_parity_fault_unacknowledged")
            }
            _ => (),
        }
    }
    None
}

/// The alert key for a cadence slot skipped because parity errors await a
/// repair. Its own key: the settle and cache alerts say something else, and an
/// admin has to be able to clear this one by repairing.
pub fn repair_alert_key(array: &str) -> String {
    format!("elastic:{array}:repair")
}

/// What a repair would be working on, or `None` when the array reports nothing
/// a repair could recover.
///
/// A repair WRITES blocks back from the parity checkpoint. The helper runs only
/// the two filtered forms measured not to revert users' data
/// (`tentanas_helper::elastic::FixScope`): the blocks a Scrub marked bad on a
/// disk in use, or the missing files of a replaced, empty disk. On an array
/// that reports nothing wrong there is nothing for either to do. The bar here is therefore evidence, not permission -
/// and the evidence has to be about PARITY, because parity is what the repair
/// recovers from. An array with none of it has nothing a repair could recover,
/// and the admin's next step is a scrub, which is what the refusal says.
///
/// It takes the OBSERVED array rather than the database row because the
/// frontend's own gate reads exactly these fields off the wire: one rule over
/// one object is what keeps the button and the handler from disagreeing, and a
/// button the node then refuses reads to an admin as a fault.
pub fn repair_evidence(array: &NasElasticArray) -> Option<String> {
    let run = unresolved_parity_run(array)?;
    Some(format!(
        "the array's scrub marked {} errors and nothing has repaired them",
        run.errors.unwrap_or_default()
    ))
}

/// The one status of the array card, with its reason.
fn health_of(
    protection: &NasElasticProtection,
    data: &[NasElasticBranch],
    cache: &[NasElasticBranch],
    parity: &[NasElasticParity],
    state: &str,
    conflicts: usize,
) -> (&'static str, String) {
    if state == "unknown" {
        return (
            "unknown",
            "this node could not measure this array".to_string(),
        );
    }
    // A DISK THAT IS GONE is critical. A disk that is merely not mounted yet
    // is not: after every reboot every branch of every array is unmounted,
    // and painting that red would make the normal state of a healthy node
    // look like a failure - the same conflation that deadlocked the verdict.
    let gone: Vec<&str> = data
        .iter()
        .chain(cache.iter())
        .filter(|b| b.device_present == Some(false))
        .map(|b| b.name.as_str())
        .collect();
    if !gone.is_empty() {
        return (
            "critical",
            format!("{} is not on this node", gone.join(", ")),
        );
    }
    let parity_gone: Vec<&str> = parity
        .iter()
        .filter(|p| p.device_present == Some(false))
        .map(|p| p.name.as_str())
        .collect();
    if !parity_gone.is_empty() {
        return (
            "warning",
            format!(
                "parity disk {} is not on this node, so nothing can be synced",
                parity_gone.join(", ")
            ),
        );
    }
    let cold: Vec<&str> = data
        .iter()
        .chain(cache.iter())
        .filter(|b| b.mounted == Some(false))
        .map(|b| b.name.as_str())
        .collect();
    if !cold.is_empty() {
        return (
            "warning",
            format!(
                "{} is present and not mounted yet - the array is not serving until the \
                 next reconcile",
                cold.join(", ")
            ),
        );
    }
    // An array serving files a stuck mover record left in two versions is not
    // healthy, whatever its parity says: one version is out of every share's
    // sight and may be the only copy of a client's write. It is said before
    // the parity state, which has its own panel.
    if conflicts > 0 {
        return (
            "warning",
            format!("{conflicts} files were left in two versions by an interrupted move; the alert has the details"),
        );
    }
    if protection.status == "unprotected" {
        return ("warning", protection.detail.clone());
    }
    if protection.status == "unknown" {
        return ("unknown", protection.detail.clone());
    }
    ("ok", String::new())
}

pub fn validate_observation(spec: &ElasticCreateSpec, result: &ElasticResult) -> Result<()> {
    ensure!(
        result.array_id == spec.array_id
            && result.operation_id == spec.operation_id
            && result.owner == spec.owner,
        "The helper's answer is about another intent or owner"
    );
    ensure!(
        result.disks.len()
            == spec.data.len() + usize::from(spec.cache.is_some()) + spec.parity.len(),
        "The helper's answer does not observe every disk of the array"
    );
    if let Some(service) = &result.service {
        tentanas_helper::elastic::validate_elastic_uuid(&service.operation_id)?;
        ensure!(
            service.operation_id != spec.operation_id,
            "A service operation cannot stand in for Create"
        );
    }
    // The slot of an add the helper reports as unfinished is the journal's
    // LAST data slot, and until its filesystem is confirmed nothing on that
    // disk is the array's: a blank disk, or one an interrupted mkfs left, is
    // not an identity mismatch of a member.
    if let Some(add) = &result.pending_add {
        ensure!(
            spec.data
                .last()
                .is_some_and(|last| last.disk_id == add.disk_id)
                && add.branch == tentanas_helper::elastic::data_branch_name(spec.data.len()),
            "The unfinished add does not name the last data disk"
        );
    }
    let unconfirmed_slot = result
        .pending_add
        .as_ref()
        .filter(|add| !add.formatted)
        .and_then(|_| u16::try_from(spec.data.len()).ok())
        .map(ElasticRole::Data);
    let mut seen = BTreeSet::new();
    for disk in &result.disks {
        let (role, index, expected) = match disk.role {
            ElasticRole::Data(i) => (
                "data",
                usize::from(i),
                spec.data.get(usize::from(i).wrapping_sub(1)),
            ),
            ElasticRole::Parity(i) => (
                "parity",
                usize::from(i),
                spec.parity.get(usize::from(i).wrapping_sub(1)),
            ),
            ElasticRole::Cache => ("cache", 1, spec.cache.as_ref()),
        };
        let expected = expected
            .ok_or_else(|| anyhow!("The helper's answer names a role the array does not have"))?;
        ensure!(
            seen.insert((role, index)),
            "The helper's answer repeats a role"
        );
        if Some(disk.role) == unconfirmed_slot {
            ensure!(
                disk.mounted != Some(true),
                "A mounted disk without a confirmed format"
            );
            continue;
        }
        ensure!(
            disk.observed_uuid
                .as_deref()
                .is_none_or(|value| value == expected.expected_uuid.as_str())
                && disk
                    .filesystem
                    .as_deref()
                    .is_none_or(|value| value == spec.filesystem.as_str()),
            "The observation carries a foreign filesystem identity"
        );
        if disk.mounted == Some(true)
            || (disk.device_present == Some(true) && disk.mounted == Some(false))
        {
            ensure!(
                disk.device_present == Some(true)
                    && disk.observed_uuid.as_deref() == Some(expected.expected_uuid.as_str())
                    && disk.filesystem.as_deref() == Some(spec.filesystem.as_str()),
                "A mount without a confirmed filesystem identity"
            );
        }
        if let Some(size) = disk.size_bytes {
            ensure!(
                disk.used_bytes.is_none_or(|n| n <= size)
                    && disk.free_bytes.is_none_or(|n| n <= size),
                "Contradictory filesystem statistics"
            );
        }
    }
    if let Some(at) = &result.sync_completed_at {
        chrono::DateTime::parse_from_rfc3339(at)?;
        ensure!(!spec.parity.is_empty(), "A sync without parity");
    }
    if let Some(run) = &result.last_mover {
        tentanas_helper::elastic::validate_elastic_uuid(&run.operation_id)?;
        tentanas_helper::elastic::validate_elastic_uuid(&run.resume_operation_id)?;
        ensure!(
            run.operation_id != spec.operation_id,
            "A mover run cannot stand in for Create"
        );
        ensure!(
            run.resume_operation_id != run.operation_id
                && run.resume_operation_id != spec.operation_id,
            "The mover's resume needs an operation of its own"
        );
        let mover_started = chrono::DateTime::parse_from_rfc3339(&run.started_at)?;
        let mover_finished = run
            .finished_at
            .as_ref()
            .map(|at| chrono::DateTime::parse_from_rfc3339(at))
            .transpose()?;
        ensure!(
            mover_finished.is_none_or(|finished| finished >= mover_started),
            "The mover run ends before it starts"
        );
        // A run ends at Complete, or as NeedsAttention once the next run (or
        // the Resume of an older helper's Hold) closed it.
        ensure!(
            matches!(
                run.phase,
                ElasticMoverPhase::Complete | ElasticMoverPhase::NeedsAttention
            ) || run.finished_at.is_none(),
            "An unfinished mover run cannot have an end time"
        );
        if run.phase == ElasticMoverPhase::Complete {
            ensure!(
                run.finished_at.is_some(),
                "A completed mover run without an end time"
            );
        }
        let reported = |kind| run.issues.iter().filter(|issue| issue.kind == kind).count() as u64;
        ensure!(
            reported(ElasticMoverIssueKind::Skipped) <= run.skipped_files
                && reported(ElasticMoverIssueKind::Refused) <= run.refused_files,
            "The mover reports more files than its counters"
        );
        if let Some(sync) = &run.coupled_sync {
            ensure!(
                sync.kind == ElasticSnapraidKind::Sync,
                "The mover's sync has the wrong kind"
            );
            ensure!(
                sync.operation_id == run.operation_id,
                "The mover's sync belongs to another operation"
            );
            tentanas_helper::elastic::validate_elastic_uuid(&sync.operation_id)?;
            let sync_started = chrono::DateTime::parse_from_rfc3339(&sync.started_at)?;
            let sync_finished = sync
                .finished_at
                .as_ref()
                .map(|at| chrono::DateTime::parse_from_rfc3339(at))
                .transpose()?;
            ensure!(
                sync_started >= mover_started,
                "The mover's sync starts before the mover"
            );
            ensure!(
                sync_finished.is_none_or(|finished| finished >= sync_started),
                "The sync ends before it starts"
            );
            ensure!(
                mover_finished.is_none_or(
                    |finished| sync_finished.is_some_and(|sync_end| sync_end <= finished)
                ),
                "The sync ends outside the mover run"
            );
            if run.phase == ElasticMoverPhase::Complete {
                // A Sync that met files changing under it completes a run too:
                // parity stays marked out of date and the next Sync covers them.
                let clean = sync.outcome == ElasticSnapraidOutcome::Succeeded
                    && sync.exit_code == Some(0)
                    && sync.errors_file.is_none_or(|n| n == 0)
                    && sync.errors_io.is_none_or(|n| n == 0)
                    && sync.errors_data.is_none_or(|n| n == 0);
                let changed_files = sync.outcome == ElasticSnapraidOutcome::Partial
                    && partial_sync_counters(sync)
                    && result.parity_stale;
                ensure!(
                    sync_finished.is_some() && (clean || changed_files),
                    "A completed mover run without a successful sync"
                );
            }
        }
    }
    ensure!(
        result.parity_stale == result.stale_parity_bytes.is_some(),
        "An inconsistent stale-parity flag"
    );
    ensure!(
        !result.restart_required || result.stage != ElasticStage::Ready,
        "An array waiting for a restart is not ready"
    );
    for record in result.stuck_records.iter().chain(
        result
            .last_mover
            .iter()
            .flat_map(|run| run.stuck_records.iter()),
    ) {
        tentanas_helper::elastic::validate_elastic_uuid(&record.operation_id)?;
    }
    if result.parity_stale {
        ensure!(
            !spec.parity.is_empty(),
            "Stale parity on an array without parity"
        );
    }
    if result.stage == ElasticStage::Ready {
        if let Some(service) = &result.service {
            ensure!(
                service.mode == ElasticServiceMode::Online
                    && !service.pending
                    && result.union_readonly == Some(false),
                "Ready without a confirmed read-write service mode"
            );
        }
    }
    Ok(())
}

/// The counters snapraid reports for a Sync that skipped only files changing
/// under it: exit 1, file errors, and no io or data error.
fn partial_sync_counters(run: &tentanas_helper::elastic::ElasticSnapraidRun) -> bool {
    run.exit_code == Some(1)
        && run.errors_file.is_some_and(|n| n > 0)
        && run.errors_io == Some(0)
        && run.errors_data == Some(0)
}

pub fn validate_result(spec: &ElasticCreateSpec, result: &ElasticResult) -> Result<()> {
    validate_observation(spec, result)?;
    if result.stage == ElasticStage::Ready {
        ensure!(
            result
                .disks
                .iter()
                .all(|disk| disk.device_present == Some(true) && disk.mounted == Some(true)),
            "Ready without every filesystem confirmed"
        );
        ensure!(
            result.union_mounted == Some(true)
                && (spec.parity.is_empty() || result.sync_completed_at.is_some()),
            "Ready without the union or a confirmed sync"
        );
    }
    Ok(())
}

pub async fn claims(
    db: &DbPool,
    name: Option<&str>,
    explicit: Option<&ElevationToken>,
) -> Result<ElasticClaimsResult> {
    let (out, _) = super::broker::run_privileged(
        db,
        &HelperCommand::ElasticClaims {
            name: name.map(str::to_string),
        },
        explicit,
        Duration::from_secs(30),
    )
    .await?;
    // The helper's refusal names what stopped it - an unreadable journal, by
    // its array id - and that sentence is the only way the admin learns which
    // file to look at.
    ensure!(
        out.success() && out.stdout.len() < 64 * 1024,
        "The root's reservations could not be read (code {}): {}",
        out.code,
        helper_detail(&out.stderr)
    );
    let result: ElasticClaimsResult = serde_json::from_str(&out.stdout)?;
    ensure!(
        name.is_none() || (result.name_claimed.is_some() && result.namespace_clear.is_some()),
        "The namespace's availability was not confirmed"
    );
    Ok(result)
}

pub fn claimed_disk_ids(
    disks: &[NasDisk],
    claims: &[tentanas_helper::elastic::ElasticClaim],
) -> BTreeSet<String> {
    disks
        .iter()
        .filter(|disk| {
            claims.iter().any(|claim| {
                claim.disk_id == disk.disk_id
                    || claim
                        .wwn
                        .as_ref()
                        .is_some_and(|w| !w.is_empty() && disk.wwn.as_ref() == Some(w))
                    || claim
                        .serial
                        .as_ref()
                        .is_some_and(|s| !s.is_empty() && *s == disk.serial)
            })
        })
        .map(|disk| disk.disk_id.clone())
        .collect()
}

// =============================================================================
// Import: adopting an array this node holds but has no database record of
// =============================================================================
//
// WHY this exists, measured and not hypothetical: re-provisioning the addon
// gives it a new `org_id`/`addon_id`. The arrays created under the previous
// identity keep their disks, keep their journals and keep serving their
// unions, while the new database starts empty - and every read of an Elastic
// Array is scoped by owner, so nothing in the product can reach them. Their
// member disks then show in the Disks tab as "occupied" by nothing, and the
// only action ever offered for such a disk was to erase it.
//
// THE IDENTITY QUESTION, and it is the whole feature. A disk_id is a path, a
// WWN and a serial say "the same hardware came back" - none of the three says
// the filesystem on it is still the array's. The journal records the
// filesystem UUID it formatted each branch with (`expected_uuid`), so that
// UUID against the live one is the only thing that may authorise an adoption.
// The hardware identities are used for ONE thing here: naming a disk in a
// refusal.
//
// AND THE OWNER LIVES IN TWO PLACES. The database row is one; the journal is
// the other, and every privileged command refuses an array whose journal owner
// is not the caller's ("the array is not available to this owner"). An adoption
// that wrote only the database would produce an array that lists, and then
// fails every Inspect, Restore, Sync and mover on it. So `import_apply`
// re-owns the journal through the helper FIRST and writes the row second.

/// Every member of a journal spec with its place in the array - the slot the
/// array's own rows give it (`d1`, `c1`, `parity1`), its role and, for
/// parity, its level - plus the serial the journal recorded. The kernel name
/// is left empty: only the scan knows whether the disk is here at all.
///
/// The place travels as DATA (`NasElasticImportMember`), never as a sentence:
/// the import dialog words it with the same helper the Elastic detail screen
/// names its members with, in the admin's own language.
fn member_names(spec: &ElasticCreateSpec) -> Vec<(NasElasticImportMember, &ElasticDiskSpec)> {
    let place = |slot: String, role: &str, index: Option<u8>, disk: &ElasticDiskSpec| {
        NasElasticImportMember {
            name: slot,
            role: role.to_string(),
            index,
            disk_name: String::new(),
            serial: disk.serial.clone().unwrap_or_default(),
        }
    };
    spec.data
        .iter()
        .enumerate()
        .map(|(i, disk)| (place(format!("d{}", i + 1), "data", None, disk), disk))
        .chain(
            spec.cache
                .iter()
                .map(|disk| (place("c1".to_string(), "cache", None, disk), disk)),
        )
        .chain(spec.parity.iter().enumerate().map(|(i, disk)| {
            let level = u8::try_from(i + 1).unwrap_or(u8::MAX);
            (
                place(format!("parity{}", i + 1), "parity", Some(level), disk),
                disk,
            )
        }))
        .collect()
}

/// Whose journal this is, as a CODE the front end turns into a sentence
/// (`tentanas.owner_kind.*`). The node never sends the sentence itself: it
/// would be Polish in every locale.
///
/// The journal is owned by the instance asking.
pub const OWNER_KIND_THIS_INSTANCE: &str = "this_instance";
/// By another TentaNas instance of the SAME organisation as the one asking -
/// the ordinary case after a re-provisioning inside one organisation. Only in
/// this case may the owner's instance be named (`owner_instance_name`): the
/// admin asking is a member of that organisation.
pub const OWNER_KIND_THIS_ORG: &str = "this_org";
/// By an organisation this node has NO record of - in practice disks carried
/// over from another machine, whose journal names that machine's tenant.
/// Such a journal stays visible and adoptable (with the re-own warning):
/// whoever holds the disks in this node holds them, and no tenant HERE is
/// being overruled. Nothing about that owner is named - not the organisation,
/// not the instance - because this node cannot tell whose it is, and an id is
/// not a name anyway.
pub const OWNER_KIND_OTHER_INSTALLATION: &str = "other_installation";
/// By ANOTHER ORGANISATION THAT EXISTS ON THIS NODE. The owner's rule
/// (2026-09-22): such a journal is invisible to the asking tenant. It is not
/// offered by the import scan, the adoption refuses it as it refuses a journal
/// that does not exist, and the wipe of one of its disks is refused without
/// naming the array - if a tenant may not adopt another tenant's array, it
/// may not destroy it either (OWASP A01). The code itself reaches the client
/// only as the wipe refusal `journal_other_org`; its array name, role and ids
/// never do.
pub const OWNER_KIND_OTHER_ORG_ON_NODE: &str = "other_org_on_node";

/// The owner kind of a journal, judged against the instance that asks and
/// the organisations this node has a record of (`orgs_on_node`, every row of
/// the platform's `organizations` table whatever its status - see
/// `orgs_on_node` in the dispatch module for why a deleted one still counts).
///
/// The organisation decides first: a journal of another organisation is never
/// "this instance" even when the addon id happens to be this one's (the
/// TentaNas package is one instance per node, shared by every organisation on
/// it, so an equal addon id says nothing about the tenant). Only then does it
/// matter whether that other organisation lives here - a tenant of this node
/// (hidden) or somebody this node has never heard of (disks moved in).
pub fn owner_kind(
    owner: &ElasticOwner,
    asking: &ElasticOwner,
    orgs_on_node: &BTreeSet<String>,
) -> &'static str {
    if owner.org_id == asking.org_id {
        if owner.addon_id == asking.addon_id {
            OWNER_KIND_THIS_INSTANCE
        } else {
            OWNER_KIND_THIS_ORG
        }
    } else if orgs_on_node.contains(&owner.org_id) {
        OWNER_KIND_OTHER_ORG_ON_NODE
    } else {
        OWNER_KIND_OTHER_INSTALLATION
    }
}

/// The owner ids a client may see for a journal of this `kind`: the owner's
/// own ids when it belongs to the asking organisation, and NOTHING for
/// another installation.
///
/// Another tenant's org and addon ids are opaque, but they are still that
/// tenant's identifiers, and a node shared by several tenants hands none of
/// them to the admin of another (OWASP A01) - not in a sentence and not in a
/// tooltip. Nothing on the client needs them: the adoption request names the
/// array and the retyped name only, and the node reads the previous owner
/// from the journal itself (`import_apply`).
pub(crate) fn owner_ids_for(kind: &str, owner: &ElasticOwner) -> (String, String) {
    if kind == OWNER_KIND_THIS_INSTANCE || kind == OWNER_KIND_THIS_ORG {
        (owner.org_id.clone(), owner.addon_id.clone())
    } else {
        (String::new(), String::new())
    }
}

/// Whether one inventory disk is the same PIECE OF HARDWARE the journal
/// recorded. Deliberately not evidence of anything else: it is what separates
/// "this disk is gone" from "this disk is here and no longer carries the
/// array's filesystem", and the remedies differ.
fn same_hardware(disk: &NasDisk, member: &ElasticDiskSpec) -> bool {
    member.disk_id == disk.disk_id
        || member
            .wwn
            .as_ref()
            .is_some_and(|w| !w.is_empty() && disk.wwn.as_ref() == Some(w))
        || member
            .serial
            .as_ref()
            .is_some_and(|s| !s.is_empty() && *s == disk.serial)
}

/// What an import scan answers: one candidate per journal on this node.
///
/// `known` is `(array_id, name)` of every array this node already has a row
/// for, whatever the owner - an array with a row is not offered a second time,
/// and neither is one whose NAME a different array already holds, because that
/// name is UNIQUE in the database and the adoption could not be written.
///
/// A journal of another organisation that lives on this node is NOT a
/// candidate at all (`OWNER_KIND_OTHER_ORG_ON_NODE`): it is dropped here,
/// before anything of it - name, members, status - becomes part of the
/// answer, and because `import_selection` only ever picks from this list, the
/// adoption refuses it with the same sentence as a journal that is not there.
pub fn import_candidates(
    entries: &[ElasticJournalEntry],
    unreadable: &[ElasticUnreadableJournal],
    disks: &[NasDisk],
    known: &[(String, String)],
    owner: &ElasticOwner,
    orgs_on_node: &BTreeSet<String>,
) -> Vec<NasElasticImportCandidate> {
    // A journal the node cannot load is listed, never hidden (A7 of the second
    // review): with its spec when that much could be read, by its file name
    // otherwise, and always with the node's reason and nothing to adopt.
    let reason = |array_id: &str| {
        unreadable
            .iter()
            .find(|journal| journal.array_id == array_id)
            .map(|journal| journal.reason.clone())
    };
    let unlisted = unreadable
        .iter()
        .filter(|journal| {
            !entries
                .iter()
                .any(|entry| entry.spec.array_id == journal.array_id)
        })
        .map(|journal| NasElasticImportCandidate {
            array_id: journal.array_id.clone(),
            // Nothing could be read, so there is no NAME - and the file name
            // is the array's UUID, which is not one. The dialog names the row
            // by its state and keeps the id in a tooltip.
            name: String::new(),
            status: "unreadable".to_string(),
            detail: journal.reason.clone(),
            ..Default::default()
        });
    entries
        .iter()
        .filter(|entry| {
            owner_kind(&entry.spec.owner, owner, orgs_on_node) != OWNER_KIND_OTHER_ORG_ON_NODE
        })
        .map(|entry| {
            let spec = &entry.spec;
            let members = member_names(spec);
            let total = members.len();
            let mut matched = 0u32;
            let mut disks_missing = Vec::new();
            let mut disks_reused = Vec::new();
            for (place, member) in members {
                if disks.iter().any(|disk| {
                    disk.fs_uuid
                        .as_deref()
                        .is_some_and(|uuid| uuid.eq_ignore_ascii_case(&member.expected_uuid))
                }) {
                    matched += 1;
                } else if let Some(present) = disks.iter().find(|disk| same_hardware(disk, member))
                {
                    // The hardware is here and the array's filesystem is not:
                    // either somebody reused the disk or it was wiped. Both
                    // mean adopting it would claim bytes that are no longer
                    // the array's. The disk is HERE, so it has the name the
                    // Disks tab shows for it.
                    disks_reused.push(NasElasticImportMember {
                        disk_name: present.name.clone(),
                        ..place
                    });
                } else {
                    // Gone, so no kernel name: the dialog says its part in the
                    // array and the serial printed on the drive - the one
                    // thing that finds it in a shelf.
                    disks_missing.push(place);
                }
            }
            let owned_elsewhere = spec.owner != *owner;
            let (status, detail) = match known
                .iter()
                .find(|(id, name)| *id == spec.array_id || *name == spec.name)
            {
                Some((id, _)) if *id == spec.array_id => (
                    "already_known",
                    "this node already has a database record of this array".to_string(),
                ),
                // The array holding the name may be ANOTHER organisation's
                // (`known` is every owner's, because the name column is
                // unique per node), so the sentence names neither array: the
                // row already shows the journal's own name, and repeating it
                // here as "a different array named …" told this tenant what
                // another tenant had called its array.
                Some(_) => (
                    "already_known",
                    "another array on this node already uses this name, and an array name \
                     is unique per node"
                        .to_string(),
                ),
                None if !disks_missing.is_empty() || !disks_reused.is_empty() => (
                    "incomplete",
                    format!(
                        "{matched} of {total} members still carry the filesystem UUID the \
                         journal recorded: {} cannot be found and {} no longer carry it, so \
                         adopting this array would claim storage that is not its own",
                        disks_missing.len(),
                        disks_reused.len()
                    ),
                ),
                None => (
                    "importable",
                    // The owner is NOT named here: the ids are not a name,
                    // and the dialog composes the owner from `owner_kind` above this.
                    if owned_elsewhere {
                        format!(
                            "all {total} members still carry the filesystem UUID the journal \
                             recorded; adopting re-owns the array from another TentaNas \
                             installation to this instance"
                        )
                    } else {
                        format!(
                            "all {total} members still carry the filesystem UUID the journal \
                             recorded, and the journal already names this instance as the owner"
                        )
                    },
                ),
            };
            let kind = owner_kind(&spec.owner, owner, orgs_on_node);
            let (owner_org_id, owner_addon_id) = owner_ids_for(kind, &spec.owner);
            NasElasticImportCandidate {
                array_id: spec.array_id.clone(),
                name: spec.name.clone(),
                filesystem: spec.filesystem.as_str().to_string(),
                owner_org_id,
                owner_addon_id,
                owner_foreign: owned_elsewhere,
                owner_kind: kind.to_string(),
                // The instance's display name lives in the platform database,
                // which this pure function does not read: the dispatch
                // handler adds it, and only for an owner of the asking org.
                owner_instance_name: String::new(),
                data_disks: spec.data.len() as u32,
                parity_disks: spec.parity.len() as u32,
                cache_disks: spec.cache.iter().count() as u32,
                disks_matched: matched,
                disks_missing,
                disks_reused,
                // Unknown is not "not mounted": the helper answers `None` when
                // it could not read the mount table at all.
                union_mounted: entry.union_mounted.unwrap_or(false),
                status: if reason(&spec.array_id).is_some() {
                    "unreadable"
                } else {
                    status
                }
                .to_string(),
                detail: reason(&spec.array_id).unwrap_or(detail),
            }
        })
        .chain(unlisted)
        .collect()
}

/// The apply-time gate: the candidate the request names, out of a FRESHLY
/// measured scan, and only when it may still be adopted.
///
/// Nothing here trusts the scan the dialog was drawn from. Between that scan
/// and this call a member can be pulled, wiped, or claimed by another array,
/// and each of those turns an `importable` candidate into a refusal.
pub fn import_selection<'a>(
    candidates: &'a [NasElasticImportCandidate],
    array_id: &str,
    confirm_name: &str,
) -> Result<&'a NasElasticImportCandidate> {
    let candidate = candidates
        .iter()
        .find(|candidate| candidate.array_id == array_id)
        .ok_or_else(journal_gone)?;
    // The same refusal every other retype-to-confirm path answers with, so
    // one typo reads the same wherever it happens.
    super::refusal::require(candidate.name == confirm_name, confirm_mismatch)?;
    match candidate.status.as_str() {
        "importable" => Ok(candidate),
        "already_known" => Err(store::elastic_already_adopted().into()),
        // Counts, and the one name that is a name: a REUSED member is here
        // under a kernel name. A missing member's part in the array is
        // words, and the dialog already lists it in the admin's language
        // from the scan's structured members.
        _ => {
            let total = candidate.disks_matched as usize
                + candidate.disks_missing.len()
                + candidate.disks_reused.len();
            let reused = candidate
                .disks_reused
                .iter()
                .map(|m| m.disk_name.as_str())
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            Err(Refusal::conflict(
                "elastic_import_incomplete",
                format!(
                    "The array is incomplete: {} of {total} disks confirmed the UUID its journal recorded \
                     (missing: {}; reused: {})",
                    candidate.disks_matched,
                    candidate.disks_missing.len(),
                    if reused.is_empty() { "none" } else { reused.as_str() },
                ),
            )
            .param("matched", candidate.disks_matched)
            .param("total", total)
            .param("missing", candidate.disks_missing.len())
            .param("reused", reused)
            .into())
        }
    }
}

/// The journal the request names is not in this node's scan (any more).
fn journal_gone() -> Refusal {
    Refusal::not_found(
        "elastic_journal_gone",
        "This node no longer sees the array's journal; scan again",
    )
}

/// A retyped name that is not the name: the one refusal every
/// retype-to-confirm request answers a typo with.
pub fn confirm_mismatch() -> Refusal {
    Refusal::bad_request(
        "confirm_mismatch",
        "the typed confirmation does not match the name",
    )
}

/// The helper's refusal line, bounded. The broker already caps stderr, and a
/// refusal is one sentence; this keeps a runaway one out of a dialog.
fn helper_detail(stderr: &str) -> String {
    let line = stderr.trim().lines().next().unwrap_or_default();
    // A coded refusal (helper 0.17.4) becomes a sentence of the core's own
    // refusal: its English sentence, never a second wire inside the first.
    let line = match line
        .strip_prefix("tentanas-helper: ")
        .and_then(|rest| rest.split_once(": "))
    {
        Some((label, text)) if tentanas_helper::refusal::is_wire(text) => {
            format!(
                "tentanas-helper: {label}: {}",
                tentanas_helper::refusal::sentence(text)
            )
        }
        _ => line.to_string(),
    };
    let text: String = line.chars().take(200).collect();
    if text.is_empty() {
        "the helper gave no reason".to_string()
    } else {
        text
    }
}

/// The journals of every owner on this node. Privileged even though it reads
/// nothing but files: `/var/lib/tentanas` is `0700 root` and the service runs
/// unprivileged, so there is no other way to learn that a lost array exists.
pub async fn journals(
    db: &DbPool,
    explicit: Option<&ElevationToken>,
) -> Result<ElasticJournalsResult> {
    let (out, _) = super::broker::run_privileged(
        db,
        &HelperCommand::ElasticJournals {},
        explicit,
        Duration::from_secs(60),
    )
    .await?;
    // The helper's own one-line refusal is the only thing that can say WHY a
    // journal could not be read (a corrupt file, a foreign mode), so it
    // travels with the error instead of being replaced by it.
    super::refusal::require(out.success() && out.stdout.len() < 512 * 1024, || {
        Refusal::not_available(
            "elastic_journals_unreadable",
            format!(
                "The array journals cannot be read (code {}): {}",
                out.code,
                helper_detail(&out.stderr)
            ),
        )
    })?;
    let result: ElasticJournalsResult = serde_json::from_str(&out.stdout)?;
    for entry in &result.arrays {
        entry.spec.validate()?;
    }
    Ok(result)
}

/// One scan, as the dialog reads it: the journals, this node's live disk
/// signatures and the arrays it already knows, turned into candidates.
/// `orgs_on_node` is what hides another tenant's journals (`owner_kind`).
pub async fn import_scan(
    db: &DbPool,
    owner: &ElasticOwner,
    orgs_on_node: &BTreeSet<String>,
    explicit: Option<&ElevationToken>,
) -> Result<Vec<NasElasticImportCandidate>> {
    Ok(scan_journals(db, owner, orgs_on_node, explicit).await?.1)
}

/// The journals and the candidates made of them, from ONE read. The apply
/// path needs both: the candidate for its gate, and the journal for the
/// previous owner's ids - which go to the server log only, and which a
/// candidate of another installation deliberately does not carry
/// (`owner_ids_for`).
async fn scan_journals(
    db: &DbPool,
    owner: &ElasticOwner,
    orgs_on_node: &BTreeSet<String>,
    explicit: Option<&ElevationToken>,
) -> Result<(ElasticJournalsResult, Vec<NasElasticImportCandidate>)> {
    let journals = journals(db, explicit).await?;
    super::disks::refresh_inventory(db).await?;
    let known = store::elastic_array_identities(db)?;
    let candidates = import_candidates(
        &journals.arrays,
        &journals.unreadable,
        &super::disks::snapshot().0,
        &known,
        owner,
        orgs_on_node,
    );
    Ok((journals, candidates))
}

/// Adopts one scanned array. Verifies again on its own measurement, re-owns
/// the journal, then writes the row - in that order, because a row whose
/// journal still names the previous owner describes an array this instance
/// cannot operate.
///
/// Another tenant's journal cannot get past `import_selection`: the scan it
/// picks from never lists one (`import_candidates`), so the refusal is the
/// same "no such journal" a made-up `array_id` gets and confirms nothing.
pub async fn import_apply(
    db: &DbPool,
    owner: &ElasticOwner,
    orgs_on_node: &BTreeSet<String>,
    array_id: &str,
    confirm_name: &str,
    started_by: &str,
    explicit: Option<&ElevationToken>,
) -> Result<String> {
    let (journals, candidates) = scan_journals(db, owner, orgs_on_node, explicit).await?;
    let candidate = import_selection(&candidates, array_id, confirm_name)?;
    // The previous owner, for the SERVER LOG only, from the journal itself:
    // the candidate blanks another installation's ids (`owner_ids_for`), and
    // a candidate that passed the gate always has its journal in this read.
    // Nothing the admin reads carries these ids - not the array's state, not
    // the job log (`store::elastic_import`).
    let previous = journals
        .arrays
        .iter()
        .find(|entry| entry.spec.array_id == array_id)
        .map(|entry| entry.spec.owner.clone())
        .ok_or_else(journal_gone)?;
    let name = candidate.name.clone();
    let (out, _) = super::broker::run_privileged(
        db,
        &HelperCommand::ElasticAdopt {
            array_id: array_id.to_string(),
            owner: owner.clone(),
        },
        explicit,
        Duration::from_secs(60),
    )
    .await?;
    super::refusal::require(out.success() && out.stdout.len() < 64 * 1024, || {
        Refusal::not_available(
            "elastic_adopt_failed",
            format!(
                "The array journal cannot be taken over (code {}): {}",
                out.code,
                helper_detail(&out.stderr)
            ),
        )
        .param("array", &name)
    })?;
    let spec: ElasticCreateSpec = serde_json::from_str(&out.stdout)?;
    spec.validate()?;
    super::refusal::require(
        spec.owner == *owner && spec.array_id == array_id && spec.name == name,
        || {
            Refusal::conflict(
                "elastic_adopt_mismatch",
                "The helper answered the adoption with another array's specification; nothing was recorded",
            )
            .param("array", &name)
        },
    )?;
    store::elastic_import(db, &spec, started_by)?;
    // The audit of WHO the array was taken from. Ids are an operator's
    // business, so they go where the operator reads - the node's log - and
    // never onto a screen another tenant's admin may be looking at.
    tracing::info!(
        array_id,
        array = %name,
        previous_org_id = %previous.org_id,
        previous_addon_id = %previous.addon_id,
        org_id = %owner.org_id,
        addon_id = %owner.addon_id,
        started_by,
        "tentanas Elastic: array adopted from its previous owner"
    );
    Ok(name)
}

async fn execute_job(
    h: &jobs::JobHandle,
    spec: ElasticCreateSpec,
    operation_id: String,
    run: impl std::future::Future<Output = Result<super::broker::CommandOutput>>,
) -> Result<()> {
    let result = async {
        let out = run.await?;
        ensure!(
            out.success(),
            "The Elastic helper exited with code {}",
            out.code
        );
        ensure!(
            out.stdout.len() < 64 * 1024,
            "The Elastic answer exceeds its size limit"
        );
        let result: ElasticResult = serde_json::from_str(&out.stdout)?;
        // A Restore of an array an add is unfinished on answers with the
        // add's disk counted (K5); the add itself is what finishes it.
        let pinned = store::unfinished_elastic_add_disk(h.db(), &spec.owner, &spec.array_id)?;
        validate_result(&answered_spec(&spec, pinned.as_ref(), &result)?, &result)?;
        Ok::<_, anyhow::Error>(result)
    }
    .await;
    let key = format!("elastic:{}:restore", spec.array_id);
    match result {
        Ok(result) => {
            store::finish_elastic_operation(h.db(), &spec.owner, &operation_id, Ok(&result))?;
            if result.stage != ElasticStage::Ready {
                // A coded helper note (0.17.4) is carried whole as the alert's
                // `helper_detail`, which the screen words; the English
                // sentences here take only its sentence.
                let detail = result
                    .detail
                    .as_deref()
                    .map(tentanas_helper::refusal::sentence)
                    .filter(|sentence| !sentence.is_empty())
                    .unwrap_or("The array needs intervention; its reservations are kept");
                // The helper's own text, when it gave one, is shown as-is;
                // without it the screen words the default itself.
                let text = store::AlertText::new(
                    "elastic_needs_attention",
                    "The array needs intervention",
                    detail,
                )
                .param("array", &spec.name);
                let text = match result.detail.as_deref() {
                    Some(helper) => text.param("helper_detail", helper),
                    None => text,
                };
                store::raise_coded_alert(
                    h.db(),
                    &key,
                    "warning",
                    "elastic-array",
                    &spec.name,
                    &text,
                )?;
                // Create and Restore share this body; a Create runs under the
                // intent's own operation id, a Restore under a fresh one, so
                // the words say which of the two ended this way (critic wave
                // 15, MINOR 2).
                // Each code is spelled at its constructor, so the scans that
                // demand words for every code the node sends see both.
                let refusal = if operation_id == spec.operation_id {
                    Refusal::not_available("elastic_create_needs_attention", detail)
                } else {
                    Refusal::not_available("elastic_restore_needs_attention", detail)
                };
                return Err(refusal.into());
            }
            store::resolve_alert(h.db(), &key)?;
            h.progress(100);
            Ok(())
        }
        Err(error) => {
            let detail = format!("{error}; a lost answer does not prove that I/O stopped");
            store::finish_elastic_operation(h.db(), &spec.owner, &operation_id, Err(&detail))?;
            // Refused as busy, nothing ran: no alert, and the caller asks again.
            if !error
                .to_string()
                .contains(tentanas_helper::elastic::ELASTIC_BUSY)
            {
                let text = store::AlertText::new(
                    "elastic_result_unconfirmed",
                    "The array's result is not confirmed",
                    &detail,
                )
                .param("array", &spec.name)
                .param("error", &error);
                store::raise_coded_alert(
                    h.db(),
                    &key,
                    "warning",
                    "elastic-array",
                    &spec.name,
                    &text,
                )?;
            }
            Err(error)
        }
    }
}

pub fn snapraid_kind(kind: &ElasticSnapraidKind) -> &'static str {
    match kind {
        ElasticSnapraidKind::Sync => "sync",
        ElasticSnapraidKind::Scrub => "scrub",
        ElasticSnapraidKind::Fix { .. } => "fix",
    }
}

/// The disk a repair names, or `None` for the array-wide operations.
pub fn snapraid_disk(kind: &ElasticSnapraidKind) -> Option<&str> {
    match kind {
        ElasticSnapraidKind::Fix { disk } => Some(disk.as_str()),
        _ => None,
    }
}

/// The helper command of one SnapRAID run. `acknowledge_parity_fault` is
/// carried into a Sync only - the admin's confirm of a Sync over a recorded
/// Scrub or Repair fault, naming that fault's operation, which the helper
/// refuses without it - and is meaningless for the other two kinds, which
/// never carry it.
pub fn snapraid_command(
    owner: &ElasticOwner,
    array_id: &str,
    operation_id: &str,
    kind: &ElasticSnapraidKind,
    acknowledge_parity_fault: Option<&str>,
) -> HelperCommand {
    match kind {
        ElasticSnapraidKind::Sync => HelperCommand::ElasticSync {
            owner: owner.clone(),
            array_id: array_id.into(),
            operation_id: operation_id.into(),
            acknowledge_parity_fault: acknowledge_parity_fault.map(str::to_string),
        },
        ElasticSnapraidKind::Scrub => HelperCommand::ElasticScrub {
            owner: owner.clone(),
            array_id: array_id.into(),
            operation_id: operation_id.into(),
        },
        ElasticSnapraidKind::Fix { disk } => HelperCommand::ElasticFix {
            owner: owner.clone(),
            array_id: array_id.into(),
            operation_id: operation_id.into(),
            disk: disk.clone(),
        },
    }
}

pub fn add_disk_command(
    owner: &ElasticOwner,
    array_id: &str,
    operation_id: &str,
    disk: &ElasticDiskSpec,
) -> HelperCommand {
    HelperCommand::ElasticAddDisk {
        owner: owner.clone(),
        array_id: array_id.into(),
        operation_id: operation_id.into(),
        disk: disk.clone(),
    }
}

pub fn add_disk_abort_command(
    owner: &ElasticOwner,
    array_id: &str,
    operation_id: &str,
    disk: &ElasticDiskSpec,
) -> HelperCommand {
    HelperCommand::ElasticAddDiskAbort {
        owner: owner.clone(),
        array_id: array_id.into(),
        operation_id: operation_id.into(),
        disk: disk.clone(),
    }
}

/// The refusal a job reports for one of the helper's closed refusal codes,
/// as the code the screen words (`refusal.elastic_<code>`, `format.js`
/// `errMessage`). A code outside the vocabulary is not invented a sentence:
/// the caller's own fallback is used.
pub fn refusal_error(code: &str) -> Option<String> {
    const CODES: &[&str] = &[
        "no_parity",
        "precondition_failed",
        "unsynced_changes",
        "empty_parity",
        "operation_pending",
        "attention_other",
        "fault_unacknowledged",
        "attention_add_disk",
        "attention_parity_fault",
        "disk_claimed",
        "add_joined",
        "disk_absent",
    ];
    CODES
        .contains(&code)
        .then(|| format!("refusal:elastic_{code}"))
}

pub fn dissolve_command(owner: &ElasticOwner, array_id: &str, operation_id: &str) -> HelperCommand {
    HelperCommand::ElasticDestroy {
        owner: owner.clone(),
        array_id: array_id.into(),
        operation_id: operation_id.into(),
    }
}

pub fn validate_snapraid_result(
    spec: &ElasticCreateSpec,
    operation_id: &str,
    kind: &ElasticSnapraidKind,
    result: &ElasticSnapraidResult,
) -> Result<()> {
    let repairing = matches!(kind, ElasticSnapraidKind::Fix { .. });
    if result.run.outcome == ElasticSnapraidOutcome::Refused {
        validate_observation(spec, &result.state)?;
    } else {
        validate_result(spec, &result.state)?;
    }
    let run = &result.run;
    ensure!(
        run.operation_id == operation_id && run.kind == *kind,
        "The SnapRAID answer is about another operation"
    );
    tentanas_helper::elastic::validate_elastic_uuid(&run.operation_id)?;
    ensure!(
        operation_id != spec.operation_id,
        "A SnapRAID operation cannot stand in for Create"
    );
    let started = chrono::DateTime::parse_from_rfc3339(&run.started_at)?;
    let finished = chrono::DateTime::parse_from_rfc3339(
        run.finished_at
            .as_deref()
            .ok_or_else(|| anyhow!("The SnapRAID operation has no end time"))?,
    )?;
    ensure!(
        finished >= started && run.detail.as_ref().is_none_or(|d| d.len() < 8192),
        "The SnapRAID result's times or description are inconsistent"
    );
    match run.outcome {
        // A REFUSAL WROTE NOTHING (I5), whatever stage the array stands in:
        // the helper answers its admission gate with the journal exactly as
        // it read it - an array that needs attention for a cause the run does
        // not resolve, one with an intent pending, one an add is unfinished
        // on - and the core closes the run `failed` with the array untouched.
        ElasticSnapraidOutcome::Refused => {
            ensure!(
                run.exit_code.is_none()
                    && run.total_blocks.is_none()
                    && run.checked_blocks.is_none()
                    && run.accessed_mb.is_none()
                    && run.errors_file.is_none()
                    && run.errors_io.is_none()
                    && run.errors_data.is_none()
                    && matches!(
                        run.detail.as_deref(),
                        Some(
                            "no_parity"
                                | "precondition_failed"
                                | "unsynced_changes"
                                | "empty_parity"
                                // The admission gate's own vocabulary
                                // (`ElasticRefusal`) for a Sync, Scrub or Fix.
                                | "operation_pending"
                                | "attention_other"
                                | "fault_unacknowledged"
                                | "attention_add_disk"
                        )
                    )
                    // A Sync is the only run an acknowledgement is about.
                    && (run.detail.as_deref() != Some("fault_unacknowledged")
                        || *kind == ElasticSnapraidKind::Sync)
                    && result.state.last_run.as_ref() != Some(run),
                "An unconfirmed refusal before the run"
            );
        }
        ElasticSnapraidOutcome::Succeeded => {
            let empty_sync = *kind == ElasticSnapraidKind::Sync
                && run.total_blocks == Some(0)
                && run.checked_blocks.is_none()
                && run.accessed_mb.is_none()
                && run.errors_file.is_none()
                && run.errors_io.is_none()
                && run.errors_data.is_none();
            ensure!(
                result.state.stage == ElasticStage::Ready
                    && result.state.last_run.as_ref() == Some(run)
                    && run.exit_code == Some(0)
                    // A REPAIR reports the errors it repaired, so its counters
                    // are its work and not its failure - demanding three zeroes
                    // here would reject every run that actually rebuilt
                    // anything. Its success is the exit code plus the array
                    // coming back Ready, which is what `perform_maintenance`
                    // and the helper's own summary contract decided.
                    && (repairing
                        || empty_sync
                        || (run.errors_file == Some(0)
                            && run.errors_io == Some(0)
                            && run.errors_data == Some(0))),
                "An unconfirmed SnapRAID success"
            );
            if *kind == ElasticSnapraidKind::Scrub {
                ensure!(
                    run.total_blocks
                        .zip(run.checked_blocks)
                        .is_some_and(|(total, checked)| checked > 0 && checked <= total)
                        && run.accessed_mb.is_some(),
                    "The scrub did not confirm its full range"
                );
            }
            if *kind == ElasticSnapraidKind::Sync {
                ensure!(
                    result.state.sync_completed_at == run.finished_at,
                    "Another sync checkpoint"
                );
            }
            if let ElasticSnapraidKind::Fix { disk } = kind {
                // A repair rebuilds data from the parity checkpoint that is
                // already on disk; it writes no new checkpoint, so claiming
                // one would date the array's protection to the repair.
                ensure!(
                    result.state.sync_completed_at.as_ref() != run.finished_at.as_ref(),
                    "A repair writes no sync checkpoint"
                );
                ensure!(
                    spec.data.iter().enumerate().any(|(index, _)| {
                        tentanas_helper::elastic::data_branch_name(index + 1) == *disk
                    }),
                    "The repair names a disk the array does not have"
                );
            }
        }
        // A Sync that ran with the share writable and skipped the files that
        // changed under it. The array serves on with parity marked out of date,
        // and the checkpoint stays where the last complete Sync put it.
        ElasticSnapraidOutcome::Partial => {
            ensure!(
                *kind == ElasticSnapraidKind::Sync
                    && result.state.stage == ElasticStage::Ready
                    && result.state.last_run.as_ref() == Some(run)
                    && partial_sync_counters(run)
                    && result.state.parity_stale
                    && result.state.sync_completed_at != run.finished_at,
                "An unconfirmed partial sync"
            );
        }
        ElasticSnapraidOutcome::Failed | ElasticSnapraidOutcome::NeedsAttention => {
            ensure!(
                result.state.stage == ElasticStage::NeedsAttention
                    && result.state.last_run.as_ref() == Some(run),
                "A SnapRAID failure did not keep the unfinished operation"
            );
        }
        // A repair that ran to its end and wrote NOTHING. It is only ever a
        // repair, it reports what it found, and the array is exactly as it was
        // - which is what keeps the fault it was started for in place.
        ElasticSnapraidOutcome::NothingRepaired => {
            ensure!(
                repairing
                    && result.state.last_run.as_ref() == Some(run)
                    && run.exit_code == Some(0)
                    && run.detail.as_ref().is_some_and(|detail| !detail.is_empty())
                    && result.state.sync_completed_at.as_ref() != run.finished_at.as_ref(),
                "An unconfirmed repair without effect"
            );
        }
        ElasticSnapraidOutcome::Running => {
            return Err(anyhow!("The helper delivered no terminal result"));
        }
    }
    Ok(())
}

async fn execute_snapraid_job(
    h: &jobs::JobHandle,
    spec: &ElasticCreateSpec,
    operation_id: &str,
    kind: &ElasticSnapraidKind,
    run: impl std::future::Future<Output = Result<super::broker::CommandOutput>>,
) -> Result<()> {
    let output = run.await?;
    ensure!(
        output.success() && output.stdout.len() < 64 * 1024,
        "No trustworthy SnapRAID result"
    );
    let result: ElasticSnapraidResult = serde_json::from_str(&output.stdout)?;
    // While an add is pinned the helper's journal counts its disk too, and a
    // run refused over it answers about THAT array (K5).
    let pinned = store::unfinished_elastic_add_disk(h.db(), &spec.owner, &spec.array_id)?;
    validate_snapraid_result(
        &answered_spec(spec, pinned.as_ref(), &result.state)?,
        operation_id,
        kind,
        &result,
    )?;
    store::record_snapraid_result(h.db(), &spec.owner, operation_id, &result)?;
    // A REFUSAL is worded by the screen from its closed code: the helper
    // changed nothing, and the reason is what the admin acts on.
    if result.run.outcome == ElasticSnapraidOutcome::Refused {
        if let Some(refusal) = result.run.detail.as_deref().and_then(refusal_error) {
            return Err(anyhow!(refusal));
        }
    }
    // The job's error line is worded by the screen from the code; the
    // helper's own sentence, when it gave one, is its tooltip. A helper that
    // coded the outcome itself (0.17.4: "nothing was repaired", errors it
    // cannot recover) is more precise than the generic code, so its refusal
    // is the error as it came.
    let succeeded = matches!(
        result.run.outcome,
        ElasticSnapraidOutcome::Succeeded | ElasticSnapraidOutcome::Partial
    );
    if let Some(coded) = result
        .run
        .detail
        .as_deref()
        .filter(|detail| !succeeded && tentanas_helper::refusal::is_wire(detail))
    {
        return Err(anyhow!("{coded}"));
    }
    require(succeeded, || {
        Refusal::not_available(
            "elastic_snapraid_failed",
            result
                .run
                .detail
                .as_deref()
                .unwrap_or("The SnapRAID run did not succeed"),
        )
    })?;
    Ok(())
}

pub fn mover_command(
    owner: &ElasticOwner,
    array_id: &str,
    operation_id: &str,
    resume_operation_id: &str,
    rules: &MoverRules,
    coupled_sync: bool,
) -> HelperCommand {
    HelperCommand::ElasticMover {
        array_id: array_id.into(),
        owner: owner.clone(),
        operation_id: operation_id.into(),
        resume_operation_id: resume_operation_id.into(),
        rules: rules.clone(),
        coupled_sync,
    }
}

/// The mover's answer, against the intent that asked for it.
///
/// The SHAPE of `last_mover` - both uuids canonical, the resume distinct from
/// the run and from Create, the times in order, an unfinished run without a
/// finish time, and the coupled sync belonging to this operation and sitting
/// inside the mover's own window - is already enforced by
/// `validate_observation`, which every Elastic answer passes through. This
/// routes the mover result through that same validator instead of growing a
/// second one that could drift from it.
pub fn validate_mover_result(
    spec: &ElasticCreateSpec,
    operation_id: &str,
    result: &ElasticMoverResult,
) -> Result<()> {
    // A completed run leaves the array serving, so it is held to the full
    // `Ready` contract - which is what proves no Hold stands and the union is
    // read-write; one that stopped part-way is only an observation.
    if result.run.phase == ElasticMoverPhase::Complete {
        validate_result(spec, &result.state)?;
        ensure!(
            result.state.stage == ElasticStage::Ready,
            "A completed mover run without a ready array"
        );
    } else {
        validate_observation(spec, &result.state)?;
    }
    let run = &result.run;
    // THE ONE CHECK `validate_observation` CANNOT MAKE: it never sees the job's
    // operation id, so it cannot tell this answer apart from an older run the
    // helper still reports as `last_mover`. Without it a mover job could be
    // closed by the result of the previous one.
    ensure!(
        run.operation_id == operation_id,
        "The mover answer is about another operation"
    );
    ensure!(
        result.state.last_mover.as_ref() == Some(run),
        "The mover result is not the array's state"
    );
    ensure!(
        run.detail.as_ref().is_none_or(|d| d.len() < 8192),
        "The mover result's description is too long"
    );
    // A terminal answer is Complete, or NeedsAttention: closed, or left for the
    // next run with something unresolved. Anything still moving is the helper
    // failing to deliver a verdict.
    ensure!(
        matches!(
            run.phase,
            ElasticMoverPhase::Complete | ElasticMoverPhase::NeedsAttention
        ),
        "The helper delivered no terminal mover result"
    );
    Ok(())
}

async fn execute_mover_job(
    h: &jobs::JobHandle,
    spec: &ElasticCreateSpec,
    operation_id: &str,
    run: impl std::future::Future<Output = Result<super::broker::CommandOutput>>,
) -> Result<()> {
    let output = run.await?;
    ensure!(
        output.success() && output.stdout.len() < 64 * 1024,
        "No trustworthy mover result"
    );
    let result: ElasticMoverResult = serde_json::from_str(&output.stdout)?;
    validate_mover_result(spec, operation_id, &result)?;
    store::record_mover_result(h.db(), &spec.owner, operation_id, &result)?;
    if let Err(error) = record_conflict_alert(h.db(), &spec.name, &result.state.conflicts) {
        tracing::warn!(
            "tentanas mover: conflict alert of {} not recorded: {error}",
            spec.name
        );
    }
    // Worded by the screen from the code, the helper's sentence as its
    // tooltip (a coded one reads as its sentence: one code per line).
    require(result.run.phase == ElasticMoverPhase::Complete, || {
        Refusal::not_available(
            "elastic_mover_unfinished",
            result
                .run
                .detail
                .as_deref()
                .map(tentanas_helper::refusal::sentence)
                .unwrap_or("The mover did not finish moving the files"),
        )
    })?;
    Ok(())
}

pub fn spawn_mover(
    db: &DbPool,
    array: &ElasticArrayRow,
    started_by: &str,
    explicit: Option<Arc<ElevationToken>>,
) -> Result<tentaflow_protocol::tentanas::NasJob> {
    let spec = array.persisted_spec()?.clone();
    let operation_id = uuid::Uuid::now_v7().to_string();
    // A SECOND reservation, distinct from the run's own and from Create: the
    // helper refuses a command whose resume repeats its operation, and
    // `validate_observation` refuses such an answer. The helper records it
    // with the run; a restart of the same operation must carry it.
    let resume_operation_id = uuid::Uuid::now_v7().to_string();
    let rules = array.mover_rules();
    let coupled_sync = array.mover.coupled_sync;
    let intent = jobs::ElasticJobIntent::Mover {
        owner: spec.owner.clone(),
        array_id: spec.array_id.clone(),
        operation_id: operation_id.clone(),
        resume_operation_id: resume_operation_id.clone(),
        rules: rules.clone(),
        coupled_sync,
    };
    jobs::spawn(
        db,
        "elastic_mover",
        &array.name,
        started_by,
        Some(intent),
        None,
        move |h| async move {
            let command = mover_command(
                &spec.owner,
                &spec.array_id,
                &operation_id,
                &resume_operation_id,
                &rules,
                coupled_sync,
            );
            // A Hold an older helper's mover left is released by the helper
            // itself before it moves anything; the result is then held to the
            // `Ready` contract, which proves the union serves read-write.
            let run = jobs::run_step(
                &h,
                &command,
                explicit.as_deref(),
                Duration::from_secs(24 * 60 * 60),
            );
            execute_mover_job(&h, &spec, &operation_id, run).await
        },
    )
}

/// Starts one Sync, Scrub or Fix. `acknowledge_parity_fault` is the admin's
/// confirm of a Sync over a recorded fault; the scheduler passes `false`
/// always, and only the manual Sync request may pass `true`.
pub fn spawn_snapraid(
    db: &DbPool,
    array: &ElasticArrayRow,
    started_by: &str,
    explicit: Option<Arc<ElevationToken>>,
    kind: ElasticSnapraidKind,
    acknowledge_parity_fault: Option<String>,
) -> Result<tentaflow_protocol::tentanas::NasJob> {
    let spec = array.persisted_spec()?.clone();
    let operation_id = uuid::Uuid::now_v7().to_string();
    let acknowledge_parity_fault =
        acknowledge_parity_fault.filter(|_| kind == ElasticSnapraidKind::Sync);
    let intent = jobs::ElasticJobIntent::Snapraid {
        owner: spec.owner.clone(),
        array_id: spec.array_id.clone(),
        operation_id: operation_id.clone(),
        kind: kind.clone(),
        acknowledge_parity_fault: acknowledge_parity_fault.clone(),
    };
    jobs::spawn(
        db,
        &format!("elastic_{}", snapraid_kind(&kind)),
        &array.name,
        started_by,
        Some(intent),
        None,
        move |h| async move {
            let command = snapraid_command(
                &spec.owner,
                &spec.array_id,
                &operation_id,
                &kind,
                acknowledge_parity_fault.as_deref(),
            );
            let run = jobs::run_step(
                &h,
                &command,
                explicit.as_deref(),
                Duration::from_secs(24 * 60 * 60),
            );
            execute_snapraid_job(&h, &spec, &operation_id, &kind, run).await
        },
    )
}

/// The array the add would produce, as its persisted intention: the row's own
/// spec with one more data disk on the end.
///
/// It exists because BOTH sides need exactly this object and neither may build
/// its own: the helper's answer is validated against it, and the disk row is
/// written from the same slot it puts the disk in. Two constructions of "the
/// array plus one disk" that disagreed by a slot would write a row for one
/// array and validate the answer of another.
pub fn spec_with_added_disk(
    spec: &ElasticCreateSpec,
    disk: &ElasticDiskSpec,
) -> Result<ElasticCreateSpec> {
    let mut after = spec.clone();
    after.data.push(disk.clone());
    after.validate()?;
    Ok(after)
}

/// THE ONE ANSWER to "which array does this helper answer describe" (K5).
///
/// The core's spec is the array WITHOUT an add that has not finished: the
/// member row is written only once the add succeeds. The helper's journal
/// grows the moment the add starts, so while an add is pinned
/// (`db::unfinished_elastic_add_disk`) every answer about the array - an
/// inspection, a Restore, a SnapRAID run, a refusal - may count one data disk
/// more. That answer is valid exactly then, and only for the pinned disk; any
/// other member count is an answer about some other array.
pub fn answered_spec(
    spec: &ElasticCreateSpec,
    pinned: Option<&ElasticDiskSpec>,
    result: &ElasticResult,
) -> Result<ElasticCreateSpec> {
    let members = member_count(spec);
    if result.disks.len() == members {
        return Ok(spec.clone());
    }
    match pinned {
        Some(disk) if result.disks.len() == members + 1 => spec_with_added_disk(spec, disk),
        _ => Err(anyhow!(
            "The helper's answer does not observe every disk of the array"
        )),
    }
}

/// `answered_spec` for a RECORDED answer, which may be older than the spec:
/// a run recorded before an add succeeded describes the array with fewer
/// data disks. Such a record is judged against the array as it was then -
/// the spec's own data disks, in slot order, less the ones added since.
pub fn recorded_spec(
    spec: &ElasticCreateSpec,
    pinned: Option<&ElasticDiskSpec>,
    result: &ElasticResult,
) -> Result<ElasticCreateSpec> {
    let members = member_count(spec);
    if result.disks.len() < members && members - result.disks.len() < spec.data.len() {
        let mut earlier = spec.clone();
        earlier
            .data
            .truncate(spec.data.len() - (members - result.disks.len()));
        return Ok(earlier);
    }
    answered_spec(spec, pinned, result)
}

/// The array one slot's disk replaced by another produces, validated as a
/// whole. It is the same shape `spec_with_added_disk` has, and for the same
/// reason: the rules that matter - identity uniqueness, the device ceiling,
/// the sizes - are rules about the ARRAY, not about the disk.
pub fn spec_with_replaced_disk(
    spec: &ElasticCreateSpec,
    branch: &str,
    disk: &ElasticDiskSpec,
) -> Result<ElasticCreateSpec> {
    tentanas_helper::elastic::validate_data_branch_name(branch)?;
    let slot = spec
        .data
        .iter()
        .enumerate()
        .position(|(index, _)| tentanas_helper::elastic::data_branch_name(index + 1) == branch)
        .ok_or_else(|| anyhow!("The array has no data disk '{branch}'"))?;
    let old = &spec.data[slot];
    ensure!(
        disk.bytes >= old.bytes,
        "The replacement disk is smaller than slot '{branch}' ({} < {})",
        disk.bytes,
        old.bytes
    );
    if let Some(parity) = spec.parity.iter().map(|parity| parity.bytes).min() {
        ensure!(
            disk.bytes <= parity,
            "The replacement disk is larger than the array's parity; parity would not cover all of it"
        );
    }
    let mut after = spec.clone();
    after.data[slot] = disk.clone();
    after.validate()?;
    Ok(after)
}

pub fn replace_disk_command(
    owner: &ElasticOwner,
    array_id: &str,
    operation_id: &str,
    rebuild_operation_id: &str,
    sync_operation_id: &str,
    branch: &str,
    disk: &ElasticDiskSpec,
    accept_stale_parity: bool,
) -> HelperCommand {
    HelperCommand::ElasticReplaceDisk {
        owner: owner.clone(),
        array_id: array_id.into(),
        operation_id: operation_id.into(),
        rebuild_operation_id: rebuild_operation_id.into(),
        sync_operation_id: sync_operation_id.into(),
        branch: branch.into(),
        disk: disk.clone(),
        accept_stale_parity,
    }
}

/// What the helper must have done for a replacement to count: the array serves
/// again with the NEW disk in that slot, the rebuild wrote blocks back, and the
/// Sync that followed recorded them.
pub fn validate_replace_result(
    spec_after: &ElasticCreateSpec,
    branch: &str,
    disk: &ElasticDiskSpec,
    operation_ids: (&str, &str),
    result: &tentanas_helper::elastic::ElasticReplaceResult,
) -> Result<()> {
    ensure!(
        result.branch == branch && result.disk == *disk,
        "The replacement answer is about another slot or disk"
    );
    validate_result(spec_after, &result.state)?;
    let (rebuild_id, sync_id) = operation_ids;
    let rebuild_kind = ElasticSnapraidKind::Fix {
        disk: branch.to_string(),
    };
    ensure!(
        result.rebuild.operation_id == rebuild_id && result.rebuild.kind == rebuild_kind,
        "The rebuild answer is about another operation"
    );
    ensure!(
        result.sync.operation_id == sync_id && result.sync.kind == ElasticSnapraidKind::Sync,
        "The post-rebuild sync is about another operation"
    );
    // The rebuild WROTE the disk back: a run that recovered nothing is not a
    // rebuild, and the helper reports that as its own outcome.
    ensure!(
        result.rebuild.outcome == ElasticSnapraidOutcome::Succeeded,
        "The disk rebuild did not succeed"
    );
    ensure!(
        matches!(
            result.sync.outcome,
            ElasticSnapraidOutcome::Succeeded | ElasticSnapraidOutcome::Partial
        ),
        "The sync after the rebuild did not succeed"
    );
    // The array's own state has to agree that the Sync is the last one it ran.
    ensure!(
        result.state.last_run.as_ref() == Some(&result.sync),
        "The array's state does not confirm the sync after the rebuild"
    );
    Ok(())
}

/// Why a REPLACEMENT is pointless on this slot, or `None` when it is the
/// operation the slot needs. It reads the OBSERVED array, like
/// `repair_blocker`, because presence is a measurement and not a database
/// column - and it answers only when there IS a measurement: an array whose
/// disk is gone often cannot be inspected at all after a boot, and that
/// silence must not be read as "the disk is fine".
pub fn replacement_blocker(array: &NasElasticArray, branch: &str) -> Option<String> {
    let slot = array
        .data_disks
        .iter()
        .find(|member| member.name == branch)?;
    if slot.device_present == Some(true) && slot.health != "failing" {
        return Some(format!(
            "disk '{branch}' is present on this node and reports no failure: if it has errors, \
             repair it from parity, and start a replacement after it is detached"
        ));
    }
    None
}

/// DORMANT: disk replacement is withdrawn (round 4, the owner's decision) and
/// nothing calls this. `dispatch::tentanas::elastic_replace_disk` refuses the
/// request before any write, `db::insert_job` refuses the intent so no
/// `replace_disk` operation can be opened, and the helper's `actions::run`
/// refuses the command. The helper-side banner on
/// `tentanas_helper::elastic::execution::replace_data_disk` lists what the task
/// that finishes the feature still has to solve.
pub fn spawn_replace_disk(
    db: &DbPool,
    array: &ElasticArrayRow,
    started_by: &str,
    explicit: Option<Arc<ElevationToken>>,
    branch: String,
    disk: ElasticDiskSpec,
    accept_stale_parity: bool,
) -> Result<tentaflow_protocol::tentanas::NasJob> {
    let spec_before = array.persisted_spec()?.clone();
    let spec_after = spec_with_replaced_disk(&spec_before, &branch, &disk)?;
    let operation_id = uuid::Uuid::now_v7().to_string();
    // The two SnapRAID runs the flow records get their reservations here, so
    // the request row names every operation the helper will write.
    let rebuild_operation_id = uuid::Uuid::now_v7().to_string();
    let sync_operation_id = uuid::Uuid::now_v7().to_string();
    let intent = jobs::ElasticJobIntent::ReplaceDisk {
        owner: spec_after.owner.clone(),
        array_id: spec_after.array_id.clone(),
        operation_id: operation_id.clone(),
        rebuild_operation_id: rebuild_operation_id.clone(),
        sync_operation_id: sync_operation_id.clone(),
        branch: branch.clone(),
        disk: disk.clone(),
        accept_stale_parity,
    };
    jobs::spawn(
        db,
        "elastic_replace_disk",
        &array.name,
        started_by,
        Some(intent),
        None,
        move |h| async move {
            let command = replace_disk_command(
                &spec_after.owner,
                &spec_after.array_id,
                &operation_id,
                &rebuild_operation_id,
                &sync_operation_id,
                &branch,
                &disk,
                accept_stale_parity,
            );
            // A rebuild reads every other disk of the array and writes a whole
            // disk: it takes as long as the array is large, so it gets the same
            // day-long ceiling the other Elastic operations have.
            let run = jobs::run_step(
                &h,
                &command,
                explicit.as_deref(),
                Duration::from_secs(24 * 60 * 60),
            );
            execute_replace_disk_job(
                &h,
                &spec_before,
                &spec_after,
                &operation_id,
                (&rebuild_operation_id, &sync_operation_id),
                &branch,
                &disk,
                run,
            )
            .await
        },
    )
}

async fn execute_replace_disk_job(
    h: &jobs::JobHandle,
    spec_before: &ElasticCreateSpec,
    spec_after: &ElasticCreateSpec,
    operation_id: &str,
    snapraid_ids: (&str, &str),
    branch: &str,
    disk: &ElasticDiskSpec,
    run: impl std::future::Future<Output = Result<super::broker::CommandOutput>>,
) -> Result<()> {
    let key = format!("elastic:{}:replace-disk", spec_after.array_id);
    let result = async {
        let out = run.await?;
        ensure!(
            out.success(),
            "The Elastic helper exited with code {}",
            out.code
        );
        ensure!(
            out.stdout.len() < 256 * 1024,
            "The Elastic answer exceeds its size limit"
        );
        let result: tentanas_helper::elastic::ElasticReplaceResult =
            serde_json::from_str(&out.stdout)?;
        validate_replace_result(spec_after, branch, disk, snapraid_ids, &result)?;
        Ok::<_, anyhow::Error>(result)
    }
    .await;
    let outcome = match result {
        Ok(result) => store::finish_elastic_replace_disk(
            h.db(),
            &spec_after.owner,
            operation_id,
            branch,
            disk,
            &result.state,
        )
        .map(|()| result),
        Err(error) => Err(error),
    };
    match outcome {
        Ok(result) => {
            store::resolve_alert(h.db(), &key)?;
            h.log(format!(
                "rebuilt {branch}: {}",
                result.rebuild.detail.as_deref().unwrap_or("no description")
            ));
            h.progress(100);
            Ok(())
        }
        Err(error) => {
            // The JOURNAL, not this row, is what a repeat resumes from: the
            // helper swapped the slot's identity before it formatted anything,
            // so this operation is closed as needing attention and the same
            // command may be asked again with the SAME identity - which the
            // request row above is what records.
            let _ = spec_before;
            let detail = format!("{error}; the disk replacement was not confirmed");
            store::finish_elastic_operation(h.db(), &spec_after.owner, operation_id, Err(&detail))?;
            let text = store::AlertText::new(
                "elastic_replace_unconfirmed",
                "The disk replacement is not confirmed",
                &detail,
            )
            .param("array", &spec_after.name)
            .param("error", &error);
            store::raise_coded_alert(
                h.db(),
                &key,
                "warning",
                "elastic-array",
                &spec_after.name,
                &text,
            )?;
            Err(error)
        }
    }
}

/// Members a persisted intention describes, across every role.
fn member_count(spec: &ElasticCreateSpec) -> usize {
    spec.data.len() + usize::from(spec.cache.is_some()) + spec.parity.len()
}

/// The job error of an add that stopped part-way, worded by the screen.
const ADD_STOPPED: &str = "refusal:elastic_add_stopped";
/// ...and of an undo that stopped after its first effect.
const UNDO_STOPPED: &str = "refusal:elastic_undo_stopped";

/// What one add's answer came to.
#[derive(Debug)]
enum AddVerdict {
    /// The add succeeded: the helper's array is the one with the disk.
    Joined(ElasticResult),
    /// The helper REFUSED before it changed anything (I5): the answer is the
    /// journal exactly as it was, and the job closes `failed` with the
    /// refusal's code, pinning nothing. `None` for an answer that counted the
    /// array without the disk and named no code (an older helper's).
    Refused(Option<tentanas_helper::elastic::ElasticRefusal>),
    /// The add ran and stopped part-way: the disk is the helper's pending
    /// add, the operation stays needs_attention and pins it, and the resume
    /// (or, before the disk joined the share, the undo) is the way on.
    Stopped(ElasticResult),
}

/// Reads one add's answer. WHICH array the answer describes decides which
/// spec validates it: a refusal answers with the array as it was - without
/// the disk, or with the disk when it is some OTHER add's resume that was
/// refused - and a run that got through answers with the disk. Holding a
/// refusal to `spec_after` replaced its own sentence with "Niepełny zestaw
/// obserwacji dysków", which told the admin the helper was inconsistent
/// instead of telling them why it said no.
fn add_disk_verdict(
    spec_before: &ElasticCreateSpec,
    spec_after: &ElasticCreateSpec,
    result: ElasticResult,
) -> Result<AddVerdict> {
    let grown = result.disks.len() == member_count(spec_after);
    if grown {
        validate_observation(spec_after, &result)?;
    } else {
        validate_observation(spec_before, &result)?;
    }
    if result.refused.is_some() || !grown {
        return Ok(AddVerdict::Refused(result.refused));
    }
    if result.stage == ElasticStage::Ready && result.pending_add.is_none() {
        validate_result(spec_after, &result)?;
        return Ok(AddVerdict::Joined(result));
    }
    Ok(AddVerdict::Stopped(result))
}

async fn execute_add_disk_job(
    h: &jobs::JobHandle,
    spec_before: &ElasticCreateSpec,
    spec_after: &ElasticCreateSpec,
    operation_id: &str,
    disk: &ElasticDiskSpec,
    run: impl std::future::Future<Output = Result<super::broker::CommandOutput>>,
) -> Result<()> {
    let key = format!("elastic:{}:add-disk", spec_after.array_id);
    let verdict = async {
        let out = run.await?;
        ensure!(
            out.success(),
            "The Elastic helper exited with code {}",
            out.code
        );
        ensure!(
            out.stdout.len() < 64 * 1024,
            "The Elastic answer exceeds its size limit"
        );
        let result: ElasticResult = serde_json::from_str(&out.stdout)?;
        add_disk_verdict(spec_before, spec_after, result)
    }
    .await;
    let outcome = match verdict {
        // K3: A REFUSAL IS NOT A FAULT. The row closes `failed`, which pins
        // nothing (`db::unfinished_elastic_add_disk` reads only a stopped
        // add), the array keeps its state, and no add alert is raised: the
        // job's own error is the refusal, worded by the screen.
        Ok(AddVerdict::Refused(refusal)) => {
            let error = refusal
                .and_then(|refusal| refusal_error(refusal.as_str()))
                .unwrap_or_else(|| "refusal:elastic_precondition_failed".to_string());
            store::refuse_elastic_operation(h.db(), &spec_after.owner, operation_id, &error)?;
            return Err(anyhow!(error));
        }
        // A stopped add: the helper says where, and the member row is NOT
        // written. The helper recorded the slot and the add's cause, so the
        // resume of this very disk is what finishes it.
        // The job's error is a code the screen words; the helper's own text
        // stays with the operation row and the alert (node text).
        Ok(AddVerdict::Stopped(result)) => {
            let detail = result.detail.unwrap_or_else(|| {
                "The disk add needs intervention; its reservations are kept".into()
            });
            let detail = format!("{detail}; the disk was not added to the array");
            store::finish_elastic_operation(h.db(), &spec_after.owner, operation_id, Err(&detail))?;
            let text = store::AlertText::new(
                "elastic_add_disk_unconfirmed",
                "The disk add is not confirmed",
                &detail,
            )
            .param("array", &spec_after.name)
            .param("error", &detail);
            store::raise_coded_alert(
                h.db(),
                &key,
                "warning",
                "elastic-array",
                &spec_after.name,
                &text,
            )?;
            return Err(anyhow!(ADD_STOPPED));
        }
        Ok(AddVerdict::Joined(result)) => {
            // ONE transaction writes the member row and closes the operation,
            // so the instance database never holds an array whose spec and
            // whose finished operation disagree about how many disks it has.
            store::finish_elastic_add_disk(h.db(), &spec_after.owner, operation_id, disk, &result)
                .map(|()| result)
        }
        Err(error) => Err(error),
    };
    match outcome {
        Ok(_) => {
            store::resolve_alert(h.db(), &key)?;
            h.progress(100);
            Ok(())
        }
        Err(error) => {
            let detail = format!("{error}; the disk was not added to the array");
            store::finish_elastic_operation(h.db(), &spec_after.owner, operation_id, Err(&detail))?;
            let text = store::AlertText::new(
                "elastic_add_disk_unconfirmed",
                "The disk add is not confirmed",
                &detail,
            )
            .param("array", &spec_after.name)
            .param("error", &error);
            store::raise_coded_alert(
                h.db(),
                &key,
                "warning",
                "elastic-array",
                &spec_after.name,
                &text,
            )?;
            Err(error)
        }
    }
}

pub fn spawn_add_disk(
    db: &DbPool,
    array: &ElasticArrayRow,
    started_by: &str,
    explicit: Option<Arc<ElevationToken>>,
    disk: ElasticDiskSpec,
) -> Result<tentaflow_protocol::tentanas::NasJob> {
    let spec_before = array.persisted_spec()?.clone();
    let spec_after = spec_with_added_disk(&spec_before, &disk)?;
    let operation_id = uuid::Uuid::now_v7().to_string();
    let intent = jobs::ElasticJobIntent::AddDisk {
        owner: spec_after.owner.clone(),
        array_id: spec_after.array_id.clone(),
        operation_id: operation_id.clone(),
        disk: disk.clone(),
    };
    jobs::spawn(
        db,
        "elastic_add_disk",
        &array.name,
        started_by,
        Some(intent),
        None,
        move |h| async move {
            let command = add_disk_command(
                &spec_after.owner,
                &spec_after.array_id,
                &operation_id,
                &disk,
            );
            let run = jobs::run_step(
                &h,
                &command,
                explicit.as_deref(),
                Duration::from_secs(24 * 60 * 60),
            );
            execute_add_disk_job(&h, &spec_before, &spec_after, &operation_id, &disk, run).await
        },
    )
}

/// The undo of an unfinished add. `spec` is the array WITHOUT the disk (the
/// core never wrote its member row), `disk` the pinned add's identity.
async fn execute_add_disk_abort_job(
    h: &jobs::JobHandle,
    spec: &ElasticCreateSpec,
    operation_id: &str,
    disk: &ElasticDiskSpec,
    run: impl std::future::Future<Output = Result<super::broker::CommandOutput>>,
) -> Result<()> {
    let key = format!("elastic:{}:add-disk", spec.array_id);
    let answer = async {
        let out = run.await?;
        ensure!(
            out.success(),
            "The Elastic helper exited with code {}",
            out.code
        );
        ensure!(
            out.stdout.len() < 64 * 1024,
            "The Elastic answer exceeds its size limit"
        );
        let result: ElasticResult = serde_json::from_str(&out.stdout)?;
        validate_observation(&answered_spec(spec, Some(disk), &result)?, &result)?;
        Ok::<_, anyhow::Error>(result)
    }
    .await;
    let error = match answer {
        // Refused before its first effect: the add stays exactly as it was,
        // and pinned; this row closes `failed` and changes nothing else.
        Ok(result) if result.refused.is_some() => {
            let error = result
                .refused
                .and_then(|refusal| refusal_error(refusal.as_str()))
                .unwrap_or_else(|| "refusal:elastic_precondition_failed".to_string());
            store::refuse_elastic_operation(h.db(), &spec.owner, operation_id, &error)?;
            return Err(anyhow!(error));
        }
        // The slot is gone: the helper's array is the core's again.
        Ok(result) if result.disks.len() == member_count(spec) && result.pending_add.is_none() => {
            store::finish_elastic_add_disk_abort(h.db(), &spec.owner, operation_id, &result)?;
            store::resolve_alert(h.db(), &key)?;
            h.progress(100);
            return Ok(());
        }
        // Stopped after its first effect: the add is still recorded, so it
        // stays pinned and may be undone again or resumed.
        Ok(result) => anyhow!(result
            .detail
            .unwrap_or_else(|| "Undoing the disk add needs intervention".into())),
        Err(error) => error,
    };
    let detail = format!("{error}; the disk add stays unfinished");
    store::finish_elastic_operation(h.db(), &spec.owner, operation_id, Err(&detail))?;
    let text = store::AlertText::new(
        "elastic_add_disk_abort_unconfirmed",
        "Undoing the disk add is not confirmed",
        &detail,
    )
    .param("array", &spec.name)
    .param("error", &error);
    store::raise_coded_alert(h.db(), &key, "warning", "elastic-array", &spec.name, &text)?;
    Err(anyhow!(UNDO_STOPPED))
}

pub fn spawn_add_disk_abort(
    db: &DbPool,
    array: &ElasticArrayRow,
    started_by: &str,
    explicit: Option<Arc<ElevationToken>>,
    disk: ElasticDiskSpec,
) -> Result<tentaflow_protocol::tentanas::NasJob> {
    let spec = array.persisted_spec()?.clone();
    let operation_id = uuid::Uuid::now_v7().to_string();
    let intent = jobs::ElasticJobIntent::AddDiskAbort {
        owner: spec.owner.clone(),
        array_id: spec.array_id.clone(),
        operation_id: operation_id.clone(),
        disk: disk.clone(),
    };
    jobs::spawn(
        db,
        "elastic_add_disk_abort",
        &array.name,
        started_by,
        Some(intent),
        None,
        move |h| async move {
            let command = add_disk_abort_command(&spec.owner, &spec.array_id, &operation_id, &disk);
            let run = jobs::run_step(
                &h,
                &command,
                explicit.as_deref(),
                Duration::from_secs(60 * 60),
            );
            execute_add_disk_abort_job(&h, &spec, &operation_id, &disk, run).await
        },
    )
}

/// The dissolve's answer, against the array that asked for it.
///
/// `data_kept` is checked rather than assumed: it is the promise the dialog
/// made to the admin - the disks keep their filesystems and the array import
/// takes the array back - and a helper that ever stopped keeping them must
/// fail the job instead of having the promise quietly become false.
pub fn validate_dissolve_result(
    spec: &ElasticCreateSpec,
    operation_id: &str,
    result: &ElasticDissolveResult,
) -> Result<()> {
    ensure!(
        result.array_id == spec.array_id
            && result.owner == spec.owner
            && result.name == spec.name
            && result.operation_id == operation_id,
        "The dissolve answer is about another array or operation"
    );
    ensure!(
        result.data_kept,
        "The helper did not confirm that the data is kept"
    );
    ensure!(
        result.released.first().map(String::as_str)
            == Some(tentanas_helper::elastic::union_path(&spec.name).as_str()),
        "The dissolve did not release the union first"
    );
    ensure!(
        result.steps.len() < 64 * 1024,
        "The dissolve plan exceeds its size limit"
    );
    Ok(())
}

async fn execute_dissolve_job(
    h: &jobs::JobHandle,
    spec: &ElasticCreateSpec,
    operation_id: &str,
    alerts: &[String],
    run: impl std::future::Future<Output = Result<super::broker::CommandOutput>>,
) -> Result<()> {
    let out = run.await?;
    ensure!(
        out.success(),
        "The Elastic helper exited with code {}",
        out.code
    );
    ensure!(
        out.stdout.len() < 64 * 1024,
        "The Elastic answer exceeds its size limit"
    );
    let result: ElasticDissolveResult = serde_json::from_str(&out.stdout)?;
    validate_dissolve_result(spec, operation_id, &result)?;
    for line in result.steps.lines() {
        h.log(line);
    }
    for path in &result.released {
        h.log(format!("released {path}"));
    }
    // ONLY after the node has stopped serving the array. Deleting the rows
    // first would leave a union with no supervision: nothing would know the
    // mount existed, and `block_elastic_teardown` would let an uninstall
    // proceed over a live share.
    store::delete_elastic_array(h.db(), &spec.owner, &spec.array_id)?;
    // Alerts outlive their subject: a branch alert of an array nothing has a
    // row for any more can never be resolved by a later reconcile, so it would
    // sit red on the dashboard forever.
    for key in alerts {
        store::resolve_alert(h.db(), key)?;
    }
    h.progress(100);
    Ok(())
}

pub fn spawn_dissolve(
    db: &DbPool,
    array: &ElasticArrayRow,
    started_by: &str,
    explicit: Option<Arc<ElevationToken>>,
) -> Result<tentaflow_protocol::tentanas::NasJob> {
    let spec = array.persisted_spec()?.clone();
    let operation_id = uuid::Uuid::now_v7().to_string();
    let mut alerts = alert_keys(array);
    alerts.push(format!("elastic:{}:restore", spec.array_id));
    alerts.push(format!("elastic:{}:add-disk", spec.array_id));
    let intent = jobs::ElasticJobIntent::Dissolve {
        owner: spec.owner.clone(),
        array_id: spec.array_id.clone(),
        operation_id: operation_id.clone(),
    };
    jobs::spawn(
        db,
        "elastic_destroy",
        &array.name,
        started_by,
        Some(intent),
        None,
        move |h| async move {
            let command = dissolve_command(&spec.owner, &spec.array_id, &operation_id);
            let run = jobs::run_step(
                &h,
                &command,
                explicit.as_deref(),
                Duration::from_secs(60 * 60),
            );
            execute_dissolve_job(&h, &spec, &operation_id, &alerts, run).await
        },
    )
}

pub async fn create_job(
    h: jobs::JobHandle,
    spec: ElasticCreateSpec,
    explicit: Option<Arc<ElevationToken>>,
) -> Result<()> {
    let command = HelperCommand::ElasticCreate {
        operation: spec.clone(),
    };
    let run = jobs::run_step(
        &h,
        &command,
        explicit.as_deref(),
        Duration::from_secs(24 * 60 * 60),
    );
    execute_job(&h, spec.clone(), spec.operation_id.clone(), run).await
}

/// The ONE command a restore job sends. After a reboot the helper answers a
/// private array nothing but a Restore or a Resume
/// (`tentanas_helper::elastic::runs_after_a_boot`), so a restore job that sent
/// anything first - an Inspect to look before it acts - would fail on every
/// array at every startup. A Hold an older helper's mover left is released by
/// the helper's Restore itself.
pub fn restore_command(spec: &ElasticCreateSpec) -> HelperCommand {
    HelperCommand::ElasticRestore {
        array_id: spec.array_id.clone(),
        owner: spec.owner.clone(),
    }
}

pub fn spawn_restore(
    db: &DbPool,
    array: &ElasticArrayRow,
    started_by: &str,
    explicit: Option<Arc<ElevationToken>>,
    completion: Option<tokio::sync::oneshot::Sender<Result<()>>>,
) -> Result<tentaflow_protocol::tentanas::NasJob> {
    let spec = array.persisted_spec()?.clone();
    let operation_id = uuid::Uuid::now_v7().to_string();
    let intent = jobs::ElasticJobIntent::Restore {
        owner: spec.owner.clone(),
        array_id: spec.array_id.clone(),
        operation_id: operation_id.clone(),
    };
    jobs::spawn(
        db,
        "elastic_restore",
        &array.name,
        started_by,
        Some(intent),
        completion,
        move |h| async move {
            let command = restore_command(&spec);
            let run = jobs::run_step(
                &h,
                &command,
                explicit.as_deref(),
                Duration::from_secs(24 * 60 * 60),
            );
            execute_job(&h, spec, operation_id, run).await
        },
    )
}

async fn observe_array(db: &DbPool, array: &ElasticArrayRow) -> Result<ElasticResult> {
    let spec = array.persisted_spec()?;
    let (out, _) = super::broker::run_privileged(
        db,
        &HelperCommand::ElasticInspect {
            array_id: spec.array_id.clone(),
            owner: spec.owner.clone(),
        },
        None,
        Duration::from_secs(30),
    )
    .await?;
    ensure!(
        out.success() && out.stdout.len() < 64 * 1024,
        "The array could not be read"
    );
    let result: ElasticResult = serde_json::from_str(&out.stdout)?;
    validate_observation(
        &answered_spec(spec, array.pending_add.as_ref(), &result)?,
        &result,
    )?;
    Ok(result)
}

/// Whether the helper answers about an array whose pinned add it no longer
/// holds: the array counted without the disk, no add recorded as the cause,
/// none reported unfinished. That is an undo (or a 0.13.0 refusal) whose end
/// the core did not get to record - a core restart during the undo job
/// (`fail_orphaned_jobs`) leaves exactly this (M4 of the release review).
pub fn add_undone_by_helper(array: &ElasticArrayRow, result: &ElasticResult) -> bool {
    let Ok(spec) = array.persisted_spec() else {
        return false;
    };
    array.pending_add.is_some()
        && result.disks.len() == member_count(spec)
        && result.pending_add.is_none()
        && !matches!(
            result.attention,
            Some(tentanas_helper::elastic::ElasticAttention::AddDisk { .. })
        )
}

/// Settles such an add from the helper's own answer, and re-reads the row so
/// the wire says what the array now is. A failure changes nothing: the next
/// read tries again.
fn reconcile_undone_add(db: &DbPool, array: &mut ElasticArrayRow, result: &ElasticResult) {
    if !add_undone_by_helper(array, result) {
        return;
    }
    let Ok(spec) = array.persisted_spec().cloned() else {
        return;
    };
    match store::settle_undone_add(db, &spec.owner, &spec.array_id, result) {
        Ok(()) => {
            if let Ok(Some(fresh)) = store::elastic_array(db, &spec.owner, &array.name) {
                *array = fresh;
            }
        }
        Err(error) => tracing::warn!("elastic {}: an undone add not settled: {error}", array.name),
    }
}

/// A recorded answer that counted one data disk more than its spec, from an
/// add no longer pinned (finished and undone since): its extra slot is
/// dropped before the record is judged, so one old row cannot make the whole
/// array unreadable (minor 6 of the release review).
pub fn strip_unpinned_slot(
    spec: &ElasticCreateSpec,
    pinned: Option<&ElasticDiskSpec>,
    result: &mut ElasticResult,
) {
    if pinned.is_none() && result.disks.len() == member_count(spec) + 1 {
        let extra = u16::try_from(spec.data.len() + 1)
            .ok()
            .map(ElasticRole::Data);
        result.disks.retain(|disk| Some(disk.role) != extra);
        result.pending_add = None;
    }
}

/// What a mover run would find on this array's cache right now, measured by the
/// helper without moving anything, under the rules a run would use.
///
/// Expensive by construction - a root walk of the whole cache and of every
/// process's descriptors - which is why the scheduler calls it at most once per
/// `MOVER_RETRIGGER_COOLDOWN` per array and never while an operation runs.
pub async fn observe_cache_age(db: &DbPool, array: &ElasticArrayRow) -> Result<ElasticCacheAge> {
    let spec = array.persisted_spec()?;
    let command = HelperCommand::ElasticCacheAge {
        array_id: spec.array_id.clone(),
        owner: spec.owner.clone(),
        rules: array.mover_rules(),
    };
    let (out, _) =
        super::broker::run_privileged(db, &command, None, Duration::from_secs(10 * 60)).await?;
    ensure!(
        out.success() && out.stdout.len() < 4 * 1024,
        "The files waiting on the cache could not be measured (code {})",
        out.code
    );
    Ok(serde_json::from_str(&out.stdout)?)
}

/// Just the branch measurements of one array, for the scheduler's
/// cache-pressure trigger.
///
/// It asks the helper the same question the full read does and keeps only the
/// probes, because that is all `mover_trigger` consults. The state, the
/// protection window and the parity history are deliberately not computed
/// here: none of them decides whether the cache is low, and the tick would be
/// paying for them once a minute per array.
pub async fn observe_cache(db: &DbPool, array: &ElasticArrayRow) -> Result<ArrayObservation> {
    let result = observe_array(db, array).await?;
    let mut observed = ArrayObservation {
        mount_table_known: result.union_mounted.is_some()
            && result.disks.iter().all(|d| d.mounted.is_some()),
        union_mounted: result.union_mounted,
        conflicts: result.conflicts,
        ..Default::default()
    };
    observed.record_disks(&array.name, result.disks);
    Ok(observed)
}

fn observed_protocol(
    array: &ElasticArrayRow,
    disks: &BTreeMap<String, NasDisk>,
    result: Result<ElasticResult>,
    features: &[FeatureState],
) -> NasElasticArray {
    let mut observed = ArrayObservation::default();
    let mut failure;
    let mut root_stage = None;
    let helper = result.as_ref().ok().cloned();
    match result {
        Ok(result) => {
            observed.mount_table_known =
                result.union_mounted.is_some() && result.disks.iter().all(|d| d.mounted.is_some());
            observed.union_mounted = result.union_mounted;
            observed.last_sync_at = result.sync_completed_at;
            observed.parity_stale = result.parity_stale;
            // Not stale is the helper AFFIRMING that no mover-moved bytes are
            // outstanding - a measurement, not a gap. `None` here would make
            // every healthy array read "unknown" and the protected arm dead.
            observed.moved_unsynced_bytes = if result.parity_stale {
                result.stale_parity_bytes
            } else {
                Some(0)
            };
            // Parity errors come from the runs themselves, over the window the
            // wire advertises - see `parity_errors_in_window`.
            observed.parity_errors = parity_errors_in_window(array, chrono::Utc::now());
            observed.last_mover = result.last_mover.clone();
            observed.conflicts = result.conflicts.clone();
            root_stage = Some(result.stage);
            // The helper's own sentence has no code: the screen says that the
            // helper reported a failure, and the sentence is its tooltip.
            failure = result
                .detail
                .map(|detail| CodedText::new("helper_failed", &[], detail))
                .or_else(|| {
                    if result.stage == ElasticStage::Ready
                        && result.service.as_ref().is_some_and(|service| {
                            service.mode != ElasticServiceMode::Online
                                || service.pending
                                || result.union_readonly != Some(false)
                        })
                    {
                        Some(CodedText::new(
                            "service_not_online",
                            &[],
                            "the service did not confirm online read-write mode",
                        ))
                    } else {
                        None
                    }
                });
            // A recovery after a boot stopped part-way: only a reboot retries it.
            // The code says the one thing the admin must do; the cause the
            // helper gave stays in the sentence.
            if result.restart_required {
                failure = Some(match failure {
                    Some(detail) => CodedText::new(
                        "restart_required",
                        &[],
                        // A coded helper note (0.17.4) gives its sentence:
                        // a wire in the middle of the line is read by nothing.
                        format!(
                            "the node has to be restarted: {}",
                            tentanas_helper::refusal::sentence(&detail.text)
                        ),
                    ),
                    None => CodedText::new("restart_required", &[], "the node has to be restarted"),
                });
            }
            let service_safe = result.service.as_ref().is_none_or(|service| {
                service.mode == ElasticServiceMode::Online
                    && !service.pending
                    && result.union_readonly == Some(false)
            });
            if result.stage == ElasticStage::Ready && !service_safe {
                root_stage = Some(ElasticStage::NeedsAttention);
            }
            observed.record_disks(&array.name, result.disks);
        }
        Err(error) => failure = Some(CodedText::new("helper_failed", &[], error.to_string())),
    }
    let installed = |id: &str| features.iter().any(|f| f.id == id && f.status == "ok");
    let snapraid = features.iter().find(|f| f.id == SNAPRAID_FEATURE_ID);
    let (mut state, mut detail, _) = array_state(array, &observed, &installed);
    if let Some(stage) = root_stage {
        if stage != ElasticStage::Ready {
            state = "needs_attention";
            detail = failure.unwrap_or_else(|| {
                CodedText::new(
                    "checkpoint_unfinished",
                    &[],
                    "the helper left a checkpoint unfinished",
                )
            });
        } else if array.state != "active" {
            state = if array.state == "creating" {
                "creating"
            } else {
                "needs_attention"
            };
            // A sentence the database holds (an operation's own words) has
            // no code; the empty one is the node's own and has.
            detail = if array.state_detail.is_empty() {
                CodedText::new(
                    "awaiting_confirmation",
                    &[],
                    "waiting for the operation to be durably confirmed in the instance database",
                )
            } else {
                // Stored with its codes since migration 23 (an operation's
                // error: `operation_failed` {operation}; a lost supervision:
                // `supervision_lost`), so the screen words it and keeps the
                // stored sentence for the tooltip.
                CodedText {
                    text: array.state_detail.clone(),
                    reasons: array.state_reasons.clone(),
                }
            };
        }
    } else {
        state = "unknown";
        detail = failure.unwrap_or_default();
    }
    let mut wire = to_protocol(
        array,
        disks,
        &observed,
        installed(SNAPRAID_FEATURE_ID),
        snapraid.and_then(|f| f.version.as_deref()).unwrap_or(""),
        (state, detail.text.as_str()),
    );
    wire.state_reasons = detail.reasons;
    if let Some(result) = &helper {
        apply_helper_gates(&mut wire, result);
    }
    wire
}

pub async fn list(db: &DbPool, owner: &ElasticOwner) -> Result<Vec<NasElasticArray>> {
    let rows = store::elastic_arrays(db, owner)?;
    let environment = super::environment::cached_or_probe(db).await;
    let features = environment
        .as_ref()
        .map(|e| e.features.as_slice())
        .unwrap_or(&[]);
    let disks = super::disks::snapshot()
        .0
        .into_iter()
        .map(|d| (d.disk_id.clone(), d))
        .collect();
    let mut arrays = Vec::with_capacity(rows.len());
    for mut array in rows {
        let observed = match &environment {
            Ok(_) => observe_array(db, &array).await,
            Err(error) => Err(anyhow!("The environment was not measured: {error}")),
        };
        if let Ok(result) = &observed {
            reconcile_undone_add(db, &mut array, result);
        }
        let mut wire = observed_protocol(&array, &disks, observed, features);
        fill_folder_usage(&mut wire, &array, FolderUsageCache::global());
        fill_last_known_names(&mut wire, |id| store::disk_last_name(db, id).ok().flatten());
        arrays.push(wire);
    }
    Ok(arrays)
}

pub async fn get(db: &DbPool, owner: &ElasticOwner, name: &str) -> Result<Option<NasElasticArray>> {
    Ok(list(db, owner).await?.into_iter().find(|a| a.name == name))
}

async fn restore_startup_rows<F>(rows: &[ElasticArrayRow], start: F) -> Result<()>
where
    F: FnMut(
        &ElasticArrayRow,
        tokio::sync::oneshot::Sender<Result<()>>,
    ) -> Result<tentaflow_protocol::tentanas::NasJob>,
{
    restore_startup_rows_waiting(rows, STARTUP_BUSY_WAIT, STARTUP_RESTORE_WAIT, start).await
}

/// How many times a startup Restore the helper refused as busy is asked again,
/// and how long it waits before each. Something else held the node lock for a
/// moment - a UI read, another owner's command - and nothing ran.
const STARTUP_BUSY_ATTEMPTS: u32 = 6;
const STARTUP_BUSY_WAIT: Duration = Duration::from_secs(10);

/// How long the queue waits for ONE array's Restore before it gives up on it
/// and attempts the next (W-C of the third review). A Restore mounts the
/// branches, starts mergerfs and settles at most one file record; it does not
/// sync. A job that has not answered in this long is not going to, and the
/// whole node's Sync, Scrub and mover passes are waiting behind it.
const STARTUP_RESTORE_WAIT: Duration = Duration::from_secs(10 * 60);

/// The longest the scheduler's Elastic passes wait for the startup queue. Past
/// it they run anyway: a queue this old is stuck on one array, and the cache of
/// every other array still has to be drained.
const STARTUP_GATE_MAX: Duration = Duration::from_secs(20 * 60);

/// Startup restore queues still running in this process, and when the oldest
/// of them began.
static STARTUP_RESTORES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static STARTUP_SINCE: Mutex<Option<Instant>> = Mutex::new(None);

/// Whether a startup restore queue is still running. The scheduler's Elastic
/// passes wait for it (A1 of the second review) - but never longer than
/// `STARTUP_GATE_MAX`, because a queue stuck on one array must not stop every
/// other array's Sync, Scrub and mover (W-C of the third review).
pub fn startup_restores_pending() -> bool {
    startup_restores_pending_for(STARTUP_GATE_MAX)
}

/// The same, with the bound as a parameter: a test cannot wind the clock.
pub fn startup_restores_pending_for(max: Duration) -> bool {
    if STARTUP_RESTORES.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return false;
    }
    STARTUP_SINCE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some_and(|since| since.elapsed() < max)
}

/// Held for as long as one startup restore queue runs, panic included.
pub(crate) struct StartupRestores;

impl StartupRestores {
    pub(crate) fn begin() -> Self {
        let mut since = STARTUP_SINCE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if STARTUP_RESTORES.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            *since = Some(Instant::now());
        }
        StartupRestores
    }
}

impl Drop for StartupRestores {
    fn drop(&mut self) {
        let mut since = STARTUP_SINCE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if STARTUP_RESTORES.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            *since = None;
        }
    }
}

async fn restore_startup_rows_waiting<F>(
    rows: &[ElasticArrayRow],
    busy_wait: Duration,
    restore_wait: Duration,
    mut start: F,
) -> Result<()>
where
    F: FnMut(
        &ElasticArrayRow,
        tokio::sync::oneshot::Sender<Result<()>>,
    ) -> Result<tentaflow_protocol::tentanas::NasJob>,
{
    static STARTUP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _startup = STARTUP.lock().await;
    // Every array is attempted: one array that cannot come back - refused,
    // failed, its job not accepted - must not keep every array after it down.
    // Each failure is already recorded on its own job and alert; this collects
    // them. Only a completion that never arrives stops the queue: the job's end
    // is then unknown, and its helper may still hold the node lock the next
    // restore needs.
    let mut failures = Vec::new();
    for row in rows {
        let mut attempt = 1;
        loop {
            let (completion, finished) = tokio::sync::oneshot::channel();
            if let Err(error) = start(row, completion) {
                tracing::warn!("tentanas Elastic startup: {}: {error}", row.name);
                failures.push(format!("{}: {error}", row.name));
                break;
            }
            // BOUNDED (W-C): a job that never answers is one array's failure, not
            // the node's. Its helper may still hold the node lock, so the arrays
            // after it meet a busy refusal - which is retried above.
            let answer = match tokio::time::timeout(restore_wait, finished).await {
                Ok(answer) => answer,
                Err(_) => {
                    let text = format!(
                        "{}: the restore did not answer within {restore_wait:?}",
                        row.name
                    );
                    tracing::warn!("tentanas Elastic startup: {text}");
                    failures.push(text);
                    break;
                }
            };
            match answer {
                Ok(Ok(())) => {}
                // Refused as busy: nothing ran. It is asked again, a few times, so
                // one lock collision does not leave the array unrestored.
                Ok(Err(error))
                    if error
                        .to_string()
                        .contains(tentanas_helper::elastic::ELASTIC_BUSY)
                        && attempt < STARTUP_BUSY_ATTEMPTS =>
                {
                    tracing::info!(
                        "tentanas Elastic startup: {}: helper busy, attempt {attempt}",
                        row.name
                    );
                    attempt += 1;
                    tokio::time::sleep(busy_wait).await;
                    continue;
                }
                Ok(Err(error)) => {
                    tracing::warn!("tentanas Elastic startup: {}: {error}", row.name);
                    failures.push(format!("{}: {error}", row.name));
                }
                Err(_) => {
                    failures.push(format!("{}: the restore's end was not confirmed", row.name));
                    return Err(anyhow::anyhow!(failures.join("; ")));
                }
            }
            break;
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(failures.join("; ")))
    }
}

/// The startup queue's order. A4 of the second review: share configs are
/// written once after the arrays are back - a share's state reads whether its
/// union is mounted - whatever the restores ended with, and while the queue
/// still holds the scheduler's Elastic passes, so a share an older core
/// generated gains the veto that keeps the mover's temporary and quarantined
/// files out of SMB clients' reach before anything moves.
async fn restore_then_rewrite_shares<A, F>(
    restore: impl std::future::Future<Output = Result<()>>,
    rewrite: A,
) -> Result<()>
where
    A: FnOnce() -> F,
    F: std::future::Future<Output = Result<Vec<String>>>,
{
    let restored = restore.await;
    if let Err(error) = rewrite().await {
        tracing::warn!("tentanas Elastic startup: share configs not rewritten: {error}");
    }
    restored
}

/// Who the Tasks tab shows as the starter of a boot-time Restore: the node
/// itself, not an account, exactly like `scheduler::STARTED_BY`. Every
/// author check that lets the scheduler through must let this one through
/// too (see `dispatch::tentanas::is_system_author`).
pub const STARTED_BY_STARTUP: &str = "startup";

pub fn start_restore(main_db: DbPool, db: DbPool, owner: ElasticOwner) {
    static STARTING: OnceLock<Mutex<BTreeSet<(String, String)>>> = OnceLock::new();
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let starting = STARTING.get_or_init(|| Mutex::new(BTreeSet::new()));
    let key = (owner.org_id.clone(), owner.addon_id.clone());
    if !starting
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key.clone())
    {
        return;
    }
    // Taken HERE, before the task is spawned: the scheduler's first tick may
    // run on another thread the moment it is, and it must already wait.
    let pending = StartupRestores::begin();
    runtime.spawn(async move {
        let _pending = pending;
        let outcome = async {
            if !super::instance_should_run(&main_db, &db) {
                return Ok(());
            }
            let rows = store::elastic_arrays(&db, &owner)?;
            let status = super::elevation::status(&db).await;
            let allowed =
                status.mode == "helper" && status.helper_state == "ok" && status.core_compatible;
            if allowed {
                return restore_then_rewrite_shares(
                    restore_startup_rows(&rows, |row, completion| {
                        if !super::instance_should_run(&main_db, &db) {
                            anyhow::bail!("The instance is not active; the restore stopped");
                        }
                        spawn_restore(&db, row, STARTED_BY_STARTUP, None, Some(completion))
                    }),
                    || {
                        super::shares::apply(
                            &db,
                            &main_db,
                            &owner.addon_id,
                            None,
                            super::shares::ApplyTrigger::Startup,
                        )
                    },
                )
                .await;
            }
            for row in rows {
                let spec = row.persisted_spec()?;
                let text = store::AlertText::new(
                    "elastic_restore_waiting",
                    "The array is waiting to be restored",
                    "No unattended root channel; an explicit Restore is required",
                )
                .param("array", &row.name);
                store::raise_coded_alert(
                    &db,
                    &format!("elastic:{}:restore", spec.array_id),
                    "warning",
                    "elastic-array",
                    &row.name,
                    &text,
                )?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = outcome {
            tracing::warn!("tentanas Elastic startup: {error}");
        }
        starting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One observed array on the wire, healthy, as the three lifecycle gates
    /// read it. Only the fields those gates consult are filled.
    fn observed_array() -> NasElasticArray {
        NasElasticArray {
            name: "media".into(),
            kind: KIND.into(),
            state: "active".into(),
            enabled: true,
            data_disks: vec![NasElasticBranch {
                disk_id: "media-data".into(),
                name: "d1".into(),
                role: "data".into(),
                mounted: Some(true),
                device_present: Some(true),
                health: "ok".into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn parity_run(kind: &str, outcome: &str) -> tentaflow_protocol::tentanas::NasSnapraidRun {
        tentaflow_protocol::tentanas::NasSnapraidRun {
            kind: kind.into(),
            outcome: outcome.into(),
            started_at: "2026-09-08T01:00:00Z".into(),
            finished_at: Some("2026-09-08T01:10:00Z".into()),
            // A scrub that ended without success and counted errors is what
            // marks blocks for a repair to write back.
            errors: (kind == "scrub" && matches!(outcome, "failed" | "needs_attention"))
                .then_some(7),
            ..Default::default()
        }
    }

    /// THE DEFECT THIS PINS: a repair was armed by `unresolved_operation`,
    /// which is equally true for a mover that stopped part-way and for an
    /// add-disk that failed - so the product offered to overwrite a data disk
    /// from parity over a mover's problem, and called it
    /// "nierozwiązana operacja parity". A parity repair needs parity evidence.
    #[test]
    fn a_repair_is_armed_by_parity_evidence_and_never_by_another_operation() {
        // Healthy: nothing to recover.
        assert_eq!(repair_evidence(&observed_array()), None);

        // `unresolved_operation` on its own is NOT evidence. It is what a
        // stuck mover and a failed add both set, and neither is repairable
        // from parity.
        let mut stuck = observed_array();
        stuck.unresolved_operation = true;
        stuck.state = "needs_attention".into();
        assert_eq!(
            repair_evidence(&stuck),
            None,
            "a mover or an add that stopped is not a parity fault"
        );

        // A PARITY RUN that ended without success is.
        for outcome in ["failed", "needs_attention"] {
            let mut hurt = observed_array();
            hurt.snapraid.history = vec![parity_run("scrub", outcome)];
            assert!(
                repair_evidence(&hurt)
                    .is_some_and(|why| why.contains("scrub") && why.contains('7')),
                "{outcome}: {:?}",
                repair_evidence(&hurt)
            );
        }
        // ONLY A SCRUB THAT COUNTED ERRORS. A repair writes back the blocks
        // snapraid MARKED as bad, and a scrub is what marks them: measured on
        // rig11, `-e fix` with no scrub behind it writes nothing at all and
        // still reports "Everything OK". So neither a failed Sync, nor a
        // scrub that counted no errors, nor a parity-error figure from the
        // reporting window arms a repair.
        let mut failed_sync = observed_array();
        failed_sync.snapraid.history = vec![parity_run("sync", "failed")];
        assert_eq!(
            repair_evidence(&failed_sync),
            None,
            "a failed sync marks no blocks"
        );
        let mut uncounted = observed_array();
        uncounted.snapraid.history = vec![tentaflow_protocol::tentanas::NasSnapraidRun {
            errors: Some(0),
            ..parity_run("scrub", "failed")
        }];
        assert_eq!(
            repair_evidence(&uncounted),
            None,
            "a scrub that found nothing marks nothing"
        );
        let mut counted = observed_array();
        counted.snapraid.parity_errors = Some(4);
        assert_eq!(
            repair_evidence(&counted),
            None,
            "the reporting window's figure is not a mark in the content file"
        );

        // A run that was merely REFUSED is not a fault, and neither is one
        // still going.
        for outcome in ["refused", "running", "ok", "nothing_repaired"] {
            let mut other = observed_array();
            other.snapraid.history = vec![parity_run("scrub", outcome)];
            assert_eq!(repair_evidence(&other), None, "{outcome}");
        }
        // A repair that wrote NOTHING settles nothing: the scrub's marks stand
        // and the repair is still what the array needs.
        let mut nothing = observed_array();
        nothing.snapraid.history = vec![
            parity_run("fix", "nothing_repaired"),
            parity_run("scrub", "failed"),
        ];
        assert!(
            repair_evidence(&nothing).is_some(),
            "a repair that did nothing did not settle the scrub"
        );

        // The history arrives NEWEST FIRST, so a successful repair above an
        // unsuccessful run is one that came after it and settled it - the rule
        // `db::UNRESOLVED_ELASTIC_OPERATION` applies in SQL over the same rows.
        let mut healed = observed_array();
        healed.snapraid.history = vec![parity_run("fix", "ok"), parity_run("scrub", "failed")];
        assert_eq!(repair_evidence(&healed), None);
        let mut hurt_again = observed_array();
        hurt_again.snapraid.history = vec![
            parity_run("scrub", "failed"),
            parity_run("fix", "ok"),
            parity_run("scrub", "failed"),
        ];
        assert!(
            repair_evidence(&hurt_again).is_some(),
            "a newer fault stands again"
        );
    }

    pub(crate) fn create_spec(name: &str) -> ElasticCreateSpec {
        let disk = |role: &str| tentanas_helper::elastic::ElasticDiskSpec {
            disk_id: format!("{name}-{role}"),
            wwn: Some(format!("wwn-{name}-{role}")),
            serial: Some(format!("serial-{name}-{role}")),
            bytes: 32 * 1024 * 1024 * 1024,
            expected_uuid: uuid::Uuid::new_v4().to_string(),
        };
        ElasticCreateSpec {
            array_id: uuid::Uuid::new_v4().to_string(),
            operation_id: uuid::Uuid::new_v4().to_string(),
            owner: ElasticOwner {
                org_id: "org".into(),
                addon_id: "nas".into(),
            },
            name: name.into(),
            filesystem: tentanas_helper::elastic::ElasticFilesystem::Ext4,
            data: vec![disk("data")],
            cache: None,
            parity: vec![disk("parity")],
        }
    }

    pub(crate) fn ready_result(spec: &ElasticCreateSpec) -> ElasticResult {
        ElasticResult {
            array_id: spec.array_id.clone(),
            operation_id: spec.operation_id.clone(),
            owner: spec.owner.clone(),
            stage: ElasticStage::Ready,
            union_mounted: Some(true),
            service: None,
            union_readonly: None,
            sync_completed_at: Some(store::now()),
            detail: None,
            last_run: None,
            last_mover: None,
            stale_parity_bytes: None,
            parity_stale: false,
            stuck_records: Vec::new(),
            stuck_hidden: 0,
            stuck_evicted: 0,
            restart_required: false,
            conflicts: Vec::new(),
            attention: None,
            operation_pending: false,
            transfer_open: false,
            pending_add: None,
            refused: None,
            disks: spec
                .data
                .iter()
                .enumerate()
                .map(|(i, d)| (ElasticRole::Data((i + 1) as u16), d))
                .chain(spec.cache.iter().map(|d| (ElasticRole::Cache, d)))
                .chain(
                    spec.parity
                        .iter()
                        .enumerate()
                        .map(|(i, d)| (ElasticRole::Parity((i + 1) as u8), d)),
                )
                .map(
                    |(role, d)| tentanas_helper::elastic::ElasticDiskObservation {
                        role,
                        kernel_name: Some("sdz".into()),
                        device: Some("/dev/sdz".into()),
                        observed_uuid: Some(d.expected_uuid.clone()),
                        filesystem: Some(spec.filesystem.as_str().into()),
                        device_present: Some(true),
                        mounted: Some(true),
                        size_bytes: Some(d.bytes),
                        used_bytes: Some(4096),
                        free_bytes: Some(d.bytes - 4096),
                        detail: None,
                    },
                )
                .collect(),
        }
    }

    pub(crate) fn snapraid_result(
        spec: &ElasticCreateSpec,
        operation_id: &str,
        kind: ElasticSnapraidKind,
        outcome: ElasticSnapraidOutcome,
    ) -> ElasticSnapraidResult {
        let mut state = ready_result(spec);
        let success = outcome == ElasticSnapraidOutcome::Succeeded;
        let refused = outcome == ElasticSnapraidOutcome::Refused;
        let scrubbing = kind == ElasticSnapraidKind::Scrub;
        let syncing = kind == ElasticSnapraidKind::Sync;
        let run = tentanas_helper::elastic::ElasticSnapraidRun {
            operation_id: operation_id.into(),
            kind,
            started_at: "2026-09-08T01:00:00Z".into(),
            finished_at: Some("2026-09-08T01:01:00Z".into()),
            outcome,
            exit_code: (!refused).then_some(if success { 0 } else { 1 }),
            total_blocks: success.then_some(80),
            checked_blocks: (success && scrubbing).then_some(68),
            accessed_mb: (success && scrubbing).then_some(17),
            errors_file: (!refused).then_some(0),
            errors_io: (!refused).then_some(0),
            errors_data: (!refused).then_some(if success { 0 } else { 1 }),
            detail: (!success).then(|| {
                if refused {
                    "unsynced_changes"
                } else {
                    "data_error"
                }
                .into()
            }),
        };
        if !refused {
            state.last_run = Some(run.clone());
        }
        if !success && !refused {
            state.stage = ElasticStage::NeedsAttention;
            state.detail = run.detail.clone();
        }
        if success && syncing {
            state.sync_completed_at = run.finished_at.clone();
        }
        ElasticSnapraidResult { state, run }
    }

    /// A spec with a cache branch - the only shape a mover run makes sense on.
    pub(crate) fn mover_spec(name: &str) -> ElasticCreateSpec {
        let mut spec = create_spec(name);
        spec.cache = Some(tentanas_helper::elastic::ElasticDiskSpec {
            disk_id: format!("{name}-cache"),
            wwn: Some(format!("wwn-{name}-cache")),
            serial: Some(format!("serial-{name}-cache")),
            bytes: 32 * 1024 * 1024 * 1024,
            expected_uuid: uuid::Uuid::new_v4().to_string(),
        });
        spec.validate().expect("specyfikacja z cache");
        spec
    }

    pub(crate) fn mover_result(
        spec: &ElasticCreateSpec,
        operation_id: &str,
        resume_operation_id: &str,
        phase: ElasticMoverPhase,
        counts_known: bool,
    ) -> ElasticMoverResult {
        let mut state = ready_result(spec);
        let complete = phase == ElasticMoverPhase::Complete;
        let run = ElasticMoverRun {
            operation_id: operation_id.into(),
            resume_operation_id: resume_operation_id.into(),
            phase,
            started_at: "2026-09-08T01:00:00Z".into(),
            finished_at: Some("2026-09-08T01:06:00Z".into()),
            moved_files: 7,
            moved_bytes: 42 * 1024 * 1024 * 1024,
            skipped_files: if counts_known { 2 } else { 0 },
            skipped_bytes: if counts_known { 64 } else { 0 },
            refused_files: 0,
            issues: Vec::new(),
            counts_known,
            detail: (!complete).then(|| "przerwany transfer".to_string()),
            coupled_sync: Some(tentanas_helper::elastic::ElasticSnapraidRun {
                operation_id: operation_id.into(),
                kind: ElasticSnapraidKind::Sync,
                started_at: "2026-09-08T01:00:01Z".into(),
                finished_at: Some("2026-09-08T01:05:00Z".into()),
                outcome: if complete {
                    ElasticSnapraidOutcome::Succeeded
                } else {
                    ElasticSnapraidOutcome::Failed
                },
                exit_code: Some(i32::from(!complete)),
                total_blocks: None,
                checked_blocks: None,
                accessed_mb: None,
                errors_file: Some(0),
                errors_io: Some(0),
                errors_data: Some(u64::from(!complete)),
                detail: None,
            }),
            stuck_records: Vec::new(),
            stuck_hidden: 0,
            stuck_evicted: 0,
        };
        if !complete {
            state.stage = ElasticStage::NeedsAttention;
        }
        state.last_mover = Some(run.clone());
        ElasticMoverResult { state, run }
    }

    fn observation_fixture() -> (ElasticCreateSpec, ElasticArrayRow, Vec<FeatureState>) {
        let spec = create_spec("observation");
        let row = ElasticArrayRow {
            name: spec.name.clone(),
            create_spec: Some(spec.clone()),
            enabled: true,
            state: "active".into(),
            filesystem: spec.filesystem.as_str().into(),
            branches: vec![BranchRow {
                disk_id: spec.data[0].disk_id.clone(),
                name: "d1".into(),
                role: "data".into(),
                ..Default::default()
            }],
            parity: vec![ParityRow {
                disk_id: spec.parity[0].disk_id.clone(),
                name: "p1".into(),
                index: 1,
                ..Default::default()
            }],
            ..Default::default()
        };
        let features = [MERGERFS_FEATURE_ID, SNAPRAID_FEATURE_ID]
            .into_iter()
            .map(|id| FeatureState {
                id: id.into(),
                status: "ok".into(),
                ..Default::default()
            })
            .collect();
        (spec, row, features)
    }

    #[test]
    fn legacy_ready_without_service_remains_valid() {
        let (spec, _, _) = observation_fixture();
        assert!(validate_result(&spec, &ready_result(&spec)).is_ok());
    }

    #[test]
    fn observation_and_mutation_keep_parity_sync_contract() {
        let (mut spec, mut row, features) = observation_fixture();
        for parity in [true, false] {
            if !parity {
                spec.parity.clear();
                row.parity.clear();
                row.create_spec = Some(spec.clone());
            }
            let mut result = ready_result(&spec);
            if !parity {
                result.sync_completed_at = None;
            }
            validate_result(&spec, &result).unwrap();
            let measured = validate_observation(&spec, &result).map(|()| result.clone());
            assert_eq!(
                observed_protocol(&row, &BTreeMap::new(), measured, &features).state,
                "active"
            );
            if parity {
                result.sync_completed_at = None;
                assert!(validate_result(&spec, &result).is_err());
            } else {
                result.sync_completed_at = Some(store::now());
                assert!(validate_observation(&spec, &result).is_err());
                assert!(validate_result(&spec, &result).is_err());
            }
            result.sync_completed_at = Some("invalid-date".into());
            assert!(validate_observation(&spec, &result).is_err());
        }
    }

    /// The array becomes active after a mover only on a result that proves it
    /// serves read-write: a Complete run whose array still reports a Hold, or
    /// a read-only union, is not accepted.
    #[test]
    fn a_complete_mover_result_under_a_hold_or_a_readonly_union_is_refused() {
        let spec = mover_spec("held-result");
        let (operation_id, resume_id) = (
            uuid::Uuid::now_v7().to_string(),
            uuid::Uuid::now_v7().to_string(),
        );
        let mut clean = mover_result(
            &spec,
            &operation_id,
            &resume_id,
            ElasticMoverPhase::Complete,
            true,
        );
        validate_mover_result(&spec, &operation_id, &clean).expect("serving");
        let mut held = clean.clone();
        held.state.stage = ElasticStage::NeedsAttention;
        held.state.service = Some(tentanas_helper::elastic::ElasticServiceState {
            mode: ElasticServiceMode::Hold,
            operation_id: operation_id.clone(),
            pending: false,
        });
        held.state.union_readonly = Some(true);
        assert!(validate_mover_result(&spec, &operation_id, &held).is_err());
        clean.state.service = Some(tentanas_helper::elastic::ElasticServiceState {
            mode: ElasticServiceMode::Online,
            operation_id: resume_id.clone(),
            pending: false,
        });
        clean.state.union_readonly = Some(true);
        assert!(
            validate_mover_result(&spec, &operation_id, &clean).is_err(),
            "a read-only union is no release"
        );
        clean.state.union_readonly = Some(false);
        validate_mover_result(&spec, &operation_id, &clean).expect("released and serving");
    }

    fn disk(name: &str, size: u64) -> NasDisk {
        NasDisk {
            disk_id: format!("id-{name}"),
            name: name.to_string(),
            path: format!("/dev/{name}"),
            kind: "hdd".to_string(),
            size_bytes: size,
            role: "free".to_string(),
            health: "ok".to_string(),
            ..Default::default()
        }
    }

    const TB: u64 = 1_000_000_000_000;

    fn array() -> ElasticArrayRow {
        ElasticArrayRow {
            name: "media".to_string(),
            enabled: true,
            filesystem: "xfs".to_string(),
            create_policy: "mfs".to_string(),
            branches: vec![
                BranchRow {
                    disk_id: "id-sdg".to_string(),
                    name: "sdg".to_string(),
                    device: "/dev/sdg".to_string(),
                    role: "data".to_string(),
                },
                BranchRow {
                    disk_id: "id-sdh".to_string(),
                    name: "sdh".to_string(),
                    device: "/dev/sdh".to_string(),
                    role: "data".to_string(),
                },
                BranchRow {
                    disk_id: "id-nvme2n1".to_string(),
                    name: "nvme2n1".to_string(),
                    device: "/dev/nvme2n1".to_string(),
                    role: "cache".to_string(),
                },
            ],
            parity: vec![ParityRow {
                disk_id: "id-sdj".to_string(),
                name: "sdj".to_string(),
                device: "/dev/sdj".to_string(),
                index: 1,
            }],
            folders: vec![
                FolderRow {
                    name: "filmy".to_string(),
                    cache_policy: "yes".to_string(),
                    ..Default::default()
                },
                FolderRow {
                    name: "foto".to_string(),
                    cache_policy: "only".to_string(),
                    ..Default::default()
                },
                FolderRow {
                    name: "backup".to_string(),
                    cache_policy: "no".to_string(),
                    ..Default::default()
                },
            ],
            mover: MoverConfig::default(),
            snapraid: SnapraidConfig {
                scrub_percent: 8,
                scrub_older_than_days: 10,
                ..Default::default()
            },
            state: "active".to_string(),
            ..Default::default()
        }
    }

    /// Everything mounted, everything measured.
    fn all_mounted(array: &ElasticArrayRow, cache_used: u64) -> ArrayObservation {
        let mut probes = BTreeMap::new();
        for member in mountpoints_of(array, &ArrayObservation::default()) {
            probes.insert(
                member.mountpoint,
                BranchProbe {
                    mounted: Some(true),
                    device_present: Some(true),
                    size_bytes: Some(4 * TB),
                    used_bytes: Some(TB),
                    free_bytes: Some(3 * TB),
                },
            );
        }
        for branch in array.cache() {
            probes.insert(
                cache_branch_path(&array.name, &branch.name),
                BranchProbe {
                    mounted: Some(true),
                    device_present: Some(true),
                    size_bytes: Some(1_000_000_000_000),
                    used_bytes: Some(cache_used),
                    free_bytes: Some(1_000_000_000_000 - cache_used),
                },
            );
        }
        ArrayObservation {
            mount_table_known: true,
            probes,
            union_mounted: Some(true),
            last_sync_at: Some("2026-09-06T14:06:00Z".to_string()),
            parity_errors: Some(0),
            moved_unsynced_bytes: None,
            parity_stale: false,
            last_mover: None,
            cache_age: None,
            conflicts: Vec::new(),
            kernel_names: BTreeMap::new(),
        }
    }

    #[test]
    fn protection_requires_measured_data_and_healthy_parity_with_or_without_cache() {
        for with_cache in [false, true] {
            let mut array = array();
            if !with_cache {
                array.branches.retain(|branch| branch.role != "cache");
            }
            for (case, expected_status) in [
                ("verified", "protected"),
                ("moved", "window_open"),
                ("diff_unknown", "unknown"),
                ("no_sync", "window_open"),
                ("parity_errors", "unknown"),
                ("parity_errors_unknown", "unknown"),
                ("parity_missing", "unknown"),
                ("parity_unknown", "unknown"),
                ("mounts_unknown", "unknown"),
                ("no_parity", "unprotected"),
            ] {
                let mut row = array.clone();
                let mut observed = all_mounted(&row, 0);
                observed.moved_unsynced_bytes = Some(0);
                match case {
                    "moved" => observed.moved_unsynced_bytes = Some(1024),
                    "diff_unknown" => observed.moved_unsynced_bytes = None,
                    "no_sync" => observed.last_sync_at = None,
                    "parity_errors" => observed.parity_errors = Some(1),
                    "parity_errors_unknown" => observed.parity_errors = None,
                    "parity_missing" => {
                        observed
                            .probes
                            .insert(parity_mount_path(&row.name, 1), BranchProbe::device_gone());
                    }
                    "parity_unknown" => {
                        observed
                            .probes
                            .insert(parity_mount_path(&row.name, 1), BranchProbe::default());
                    }
                    "mounts_unknown" => observed.mount_table_known = false,
                    "no_parity" => row.parity.clear(),
                    _ => {}
                }

                let protection = protection(&row, &observed);
                let wire = to_protocol(
                    &row,
                    &BTreeMap::new(),
                    &observed,
                    true,
                    "14.7",
                    ("active", ""),
                );

                assert_eq!(
                    protection.status, expected_status,
                    "{case}, cache={with_cache}: {}",
                    protection.detail
                );
                assert_eq!(wire.protection, protection);
                assert_eq!(protection.cache_unprotected_bytes, Some(0));
                if case == "moved" {
                    assert_eq!(protection.fault_tolerance, Some(1));
                    assert_eq!(protection.moved_unsynced_bytes, Some(1024));
                    assert_eq!(
                        protection.protected_as_of.as_deref(),
                        Some("2026-09-06T14:06:00Z")
                    );
                    assert_eq!(protection.status, "window_open");
                }
                if expected_status == "unknown" {
                    assert_ne!(wire.health, "ok", "{case}: {}", wire.health_reason);
                }
                if matches!(
                    case,
                    "parity_errors"
                        | "parity_errors_unknown"
                        | "parity_unknown"
                        | "mounts_unknown"
                        | "no_sync"
                ) {
                    assert_eq!(protection.fault_tolerance, None, "{case}");
                }
            }
        }
    }

    /// A disk that already belongs to something else is refused, and the
    /// conflicting owner is NAMED.
    #[test]
    fn a_disk_owned_by_a_zfs_pool_or_a_spare_is_refused_with_its_owner() {
        let mut in_pool = disk("sda", 8 * TB);
        in_pool.role = "pool_member".to_string();
        in_pool.member_of = Some("tank".to_string());

        let mut spare = disk("sdb", 8 * TB);
        spare.role = "pool_member".to_string();
        spare.member_of = Some("tank".to_string());
        spare.vdev_role = "spare".to_string();

        let mut system = disk("sdc", 500_000_000_000);
        system.role = "system".to_string();

        let refusals = layout_refusals(
            "archiwum",
            &[in_pool, spare, system],
            &[],
            &[],
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        let by = |name: &str| {
            refusals
                .iter()
                .find(|r| r.disk_name == name)
                .unwrap_or_else(|| panic!("{name} was not refused: {refusals:?}"))
        };
        assert_eq!(by("sda").code, "disk_in_use");
        assert!(
            by("sda").detail.contains("ZFS pool tank"),
            "{}",
            by("sda").detail
        );
        // The spare is reported AS a spare, not as an ordinary pool member:
        // an admin told "member of tank" would go looking in the data vdevs.
        assert!(
            by("sdb").detail.contains("hot spare"),
            "{}",
            by("sdb").detail
        );
        assert!(
            by("sdc").detail.contains("running system"),
            "{}",
            by("sdc").detail
        );

        // An array already holding the disk refuses it too, with its own code
        // path - the inventory cannot know about other arrays.
        let free = disk("sdd", 8 * TB);
        let taken: BTreeSet<String> = ["id-sdd".to_string()].into_iter().collect();
        let refusals = layout_refusals(
            "archiwum",
            &[free.clone()],
            &[],
            &[],
            &taken,
            &BTreeSet::new(),
        );
        assert!(refusals
            .iter()
            .any(|r| r.detail.contains("another Elastic Array")));
        // …and with nothing taken, the same disk passes.
        assert!(layout_refusals(
            "archiwum",
            &[free],
            &[],
            &[],
            &BTreeSet::new(),
            &BTreeSet::new()
        )
        .is_empty());
    }

    #[test]
    fn layout_plan_refuses_physical_disk_aliases_in_every_pair_of_roles() {
        for (first_role, second_role) in [(0, 0), (0, 1), (0, 2), (1, 1), (1, 2), (2, 2)] {
            for identity in ["wwn", "serial", "path"] {
                let mut first = disk("sdy", 8 * TB);
                let mut second = disk("sdz", 8 * TB);
                match identity {
                    "wwn" => {
                        first.wwn = Some("0x5000c500a1b2c3d4".to_string());
                        second.wwn = first.wwn.clone();
                    }
                    "serial" => {
                        first.serial = "ZR18AB3F".to_string();
                        second.serial = first.serial.clone();
                    }
                    _ => second.path = first.path.clone(),
                }
                let mut roles: [Vec<NasDisk>; 3] = Default::default();
                roles[first_role].push(first);
                roles[second_role].push(second.clone());
                if roles[0].is_empty() {
                    roles[0].push(disk("sdx", 8 * TB));
                }

                let plan = plan_layout(
                    "media",
                    "xfs",
                    &roles[0],
                    &roles[1],
                    &roles[2],
                    &BTreeSet::new(),
                    &BTreeSet::new(),
                    &[],
                    &Tools::for_preview(),
                );

                if first_role == 2 && second_role == 2 {
                    assert!(
                        plan.refusals
                            .iter()
                            .any(|refusal| refusal.code == "too_many_cache_disks"),
                        "{:?}",
                        plan.refusals
                    );
                } else {
                    assert_eq!(
                        plan.refusals.len(),
                        1,
                        "{first_role}/{second_role}/{identity}: {:?}",
                        plan.refusals
                    );
                }
                let refusal = plan
                    .refusals
                    .iter()
                    .find(|refusal| {
                        refusal.code
                            == if first_role == 0 && second_role == 0 {
                                "data_disks_same_device"
                            } else {
                                "disk_repeated"
                            }
                    })
                    .unwrap();
                assert_eq!(
                    refusal.code,
                    if first_role == 0 && second_role == 0 {
                        "data_disks_same_device"
                    } else {
                        "disk_repeated"
                    }
                );
                assert_eq!(refusal.disk_id, second.disk_id);
                assert_eq!(refusal.disk_name, second.name);
                for role in [first_role, second_role] {
                    assert!(
                        refusal.detail.contains(["data", "parity", "cache"][role]),
                        "{}",
                        refusal.detail
                    );
                }
                assert!(
                    refusal.detail.contains("sdy") && refusal.detail.contains("sdz"),
                    "{}",
                    refusal.detail
                );
                assert!(plan.steps_preview.is_empty(), "{}", plan.steps_preview);
                assert!(plan.wiped_devices.is_empty(), "{:?}", plan.wiped_devices);
            }
        }
    }

    /// The names a folder may have are the helper's, not this file's: a name
    /// stored here becomes a mover rule the helper validates.
    #[test]
    fn a_folder_name_is_one_segment_under_the_union() {
        for good in ["foto", "Moje Filmy", ".ukryty", "a-b_c.d"] {
            assert!(folder_name_valid(good), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "/foto",
            "foto\n",
            "foto\0",
            &"x".repeat(256),
        ] {
            assert!(!folder_name_valid(bad), "{bad:?}");
        }
    }

    // ----- import: adopting an array this node holds but has no record of ---

    /// The journal of a two-data + parity array, owned by the identity the
    /// addon had BEFORE it was re-provisioned.
    fn lost_journal(name: &str) -> ElasticJournalEntry {
        let mut spec = create_spec(name);
        spec.data.push(ElasticDiskSpec {
            disk_id: format!("{name}-data2"),
            wwn: Some(format!("wwn-{name}-data2")),
            serial: Some(format!("serial-{name}-data2")),
            bytes: 32 * 1024 * 1024 * 1024,
            expected_uuid: uuid::Uuid::new_v4().to_string(),
        });
        spec.owner = ElasticOwner {
            org_id: "orgtentanas-rig11".into(),
            addon_id: "addontentanas".into(),
        };
        ElasticJournalEntry {
            spec,
            union_mounted: Some(true),
        }
    }

    /// The live inventory a member of `entry` would produce: same hardware
    /// identities, and the filesystem UUID the journal recorded.
    fn member_disks(entry: &ElasticJournalEntry) -> Vec<NasDisk> {
        member_names(&entry.spec)
            .into_iter()
            .enumerate()
            .map(|(i, (_, member))| {
                let mut live = disk(&format!("sd{}", (b'a' + i as u8) as char), member.bytes);
                live.disk_id = member.disk_id.clone();
                live.wwn = member.wwn.clone();
                live.serial = member.serial.clone().unwrap_or_default();
                live.role = "used".to_string();
                live.fs_type = Some("xfs".to_string());
                live.fs_uuid = Some(member.expected_uuid.clone());
                live
            })
            .collect()
    }

    fn this_addon() -> ElasticOwner {
        ElasticOwner {
            org_id: "org-default".into(),
            addon_id: "tentanas-8dd19dc4".into(),
        }
    }

    /// Another organisation of this node: its journal is not a candidate at
    /// all - no row, so no name, no members, no status - and an adoption that
    /// names its array id anyway (a guessed or remembered id) is refused with
    /// the same sentence as a journal that does not exist.
    #[test]
    fn a_journal_of_another_org_on_this_node_is_not_listed_and_its_adoption_is_refused() {
        let entry = lost_journal("media");
        let mine = {
            let mut own = lost_journal("archiwum");
            own.spec.owner = this_addon();
            own
        };
        let disks: Vec<NasDisk> = member_disks(&entry)
            .into_iter()
            .chain(member_disks(&mine))
            .collect();
        let orgs: BTreeSet<String> = [this_addon().org_id, entry.spec.owner.org_id.clone()].into();

        let candidates = import_candidates(
            &[entry.clone(), mine.clone()],
            &[],
            &disks,
            &[],
            &this_addon(),
            &orgs,
        );
        assert_eq!(
            candidates.len(),
            1,
            "only this org's own journal: {candidates:?}"
        );
        assert_eq!(candidates[0].array_id, mine.spec.array_id);
        let wire = serde_json::to_string(&candidates).unwrap();
        assert!(
            !wire.contains("\"media\"") && !wire.contains(&entry.spec.array_id),
            "the name is never sent: {wire}"
        );

        let refusal = import_selection(&candidates, &entry.spec.array_id, "media")
            .unwrap_err()
            .to_string();
        assert!(
            refusal.starts_with("refusal:elastic_journal_gone "),
            "refused like a journal that is not there: {refusal}"
        );
        assert!(!refusal.contains("media"), "{refusal}");
    }

    // ----- recovery out of needs_attention (helper 0.14.0) --------------------
}
