// ============ File: collab/authority/client.rs - Bind a browser handle to a single ordered authority stream ============

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use iroh::endpoint::{RecvStream, SendStream};
use parking_lot::Mutex;
use tentaflow_sdk_spec::protocol::collab::{
    COLLAB_CORE_PART_PENDING_MAX_BYTES, COLLAB_FRAME_MAX_BYTES, COLLAB_PART_PENDING_MAX_BYTES,
};
use tentaflow_sdk_spec::{
    CollabAccess, CollabApplyInput, CollabApplyStatus, CollabCloseReason, CollabFrame,
    CollabOpenInput, CollabOpenOutput, CollabOpenRefusal, Hash32, TraceId,
};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use super::{
    decode_cbor_exact, handle_id, receive, same_environment, send_bytes, Operation, Reply, Request,
    RoomCommand, HEADER_MAX, OPEN_TIMEOUT, RECHECK, SEND_TIMEOUT,
};
use crate::addon::storage_sql_exec::StorageSqlError;
use crate::collab::{
    global,
    handles::{
        CollabConnection, CollabOutbox, Handle, OpensInner, Origin, OutboxKind, OutboxPush,
        PanelRef, PendingOpen, CONFIRM_DEADLINE, OUTBOX_MAX_FRAMES,
    },
    tasks,
    validate::{PartAssembler, Refusal},
    validate_doc_id, CollabError, OpenRequest, RoomKey,
};
use crate::db::DbPool;
use crate::mesh::iroh_manager::IrohMeshManager;

// Blocking WASM calls can outlive Tokio's timer driver. Check shutdown
// before constructing a timer and before each poll of the operation.
async fn while_running<T>(
    shutdown: CancellationToken,
    limit: Duration,
    request: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => anyhow::bail!("authority transport stopped"),
        result = async { tokio::time::timeout(limit, request).await? } => result,
    }
}

#[derive(Clone)]
pub struct Remote {
    pub(crate) peer: String,
    mesh: Arc<IrohMeshManager>,
    connection: u64,
}

/// The request side stays open for as long as the panel needs updates.
/// Dropping it also cancels a quiet search or a model stream on the peer.
pub(crate) struct KnowledgeStream {
    _send: SendStream,
    recv: RecvStream,
}

impl KnowledgeStream {
    pub(crate) async fn next(
        &mut self,
    ) -> Result<tentaflow_sdk_spec::protocol::knowledge::KnowledgeFrame> {
        receive(
            &mut self.recv,
            tentaflow_sdk_spec::protocol::knowledge::KNOWLEDGE_FRAME_MAX_BYTES,
        )
        .await
    }
}

struct Stream {
    send: SendStream,
    recv: RecvStream,
    opened: CollabOpenOutput,
}

impl Remote {
    pub(crate) fn new(
        db: DbPool,
        peer: String,
        mesh: Arc<IrohMeshManager>,
    ) -> Result<Self, StorageSqlError> {
        if !mesh
            .supports_document_feature(&peer, tentaflow_protocol::mesh::MESH_FEATURE_COLLAB_SESSION)
        {
            return Err(StorageSqlError::RemoteStorage);
        }
        let connection = mesh
            .collab_connection(&peer)
            .filter(|_| mesh.is_trusted(&peer) && same_environment(&db, &peer).unwrap_or(false))
            .ok_or(StorageSqlError::RemoteStorage)?;
        Ok(Self {
            peer,
            mesh,
            connection,
        })
    }

    pub(super) fn current(&self) -> bool {
        self.mesh.collab_connection(&self.peer) == Some(self.connection)
            && self.mesh.is_trusted(&self.peer)
    }

    /// A killed authority cannot send a QUIC close. Probe only from the
    /// periodic watches or outstanding requests after mesh traffic goes quiet.
    pub(crate) fn check_liveness(&self) -> bool {
        if !self.current() {
            return false;
        }
        self.mesh.check_silent_session(&self.peer);
        true
    }

    pub(super) async fn connect(&self, request: &Request) -> Result<(SendStream, RecvStream)> {
        if matches!(
            request.operation,
            Operation::ProjectNotes { .. }
                | Operation::IndexShares(_)
                | Operation::KnowledgeView { .. }
                | Operation::Knowledge { .. }
                | Operation::Source { .. }
        ) {
            ensure!(
                self.mesh.supports_document_feature(
                    &self.peer,
                    tentaflow_protocol::mesh::MESH_FEATURE_KNOWLEDGE
                ),
                "authority lacks the knowledge channel"
            );
        }
        if matches!(request.operation, Operation::Archive { .. }) {
            ensure!(
                self.mesh.supports_document_feature(
                    &self.peer,
                    tentaflow_protocol::mesh::MESH_FEATURE_ARCHIVE
                ),
                "authority lacks the archive channel"
            );
        }
        let bytes = minicbor::to_vec(request)?;
        ensure!(bytes.len() <= HEADER_MAX, "room request too large");
        let (mut send, recv) = self
            .mesh
            .open_collab_session(&self.peer, self.connection)
            .await?;
        send_bytes(&mut send, &bytes).await?;
        Ok((send, recv))
    }

    pub(super) async fn while_connected<T>(
        &self,
        limit: Duration,
        request: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        while_running(self.mesh.shutdown_token(), limit, async {
            tokio::pin!(request);
            loop {
                tokio::select! {
                    biased;
                    result = &mut request => return result,
                    _ = tokio::time::sleep(RECHECK) => ensure!(self.check_liveness(), "authority disconnected"),
                }
            }
        }).await
    }

    pub(super) async fn call(&self, request: &Request) -> Result<Reply> {
        self.while_connected(SEND_TIMEOUT, async {
            let (mut send, mut recv) = self.connect(request).await?;
            send.finish()?;
            let limit = match request.operation {
                Operation::Attachment { .. } => {
                    tentaflow_protocol::ADDON_FILE_READ_MAX_BYTES as usize + 4096
                }
                Operation::ProjectNotes { .. }
                | Operation::Knowledge { .. }
                | Operation::Source { .. } => HEADER_MAX,
                _ => 1024,
            };
            let reply = receive(&mut recv, limit).await?;
            ensure!(self.current(), "stale authority route");
            Ok(reply)
        })
        .await
    }

    pub(crate) async fn knowledge_view(
        &self,
        org: &str,
        addon: &str,
        user: &str,
        input: &tentaflow_sdk_spec::protocol::knowledge::KnowledgeViewInput,
        projects: Vec<String>,
    ) -> Result<KnowledgeStream> {
        let request = Request {
            org: org.into(),
            addon: addon.into(),
            user: user.into(),
            operation: Operation::KnowledgeView {
                input: input.clone(),
                projects,
            },
        };
        let (send, recv) = self
            .while_connected(OPEN_TIMEOUT, self.connect(&request))
            .await?;
        Ok(KnowledgeStream { _send: send, recv })
    }

    pub(crate) async fn knowledge(
        &self,
        org: &str,
        addon: &str,
        user: &str,
        input: super::KnowledgeRequest,
        projects: Vec<String>,
    ) -> Result<super::KnowledgeReply> {
        let request = Request {
            org: org.into(),
            addon: addon.into(),
            user: user.into(),
            operation: Operation::Knowledge { input, projects },
        };
        match self.call(&request).await? {
            Reply::Knowledge(reply) => Ok(reply),
            _ => anyhow::bail!("knowledge request refused"),
        }
    }

    pub(crate) async fn read_source(
        &self,
        org: &str,
        addon: &str,
        user: &str,
        input: super::SourceRequest,
        projects: Vec<String>,
    ) -> Result<super::SourceReply> {
        let request = Request {
            org: org.into(),
            addon: addon.into(),
            user: user.into(),
            operation: Operation::Source { input, projects },
        };
        match self.call(&request).await? {
            Reply::Source(reply) => Ok(reply),
            _ => anyhow::bail!("document source refused"),
        }
    }

    pub(crate) async fn index_shares(
        &self,
        org: &str,
        addon: &str,
        user: &str,
        input: tentaflow_sdk_spec::protocol::knowledge::KnowledgeShareApplyInput,
    ) -> Result<()> {
        let request = Request {
            org: org.into(),
            addon: addon.into(),
            user: user.into(),
            operation: Operation::IndexShares(input),
        };
        ensure!(
            matches!(self.call(&request).await?, Reply::Indexed),
            "authority indexing failed"
        );
        Ok(())
    }

    pub(crate) async fn project_notes(
        &self,
        org: &str,
        addon: &str,
        user: &str,
        source: &str,
        project: &str,
    ) -> Result<Vec<super::LinkedNote>> {
        let mut notes = Vec::new();
        let mut after = String::new();
        loop {
            let request = Request {
                org: org.into(),
                addon: addon.into(),
                user: user.into(),
                operation: Operation::ProjectNotes {
                    source: source.into(),
                    project: project.into(),
                    after: after.clone(),
                },
            };
            let Reply::ProjectNotes(page) = self.call(&request).await? else {
                anyhow::bail!("linked document access unavailable");
            };
            let size = page.len();
            ensure!(size <= super::PROJECT_PAGE, "invalid document page");
            for row in page {
                ensure!(
                    row.id > after && validate_doc_id(&row.id).is_ok(),
                    "invalid document cursor"
                );
                after.clone_from(&row.id);
                notes.push(row);
            }
            if size < super::PROJECT_PAGE {
                return Ok(notes);
            }
        }
    }

    pub(crate) async fn apply(
        &self,
        key: RoomKey,
        user: String,
        input: CollabApplyInput,
        process: Option<&str>,
        renew: impl Fn() -> Result<Option<Self>, StorageSqlError>,
    ) -> Result<(CollabApplyStatus, Hash32), CollabError> {
        let id = match process {
            Some(process) => {
                let bytes = minicbor::to_vec(&input).map_err(|_| CollabError::Invalid)?;
                let digest = tentaflow_richdoc::fields_digest(&[
                    b"collab.process",
                    process.as_bytes(),
                    &bytes,
                ]);
                let mut id = [0; 16];
                id.copy_from_slice(&digest[..16]);
                TraceId(id)
            }
            None => TraceId(*uuid::Uuid::new_v4().as_bytes()),
        };
        let request = Request {
            org: key.org_id,
            addon: key.addon_id,
            user,
            operation: Operation::Apply { id, input },
        };
        let reply = match self.call(&request).await {
            // A new connection to the same authority may deliver a receipt
            // committed before a restart. A different authority cannot prove
            // that an append was not already applied, so never reroute it.
            Err(_) => {
                // A disconnected peer may return during this interval.
                // A known move to a local or different store ends the wait.
                let refreshed = while_running(self.mesh.shutdown_token(), SEND_TIMEOUT, async {
                    loop {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        if let Ok(route) = renew() {
                            let route = route.context("authority moved to local storage")?;
                            ensure!(
                                route.peer == self.peer,
                                "authority moved to a different peer"
                            );
                            if route.connection != self.connection
                                || self.mesh.check_silent_session(&self.peer)
                            {
                                return Ok(route);
                            }
                        }
                    }
                })
                .await
                .map_err(|_| CollabError::Write(StorageSqlError::RemoteStorage))?;
                refreshed.call(&request).await
            }
            result => result,
        };
        match reply {
            Ok(Reply::Applied(out)) => Ok((out.status, out.content_sha256)),
            Ok(Reply::TooLarge) => Err(CollabError::TooLarge),
            Ok(Reply::Busy) => Err(CollabError::Busy),
            Ok(_) => Err(CollabError::Refused("authority_denied")),
            Err(_) => Err(CollabError::Write(StorageSqlError::RemoteStorage)),
        }
    }

    pub(crate) async fn recheck(&self, key: RoomKey, user: String) -> Result<u32, CollabError> {
        let request = Request {
            org: key.org_id,
            addon: key.addon_id,
            user,
            operation: Operation::Recheck { doc: key.doc_id },
        };
        match self.call(&request).await {
            Ok(Reply::Rechecked(closed)) => Ok(closed),
            _ => Err(CollabError::Write(StorageSqlError::RemoteStorage)),
        }
    }

    async fn subscribe(
        &self,
        key: &RoomKey,
        user: &str,
        panel: &PanelRef,
        browser: bool,
        input: CollabOpenInput,
    ) -> Result<Stream> {
        self.while_connected(OPEN_TIMEOUT, async {
            let (send, mut recv) = self
                .connect(&Request {
                    org: key.org_id.clone(),
                    addon: key.addon_id.clone(),
                    user: user.to_owned(),
                    operation: Operation::Open {
                        panel: panel.panel_id.clone(),
                        epoch: panel.epoch,
                        browser,
                        input,
                    },
                })
                .await?;
            let opened: CollabOpenOutput = receive(&mut recv, 256).await?;
            ensure!(
                self.current() && valid_id(opened.handle) && valid_id(opened.client_id),
                "invalid authority greeting"
            );
            Ok(Stream { send, recv, opened })
        })
        .await
    }

    pub(crate) async fn open_addon(
        self,
        request: OpenRequest,
        input: CollabOpenInput,
    ) -> Result<(u64, u64), CollabError> {
        validate_doc_id(&input.doc_id)?;
        let connection = global()
            .connection(request.connection_id)
            .filter(|c| {
                c.user_id == request.user_id
                    && c.session_org().as_deref() == Some(&request.key.org_id)
            })
            .ok_or(CollabError::NotUiCall)?;
        let opens = connection.opens().ok_or(CollabError::NotUiCall)?;
        if !opens.lock().is_live(&request.panel, request.accept_opening) {
            return Err(CollabError::NotUiCall);
        }
        let stream = self
            .subscribe(&request.key, &request.user_id, &request.panel, false, input)
            .await
            .map_err(|_| CollabError::Write(StorageSqlError::RemoteStorage))?;
        let client_id = stream.opened.client_id;
        let (h, frames) = {
            let mut mirror = opens.lock();
            if !mirror.is_live(&request.panel, request.accept_opening) {
                return Err(CollabError::NotUiCall);
            }
            reserve(
                &self,
                &connection,
                &mut mirror,
                request.key,
                Origin::Addon(request.panel),
                request.access,
                client_id,
            )?
        };
        let id = h.id;
        tokio::spawn(self.run(h, frames, stream));
        Ok((id, client_id))
    }

    pub(in crate::collab) fn open_browser(self, h: Arc<Handle>, frames: Frames) {
        tokio::spawn(async move {
            let Origin::Browser { panel, .. } = &h.origin else {
                return;
            };
            let input = CollabOpenInput {
                doc_id: h.room.doc_id.clone(),
                access: h.requested,
                create_row: None,
            };
            let relay = h.relay.as_ref().expect("reserved relay");
            let started = tokio::select! {
                result = self.subscribe(&h.room, &h.user_id, panel, true, input) => result,
                _ = relay.cancelled.cancelled() => return,
            };
            match started {
                Ok(stream) => self.run(h, frames, stream).await,
                Err(_) => {
                    close(&h, Some(CollabCloseReason::Unavailable));
                }
            }
        });
    }

    async fn run(self, h: Arc<Handle>, frames: Frames, stream: Stream) {
        let relay = h.relay.as_ref().expect("reserved relay");
        relay
            .authority
            .store(stream.opened.handle, Ordering::Release);
        let end = tokio::select! {
            result = self.send(frames, stream.send) => result,
            result = self.listen(&h, stream.opened, stream.recv) => result,
            result = self.watch(&h) => result,
            _ = relay.cancelled.cancelled() => Ok(Some(CollabCloseReason::Unavailable)),
        };
        close(&h, end.unwrap_or(Some(CollabCloseReason::Unavailable)));
    }

    async fn send(
        &self,
        mut frames: Frames,
        mut send: SendStream,
    ) -> Result<Option<CollabCloseReason>> {
        while let Some((bytes, leave, _permit)) = frames.recv().await {
            ensure!(self.current(), "stale authority route");
            send_bytes(&mut send, &bytes).await?;
            if leave {
                send.finish()?;
                return Ok(None);
            }
        }
        Ok(Some(CollabCloseReason::Unavailable))
    }

    async fn listen(
        &self,
        h: &Handle,
        opened: CollabOpenOutput,
        mut recv: RecvStream,
    ) -> Result<Option<CollabCloseReason>> {
        let mut parts = PartAssembler::new(COLLAB_PART_PENDING_MAX_BYTES);
        loop {
            let mut frame: CollabFrame = receive(&mut recv, COLLAB_FRAME_MAX_BYTES).await?;
            ensure!(self.current(), "stale authority route");
            if let CollabFrame::Part {
                msg,
                index,
                total,
                data,
            } = frame
            {
                let Some(bytes) = parts
                    .push(msg, index, total, data)
                    .map_err(|_| anyhow::anyhow!("bad room part"))?
                else {
                    continue;
                };
                frame = decode_cbor_exact(&bytes)
                    .map_err(|_| anyhow::anyhow!("invalid room response"))?;
            }
            ensure!(!frame.from_client(), "invalid room direction");
            let id = handle_id(&mut frame).context("unbound room response")?;
            ensure!(*id == opened.handle, "wrong room response");
            *id = h.id;
            if let CollabFrame::Closed { reason, .. } = frame {
                // A restart of the authority ends only this stream. The
                // browser remains on the same panel and can open a new one.
                return Ok(Some(match reason {
                    CollabCloseReason::Expired => CollabCloseReason::Unavailable,
                    other => other,
                }));
            }
            let connection = global()
                .connection(h.connection_id)
                .context("room socket closed")?;
            if let CollabFrame::Hello {
                ref doc_id,
                access,
                client_id,
                ..
            } = frame
            {
                ensure!(
                    doc_id == &h.room.doc_id
                        && valid_id(client_id)
                        && (h.is_active() || client_id == opened.client_id)
                        && (access == CollabAccess::Read
                            || h.ceiling() == Some(CollabAccess::Write)),
                    "invalid room hello"
                );
                greet(h, &connection, access, client_id, frame)?;
            } else {
                ensure!(h.is_active(), "missing room hello");
                if let CollabFrame::Attachment {
                    grant: Some(token), ..
                } = &frame
                {
                    h.relay
                        .as_ref()
                        .expect("reserved relay")
                        .files
                        .remember(token)?;
                }
                let kind = if matches!(frame, CollabFrame::RemoteUpdate { batch: Some(_), .. }) {
                    OutboxKind::Bulk
                } else {
                    OutboxKind::Regular
                };
                h.while_open(|| {
                    if connection.outbox.push_batch(&[frame], kind) == OutboxPush::Overflow {
                        global().rebuild(connection.connection_id, &connection.outbox);
                    }
                })
                .context("room closed")?;
            }
        }
    }

    async fn watch(&self, h: &Handle) -> Result<Option<CollabCloseReason>> {
        loop {
            tokio::time::sleep(RECHECK).await;
            ensure!(
                self.check_liveness()
                    && (h.is_active() || h.opened_at.elapsed() < CONFIRM_DEADLINE),
                "room open timed out"
            );
            let connection = global()
                .connection(h.connection_id)
                .context("room socket closed")?;
            let gate = connection
                .browser
                .read()
                .as_ref()
                .map(|b| b.gate.clone())
                .context("room panel closed")?;
            let key = h.room.clone();
            let route = tokio::task::spawn_blocking(move || {
                let (_, org, remote) = gate(&key.addon_id, &key.doc_id)?;
                if org != key.org_id {
                    return Err(CollabCloseReason::Revoked);
                }
                Ok(remote)
            })
            .await?;
            let route = match route {
                Ok(remote) => remote,
                Err(reason) => return Ok(Some(reason)),
            };
            if !self.current() {
                return Ok(Some(CollabCloseReason::Unavailable));
            }
            if !route
                .is_some_and(|route| route.peer == self.peer && route.connection == self.connection)
            {
                return Ok(Some(CollabCloseReason::RemoteStorage));
            }
        }
    }
}

fn valid_id(id: u64) -> bool {
    id != 0 && id < (1 << 53)
}

type Command = (Vec<u8>, bool, OwnedSemaphorePermit);
pub(in crate::collab) type Frames = mpsc::Receiver<Command>;

pub(in crate::collab) struct Relay {
    sender: mpsc::Sender<Command>,
    bytes: Arc<Semaphore>,
    pub(super) authority: AtomicU64,
    pub(super) files: super::files::Gateway,
    cancelled: CancellationToken,
    hello: Mutex<Option<CollabFrame>>,
}

impl std::fmt::Debug for Relay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Relay")
            .field("authority", &self.authority)
            .finish_non_exhaustive()
    }
}

impl Relay {
    pub(in crate::collab) fn cancel(&self) {
        self.cancelled.cancel();
    }

    pub(in crate::collab) fn forward(
        &self,
        h: &Arc<Handle>,
        mut frame: CollabFrame,
    ) -> Result<(), Refusal> {
        let leave = matches!(frame, CollabFrame::Leave { .. });
        if !frame.from_client() {
            return Err(Refusal::Malformed);
        }
        let target = self.authority.load(Ordering::Acquire);
        if target == 0 && leave {
            close(h, None);
            return Ok(());
        }
        *handle_id(&mut frame).ok_or(Refusal::Malformed)? = target;
        self.send(RoomCommand::Frame(frame), leave)
    }

    pub(in crate::collab) fn dictated(&self) {
        let handle = self.authority.load(Ordering::Acquire);
        if handle != 0 && self.send(RoomCommand::Dictated(handle), false).is_err() {
            self.cancel();
        }
    }

    fn send(&self, command: RoomCommand, leave: bool) -> Result<(), Refusal> {
        let bytes = minicbor::to_vec(command).map_err(|_| Refusal::Malformed)?;
        let queued = self
            .bytes
            .clone()
            .try_acquire_many_owned(bytes.len() as u32)
            .ok()
            .is_some_and(|permit| self.sender.try_send((bytes, leave, permit)).is_ok());
        if !queued {
            // Lost edits must be reconciled by a new Join, never acknowledged.
            self.cancel();
        }
        Ok(())
    }

    pub(in crate::collab) fn regreet(
        &self,
        h: &Handle,
        outbox: &CollabOutbox,
        version: u64,
    ) -> OutboxPush {
        h.while_open(|| {
            self.hello
                .lock()
                .clone()
                .map(|hello| outbox.push_rehello(h.id, version, hello, None))
        })
        .flatten()
        .unwrap_or(OutboxPush::Closed)
    }
}

pub(in crate::collab) fn reserve(
    route: &Remote,
    connection: &Arc<CollabConnection>,
    mirror: &mut OpensInner,
    key: RoomKey,
    origin: Origin,
    want: CollabAccess,
    client: u64,
) -> Result<(Arc<Handle>, Frames), CollabError> {
    let (sender, frames) = mpsc::channel(OUTBOX_MAX_FRAMES);
    let mut handle = Handle::new(
        super::super::random_id(),
        connection.user_id.clone(),
        super::super::user_name(&connection.user_id),
        connection.connection_id,
        key,
        origin,
        want,
        client,
    );
    handle.relay = Some(Relay {
        sender,
        bytes: Arc::new(Semaphore::new(COLLAB_CORE_PART_PENDING_MAX_BYTES)),
        authority: AtomicU64::new(0),
        files: super::files::Gateway::new(route.clone()),
        cancelled: CancellationToken::new(),
        hello: Mutex::new(None),
    });
    let h = Arc::new(handle);
    let service = global();
    let closed = service.closed_addons.lock();
    if closed.contains(&h.room.addon_id) {
        return Err(CollabError::Refused("addon_closed"));
    }
    let sockets = service.connections.read();
    if !sockets
        .get(&connection.connection_id)
        .is_some_and(|live| Arc::ptr_eq(connection, live))
    {
        return Err(CollabError::NotUiCall);
    }
    if !service.handles.insert(h.clone()) {
        return Err(CollabError::Quota);
    }
    match &h.origin {
        Origin::Browser { request_id, panel } => {
            mirror.reserve(
                *request_id,
                PendingOpen {
                    handle_id: h.id,
                    panel: panel.clone(),
                },
            );
            mirror.bind(panel, h.id);
        }
        Origin::Addon(panel) => mirror.bind(panel, h.id),
    }
    Ok((h, frames))
}

fn greet(
    h: &Handle,
    connection: &CollabConnection,
    access: CollabAccess,
    client: u64,
    frame: CollabFrame,
) -> Result<()> {
    let opens = connection.opens().context("room panel closed")?;
    let mut mirror = opens.lock();
    let gate = h.hold_open().context("room handle closed")?;
    let mut frames = Vec::with_capacity(2);
    if let Origin::Browser { request_id, panel } = &h.origin {
        if h.is_unpublished_browser() {
            ensure!(
                mirror
                    .pending(*request_id)
                    .is_some_and(|pending| pending.handle_id == h.id && pending.panel == *panel),
                "stale room open"
            );
            mirror.take_pending(*request_id);
            frames.push(CollabFrame::Opened {
                request_id: *request_id,
                handle: h.id,
                access,
            });
        }
    }
    h.renew_client(client);
    h.publish_gated(&gate, access);
    let mut cached = frame.clone();
    if let CollabFrame::Hello { state, .. } = &mut cached {
        *state = None;
    }
    *h.relay.as_ref().expect("reserved relay").hello.lock() = Some(cached);
    frames.push(frame);
    global().queue(connection.connection_id, &connection.outbox, &frames);
    Ok(())
}

fn close(h: &Handle, reason: Option<CollabCloseReason>) -> bool {
    let service = global();
    let Some(connection) = service.connection(h.connection_id) else {
        return false;
    };
    let Some(opens) = connection.opens() else {
        return false;
    };
    let mut mirror = opens.lock();
    if !h.close() {
        return false;
    }
    service.handles.remove(h.id);
    tasks::handle_closed(h.id);
    mirror.unbind(h.id);
    if let Origin::Browser { request_id, .. } = &h.origin {
        if mirror
            .pending(*request_id)
            .is_some_and(|pending| pending.handle_id == h.id)
        {
            mirror.take_pending(*request_id);
            service.queue(
                h.connection_id,
                &connection.outbox,
                &[CollabFrame::OpenRefused {
                    request_id: *request_id,
                    reason: CollabOpenRefusal::Unavailable,
                }],
            );
        }
    }
    if !h.is_unpublished_browser() {
        if let Some(reason) = reason {
            service.queue(
                h.connection_id,
                &connection.outbox,
                &[CollabFrame::Closed {
                    handle: h.id,
                    reason,
                }],
            );
        }
    }
    connection.outbox.forget(h.id);
    true
}

pub(in crate::collab) fn close_matching(predicate: impl Fn(&Handle) -> bool) -> u32 {
    global()
        .handles
        .relays(predicate)
        .into_iter()
        .filter(|h| close(h, Some(CollabCloseReason::Revoked)))
        .count() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[test]
    fn blocking_calls_and_retries_drop_their_waits_after_timer_shutdown() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let shutdown = CancellationToken::new();
        let wait = || {
            while_running(
                shutdown.clone(),
                SEND_TIMEOUT,
                std::future::pending::<Result<()>>(),
            )
        };
        let mut active = Box::pin(wait());
        runtime.block_on(async {
            assert!(futures::poll!(&mut active).is_pending());
        });
        shutdown.cancel();
        drop(runtime);

        // A blocking addon worker can resume and start a retry after the
        // main runtime has finished shutting down. Neither may poll a timer.
        assert!(matches!(active.now_or_never(), Some(Err(_))));
        assert!(matches!(wait().now_or_never(), Some(Err(_))));
    }
}
