// =============================================================================
// File: upgrade/journal.rs - how far an update got, kept on disk
// =============================================================================
//
// The updater writes the phase it enters before doing the work of that phase,
// and holds a lock on `<home>/update/lock` for as long as it runs. When the
// service starts and finds a journal that did not reach an end while nobody
// holds the lock, the updater was cut off (a power cut, a killed process), and
// `recover_at_boot` finishes the job before the databases are opened:
//
// - cut off before the copy was complete: nothing had changed yet; the partial
//   copy is removed and the old version goes on;
// - cut off after the copy and before the new version passed its check: the
//   copy is put back and the old version runs - by `exec` when the service
//   started the new one, because the service may not write the install prefix
//   to point `current` back (the systemd unit allows only the home);
// - cut off after the check: the update is done.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::backup::{self, Manifest};
use super::{give_to, owner_of, update_dir, write_durably};

const JOURNAL: &str = "journal.json";
const LOCK: &str = "lock";
const BACKUP: &str = "backup";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// The new version is unpacked; nothing on the node changed yet.
    Preparing,
    /// The service is being stopped.
    Stopping,
    /// The databases are being copied.
    BackingUp,
    /// The copy is complete.
    BackedUp,
    /// `current` points at the new version.
    Swapped,
    /// The new version runs and is being checked.
    Verifying,
    /// The new version passed the check.
    Verified,
    Done,
    /// Going back to the old version and the copied databases.
    RollingBack,
    RolledBack,
    /// Stopped before anything changed.
    Aborted,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Preparing => "preparing",
            Phase::Stopping => "stopping",
            Phase::BackingUp => "backing_up",
            Phase::BackedUp => "backed_up",
            Phase::Swapped => "swapped",
            Phase::Verifying => "verifying",
            Phase::Verified => "verified",
            Phase::Done => "done",
            Phase::RollingBack => "rolling_back",
            Phase::RolledBack => "rolled_back",
            Phase::Aborted => "aborted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    /// Names this update's inventories, so a stale file is never taken for one.
    pub nonce: String,
    pub from_version: String,
    pub from_dir: PathBuf,
    pub to_version: String,
    pub to_dir: PathBuf,
    pub prefix: PathBuf,
    pub phase: Phase,
    pub was_running: bool,
    pub started_at: String,
    pub updated_at: String,
    /// Why the update went back or stopped.
    #[serde(default)]
    pub reason: Option<String>,
    /// What the check after the start found missing or changed.
    #[serde(default)]
    pub differences: Vec<String>,
    /// While going back: the databases are the ones from before the update. The
    /// old version may have written to them since, so they are not replaced twice.
    #[serde(default)]
    pub databases_restored: bool,
    /// After going back: whether `current` points at the old version again.
    #[serde(default)]
    pub current_restored: bool,
}

impl Journal {
    pub fn new(
        from_version: &str,
        from_dir: &Path,
        to_version: &str,
        to_dir: &Path,
        prefix: &Path,
    ) -> Journal {
        let now = chrono::Utc::now().to_rfc3339();
        Journal {
            nonce: uuid::Uuid::new_v4().to_string(),
            from_version: from_version.to_string(),
            from_dir: from_dir.to_path_buf(),
            to_version: to_version.to_string(),
            to_dir: to_dir.to_path_buf(),
            prefix: prefix.to_path_buf(),
            phase: Phase::Preparing,
            was_running: false,
            started_at: now.clone(),
            updated_at: now,
            reason: None,
            differences: Vec::new(),
            databases_restored: false,
            current_restored: false,
        }
    }

    /// The journal of the last update, `None` when there was none.
    pub fn load(home: &Path) -> Result<Option<Journal>> {
        let path = journal_path(home);
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(
            serde_json::from_slice(&raw).with_context(|| format!("parsing {}", path.display()))?,
        ))
    }

    /// Writes the journal so that it survives a power cut once this returns.
    pub fn save(&mut self, home: &Path) -> Result<()> {
        self.updated_at = chrono::Utc::now().to_rfc3339();
        let dir = update_dir(home);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        give_to(&dir, owner_of(home))?;
        let path = journal_path(home);
        write_durably(&path, &serde_json::to_vec_pretty(self)?)
            .with_context(|| format!("writing {}", path.display()))?;
        give_to(&path, owner_of(home))?;
        Ok(())
    }

    /// Enters `phase` on disk.
    pub fn enter(&mut self, home: &Path, phase: Phase) -> Result<()> {
        self.phase = phase;
        self.save(home)
    }

    /// Whether the update reached an end, good or bad.
    pub fn finished(&self) -> bool {
        matches!(self.phase, Phase::Done | Phase::RolledBack | Phase::Aborted)
    }

    /// Whether an update cut off here left the databases as they were, on a node
    /// that runs from `own_dir`. `current` is swapped only after the copy is
    /// complete, and with `current` still at the old version the new one never
    /// opened them. An old version that knows no journal may have run since, so
    /// the copy must not be put back over what it wrote.
    pub fn changed_nothing(&self, own_dir: &Path) -> bool {
        match self.phase {
            Phase::Preparing | Phase::Stopping | Phase::BackingUp => true,
            Phase::BackedUp => {
                same_dir(own_dir, &self.from_dir) && !same_dir(&self.from_dir, &self.to_dir)
            }
            _ => false,
        }
    }

    /// Whether the node runs the old version from the old databases while
    /// `current` still points at the new one.
    pub fn needs_current_back(&self) -> bool {
        self.phase == Phase::RolledBack && !self.current_restored && self.from_dir != self.to_dir
    }
}

pub fn journal_path(home: &Path) -> PathBuf {
    update_dir(home).join(JOURNAL)
}

pub fn backup_dir(home: &Path) -> PathBuf {
    update_dir(home).join(BACKUP)
}

/// Held by the updater for as long as it runs; released by the system when the
/// process ends in any way, a power cut included.
pub struct UpdateLock {
    _file: std::fs::File,
}

impl UpdateLock {
    pub fn acquire(home: &Path) -> Result<UpdateLock> {
        let dir = update_dir(home);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        give_to(&dir, owner_of(home))?;
        let path = dir.join(LOCK);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        give_to(&path, owner_of(home))?;
        match file.try_lock() {
            Ok(()) => Ok(UpdateLock { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => {
                bail!("another `tentaflow update` is running on this node")
            }
            Err(std::fs::TryLockError::Error(e)) => {
                Err(anyhow!(e).context(format!("locking {}", path.display())))
            }
        }
    }
}

/// Whether an updater holds the lock now.
pub fn updater_alive(home: &Path) -> bool {
    let path = update_dir(home).join(LOCK);
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
    else {
        return false;
    };
    matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
}

/// What the starting server must do after `recover_at_boot`.
#[derive(Debug, Clone, PartialEq)]
pub enum BootAction {
    /// Start as usual.
    Continue,
    /// This is the new version of an update that went back: the old version
    /// must run instead. `current_restored` says whether `current` already
    /// points at it again.
    RunOldVersion {
        from_dir: PathBuf,
        prefix: PathBuf,
        current_restored: bool,
    },
}

/// Finishes an update that was cut off. Called by the server before it opens
/// the databases, with the directory its binary is in (`own_dir`), which tells
/// the old version from the new one even when both carry the same number.
pub fn recover_at_boot(home: &Path, own_dir: &Path) -> Result<BootAction> {
    let Some(journal) = Journal::load(home)? else {
        return Ok(BootAction::Continue);
    };
    if !journal.finished() && updater_alive(home) {
        // The updater started this server to check it.
        return Ok(BootAction::Continue);
    }
    complete_interrupted(home, own_dir)
}

/// The work of `recover_at_boot` without asking whether an updater runs: for a
/// caller that holds the update lock itself (`tentaflow update --recover`).
pub fn complete_interrupted(home: &Path, own_dir: &Path) -> Result<BootAction> {
    let Some(mut journal) = Journal::load(home)? else {
        return Ok(BootAction::Continue);
    };
    if journal.finished() {
        return Ok(run_old_if_new(&journal, own_dir));
    }
    if journal.changed_nothing(own_dir) {
        let copy = backup_dir(home);
        if copy.exists() {
            // A part the updater did not hand over yet is root's. It stays
            // for the next update to remove: the node must start.
            if let Err(e) = std::fs::remove_dir_all(&copy) {
                tracing::warn!("update: {} was not removed: {e}", copy.display());
            }
        }
        journal.reason = Some(format!(
            "the update was cut off while {} and did not change anything",
            describe(journal.phase)
        ));
        journal.enter(home, Phase::Aborted)?;
        tracing::warn!(
            "update {} -> {}: {}",
            journal.from_version,
            journal.to_version,
            journal.reason.as_deref().unwrap_or_default()
        );
        return Ok(BootAction::Continue);
    }
    match journal.phase {
        Phase::Verified => {
            journal.enter(home, Phase::Done)?;
            Ok(BootAction::Continue)
        }
        Phase::RollingBack if journal.databases_restored => {
            journal.current_restored = same_dir(own_dir, &journal.from_dir);
            journal.enter(home, Phase::RolledBack)?;
            Ok(run_old_if_new(&journal, own_dir))
        }
        Phase::BackedUp | Phase::Swapped | Phase::Verifying | Phase::RollingBack => {
            let dir = backup_dir(home);
            let manifest = Manifest::load(&dir)?.ok_or_else(|| {
                anyhow!(
                    "the update {} -> {} was cut off and its copy of the databases in {} is \
                     incomplete; the databases were left as they are",
                    journal.from_version,
                    journal.to_version,
                    dir.display()
                )
            })?;
            if journal.reason.is_none() {
                journal.reason = Some(format!(
                    "the update was cut off while {}, before the new version passed its check",
                    describe(journal.phase)
                ));
            }
            journal.enter(home, Phase::RollingBack)?;
            backup::restore(&manifest, &dir)?;
            journal.databases_restored = true;
            journal.current_restored = same_dir(own_dir, &journal.from_dir);
            journal.enter(home, Phase::RolledBack)?;
            tracing::warn!(
                "update {} -> {}: {}; the databases from before the update are back",
                journal.from_version,
                journal.to_version,
                journal.reason.as_deref().unwrap_or_default()
            );
            Ok(run_old_if_new(&journal, own_dir))
        }
        Phase::Preparing | Phase::Stopping | Phase::BackingUp => {
            unreachable!("these changed nothing")
        }
        Phase::Done | Phase::RolledBack | Phase::Aborted => unreachable!("finished above"),
    }
}

/// Records that `current` points at the old version again.
pub fn mark_current_restored(home: &Path) -> Result<()> {
    if let Some(mut journal) = Journal::load(home)? {
        journal.current_restored = true;
        journal.save(home)?;
    }
    Ok(())
}

fn run_old_if_new(journal: &Journal, own_dir: &Path) -> BootAction {
    let is_new = same_dir(own_dir, &journal.to_dir) && !same_dir(own_dir, &journal.from_dir);
    if journal.phase == Phase::RolledBack && is_new {
        BootAction::RunOldVersion {
            from_dir: journal.from_dir.clone(),
            prefix: journal.prefix.clone(),
            current_restored: journal.current_restored,
        }
    } else {
        BootAction::Continue
    }
}

/// The directory the running binary is in, symlinks resolved: a version
/// directory when the service started it through `current`.
pub fn own_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    exe.parent().map(Path::to_path_buf)
}

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    let resolve = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    resolve(a) == resolve(b)
}

fn describe(phase: Phase) -> &'static str {
    match phase {
        Phase::Preparing => "preparing",
        Phase::Stopping => "stopping the service",
        Phase::BackingUp => "copying the databases",
        Phase::BackedUp => "switching to the new version",
        Phase::Swapped => "starting the new version",
        Phase::Verifying => "checking the new version",
        Phase::Verified => "finishing",
        Phase::RollingBack => "going back to the old version",
        Phase::Done | Phase::RolledBack | Phase::Aborted => "finished",
    }
}
