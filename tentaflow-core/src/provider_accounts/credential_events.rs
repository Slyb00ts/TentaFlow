// ===== File: provider_accounts/credential_events.rs - what Core does when a bridge's credential moves =====
//
// A bridge publishes two events about the account's canonical credential and
// nothing else about it: `credential_changed {engine, sha256}` when the
// account's own file moved to material that passed every gate, and
// `credential_rejected {engine, reason, sha256}` when what it holds is not
// usable. The material is never on either event - the bridge holds it, Core
// asks for it over the authenticated loopback channel it already uses for
// everything else.
//
// Until now both were logged and forgotten, which meant a Codex refresh token
// rotated on one node stayed on that node's disk: the store still held the
// token the provider had already retired, and every other node materialized it.
// This module is what makes the store follow the rotation.
//
// The write is a revision CAS, not a plain update. A node that adopts a
// rotation is claiming "the credential after the one I was given", and if
// somebody else already claimed that revision with different material, the
// conflict is real: two live tokens exist, one of them is already dead at the
// provider, and picking one would burn the other. The account goes to
// `needs_login` instead.

use std::sync::Arc;

use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::provider_accounts::{repository as store, CredentialMeta, CredentialWrite};
use crate::services::agent_runtime;

/// The two entry points every session-watching loop calls, with nothing but
/// what the event carried.
///
/// The node context is resolved here rather than threaded through every poll
/// loop: an event is about an ACCOUNT, and the loops that observe one (the
/// delegation node, the `/v1` chat path) have a service row and a user, not a
/// cipher and a node identity. A process that has not published its node state
/// yet is not an error - it cannot have a running bridge either.
pub async fn observed_change(account_id: &str, engine_id: &str, sha256: &str) {
    let Some(state) = crate::code_studio::remote_proxy::node_state() else {
        return;
    };
    credential_changed(
        &state.db,
        &state.settings_cipher,
        state.local_node_id.as_ref(),
        account_id,
        engine_id,
        sha256,
    )
    .await;
}

pub fn observed_rejection(account_id: &str, engine_id: &str, reason: &str, sha256: &str) {
    let Some(state) = crate::code_studio::remote_proxy::node_state() else {
        return;
    };
    credential_rejected(&state.db, account_id, engine_id, reason, sha256);
}

/// Adopts a credential the bridge of `account_id` just published.
///
/// `sha256` is what the bridge says it now holds; the material is fetched only
/// when the store does not already have that digest, so the ordinary case (a
/// node reacting to its own write) costs one comparison.
pub async fn credential_changed(
    db: &DbPool,
    cipher: &Arc<SettingsCipher>,
    node_id: &str,
    account_id: &str,
    engine_id: &str,
    sha256: &str,
) {
    if let Err(error) = adopt(db, cipher, node_id, account_id, sha256).await {
        // A rotation this node could not store is not a failed turn: the CLI
        // is working with the token it just refreshed. What it IS is a node
        // whose store now lags, which is why it is a warning and why the
        // account's node state records it.
        tracing::warn!(
            %account_id,
            engine = %engine_id,
            error = %format!("{error:#}"),
            "a rotated provider credential was not adopted into the account store"
        );
        // The revision this node already holds is NOT reset: it is still
        // running on that credential, and claiming to hold nothing would make
        // the next rotation mint a revision the store already has - a CAS
        // conflict that moves the whole shared account to `needs_login`.
        let _ = store::set_node_error(db, account_id, node_id, &format!("{error:#}"));
    }
}

async fn adopt(
    db: &DbPool,
    cipher: &Arc<SettingsCipher>,
    node_id: &str,
    account_id: &str,
    sha256: &str,
) -> anyhow::Result<()> {
    if store::get_account(db, account_id)?.is_none() {
        // The bridge belongs to a `services`-era account that has no row in the
        // registry yet. Nothing to update, and inventing a row here would mint
        // an account nobody created.
        return Ok(());
    }
    let stored = store::credential_summary(db, account_id)?;
    if stored
        .as_ref()
        .is_some_and(|row| row.material_sha256 == sha256)
    {
        return Ok(());
    }
    let Some(bridge) = agent_runtime::running_bridge(account_id).await else {
        anyhow::bail!("the bridge that published it is no longer running");
    };
    let (material, published_sha, identity) = agent_runtime::read_bridge_credential(&bridge)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the bridge holds no credential for this account"))?;
    if published_sha != sha256 {
        anyhow::bail!("the bridge moved on to a different credential while this one was read");
    }
    // The revision this rotation follows. It is the STORE's revision, because
    // that is the one the CAS is against: the bridge rotated the credential
    // this node is running on, and the next number after the one the store
    // holds is what that rotation is.
    //
    // The node's own applied revision is only a floor. Using it as the base
    // instead (which is what this did) meant that one failed adoption - which
    // records no revision at all - made the NEXT rotation claim revision 1
    // against a store already past it: a conflict, and `needs_login` for every
    // user of a shared account, over a transient error.
    let base = stored.as_ref().map(|row| row.revision).unwrap_or(0).max(
        store::node_state(db, account_id, node_id)?
            .map(|row| row.applied_revision)
            .unwrap_or(0),
    );
    let meta = CredentialMeta {
        provider_subject: identity,
        expires_at: None,
        refreshed_by_node: Some(node_id.to_string()),
        // Nobody asked for this write: the provider rotated a token while a
        // session was running, and the audit row says so by naming no actor.
        actor: None,
    };
    match store::set_credential(db, cipher, account_id, base + 1, &material, &meta)? {
        CredentialWrite::Applied { revision } | CredentialWrite::Unchanged { revision } => {
            store::set_node_state(db, account_id, node_id, revision, "ready", None)?;
            // The provider rotated the token while a session was running, so
            // every node still holding the previous one is now working with a
            // credential the provider has retired. On the home node this is the
            // fan-out; on a satellite it is the submission the home node applies
            // the CAS to - both are the same frame, aimed at the peers the store
            // says may have it.
            super::credential_sync::publish_to_fleet();
            Ok(())
        }
        CredentialWrite::Conflict { revision } => anyhow::bail!(
            "revision {revision} was already minted with different material elsewhere"
        ),
        CredentialWrite::Stale { revision } => {
            anyhow::bail!("the store is already at revision {revision}")
        }
    }
}

/// Records a credential the bridge refused to use.
///
/// Two of the four reasons say nothing about the account's stored credential.
/// `stale_baseline` is about a sign-in's own login home moving under a probe,
/// and `unsafe_credential_file` is one node finding the account's file
/// unreadable - a link, a FIFO, an oversized file. Both leave the store's
/// credential intact and other nodes working. The other two mean the material
/// could not be tied to this account's provider identity, and a repeat of one
/// of those is the shape of an account whose stored credential no longer
/// matches what the CLI is producing - the GUI has to say "sign in again"
/// rather than keep showing an active account that fails every turn.
pub fn credential_rejected(
    db: &DbPool,
    account_id: &str,
    engine_id: &str,
    reason: &str,
    sha256: &str,
) {
    if store::get_account(db, account_id)
        .map(|account| account.is_none())
        .unwrap_or(true)
    {
        return;
    }
    match store::record_credential_rejection(db, account_id, engine_id, reason, sha256) {
        Ok(flagged) => tracing::warn!(
            %account_id,
            engine = %engine_id,
            %reason,
            credential_sha256 = %sha256,
            needs_login = flagged,
            "the bridge refused the account's credential"
        ),
        Err(error) => tracing::warn!(
            %account_id,
            %reason,
            error = %format!("{error:#}"),
            "a refused credential could not be recorded"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_accounts::NewAccount;

    /// A bridge holding `material`, addressed on loopback exactly as a real one
    /// is, and registered as the running bridge of `account_id`.
    async fn bridge_holding(account_id: &str, material: &str, identity: &str) {
        let handle = agent_runtime::testing::fake_bridge(
            account_id,
            "codex",
            vec![(
                "/account/credential",
                200,
                serde_json::json!({
                    "present": true,
                    "engine": "codex",
                    "sha256": digest(material),
                    "identity": identity,
                    "material": material,
                })
                .to_string(),
            )],
        )
        .await;
        agent_runtime::testing::register(account_id, handle);
    }

    fn digest(material: &str) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(material.as_bytes()))
    }

    fn account(db: &DbPool, account_id: &str) {
        store::create_account(
            db,
            &NewAccount {
                account_id: account_id.to_string(),
                org_id: crate::services::org::DEFAULT_ORG_ID.to_string(),
                engine_id: "codex".to_string(),
                display_name: account_id.to_string(),
                scope: "global".to_string(),
                owner_user_id: None,
                credential_kind: "provider_login".to_string(),
                created_by: "admin".to_string(),
            },
        )
        .expect("account");
    }

    /// A bridge that moved on between the event and the read is not adopted:
    /// storing what it holds NOW under the digest the event named would file
    /// material the store never verified.
    #[tokio::test]
    async fn a_credential_that_moved_since_the_event_is_not_adopted() {
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("db");
        let cipher = Arc::new(SettingsCipher::new(&[8u8; 32]));
        account(&db, "acc-race");
        store::mint_credential(
            &db,
            &cipher,
            "acc-race",
            "first",
            &CredentialMeta::default(),
        )
        .expect("first");
        bridge_holding("acc-race", "newer", "account:acct-7").await;

        credential_changed(
            &db,
            &cipher,
            "node-1",
            "acc-race",
            "codex",
            &digest("older"),
        )
        .await;
        agent_runtime::testing::forget("acc-race");
        let summary = store::credential_summary(&db, "acc-race")
            .expect("summary")
            .expect("row");
        assert_eq!(summary.revision, 1, "nothing was adopted");
        assert_eq!(
            store::node_state(&db, "acc-race", "node-1")
                .expect("state")
                .expect("row")
                .runtime_state,
            "error"
        );
    }
}
