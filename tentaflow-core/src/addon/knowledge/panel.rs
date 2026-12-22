// ============ File: panel.rs - Route interactive index queries to the node holding the source ============

use std::sync::Arc;

use anyhow::{ensure, Result};
use minicbor::{Decode, Encode};
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeGraphSetting, KnowledgeSearchInput, KnowledgeSearchResult, KnowledgeStatus,
    KnowledgeStatusInput,
};
use tokio_util::sync::CancellationToken;

use super::{
    addon_index, background, check_permission,
    reader::{Grants, Viewer},
    storage_sql, storage_target, view, AbiError, AddonSource, AddonState, ACTIVE, STORAGE,
};
use crate::addon::{host_functions::sql::run_async, AddonManager};
use crate::collab::authority::{KnowledgePeer, Remote};
use crate::project_studio::knowledge::{access_denied, MAX_TOP_K};

#[derive(Encode, Decode)]
pub(crate) enum KnowledgeRequest {
    #[n(0)]
    Status(#[n(0)] KnowledgeStatusInput),
    #[n(1)]
    SetGraph(#[n(0)] KnowledgeGraphSetting),
    #[n(2)]
    Phrase(#[n(0)] KnowledgeSearchInput),
}

#[derive(Encode, Decode)]
pub(crate) enum KnowledgeReply {
    #[n(0)]
    Status(#[n(0)] KnowledgeStatus),
    #[n(1)]
    Saved,
    #[n(2)]
    Matches(#[n(0)] KnowledgeSearchResult),
}

impl KnowledgeRequest {
    fn source(&self) -> &str {
        match self {
            Self::Status(input) => &input.source,
            Self::SetGraph(input) => &input.source,
            Self::Phrase(input) => &input.source,
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Status(input) => {
                input.doc_ids.len() <= 256
                    && input
                        .doc_ids
                        .iter()
                        .all(|id| !id.is_empty() && id.len() <= 256 && !id.contains('\0'))
            }
            Self::SetGraph(_) => true,
            Self::Phrase(input) => {
                (1..=MAX_TOP_K).contains(&u64::from(input.limit))
                    && !input.phrase.trim().is_empty()
                    && input.phrase.len() <= 1024
                    && !input.phrase.contains('\0')
            }
        }
    }

    pub(super) fn call(self, state: &AddonState) -> Result<KnowledgeReply, AbiError> {
        if !self.valid() {
            return Err(AbiError::Operation);
        }
        let source = self.source().to_owned();
        let caller = match &self {
            Self::Status(_) => super::interactive_user(state, "knowledge.read")
                .filter(|_| state.manifest.knowledge_sources.contains(&source)),
            Self::SetGraph(_) => super::panel_caller(state, &source, "knowledge.write")
                .filter(|_| check_permission(state, "knowledge.read", None)),
            Self::Phrase(_) => super::panel_caller(state, &source, "knowledge.read"),
        };
        let (org, user) = caller.ok_or(AbiError::Permission)?;
        let manager = background::manager()
            .filter(|m| Arc::ptr_eq(&m.db, &state.db))
            .ok_or(AbiError::NoAvailableTarget)?;
        let viewer = Viewer {
            org: org.into(),
            addon: state.addon_id.clone(),
            user: user.into(),
            source,
            peer: None,
        };
        let cancel = state
            .call_provenance
            .ui
            .as_ref()
            .and_then(|stamp| stamp.ticket.read.get())
            .filter(|_| matches!(self, Self::Phrase(_)))
            .map(|read| &read.cancelled);
        let mut reply = match storage_target(state, org)? {
            None => self.execute(&manager, &viewer, cancel),
            Some((node, mesh)) => {
                let remote = Remote::new(state.db.clone(), node, mesh)
                    .map_err(|_| AbiError::NoAvailableTarget)?;
                let projects = if matches!(self, Self::Phrase(_)) {
                    viewer
                        .permissions(&manager, false)
                        .map_err(|_| AbiError::Permission)?
                        .projects
                        .into_keys()
                        .collect()
                } else {
                    Vec::new()
                };
                let result = run_async(async {
                    let request = remote.knowledge(org, &viewer.addon, user, self, projects);
                    let Some(cancel) = cancel else {
                        return request.await;
                    };
                    // Dropping the receive stream stops the corresponding
                    // authority read, including its wait for a worker slot.
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => anyhow::bail!("read cancelled"),
                        result = request => result,
                    }
                });
                if storage_target(state, org)?.is_none_or(|(node, _)| node != remote.peer) {
                    return Err(AbiError::NoAvailableTarget);
                }
                result
            }
        }
        .map_err(|error| {
            tracing::debug!(addon = %viewer.addon, %error, "knowledge panel request failed");
            AbiError::Operation
        })?;
        if super::interactive_user(state, "knowledge.read").is_none() {
            return Err(AbiError::Permission);
        }
        if let KnowledgeReply::Status(status) = &mut reply {
            status.can_set_graph &= check_permission(state, "knowledge.write", None);
            status.can_share_org =
                check_permission(state, &format!("{}.share_org", viewer.source), None);
            status.can_federate &= check_permission(state, "knowledge.federate", None)
                && check_permission(state, "projects.read", None)
                && crate::project_studio::db::pool().is_ok();
        }
        Ok(reply)
    }

    pub(crate) fn on_authority(
        self,
        peer: KnowledgePeer,
        cancel: Option<&CancellationToken>,
    ) -> Result<KnowledgeReply> {
        ensure!(self.valid(), "invalid knowledge request");
        let manager = background::manager().ok_or_else(access_denied)?;
        let viewer = Viewer::on_authority(peer, self.source().to_owned());
        self.execute(&manager, &viewer, cancel)
    }

    fn execute(
        self,
        manager: &AddonManager,
        viewer: &Viewer,
        cancel: Option<&CancellationToken>,
    ) -> Result<KnowledgeReply> {
        ensure!(
            !cancel.is_some_and(CancellationToken::is_cancelled),
            "read cancelled"
        );
        let grants = if matches!(self, Self::Phrase(_)) {
            viewer.permissions(manager, false)?
        } else {
            viewer.grants(manager, false)?
        };
        let _guard = STORAGE.try_read().ok_or_else(access_denied)?;
        ensure!(!storage_sql::addon_storage_frozen(), "storage moving");
        match self {
            Self::Status(input) => status(manager, viewer, grants, input),
            Self::SetGraph(input) => {
                addon_index::set_graph(
                    &manager.db,
                    &viewer.org,
                    &viewer.addon,
                    &viewer.source,
                    &viewer.user,
                    input.enabled,
                )?;
                // A scan skips unchanged revisions, including rows it has not
                // reached yet. Queue them durably even before the first scan.
                for shared in [false, true] {
                    let scope = viewer.scope(shared);
                    scope
                        .open_source(std::time::Duration::from_secs(5))?
                        .replan(&viewer.user, input.enabled)?;
                    view::changed(&scope);
                    if let Some(work) = ACTIVE.lock().get(&scope) {
                        work.wake.notify_one();
                    }
                }
                Ok(KnowledgeReply::Saved)
            }
            Self::Phrase(input) => {
                let matches = search_ids(manager, viewer, &grants, &input, cancel)?;
                ensure!(
                    viewer.permissions(manager, false)?.principals == grants.principals,
                    "knowledge access changed"
                );
                Ok(KnowledgeReply::Matches(matches))
            }
        }
    }
}

fn status(
    manager: &AddonManager,
    viewer: &Viewer,
    grants: Grants,
    input: KnowledgeStatusInput,
) -> Result<KnowledgeReply> {
    let allowed = |key| {
        manager
            .permission_checker()
            .check(&viewer.addon, &viewer.user, key, None)
            .is_granted()
    };
    let mut status = KnowledgeStatus {
        text_ready: true,
        embeddings: grants.embeddings.is_some(),
        generation: grants.generation.is_some(),
        graph_enabled: addon_index::graph_enabled(
            &manager.db,
            &viewer.org,
            &viewer.addon,
            &viewer.source,
            &viewer.user,
        )?,
        can_set_graph: allowed("knowledge.write"),
        // The gateway signs organization grants with its own local permission.
        can_share_org: false,
        can_federate: allowed("knowledge.federate")
            && allowed("projects.read")
            && crate::project_studio::db::pool().is_ok(),
        pending: Vec::new(),
    };
    let ids = serde_json::to_string(&input.doc_ids)?;
    for shared in [false, true] {
        let scope = viewer.scope(shared);
        if !scope.ready(super::Readiness::Published) {
            status.text_ready = false;
            continue;
        }
        if input.doc_ids.is_empty() {
            continue;
        }
        let conn = scope.read_db()?;
        let mut stmt = conn.prepare(
            "SELECT d.doc_id FROM kn_text_documents d JOIN kn_queue q USING(doc_id)
             WHERE d.owner=?1 AND d.doc_id IN (SELECT value FROM json_each(?2))",
        )?;
        let pending = stmt.query_map([&viewer.user, &ids], |r| r.get::<_, String>(0))?;
        for id in pending {
            let id = id?;
            if viewer.allowed_on_peer(&id)? {
                status.pending.push(id);
            }
        }
    }
    Ok(KnowledgeReply::Status(status))
}

fn search_ids(
    manager: &AddonManager,
    viewer: &Viewer,
    grants: &Grants,
    input: &KnowledgeSearchInput,
    cancel: Option<&CancellationToken>,
) -> Result<KnowledgeSearchResult> {
    let active = || !cancel.is_some_and(CancellationToken::is_cancelled);
    let refresh = |shared: bool, stale: &[String]| -> Result<()> {
        let scope = viewer.scope(shared);
        let work = scope.activate(&tokio::runtime::Handle::try_current()?, true);
        if !stale.is_empty() {
            work.request(Some(stale));
        }
        if !work.pending.lock().is_empty() {
            *work.phrase_reader.lock() = Some(viewer.clone());
            work.edited.notify_one();
        }
        Ok(())
    };
    let search = |shared: bool| -> Result<(Vec<String>, bool)> {
        ensure!(active(), "read cancelled");
        let scope = viewer.scope(shared);
        let mut pending = false;
        // Keep serving checked rows from each published snapshot while
        // either index catches up. The client can retry without a new edit.
        if !scope.ready(super::Readiness::CaughtUp) {
            pending = true;
            // Each corpus warms independently. No phrase read should wait
            // for a scan or an index writer, including on an authority.
            refresh(shared, &[])?;
            if !scope.ready(super::Readiness::Published) {
                return Ok((Vec::new(), true));
            }
        }
        let store = AddonSource::open(
            scope.read_db()?,
            &scope.org,
            &scope.addon,
            &scope.source,
            scope.owner.as_deref(),
        )?;
        let ids = store.search(
            &manager.db,
            &viewer.user,
            &grants.principals,
            &input.phrase,
            input.limit,
            |page| {
                let checked = store.check_page(
                    crate::sync::runtime::knowledge_identity(&manager.db),
                    &viewer.user,
                    &grants.principals,
                    page,
                    |request| {
                        ensure!(active(), "read cancelled");
                        manager.check_knowledge(&viewer.addon, &viewer.org, &viewer.user, request)
                    },
                )?;
                ensure!(active(), "read cancelled");
                if !checked.stale.is_empty() {
                    refresh(shared, &checked.stale)?;
                    pending = true;
                }
                // A missing posting may have crossed the private/shared
                // boundary. Repair both sides, but never start a different
                // user's private index or supply our credentials to it.
                for (owner, ids) in checked.missing_by_owner {
                    if !shared || owner == viewer.user {
                        refresh(!shared, &ids)?;
                    } else {
                        let private = super::Scope {
                            owner: Some(owner),
                            ..scope.clone()
                        };
                        if let Some(work) = ACTIVE.lock().get(&private) {
                            work.request(Some(&ids));
                        }
                    }
                }
                let mut allowed = checked.allowed;
                if viewer.peer.is_some() {
                    for (id, _, _) in page {
                        if allowed.contains(id) && !viewer.allowed_on_peer(id)? {
                            allowed.remove(id);
                        }
                    }
                }
                Ok(allowed)
            },
        )?;
        Ok((ids, pending))
    };
    let published = |shared| match search(shared) {
        Err(err)
            if matches!(
                err.downcast_ref::<rusqlite::Error>()
                    .and_then(storage_sql::store_outage),
                Some(storage_sql::StoreOutage::Busy)
            ) =>
        {
            Ok((Vec::new(), true))
        }
        result => result,
    };
    let (private, waiting_private) = published(false)?;
    let (shared, waiting_shared) = published(true)?;
    let pending = waiting_private || waiting_shared;
    // BM25 scores from independent corpora are not directly comparable.
    let mut ids = Vec::new();
    for i in 0..private.len().max(shared.len()) {
        for id in [private.get(i), shared.get(i)].into_iter().flatten() {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
            if ids.len() == input.limit as usize {
                return Ok(KnowledgeSearchResult { ids, pending });
            }
        }
    }
    Ok(KnowledgeSearchResult { ids, pending })
}
