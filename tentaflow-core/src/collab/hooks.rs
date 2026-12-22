// =============================================================================
// File: collab/hooks.rs - what Core does after a write reached a collab store
//       outside a room: a replicated update row is fed to the open room of
//       its document at once (or queued for materialization when none is
//       open), a replicated first update that differs from this node's is
//       reported, and any replicated write of the addon queues a re-check of
//       access through the addon's `on_collab_access` export (owner decision
//       D3 b) that closes the handles the addon no longer allows. A new
//       handle is confirmed the same way before it gets the document. Also
//       holds the bridge to the addon exports and the per-addon declarations.
// Example: hooks::after_replicated_write(&capture, rows);
// =============================================================================

use crate::addon::storage_sql_exec::StorageSqlError;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use tentaflow_sdk_spec::{
    CollabAccess, CollabAccessInput, CollabAccessOutput, CollabAccessQuery, CollabCloseReason,
    CollabMaterializeInput,
};

use super::handles::Handle;
use super::{global, store, CollabStoreDecl, RoomKey};
use crate::sync::runtime::{SqlWriteAction, SqlWriteCapture};

/// Replicated writes of one addon are answered by one access check this
/// long after the first of them.
const ACCESS_CHECK_DELAY: Duration = Duration::from_millis(300);
/// Pairs one `on_collab_access` call asks about.
const ACCESS_QUERIES_PER_CALL: usize = 256;
/// The client-id registry is pruned this often.
const CLIENT_PRUNE_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// How often every open handle is checked against the addon's current
/// access, besides the checks a replicated write starts.
const ACCESS_RECHECK_INTERVAL: Duration = Duration::from_secs(60);

/// The addon exports Core calls for a collab store. Implemented by the
/// addon manager; tests install their own.
pub trait AddonExports: Send + Sync {
    /// An authority may receive its first request for this org before a
    /// local session ever ran the addon on this node.
    fn prepare_storage(&self, org_id: &str, addon_id: &str) -> anyhow::Result<()>;
    /// A change invalidates storage decisions for all documents of the org.
    fn storage_epoch(&self, org_id: &str) -> Option<u64>;
    /// Only an unpartitioned local store may migrate multiple parents in
    /// one transaction. Committing still requires the returned policy epoch.
    fn backfill_epoch(&self, org_id: &str, addon_id: &str) -> Option<u64>;
    /// When supplied, the transaction commits under the last policy check.
    fn local_store(
        &self,
        key: &RoomKey,
        decl: &CollabStoreDecl,
        transaction: Option<rusqlite::Transaction<'_>>,
        authorization_epoch: Option<u64>,
    ) -> std::result::Result<(), StorageSqlError>;
    /// The `[[collab_store]]` of an installed addon.
    fn collab_store(&self, addon_id: &str) -> Option<CollabStoreDecl>;
    /// `on_collab_materialize`, run by an executor of `org_id` (the org of
    /// the documents handed over) and by no other; `Err` when the addon did
    /// not store them.
    fn materialize(
        &self,
        addon_id: &str,
        org_id: &str,
        input: &CollabMaterializeInput,
    ) -> anyhow::Result<()>;
    /// `on_collab_access`, answered by an executor of `org_id` (the org of
    /// the documents asked about) and by no other.
    fn access(
        &self,
        addon_id: &str,
        org_id: &str,
        input: &CollabAccessInput,
    ) -> anyhow::Result<CollabAccessOutput>;
    /// `on_file_access` of an addon with a `[[file_store]]`.
    fn file_access(
        &self,
        addon_id: &str,
        org_id: &str,
        input: &tentaflow_sdk_spec::FileAccessInput,
    ) -> anyhow::Result<tentaflow_sdk_spec::FileAccessOutput>;
    /// All requested permissions must be declared by the same installed
    /// manifest and currently granted to this user.
    fn permitted(
        &self,
        addon_id: &str,
        org_id: &str,
        user_id: &str,
        permissions: &[&str],
    ) -> anyhow::Result<bool>;
    /// The bytes the instance's live files may take, `None` = no limit.
    fn file_quota(&self, addon_id: &str) -> Option<u64>;
    /// Whether the addon's alias `alias` is active and bound to a target;
    /// dictation through an unbound alias is refused rather than routed to
    /// whatever STT service answers.
    fn stt_bound(&self, addon_id: &str, alias: &str) -> bool;
    /// Transcribes a recording through the addon's alias `model`, billed to
    /// the addon like `stt_transcribe_v1`. The audio stays in memory: it
    /// never reaches the durable blob store. Always a transcription in the
    /// dashboard language of `user_id` (Polish without one), never a
    /// translation.
    fn transcribe(
        &self,
        addon_id: &str,
        org_id: &str,
        user_id: &str,
        audio: Vec<u8>,
        mime: &str,
        model: &str,
    ) -> anyhow::Result<String>;
    /// One audit row of a room task done for `user_id` in the addon, in the
    /// organization of the task's room.
    fn audit(
        &self,
        addon_id: &str,
        org_id: &str,
        user_id: &str,
        action: &str,
        result: &str,
        detail: Option<&str>,
    );
    /// The display name of a user of the node, the id itself when unknown
    /// (an author of a version whose account is gone still shows).
    fn user_name(&self, user_id: &str) -> String;
    /// Delivers an event to the addon's own `on_event`, never the bus: the
    /// payload names its documents, so only an executor of their `org_id`
    /// receives it.
    fn notify(
        &self,
        addon_id: &str,
        org_id: &str,
        event: &tentaflow_sdk_spec::EventDelivery,
    ) -> anyhow::Result<()>;
}

static EXPORTS: RwLock<Option<Arc<dyn AddonExports>>> = RwLock::new(None);

type InstanceKey = (String, String);

fn decls() -> &'static Mutex<HashMap<InstanceKey, Option<Arc<CollabStoreDecl>>>> {
    static DECLS: OnceLock<Mutex<HashMap<InstanceKey, Option<Arc<CollabStoreDecl>>>>> =
        OnceLock::new();
    DECLS.get_or_init(Default::default)
}

fn access_pending() -> &'static Mutex<HashSet<InstanceKey>> {
    static PENDING: OnceLock<Mutex<HashSet<InstanceKey>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Sets the addon exports Core calls.
pub fn set_exports(exports: Arc<dyn AddonExports>) {
    *EXPORTS.write() = Some(exports);
}

/// Drops the exports a test set: the other tests confirm handles by hand.
#[cfg(test)]
pub(crate) fn clear_exports() {
    *EXPORTS.write() = None;
}

pub(crate) fn exports() -> Option<Arc<dyn AddonExports>> {
    EXPORTS.read().clone()
}

/// Records the declaration of an addon instance (at its start, so a later
/// manifest replaces an earlier one).
pub fn register_store(org_id: &str, addon_id: &str, decl: Option<CollabStoreDecl>) {
    decls()
        .lock()
        .insert((org_id.to_owned(), addon_id.to_owned()), decl.map(Arc::new));
}

/// The declaration of an addon instance: recorded at start, else read from
/// its installed manifest once.
pub(crate) fn decl_of(org_id: &str, addon_id: &str) -> Option<Arc<CollabStoreDecl>> {
    let key = (org_id.to_owned(), addon_id.to_owned());
    if let Some(found) = decls().lock().get(&key) {
        return found.clone();
    }
    let decl = exports()?.collab_store(addon_id).map(Arc::new);
    // Startup can publish a newer generation during the manifest read.
    decls().lock().entry(key).or_insert(decl).clone()
}

/// The document a replicated write adds an update row to; `None` for any
/// other write.
pub(crate) fn updated_doc(capture: &SqlWriteCapture) -> Option<String> {
    let decl = decl_of(&capture.org_id, &capture.addon_id)?;
    if !matches!(capture.action, SqlWriteAction::Insert)
        || !capture.table_name.eq_ignore_ascii_case(&decl.updates_table)
    {
        return None;
    }
    insert_param(capture, &decl.doc_column)
}

/// Called after a replicated write of an addon with a collab store
/// committed (`rows` = rows it changed).
pub(crate) fn after_replicated_write(capture: &SqlWriteCapture, rows: u64) {
    let Some(decl) = decl_of(&capture.org_id, &capture.addon_id) else {
        return;
    };
    if rows > 0
        && matches!(capture.action, SqlWriteAction::Insert)
        && capture.table_name.eq_ignore_ascii_case(&decl.updates_table)
    {
        match insert_param(capture, &decl.doc_column) {
            Some(doc_id) => {
                let key = RoomKey {
                    org_id: capture.org_id.clone(),
                    addon_id: capture.addon_id.clone(),
                    doc_id,
                };
                if insert_param(capture, "kind").as_deref() == Some("0") {
                    report_divergent_init(&key, &decl);
                }
                rows_arrived(&key, &decl, super::materialize::LEDGER_DELAY);
            }
            None => tracing::warn!(
                addon = %capture.addon_id,
                "collab: replicated update row without a bound document id"
            ),
        }
    }
    // A peer's version (or its new name): the open room's handles see the
    // list change as they would after a version of this node.
    if rows > 0
        && matches!(capture.action, SqlWriteAction::Insert)
        && decl
            .versions_table
            .as_deref()
            .is_some_and(|t| capture.table_name.eq_ignore_ascii_case(t))
    {
        if let Some(doc_id) = insert_param(capture, &decl.doc_column) {
            let key = RoomKey {
                org_id: capture.org_id.clone(),
                addon_id: capture.addon_id.clone(),
                doc_id,
            };
            if let Some(room) = global().room_of_key(&key) {
                global().push_versions(&room);
            }
        }
    }
    schedule_access_check(&capture.org_id, &capture.addon_id);
}

/// New update rows of a document reached the store without its room: the
/// open room applies them now, and the view follows after `delay`.
pub(crate) fn rows_arrived(key: &RoomKey, decl: &Arc<CollabStoreDecl>, delay: Duration) {
    // Always: a room still loading may read the rows before it is in memory,
    // so neither its load nor `feed` sees anything new and the view would
    // stay on the rows materialized before.
    super::materialize::schedule(key, decl, delay);
    match global().room_of_key(key) {
        Some(room) if room.is_loaded() => global().feed(&room),
        // A load already reading the table may have missed the row: the
        // room reads again once it is in memory.
        Some(room) => match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn(async move {
                    tokio::time::sleep(super::materialize::LEDGER_DELAY).await;
                    let _ = tokio::task::spawn_blocking(move || global().feed(&room)).await;
                });
            }
            Err(_) => global().feed(&room),
        },
        None => {}
    }
}

/// The value a replicated INSERT binds to `column`, as text.
fn insert_param(capture: &SqlWriteCapture, column: &str) -> Option<String> {
    let index =
        crate::addon::sql_shape::insert_key_params(&capture.query, &[column.to_ascii_lowercase()])?;
    let value = capture.params.get(index.first()?.checked_sub(1)?)?;
    match value {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Two different first updates of one document mean two nodes held
/// different text when they migrated (D2 a): both texts stay, side by side.
fn report_divergent_init(key: &RoomKey, decl: &CollabStoreDecl) {
    match store::initial_rows(key, decl) {
        Ok(n) if n > 1 => tracing::warn!(
            addon = %key.addon_id,
            doc = %key.doc_id,
            first_updates = n,
            "collab: document has more than one first update (nodes migrated with different text)"
        ),
        Ok(_) => {}
        Err(e) => {
            tracing::debug!(addon = %key.addon_id, error = e.kind(), "collab: first-update check failed")
        }
    }
}

// -----------------------------------------------------------------------------
// Access re-check
// -----------------------------------------------------------------------------

/// Confirms a newly registered handle off the opening call: the addon's
/// worker that opened it is still busy with that call. A handle nothing
/// confirms (no addon exports, an answer that never comes) is closed at
/// the deadline (`Room::close_unconfirmed`), never left pending.
pub(crate) fn spawn_confirm(handle: Arc<Handle>) {
    let run = move || match exports() {
        Some(exports) => confirm_handle(&*exports, &handle),
        None => tracing::warn!(
            addon = %handle.room.addon_id,
            "collab: no addon exports, handle closes at the confirmation deadline"
        ),
    };
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => {
            rt.spawn_blocking(run);
        }
        Err(_) => run(),
    }
}

/// Asks the addon for the current access of a pending handle's user and
/// activates the handle when it covers the access it was opened with;
/// otherwise the handle closes without having seen anything. The read runs
/// after the handle was registered, so a change committed before it is in
/// the answer and a change after it finds the handle to revoke. The owner
/// of an unsaved draft is exempt, as in [`recheck_access`].
///
/// A browser handle has no draft exemption (it never carries a parent row)
/// and is not compared here: its access is published as the lower of what
/// the addon allows and its ceiling ([`super::CollabService::publish`]).
pub(crate) fn confirm_handle(exports: &dyn AddonExports, handle: &Arc<Handle>) {
    let _timer = crate::services::pipeline_rate::timer("collab.confirm", &handle.room.addon_id);
    let Some(room) = global().room_of_key(&handle.room) else {
        return;
    };
    if handle.is_closed() {
        return;
    }
    let browser = matches!(handle.origin, super::handles::Origin::Browser { .. });
    if exports
        .local_store(&room.key, &room.decl, None, None)
        .is_err()
    {
        if browser {
            global().publish(handle, None);
        } else {
            let fx = room.close_participants_handle(handle, CollabCloseReason::Revoked);
            global().apply(&room, fx);
        }
        return;
    }
    let draft = !browser && {
        let _first = room.first_write_lock();
        room.draft_owner().as_deref() == Some(handle.user_id.as_str())
            && matches!(store::parent_exists(&room.key, &room.decl), Ok(false))
    };
    let allowed = if draft {
        Some(handle.requested)
    } else {
        let input = CollabAccessInput {
            store: room.decl.name.clone(),
            queries: vec![CollabAccessQuery {
                doc_id: handle.room.doc_id.clone(),
                user_id: handle.user_id.clone(),
            }],
        };
        match exports.access(&handle.room.addon_id, &handle.room.org_id, &input) {
            Ok(output) => output
                .answers
                .into_iter()
                .find(|a| a.doc_id == handle.room.doc_id && a.user_id == handle.user_id)
                .and_then(|a| a.access),
            Err(e) => {
                tracing::warn!(addon = %handle.room.addon_id, error = %e, "collab: access not confirmed, handle closed");
                None
            }
        }
    };
    if browser {
        global().publish(handle, allowed);
        return;
    }
    let covers = match allowed {
        Some(CollabAccess::Write) => true,
        Some(CollabAccess::Read) => handle.requested == CollabAccess::Read,
        None => false,
    };
    let fx = if covers {
        room.activate(handle.id)
    } else {
        Some(room.close_participants_handle(handle, CollabCloseReason::Revoked))
    };
    if let Some(fx) = fx {
        global().apply(&room, fx);
    }
}

/// One read per active org per maintenance tick. Trust and physical parent
/// changes need not advance the epoch, so decisions also expire by age.
#[derive(Default)]
pub(super) struct StorageChecks(HashMap<RoomKey, (u64, Instant)>);

impl StorageChecks {
    pub(super) fn check(
        &mut self,
        exports: &dyn AddonExports,
        rooms: &[Arc<super::Room>],
        now: Instant,
    ) {
        let mut epochs = HashMap::new();
        let mut grants = HashMap::new();
        let mut active = HashMap::new();
        for room in rooms.iter().filter(|room| room.participant_count() > 0) {
            let key = &room.key;
            let epoch = *epochs.entry(&key.org_id).or_insert_with(|| {
                exports
                    .storage_epoch(&key.org_id)
                    .or_else(|| exports.storage_epoch(&key.org_id))
            });
            if let Some(epoch) = epoch {
                if let Some(&(last, checked)) = self.0.get(key) {
                    if last == epoch && now.duration_since(checked) < ACCESS_RECHECK_INTERVAL {
                        active.insert(key.clone(), (last, checked));
                        continue;
                    }
                }
                match exports.local_store(key, &room.decl, None, None) {
                    Ok(()) => {
                        for handle in room.handles() {
                            let user = &handle.user_id;
                            let reason = grants
                                .entry((key.org_id.clone(), key.addon_id.clone(), user.clone()))
                                .or_insert_with(|| {
                                    match exports.permitted(
                                        &key.addon_id,
                                        &key.org_id,
                                        user,
                                        &["collab"],
                                    ) {
                                        Ok(true) => None,
                                        Ok(false) => Some(CollabCloseReason::Revoked),
                                        Err(_) => Some(CollabCloseReason::Unavailable),
                                    }
                                });
                            if let Some(reason) = *reason {
                                let fx = room.close_participants_handle(&handle, reason);
                                global().apply(room, fx);
                            }
                        }
                        active.insert(key.clone(), (epoch, now));
                        continue;
                    }
                    Err(StorageSqlError::RemoteStorage) => {
                        let fx = room.close_participants(None, CollabCloseReason::RemoteStorage);
                        global().apply(room, fx);
                        continue;
                    }
                    Err(_) => {}
                }
            }
            let fx = room.close_participants(None, CollabCloseReason::Unavailable);
            global().apply(room, fx);
        }
        self.0 = active;
    }
}

fn schedule_access_check(org_id: &str, addon_id: &str) {
    if global().rooms_of(org_id, addon_id).is_empty() {
        return;
    }
    let key = (org_id.to_owned(), addon_id.to_owned());
    if !access_pending().lock().insert(key.clone()) {
        return;
    }
    let run = move || {
        check_access(&key.0, &key.1);
    };
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => {
            rt.spawn(async move {
                tokio::time::sleep(ACCESS_CHECK_DELAY).await;
                let _ = tokio::task::spawn_blocking(run).await;
            });
        }
        Err(_) => run(),
    }
}

fn check_access(org_id: &str, addon_id: &str) {
    access_pending()
        .lock()
        .remove(&(org_id.to_owned(), addon_id.to_owned()));
    let (Some(decl), Some(exports)) = (decl_of(org_id, addon_id), exports()) else {
        return;
    };
    recheck_access(&*exports, &decl, org_id, addon_id);
}

/// Asks the addon who may still hold the open handles of its documents and
/// closes the others. A failed call answers nobody: fail closed, the user
/// opens the document again through the addon. A draft that is not stored
/// yet has no row the addon could answer for: its owner (the user whose
/// open carried the parent row) keeps the handle; a refused first write is
/// what ends a draft.
pub(crate) fn recheck_access(
    exports: &dyn AddonExports,
    decl: &CollabStoreDecl,
    org_id: &str,
    addon_id: &str,
) -> u32 {
    let mut pairs: Vec<(RoomKey, String)> = Vec::new();
    for room in global().rooms_of(org_id, addon_id) {
        // The owner of a draft is exempt only while its parent row is
        // confirmed missing, checked under the first-write lock; a parent
        // that arrived by replication ends the draft, and its owner is
        // checked like everyone else. A failed check exempts nobody.
        let draft_owner = {
            let _first = room.first_write_lock();
            match room.draft_owner() {
                Some(owner) => match store::parent_exists(&room.key, decl) {
                    Ok(false) => Some(owner),
                    Ok(true) => {
                        // Created by a peer: its node told the addon, a
                        // dictation held here still has to.
                        if room.mark_created() {
                            if let Some(dictating) = room.take_dictated() {
                                super::notify_dictated(&room.key, &room.decl, dictating);
                            }
                        }
                        None
                    }
                    Err(_) => None,
                },
                None => None,
            }
        };
        let mut users: Vec<String> = room
            .handles()
            .into_iter()
            .map(|h| h.user_id.clone())
            .filter(|u| draft_owner.as_deref() != Some(u.as_str()))
            .collect();
        users.sort();
        users.dedup();
        pairs.extend(users.into_iter().map(|u| (room.key.clone(), u)));
    }
    if pairs.is_empty() {
        return 0;
    }
    let mut closed = 0;
    for chunk in pairs.chunks(ACCESS_QUERIES_PER_CALL) {
        let input = CollabAccessInput {
            store: decl.name.clone(),
            queries: chunk
                .iter()
                .map(|(key, user)| CollabAccessQuery {
                    doc_id: key.doc_id.clone(),
                    user_id: user.clone(),
                })
                .collect(),
        };
        let answers: HashMap<(String, String), CollabAccess> = match exports
            .access(addon_id, org_id, &input)
        {
            Ok(output) => output
                .answers
                .into_iter()
                .filter_map(|a| a.access.map(|access| ((a.doc_id, a.user_id), access)))
                .collect(),
            Err(e) => {
                tracing::warn!(addon = %addon_id, pairs = chunk.len(), error = %e, "collab: access check failed, handles closed");
                HashMap::new()
            }
        };
        for (key, user) in chunk {
            let allowed = answers.get(&(key.doc_id.clone(), user.clone())).copied();
            // A closed handle drops the attachment grants minted through it.
            closed += global().restrict(key, user, allowed);
        }
    }
    if closed > 0 {
        tracing::info!(addon = %addon_id, closed, "collab: handles closed after an access check");
    }
    closed
}

// -----------------------------------------------------------------------------
// Client-id registry
// -----------------------------------------------------------------------------

/// Asks every addon with open documents again who may hold their handles,
/// at most once per [`ACCESS_RECHECK_INTERVAL`]. A replicated write asks at
/// once; this catches what no write announces here (a group membership
/// granted and taken away between two of the addon's own checks).
pub(crate) fn recheck_open_handles() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock();
        if last.is_some_and(|t| t.elapsed() < ACCESS_RECHECK_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
    }
    let stores: Vec<InstanceKey> = decls()
        .lock()
        .iter()
        .filter(|(_, d)| d.is_some())
        .map(|(k, _)| k.clone())
        .collect();
    for (org_id, addon_id) in stores {
        schedule_access_check(&org_id, &addon_id);
    }
}

/// Prunes the client-id registry of every known collab store, at most once
/// per [`CLIENT_PRUNE_INTERVAL`]; client ids an open handle holds stay.
pub(crate) fn prune_clients() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock();
        if last.is_some_and(|t| t.elapsed() < CLIENT_PRUNE_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
    }
    let stores: Vec<(InstanceKey, Arc<CollabStoreDecl>)> = decls()
        .lock()
        .iter()
        .filter_map(|(k, d)| d.clone().map(|d| (k.clone(), d)))
        .collect();
    for ((org_id, addon_id), decl) in stores {
        let held: HashSet<u64> = global()
            .rooms_of(&org_id, &addon_id)
            .iter()
            .flat_map(|room| room.handles())
            .flat_map(|h| h.allowed_clients())
            .collect();
        match store::prune_clients(
            &org_id,
            &addon_id,
            &decl,
            &held,
            chrono::Utc::now().timestamp_millis(),
        ) {
            Ok(0) => {}
            Ok(n) => tracing::debug!(addon = %addon_id, removed = n, "collab: client ids pruned"),
            Err(e) => {
                tracing::warn!(addon = %addon_id, error = e.kind(), "collab: client-id prune failed")
            }
        }
    }
}
