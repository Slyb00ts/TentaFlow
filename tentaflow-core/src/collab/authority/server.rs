// ============ File: collab/authority/server.rs - Authorize the peer and host its document on a virtual room connection ============

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use iroh::endpoint::{RecvStream, SendStream};
use tentaflow_sdk_spec::protocol::collab::COLLAB_CORE_PART_PENDING_MAX_BYTES;
use tentaflow_sdk_spec::{
    CollabAccess, CollabAccessInput, CollabAccessQuery, CollabApplyInput, CollabApplyMode,
    CollabApplyOutput, CollabCloseReason, CollabFrame, CollabOpenInput, CollabOpenOutput, TraceId,
};
use tokio::sync::Semaphore;

use super::{
    handle_id, receive, same_environment, send_bytes, Operation, Reply, Request, RoomCommand,
    HEADER_MAX, OPEN_TIMEOUT, RECHECK,
};
use crate::addon::host_functions::collab::{apply_input, create_row_of};
use crate::collab::{
    global,
    handles::{BrowserOpens, CollabOutbox, PanelRef},
    hooks, store, validate_doc_id, CollabError, CollabStoreDecl, OpenRequest, RoomKey,
};
use crate::db::{repository, DbPool};

mod archive;
mod knowledge;
pub(crate) use knowledge::KnowledgePeer;

pub(super) type Current = Arc<dyn Fn() -> bool + Send + Sync>;

// Each authority stream holds one connection outbox. The room's own
// participant limit and this process limit apply independently.
static HEADERS: Semaphore = Semaphore::const_new(16);
static SESSIONS: Semaphore = Semaphore::const_new(256);
// A gateway holds a local query permit while waiting on its storage
// node. Separate inbound reads so two gateways can serve one another.
static PROJECT_READS: Semaphore = Semaphore::const_new(2);
static CONNECTIONS: AtomicU64 = AtomicU64::new(1 << 63);

pub(in crate::collab) struct Grant {
    db: DbPool,
    local: String,
    peer: String,
    current: Current,
    key: RoomKey,
    user: String,
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grant")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

// Only a definitive refusal discards the browser's live document. An
// indeterminate check must stop the session but allow its edits to rejoin.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct Denied(&'static str);

#[derive(Debug, thiserror::Error)]
#[error("room authority changed")]
struct Moved;

pub(crate) fn authorize_actor(
    db: &DbPool,
    peer: &str,
    org: &str,
    addon: &str,
    user: &str,
    permissions: &[&str],
) -> Result<()> {
    ensure!(
        same_environment(db, peer)?,
        Denied("different room environment")
    );
    // A trusted Core may assert a user only for a node that this
    // authority has assigned to that user. The caller cannot supply a
    // node id, an admin flag, a store declaration or a display name.
    ensure!(
        repository::node_assigned_to_member(db, peer, org, user)?,
        Denied("unassigned room identity")
    );
    let exports = hooks::exports().context("room manager unavailable")?;
    ensure!(
        exports.permitted(addon, org, user, permissions)?,
        Denied("room permission denied")
    );
    if permissions
        .iter()
        .any(|p| matches!(*p, "collab" | "sql.read" | "sql.write"))
        && crate::addon::storage_sql::get_addon_pool(org, addon).is_none()
    {
        exports.prepare_storage(org, addon)?;
    }
    Ok(())
}

impl Grant {
    fn authorize(&self, write: bool) -> Result<(Arc<CollabStoreDecl>, u64)> {
        ensure!((self.current)(), "inactive room peer");
        let result = self.policy(write)?.context("room policy changed")?;
        ensure!((self.current)(), "inactive room peer");
        Ok(result)
    }

    fn policy(&self, write: bool) -> Result<Option<(Arc<CollabStoreDecl>, u64)>> {
        for _ in 0..2 {
            let epoch = repository::get_sync_permission_epoch(&self.db, &self.key.org_id)?;
            let result = self.check(write);
            if repository::get_sync_permission_epoch(&self.db, &self.key.org_id)? == epoch {
                return Ok(Some((result?, epoch)));
            }
        }
        Ok(None)
    }

    /// A disconnected client may already have handed off an edit. Its node
    /// and actor must still be authorized when that batch reaches the store.
    pub(in crate::collab) fn queued_epoch(
        &self,
        decl: &CollabStoreDecl,
    ) -> Result<u64, CollabError> {
        match self.policy(true) {
            Ok(Some((_, epoch))) => Ok(epoch),
            Ok(None) => Err(CollabError::Busy),
            Err(error) => {
                let exports = hooks::exports().ok_or(CollabError::Busy)?;
                exports
                    .local_store(&self.key, decl, None, None)
                    .map_err(CollabError::Write)?;
                if error.is::<Denied>() {
                    return Err(CollabError::Refused("authority_write_denied"));
                }
                Err(CollabError::Busy)
            }
        }
    }

    fn check(&self, write: bool) -> Result<Arc<CollabStoreDecl>> {
        let RoomKey {
            org_id: org,
            addon_id: addon,
            doc_id: doc,
        } = &self.key;
        let db = &self.db;
        authorize_actor(db, &self.peer, org, addon, &self.user, &["collab"])?;
        let decl = hooks::decl_of(org, addon).context("room store unavailable")?;
        self.require_authority(&decl.parent_table, "")?;
        for table in decl.core_tables() {
            self.require_authority(table, "")?;
        }
        if decl.file_store.is_some() {
            let store = crate::collab::tasks::attachment_store(org, addon, &decl)
                .context("missing attachment store")?;
            self.require_authority(&store.table, "")?;
        }
        self.check_document(&decl, doc, write)?;
        Ok(decl)
    }

    fn files(
        &self,
        decl: &CollabStoreDecl,
        write: bool,
    ) -> Result<crate::addon::files::FileStoreDecl> {
        let files =
            crate::collab::tasks::attachment_store(&self.key.org_id, &self.key.addon_id, decl)
                .context("missing attachment store")?;
        ensure!(
            repository::can_node_access_sync_resource(
                &self.db,
                &self.peer,
                &self.key.org_id,
                &self.key.addon_id,
                &files.table,
                "",
                if write { "write" } else { "read" },
            )?
            .allowed,
            Denied("attachment table access denied")
        );
        Ok(files)
    }

    fn require_authority(&self, table: &str, id: &str) -> Result<()> {
        let rule = repository::get_effective_sync_policy(
            &self.db,
            &self.key.org_id,
            &self.key.addon_id,
            table,
            id,
        )?
        .ok_or(Moved)?;
        ensure!(
            rule.is_enabled
                && rule.mode.is_authority_backed()
                && rule.authority_node_id.as_ref() == Some(&self.local),
            Moved
        );
        Ok(())
    }

    // Batch operations check the actor and table policy at both ends of
    // the same permission epoch. Each row still has its own routing and ACL.
    fn check_document(&self, decl: &CollabStoreDecl, doc: &str, write: bool) -> Result<()> {
        let db = &self.db;
        let org = &self.key.org_id;
        let addon = &self.key.addon_id;
        let rowid = if doc.is_empty() {
            None
        } else {
            self.require_authority(&decl.parent_table, doc)?;
            let pool =
                store::pool(&self.key).map_err(|_| anyhow::anyhow!("room store unavailable"))?;
            let conn = pool.get().map_err(|_| anyhow::anyhow!("room store busy"))?;
            store::parent_rowid(&conn, decl, doc)
                .map_err(|_| anyhow::anyhow!("invalid room parent"))?
        };
        if let Some(id) = rowid {
            self.require_authority(&decl.parent_table, &id.to_string())?;
        }
        for action in ["read"].into_iter().chain(write.then_some("write")) {
            let node_allowed = |resource: &str| {
                repository::can_node_access_sync_resource(
                    db,
                    &self.peer,
                    org,
                    addon,
                    &decl.parent_table,
                    resource,
                    action,
                )
                .map(|decision| decision.allowed)
            };
            ensure!(
                node_allowed(doc)? || (!doc.is_empty() && node_allowed("")?),
                Denied("room node permission denied")
            );
            let physical = rowid.map(|id| id.to_string());
            for id in [Some(doc), physical.as_deref()].into_iter().flatten() {
                if repository::get_sync_resource_acl(db, org, addon, &decl.parent_table, id)?
                    .is_some()
                {
                    ensure!(
                        repository::can_user_access_sync_resource(
                            db,
                            &self.user,
                            org,
                            addon,
                            &decl.parent_table,
                            id,
                            action
                        )?
                        .allowed,
                        Denied("document ACL denied")
                    );
                }
            }
        }
        Ok(())
    }

    fn refresh(&self, connection: u64, id: u64, write: bool) -> bool {
        let reason = match self.authorize(write) {
            Ok(_) => return true,
            Err(error) if error.is::<Denied>() => CollabCloseReason::Revoked,
            Err(error) if error.is::<Moved>() => CollabCloseReason::RemoteStorage,
            Err(_) => CollabCloseReason::Unavailable,
        };
        let service = global();
        if let Some(handle) = service.own_handle(connection, id) {
            if let Some(room) = service.room_of(&handle) {
                let fx = room.close_participants_handle(&handle, reason);
                service.apply(&room, fx);
            }
        }
        false
    }

    fn access(&self, decl: &CollabStoreDecl) -> Result<CollabAccess> {
        let exports = hooks::exports().context("room manager unavailable")?;
        let input = CollabAccessInput {
            store: decl.name.clone(),
            queries: vec![CollabAccessQuery {
                doc_id: self.key.doc_id.clone(),
                user_id: self.user.clone(),
            }],
        };
        exports
            .access(&self.key.addon_id, &self.key.org_id, &input)?
            .answers
            .into_iter()
            .find(|answer| answer.doc_id == self.key.doc_id && answer.user_id == self.user)
            .and_then(|answer| answer.access)
            .context(Denied("room not accessible"))
    }

    fn allow_create(&self, decl: &CollabStoreDecl) -> Result<()> {
        ensure!(
            repository::can_node_access_sync_resource(
                &self.db,
                &self.peer,
                &self.key.org_id,
                &self.key.addon_id,
                &decl.parent_table,
                "",
                "write"
            )?
            .allowed,
            Denied("parent creation denied")
        );
        Ok(())
    }

    fn apply(&self, id: TraceId, input: CollabApplyInput) -> Result<Reply> {
        let (decl, epoch) = match self.authorize(true) {
            Ok(grant) => grant,
            Err(error) if error.is::<Denied>() => return Err(error),
            Err(_) => return Ok(Reply::Busy),
        };
        let receipt = store::Receipt::new(&self.peer, &self.user, id, &input, epoch)
            .map_err(|_| anyhow::anyhow!("invalid write request"))?;
        if input.create_row.is_some() {
            ensure!(
                input.mode == CollabApplyMode::Create,
                "invalid parent creation"
            );
            self.allow_create(&decl)?;
        } else {
            match self.access(&decl) {
                Ok(CollabAccess::Write) => {}
                Err(error) if !error.is::<Denied>() => return Ok(Reply::Busy),
                _ => return Ok(Reply::Denied),
            }
        }
        ensure!((self.current)(), "stale write request");
        Ok(
            match apply_input(
                self.key.clone(),
                decl,
                self.user.clone(),
                input,
                Some(receipt),
            ) {
                Ok((status, content_sha256)) => Reply::Applied(CollabApplyOutput {
                    status,
                    content_sha256,
                }),
                Err(CollabError::TooLarge | CollabError::NoteFull) => Reply::TooLarge,
                Err(error) if error.is_retryable() => Reply::Busy,
                Err(_) => Reply::Denied,
            },
        )
    }

    fn index_shares(
        &self,
        input: tentaflow_sdk_spec::protocol::knowledge::KnowledgeShareApplyInput,
    ) -> Result<Reply> {
        let org = &self.key.org_id;
        let addon = &self.key.addon_id;
        ensure!(
            crate::addon::knowledge::valid_share_update(&input),
            "invalid index request"
        );
        let (decl, epoch) = self.authorize(true)?;
        authorize_actor(
            &self.db,
            &self.peer,
            org,
            addon,
            &self.user,
            &["knowledge.read", "knowledge.write", "sql.read"],
        )?;
        for id in &input.doc_ids {
            self.check_document(&decl, id, true)?;
        }
        ensure!(self.authorize(true)?.1 == epoch, "document policy changed");
        crate::addon::knowledge::index_shares(&self.db, org, addon, &self.user, input)?;
        ensure!(self.authorize(true)?.1 == epoch, "document policy changed");
        Ok(Reply::Indexed)
    }

    fn project_notes(&self, source: &str, project: &str, after: &str) -> Result<Reply> {
        ensure!(
            !source.is_empty()
                && source.len() <= 256
                && !project.is_empty()
                && project.len() <= 256
                && (after.is_empty() || validate_doc_id(after).is_ok()),
            "invalid project page"
        );
        let org = &self.key.org_id;
        let addon = &self.key.addon_id;
        let (decl, epoch) = self.authorize(false)?;
        let permitted = || {
            authorize_actor(
                &self.db,
                &self.peer,
                org,
                addon,
                &self.user,
                &["knowledge.read", "projects.read", "sql.read"],
            )
        };
        permitted()?;
        let rows = crate::addon::knowledge::project::authority_notes(
            org, addon, &self.user, source, project, &self.peer, after,
        )?;
        let mut page = Vec::new();
        for row in rows {
            match self.check_document(&decl, &row.id, false) {
                Ok(()) => page.push(row),
                Err(e) if e.is::<Denied>() => continue,
                _ => anyhow::bail!("project storage changed"),
            }
            if page.len() == super::PROJECT_PAGE {
                break;
            }
        }
        permitted()?;
        ensure!(self.authorize(false)?.1 == epoch, "project policy changed");
        Ok(Reply::ProjectNotes(page))
    }

    fn recheck(&self) -> Result<Reply> {
        let (decl, _) = self.authorize(true)?;
        let exports = hooks::exports().context("room manager unavailable")?;
        Ok(Reply::Rechecked(hooks::recheck_access(
            &*exports,
            &decl,
            &self.key.org_id,
            &self.key.addon_id,
        )))
    }

    fn open(
        self: &Arc<Self>,
        panel: String,
        epoch: u64,
        browser: bool,
        input: CollabOpenInput,
    ) -> Result<Session> {
        ensure!(
            !panel.is_empty() && panel.len() <= 256 && epoch != 0,
            "invalid panel binding"
        );
        ensure!(
            !browser || input.create_row.is_none(),
            "browser cannot create parent"
        );
        let mut access = input.access;
        let (decl, _) = self.authorize(!browser && access == CollabAccess::Write)?;
        if browser && access == CollabAccess::Write {
            if self.access(&decl)? == CollabAccess::Read {
                access = CollabAccess::Read;
            } else if let Err(error) = self.authorize(true) {
                if !error.is::<Denied>() {
                    return Err(error);
                }
                access = CollabAccess::Read;
            }
        }
        if input.create_row.is_some() {
            ensure!(access == CollabAccess::Write, "read-only draft");
            self.allow_create(&decl)?;
        }
        let create_row = input
            .create_row
            .map(create_row_of)
            .transpose()
            .map_err(|_| anyhow::anyhow!("invalid parent"))?;
        let service = global();
        let connection = CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        let mut session = Session {
            connection,
            outbox: service.register_connection(connection, &self.user),
            handle: 0,
            client: 0,
            access,
        };
        let mirror = BrowserOpens::new(connection);
        {
            let mut state = mirror.lock();
            state.panel_opening(&self.key.addon_id, &panel, epoch);
            ensure!(
                state.commit_ready(&self.key.addon_id, &panel, epoch),
                "invalid room panel"
            );
        }
        let org = self.key.org_id.clone();
        // One stream can never open another document or invent a panel.
        service.attach_browser(
            connection,
            mirror,
            Arc::new(|_, _| Err(CollabCloseReason::Revoked)),
            Arc::new(move || Some(org.clone())),
        );
        (session.handle, session.client) = service
            .open(OpenRequest {
                key: self.key.clone(),
                decl,
                user_id: self.user.clone(),
                name: super::super::user_name(&self.user),
                connection_id: connection,
                panel: PanelRef {
                    addon_id: self.key.addon_id.clone(),
                    panel_id: panel,
                    epoch,
                },
                accept_opening: false,
                access,
                create_row,
            })
            .map_err(|_| anyhow::anyhow!("authority refused room"))?;
        service
            .own_handle(connection, session.handle)
            .context("closed authority handle")?
            .authority
            .set(self.clone())
            .map_err(|_| anyhow::anyhow!("duplicate authority binding"))?;
        super::files::bind(
            session.handle,
            connection,
            self.peer.clone(),
            self.current.clone(),
        );
        Ok(session)
    }
}

struct Session {
    connection: u64,
    outbox: Arc<CollabOutbox>,
    handle: u64,
    client: u64,
    access: CollabAccess,
}

impl Drop for Session {
    fn drop(&mut self) {
        super::files::unbind(self.handle, self.connection);
        global().drop_connection(self.connection);
        crate::addon::files::store::release_connection(self.connection);
    }
}

pub(crate) async fn serve(
    db: DbPool,
    local: String,
    peer: String,
    current: Current,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<()> {
    ensure!(current(), "stale room connection");
    let header = HEADERS.try_acquire().context("room handshake busy")?;
    let start: Request =
        tokio::time::timeout(OPEN_TIMEOUT, receive(&mut recv, HEADER_MAX)).await??;
    ensure!(
        [&start.org, &start.addon, &start.user]
            .iter()
            .all(|s| !s.is_empty() && s.len() <= 256),
        "invalid room identity"
    );
    let doc = match &start.operation {
        Operation::Observe { .. } => {
            drop(header);
            return super::panel::serve(db, local, peer, current, start, send, recv).await;
        }
        // The empty resource identifies the parent table. Each candidate
        // is authorized again by logical id and physical row before sending.
        Operation::ProjectNotes { .. }
        | Operation::Knowledge { .. }
        | Operation::Source { .. }
        | Operation::IndexShares(_)
        | Operation::Archive { .. }
        | Operation::KnowledgeView { .. } => String::new(),
        Operation::Open { input, .. } => input.doc_id.clone(),
        Operation::Apply { input, .. } => input.doc_id.clone(),
        Operation::Recheck { doc } | Operation::Attachment { doc, .. } => doc.clone(),
    };
    let _slot = SESSIONS.try_acquire().context("room authority busy")?;
    if !matches!(
        start.operation,
        Operation::ProjectNotes { .. }
            | Operation::Knowledge { .. }
            | Operation::Source { .. }
            | Operation::IndexShares(_)
            | Operation::Archive { .. }
            | Operation::KnowledgeView { .. }
    ) {
        validate_doc_id(&doc).map_err(|_| anyhow::anyhow!("invalid room id"))?;
    }
    let grant = Arc::new(Grant {
        db,
        local,
        peer,
        current: current.clone(),
        user: start.user,
        key: RoomKey {
            org_id: start.org,
            addon_id: start.addon,
            doc_id: doc,
        },
    });
    let session = match start.operation {
        Operation::Archive { store } => {
            drop(header);
            return archive::serve(grant, store, send, recv).await;
        }
        Operation::KnowledgeView { input, projects } => {
            drop(header);
            return knowledge::serve(grant, input, projects, send, recv).await;
        }
        Operation::Open {
            panel,
            epoch,
            browser,
            input,
        } => {
            let grant = grant.clone();
            tokio::task::spawn_blocking(move || grant.open(panel, epoch, browser, input)).await??
        }
        operation => {
            let cancel = matches!(
                &operation,
                Operation::Knowledge {
                    input: super::KnowledgeRequest::Phrase(_),
                    ..
                }
            )
            .then(tokio_util::sync::CancellationToken::new);
            let project_read = matches!(
                operation,
                Operation::ProjectNotes { .. }
                    | Operation::Knowledge { .. }
                    | Operation::Source { .. }
            );
            if project_read {
                // Reads have their own bounded workers. Their queue must
                // leave handshake slots free for interactive room opens.
                drop(header);
            }
            let run = async {
                let permit = if project_read {
                    Some(tokio::time::timeout(OPEN_TIMEOUT, PROJECT_READS.acquire()).await??)
                } else {
                    None
                };
                let cancelled = cancel.clone();
                let reply = tokio::task::spawn_blocking(move || {
                    // A cancelled async caller cannot release a slot while
                    // SQLite is still finishing the current page.
                    let _permit = permit;
                    match operation {
                        Operation::Apply { id, input } => grant.apply(id, input),
                        Operation::Recheck { .. } => grant.recheck(),
                        Operation::IndexShares(input) => grant.index_shares(input),
                        Operation::Source { input, projects } => {
                            knowledge::source(grant, input, projects).map(Reply::Source)
                        }
                        Operation::Knowledge { input, projects } => {
                            knowledge::request(grant, input, projects, cancelled.as_ref())
                                .map(Reply::Knowledge)
                        }
                        Operation::ProjectNotes {
                            source,
                            project,
                            after,
                        } => grant.project_notes(&source, &project, &after),
                        Operation::Attachment {
                            handle, payload, ..
                        } => {
                            let request = crate::mesh::cbor::decode(&payload)?;
                            let write = matches!(
                                request,
                                tentaflow_protocol::AddonDocumentPayload::UploadChunkRequest(_)
                            );
                            let (decl, _) = grant.authorize(write)?;
                            grant.files(&decl, write)?;
                            super::files::serve(
                                &grant.peer,
                                &grant.key,
                                &grant.user,
                                handle,
                                request,
                            )
                        }
                        Operation::Open { .. }
                        | Operation::Archive { .. }
                        | Operation::Observe { .. }
                        | Operation::KnowledgeView { .. } => {
                            anyhow::bail!("unexpected room request")
                        }
                    }
                })
                .await?
                .unwrap_or(Reply::Denied);
                Ok::<_, anyhow::Error>(reply)
            };
            let reply = if let Some(token) = &cancel {
                tokio::select! {
                    biased;
                    _ = send.stopped() => {
                        token.cancel();
                        return Ok(());
                    }
                    result = run => result?,
                }
            } else {
                run.await?
            };
            ensure!(current(), "stale room connection");
            send_bytes(&mut send, &minicbor::to_vec(reply)?).await?;
            send.finish()?;
            return Ok(());
        }
    };
    drop(header);
    ensure!(current(), "stale room connection");
    let response = CollabOpenOutput {
        handle: session.handle,
        client_id: session.client,
    };
    send_bytes(&mut send, &minicbor::to_vec(response)?).await?;

    let incoming = async {
        loop {
            let command: RoomCommand =
                receive(&mut recv, COLLAB_CORE_PART_PENDING_MAX_BYTES).await?;
            ensure!(current(), "stale room connection");
            let mut frame = match command {
                RoomCommand::Frame(frame) => frame,
                RoomCommand::Dictated(handle) => {
                    ensure!(handle == session.handle, "wrong dictation handle");
                    let service = global();
                    let h = service
                        .handle_of(session.connection, handle)
                        .context("closed room")?;
                    let room = service.room_of(&h).context("missing room")?;
                    let exports = hooks::exports().context("missing addon manager")?;
                    if crate::collab::tasks::dictation_allowed(&*exports, &h, &room.decl) {
                        crate::collab::transcript_inserted(&room, h.user_id.clone());
                    }
                    continue;
                }
            };
            ensure!(
                frame.from_client() && handle_id(&mut frame).copied() == Some(session.handle),
                "wrong room handle"
            );
            ensure!(
                !matches!(frame, CollabFrame::Transcribe { .. }),
                "gateway-local recording"
            );
            let leaving = matches!(frame, CollabFrame::Leave { .. });
            global()
                .on_frame(session.connection, frame)
                .map_err(|_| anyhow::anyhow!("room command refused"))?;
            if leaving {
                return Ok(());
            }
        }
    };
    let outgoing = async {
        while let Some(bytes) = session.outbox.next().await {
            ensure!(current(), "stale room connection");
            send_bytes(&mut send, &bytes).await?;
            if matches!(
                minicbor::decode::<CollabFrame>(&bytes),
                Ok(CollabFrame::Closed { .. })
            ) {
                send.finish()?;
                break;
            }
        }
        Ok(())
    };
    let watch = async {
        while current() {
            tokio::time::sleep(RECHECK).await;
            let grant = grant.clone();
            let write = session.access == CollabAccess::Write;
            let (connection, id) = (session.connection, session.handle);
            if !tokio::task::spawn_blocking(move || grant.refresh(connection, id, write)).await? {
                // The outgoing loop owns the final Closed and stream finish.
                // Exiting here would look like a network interruption.
                return std::future::pending().await;
            }
        }
        anyhow::bail!("room authority unavailable");
    };
    tokio::select! {
        result = incoming => result,
        result = outgoing => result,
        result = watch => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collab::tests::{
        addon, client, create, decl, frames, open, with_tmp_home, TaskExports,
    };

    #[test]
    fn assignment_revocation_closes_only_the_forwarded_handle_after_cold_start() {
        with_tmp_home(|| {
            let (pool, key) = addon("room-authority");
            pool.get()
                .unwrap()
                .execute("INSERT INTO docs(id) VALUES (?1)", [&key.doc_id])
                .unwrap();
            drop(pool);
            let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
            let user = repository::create_user_account(
                &db,
                "writer",
                "hash",
                "Writer",
                "writer@example.com",
            )
            .unwrap();
            repository::set_user_role(&db, &user, "admin").unwrap();
            crate::services::org::repo::add_membership(
                &db,
                &key.org_id,
                &user,
                "role-org-admin",
                "system",
            )
            .unwrap();
            let peer = "gateway";
            repository::add_trusted_node(&db, peer, "gateway-pub", peer, "authority", None)
                .unwrap();
            repository::set_trusted_node_environment(&db, peer, Default::default()).unwrap();
            for node in [peer, "authority"] {
                repository::upsert_sync_node_identity(
                    &db, node, node, "ed25519", node, "server", "trusted", None, "standard",
                )
                .unwrap();
            }
            repository::assign_node_to_user(&db, peer, &user, "allowed", None).unwrap();
            db.write().unwrap().execute(
                "INSERT INTO addons (addon_id, name, version, package_id, package_version, is_enabled, installed_bundle_hash, manifest_json)
                 VALUES (?1, ?1, '1', ?1, '1', 1, 'bundle', '{}')",
                [&key.addon_id],
            ).unwrap();
            repository::upsert_sync_policy(
                &db,
                "room",
                &key.org_id,
                &key.addon_id,
                None,
                None,
                "authority_write",
                Some("authority"),
                None,
                true,
            )
            .unwrap();
            for action in ["read", "write"] {
                repository::grant_sync_explicit_share(
                    &db,
                    &key.org_id,
                    &key.addon_id,
                    "docs",
                    "",
                    "node",
                    peer,
                    action,
                    None,
                )
                .unwrap();
            }
            let (connection, handle, client_id) = open(&key, &user, CollabAccess::Write);
            let (other, reader, _) = open(&key, "local", CollabAccess::Read);
            let (moving, moved, _) = open(&key, &user, CollabAccess::Write);
            frames(moving);
            frames(connection);
            let grant = Arc::new(Grant {
                db: db.clone(),
                local: "authority".into(),
                peer: peer.into(),
                current: Arc::new(|| true),
                key: key.clone(),
                user: user.clone(),
            });
            hooks::register_store(&key.org_id, &key.addon_id, Some((*decl()).clone()));
            crate::addon::storage_sql::close_addon_db(&key.org_id, &key.addon_id);
            hooks::set_exports(Arc::new(TaskExports::with(&["collab"])));
            let active = grant.authorize(true);
            let relocate = |destination| {
                repository::upsert_sync_policy(
                    &db,
                    "room",
                    &key.org_id,
                    &key.addon_id,
                    None,
                    None,
                    "authority_write",
                    Some(destination),
                    None,
                    true,
                )
                .unwrap()
            };
            relocate(peer);
            let moved_retained = grant.refresh(moving, moved, true);
            relocate("authority");
            let writer = global().handle_of(connection, handle).unwrap();
            writer.authority.set(grant.clone()).unwrap();
            let room = global().room_of(&writer).unwrap();
            let queued = room.client_update(
                &writer,
                1,
                create(&client(client_id, &[]), "pending"),
                0,
                std::time::Instant::now(),
            );
            assert!(queued.flush_later || queued.flush_now);
            repository::revoke_node_user_assignment(&db, peer, &user, "allowed").unwrap();
            let flushed = crate::collab::write_batch(&room);
            let retained = grant.refresh(connection, handle, true);
            hooks::clear_exports();
            active.expect("authority must activate the persisted store without a local UI");
            assert!(flushed.reload && !flushed.retry);
            let rows: i64 = store::pool(&key)
                .unwrap()
                .get()
                .unwrap()
                .query_row("SELECT COUNT(*) FROM doc_updates", [], |row| row.get(0))
                .unwrap();
            assert_eq!(
                rows, 0,
                "an assignment revoked before flush cannot authorize a batch"
            );
            assert!(!moved_retained);
            assert_eq!(
                frames(moving),
                [CollabFrame::Closed {
                    handle: moved,
                    reason: CollabCloseReason::RemoteStorage,
                }]
            );
            global().drop_connection(moving);
            assert!(!retained);
            assert_eq!(
                frames(connection),
                [CollabFrame::Closed {
                    handle,
                    reason: CollabCloseReason::Revoked,
                }]
            );
            assert!(global().handle_of(other, reader).is_some());
            global().drop_connection(connection);
            global().drop_connection(other);
            global().release(&key);
        });
    }
}
