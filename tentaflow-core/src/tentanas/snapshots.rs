// =============================================================================
// File: tentanas/snapshots.rs - snapshots and their GFS retention (plan-02
//       §5.2, tab "Snapshoty"). `zfs list -t snapshot -Hp` is the whole read
//       side; the interesting logic is what the scheduler is allowed to
//       DELETE, which lives here as a pure function over a snapshot list so a
//       fixed clock can test it.
//
//       Naming is the contract between the scheduler and the UI: an automatic
//       snapshot is `auto-<YYYYMMDD>-<HHMM>-<tier>`. Anything else is manual
//       and pruning never touches it - neither does it touch a snapshot that
//       is held or that a clone still depends on.
//
//       Protection (plan-02 §5.10) is that hold: `zfs hold tentanas:protected`.
//       The matching release lives here too, but only the four-eyes executor
//       may reach it - so the two rules that follow hold for everything else:
//       a protected snapshot is only ever destroyed DEFERRED, and a schedule
//       may not keep less history in a COARSE tier than the protection it
//       hands out.
// =============================================================================

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use tentaflow_protocol::tentanas::{NasDirEntry, NasSnapshot, NasSnapshotSchedule};

use super::broker::BrokerError;
use super::zfs;

/// `zfs list -t snapshot` columns, in parser order.
pub const LIST_COLUMNS: &str = "name,used,refer,creation,userrefs,clones,defer_destroy";

/// Retention buckets, coarsest last - the order pruning reports them in.
pub const TIERS: &[&str] = &["frequent", "hourly", "daily", "weekly", "monthly"];

/// The tiers a schedule's protection covers (owner decision 2026-09-03,
/// plan-02 §5.10). A `zfs hold` never expires, so protecting a 15-minute tier
/// for 30 days would pin 2880 snapshots that only an approved release could
/// ever free: the app protects recovery points, not every tick. A MANUAL
/// snapshot is unaffected - it is protected whenever the admin asks.
pub const PROTECTED_TIERS: &[&str] = &["daily", "weekly", "monthly"];

/// Whether a schedule holds the snapshots it takes for `tier`.
pub fn tier_holds_protection(tier: &str) -> bool {
    PROTECTED_TIERS.contains(&tier)
}

/// The name an automatic snapshot of `tier` taken at `at` (node local time)
/// gets. The timestamp is local because the retention the admin configured is
/// local: an "hourly at :05" snapshot must read as 05 past the hour on the
/// node, whatever UTC says.
pub fn auto_name(at: chrono::DateTime<chrono::Local>, tier: &str) -> String {
    format!("auto-{}-{tier}", at.format("%Y%m%d-%H%M"))
}

/// Splits an automatic snapshot's short name into its tier, or None when the
/// snapshot was not made by a schedule.
pub fn tier_of(short_name: &str) -> Option<&'static str> {
    let rest = short_name.strip_prefix("auto-")?;
    let mut parts = rest.split('-');
    let date = parts.next()?;
    let time = parts.next()?;
    let tier = parts.next()?;
    if parts.next().is_some()
        || date.len() != 8
        || !date.bytes().all(|b| b.is_ascii_digit())
        || time.len() != 4
        || !time.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    TIERS.iter().copied().find(|t| *t == tier)
}

pub fn parse_list(text: &str) -> Vec<NasSnapshot> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 6 {
                return None;
            }
            let name = f[0].trim().to_string();
            let (dataset, short_name) = name.split_once('@')?;
            let tier = tier_of(short_name);
            Some(NasSnapshot {
                dataset: dataset.to_string(),
                short_name: short_name.to_string(),
                used_bytes: zfs::u64_field(f[1]),
                referenced_bytes: zfs::u64_field(f[2]),
                created_at: zfs::field(f[3])
                    .and_then(|v| v.parse::<i64>().ok())
                    .map(zfs::epoch_to_rfc3339)
                    .unwrap_or_default(),
                holds: zfs::u64_field(f[4]) as u32,
                clones: zfs::field(f[5])
                    .map(|c| c.split(',').map(str::to_string).collect())
                    .unwrap_or_default(),
                origin: if tier.is_some() { "auto" } else { "manual" }.to_string(),
                tier: tier.unwrap_or_default().to_string(),
                // The app's own record of the protection period is joined in
                // by the caller that holds the database; ZFS knows only that
                // there is a hold.
                protected_until: None,
                destroy_pending: f.get(6).is_some_and(|v| v.trim() == "on"),
                name,
            })
        })
        .collect()
}

// ----- GFS retention ----------------------------------------------------------------

/// How many snapshots of each tier survive a pruning pass. A count of 0 is
/// what the protocol calls a disabled tier: nothing new is taken and nothing
/// old is kept, so turning a tier off actually frees its space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Keep {
    pub frequent: u32,
    pub hourly: u32,
    pub daily: u32,
    pub weekly: u32,
    pub monthly: u32,
}

impl Keep {
    pub fn of(&self, tier: &str) -> u32 {
        match tier {
            "frequent" => self.frequent,
            "hourly" => self.hourly,
            "daily" => self.daily,
            "weekly" => self.weekly,
            "monthly" => self.monthly,
            _ => 0,
        }
    }

    pub fn from_schedule(schedule: &NasSnapshotSchedule) -> Self {
        Self {
            frequent: schedule.keep_frequent,
            hourly: schedule.keep_hourly,
            daily: schedule.keep_daily,
            weekly: schedule.keep_weekly,
            monthly: schedule.keep_monthly,
        }
    }
}

/// Whether a snapshot may be destroyed by a schedule at all. A hold is an
/// explicit "do not delete" and a clone makes the snapshot the origin of a
/// live dataset - destroying either is data loss the schedule never intends.
pub fn is_prunable(snapshot: &NasSnapshot) -> bool {
    snapshot.origin == "auto" && snapshot.holds == 0 && snapshot.clones.is_empty()
}

/// A snapshot ZFS refuses to destroy: the hold is the protection, whoever put
/// it there. §5.10 gives the app exactly one way to create one and exactly one
/// to remove one - an approved four-eyes request.
pub fn is_protected(snapshot: &NasSnapshot) -> bool {
    snapshot.holds > 0
}

// ----- protection (§5.10) -------------------------------------------------------------

/// Taking one snapshot, and holding it when it is protected. One function so
/// the manual path and the scheduler place the hold identically - and so the
/// hold is provably part of taking a protected snapshot, not an extra step a
/// caller may forget.
pub fn create_commands(
    snapshot: &str,
    recursive: bool,
    protect: bool,
) -> Vec<tentanas_helper::HelperCommand> {
    let mut commands = vec![tentanas_helper::HelperCommand::ZfsSnapshot {
        snapshot: snapshot.to_string(),
        recursive,
    }];
    if protect {
        commands.push(tentanas_helper::HelperCommand::ZfsHold {
            snapshot: snapshot.to_string(),
            recursive,
        });
    }
    commands
}

/// Taking the protection off one snapshot. The ONLY caller allowed to build
/// this is the four-eyes executor (`approvals`): a release the dashboard can
/// reach directly would make protection a single admin's decision, which is
/// exactly what §5.10 forbids. `recursive` mirrors how the hold was placed -
/// a hold taken with `-r` needs a release with `-r` to come off the children.
pub fn release_command(snapshot: &str, recursive: bool) -> tentanas_helper::HelperCommand {
    tentanas_helper::HelperCommand::ZfsRelease {
        snapshot: snapshot.to_string(),
        recursive,
    }
}

/// How a snapshot is destroyed. A protected one goes through the DEFERRED
/// destroy: `zfs destroy` would fail on the hold, and destroying it now is
/// exactly what the protection forbids - so the destruction is recorded in
/// the pool and happens the moment the hold goes away. Everything else is a
/// plain destroy, which still fails loudly on a dependent clone instead of
/// silently turning into a pending one.
pub fn destroy_command(name: &str, protected: bool) -> tentanas_helper::HelperCommand {
    tentanas_helper::HelperCommand::ZfsDestroy {
        name: name.to_string(),
        recursive: false,
        deferred: protected,
    }
}

/// The moment a protection placed at `at` was asked to last until, as the
/// RFC 3339 UTC string the protocol and the database carry.
pub fn protected_until(at: chrono::DateTime<chrono::Local>, protect_days: u32) -> String {
    (at + chrono::Duration::days(i64::from(protect_days)))
        .with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// How many days of history one enabled tier of `schedule` keeps. `None` for
/// a disabled tier (it takes nothing, so it prunes nothing) or a cadence the
/// node does not know.
pub fn tier_window_days(schedule: &NasSnapshotSchedule, tier: &str) -> Option<f64> {
    let keep = f64::from(Keep::from_schedule(schedule).of(tier));
    if keep == 0.0 {
        return None;
    }
    let per_day = match tier {
        "frequent" => {
            let minutes = super::scheduler::cadence_minutes(&schedule.schedule)? as f64;
            minutes / (24.0 * 60.0)
        }
        "hourly" => 1.0 / 24.0,
        "daily" => 1.0,
        "weekly" => 7.0,
        // A calendar month has no fixed length; 30 days is the same nominal
        // month the cadence uses, so both sides of this comparison agree.
        "monthly" => 30.0,
        _ => return None,
    };
    Some(keep * per_day)
}

/// The first enabled PROTECTED tier that keeps less history than the
/// schedule's own protection period, with the days it keeps. Such a tier
/// would take protected snapshots and then find them past retention while
/// they are still held - retention could never catch up, and only an approved
/// release could free them. Refusing the schedule is the honest answer.
///
/// The fine tiers are never consulted: they hold nothing, so their retention
/// prunes freely however short it is.
pub fn protection_shortfall(schedule: &NasSnapshotSchedule) -> Option<(&'static str, u32)> {
    if schedule.protect_days == 0 {
        return None;
    }
    let wanted = f64::from(schedule.protect_days);
    PROTECTED_TIERS.iter().copied().find_map(|tier| {
        let window = tier_window_days(schedule, tier)?;
        (window < wanted).then(|| (tier, window.floor() as u32))
    })
}

/// The snapshots a pruning pass would destroy: per tier, everything past the
/// newest `keep` of that tier. Protected snapshots still occupy a retention
/// slot - they exist and the admin can see them - they are simply never
/// selected for destruction.
pub fn prune_selection(snapshots: &[NasSnapshot], keep: &Keep) -> Vec<String> {
    let mut doomed = Vec::new();
    for tier in TIERS {
        let mut of_tier: Vec<&NasSnapshot> = snapshots
            .iter()
            .filter(|s| s.origin == "auto" && s.tier == *tier)
            .collect();
        // Newest first: `created_at` is RFC 3339 UTC, so string order is time
        // order, and the full name breaks ties deterministically.
        of_tier.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.name.cmp(&a.name))
        });
        for snapshot in of_tier.into_iter().skip(keep.of(tier) as usize) {
            if is_prunable(snapshot) {
                doomed.push(snapshot.name.clone());
            }
        }
    }
    doomed
}

// ----- live reads ---------------------------------------------------------------------

/// Snapshots of one dataset (with `recursive`, of its children too), of one
/// pool, or of the whole node. Newest first.
pub async fn list(pool: &str, dataset: &str, recursive: bool) -> Result<Vec<NasSnapshot>, BrokerError> {
    let mut args: Vec<&str> = vec!["list", "-Hp", "-t", "snapshot", "-o", LIST_COLUMNS];
    if !dataset.is_empty() {
        tentanas_helper::validate_dataset_name(dataset)
            .map_err(|e| BrokerError::InvalidArgument(e.to_string()))?;
        // Depth 1 of a dataset is exactly its own snapshots; `-r` walks the
        // children too.
        if recursive {
            args.push("-r");
        } else {
            args.extend(["-d", "1"]);
        }
        args.push(dataset);
    } else if !pool.is_empty() {
        tentanas_helper::validate_pool_name(pool)
            .map_err(|e| BrokerError::InvalidArgument(e.to_string()))?;
        args.extend(["-r", pool]);
    }
    let text = zfs::zfs(&args).await?;
    let mut rows = parse_list(&text);
    rows.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(rows)
}

// ----- browsing a snapshot -------------------------------------------------------------

/// Where ZFS exposes a dataset's snapshots read-only, below its mountpoint.
const SNAPSHOT_DIR: &str = ".zfs/snapshot";

/// Joins `relative` under `root` and refuses anything that leaves it. Pure so
/// the escape rules are tested without a pool: the check is on the RESOLVED
/// paths, because a symlink inside a snapshot points wherever it pointed when
/// the snapshot was taken - including out of the pool.
fn resolve_within(root: &Path, relative: &str) -> Result<PathBuf> {
    if relative.starts_with('/') {
        return Err(anyhow!("'{relative}' must be relative to the snapshot root"));
    }
    for part in relative.split('/') {
        if part == ".." {
            return Err(anyhow!("'{relative}' leaves the snapshot"));
        }
    }
    let target = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    };
    // `.zfs/snapshot/<name>` is itself a mountpoint ZFS materializes on
    // access, so both sides are canonicalized: comparing a lexical join
    // against a resolved path would reject every valid request.
    let canonical_root = std::fs::canonicalize(root)
        .map_err(|e| anyhow!("the snapshot cannot be opened: {e}"))?;
    let canonical = std::fs::canonicalize(&target)
        .map_err(|e| anyhow!("'{relative}' cannot be opened in this snapshot: {e}"))?;
    if !canonical.starts_with(&canonical_root) {
        return Err(anyhow!("'{relative}' leaves the snapshot"));
    }
    Ok(canonical)
}

/// Lists one directory inside `dataset@name`, as
/// `<dataset mountpoint>/.zfs/snapshot/<name>/<path>`. Entirely unprivileged:
/// the snapshot directory is readable by whoever can read the dataset, so
/// nothing here needs the channel. Directories only, like the share browser -
/// the two are the same picker and a returned entry must be somewhere the
/// caller can descend into.
pub async fn browse(snapshot: &str, path: &str) -> Result<(String, Vec<NasDirEntry>)> {
    tentanas_helper::validate_snapshot_name(snapshot).map_err(|e| anyhow!(e.to_string()))?;
    let (dataset, short_name) = snapshot
        .split_once('@')
        .ok_or_else(|| anyhow!("'{snapshot}' is not a snapshot name"))?;
    let row = super::datasets::get(dataset)
        .await
        .map_err(|e| anyhow!("{e}"))?
        .ok_or_else(|| anyhow!("dataset '{dataset}' is not on this node"))?;
    let mountpoint = row
        .mountpoint
        .filter(|m| m.starts_with('/'))
        .ok_or_else(|| anyhow!("dataset '{dataset}' has no mountpoint to browse"))?;
    let root = Path::new(&mountpoint).join(SNAPSHOT_DIR).join(short_name);
    let dir = resolve_within(&root, path)?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&dir)
        .map_err(|e| anyhow!("'{}' cannot be listed: {e}", dir.display()))?
        .flatten()
    {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if path.is_empty() {
            name.clone()
        } else {
            format!("{}/{name}", path.trim_end_matches('/'))
        };
        entries.push(NasDirEntry {
            name,
            // Paths stay RELATIVE to the snapshot root: the absolute one leaks
            // the `.zfs` plumbing and is not what the next request wants.
            path: child,
            dataset: None,
            shared_as: Vec::new(),
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((path.to_string(), entries))
}

// ----- jobs ------------------------------------------------------------------------

const SNAPSHOT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// The scheduler's snapshot run: one snapshot per crossed tier. Retention is
/// a second job the run chains after itself, so the Tasks tab shows what was
/// taken and what was removed as two lines with their own logs - a failed
/// prune never looks like a failed snapshot.
pub fn spawn_auto(
    db: &crate::db::DbPool,
    schedule: &NasSnapshotSchedule,
    tiers: Vec<String>,
    now: chrono::DateTime<chrono::Local>,
) -> anyhow::Result<tentaflow_protocol::tentanas::NasJob> {
    let dataset = schedule.dataset.clone();
    let recursive = schedule.recursive;
    let keep = Keep::from_schedule(schedule);
    let protect_days = schedule.protect_days;
    super::jobs::spawn(
        db,
        "snapshot_auto",
        &schedule.dataset,
        super::scheduler::STARTED_BY,
        None,
        None,
        move |h| auto_job(h, dataset, recursive, tiers, keep, protect_days, now),
    )
}

/// Retention on its own: what the scheduler chains after a snapshot run, and
/// what re-running the retention of a dataset would use.
pub fn spawn_prune(
    db: &crate::db::DbPool,
    dataset: &str,
    recursive: bool,
    keep: Keep,
    started_by: &str,
) -> anyhow::Result<tentaflow_protocol::tentanas::NasJob> {
    let subject = dataset.to_string();
    super::jobs::spawn(db, "snapshot_prune", dataset, started_by, None, None, move |h| {
        prune_job(h, subject, recursive, keep)
    })
}

/// The approved release of one snapshot's protection (§5.10). Spawned by the
/// four-eyes executor and by nothing else: this is the only code path in the
/// app that builds `release_command`.
pub fn spawn_release(
    db: &crate::db::DbPool,
    snapshot: &str,
    started_by: &str,
    explicit: Option<std::sync::Arc<crate::profiling::collectors::elevation::ElevationToken>>,
) -> anyhow::Result<tentaflow_protocol::tentanas::NasJob> {
    let recursive = super::db::snapshot_protection_recursive(db, snapshot)?;
    let name = snapshot.to_string();
    super::jobs::spawn(db, "snapshot_release", snapshot, started_by, None, None, move |h| {
        release_job(h, name, recursive, explicit)
    })
}

async fn release_job(
    h: super::jobs::JobHandle,
    snapshot: String,
    recursive: bool,
    explicit: Option<std::sync::Arc<crate::profiling::collectors::elevation::ElevationToken>>,
) -> anyhow::Result<()> {
    super::jobs::run_step(
        &h,
        &release_command(&snapshot, recursive),
        explicit.as_deref(),
        SNAPSHOT_TIMEOUT,
    )
    .await?;
    drop(explicit);
    // A hold this app never placed (or placed differently) can survive the
    // release, and then the snapshot is still protected while the record says
    // otherwise. Read ZFS back rather than believing the exit code.
    let (dataset, _) = snapshot
        .split_once('@')
        .ok_or_else(|| anyhow!("'{snapshot}' is not a snapshot name"))?;
    let still_held = list("", dataset, recursive)
        .await?
        .into_iter()
        .filter(|s| s.name == snapshot || (recursive && s.short_name == snapshot_short(&snapshot)))
        .any(|s| is_protected(&s));
    if still_held {
        return Err(anyhow!(
            "{snapshot} still carries a hold - the protection was not lifted"
        ));
    }
    super::db::forget_snapshot_protection(h.db(), &snapshot)?;
    h.log(format!("{snapshot} is no longer protected"));
    h.progress(100);
    Ok(())
}

fn snapshot_short(snapshot: &str) -> &str {
    snapshot.split_once('@').map(|(_, s)| s).unwrap_or(snapshot)
}

async fn auto_job(
    h: super::jobs::JobHandle,
    dataset: String,
    recursive: bool,
    tiers: Vec<String>,
    keep: Keep,
    protect_days: u32,
    now: chrono::DateTime<chrono::Local>,
) -> anyhow::Result<()> {
    if tiers.is_empty() {
        h.log("every retention tier is disabled - nothing to take");
        return Ok(());
    }
    let until = protected_until(now, protect_days);
    for tier in &tiers {
        // Only the coarse tiers are held: a hold has no expiry, so pinning a
        // 15-minute tier would trade the whole point of that tier for storage
        // nobody can free without a second admin.
        let protect = protect_days > 0 && tier_holds_protection(tier);
        let snapshot = format!("{dataset}@{}", auto_name(now, tier));
        for command in create_commands(&snapshot, recursive, protect) {
            super::jobs::run_step(&h, &command, None, SNAPSHOT_TIMEOUT).await?;
        }
        if protect {
            super::db::record_snapshot_protection(
                h.db(),
                &snapshot,
                protect_days,
                &until,
                super::scheduler::STARTED_BY,
                recursive,
            )?;
            h.log(format!("{snapshot} is protected until {until}"));
        } else if protect_days > 0 {
            h.log(format!(
                "{snapshot} is not held - the '{tier}' tier is finer than daily"
            ));
        }
    }
    h.progress(100);
    // The pruning job is on the job list under its own kind; its id is not
    // a word for the log (owner decision 2026-09-26).
    spawn_prune(h.db(), &dataset, recursive, keep, super::scheduler::STARTED_BY)?;
    h.log(format!("retention of {dataset} runs as a separate job"));
    Ok(())
}

/// Destroys what GFS retention no longer keeps. Protected snapshots are not
/// in the selection at all (`is_prunable`), so retention passes over them and
/// reports how many it left rather than failing on the first hold.
async fn prune_job(
    h: super::jobs::JobHandle,
    dataset: String,
    recursive: bool,
    keep: Keep,
) -> anyhow::Result<()> {
    let existing = list("", &dataset, recursive).await?;
    let doomed = prune_selection(&existing, &keep);
    let protected = existing.iter().filter(|s| is_protected(s)).count();
    if protected > 0 {
        h.log(format!("{protected} protected snapshots are kept regardless of retention"));
    }
    if doomed.is_empty() {
        h.log("retention satisfied - nothing to prune");
        h.progress(100);
        return Ok(());
    }
    h.log(format!("pruning {} snapshots past retention", doomed.len()));
    for name in doomed {
        super::jobs::run_step(&h, &destroy_command(&name, false), None, SNAPSHOT_TIMEOUT).await?;
    }
    h.progress(100);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(name: &str, created_at: &str) -> NasSnapshot {
        let (dataset, short_name) = name.split_once('@').expect("snapshot name");
        let tier = tier_of(short_name);
        NasSnapshot {
            name: name.to_string(),
            dataset: dataset.to_string(),
            short_name: short_name.to_string(),
            created_at: created_at.to_string(),
            origin: if tier.is_some() { "auto" } else { "manual" }.to_string(),
            tier: tier.unwrap_or_default().to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn retention_walks_past_protected_snapshots_instead_of_stopping_at_them() {
        let keep = Keep {
            daily: 2,
            ..Default::default()
        };
        let mut snapshots = vec![
            snap("t/p@auto-20260901-0000-daily", "2026-09-01T00:00:00Z"),
            snap("t/p@auto-20260831-0000-daily", "2026-08-31T00:00:00Z"),
            snap("t/p@auto-20260830-0000-daily", "2026-08-30T00:00:00Z"),
            snap("t/p@auto-20260829-0000-daily", "2026-08-29T00:00:00Z"),
            snap("t/p@auto-20260828-0000-daily", "2026-08-28T00:00:00Z"),
        ];
        // Three are past retention; the middle of those three is protected.
        snapshots[3].holds = 1;
        let doomed = prune_selection(&snapshots, &keep);
        assert_eq!(
            doomed,
            vec!["t/p@auto-20260830-0000-daily", "t/p@auto-20260828-0000-daily"],
            "the protected snapshot is skipped and pruning continues past it"
        );
        assert!(is_protected(&snapshots[3]));
    }

    #[test]
    fn the_snapshot_browser_refuses_to_leave_the_snapshot() {
        let root = std::env::temp_dir().join("tentanas-browse-test/root");
        let outside = std::env::temp_dir().join("tentanas-browse-test/outside");
        std::fs::create_dir_all(root.join("projekty")).expect("fixture");
        std::fs::create_dir_all(&outside).expect("fixture");

        assert_eq!(resolve_within(&root, "").expect("root"), std::fs::canonicalize(&root).unwrap());
        assert!(resolve_within(&root, "projekty").is_ok());
        // A `..` component is refused before the filesystem is touched…
        assert!(resolve_within(&root, "../outside").is_err());
        assert!(resolve_within(&root, "projekty/../../outside").is_err());
        // …an absolute path never means "inside the snapshot"…
        assert!(resolve_within(&root, "/etc").is_err());
        // …and a symlink that resolves out of the snapshot is caught after it.
        #[cfg(unix)]
        {
            let link = root.join("escape");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&outside, &link).expect("symlink");
            assert!(resolve_within(&root, "escape").is_err());
        }
        // A path that does not exist is an error, not a silently empty listing.
        assert!(resolve_within(&root, "nie-ma").is_err());
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("tentanas-browse-test"));
    }
}
