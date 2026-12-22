// ============ File: knowledge.rs - Coalesce index work for authenticated panels and knowledge readers ============

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{ensure, Result};
use parking_lot::{Mutex, RwLock};
use sha2::{Digest, Sha256};
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeChangedInput, KnowledgeFetchInput, KnowledgeSearchInput, KnowledgeShareApplyInput,
};
use tokio::sync::{Notify, Semaphore};

use super::errors::AbiError;
use super::host_functions::{
    abi_helpers::PayloadKind, cbor_io::read_input_cbor, check_permission, get_memory,
};
use super::runtime::WasmCaller;
use super::{background, fs_sandbox, storage_sql, ui_session, worker_org, AddonState};
use crate::services::knowledge::{
    addon_index::{self, SourceIndex},
    addon_source::AddonSource,
};

pub(super) mod directory;
mod flow;
pub(crate) use flow::ReadGrant;
mod graph;
pub(crate) mod panel;
use panel::{KnowledgeReply, KnowledgeRequest};
pub(crate) mod project;
mod query;
mod reader;
#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod scale;
pub(crate) mod source;
pub(crate) mod view;

/// Only a race between otherwise valid snapshots permits a live view
/// to repeat its read. Permission and storage failures end the stream.
#[derive(Debug, thiserror::Error)]
#[error("knowledge changed during retrieval")]
struct SnapshotChanged;

#[derive(Clone, Hash, Eq, PartialEq)]
struct Scope {
    org: String,
    addon: String,
    source: String,
    owner: Option<String>,
}

#[derive(Default)]
struct Pending {
    scan: bool,
    ids: BTreeSet<String>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        !self.scan && self.ids.is_empty()
    }
}

enum Readiness {
    Published,
    CaughtUp,
}

#[derive(Default)]
struct Work {
    pending: Mutex<Pending>,
    refreshing: Mutex<()>,
    retain_until: Mutex<Option<std::time::Instant>>,
    phrase_reader: Mutex<Option<reader::Viewer>>,
    wake: Notify,
    edited: Notify,
    opens: std::sync::atomic::AtomicU64,
    ready: std::sync::atomic::AtomicBool,
    indexing: std::sync::atomic::AtomicBool,
}

static ACTIVE: LazyLock<Mutex<HashMap<Scope, Arc<Work>>>> = LazyLock::new(Default::default);
static SLOTS: Semaphore = Semaphore::const_new(2);
// No SQLite handle survives a move of the data directory or an uninstall.
pub(super) static STORAGE: RwLock<()> = RwLock::new(());

pub(super) fn invalidate(addon: Option<&str>) {
    ACTIVE.lock().retain(|scope, work| {
        if addon.is_none_or(|id| id == scope.addon) {
            work.ready
                .store(false, std::sync::atomic::Ordering::Release);
            work.wake.notify_one();
            return false;
        }
        true
    });
    project::changed(None);
}

impl Work {
    fn request(&self, ids: Option<&[String]>) {
        let mut pending = self.pending.lock();
        if !pending.scan {
            if let Some(ids) = ids {
                pending.ids.extend(ids.iter().cloned());
            }
            if ids.is_none() || pending.ids.len() > 512 {
                pending.ids.clear();
                pending.scan = true;
            }
        }
        self.edited.notify_one();
    }
}

pub(super) fn replicated(org: &str, addon: &str, doc: Option<&str>) {
    let ids = doc.map(|id| [id.to_owned()]);
    for (scope, work) in ACTIVE.lock().iter() {
        if scope.org == org && scope.addon == addon {
            work.request(ids.as_ref().map(|list| list.as_slice()));
        }
    }
    project::changed(Some((org, addon)));
}

fn storage_target(
    state: &AddonState,
    org: &str,
) -> Result<super::host_functions::sql::StorageTarget, AbiError> {
    let table = state
        .manifest
        .collab_store
        .as_ref()
        .map_or("", |decl| decl.parent_table.as_str());
    super::host_functions::sql::central_storage_target(state, org, &state.addon_id, table, "")
}

pub(super) fn panel_opened(state: &AddonState) {
    let (Some(stamp), Some(user)) = (&state.call_provenance.ui, &state.user_id) else {
        return;
    };
    if state.manifest.knowledge_sources.is_empty()
        || state.is_system_call
        || stamp.org_id != worker_org(state.org_id.as_deref())
        || !check_permission(state, "knowledge.read", None)
        || !matches!(storage_target(state, &stamp.org_id), Ok(None))
    {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    for source in &state.manifest.knowledge_sources {
        for owner in [Some(user.clone()), None] {
            let scope = Scope {
                org: stamp.org_id.clone(),
                addon: state.addon_id.clone(),
                source: source.clone(),
                owner,
            };
            scope.activate(&runtime, false).wake.notify_one();
        }
    }
}

fn share_caller<'a>(
    state: &'a AddonState,
    source: &str,
    documents: &[String],
) -> Option<(&'a str, &'a str)> {
    use crate::db::repository;
    // A background meeting has no UI ticket. It can sign and index only
    // the document selected by the host for that meeting.
    if let Some(grant) = &state.call_provenance.meeting_grant {
        if state.is_system_call
            || state.user_id.as_deref() != Some(grant.owner.as_str())
            || worker_org(state.org_id.as_deref()) != grant.org
            || state.addon_id != grant.addon
            || state.manifest.addon_id != grant.addon
            || source != "notes"
            || !state.manifest.knowledge_sources.iter().any(|id| id == source)
            || documents != std::slice::from_ref(&grant.note)
            || !check_permission(state, "knowledge.write", None)
            || !repository::is_active_org_member(&state.db, &grant.org, &grant.owner).unwrap_or(false)
            || !repository::is_addon_visible_to_user(&state.db, &grant.addon, &grant.owner)
                .unwrap_or(false)
            || repository::get_addon_enabled(&state.db, &grant.addon).ok().flatten() != Some(true)
        {
            return None;
        }
        return Some((&grant.org, &grant.owner));
    }
    panel_caller(state, source, "knowledge.write")
}

fn panel_caller<'a>(
    state: &'a AddonState,
    source: &str,
    permission: &str,
) -> Option<(&'a str, &'a str)> {
    if !state
        .manifest
        .knowledge_sources
        .iter()
        .any(|id| id == source)
        || matches!(
            state.call_provenance.ui.as_ref()?.kind,
            ui_session::UiCallKind::PanelOpen
        )
    {
        return None;
    }
    interactive_user(state, permission)
}

fn interactive_user<'a>(state: &'a AddonState, permission: &str) -> Option<(&'a str, &'a str)> {
    let stamp = state.call_provenance.ui.as_ref()?;
    let user = state.user_id.as_deref()?;
    if state.is_system_call
        || stamp.ticket.is_superseded()
        || !matches!(
            stamp.kind,
            ui_session::UiCallKind::Action
                | ui_session::UiCallKind::ServerCall
                | ui_session::UiCallKind::PanelOpen
        )
        || stamp.org_id != worker_org(state.org_id.as_deref())
        || state.manifest.addon_id != state.addon_id
        || !check_permission(state, permission, None)
        || !crate::db::repository::is_active_org_member(&state.db, &stamp.org_id, user)
            .unwrap_or(false)
        || !crate::db::repository::is_addon_visible_to_user(&state.db, &state.addon_id, user)
            .unwrap_or(false)
        || crate::db::repository::get_addon_enabled(&state.db, &state.addon_id)
            .ok()
            .flatten()
            != Some(true)
    {
        return None;
    }
    Some((&stamp.org_id, user))
}

pub(super) fn projects_for_user_v1(
    mut caller: WasmCaller<'_, AddonState>,
    out: i32,
    cap: i32,
    written: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let Some((org, user)) = interactive_user(caller.data(), "projects.read") else {
        return AbiError::Permission.as_i32();
    };
    let Ok(projects) = directory::projects(org, user) else {
        return AbiError::Operation.as_i32();
    };
    super::host_functions::cbor_io::write_cbor_capped(
        &memory,
        &mut caller,
        &projects,
        out,
        cap,
        written,
        PayloadKind::ServiceCall,
    )
}

pub(crate) async fn readable_documents(
    org: &str,
    user: &str,
    project: Option<&str>,
    requested: &BTreeSet<(String, String)>,
) -> Result<BTreeSet<(String, String)>> {
    if requested.is_empty() {
        return Ok(BTreeSet::new());
    }
    let (org, user, project) = (org.to_owned(), user.to_owned(), project.map(str::to_owned));
    let requested = requested.clone();
    tokio::task::spawn_blocking(move || {
        check_documents(&org, &user, project.as_deref(), &requested)
    })
    .await?
}

/// The same check for a caller that is off the async threads already.
pub(crate) fn check_documents(
    org: &str,
    user: &str,
    project: Option<&str>,
    requested: &BTreeSet<(String, String)>,
) -> Result<BTreeSet<(String, String)>> {
    use crate::project_studio::knowledge::{access_denied, require_member};
    if let Some(project) = project {
        require_member(org, project, user)?;
    }
    let manager = background::manager().ok_or_else(access_denied)?;
    let mut groups = std::collections::BTreeMap::<&str, BTreeSet<String>>::new();
    for (handle, id) in requested {
        groups.entry(handle).or_default().insert(id.clone());
    }
    let mut result = BTreeSet::new();
    // Streaming answers recheck frequently. Resolve only the source handles
    // actually used by this answer and deny each unavailable group separately.
    for (handle, ids) in groups {
        use crate::services::knowledge::KnowledgeHandle;
        if handle.trim() != handle {
            continue;
        }
        let Ok(KnowledgeHandle::AddonSource(key)) = KnowledgeHandle::parse(handle) else {
            continue;
        };
        let Some((addon, source)) = key.split_once('/') else {
            continue;
        };
        let viewer = reader::Viewer {
            peer: None,
            org: org.to_owned(),
            user: user.to_owned(),
            addon: addon.to_owned(),
            source: source.to_owned(),
        };
        let Ok(grants) = viewer.permissions(&manager, project.is_some()) else {
            continue;
        };
        let Ok(allowed) = viewer.readable_ids(&manager, &grants, &ids, project) else {
            continue;
        };
        if viewer
            .permissions(&manager, project.is_some())
            .as_ref()
            .ok()
            == Some(&grants)
        {
            result.extend(allowed.into_iter().map(|id| (handle.to_owned(), id)));
        }
    }
    if let Some(project) = project {
        require_member(org, project, user)?;
    }
    Ok(result)
}

pub(super) fn knowledge_set_graph_v1(
    mut caller: WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
) -> i32 {
    use tentaflow_sdk_spec::protocol::knowledge::KnowledgeGraphSetting;
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: KnowledgeGraphSetting =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    match KnowledgeRequest::SetGraph(input).call(state) {
        Ok(KnowledgeReply::Saved) => 0,
        Ok(_) => AbiError::Operation.as_i32(),
        Err(e) => e.as_i32(),
    }
}

pub(super) fn knowledge_status_v1(
    mut caller: WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
    out: i32,
    cap: i32,
    written: i32,
) -> i32 {
    use tentaflow_sdk_spec::protocol::knowledge::KnowledgeStatusInput;
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: KnowledgeStatusInput =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let result = match KnowledgeRequest::Status(input).call(state) {
        Ok(KnowledgeReply::Status(result)) => result,
        Ok(_) => return AbiError::Operation.as_i32(),
        Err(e) => return e.as_i32(),
    };
    super::host_functions::cbor_io::write_cbor_capped(
        &memory,
        &mut caller,
        &result,
        out,
        cap,
        written,
        PayloadKind::ServiceCall,
    )
}

impl Scope {
    fn activate(&self, runtime: &tokio::runtime::Handle, retain: bool) -> Arc<Work> {
        let mut active = ACTIVE.lock();
        let work = active.entry(self.clone()).or_insert_with(|| {
            let work = Arc::new(Work::default());
            work.pending.lock().scan = true;
            runtime.spawn(run(self.clone(), work.clone()));
            work
        });
        work.opens
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if retain {
            // A multi-step search can span several tool calls without an
            // open panel. Keep its change queue, never a user's credentials.
            *work.retain_until.lock() = Some(std::time::Instant::now() + Duration::from_secs(120));
        }
        work.clone()
    }

    fn refresh_pending(
        &self,
        manager: &super::AddonManager,
        work: &Arc<Work>,
        user: &str,
    ) -> Result<()> {
        use std::sync::atomic::Ordering;
        // A panel and a project chat can be the first users at the same time.
        // Leave incoming edits in the queue while the scan owns its snapshot.
        let _lock = work.refreshing.lock();
        ensure!(self.current(work), "scope closed");
        let pending = std::mem::take(&mut *work.pending.lock());
        if pending.is_empty() {
            return Ok(());
        }
        if let Err(error) = refresh(manager, self, user, pending, Duration::from_secs(5)) {
            work.pending.lock().scan = true;
            // A replicated revocation may already be durable in the addon's DB.
            // Previously published sources must be checked before the retry.
            if work.ready.load(Ordering::Acquire) {
                view::changed(self);
            }
            return Err(error);
        }
        ensure!(self.current(work), "scope closed");
        if !work.ready.swap(true, Ordering::AcqRel) {
            view::changed(self);
        }
        Ok(())
    }

    fn ready(&self, requirement: Readiness) -> bool {
        let Some(work) = ACTIVE.lock().get(self).cloned() else {
            return false;
        };
        if !work.ready.load(std::sync::atomic::Ordering::Acquire) {
            return false;
        }
        // A live view gets a new snapshot when refresh completes. A single
        // phrase lookup would silently keep the previous matches forever.
        match requirement {
            Readiness::Published => true,
            Readiness::CaughtUp => work
                .refreshing
                .try_lock()
                .is_some_and(|_refresh| work.pending.lock().is_empty()),
        }
    }

    fn read_db(&self) -> Result<rusqlite::Connection> {
        let conn = rusqlite::Connection::open_with_flags(
            source_directory(&self.org, &self.addon, &self.source, self.owner.as_deref())?
                .join("knowledge.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        conn.busy_timeout(Duration::from_millis(100))?;
        Ok(conn)
    }
}

pub(crate) fn source_directory(
    org: &str,
    addon: &str,
    source: &str,
    owner: Option<&str>,
) -> Result<std::path::PathBuf> {
    let root = fs_sandbox::addon_data_dir_no_create(org, addon)
        .map_err(|_| anyhow::anyhow!("invalid addon scope"))?;
    ensure!(root.is_dir(), "addon storage unavailable");
    let base = root.join("knowledge").join(source);
    let dir = match owner {
        Some(owner) => base
            .join("u")
            .join(hex::encode(Sha256::digest(owner.as_bytes()))),
        None => base.join("shared"),
    };
    Ok(dir)
}

pub(super) fn knowledge_search_ids_v1(
    mut caller: WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
    out: i32,
    cap: i32,
    written: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: KnowledgeSearchInput =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let matches = match KnowledgeRequest::Phrase(input).call(state) {
        Ok(KnowledgeReply::Matches(matches)) => matches,
        Ok(_) => return AbiError::Operation.as_i32(),
        Err(e) => return e.as_i32(),
    };
    super::host_functions::cbor_io::write_cbor_capped(
        &memory,
        &mut caller,
        &matches,
        out,
        cap,
        written,
        PayloadKind::ServiceCall,
    )
}

pub(super) fn knowledge_audit_v1(
    mut caller: WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
) -> i32 {
    use tentaflow_sdk_spec::protocol::knowledge::{
        KnowledgeAuditInput, KnowledgeAuditKind as Kind,
    };
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: KnowledgeAuditInput =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    if !check_permission(state, "knowledge.write", None)
        || !state.manifest.knowledge_sources.contains(&input.source)
    {
        return AbiError::Permission.as_i32();
    }
    if !(1..=64).contains(&input.ids.len())
        || input.ids.iter().any(|id| {
            id.is_empty()
                || id.len() > 256
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b':'))
        })
    {
        return AbiError::Operation.as_i32();
    }
    let (action, resource) = match input.kind {
        Kind::DocumentShare => ("knowledge.document.share", "knowledge_document"),
        Kind::FolderShare => ("knowledge.collection.share", "knowledge_collection"),
        Kind::DocumentMove => ("knowledge.document.move", "knowledge_document"),
        Kind::FolderMove => ("knowledge.collection.move", "knowledge_collection"),
        Kind::LinkProject => ("knowledge.project.link", "knowledge_document"),
        Kind::UnlinkProject => ("knowledge.project.unlink", "knowledge_document"),
        Kind::Purge => ("knowledge.document.purge", "knowledge_document"),
        Kind::Retention => ("knowledge.document.retention", "knowledge_document"),
    };
    for id in input.ids {
        super::host_functions::audit_via_outbox(
            state,
            action,
            Some(resource),
            Some(&id),
            crate::audit::RiskClass::Unclassified,
            "ok",
            None,
        );
    }
    0
}

pub(super) fn knowledge_share_apply_v1(
    mut caller: WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: KnowledgeShareApplyInput =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let Some((org, user)) = share_caller(state, &input.source, &input.doc_ids) else {
        return AbiError::Permission.as_i32();
    };
    if !check_permission(state, "knowledge.read", None) {
        return AbiError::Permission.as_i32();
    }
    if !valid_share_update(&input) {
        return AbiError::Operation.as_i32();
    }
    let result = match storage_target(state, org) {
        Ok(None) => index_shares(&state.db, org, &state.addon_id, user, input),
        Ok(Some((node, mesh))) => {
            let Ok(remote) = crate::collab::authority::Remote::new(state.db.clone(), node, mesh)
            else {
                return AbiError::NoAvailableTarget.as_i32();
            };
            let result = super::host_functions::sql::run_async(remote.index_shares(
                org,
                &state.addon_id,
                user,
                input,
            ));
            project::changed(Some((org, &state.addon_id)));
            result
        }
        Err(e) => return e.as_i32(),
    };
    match result {
        Ok(()) => 0,
        Err(_) => AbiError::Operation.as_i32(),
    }
}

pub(crate) fn valid_share_update(input: &KnowledgeShareApplyInput) -> bool {
    !input.source.is_empty()
        && input.source.len() <= 256
        && (1..=64).contains(&input.doc_ids.len())
        && input
            .doc_ids
            .iter()
            .all(|id| !id.is_empty() && id.len() <= 256 && !id.contains('\0'))
}

pub(crate) fn index_shares(
    db: &crate::db::DbPool,
    org: &str,
    addon: &str,
    user: &str,
    input: KnowledgeShareApplyInput,
) -> Result<()> {
    let scope = Scope {
        org: org.into(),
        addon: addon.to_owned(),
        source: input.source,
        owner: None,
    };
    let pending = Pending {
        scan: false,
        ids: input.doc_ids.iter().cloned().collect(),
    };
    let Some(manager) = background::manager().filter(|m| Arc::ptr_eq(&m.db, db)) else {
        anyhow::bail!("knowledge manager unavailable");
    };
    let manifest = manager.load_addon_manifest(addon)?;
    ensure!(
        manifest.knowledge_sources.contains(&scope.source),
        "unknown knowledge source"
    );
    let personal = Scope {
        owner: Some(user.into()),
        ..scope.clone()
    };
    let update = |scope: &Scope| {
        refresh(
            &manager,
            scope,
            user,
            Pending {
                ids: pending.ids.clone(),
                scan: false,
            },
            Duration::from_millis(400),
        )
    };
    let result = update(&scope).and_then(|_| update(&personal));
    if result.is_err() {
        let active = ACTIVE.lock();
        for key in [&scope, &personal] {
            if let Some(work) = active.get(key) {
                work.request(Some(&input.doc_ids));
            }
        }
        drop(active);
        // The ACL commit succeeded even if the derived index could not be
        // updated. Wake readers so they recheck the addon before showing hits.
        view::changed(&scope);
        tracing::warn!(addon=%scope.addon,"shared knowledge update failed after access change");
    }
    // A grant can change without a body edit. Its transaction is already
    // durable even when the shared index still needs a retry.
    project::changed(Some((org, addon)));
    result
}

/// A system call checking room access or delivering the feed may ask
/// about a signed audience, never enumerate arbitrary projects.
pub(super) fn knowledge_project_readers_v1(
    mut caller: WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
    out: i32,
    cap: i32,
    written: i32,
) -> i32 {
    use crate::db::repository;
    use crate::project_studio::{db, repository as projects};
    use crate::services::knowledge::addon_source::GrantScope;
    use tentaflow_protocol::project_studio::access::{ProjectArea, ProjectPermissionLevel};
    use tentaflow_sdk_spec::protocol::knowledge::KnowledgeProjectReadersInput;

    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: KnowledgeProjectReadersInput =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    if !check_permission(state, "projects.read", None)
        || !check_permission(state, "directory.read", None)
        || !check_permission(state, "knowledge.read", None)
        || !state.manifest.knowledge_sources.contains(&input.source)
        || !(1..=64).contains(&input.proofs.len())
    {
        return AbiError::Permission.as_i32();
    }
    let org = worker_org(state.org_id.as_deref());
    let resolve = || -> Result<Vec<Vec<String>>> {
        if db::pool().is_err() {
            return Ok(vec![Vec::new(); input.proofs.len()]);
        }
        let identity = crate::sync::runtime::knowledge_identity(&state.db)
            .ok_or_else(crate::project_studio::knowledge::access_denied)?;
        let users: std::collections::HashSet<_> = repository::list_org_user_names(&state.db, org)?
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        let mut audiences = HashMap::<&str, Vec<String>>::new();
        input
            .proofs
            .iter()
            .map(|proof| {
                let evidence = &proof.evidence;
                let id = evidence.subject_id.as_str();
                let scope = GrantScope {
                    org,
                    addon: &state.addon_id,
                    owner: &proof.owner,
                    identity,
                };
                // Both kinds require project membership when signed. A link
                // only controls the audience of the project label on a note.
                if !matches!(evidence.subject_kind, 4 | 5)
                    || (evidence.subject_kind == 5 && evidence.collection_id.is_some())
                    || !scope.valid(&input.source, &proof.doc_id, evidence, None)?
                {
                    return Ok(Vec::new());
                }
                if let Some(known) = audiences.get(id) {
                    return Ok(known.clone());
                }
                if projects::get_project(org, id)?.is_none() {
                    return Ok(Vec::new());
                }
                let readers = projects::effective_principals(
                    id,
                    ProjectArea::Knowledge,
                    ProjectPermissionLevel::Read,
                )?
                .into_iter()
                .filter_map(|p| users.contains(&p.user_id).then_some(p.user_id))
                .collect::<Vec<_>>();
                audiences.insert(id, readers.clone());
                Ok(readers)
            })
            .collect()
    };
    let Ok(audiences) = resolve() else {
        return AbiError::Operation.as_i32();
    };
    super::host_functions::cbor_io::write_cbor_capped(
        &memory,
        &mut caller,
        &audiences,
        out,
        cap,
        written,
        PayloadKind::ServiceCall,
    )
}

pub(super) fn knowledge_share_grant_v1(
    mut caller: WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
    out: i32,
    cap: i32,
    written: i32,
) -> i32 {
    use crate::db::repository;
    use crate::services::knowledge::addon_source::GrantScope;
    use tentaflow_sdk_spec::protocol::knowledge::KnowledgeGrantInput;

    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: KnowledgeGrantInput =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let Some((org, owner)) = share_caller(state, &input.source, std::slice::from_ref(&input.doc_id)) else {
        return AbiError::Permission.as_i32();
    };
    if let Some(grant) = &state.call_provenance.meeting_grant {
        if input.collection || input.subject_kind != 1 || !grant.readers.contains(&input.subject_id) {
            return AbiError::Permission.as_i32();
        }
    }
    if !check_permission(state, "directory.read", None)
        || (input.collection && input.subject_kind == 5)
        || input.stamp_ms <= 0
        || input.doc_id.is_empty()
        || input.doc_id.len() > 256
        || input.doc_id.contains('\0')
        || input.subject_id.len() > 256
        || input.subject_id.contains('\0')
        || input.subject_id.is_empty() != (input.subject_kind == 3)
    {
        return AbiError::Permission.as_i32();
    }
    let allowed = match input.subject_kind {
        1 => {
            owner != input.subject_id
                && repository::is_active_org_member(&state.db, org, &input.subject_id)
                    .unwrap_or(false)
        }
        2 => repository::list_org_groups(&state.db, org)
            .is_ok_and(|groups| groups.iter().any(|g| g.id == input.subject_id)),
        3 => check_permission(state, &format!("{}.share_org", input.source), None),
        4 | 5 => {
            check_permission(state, "projects.read", None)
                && crate::project_studio::knowledge::require_member(org, &input.subject_id, owner)
                    .is_ok_and(|project| {
                        input.subject_kind != 5
                            || crate::project_studio::repository::project_write_admission(
                                &project.project_id,
                            )
                            .is_ok()
                    })
        }
        _ => false,
    };
    if !allowed {
        return AbiError::Permission.as_i32();
    }
    let Some(identity) = crate::sync::runtime::knowledge_identity(&state.db) else {
        return AbiError::Operation.as_i32();
    };
    let scope = GrantScope {
        org,
        addon: &state.addon_id,
        owner,
        identity,
    };
    let Ok(grant) = scope.sign(&input) else {
        return AbiError::Operation.as_i32();
    };
    super::host_functions::cbor_io::write_cbor_capped(
        &memory,
        &mut caller,
        &grant,
        out,
        cap,
        written,
        PayloadKind::ServiceCall,
    )
}

pub(super) fn knowledge_changed_v1(
    mut caller: WasmCaller<'_, AddonState>,
    ptr: i32,
    len: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: KnowledgeChangedInput =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    if !check_permission(state, "knowledge.write", None)
        || !state.manifest.knowledge_sources.contains(&input.source)
        || (!state.is_system_call && state.user_id.as_ref() != Some(&input.owner))
    {
        return AbiError::Permission.as_i32();
    }
    if !(1..=256).contains(&input.doc_ids.len())
        || input.owner.is_empty()
        || input.owner.len() > 256
        || input
            .doc_ids
            .iter()
            .any(|id| id.is_empty() || id.len() > 256 || id.contains('\0'))
    {
        return AbiError::Operation.as_i32();
    }
    // A guest can invalidate its own data, never start an owner's index or
    // learn whether that owner has a session on this node.
    let scope = Scope {
        org: worker_org(state.org_id.as_deref()).into(),
        addon: state.addon_id.clone(),
        source: input.source,
        owner: Some(input.owner),
    };
    let active = ACTIVE.lock();
    for key in [
        &scope,
        &Scope {
            owner: None,
            ..scope.clone()
        },
    ] {
        let Some(work) = active.get(key) else {
            continue;
        };
        work.request(Some(&input.doc_ids));
    }
    drop(active);
    project::changed(Some((&scope.org, &scope.addon)));
    0
}

impl Scope {
    fn open_source(&self, busy_timeout: Duration) -> Result<AddonSource> {
        let dir = source_directory(&self.org, &self.addon, &self.source, self.owner.as_deref())?;
        std::fs::create_dir_all(&dir)?;
        let conn = rusqlite::Connection::open(dir.join("knowledge.db"))?;
        conn.busy_timeout(busy_timeout)?;
        AddonSource::open(
            conn,
            &self.org,
            &self.addon,
            &self.source,
            self.owner.as_deref(),
        )
    }

    fn index(&self) -> Result<SourceIndex> {
        let dir = source_directory(&self.org, &self.addon, &self.source, self.owner.as_deref())?
            .canonicalize()?;
        let db = addon_index::open_pool(&dir)?;
        let key =
            addon_index::scope_key(&self.org, &self.addon, &self.source, self.owner.as_deref());
        Ok(SourceIndex {
            db,
            dir,
            key,
            org: self.org.clone(),
            addon: self.addon.clone(),
            source: self.source.clone(),
            owner: self.owner.clone(),
        })
    }

    fn current(&self, work: &Arc<Work>) -> bool {
        ACTIVE
            .lock()
            .get(self)
            .is_some_and(|active| Arc::ptr_eq(active, work))
    }
}

fn schedule_index(scope: &Scope, work: &Arc<Work>, user: &str) {
    use std::sync::atomic::Ordering;
    if !work.ready.load(Ordering::Acquire) || work.indexing.swap(true, Ordering::AcqRel) {
        return;
    }
    let scope = scope.clone();
    let work = work.clone();
    let user = user.to_owned();
    tokio::spawn(async move {
        let worker = work.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<bool> {
            let _guard = STORAGE
                .try_read()
                .ok_or_else(crate::project_studio::knowledge::access_denied)?;
            if storage_sql::addon_storage_frozen() || !scope.current(&worker) {
                return Ok(false);
            }
            let manager = background::manager()
                .ok_or_else(crate::project_studio::knowledge::access_denied)?;
            if !manager
                .permission_checker()
                .check(&scope.addon, &user, "knowledge.write", None)
                .is_granted()
            {
                return Ok(false);
            }
            let router = manager
                .router
                .read()
                .clone()
                .ok_or_else(crate::project_studio::knowledge::access_denied)?;
            let index = scope.index()?;
            let runtime = tokio::runtime::Handle::current();
            let more = runtime.block_on(index.drain_one(&manager.db, &router, |owner, id| {
                manager.knowledge_document_moved(
                    &scope.addon,
                    &scope.org,
                    &KnowledgeFetchInput {
                        source: scope.source.clone(),
                        owner: owner.to_owned(),
                        shared: scope.owner.is_some(),
                        doc_ids: vec![id.to_owned()],
                    },
                )
            }))?;
            if more {
                view::changed(&scope);
            } else {
                crate::services::tentagraf::release_write_memory(&index.key);
            }
            Ok(more)
        })
        .await;
        work.indexing.store(false, Ordering::Release);
        if matches!(result, Ok(Ok(true))) {
            work.wake.notify_one();
        } else if !matches!(result, Ok(Ok(false))) {
            tracing::warn!("knowledge model indexing deferred");
        }
    });
}

async fn run(scope: Scope, work: Arc<Work>) {
    use tokio::time::{interval_at, Instant, MissedTickBehavior};
    let period = Duration::from_secs(5);
    let mut poll = interval_at(Instant::now() + period, period);
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        // Edits must not postpone a due job or swallow the completion signal
        // from the previous one. Only an index turn opens the model DB pool.
        let index_due = tokio::select! {
            biased;
            _ = poll.tick() => true,
            _ = work.wake.notified() => true,
            _ = work.edited.notified() => false,
        };
        if !scope.current(&work) {
            return;
        }
        let opens = work.opens.load(std::sync::atomic::Ordering::Relaxed);
        let key = scope.clone();
        let phrase = work.phrase_reader.lock().take();
        let user = tokio::task::spawn_blocking(move || {
            let candidates: Vec<String> = match &key.owner {
                Some(user) => vec![user.clone()],
                None => ACTIVE
                    .lock()
                    .keys()
                    .filter(|s| s.org == key.org && s.addon == key.addon && s.source == key.source)
                    .filter_map(|s| s.owner.clone())
                    .collect(),
            };
            let users = candidates.iter().map(String::as_str).collect::<Vec<_>>();
            let manager = background::manager()?;
            let local = ui_session::global_registry()
                .map(|registry| registry.connections_with_panel(&users, &key.org, &key.addon, None))
                .unwrap_or_default()
                .into_iter()
                .filter(|c| {
                    manager
                        .permission_checker()
                        .check(&key.addon, &c.user_id, "knowledge.read", None)
                        .is_granted()
                        && crate::db::repository::is_active_org_member(
                            &manager.db,
                            &key.org,
                            &c.user_id,
                        )
                        .unwrap_or(false)
                        && crate::db::repository::is_addon_visible_to_user(
                            &manager.db,
                            &key.addon,
                            &c.user_id,
                        )
                        .unwrap_or(false)
                })
                .map(|c| c.user_id.clone());
            // Any reader can refresh the text index. Prefer the first writer
            // so a read-only panel cannot starve the shared model queue.
            // A one-shot phrase can reach a storage authority with no open
            // panel or streaming view. Recheck that reader for this turn.
            let requested = phrase
                .filter(|viewer| viewer.permissions(&manager, false).is_ok())
                .map(|viewer| viewer.user);
            let mut reader = None;
            for user in view::remote_readers(&key).chain(local).chain(requested) {
                if manager
                    .permission_checker()
                    .check(&key.addon, &user, "knowledge.write", None)
                    .is_granted()
                {
                    return Some(user);
                }
                reader.get_or_insert(user);
            }
            reader
        })
        .await
        .ok()
        .flatten();
        let Some(user) = user else {
            let mut active = ACTIVE.lock();
            if !active.get(&scope).is_some_and(|w| Arc::ptr_eq(w, &work)) {
                return;
            }
            if opens != work.opens.load(std::sync::atomic::Ordering::Relaxed) {
                // A new open may have raced the session lookup.
                work.wake.notify_one();
            } else if !work.indexing.load(std::sync::atomic::Ordering::Acquire)
                && !work
                    .retain_until
                    .lock()
                    .is_some_and(|until| until > std::time::Instant::now())
            {
                active.remove(&scope);
                return;
            }
            continue;
        };
        if !work.pending.lock().is_empty() {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let Ok(permit) = SLOTS.acquire().await else {
                return;
            };
            let key = scope.clone();
            let worker = work.clone();
            let reader = user.clone();
            let result = tokio::task::spawn_blocking(move || {
                let _slot = permit;
                let manager =
                    background::manager().ok_or_else(|| anyhow::anyhow!("manager stopped"))?;
                key.refresh_pending(&manager, &worker, &reader)
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                tracing::warn!(addon = %scope.addon, "knowledge refresh failed; retrying");
                work.pending.lock().scan = true;
                tokio::time::sleep(Duration::from_secs(10)).await;
                work.wake.notify_one();
                continue;
            }
        }
        if index_due {
            schedule_index(&scope, &work, &user);
        }
    }
}

fn refresh(
    manager: &super::AddonManager,
    scope: &Scope,
    user: &str,
    pending: Pending,
    busy_timeout: Duration,
) -> Result<()> {
    let _guard = STORAGE
        .try_read()
        .ok_or_else(crate::project_studio::knowledge::access_denied)?;
    ensure!(!storage_sql::addon_storage_frozen(), "storage moving");
    if crate::db::repository::get_addon_enabled(&manager.db, &scope.addon)? != Some(true)
        || !manager
            .permission_checker()
            .check(&scope.addon, user, "knowledge.read", None)
            .is_granted()
    {
        return Err(crate::project_studio::knowledge::access_denied());
    }
    let mut store = scope.open_source(busy_timeout)?;
    if manager.refresh_knowledge(&mut store, user, (!pending.scan).then_some(&pending.ids))? > 0 {
        view::changed(scope);
    }
    Ok(())
}
