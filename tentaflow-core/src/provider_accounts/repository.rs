// ===== File: provider_accounts/repository.rs - CRUD over the account registry =====
//
// The registry lives in the main database (migration 156) and is carried by the
// Sync Ledger, so an account added on the desktop is usable from the phone.
//
// Five invariants this module enforces rather than documents:
//   1. every write that touches a REPLICATED row captures it in the SAME
//      transaction - a committed row without its capture replicates a state
//      that never existed;
//   2. `provider_subject` is immutable once set: a different provider identity
//      under the same account id is a mistake, never a rename;
//   3. a credential write is a revision CAS, never a blind overwrite - two
//      writers minting one revision must not silently pick a winner, because
//      the loser's token is the one the provider already rotated;
//   4. a `scope='user'` account answers to its owner and to nobody else. There
//      is no administrator bypass, and there is no grant table row that could
//      create one;
//   5. every mutation writes ONE audit row in its own transaction. The capture
//      journal binds no actor (see `sync_capture.rs`), so `audit_log` is the
//      only record of who changed a subscription - and a credential is named
//      there by a SHA-256 fingerprint, never by anything that could rebuild it.

use std::collections::{BTreeSet, HashMap};

use anyhow::{anyhow, Result};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};

use super::sync_capture;
use super::{
    AccountFilter, AccountRecord, AccountUpdate, CredentialMeta, CredentialSummary,
    CredentialWrite, GrantInput, GrantRecord, NewAccount, NodeStateRecord, RuntimeEngineRecord,
    RuntimeNodeRecord, SessionRecord, ACCOUNT_SCOPES, ACCOUNT_STATUSES, CREDENTIAL_KINDS,
    GRANT_SUBJECT_TYPES, INSTALL_STATES, RUNTIME_STATES,
};
use crate::crypto::SettingsCipher;
use crate::db::DbPool;

/// The SQLite error stays in the chain: the sync materializer tells by it a
/// database that does not answer from a row it refuses.
fn read_err(e: impl Into<anyhow::Error>) -> anyhow::Error {
    let e = e.into();
    let message = format!("provider account db read: {e}");
    e.context(message)
}

fn write_err(e: impl Into<anyhow::Error>) -> anyhow::Error {
    let e = e.into();
    let message = format!("provider account db write: {e}");
    e.context(message)
}

const ACCOUNT_COLS: &str = "account_id, org_id, engine_id, display_name, scope, owner_user_id, \
     credential_kind, provider_subject, plan_label, home_node_id, home_lost_node_id, status, \
     created_by, created_at, updated_at, credential_revoked_revision, max_sessions";

fn read_account(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRecord> {
    Ok(AccountRecord {
        account_id: row.get(0)?,
        org_id: row.get(1)?,
        engine_id: row.get(2)?,
        display_name: row.get(3)?,
        scope: row.get(4)?,
        owner_user_id: row.get(5)?,
        credential_kind: row.get(6)?,
        provider_subject: row.get(7)?,
        plan_label: row.get(8)?,
        home_node_id: row.get(9)?,
        home_lost_node_id: row.get(10)?,
        status: row.get(11)?,
        created_by: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        credential_revoked_revision: row.get(15)?,
        max_sessions: row.get(16)?,
    })
}

fn sha256_hex(material: &str) -> String {
    hex::encode(Sha256::digest(material.as_bytes()))
}

/// Identifies WHICH credential is stored without being able to reconstruct it -
/// the only way an auditor can tell a rotation from a rewrite of the same key.
/// Labelled with its algorithm so nobody mistakes it for a provider's own key
/// fingerprint, exactly as `code_studio::vault::fingerprint_of` does.
fn credential_fingerprint(material_sha256: &str) -> String {
    format!("sha256:{material_sha256}")
}

/// Which node this installation is, read from the row `sync::runtime::init`
/// writes. Taken from the database rather than the process-global runtime for
/// the reason the materializer states: a global is invisible to tests, so a
/// rule written against it silently evaporates there.
fn local_node_id_tx(tx: &rusqlite::Transaction<'_>) -> Result<Option<String>> {
    tx.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        params![crate::db::repository::LOCAL_NODE_ID_SETTING],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(read_err)
}

/// Places the account's home on this node.
///
/// The home is the account's single refresher (§C.5) and the copy every other
/// node's credential is fanned out from, so this is written only where the
/// credential was DELIBERATELY placed on this node - an administrator pasting a
/// key here, or a provider sign-in finishing here. A node that merely held a copy
/// never calls this.
///
/// Claiming also CLEARS `home_lost_node_id`: the account has a home again, so the
/// record of the one it lost stops being true. The marker is SET by
/// `forget_node_tx`, which NULLs the home in the same UPDATE, and it travels with
/// the row through the materializer - a copy can therefore arrive carrying a loss
/// this node never recorded - so the marker goes on every path that leaves this
/// node as the home, the home-already-here return below included.
fn claim_home_tx(
    tx: &rusqlite::Transaction<'_>,
    account_id: &str,
    actor: Option<&str>,
) -> Result<()> {
    let Some(local_node) = local_node_id_tx(tx)? else {
        return Ok(());
    };
    let previous: Option<String> = tx
        .query_row(
            "SELECT home_node_id FROM provider_accounts WHERE account_id = ?1",
            params![account_id],
            |row| row.get(0),
        )
        .map_err(read_err)?;
    if previous.as_deref() == Some(local_node.as_str()) {
        // A home that is already here still has to drop the marker: it travels
        // with the row, so a copy synced from a peer can bring it back onto a
        // row this node is the home of, and a claim that returned early would
        // leave the account reading as one that lost a home it plainly has.
        tx.execute(
            "UPDATE provider_accounts SET home_lost_node_id = NULL, \
               updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') \
               WHERE account_id = ?1 AND home_lost_node_id IS NOT NULL",
            params![account_id],
        )
        .map_err(write_err)?;
        return Ok(());
    }
    tx.execute(
        "UPDATE provider_accounts SET home_node_id = ?2, home_lost_node_id = NULL, \
           updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE account_id = ?1",
        params![account_id, local_node],
    )
    .map_err(write_err)?;
    // A FIRST placement is part of the paste or the sign-in that caused it, and
    // those audit themselves. A MOVE takes the refresher role away from another
    // node - it changes which node every copy is fanned out from - so it is
    // recorded on its own even when no material changed.
    if let Some(from) = previous.filter(|from| *from != local_node) {
        audit_tx(
            tx,
            actor,
            "provider_account.home_moved",
            account_id,
            serde_json::json!({ "previous_home": from, "home": local_node }),
        )?;
    }
    Ok(())
}

/// One audit row, written INSIDE the mutation's transaction.
///
/// The capture journal deliberately binds no actor (migration 156 carries no FK
/// to `user_accounts`, so a capture naming one could fail an otherwise legal
/// write), which makes `audit_log` the ONLY record of who acted on an account.
/// Joining the write's transaction is what keeps that record honest in both
/// directions: a rolled-back mutation leaves no entry claiming it happened, and
/// a committed one can never be missing its entry.
///
/// `resource` is the id the row is about - an account id for the
/// `provider_account.*` actions, a node id for `agent_runtime.*`. It fills
/// `resource_type`/`resource_id` as well, so "every audit row about THIS
/// account" is one indexed query instead of a LIKE over `resource` plus the
/// JSON payload. The type comes from the action namespace, which is the same
/// vocabulary every action below already uses, so a new action cannot be
/// written with a mismatched resource type.
fn audit_tx(
    tx: &rusqlite::Transaction<'_>,
    actor: Option<&str>,
    action: &str,
    resource: &str,
    details: serde_json::Value,
) -> Result<()> {
    let node_id = local_node_id_tx(tx)?;
    let resource_type = action
        .split_once('.')
        .map(|(namespace, _)| namespace)
        .unwrap_or(action);
    crate::db::repository::log_audit_scoped_tx(
        tx,
        actor,
        action,
        resource,
        resource_type,
        resource,
        Some(&details.to_string()),
        "info",
        "unclassified",
        None,
        node_id.as_deref(),
    )
}

// =============================================================================
// Accounts
// =============================================================================

/// Validates what the column CHECKs cannot: that the engine exists in the
/// catalog, that the credential kind is one the engine supports, and that the
/// owner and the scope agree.
pub fn validate_new_account(new: &NewAccount) -> Result<()> {
    let engine = super::engine(&new.engine_id)
        .ok_or_else(|| anyhow!("unknown agent engine '{}'", new.engine_id))?;
    if !ACCOUNT_SCOPES.contains(&new.scope.as_str()) {
        return Err(anyhow!("account scope must be one of {ACCOUNT_SCOPES:?}"));
    }
    if !CREDENTIAL_KINDS.contains(&new.credential_kind.as_str()) {
        return Err(anyhow!(
            "account credential_kind must be one of {CREDENTIAL_KINDS:?}"
        ));
    }
    match new.credential_kind.as_str() {
        "api_key" if !engine.supports_api_key => {
            return Err(anyhow!(
                "engine '{}' authenticates through its own login only, not an API key",
                new.engine_id
            ));
        }
        "provider_login" if !engine.supports_login => {
            return Err(anyhow!("engine '{}' has no login flow", new.engine_id));
        }
        _ => {}
    }
    if new.display_name.trim().is_empty() {
        return Err(anyhow!("account display_name is required"));
    }
    // Mirrors the table CHECK, so the caller gets a sentence instead of
    // "CHECK constraint failed".
    if (new.scope == "user") != new.owner_user_id.is_some() {
        return Err(anyhow!(
            "a user account needs an owner and a global account must not have one"
        ));
    }
    Ok(())
}

/// Inserts an account and captures it for the ledger in one transaction.
pub fn create_account(db: &DbPool, new: &NewAccount) -> Result<AccountRecord> {
    validate_new_account(new)?;
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    tx.execute(
        "INSERT INTO provider_accounts \
           (account_id, org_id, engine_id, display_name, scope, owner_user_id, credential_kind, \
            status, created_by) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8)",
        params![
            new.account_id,
            new.org_id,
            new.engine_id,
            new.display_name,
            new.scope,
            new.owner_user_id,
            new.credential_kind,
            new.created_by,
        ],
    )
    .map_err(write_err)?;
    sync_capture::capture_account(&tx, &new.account_id)?;
    audit_tx(
        &tx,
        Some(&new.created_by),
        "provider_account.create",
        &new.account_id,
        serde_json::json!({
            "engine_id": new.engine_id,
            "scope": new.scope,
            "credential_kind": new.credential_kind,
            "owner_user_id": new.owner_user_id,
        }),
    )?;
    tx.commit().map_err(write_err)?;
    drop(conn);

    get_account(db, &new.account_id)?
        .ok_or_else(|| anyhow!("provider account vanished right after insert"))
}

pub fn get_account(db: &DbPool, account_id: &str) -> Result<Option<AccountRecord>> {
    let conn = db.read().map_err(read_err)?;
    conn.query_row(
        &format!("SELECT {ACCOUNT_COLS} FROM provider_accounts WHERE account_id = ?1"),
        params![account_id],
        read_account,
    )
    .optional()
    .map_err(read_err)
}

/// Resolved display data of one provider account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountPresentation {
    pub display_name: String,
    pub subtitle: String,
}

/// Display data of the accounts named by id, batched for the metrics summary.
///
/// The summary wire contract requires Core-resolved names, never an id, so a
/// `group_by=account` row is decorated here. Ids that name no account are
/// absent from the map (the caller leaves the row undecorated).
pub fn account_presentations(
    db: &DbPool,
    account_ids: &[String],
) -> Result<std::collections::HashMap<String, AccountPresentation>> {
    let mut out = std::collections::HashMap::new();
    if account_ids.is_empty() {
        return Ok(out);
    }
    let conn = db.read().map_err(read_err)?;
    let placeholders = (1..=account_ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn
        .prepare(&format!(
            "SELECT account_id, engine_id, display_name FROM provider_accounts \
             WHERE account_id IN ({placeholders})"
        ))
        .map_err(read_err)?;
    let bind_refs: Vec<&dyn rusqlite::ToSql> = account_ids
        .iter()
        .map(|id| id as &dyn rusqlite::ToSql)
        .collect();
    let rows = stmt
        .query_map(&bind_refs[..], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    for (account_id, engine_id, display_name) in rows {
        // The engine's product name is what a person recognizes; the raw id is
        // the fallback for an engine this build does not know.
        let subtitle = super::engine(&engine_id)
            .map(|e| e.display_name.to_string())
            .unwrap_or(engine_id);
        out.insert(
            account_id,
            AccountPresentation {
                display_name,
                subtitle,
            },
        );
    }
    Ok(out)
}

/// Every account of the org, filtered as A01 filters. Ordered by engine then
/// name so two nodes render the same list.
pub fn list_accounts(
    db: &DbPool,
    org_id: &str,
    filter: &AccountFilter,
) -> Result<Vec<AccountRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut sql = format!("SELECT {ACCOUNT_COLS} FROM provider_accounts WHERE org_id = ?1");
    let mut binds: Vec<String> = vec![org_id.to_string()];
    if let Some(engine_id) = filter.engine_id.as_deref() {
        binds.push(engine_id.to_string());
        sql.push_str(&format!(" AND engine_id = ?{}", binds.len()));
    }
    if let Some(scope) = filter.scope.as_deref() {
        binds.push(scope.to_string());
        sql.push_str(&format!(" AND scope = ?{}", binds.len()));
    }
    if let Some(query) = filter
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        binds.push(format!("%{}%", query.to_lowercase()));
        sql.push_str(&format!(
            " AND (LOWER(display_name) LIKE ?{0} OR LOWER(COALESCE(provider_subject,'')) LIKE ?{0})",
            binds.len()
        ));
    }
    sql.push_str(" ORDER BY engine_id, display_name, account_id");
    let mut stmt = conn.prepare(&sql).map_err(read_err)?;
    let bind_refs: Vec<&dyn rusqlite::ToSql> =
        binds.iter().map(|b| b as &dyn rusqlite::ToSql).collect();
    let rows = stmt
        .query_map(&bind_refs[..], read_account)
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows)
}

/// Applies the fields an administrator may edit. Returns false when the account
/// does not exist; an update that changes nothing still refreshes `updated_at`,
/// which is what tells the UI the row was touched.
pub fn update_account(
    db: &DbPool,
    account_id: &str,
    update: &AccountUpdate,
    actor: Option<&str>,
) -> Result<bool> {
    if let Some(status) = update.status.as_deref() {
        if !ACCOUNT_STATUSES.contains(&status) {
            return Err(anyhow!(
                "account status must be one of {ACCOUNT_STATUSES:?}"
            ));
        }
    }
    if let Some(name) = update.display_name.as_deref() {
        if name.trim().is_empty() {
            return Err(anyhow!("account display_name is required"));
        }
    }
    if update.max_sessions.is_some_and(|limit| limit < 0) {
        return Err(anyhow!(
            "account max_sessions must be 0 (no limit) or a positive number of sessions"
        ));
    }
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    // Writing a home CLEARS the record of a lost one in the same statement. The
    // two columns cannot both be set - `forget_node_tx` NULLs the home exactly
    // when it sets the marker - so a caller that homes an account here must not
    // be able to leave "homed at X, X was lost" on the row for the card to show.
    let changed = tx
        .execute(
            "UPDATE provider_accounts SET \
               display_name = COALESCE(?2, display_name), \
               status = COALESCE(?3, status), \
               plan_label = COALESCE(?4, plan_label), \
               home_node_id = COALESCE(?5, home_node_id), \
               home_lost_node_id = CASE WHEN ?5 IS NOT NULL THEN NULL \
                                        ELSE home_lost_node_id END, \
               max_sessions = COALESCE(?6, max_sessions), \
               updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') \
             WHERE account_id = ?1",
            params![
                account_id,
                update.display_name,
                update.status,
                update.plan_label,
                update.home_node_id,
                update.max_sessions,
            ],
        )
        .map_err(write_err)?;
    if changed > 0 {
        sync_capture::capture_account(&tx, account_id)?;
        audit_tx(
            &tx,
            actor,
            "provider_account.update",
            account_id,
            serde_json::json!({
                "display_name": update.display_name,
                "status": update.status,
                "plan_label": update.plan_label,
                "home_node_id": update.home_node_id,
                "max_sessions": update.max_sessions,
            }),
        )?;
    }
    tx.commit().map_err(write_err)?;
    Ok(changed > 0)
}

/// Records the provider identity learned at a successful login.
///
/// Immutable once set: a value that differs from a stored non-NULL one is
/// refused. Two different provider identities under one account id mean the
/// account was logged into twice with different credentials, and silently
/// taking the newer one would leave every grant, session and agent pointing at
/// somebody else's subscription.
fn apply_provider_subject_tx(
    tx: &rusqlite::Transaction<'_>,
    account_id: &str,
    subject: &str,
) -> Result<()> {
    let stored: Option<Option<String>> = tx
        .query_row(
            "SELECT provider_subject FROM provider_accounts WHERE account_id = ?1",
            params![account_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(read_err)?;
    let stored = stored.ok_or_else(|| anyhow!("provider account '{account_id}' does not exist"))?;
    match stored {
        Some(existing) if existing != subject => Err(anyhow!(
            "provider account '{account_id}' is already bound to a different provider identity"
        )),
        Some(_) => Ok(()),
        None => {
            tx.execute(
                "UPDATE provider_accounts SET provider_subject = ?2, \
                   updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE account_id = ?1",
                params![account_id, subject],
            )
            .map_err(write_err)?;
            Ok(())
        }
    }
}

/// Deletes an account. The FK cascade takes the grants, credential, sessions
/// and node state with it; each replicated child is captured as a tombstone
/// BEFORE the parent goes, so a peer removes the same set instead of keeping
/// orphaned grants.
pub fn delete_account(db: &DbPool, account_id: &str, actor: Option<&str>) -> Result<bool> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let removed = delete_account_tx(&tx, account_id, actor)?;
    tx.commit().map_err(write_err)?;
    Ok(removed)
}

/// The deletion itself, joinable to a caller's transaction so a user account
/// and the provider accounts that answer to it can go in ONE commit.
fn delete_account_tx(
    tx: &rusqlite::Transaction<'_>,
    account_id: &str,
    actor: Option<&str>,
) -> Result<bool> {
    let grants = grant_keys_tx(tx, account_id)?;
    let removed = tx
        .execute(
            "DELETE FROM provider_accounts WHERE account_id = ?1",
            params![account_id],
        )
        .map_err(write_err)?;
    if removed > 0 {
        for (subject_type, subject_id) in &grants {
            sync_capture::capture_grant(tx, account_id, subject_type, subject_id)?;
        }
        sync_capture::capture_account(tx, account_id)?;
        audit_tx(
            tx,
            actor,
            "provider_account.delete",
            account_id,
            serde_json::json!({ "grants_removed": grants.len() }),
        )?;
    }
    Ok(removed > 0)
}

// =============================================================================
// Lifecycle of the entities an account POINTS AT
//
// Migration 156 declares no foreign key to `user_accounts`, `user_groups` or
// `sync_nodes`: a replicated row can name an entity this node has not
// materialized yet, and a FK would refuse it (the v125 code_studio precedent).
// The cleanup a FK would have done therefore has to be performed explicitly,
// and it has to run in the SAME transaction as the removal that triggers it -
// a user deleted without their accounts leaves a credential nobody owns, and a
// commit that separates the two can be interrupted between them.
// =============================================================================

/// Removes the personal accounts of a user who is being deleted, plus every
/// grant naming them. The account's own children (credential, sessions, node
/// state, grants) go by the ON DELETE CASCADE of migration 156.
pub fn forget_user_tx(
    tx: &rusqlite::Transaction<'_>,
    user_id: &str,
    actor: Option<&str>,
) -> Result<usize> {
    let owned: Vec<String> = {
        let mut stmt = tx
            .prepare(
                "SELECT account_id FROM provider_accounts \
                 WHERE scope = 'user' AND owner_user_id = ?1",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map(params![user_id], |row| row.get::<_, String>(0))
            .map_err(read_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(read_err)?;
        rows
    };
    for account_id in &owned {
        delete_account_tx(tx, account_id, actor)?;
    }
    forget_grant_subject_tx(tx, "user", user_id)?;
    Ok(owned.len())
}

/// Removes every grant naming one subject - the cleanup a deleted user or group
/// would otherwise leave behind as an access rule pointing at nothing.
pub fn forget_grant_subject_tx(
    tx: &rusqlite::Transaction<'_>,
    subject_type: &str,
    subject_id: &str,
) -> Result<usize> {
    let accounts: Vec<String> = {
        let mut stmt = tx
            .prepare(
                "SELECT account_id FROM provider_account_grants \
                 WHERE subject_type = ?1 AND subject_id = ?2",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map(params![subject_type, subject_id], |row| {
                row.get::<_, String>(0)
            })
            .map_err(read_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(read_err)?;
        rows
    };
    for account_id in &accounts {
        tx.execute(
            "DELETE FROM provider_account_grants \
             WHERE account_id = ?1 AND subject_type = ?2 AND subject_id = ?3",
            params![account_id, subject_type, subject_id],
        )
        .map_err(write_err)?;
        sync_capture::capture_grant(tx, account_id, subject_type, subject_id)?;
    }
    Ok(accounts.len())
}

/// Removes what a node being deleted from the registry leaves behind: its row
/// in the agent-runtime matrix (engines cascade, and each is captured as its own
/// tombstone first), its per-account materialization state, and the `home_node_id`
/// of every account that pointed at it - an account whose home node is gone is
/// an account with no home, not an account homed on a node that does not exist.
///
/// That NULL is also the loss of the only evidence a home ever existed, and the
/// two states need opposite wording: an account that was never homed has a
/// complete session list on this node, while one whose home was deleted may
/// still be running its sessions on a machine that left the registry over
/// expired TRUST rather than because it stopped. `home_lost_node_id` records
/// which node that was - in the same UPDATE, before the capture that carries it,
/// because a capture reads the row back and a second write could be lost while
/// the peer still travelled the loss as an ordinary absent home.
pub fn forget_node_tx(tx: &rusqlite::Transaction<'_>, node_id: &str) -> Result<()> {
    let engines: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT engine_id FROM agent_runtime_engines WHERE node_id = ?1")
            .map_err(read_err)?;
        let rows = stmt
            .query_map(params![node_id], |row| row.get::<_, String>(0))
            .map_err(read_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(read_err)?;
        rows
    };
    let removed = tx
        .execute(
            "DELETE FROM agent_runtime_nodes WHERE node_id = ?1",
            params![node_id],
        )
        .map_err(write_err)?;
    if removed > 0 {
        for engine_id in &engines {
            sync_capture::capture_runtime_engine(tx, node_id, engine_id)?;
        }
        sync_capture::capture_runtime_node(tx, node_id)?;
    }
    // Node-local measurement of a node that is gone: no capture, because it
    // never travelled in the first place.
    tx.execute(
        "DELETE FROM provider_account_node_state WHERE node_id = ?1",
        params![node_id],
    )
    .map_err(write_err)?;

    let homed: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT account_id FROM provider_accounts WHERE home_node_id = ?1")
            .map_err(read_err)?;
        let rows = stmt
            .query_map(params![node_id], |row| row.get::<_, String>(0))
            .map_err(read_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(read_err)?;
        rows
    };
    for account_id in &homed {
        tx.execute(
            "UPDATE provider_accounts SET home_node_id = NULL, home_lost_node_id = ?2, \
               updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE account_id = ?1",
            params![account_id, node_id],
        )
        .map_err(write_err)?;
        sync_capture::capture_account(tx, account_id)?;
    }
    Ok(())
}

// =============================================================================
// Grants
// =============================================================================

fn grant_keys_tx(
    tx: &rusqlite::Transaction<'_>,
    account_id: &str,
) -> Result<Vec<(String, String)>> {
    let mut stmt = tx
        .prepare(
            "SELECT subject_type, subject_id FROM provider_account_grants WHERE account_id = ?1",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![account_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows)
}

pub fn list_grants(db: &DbPool, account_id: &str) -> Result<Vec<GrantRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT account_id, subject_type, subject_id, granted_by, granted_at \
             FROM provider_account_grants WHERE account_id = ?1 \
             ORDER BY subject_type, subject_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![account_id], |row| {
            Ok(GrantRecord {
                account_id: row.get(0)?,
                subject_type: row.get(1)?,
                subject_id: row.get(2)?,
                granted_by: row.get(3)?,
                granted_at: row.get(4)?,
            })
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows)
}

/// `group_id -> how many of its members belong to `org_id``.
///
/// NOT the group's size: a group is installation-wide (`user_groups` has no
/// organisation of its own), and the effective-grant SQL admits a member only
/// if THEY are in the account's organisation. A count of the whole group would
/// promise access to people the grant does not reach.
pub fn group_member_counts_in_org(
    db: &DbPool,
    org_id: &str,
    group_ids: &[String],
) -> Result<HashMap<String, u32>> {
    if group_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let conn = db.read().map_err(read_err)?;
    let placeholders = vec!["?"; group_ids.len()].join(",");
    let mut stmt = conn
        .prepare(&format!(
            "SELECT gm.group_id, COUNT(*) FROM group_members gm \
             JOIN org_memberships om ON om.user_id = gm.user_id AND om.org_id = ?1 \
             WHERE gm.group_id IN ({placeholders}) GROUP BY gm.group_id"
        ))
        .map_err(read_err)?;
    let mut bound: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(group_ids.len() + 1);
    bound.push(&org_id);
    for id in group_ids {
        bound.push(id);
    }
    let rows = stmt
        .query_map(bound.as_slice(), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows
        .into_iter()
        .map(|(id, count)| (id, u32::try_from(count).unwrap_or(u32::MAX)))
        .collect())
}

/// `account_id -> number of grant rows` for the accounts asked about. An
/// account without a grant is absent rather than zero, so a caller must treat a
/// missing key as "nobody was given access" and not as "unknown".
pub fn grant_counts(db: &DbPool, account_ids: &[String]) -> Result<HashMap<String, u32>> {
    let conn = db.read().map_err(read_err)?;
    count_by_account(
        &conn,
        account_ids,
        "SELECT account_id, COUNT(*) FROM provider_account_grants",
    )
}

/// Counts the rows of one child table per account, restricted to the accounts
/// the caller is about to render. Scoping matters because the single-account
/// window asks the same question as the whole list does: an unrestricted
/// `GROUP BY` would aggregate the installation's entire history to decorate one
/// row.
fn count_by_account(
    conn: &rusqlite::Connection,
    account_ids: &[String],
    select: &str,
) -> Result<HashMap<String, u32>> {
    let mut counts = HashMap::with_capacity(account_ids.len());
    crate::db::repository::lookup_in_chunks(
        conn,
        account_ids,
        |placeholders| format!("{select} WHERE account_id IN ({placeholders}) GROUP BY account_id"),
        |row| {
            let account_id: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            counts.insert(account_id, u32::try_from(count).unwrap_or(u32::MAX));
            Ok(())
        },
    )
    .map_err(read_err)?;
    Ok(counts)
}

/// Replaces the account's grants with exactly `desired`.
///
/// The replacement is a DIFF, not a truncate-and-reinsert: only the rows that
/// actually change are written and captured, so an untouched grant keeps its
/// `granted_by`/`granted_at` and does not replicate a spurious edit, while a
/// removed one travels as its own Delete tombstone. A truncate would emit a
/// tombstone plus an Insert for every row on every save, and a peer replaying
/// them out of order would briefly lose access it never lost.
pub fn set_grants(
    db: &DbPool,
    account_id: &str,
    desired: &[GrantInput],
    granted_by: &str,
) -> Result<Vec<GrantRecord>> {
    let mut wanted: BTreeSet<(String, String)> = BTreeSet::new();
    for grant in desired {
        if !GRANT_SUBJECT_TYPES.contains(&grant.subject_type.as_str()) {
            return Err(anyhow!(
                "grant subject_type must be one of {GRANT_SUBJECT_TYPES:?}"
            ));
        }
        // 'org' means the whole organisation, so it has no subject of its own
        // and the empty string is its only legal id - otherwise two spellings
        // of "everybody" would be two different primary keys.
        let subject_id = if grant.subject_type == "org" {
            String::new()
        } else {
            if grant.subject_id.trim().is_empty() {
                return Err(anyhow!("a {} grant needs a subject", grant.subject_type));
            }
            grant.subject_id.clone()
        };
        wanted.insert((grant.subject_type.clone(), subject_id));
    }

    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let account: Option<(String, String)> = tx
        .query_row(
            "SELECT scope, org_id FROM provider_accounts WHERE account_id = ?1",
            params![account_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(read_err)?;
    let (scope, org_id) =
        account.ok_or_else(|| anyhow!("provider account '{account_id}' does not exist"))?;
    if scope != "global" {
        // Plan §2.1: a user account is usable by its owner alone. A grant row
        // on one would be an access path the owner never agreed to.
        return Err(anyhow!("only a global account can be shared"));
    }
    for (subject_type, subject_id) in &wanted {
        validate_grant_subject_tx(&tx, &org_id, subject_type, subject_id)?;
    }

    let current: BTreeSet<(String, String)> = grant_keys_tx(&tx, account_id)?.into_iter().collect();
    let removed: Vec<&(String, String)> = current.difference(&wanted).collect();
    let added: Vec<&(String, String)> = wanted.difference(&current).collect();
    for key in &removed {
        tx.execute(
            "DELETE FROM provider_account_grants \
             WHERE account_id = ?1 AND subject_type = ?2 AND subject_id = ?3",
            params![account_id, key.0, key.1],
        )
        .map_err(write_err)?;
        sync_capture::capture_grant(&tx, account_id, &key.0, &key.1)?;
    }
    for key in &added {
        tx.execute(
            "INSERT INTO provider_account_grants (account_id, subject_type, subject_id, granted_by) \
             VALUES (?1, ?2, ?3, ?4)",
            params![account_id, key.0, key.1, granted_by],
        )
        .map_err(write_err)?;
        sync_capture::capture_grant(&tx, account_id, &key.0, &key.1)?;
    }
    if !added.is_empty() || !removed.is_empty() {
        audit_tx(
            &tx,
            Some(granted_by),
            "provider_account.grants_set",
            account_id,
            serde_json::json!({
                "added": added.iter().map(|k| subject_label(k)).collect::<Vec<_>>(),
                "removed": removed.iter().map(|k| subject_label(k)).collect::<Vec<_>>(),
            }),
        )?;
    }
    tx.commit().map_err(write_err)?;
    drop(conn);
    list_grants(db, account_id)
}

fn subject_label(key: &(String, String)) -> String {
    if key.1.is_empty() {
        key.0.clone()
    } else {
        format!("{}:{}", key.0, key.1)
    }
}

/// A grant may only name a subject that EXISTS and belongs to the account's
/// organisation. Two reasons, and the second is why this is not merely tidy:
/// an unknown id would be rendered verbatim by the detail window (Core resolves
/// names, and an unresolvable one falls back to the raw id), and a grant naming
/// somebody outside the org would be an access path the org never granted.
///
/// A group carries no organisation of its own (`user_groups` has no `org_id`),
/// so the boundary for a group grant is enforced where it can be: the effective
/// -grant SQL admits a member only if THEY are in the account's org.
fn validate_grant_subject_tx(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    subject_type: &str,
    subject_id: &str,
) -> Result<()> {
    let known = match subject_type {
        "user" => tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM user_accounts u \
                   JOIN org_memberships m ON m.user_id = u.id \
                   WHERE u.id = ?1 AND m.org_id = ?2)",
                params![subject_id, org_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(read_err)?,
        "group" => tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM user_groups WHERE id = ?1)",
                params![subject_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(read_err)?,
        // 'org' is the account's own organisation, which the account row proves.
        _ => 1,
    };
    if known == 0 {
        return Err(anyhow!(
            "grant subject {subject_type} '{subject_id}' is not a member of this organisation"
        ));
    }
    Ok(())
}

/// The SQL that decides whether a user reaches a GLOBAL account: they must be a
/// member of the account's organisation, and a grant must name them directly, a
/// group they belong to, or the organisation as a whole. Written once because
/// the list and the single-account check must never disagree - a screen that
/// shows an account the runtime then refuses is worse than one that shows
/// nothing.
///
/// The membership requirement is factored OUT of the individual arms on
/// purpose. `user_groups` has no organisation of its own (a group is
/// installation-wide), so a group grant can only be bounded by the org of the
/// person reaching through it; making that the common condition means a user
/// and a group grant cannot end up with different boundaries.
const GRANTED_TO_USER: &str = "EXISTS (SELECT 1 FROM org_memberships m \
         WHERE m.user_id = ?1 AND m.org_id = provider_accounts.org_id) \
   AND EXISTS (SELECT 1 FROM provider_account_grants g \
      WHERE g.account_id = provider_accounts.account_id AND ( \
         (g.subject_type = 'user' AND g.subject_id = ?1) \
      OR (g.subject_type = 'group' AND g.subject_id IN \
            (SELECT group_id FROM group_members WHERE user_id = ?1)) \
      OR g.subject_type = 'org'))";

/// Every account the user may run an agent on IN this organisation: their own
/// `scope='user'` accounts plus the global ones granted to them. An
/// administrator gets no extra reach here - administering an account is not
/// using it.
///
/// The organisation is a parameter rather than a filter the caller applies
/// afterwards, because the same rule has to hold for the runtime resolver,
/// which reaches this with nothing but a user and an engine.
pub fn list_accounts_for_user(
    db: &DbPool,
    org_id: &str,
    user_id: &str,
    engine_id: Option<&str>,
) -> Result<Vec<AccountRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut sql = format!(
        "SELECT {ACCOUNT_COLS} FROM provider_accounts \
         WHERE org_id = ?2 AND (owner_user_id = ?1 OR (scope = 'global' AND {GRANTED_TO_USER}))"
    );
    let mut binds: Vec<String> = vec![user_id.to_string(), org_id.to_string()];
    if let Some(engine_id) = engine_id {
        binds.push(engine_id.to_string());
        sql.push_str(&format!(" AND engine_id = ?{}", binds.len()));
    }
    sql.push_str(" ORDER BY engine_id, display_name, account_id");
    let mut stmt = conn.prepare(&sql).map_err(read_err)?;
    let bind_refs: Vec<&dyn rusqlite::ToSql> =
        binds.iter().map(|b| b as &dyn rusqlite::ToSql).collect();
    let rows = stmt
        .query_map(&bind_refs[..], read_account)
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows)
}

/// Whether this one account is reachable by this user, by the same rule the
/// list uses.
pub fn user_may_use_account(
    db: &DbPool,
    org_id: &str,
    account_id: &str,
    user_id: &str,
) -> Result<bool> {
    let conn = db.read().map_err(read_err)?;
    conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM provider_accounts WHERE account_id = ?3 \
               AND org_id = ?2 \
               AND (owner_user_id = ?1 OR (scope = 'global' AND {GRANTED_TO_USER})))"
        ),
        params![user_id, org_id, account_id],
        |row| row.get::<_, i64>(0),
    )
    .map(|found| found != 0)
    .map_err(read_err)
}

/// The principal's OWN accounts for one engine, and nothing else: `scope='user'`,
/// owned by them, oldest name first.
///
/// This is the `mode="user"` lookup, and the narrowness is the point - a granted
/// global account is deliberately NOT part of the result, because a run that
/// asked for the user's own account must refuse rather than be handed somebody
/// else's subscription. `list_accounts_for_user` is the right query for a UI
/// that shows everything the user may use; this one answers the run.
///
/// `org_id` narrows the search when the principal carries one. It is optional
/// because a run started from a surface with no organisation context is still
/// that user's own run, and the owner column alone already confines the answer
/// to them.
pub fn personal_accounts_for_engine(
    db: &DbPool,
    org_id: Option<&str>,
    user_id: &str,
    engine_id: &str,
) -> Result<Vec<AccountRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut sql = format!(
        "SELECT {ACCOUNT_COLS} FROM provider_accounts \
         WHERE scope = 'user' AND owner_user_id = ?1 AND engine_id = ?2"
    );
    let mut binds: Vec<String> = vec![user_id.to_string(), engine_id.to_string()];
    if let Some(org_id) = org_id {
        binds.push(org_id.to_string());
        sql.push_str(&format!(" AND org_id = ?{}", binds.len()));
    }
    sql.push_str(" ORDER BY display_name, account_id");
    let mut stmt = conn.prepare(&sql).map_err(read_err)?;
    let bind_refs: Vec<&dyn rusqlite::ToSql> =
        binds.iter().map(|b| b as &dyn rusqlite::ToSql).collect();
    let rows = stmt
        .query_map(&bind_refs[..], read_account)
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows)
}

// =============================================================================
// Credentials
// =============================================================================

pub fn credential_summary(db: &DbPool, account_id: &str) -> Result<Option<CredentialSummary>> {
    let conn = db.read().map_err(read_err)?;
    conn.query_row(
        "SELECT account_id, revision, material_sha256, provider_subject, expires_at, \
                refreshed_at, refreshed_by_node \
         FROM provider_account_credentials WHERE account_id = ?1",
        params![account_id],
        |row| {
            Ok(CredentialSummary {
                account_id: row.get(0)?,
                revision: row.get(1)?,
                material_sha256: row.get(2)?,
                provider_subject: row.get(3)?,
                expires_at: row.get(4)?,
                refreshed_at: row.get(5)?,
                refreshed_by_node: row.get(6)?,
            })
        },
    )
    .optional()
    .map_err(read_err)
}

/// `account_id -> (revision, expires_at)` for those of the given accounts that
/// HAVE a credential. An absent key is revision 0 - never logged in - which is
/// what tells the list apart from an account whose login merely expired.
pub fn credential_revisions(
    db: &DbPool,
    account_ids: &[String],
) -> Result<HashMap<String, (i64, Option<String>)>> {
    let conn = db.read().map_err(read_err)?;
    let mut out = HashMap::with_capacity(account_ids.len());
    crate::db::repository::lookup_in_chunks(
        &conn,
        account_ids,
        |placeholders| {
            format!(
                "SELECT account_id, revision, expires_at FROM provider_account_credentials \
                 WHERE account_id IN ({placeholders})"
            )
        },
        |row| {
            out.insert(row.get::<_, String>(0)?, (row.get(1)?, row.get(2)?));
            Ok(())
        },
    )
    .map_err(read_err)?;
    Ok(out)
}

/// Stores a credential claimed to BE `expected_revision`.
///
/// This is the CAS the mesh needs, expressed exactly as the materializer
/// expresses it: a strictly newer revision wins, the same revision with the
/// same material is a replay, and the same revision with DIFFERENT material is
/// a conflict that leaves the row untouched and moves the account to
/// `needs_login`. There is no rule that picks a winner between two writers who
/// both minted revision N, because the one that loses is a token the provider
/// has already rotated.
pub fn set_credential(
    db: &DbPool,
    cipher: &SettingsCipher,
    account_id: &str,
    expected_revision: i64,
    material: &str,
    meta: &CredentialMeta,
) -> Result<CredentialWrite> {
    write_credential(
        db,
        cipher,
        account_id,
        Some(expected_revision),
        material,
        meta,
    )
}

/// Stores a credential this node is minting itself: an administrator entering
/// an API key, or the home node finishing a login. The revision is read and
/// incremented inside the SAME transaction as the write, so two concurrent
/// local writers cannot both mint the same one.
pub fn mint_credential(
    db: &DbPool,
    cipher: &SettingsCipher,
    account_id: &str,
    material: &str,
    meta: &CredentialMeta,
) -> Result<CredentialWrite> {
    write_credential(db, cipher, account_id, None, material, meta)
}

fn write_credential(
    db: &DbPool,
    cipher: &SettingsCipher,
    account_id: &str,
    expected_revision: Option<i64>,
    material: &str,
    meta: &CredentialMeta,
) -> Result<CredentialWrite> {
    if material.trim().is_empty() {
        return Err(anyhow!("credential material is empty"));
    }
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let account: Option<(i64, Option<String>, String)> = tx
        .query_row(
            "SELECT credential_revoked_revision, home_node_id, credential_kind FROM provider_accounts \
             WHERE account_id = ?1",
            params![account_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(read_err)?;
    let Some((revoked_revision, home_node_id, credential_kind)) = account else {
        return Err(anyhow!("provider account '{account_id}' does not exist"));
    };
    // Whether this write is a PLACEMENT of the credential. A local mint (no
    // expected revision) is one, and it homes the account here - even over an
    // existing home when the material is a pasted API key, because that key
    // exists only where an administrator put it and pasting it on another node
    // is the only way such an account can be moved. A provider login is not
    // moved this way: only a sign-in sets its home (`login.rs::adopt_credential`),
    // which is what keeps two rotating nodes from swapping ownership back and
    // forth.
    let placed_here =
        expected_revision.is_none() && (home_node_id.is_none() || credential_kind == "api_key");

    let stored: Option<(i64, String)> = tx
        .query_row(
            "SELECT revision, material_sha256 FROM provider_account_credentials \
             WHERE account_id = ?1",
            params![account_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(read_err)?;
    let local_revision = stored.as_ref().map(|(rev, _)| *rev).unwrap_or(0);
    let sha = sha256_hex(material);
    let same_material = stored
        .as_ref()
        .is_some_and(|(_, stored_sha)| stored_sha == &sha);
    // A revoked revision is spent for good. Minting from the stored revision
    // alone would re-issue a number the fleet has already been told to drop, and
    // every node that saw the revocation would refuse the new credential as
    // covered by it - so a sign-in after a clear starts ABOVE the tombstone.
    let revision = expected_revision.unwrap_or_else(|| local_revision.max(revoked_revision) + 1);
    // Storing the SAME material again is a replay of a decision, not a new one.
    // Bumping the revision for it would make every node that already holds this
    // credential re-fetch and rewrite a file that did not change, and would
    // record a rotation in the audit log that never happened at the provider.
    //
    // The account's STATUS is still settled here. An account that was moved to
    // `needs_login` by a failed identity check is working again the moment its
    // credential is confirmed, and an api_key account whose owner re-pastes the
    // same key would otherwise stay locked out forever - the early return that
    // skipped this was exactly that defect.
    if same_material && (expected_revision.is_none() || revision == local_revision) {
        if placed_here {
            claim_home_tx(&tx, account_id, meta.actor.as_deref())?;
            // This branch writes no material and otherwise captures nothing (the
            // status change below does its own) - but a placement can still have
            // moved the home, and that is a row every peer has to see.
            sync_capture::capture_account(&tx, account_id)?;
        }
        reaffirm_credential_tx(&tx, account_id, &sha, meta)?;
        tx.commit().map_err(write_err)?;
        return Ok(CredentialWrite::Unchanged {
            revision: local_revision,
        });
    }

    // A revision at or below the revocation mark is a credential the fleet was
    // told to stop using. It is refused with the same answer as an older one:
    // nothing is written, and the peer still holding it learns from the account
    // row that it has to purge, not from this write.
    if revision < local_revision || revision <= revoked_revision {
        tx.commit().map_err(write_err)?;
        return Ok(CredentialWrite::Stale {
            revision: local_revision.max(revoked_revision),
        });
    }
    if revision == local_revision {
        set_status_tx(&tx, account_id, "needs_login")?;
        sync_capture::capture_account(&tx, account_id)?;
        // A conflict is the one credential outcome an operator has to act on -
        // two writers minted one revision and the account is now locked out -
        // so it is recorded even though nothing was written.
        audit_tx(
            &tx,
            meta.actor.as_deref(),
            "provider_account.credential_conflict",
            account_id,
            serde_json::json!({
                "revision": local_revision,
                "kept_fingerprint": stored
                    .as_ref()
                    .map(|(_, stored_sha)| credential_fingerprint(stored_sha)),
                "rejected_fingerprint": credential_fingerprint(&sha),
            }),
        )?;
        tx.commit().map_err(write_err)?;
        return Ok(CredentialWrite::Conflict {
            revision: local_revision,
        });
    }

    let material_enc = cipher
        .encrypt_bound(material, &super::credential_context(account_id))
        .map_err(|e| anyhow!("seal credential: {e}"))?;
    tx.execute(
        "INSERT INTO provider_account_credentials \
           (account_id, revision, material_enc, material_sha256, provider_subject, expires_at, \
            refreshed_at, refreshed_by_node) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, strftime('%Y-%m-%dT%H:%M:%SZ','now'), ?7) \
         ON CONFLICT(account_id) DO UPDATE SET \
            revision = excluded.revision, material_enc = excluded.material_enc, \
            material_sha256 = excluded.material_sha256, \
            provider_subject = excluded.provider_subject, expires_at = excluded.expires_at, \
            refreshed_at = excluded.refreshed_at, refreshed_by_node = excluded.refreshed_by_node",
        params![
            account_id,
            revision,
            material_enc,
            sha,
            meta.provider_subject,
            meta.expires_at,
            meta.refreshed_by_node,
        ],
    )
    .map_err(write_err)?;
    if let Some(subject) = meta.provider_subject.as_deref() {
        apply_provider_subject_tx(&tx, account_id, subject)?;
    }
    // A credential with no home is one no node may publish to the others, so
    // leaving it NULL after a mint would replicate nothing at all.
    if placed_here {
        claim_home_tx(&tx, account_id, meta.actor.as_deref())?;
    }
    // A stored credential is what makes an account usable; a disabled one stays
    // disabled, because disabling is an administrator's decision and not a
    // consequence of somebody logging in.
    set_status_tx(&tx, account_id, "active")?;
    sync_capture::capture_account(&tx, account_id)?;
    audit_tx(
        &tx,
        meta.actor.as_deref(),
        "provider_account.credential_set",
        account_id,
        serde_json::json!({
            "revision": revision,
            "fingerprint": credential_fingerprint(&sha),
            // A rotation and a first login look identical afterwards; only the
            // write knows which it was.
            "rotated": stored.is_some(),
            "refreshed_by_node": meta.refreshed_by_node,
            "expires_at": meta.expires_at,
        }),
    )?;
    tx.commit().map_err(write_err)?;
    Ok(CredentialWrite::Applied { revision })
}

/// Settles the account around a credential write that changed no material.
///
/// Two things can still be new: the provider identity the material names (a
/// first login through the CAS path carries one) and the account's status. An
/// account whose stored credential is confirmed is usable, so a `needs_login`
/// left by an earlier refusal is lifted - `disabled` is not, because that is an
/// administrator's decision and no credential event may undo it.
fn reaffirm_credential_tx(
    tx: &rusqlite::Transaction<'_>,
    account_id: &str,
    material_sha256: &str,
    meta: &CredentialMeta,
) -> Result<()> {
    if let Some(subject) = meta.provider_subject.as_deref() {
        apply_provider_subject_tx(tx, account_id, subject)?;
    }
    let status: String = tx
        .query_row(
            "SELECT status FROM provider_accounts WHERE account_id = ?1",
            params![account_id],
            |row| row.get(0),
        )
        .map_err(read_err)?;
    if status == "active" || status == "disabled" {
        return Ok(());
    }
    set_status_tx(tx, account_id, "active")?;
    sync_capture::capture_account(tx, account_id)?;
    // A status an operator's action moved is a decision somebody has to be able
    // to read back, even though no material was written.
    audit_tx(
        tx,
        meta.actor.as_deref(),
        "provider_account.credential_reaffirmed",
        account_id,
        serde_json::json!({
            "previous_status": status,
            "fingerprint": credential_fingerprint(material_sha256),
        }),
    )
}

/// The decrypted material, or `None` when the account has no credential on this
/// node. Decryption is bound to the account id: a ciphertext moved from another
/// account's row fails the AEAD tag instead of decrypting under a borrowed
/// identity.
pub fn credential_material(
    db: &DbPool,
    cipher: &SettingsCipher,
    account_id: &str,
) -> Result<Option<String>> {
    let conn = db.read().map_err(read_err)?;
    let stored: Option<String> = conn
        .query_row(
            "SELECT material_enc FROM provider_account_credentials WHERE account_id = ?1",
            params![account_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(read_err)?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let plain = cipher
        .decrypt_bound(&stored, &super::credential_context(account_id))
        .map_err(|e| anyhow!("open credential: {e}"))?;
    Ok(Some(plain.value))
}

/// Reasons a bridge refused a credential that mean the material could not be
/// tied to THIS account's provider identity.
///
/// The other two (`stale_baseline`, `unsafe_credential_file`) are not identity
/// measurements at all: the first is a sign-in's login home moving under a
/// probe, the second a node that cannot read the account's file. Neither says
/// anything about the credential the store holds, and the account's other nodes
/// keep working.
const IDENTITY_REJECTIONS: &[&str] = &["identity_mismatch", "identity_unverifiable"];

/// Records a credential the bridge refused, and decides whether the account has
/// to be signed in again. Returns whether the account was moved to
/// `needs_login`.
///
/// The two identity reasons are not the same measurement, so they do not carry
/// the same weight:
///
/// * `identity_mismatch` is a comparison that SUCCEEDED and disagreed - the
///   material the account's file now carries names a provider identity, and it
///   is not this account's. One of those is what this account's runs are
///   attributed to, and nobody can tell which except by signing in, so ONE is
///   enough to ask for a new sign-in;
/// * `identity_unverifiable` is a comparison that could not be made the second
///   time: material that named an account was replaced by material that names
///   nobody. Only Codex can produce it - its format is the only one that
///   announces a subject at all - and one of those says nothing about the
///   credential, since the file may simply be caught between two writes, so it
///   takes a SECOND one within a day. That is the shape of a credential that
///   keeps failing rather than of one read mid-write.
pub fn record_credential_rejection(
    db: &DbPool,
    account_id: &str,
    engine_id: &str,
    reason: &str,
    material_sha256: &str,
) -> Result<bool> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let repeated = reason == "identity_mismatch"
        || (IDENTITY_REJECTIONS.contains(&reason)
            && tx
                .query_row(
                    "SELECT COUNT(*) FROM audit_log \
                     WHERE action = 'provider_account.credential_rejected' AND resource = ?1 \
                       AND details LIKE '%\"identity\":true%' \
                       AND timestamp >= datetime('now','-1 day')",
                    params![account_id],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(read_err)?
                > 0);
    audit_tx(
        &tx,
        None,
        "provider_account.credential_rejected",
        account_id,
        serde_json::json!({
            "engine_id": engine_id,
            "reason": reason,
            "identity": IDENTITY_REJECTIONS.contains(&reason),
            "fingerprint": credential_fingerprint(material_sha256),
        }),
    )?;
    if repeated {
        set_status_tx(&tx, account_id, "needs_login")?;
        sync_capture::capture_account(&tx, account_id)?;
    }
    tx.commit().map_err(write_err)?;
    Ok(repeated)
}

/// Removes the credential and leaves the account asking for a new one.
pub fn clear_credential(db: &DbPool, account_id: &str, actor: Option<&str>) -> Result<bool> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let dropped: Option<(i64, String)> = tx
        .query_row(
            "SELECT revision, material_sha256 FROM provider_account_credentials \
             WHERE account_id = ?1",
            params![account_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(read_err)?;
    let removed = tx
        .execute(
            "DELETE FROM provider_account_credentials WHERE account_id = ?1",
            params![account_id],
        )
        .map_err(write_err)?;
    if let Some((revision, sha)) = dropped {
        // The revocation mark is what carries the removal to the nodes holding a
        // copy: they never receive material for a revision at or below it, and
        // they purge what they already have. MAX, never assignment - a clear of
        // an older revision must not lower a mark a later one already raised.
        tx.execute(
            "UPDATE provider_accounts \
             SET credential_revoked_revision = MAX(credential_revoked_revision, ?2), \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') \
             WHERE account_id = ?1",
            params![account_id, revision],
        )
        .map_err(write_err)?;
        set_status_tx(&tx, account_id, "needs_login")?;
        sync_capture::capture_account(&tx, account_id)?;
        audit_tx(
            &tx,
            actor,
            "provider_account.credential_clear",
            account_id,
            serde_json::json!({
                "revision": revision,
                "fingerprint": credential_fingerprint(&sha),
            }),
        )?;
    }
    tx.commit().map_err(write_err)?;
    Ok(removed > 0)
}

// =============================================================================
// Credential exchange between nodes (docs/agent-accounts-technical-design.md
// binding correction 13)
//
// The material never travels through the ledger, whose operation bodies are
// stored and relayed in plaintext by every node on the path. It is sealed for
// one recipient on the mesh instead (`mesh/provider_credentials.rs`), and the
// three questions that decide whether a credential may cross at all are
// answered HERE, where the store is, rather than in the transport:
//
//   1. may that node hold a credential at all (`receives_accounts`);
//   2. is one of the two ends the account's home node - the single refresher;
//   3. is the revision above the account's revocation mark.
// =============================================================================

/// One credential this node is allowed to hand to one peer.
pub struct PublishableCredential {
    pub account_id: String,
    pub revision: i64,
    pub material: String,
    pub material_sha256: String,
    pub provider_subject: Option<String>,
    pub expires_at: Option<String>,
    pub home_node_id: Option<String>,
    pub refreshed_by_node: Option<String>,
}

/// Whether a credential of an account homed at `home_node_id` may pass between
/// `local_node_id` and `peer_node_id`, in either direction.
///
/// Exactly one of the two ends must be the home node, which is what makes
/// rotation single-owner without making a satellite's own rotation unreachable:
/// the home FANS OUT to its satellites, and a satellite whose CLI rotated the
/// token SUBMITS it to the home, which applies the CAS and fans the result out.
/// Two satellites never exchange credentials directly, so they cannot take turns
/// overwriting each other's revision.
///
/// An account with NO home is closed in both directions. That state is reached
/// only by deleting the home node from the registry (`forget_node_tx`), and the
/// honest answer is that an administrator has to name a new home - not that any
/// node may start minting.
pub fn credential_exchange_allowed(
    local_node_id: &str,
    peer_node_id: &str,
    home_node_id: Option<&str>,
) -> bool {
    match home_node_id {
        Some(home) => home == local_node_id || home == peer_node_id,
        None => false,
    }
}

/// Every credential this node may hand to `peer_node_id`, decrypted.
///
/// Empty for a peer the administrator has not put in the account fleet: that
/// flag is the gate, and it is applied here - before the material is read out of
/// the store - rather than only where a bridge would write it.
pub fn publishable_credentials(
    db: &DbPool,
    cipher: &SettingsCipher,
    local_node_id: &str,
    peer_node_id: &str,
) -> Result<Vec<PublishableCredential>> {
    if !receives_accounts(db, peer_node_id)? {
        return Ok(Vec::new());
    }
    struct StoredRow {
        account_id: String,
        revision: i64,
        material_enc: String,
        material_sha256: String,
        provider_subject: Option<String>,
        expires_at: Option<String>,
        refreshed_by_node: Option<String>,
        home_node_id: Option<String>,
        revoked_revision: i64,
    }
    let rows: Vec<StoredRow> = {
        let conn = db.read().map_err(read_err)?;
        let mut stmt = conn
            .prepare(
                "SELECT c.account_id, c.revision, c.material_enc, c.material_sha256, \
                        c.provider_subject, c.expires_at, c.refreshed_by_node, a.home_node_id, \
                        a.credential_revoked_revision \
                 FROM provider_account_credentials c \
                 JOIN provider_accounts a ON a.account_id = c.account_id \
                 ORDER BY c.account_id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(StoredRow {
                    account_id: row.get(0)?,
                    revision: row.get(1)?,
                    material_enc: row.get(2)?,
                    material_sha256: row.get(3)?,
                    provider_subject: row.get(4)?,
                    expires_at: row.get(5)?,
                    refreshed_by_node: row.get(6)?,
                    home_node_id: row.get(7)?,
                    revoked_revision: row.get(8)?,
                })
            })
            .map_err(read_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(read_err)?;
        rows
    };
    let mut out = Vec::new();
    for row in rows {
        if row.revision <= row.revoked_revision {
            continue;
        }
        if !credential_exchange_allowed(local_node_id, peer_node_id, row.home_node_id.as_deref()) {
            continue;
        }
        let material = cipher
            .decrypt_bound(
                &row.material_enc,
                &super::credential_context(&row.account_id),
            )
            .map_err(|e| anyhow!("open credential: {e}"))?
            .value;
        out.push(PublishableCredential {
            account_id: row.account_id,
            revision: row.revision,
            material,
            material_sha256: row.material_sha256,
            provider_subject: row.provider_subject,
            expires_at: row.expires_at,
            home_node_id: row.home_node_id,
            refreshed_by_node: row.refreshed_by_node,
        });
    }
    Ok(out)
}

/// Records a credential a peer offered and this node would not take.
///
/// It is an audit row rather than a log line because every reason is somebody's
/// decision colliding with somebody else's: a node that is not the home trying
/// to rotate, material for a revision an operator revoked, a peer handing a
/// credential to a node that was taken out of the account fleet, or a satellite
/// whose copy trails the home and therefore submits a lower revision than the one
/// the home already holds. None of those is visible in the resulting state -
/// nothing changes - so the refusal IS the record.
///
/// `revision` is what the sender offered; `held_revision` is what this node had
/// when it refused, and is `None` for a refusal decided before the store was
/// consulted. A refusal that DOES change the state (a conflict) is audited by
/// `write_credential` itself, so it never reaches here.
pub fn record_credential_refusal(
    db: &DbPool,
    account_id: &str,
    peer_node_id: &str,
    reason: &str,
    revision: i64,
    held_revision: Option<i64>,
) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    audit_tx(
        &tx,
        None,
        "provider_account.credential_refused",
        account_id,
        serde_json::json!({
            "peer_node_id": peer_node_id,
            "reason": reason,
            "revision": revision,
            "held_revision": held_revision,
        }),
    )?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

/// One local credential copy that must not stay on this node.
pub struct StaleCredential {
    pub account_id: String,
    pub revision: i64,
    /// `revoked` - the fleet cleared this credential; `not_receiving` - this
    /// node is no longer in the account fleet.
    pub reason: &'static str,
}

/// Every credential this node holds that it may no longer hold.
///
/// Two independent reasons, and both are decisions made elsewhere: an operator
/// cleared the credential (the mark travels on the account row), or an
/// administrator took this node out of the account fleet (the flag travels on
/// the runtime-node row). Neither decision can be enforced by refusing to
/// RECEIVE something - the material is already here - so it is enforced by
/// looking at what is here.
pub fn stale_local_credentials(db: &DbPool, node_id: &str) -> Result<Vec<StaleCredential>> {
    let receiving = receives_accounts(db, node_id)?;
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT c.account_id, c.revision, a.credential_revoked_revision \
             FROM provider_account_credentials c \
             JOIN provider_accounts a ON a.account_id = c.account_id \
             ORDER BY c.account_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows
        .into_iter()
        .filter_map(|(account_id, revision, revoked)| {
            let reason = if revision <= revoked {
                "revoked"
            } else if !receiving {
                "not_receiving"
            } else {
                return None;
            };
            Some(StaleCredential {
                account_id,
                revision,
                reason,
            })
        })
        .collect())
}

/// Removes this node's copy of a credential, leaving the account itself alone.
///
/// Node-local and therefore NOT captured: the account row already carries what
/// the fleet has to know (the revocation mark, or the runtime flag), and
/// capturing the removal would replicate one node's purge as everybody's.
pub fn purge_local_credential(
    db: &DbPool,
    account_id: &str,
    node_id: &str,
    reason: &str,
) -> Result<bool> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let removed = tx
        .execute(
            "DELETE FROM provider_account_credentials WHERE account_id = ?1",
            params![account_id],
        )
        .map_err(write_err)?;
    tx.execute(
        "DELETE FROM provider_account_node_state WHERE account_id = ?1 AND node_id = ?2",
        params![account_id, node_id],
    )
    .map_err(write_err)?;
    if removed > 0 {
        audit_tx(
            &tx,
            None,
            "provider_account.credential_purged",
            account_id,
            serde_json::json!({ "node_id": node_id, "reason": reason }),
        )?;
    }
    tx.commit().map_err(write_err)?;
    Ok(removed > 0)
}

/// Moves the account's status, except out of `disabled`: that one is an
/// administrator's decision and no credential event may undo it.
fn set_status_tx(tx: &rusqlite::Transaction<'_>, account_id: &str, status: &str) -> Result<()> {
    tx.execute(
        "UPDATE provider_accounts SET status = ?2, \
           updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') \
         WHERE account_id = ?1 AND status <> 'disabled'",
        params![account_id, status],
    )
    .map_err(write_err)?;
    Ok(())
}

// =============================================================================
// Sessions (runtime state, never replicated)
// =============================================================================

pub fn list_sessions(db: &DbPool, account_id: &str) -> Result<Vec<SessionRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT account_id, session_id, user_id, agent_id, workspace_id, node_id, \
                    vendor_session_id, started_at, last_used_at \
             FROM provider_account_sessions WHERE account_id = ?1 ORDER BY started_at, session_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![account_id], |row| {
            Ok(SessionRecord {
                account_id: row.get(0)?,
                session_id: row.get(1)?,
                user_id: row.get(2)?,
                agent_id: row.get(3)?,
                workspace_id: row.get(4)?,
                node_id: row.get(5)?,
                vendor_session_id: row.get(6)?,
                started_at: row.get(7)?,
                last_used_at: row.get(8)?,
            })
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows)
}

/// `account_id -> open sessions` for the accounts asked about. Only accounts
/// with at least one session appear.
pub fn session_counts(db: &DbPool, account_ids: &[String]) -> Result<HashMap<String, u32>> {
    let conn = db.read().map_err(read_err)?;
    count_by_account(
        &conn,
        account_ids,
        "SELECT account_id, COUNT(*) FROM provider_account_sessions",
    )
}

/// `account_id -> distinct people with an open session` for the accounts asked
/// about. Only accounts with at least one session appear.
pub fn session_user_counts(db: &DbPool, account_ids: &[String]) -> Result<HashMap<String, u32>> {
    let conn = db.read().map_err(read_err)?;
    count_by_account(
        &conn,
        account_ids,
        "SELECT account_id, COUNT(DISTINCT user_id) FROM provider_account_sessions",
    )
}

/// When each account was last USED by this one user, which is what their own
/// account list shows. Accounts they never ran are absent rather than zero.
pub fn last_used_by_user(db: &DbPool, user_id: &str) -> Result<HashMap<String, String>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT account_id, MAX(last_used_at) FROM provider_account_sessions \
             WHERE user_id = ?1 AND last_used_at IS NOT NULL GROUP BY account_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![user_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows.into_iter().collect())
}

/// Records or refreshes a session.
///
/// A provider conversation is driven by ONE session, which is what the table's
/// partial unique index on `vendor_session_id` says and what the caller's
/// decision to resume a conversation means. The row a conversation was recorded
/// under before is therefore cleared here: `cli_instances` deletes a session's
/// row when its CLI closes, so a row naming another session for this
/// conversation is a leftover of a process that is gone, and leaving it would
/// make the index refuse the LIVE session - the account would stop listing a
/// conversation that is running on it.
///
/// An EMPTY vendor id is not a conversation, so it is stored as absent and
/// never clears another row: two sessions that have each opened no conversation
/// carry the same empty string, and treating it as this session's binding would
/// have the second one delete the first - a live session silently dropped from
/// the account's list - for a conversation neither of them has.
pub fn upsert_session(db: &DbPool, session: &SessionRecord) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let vendor_session_id = session
        .vendor_session_id
        .as_deref()
        .filter(|vendor_session_id| !vendor_session_id.trim().is_empty());
    if let Some(vendor_session_id) = vendor_session_id {
        // Only a real vendor id reaches this DELETE, so an empty one can never
        // clear a row - including a row another session recorded with an empty
        // id of its own.
        tx.execute(
            "DELETE FROM provider_account_sessions \
              WHERE vendor_session_id = ?1 AND NOT (account_id = ?2 AND session_id = ?3)",
            params![vendor_session_id, session.account_id, session.session_id],
        )
        .map_err(write_err)?;
    }
    tx.execute(
        "INSERT INTO provider_account_sessions \
           (account_id, session_id, user_id, agent_id, workspace_id, node_id, vendor_session_id, \
            last_used_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(account_id, session_id) DO UPDATE SET \
            vendor_session_id = excluded.vendor_session_id, \
            last_used_at = excluded.last_used_at",
        params![
            session.account_id,
            session.session_id,
            session.user_id,
            session.agent_id,
            session.workspace_id,
            session.node_id,
            vendor_session_id,
            session.last_used_at,
        ],
    )
    .map_err(write_err)?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

/// Forgets one session. Returns the node it ran on, so the caller knows where
/// to close it, and `None` when there was no such session on this account.
///
/// The row is runtime state, not history: A03 lists what is OPEN, and a closed
/// session that stayed in the list would be an invitation to close it again.
pub fn delete_session(db: &DbPool, account_id: &str, session_id: &str) -> Result<Option<String>> {
    let conn = db.write().map_err(write_err)?;
    let node_id: Option<String> = conn
        .query_row(
            "DELETE FROM provider_account_sessions WHERE account_id = ?1 AND session_id = ?2 \
             RETURNING node_id",
            params![account_id, session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(write_err)?;
    Ok(node_id)
}

// =============================================================================
// Per-node state (node-local, never replicated)
// =============================================================================

/// What THIS installation did with one account on one node, or `None` when it
/// has never touched it.
pub fn node_state(db: &DbPool, account_id: &str, node_id: &str) -> Result<Option<NodeStateRecord>> {
    let conn = db.read().map_err(read_err)?;
    conn.query_row(
        "SELECT account_id, node_id, applied_revision, runtime_state, last_error, updated_at \
         FROM provider_account_node_state WHERE account_id = ?1 AND node_id = ?2",
        params![account_id, node_id],
        |row| {
            Ok(NodeStateRecord {
                account_id: row.get(0)?,
                node_id: row.get(1)?,
                applied_revision: row.get(2)?,
                runtime_state: row.get(3)?,
                last_error: row.get(4)?,
                updated_at: row.get(5)?,
            })
        },
    )
    .optional()
    .map_err(read_err)
}

/// `account_id -> the nodes that hold its credential`, for the accounts asked
/// about. Same rule as `materialized_account_counts`: a node that merely
/// received the row through the ledger is not "using" the account until it has
/// written the credential out.
pub fn materialized_nodes(
    db: &DbPool,
    account_ids: &[String],
) -> Result<HashMap<String, Vec<String>>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if account_ids.is_empty() {
        return Ok(out);
    }
    let conn = db.read().map_err(read_err)?;
    let placeholders = vec!["?"; account_ids.len()].join(",");
    let mut stmt = conn
        .prepare(&format!(
            "SELECT account_id, node_id FROM provider_account_node_state \
             WHERE applied_revision > 0 AND runtime_state = 'ready' \
               AND account_id IN ({placeholders}) ORDER BY account_id, node_id"
        ))
        .map_err(read_err)?;
    let bound: Vec<&dyn rusqlite::ToSql> = account_ids
        .iter()
        .map(|id| id as &dyn rusqlite::ToSql)
        .collect();
    let rows = stmt
        .query_map(bound.as_slice(), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    for (account_id, node_id) in rows {
        out.entry(account_id).or_default().push(node_id);
    }
    Ok(out)
}

pub fn list_node_states(db: &DbPool, account_id: &str) -> Result<Vec<NodeStateRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT account_id, node_id, applied_revision, runtime_state, last_error, updated_at \
             FROM provider_account_node_state WHERE account_id = ?1 ORDER BY node_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map(params![account_id], |row| {
            Ok(NodeStateRecord {
                account_id: row.get(0)?,
                node_id: row.get(1)?,
                applied_revision: row.get(2)?,
                runtime_state: row.get(3)?,
                last_error: row.get(4)?,
                updated_at: row.get(5)?,
            })
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows)
}

/// `node_id -> how many accounts that node has actually materialized`, which is
/// the number the node matrix shows. An account that is merely REPLICATED to a
/// node is not counted: the row exists there with `applied_revision = 0` until
/// the node writes the credential out, and counting it would promise a login
/// that would fail.
pub fn materialized_account_counts(db: &DbPool) -> Result<HashMap<String, u32>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT node_id, COUNT(*) FROM provider_account_node_state \
             WHERE applied_revision > 0 AND runtime_state = 'ready' GROUP BY node_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    Ok(rows
        .into_iter()
        .map(|(node_id, count)| (node_id, u32::try_from(count).unwrap_or(u32::MAX)))
        .collect())
}

pub fn set_node_state(
    db: &DbPool,
    account_id: &str,
    node_id: &str,
    applied_revision: i64,
    runtime_state: &str,
    last_error: Option<&str>,
) -> Result<()> {
    if !RUNTIME_STATES.contains(&runtime_state) {
        return Err(anyhow!("runtime_state must be one of {RUNTIME_STATES:?}"));
    }
    let conn = db.write().map_err(write_err)?;
    conn.execute(
        "INSERT INTO provider_account_node_state \
           (account_id, node_id, applied_revision, runtime_state, last_error) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(account_id, node_id) DO UPDATE SET \
            applied_revision = excluded.applied_revision, \
            runtime_state = excluded.runtime_state, last_error = excluded.last_error, \
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')",
        params![
            account_id,
            node_id,
            applied_revision,
            runtime_state,
            last_error
        ],
    )
    .map_err(write_err)?;
    Ok(())
}

/// Records that this node could not apply the account's credential, WITHOUT
/// moving the revision it already holds.
///
/// The revision is a claim about what this node was given, and a failure gives
/// it nothing new. Writing a 0 here - which is what the error paths used to do -
/// made the node look like one that had never held the credential, so the next
/// rotation claimed revision 1 against a store already past it: a CAS conflict
/// that moved the whole shared account to `needs_login` for a transient error.
pub fn set_node_error(db: &DbPool, account_id: &str, node_id: &str, detail: &str) -> Result<()> {
    let conn = db.write().map_err(write_err)?;
    conn.execute(
        "INSERT INTO provider_account_node_state \
           (account_id, node_id, applied_revision, runtime_state, last_error) \
         VALUES (?1, ?2, 0, 'error', ?3) \
         ON CONFLICT(account_id, node_id) DO UPDATE SET \
            runtime_state = 'error', last_error = excluded.last_error, \
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')",
        params![account_id, node_id, detail],
    )
    .map_err(write_err)?;
    Ok(())
}

// =============================================================================
// Agent runtime nodes and engines
// =============================================================================

pub fn list_runtime_nodes(db: &DbPool) -> Result<Vec<RuntimeNodeRecord>> {
    let conn = db.read().map_err(read_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT node_id, receives_accounts, updated_by, updated_at FROM agent_runtime_nodes \
             ORDER BY node_id",
        )
        .map_err(read_err)?;
    let mut nodes = stmt
        .query_map([], |row| {
            Ok(RuntimeNodeRecord {
                node_id: row.get(0)?,
                receives_accounts: row.get::<_, i64>(1)? != 0,
                updated_by: row.get(2)?,
                updated_at: row.get(3)?,
                engines: Vec::new(),
            })
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    drop(stmt);

    let mut stmt = conn
        .prepare(
            "SELECT node_id, engine_id, install_state, version, installed_at, last_error \
             FROM agent_runtime_engines ORDER BY node_id, engine_id",
        )
        .map_err(read_err)?;
    let engines = stmt
        .query_map([], |row| {
            Ok(RuntimeEngineRecord {
                node_id: row.get(0)?,
                engine_id: row.get(1)?,
                install_state: row.get(2)?,
                version: row.get(3)?,
                installed_at: row.get(4)?,
                last_error: row.get(5)?,
            })
        })
        .map_err(read_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(read_err)?;
    for engine in engines {
        if let Some(node) = nodes.iter_mut().find(|n| n.node_id == engine.node_id) {
            node.engines.push(engine);
        }
    }
    Ok(nodes)
}

/// Flips whether a node may hold account credentials. The row is created on
/// first use: a node is in this table because somebody made a decision about
/// it, not because it exists.
///
/// Turning the flag OFF on a node that carries nothing else removes the row
/// instead of storing a `false`. The table's only job is to record decisions,
/// and "no decision" and "decided no" mean the same thing to every reader of
/// it - keeping the row would replicate a fact that never changes anything and
/// would make the node matrix grow one permanent line per node ever toggled.
///
/// Turning it off is REFUSED while the node is some account's home. The flag is
/// a gate: the node stops holding credentials, and its copy is purged on the
/// next reconcile - which on the home node is the copy every other node's is
/// fanned out FROM. The account would be left with a credential nobody may
/// publish and, for the accounts whose material exists only there, with none at
/// all. Signing the account in on another node moves the home, and that is the
/// operation this refusal points at.
pub fn set_receives_accounts(
    db: &DbPool,
    node_id: &str,
    enabled: bool,
    updated_by: Option<&str>,
) -> Result<()> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    if !enabled {
        let homed: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM provider_accounts WHERE home_node_id = ?1",
                params![node_id],
                |row| row.get(0),
            )
            .map_err(read_err)?;
        if homed > 0 {
            // The remedy names the operation the kind actually has. Sending an
            // administrator to a sign-in for a pasted key - or to a key paste for
            // a subscription - is a dead end, and this refusal is the ONLY thing
            // standing between them and taking the node out of the fleet.
            let keys: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM provider_accounts \
                     WHERE home_node_id = ?1 AND credential_kind = 'api_key'",
                    params![node_id],
                    |row| row.get(0),
                )
                .map_err(read_err)?;
            let mut ways = Vec::new();
            if homed > keys {
                ways.push("sign those accounts in");
            }
            if keys > 0 {
                ways.push("paste their API key");
            }
            let remedy = ways.join(", or ");
            return Err(anyhow!(
                "node '{node_id}' is the home of {homed} agent account(s); {remedy} on another node \
                 before taking it out of the account fleet"
            ));
        }
    }
    let has_engines: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM agent_runtime_engines WHERE node_id = ?1)",
            params![node_id],
            |row| row.get::<_, i64>(0),
        )
        .map(|found| found != 0)
        .map_err(read_err)?;
    if !enabled && !has_engines {
        tx.execute(
            "DELETE FROM agent_runtime_nodes WHERE node_id = ?1",
            params![node_id],
        )
        .map_err(write_err)?;
    } else {
        tx.execute(
            "INSERT INTO agent_runtime_nodes (node_id, receives_accounts, updated_by) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(node_id) DO UPDATE SET receives_accounts = excluded.receives_accounts, \
                updated_by = excluded.updated_by, \
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')",
            params![node_id, i64::from(enabled), updated_by],
        )
        .map_err(write_err)?;
    }
    sync_capture::capture_runtime_node(&tx, node_id)?;
    audit_tx(
        &tx,
        updated_by,
        "agent_runtime.receives_accounts",
        node_id,
        serde_json::json!({ "enabled": enabled }),
    )?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

/// Whether a node is allowed to hold account credentials at all.
///
/// A node with no row has had no decision made about it, and the column's
/// default is the same answer: no. This is a gate, so the missing row and a
/// stored `false` must read identically - anything else would make "never
/// configured" a way past the check.
pub fn receives_accounts(db: &DbPool, node_id: &str) -> Result<bool> {
    let conn = db.read().map_err(read_err)?;
    let enabled: Option<i64> = conn
        .query_row(
            "SELECT receives_accounts FROM agent_runtime_nodes WHERE node_id = ?1",
            params![node_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(read_err)?;
    Ok(enabled.unwrap_or(0) != 0)
}

/// What one engine looks like on one node, or `None` when nobody installed it
/// there. A missing row and `install_state = 'absent'` mean the same thing to
/// every caller, which is why an uninstall removes the row instead of storing
/// the absence.
pub fn engine_state(
    db: &DbPool,
    node_id: &str,
    engine_id: &str,
) -> Result<Option<RuntimeEngineRecord>> {
    let conn = db.read().map_err(read_err)?;
    conn.query_row(
        "SELECT node_id, engine_id, install_state, version, installed_at, last_error \
         FROM agent_runtime_engines WHERE node_id = ?1 AND engine_id = ?2",
        params![node_id, engine_id],
        |row| {
            Ok(RuntimeEngineRecord {
                node_id: row.get(0)?,
                engine_id: row.get(1)?,
                install_state: row.get(2)?,
                version: row.get(3)?,
                installed_at: row.get(4)?,
                last_error: row.get(5)?,
            })
        },
    )
    .optional()
    .map_err(read_err)
}

/// Forgets an engine on THIS node. Same argument as `set_engine_state`: only a
/// node may report its own installations, so the node is not a parameter.
///
/// `actor` is the administrator who asked for it, and it is audited for the same
/// reason `set_receives_accounts` is: taking an engine off a node stops every
/// account that was running on it, which is an operator decision somebody has to
/// be able to read back.
pub fn clear_engine_state(db: &DbPool, engine_id: &str, actor: Option<&str>) -> Result<bool> {
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let node_id = local_node_id_tx(&tx)?
        .ok_or_else(|| anyhow!("this installation has no node identity yet"))?;
    let removed = tx
        .execute(
            "DELETE FROM agent_runtime_engines WHERE node_id = ?1 AND engine_id = ?2",
            params![node_id.as_str(), engine_id],
        )
        .map_err(write_err)?;
    if removed > 0 {
        sync_capture::capture_runtime_engine(&tx, &node_id, engine_id)?;
    }
    audit_tx(
        &tx,
        actor,
        "agent_runtime.engine_uninstall",
        &node_id,
        serde_json::json!({ "engine_id": engine_id, "removed": removed > 0 }),
    )?;
    tx.commit().map_err(write_err)?;
    Ok(removed > 0)
}

/// Records what one engine looks like on THIS node. The runtime node row is
/// created alongside, because the engine row's FK needs it and a node that has
/// an engine installed is by definition a node somebody set up.
///
/// The node is not a parameter: an engine row is a measurement, and a node can
/// only measure itself. Letting a caller name the node would let this
/// installation assert an install state for a peer, which the materializer on
/// that peer then refuses - the row would exist here and nowhere else.
///
/// `actor` is the administrator whose request produced the measurement, `None`
/// when nobody asked (a node reporting its own state). It is audited: an install
/// puts a vendor CLI on a machine, which is exactly the kind of change an
/// operator has to be able to attribute afterwards.
pub fn set_engine_state(
    db: &DbPool,
    engine_id: &str,
    install_state: &str,
    version: Option<&str>,
    last_error: Option<&str>,
    actor: Option<&str>,
) -> Result<()> {
    if super::engine(engine_id).is_none() {
        return Err(anyhow!("unknown agent engine '{engine_id}'"));
    }
    if !INSTALL_STATES.contains(&install_state) {
        return Err(anyhow!("install_state must be one of {INSTALL_STATES:?}"));
    }
    let mut conn = db.write().map_err(write_err)?;
    let tx = conn.transaction().map_err(write_err)?;
    let node_id = local_node_id_tx(&tx)?
        .ok_or_else(|| anyhow!("this installation has no node identity yet"))?;
    let node_id = node_id.as_str();
    let created = tx
        .execute(
            "INSERT OR IGNORE INTO agent_runtime_nodes (node_id) VALUES (?1)",
            params![node_id],
        )
        .map_err(write_err)?;
    tx.execute(
        "INSERT INTO agent_runtime_engines \
           (node_id, engine_id, install_state, version, installed_at, last_error) \
         VALUES (?1, ?2, ?3, ?4, \
           CASE WHEN ?3 = 'installed' THEN strftime('%Y-%m-%dT%H:%M:%SZ','now') END, ?5) \
         ON CONFLICT(node_id, engine_id) DO UPDATE SET \
            install_state = excluded.install_state, version = excluded.version, \
            installed_at = COALESCE(excluded.installed_at, agent_runtime_engines.installed_at), \
            last_error = excluded.last_error",
        params![node_id, engine_id, install_state, version, last_error],
    )
    .map_err(write_err)?;
    if created > 0 {
        sync_capture::capture_runtime_node(&tx, node_id)?;
    }
    sync_capture::capture_runtime_engine(&tx, node_id, engine_id)?;
    audit_tx(
        &tx,
        actor,
        "agent_runtime.engine_install",
        node_id,
        serde_json::json!({
            "engine_id": engine_id,
            "install_state": install_state,
            "version": version,
            "last_error": last_error,
        }),
    )?;
    tx.commit().map_err(write_err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool() -> DbPool {
        crate::db::init(std::path::Path::new(":memory:")).expect("db")
    }

    fn cipher() -> SettingsCipher {
        SettingsCipher::new(&[7u8; 32])
    }

    const ORG: &str = crate::services::org::DEFAULT_ORG_ID;
    const OTHER_ORG: &str = "org-other";

    fn seed_org(db: &DbPool, org_id: &str) {
        db.write()
            .expect("db")
            .execute(
                "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
                 VALUES (?1, ?1, ?1, datetime('now'))",
                params![org_id],
            )
            .expect("seed org");
    }

    fn seed_user(db: &DbPool, user_id: &str) {
        seed_user_in_org(db, user_id, ORG);
    }

    fn seed_user_in_org(db: &DbPool, user_id: &str, org_id: &str) {
        let conn = db.write().expect("db");
        conn.execute(
            "INSERT OR IGNORE INTO user_accounts \
               (id, username, password_hash, display_name, is_active, is_admin, role) \
             VALUES (?1, ?1, 'x', ?1, 1, 0, 'user')",
            params![user_id],
        )
        .expect("seed user");
        conn.execute(
            "INSERT OR IGNORE INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
             VALUES (?2, ?1, 'role-org-viewer', datetime('now'), 'test')",
            params![user_id, org_id],
        )
        .expect("seed membership");
    }

    fn seed_group(db: &DbPool, group_id: &str, members: &[&str]) {
        let conn = db.write().expect("db");
        conn.execute(
            "INSERT OR IGNORE INTO user_groups (id, name) VALUES (?1, ?1)",
            params![group_id],
        )
        .expect("seed group");
        for member in members {
            conn.execute(
                "INSERT OR IGNORE INTO group_members (group_id, user_id) VALUES (?1, ?2)",
                params![group_id, member],
            )
            .expect("seed membership");
        }
    }

    fn global_account(db: &DbPool, account_id: &str) -> AccountRecord {
        global_account_of_kind(db, account_id, "api_key")
    }

    fn global_account_of_kind(db: &DbPool, account_id: &str, kind: &str) -> AccountRecord {
        create_account(
            db,
            &NewAccount {
                account_id: account_id.to_string(),
                org_id: ORG.into(),
                engine_id: "claude-code".into(),
                display_name: format!("Account {account_id}"),
                scope: "global".into(),
                owner_user_id: None,
                credential_kind: kind.into(),
                created_by: "admin".into(),
            },
        )
        .expect("create account")
    }

    fn grant(subject_type: &str, subject_id: &str) -> GrantInput {
        GrantInput {
            subject_type: subject_type.into(),
            subject_id: subject_id.into(),
        }
    }

    fn ids(accounts: &[AccountRecord]) -> Vec<&str> {
        accounts.iter().map(|a| a.account_id.as_str()).collect()
    }

    /// Two organisations, one installation: a grant is bounded by the org of
    /// the account, and a group - which has no organisation of its own - does
    /// not carry access across that line.
    #[test]
    fn a_grant_never_reaches_across_organisations() {
        let db = pool();
        seed_org(&db, OTHER_ORG);
        seed_user(&db, "alice");
        seed_user_in_org(&db, "mallory", OTHER_ORG);
        // One group with a member from each organisation - the case a group
        // grant would leak through if membership were not checked.
        seed_group(&db, "platform", &["alice", "mallory"]);
        global_account(&db, "shared");
        set_grants(&db, "shared", &[grant("group", "platform")], "admin").unwrap();

        assert_eq!(
            ids(&list_accounts_for_user(&db, ORG, "alice", None).unwrap()),
            vec!["shared"]
        );
        assert!(
            list_accounts_for_user(&db, OTHER_ORG, "mallory", None)
                .unwrap()
                .is_empty(),
            "the other org's member shares a group, not an account"
        );
        assert!(!user_may_use_account(&db, ORG, "shared", "mallory").unwrap());
        assert!(
            !user_may_use_account(&db, OTHER_ORG, "shared", "alice").unwrap(),
            "asking in the wrong organisation is not a way to reach the account"
        );
    }

    /// The ciphertext is bound to the account it was written for: moved onto
    /// another account's row it fails the AEAD tag instead of decrypting.
    #[test]
    fn a_credential_moved_to_another_account_does_not_decrypt() {
        let db = pool();
        let cipher = cipher();
        global_account(&db, "account-a");
        global_account(&db, "account-b");
        mint_credential(
            &db,
            &cipher,
            "account-a",
            "secret-of-a",
            &CredentialMeta::default(),
        )
        .unwrap();

        let stolen: String = db
            .read()
            .unwrap()
            .query_row(
                "SELECT material_enc FROM provider_account_credentials WHERE account_id = 'account-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO provider_account_credentials \
                   (account_id, revision, material_enc, material_sha256, refreshed_at) \
                 VALUES ('account-b', 1, ?1, 'copied', 'now')",
                params![stolen],
            )
            .unwrap();

        assert_eq!(
            credential_material(&db, &cipher, "account-a")
                .unwrap()
                .unwrap(),
            "secret-of-a"
        );
        let error = credential_material(&db, &cipher, "account-b")
            .expect_err("a relocated ciphertext must not open");
        assert!(error.to_string().contains("open credential"), "{error}");
    }
}
