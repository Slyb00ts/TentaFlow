// =============================================================================
// File: upgrade/apply.rs - an update that goes back when the new version fails
// =============================================================================
//
// The order, each phase entered in the journal before its work starts:
//
//   check the free space        (no room: stop here, nothing changed)
//   flush the new version       (a power cut later must not leave half of it)
//   stop the service            (the old version writes its inventory)
//   copy the databases
//   point `current` at the new version
//   start it and check it       (`/health`, then the inventory it writes)
//   done                        - or, when it does not answer in time or the
//                                 inventories differ: stop it, put the copy
//                                 back, point `current` at the old version and
//                                 start that.
//
// The service manager and `current` are behind `Host`, so the whole sequence,
// the way back and an update cut off half way are tested here with real files.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};

use super::backup::{self, DataSet};
use super::inventory::{self, Inventory};
use super::journal::{backup_dir, Journal, Phase, UpdateLock};
use super::server::{self, Moment};
use super::{give_to, human_bytes, owner_of, sync_tree, update_dir};

/// The service manager and the install prefix, as the update needs them.
pub trait Host {
    fn service_running(&mut self) -> bool;
    fn stop_service(&mut self) -> Result<()>;
    fn start_service(&mut self) -> Result<()>;
    /// One `/health` probe.
    fn healthy(&mut self) -> bool;
    fn point_current(&mut self, version_dir: &Path) -> Result<()>;
    fn pause(&mut self, how_long: Duration);
    /// A line for the person running the update.
    fn say(&mut self, _line: &str) {}
}

pub struct Plan {
    /// `TENTAFLOW_HOME` of the installation.
    pub home: PathBuf,
    pub prefix: PathBuf,
    pub from_version: String,
    pub from_dir: PathBuf,
    pub to_version: String,
    pub to_dir: PathBuf,
    pub data: DataSet,
    pub main_db: PathBuf,
    /// How long the new version has to answer `/health`.
    pub health_timeout: Duration,
    /// How long it then has to write its inventory.
    pub inventory_timeout: Duration,
    pub poll: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Updated {
        /// Whether the new version took the inventory itself (full flow check).
        checked_by_server: bool,
    },
    RolledBack {
        reason: String,
        differences: Vec<String>,
        /// Whether `current` points at the old version again.
        current_restored: bool,
        /// Whether the old version answered `/health` after going back;
        /// `None` when the service was not running before the update.
        old_version_healthy: Option<bool>,
    },
}

/// Runs the update. An `Err` before the service was stopped means nothing
/// changed; one after it says what state the node was left in.
pub fn run(
    plan: &Plan,
    host: &mut dyn Host,
    free_space: &dyn Fn(&Path) -> Option<u64>,
) -> Result<Outcome> {
    let home = plan.home.as_path();
    let owner = owner_of(home);
    let _lock = UpdateLock::acquire(home)?;
    // Whether an update that was cut off left the service stopped.
    let mut left_stopped = false;
    if let Some(earlier) = Journal::load(home)?.filter(|j| !j.finished()) {
        if !earlier.changed_nothing(&plan.from_dir) {
            bail!(
                "An earlier update ({} -> {}) did not finish; it stopped while at '{}'. Run \
                 `tentaflow update --recover` to complete it first.",
                earlier.from_version,
                earlier.to_version,
                earlier.phase.as_str()
            );
        }
        // The installed version may be one that knows no `--recover`.
        super::journal::complete_interrupted(home, &plan.from_dir)?;
        host.say(&format!(
            "An earlier update ({} -> {}) was cut off before it changed anything; starting anew",
            earlier.from_version, earlier.to_version
        ));
        left_stopped = earlier.was_running;
    }

    // What an earlier update left belongs to it; its copy is of a database
    // that has moved on since.
    let dir = update_dir(home);
    for stale in [
        backup_dir(home),
        server::inventory_path(home, Moment::Before),
        server::inventory_path(home, Moment::After),
    ] {
        if stale.is_dir() {
            std::fs::remove_dir_all(&stale)?;
        } else if stale.exists() {
            std::fs::remove_file(&stale)?;
        }
    }
    let needed = backup::check_space(&plan.data, &dir, free_space)?;
    host.say(&format!(
        "The copy of the databases needs up to {}; the disk has room for it",
        human_bytes(needed)
    ));
    sync_tree(&plan.to_dir).with_context(|| {
        format!(
            "writing {} to disk; nothing was changed",
            plan.to_dir.display()
        )
    })?;

    let mut journal = Journal::new(
        &plan.from_version,
        &plan.from_dir,
        &plan.to_version,
        &plan.to_dir,
        &plan.prefix,
    );
    journal.save(home)?;
    let running = host.service_running();
    let was_running = running || left_stopped;
    journal.was_running = was_running;
    journal.enter(home, Phase::Stopping)?;
    if running {
        if let Err(e) = host.stop_service() {
            journal.reason = Some(format!("the service did not stop: {e:#}"));
            journal.enter(home, Phase::Aborted)?;
            return Err(e.context("stopping the service; nothing was changed"));
        }
    }

    let before = match server::load_inventory(home, Moment::Before, &journal.nonce) {
        Some(inventory) => inventory,
        None => {
            let inventory =
                inventory::collect_from_file(&plan.main_db, &journal.nonce, &plan.from_version)?;
            server::save_inventory(home, Moment::Before, &inventory)?;
            inventory
        }
    };

    journal.enter(home, Phase::BackingUp)?;
    host.say("Copying the databases and the sync ledger");
    let manifest = match backup::take(&plan.data, &backup_dir(home), owner) {
        Ok(manifest) => manifest,
        Err(e) => {
            journal.reason = Some(format!("the copy of the databases failed: {e:#}"));
            journal.enter(home, Phase::Aborted)?;
            if was_running {
                host.start_service().ok();
            }
            return Err(e.context("copying the databases; nothing was changed"));
        }
    };
    journal.enter(home, Phase::BackedUp)?;
    host.say(&format!(
        "Copied {} databases to {}",
        manifest.databases.len(),
        backup_dir(home).display()
    ));

    if let Err(e) = host.point_current(&plan.to_dir) {
        let reason = format!("switching to the new version failed: {e:#}");
        return roll_back(plan, host, &mut journal, &manifest, reason, Vec::new());
    }
    journal.enter(home, Phase::Swapped)?;
    journal.enter(home, Phase::Verifying)?;
    host.say(&format!(
        "Checking {}: /health, then what was set up before the update",
        plan.to_version
    ));

    let after = match check_new_version(plan, host, &journal) {
        Ok(after) => after,
        Err(reason) => return roll_back(plan, host, &mut journal, &manifest, reason, Vec::new()),
    };
    let differences = inventory::compare(&before, &after);
    if !differences.is_empty() {
        let reason = inventory::differences_reason(differences.len());
        return roll_back(plan, host, &mut journal, &manifest, reason, differences);
    }

    journal.enter(home, Phase::Verified)?;
    host.say(&format!(
        "Nothing of what was there before is missing: {} settings, {} flows, {} addons, {} \
         services, {} API keys, {} buckets",
        before.settings.len(),
        before.flows.len(),
        before.addons.len(),
        before.services.len(),
        before.api_keys.len(),
        before.buckets.len()
    ));
    for moved in inventory::moved_addons(&before, &after) {
        host.say(&format!("  - {moved}"));
    }
    if !was_running {
        // Started only to be checked; it is left as it was found.
        host.stop_service().ok();
    }
    journal.enter(home, Phase::Done)?;
    let _ = give_to(&dir, owner);
    Ok(Outcome::Updated {
        checked_by_server: after.by_server && before.by_server,
    })
}

/// Completes an update that did not finish, from the command line: what the
/// service does at its start, plus pointing `current` back, which the service
/// may not be allowed to do. Returns a sentence about the result.
pub fn recover(home: &Path, own_dir: &Path, host: &mut dyn Host) -> Result<String> {
    let _lock = UpdateLock::acquire(home)?;
    if Journal::load(home)?.is_none() {
        return Ok("No update was recorded on this node; nothing to do.".to_string());
    }
    let running = host.service_running();
    let mut restart = false;
    if Journal::load(home)?.is_some_and(|j| !j.finished()) {
        // The databases are replaced only with the server stopped.
        if running {
            host.stop_service()?;
        }
        super::journal::complete_interrupted(home, own_dir)?;
        restart = true;
    }
    let mut journal = Journal::load(home)?.ok_or_else(|| anyhow!("the journal is gone"))?;
    if journal.needs_current_back() {
        host.point_current(&journal.from_dir)?;
        journal.current_restored = true;
        journal.save(home)?;
        // The service may still run the old version through `exec` from the
        // new one; a restart makes it run from `current` again.
        restart = true;
    }
    if restart && (running || journal.was_running) {
        if host.service_running() {
            host.stop_service()?;
        }
        host.start_service()?;
    }
    let reason = journal.reason.as_deref().unwrap_or("no reason recorded");
    Ok(match journal.phase {
        Phase::RolledBack => format!(
            "The update {} -> {} was undone ({reason}). The node runs {} with the databases \
             from before the update.",
            journal.from_version, journal.to_version, journal.from_version
        ),
        Phase::Aborted => format!(
            "The update {} -> {} stopped before it changed anything ({reason}).",
            journal.from_version, journal.to_version
        ),
        _ => format!(
            "The update {} -> {} is {}; nothing to do.",
            journal.from_version,
            journal.to_version,
            journal.phase.as_str().replace('_', " ")
        ),
    })
}

/// Starts the new version and waits for it: `/health`, then its inventory, or
/// the database read here when it does not write one. `Err` is the reason it
/// failed, as a sentence.
fn check_new_version(
    plan: &Plan,
    host: &mut dyn Host,
    journal: &Journal,
) -> std::result::Result<Inventory, String> {
    host.start_service()
        .map_err(|e| format!("the new version did not start: {e:#}"))?;
    if !wait_for(host, plan.health_timeout, plan.poll, |host| host.healthy()) {
        return Err(format!(
            "the new version did not answer /health within {} s",
            plan.health_timeout.as_secs()
        ));
    }
    let home = plan.home.as_path();
    let mut found = None;
    wait_for(host, plan.inventory_timeout, plan.poll, |_| {
        found = server::load_inventory(home, Moment::After, &journal.nonce);
        found.is_some()
    });
    match found {
        Some(after) => Ok(after),
        None => {
            let after =
                inventory::collect_from_file(&plan.main_db, &journal.nonce, &plan.to_version)
                    .map_err(|e| {
                        format!("the database could not be read after the update: {e:#}")
                    })?;
            server::save_inventory(home, Moment::After, &after).ok();
            Ok(after)
        }
    }
}

fn roll_back(
    plan: &Plan,
    host: &mut dyn Host,
    journal: &mut Journal,
    manifest: &backup::Manifest,
    reason: String,
    differences: Vec<String>,
) -> Result<Outcome> {
    let home = plan.home.as_path();
    journal.reason = Some(reason.clone());
    journal.differences = differences.clone();
    journal.enter(home, Phase::RollingBack)?;
    host.say(&format!("Going back to {}: {reason}", plan.from_version));
    for difference in &differences {
        host.say(&format!("  - {difference}"));
    }

    if host.service_running() {
        let stopped = host.stop_service().is_ok() || {
            host.pause(plan.poll);
            host.stop_service().is_ok()
        };
        if !stopped && host.service_running() {
            bail!(
                "{reason}. Going back failed: the new version does not stop, so the databases \
                 were not replaced. The next start of the service finishes going back, or run \
                 `tentaflow update --recover`."
            );
        }
    }
    backup::restore(manifest, &backup_dir(home)).with_context(|| {
        format!(
            "{reason}. Putting back the copy of the databases failed; the next start of the \
             service tries again, or run `tentaflow update --recover`"
        )
    })?;
    journal.databases_restored = true;
    journal.save(home)?;
    let current_restored = match host.point_current(&plan.from_dir) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("update rollback: `current` still points at the new version: {e:#}");
            false
        }
    };
    journal.current_restored = current_restored;
    journal.enter(home, Phase::RolledBack)?;

    let old_version_healthy = if journal.was_running {
        match host.start_service() {
            Ok(()) => Some(wait_for(host, plan.health_timeout, plan.poll, |host| {
                host.healthy()
            })),
            Err(e) => {
                tracing::warn!("update rollback: the old version did not start: {e:#}");
                Some(false)
            }
        }
    } else {
        None
    };
    Ok(Outcome::RolledBack {
        reason,
        differences,
        current_restored,
        old_version_healthy,
    })
}

/// Asks `ready` every `poll` until it says yes or `timeout` passes.
fn wait_for(
    host: &mut dyn Host,
    timeout: Duration,
    poll: Duration,
    mut ready: impl FnMut(&mut dyn Host) -> bool,
) -> bool {
    let poll = poll.max(Duration::from_millis(1));
    let tries = (timeout.as_millis() / poll.as_millis()).max(1);
    for attempt in 0..=tries {
        if ready(host) {
            return true;
        }
        if attempt < tries {
            host.pause(poll);
        }
    }
    false
}

#[cfg(test)]
mod tests;
