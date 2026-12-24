// =============================================================================
// File: upgrade/server.rs - the server's part in an update
// =============================================================================
//
// The server takes the two inventories, because only it can run the full check
// of a flow and knows whether each addon runs:
//
// - when it is stopped by an updater (journal at `stopping`, lock held), the old
//   version writes `inventory-before.json` before it shuts anything down;
// - when the updater starts the new version (journal at `verifying`), it writes
//   `inventory-after.json` once the addons whose service ran before had time to
//   start theirs again;
// - when that updater is gone before it finished the check (Ctrl+C, a dropped
//   SSH session), the new version finishes the check itself (`finish_unattended`).
//
// Each file carries the nonce of its update; the updater ignores one that does
// not, and reads the database itself instead.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};

use super::inventory::{self, Inventory, Probe};
use super::journal::{own_dir, same_dir, updater_alive, Journal, Phase};
use super::{give_to, owner_of, update_dir, write_durably};
use crate::addon::{AddonManager, RuntimeState};
use crate::db::DbPool;
use crate::routing::router::Router;

/// How long the new version waits for the addons' services before it takes
/// the inventory anyway; a service that did not start by then is a difference.
const SETTLE: Duration = Duration::from_secs(120);

/// How often the new version looks whether its updater still runs.
const WATCH: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    Before,
    After,
}

pub fn inventory_path(home: &Path, moment: Moment) -> PathBuf {
    update_dir(home).join(match moment {
        Moment::Before => "inventory-before.json",
        Moment::After => "inventory-after.json",
    })
}

pub fn save_inventory(home: &Path, moment: Moment, inventory: &Inventory) -> Result<()> {
    let path = inventory_path(home, moment);
    write_durably(&path, &serde_json::to_vec_pretty(inventory)?)
        .with_context(|| format!("writing {}", path.display()))?;
    give_to(&path, owner_of(home))?;
    Ok(())
}

/// The inventory of this update (`nonce`) taken at `moment`, when there is one.
pub fn load_inventory(home: &Path, moment: Moment, nonce: &str) -> Option<Inventory> {
    let raw = std::fs::read(inventory_path(home, moment)).ok()?;
    let inventory: Inventory = serde_json::from_slice(&raw).ok()?;
    (inventory.nonce == nonce).then_some(inventory)
}

/// The inventory as the running server sees it.
pub fn take(
    db: &DbPool,
    router: &Router,
    addons: &AddonManager,
    nonce: &str,
    own_version: &str,
) -> Result<Inventory> {
    let conn = db
        .read()
        .map_err(|e| anyhow::anyhow!("inventory: no database connection: {e}"))?;
    let dispatcher = router.flow_dispatcher().cloned();
    let check = move |def: &crate::flow_engine::types::FlowDefinition| match &dispatcher {
        Some(dispatcher) => dispatcher.validate_flow(def).map_err(|e| e.to_string()),
        None => Ok(()),
    };
    let runtime = |addon_id: &str| {
        let state = match addons.runtime_state(addon_id) {
            None => "ready",
            Some(RuntimeState::Updating) => "updating",
            Some(RuntimeState::Failed) => "failed",
            Some(RuntimeState::Disabled) => "disabled",
            Some(RuntimeState::Removed) => "removed",
        };
        (state.to_string(), addons.service_running(addon_id))
    };
    Ok(inventory::collect(
        &conn,
        nonce,
        own_version,
        &Probe {
            check_flow: Some(&check),
            addon_runtime: Some(&runtime),
        },
    ))
}

/// Called right after the server was asked to stop, before anything is shut
/// down. Writes the inventory from before the update when an updater stops it.
pub fn on_shutdown(
    home: &Path,
    own_version: &str,
    db: &DbPool,
    router: &Router,
    addons: &AddonManager,
) {
    let Ok(Some(journal)) = Journal::load(home) else {
        return;
    };
    if journal.phase != Phase::Stopping || !updater_alive(home) {
        return;
    }
    let result = take(db, router, addons, &journal.nonce, own_version)
        .and_then(|inventory| save_inventory(home, Moment::Before, &inventory));
    match result {
        Ok(()) => tracing::info!("update: inventory from before the update written"),
        Err(e) => tracing::warn!("update: could not write the inventory before the update: {e:#}"),
    }
}

/// How the new version ended a check its updater left unfinished.
#[derive(Debug, Clone, PartialEq)]
pub enum Unattended {
    /// Nothing of what was there before is missing: the update is done.
    Kept,
    /// Something is missing, or the check could not be finished. The journal
    /// says why; the next start of the service puts the databases from before
    /// the update back and runs the old version.
    Undo(String),
}

/// Finishes the check of an update whose updater is gone (Ctrl+C, a dropped
/// SSH session, a killed process) while this version, the new one, runs on.
/// Left to the next start of the service, the check would put the databases
/// from before the update back however long the node had worked since.
/// `None` when this version is not the one being checked, or its updater runs.
pub fn finish_unattended(home: &Path, own_dir: &Path) -> Result<Option<Unattended>> {
    let Some(mut journal) = Journal::load(home)? else {
        return Ok(None);
    };
    if journal.phase != Phase::Verifying
        || !same_dir(own_dir, &journal.to_dir)
        || updater_alive(home)
    {
        return Ok(None);
    }
    let before = load_inventory(home, Moment::Before, &journal.nonce);
    let after = load_inventory(home, Moment::After, &journal.nonce);
    let (Some(before), Some(after)) = (before, after) else {
        let reason = "the updater was gone before both inventories were taken, so the new \
                      version could not be checked"
            .to_string();
        journal.reason = Some(reason.clone());
        journal.save(home)?;
        return Ok(Some(Unattended::Undo(reason)));
    };
    let differences = inventory::compare(&before, &after);
    if differences.is_empty() {
        journal.reason = Some(
            "the updater was gone during the check, and the new version finished it".to_string(),
        );
        journal.enter(home, Phase::Verified)?;
        journal.enter(home, Phase::Done)?;
        return Ok(Some(Unattended::Kept));
    }
    let reason = format!(
        "{}, as the new version found after the updater was gone",
        inventory::differences_reason(differences.len())
    );
    journal.reason = Some(reason.clone());
    journal.differences = differences;
    journal.save(home)?;
    Ok(Some(Unattended::Undo(reason)))
}

/// Called once the server is up. When an updater checks this version, writes
/// the inventory from after the update in the background, then stays to finish
/// the check should the updater go away first.
pub fn on_started(
    home: &Path,
    own_version: &str,
    db: DbPool,
    router: Arc<Router>,
    addons: Arc<AddonManager>,
) {
    let Ok(Some(journal)) = Journal::load(home) else {
        return;
    };
    // Only the version the updater started to check is in this phase: had the
    // updater been gone at the start, `journal::recover_at_boot` would have
    // undone the update before the server was built.
    if journal.phase != Phase::Verifying
        || !own_dir().is_some_and(|dir| same_dir(&dir, &journal.to_dir))
    {
        return;
    }
    let home = home.to_path_buf();
    let own_version = own_version.to_string();
    tokio::spawn(async move {
        let services: Vec<String> = load_inventory(&home, Moment::Before, &journal.nonce)
            .map(|before| {
                before
                    .addons
                    .iter()
                    .filter(|(_, addon)| addon.service_running == Some(true))
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let deadline = tokio::time::Instant::now() + SETTLE;
        while tokio::time::Instant::now() < deadline
            && services
                .iter()
                .any(|id| !addons.service_running(id) || addons.runtime_state(id).is_some())
        {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let nonce = journal.nonce.clone();
        let at = home.clone();
        let result = tokio::task::spawn_blocking(move || {
            take(&db, &router, &addons, &journal.nonce, &own_version)
                .and_then(|inventory| save_inventory(&at, Moment::After, &inventory))
        })
        .await;
        match result {
            Ok(Ok(())) => tracing::info!("update: inventory from after the update written"),
            Ok(Err(e)) => {
                tracing::warn!("update: could not write the inventory after the update: {e:#}")
            }
            Err(e) => tracing::warn!("update: the inventory task ended abnormally: {e}"),
        }
        watch_the_updater(&home, &nonce).await;
    });
}

/// Waits while the updater checks this version; finishes the check when the
/// updater goes away before it did.
async fn watch_the_updater(home: &Path, nonce: &str) {
    let Some(own_dir) = own_dir() else {
        return;
    };
    loop {
        match Journal::load(home) {
            Ok(Some(journal)) if journal.phase == Phase::Verifying && journal.nonce == nonce => {}
            _ => return,
        }
        if !updater_alive(home) {
            break;
        }
        tokio::time::sleep(WATCH).await;
    }
    match finish_unattended(home, &own_dir) {
        Ok(None) => {}
        Ok(Some(Unattended::Kept)) => tracing::warn!(
            "update: the updater was gone before it finished the check; nothing of what was \
             there before is missing, so the update is done"
        ),
        Ok(Some(Unattended::Undo(reason))) => {
            let said = format!(
                "update: {reason}; the service stops, and its next start puts the databases from \
                 before the update back and runs the old version"
            );
            tracing::error!("{said}");
            eprintln!("tentaflow: {said}");
            // The service manager starts it again (`Restart=on-failure`,
            // launchd `KeepAlive`, the Windows recovery actions).
            std::process::exit(1);
        }
        Err(e) => tracing::warn!("update: could not finish the check its updater left: {e:#}"),
    }
}
