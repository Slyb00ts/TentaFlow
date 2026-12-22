// =============================================================================
// File: collab/mod.rs - collaborative editing rooms (Notes N4, plan A.4).
//       `CollabService` is process-wide: rooms keyed by (org, addon,
//       document), handles minted by `collab_open_v1` or by a browser
//       `Open` of a live panel, and the collab connection of every
//       authenticated dashboard socket. Handles belong to a panel epoch and
//       close with it (`close_panel_handles`). Lock order: UI session `S`,
//       opens `O` (`handles::BrowserOpens`), room `R`, handle gate `G`,
//       outbox `Q`; nothing is taken under `Q`. The browser
//       talks to a room over `CollabCbor` / `CollabEnvelope`; keystrokes never
//       pass through the addon. Updates are written to the addon's
//       `[[collab_store]]` by Core only, in the order the room applied them.
// Example: let (handle, client_id) = collab::global().open(request)?;
// =============================================================================

pub mod authority;
pub mod handles;
pub mod hooks;
pub(crate) mod live;
pub mod materialize;
pub mod presence;
pub mod room;
mod split;
pub mod store;
pub mod tasks;
pub mod validate;
pub mod versions;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tentaflow_sdk_spec::protocol::collab::COLLAB_CORE_PART_PENDING_MAX_BYTES;
use tentaflow_sdk_spec::{
    CollabAccess, CollabApplyMode, CollabApplyStatus, CollabCloseReason, CollabContent,
    CollabCreatedEvent, CollabDictatedEvent, CollabFrame, CollabOpenRefusal, CollabTaskError,
    EventDelivery, Hash32, VersionKind, COLLAB_CREATED_EVENT, COLLAB_DICTATED_EVENT,
};
use yrs::updates::decoder::Decode;
use yrs::{Any, Map, ReadTxn, Transact, Update, WriteTxn};

use handles::{
    Admission, BrowserOpens, BrowserSide, CollabConnection, CollabOutbox, Handle, HandleRegistry,
    OpenGate, Origin, OutboxKind, OutboxPush, PanelRef, PendingOpen, SessionOrg,
};
use room::{Effects, NoteSize, Room, VersionDue, ROW_MAX_BYTES, SYNC_PIECE_BYTES};
use store::{CreateRow, NewRow, UpdateKind};
use tentaflow_sdk_spec::protocol::collab::COLLAB_NOTE_MAX_BYTES;
use validate::Refusal;

use crate::addon::storage_sql_exec::StorageSqlError;

/// Open rooms of one addon instance (org, addon).
pub const MAX_ROOMS_PER_INSTANCE: usize = 256;
/// How often rooms are maintained (presence expiry, catch-up, state save,
/// release).
const MAINTENANCE_TICK: Duration = Duration::from_secs(1);
/// A batch the store refused for a passing reason is retried after this.
const RETRY_DELAY: Duration = Duration::from_secs(1);
/// Waits before each new attempt of a room load that failed for a passing
/// reason; about 6 s in all, beyond the store's own 5 s busy timeout.
const LOAD_RETRY_DELAYS: [Duration; 5] = [
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_millis(1600),
    Duration::from_millis(3200),
];

/// `[[collab_store]]` of an addon manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollabStoreDecl {
    pub name: String,
    /// Table of the documents' parent rows; `create_row` inserts here.
    pub parent_table: String,
    /// Yjs updates of every document, written by Core only.
    pub updates_table: String,
    /// Column of `updates_table` holding the document id.
    pub doc_column: String,
    /// The `[[file_store]]` holding the documents' attachments, scoped by
    /// document id: revoking a user's access drops their read grants.
    #[serde(default)]
    pub file_store: Option<String>,
    /// The addon's `[[alias]]` (method `stt`) Core transcribes dictation
    /// (`Transcribe` frames) with; none = no dictation.
    #[serde(default)]
    pub stt_alias: Option<String>,
    /// Versions of every document, written by Core only and replicated;
    /// none = the store keeps no history.
    #[serde(default)]
    pub versions_table: Option<String>,
}

impl CollabStoreDecl {
    /// The tables addon SQL may not write (rule J21); a file store's table
    /// is refused through its own declaration.
    pub fn core_tables(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.updates_table.as_str()).chain(self.versions_table.as_deref())
    }
}

/// A document of an addon instance.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RoomKey {
    pub org_id: String,
    pub addon_id: String,
    pub doc_id: String,
}

/// Why a collab call failed. Never carries document text.
#[derive(Debug)]
pub enum CollabError {
    /// The addon declares no `[[collab_store]]` or has no SQL storage.
    NotDeclared,
    /// Not a UI call with a live stamp, or the connection is not the
    /// caller's.
    NotUiCall,
    Quota,
    Refused(&'static str),
    TooLarge,
    /// The write would take the note past `COLLAB_NOTE_MAX_BYTES`.
    NoteFull,
    /// `Replace` without `base_sha256`, an empty or overlong doc id.
    Invalid,
    /// The document holds nodes this converter does not know.
    Unreadable,
    Corrupt,
    Busy,
    Store(String),
    Write(StorageSqlError),
}

impl CollabError {
    pub fn kind(&self) -> &'static str {
        match self {
            CollabError::NotDeclared => "not_declared",
            CollabError::NotUiCall => "not_a_panel_call",
            CollabError::Quota => "quota_exceeded",
            CollabError::Refused(kind) => kind,
            CollabError::TooLarge => "too_large",
            CollabError::NoteFull => "note_full",
            CollabError::Invalid => "invalid",
            CollabError::Unreadable => "unreadable_document",
            CollabError::Corrupt => "corrupt_state",
            CollabError::Busy => "busy",
            CollabError::Store(_) => "store",
            CollabError::Write(e) => e.kind(),
        }
    }

    /// A failure a later attempt may not repeat.
    pub fn is_retryable(&self) -> bool {
        match self {
            CollabError::Busy | CollabError::Store(_) => true,
            CollabError::Write(e) => {
                e.is_store_outage()
                    || matches!(e, StorageSqlError::Timeout | StorageSqlError::Internal(_))
            }
            _ => false,
        }
    }

    fn as_task_error(&self) -> CollabTaskError {
        match self {
            Self::Invalid => CollabTaskError::Stale,
            Self::TooLarge => CollabTaskError::TooLarge,
            Self::NoteFull => CollabTaskError::NoteFull,
            Self::Busy | Self::Quota => CollabTaskError::RateLimited,
            Self::Refused(_) => CollabTaskError::Denied,
            _ => CollabTaskError::Failed,
        }
    }

    pub fn as_abi(&self) -> crate::addon::errors::AbiError {
        use crate::addon::errors::AbiError;
        match self {
            CollabError::NotDeclared => AbiError::Permission,
            CollabError::NotUiCall => AbiError::Operation,
            CollabError::Quota => AbiError::QuotaExceeded,
            CollabError::TooLarge | CollabError::NoteFull => AbiError::PayloadTooLarge,
            CollabError::Busy => AbiError::Timeout,
            CollabError::Write(e) => e.as_abi(),
            _ => AbiError::Operation,
        }
    }
}

impl From<Refusal> for CollabError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::TooLarge => CollabError::TooLarge,
            other => CollabError::Refused(other.kind()),
        }
    }
}

/// A handle `collab_open_v1` asks for, after the host function checked the
/// call.
pub struct OpenRequest {
    pub key: RoomKey,
    pub decl: Arc<CollabStoreDecl>,
    pub user_id: String,
    pub name: String,
    pub connection_id: u64,
    /// The panel epoch of the call's stamp; the handle closes with it.
    pub panel: PanelRef,
    /// The call is the panel's open: its epoch may still wait for the
    /// shell. Any other call needs the shell committed.
    pub accept_opening: bool,
    pub access: CollabAccess,
    pub create_row: Option<CreateRow>,
}

/// A write without a client (`collab_apply_v1`, `ApplyMarkdown`).
pub struct WriteRequest {
    pub key: RoomKey,
    pub decl: Arc<CollabStoreDecl>,
    pub author: String,
    pub kind: UpdateKind,
    pub content: WriteContent,
    pub mode: CollabApplyMode,
    pub base_sha256: Option<Hash32>,
    pub create_row: Option<CreateRow>,
    /// The document's title after the write; `None` leaves it as it is.
    pub title: Option<String>,
    /// `Append` only: a Yjs relative position in the body; the blocks go
    /// before the top-level block it names instead of after the last one.
    pub insert_at: Option<Vec<u8>>,
    /// `Append` only: the selection the inserted text replaces, resolved and
    /// deleted on the live document in the same write.
    pub selection: Option<PasteSelection>,
    /// The browser handle the write is made through: refused once it closed
    /// (a revoke), checked right before the row is written.
    pub via: Option<Arc<Handle>>,
    /// A relay write records its outcome in the same transaction as the update.
    pub receipt: Option<store::Receipt>,
    /// The text is a dictation transcript: once written, the addon hears
    /// `collab.dictated`.
    pub dictated: bool,
    /// The version the write records of the document it leaves. A write
    /// into a document no participant has open records a `Write` version
    /// without asking.
    pub version: Option<VersionRecord>,
}

/// What a write puts into the document.
#[derive(Debug, Clone)]
pub enum WriteContent {
    Markdown {
        text: String,
    },
    Update {
        data: Vec<u8>,
    },
    /// The title and body of an earlier version (`state`, a Yjs v1 update of
    /// a fresh document), written as new changes node for node, without
    /// markdown. Only while the document is still exactly `base` - the
    /// snapshot (state vector and deletions) of the copy the user restored
    /// from - otherwise the write is stale.
    Version {
        state: Arc<Vec<u8>>,
        base: yrs::Snapshot,
    },
}

impl From<CollabContent> for WriteContent {
    fn from(content: CollabContent) -> Self {
        match content {
            CollabContent::Markdown { text } => Self::Markdown { text },
            CollabContent::Update { data } => Self::Update { data },
        }
    }
}

/// A version a write records ([`WriteRequest::version`]).
#[derive(Debug, Clone)]
pub struct VersionRecord {
    pub kind: VersionKind,
    /// The version a restore writes back.
    pub restored_from: Option<String>,
}

/// A selection a paste replaces: two Yjs relative positions (either order)
/// and the state vector of the browser that selected - only what it had
/// seen between them is deleted.
pub struct PasteSelection {
    pub anchor: Vec<u8>,
    pub head: Vec<u8>,
    pub seen: yrs::StateVector,
}

/// Process-wide rooms, handles and collab connections.
#[derive(Default)]
pub struct CollabService {
    rooms: Mutex<HashMap<RoomKey, Arc<Room>>>,
    handles: HandleRegistry,
    connections: RwLock<HashMap<u64, Arc<CollabConnection>>>,
    ticker: AtomicBool,
    /// Addons disabled or being removed: no handle opens on them. A call that
    /// was already running when the addon closed cannot slip a handle past
    /// it (see `open`).
    closed_addons: Mutex<HashSet<String>>,
    /// Collab stores (org, addon) this process marked in use
    /// ([`store::arm_running`]), with their crash counter.
    boots: Mutex<HashMap<(String, String), u64>>,
    /// Instances being stopped: no handle opens and no `Join`, update or
    /// write without a client is taken while their rooms write out.
    stopping: Mutex<HashSet<(String, String)>>,
}

static SERVICE: OnceLock<CollabService> = OnceLock::new();

pub(crate) fn has_open_rooms() -> bool {
    SERVICE
        .get()
        .is_some_and(|service| !service.rooms.lock().is_empty())
}

/// The process-wide service.
pub fn global() -> &'static CollabService {
    SERVICE.get_or_init(CollabService::default)
}

impl CollabService {
    // ---------------------------------------------------------------------
    // Connections
    // ---------------------------------------------------------------------

    /// Registers an authenticated socket and returns its outbox, which the
    /// socket drains as `CollabEnvelope` frames.
    pub fn register_connection(&self, connection_id: u64, user_id: &str) -> Arc<CollabOutbox> {
        let connection = Arc::new(CollabConnection {
            connection_id,
            user_id: user_id.to_owned(),
            outbox: CollabOutbox::new(),
            parts: Mutex::new(validate::PartAssembler::new(
                COLLAB_CORE_PART_PENDING_MAX_BYTES,
            )),
            browser: RwLock::new(None),
        });
        let outbox = connection.outbox.clone();
        if let Some(previous) = self.connections.write().insert(connection_id, connection) {
            previous.outbox.close();
        }
        outbox
    }

    pub fn connection(&self, connection_id: u64) -> Option<Arc<CollabConnection>> {
        self.connections.read().get(&connection_id).cloned()
    }

    /// Binds a connection to its UI session: the session's opens registry
    /// (the mirror of its panels), the gate of browser opens and the
    /// session's organization. Until then the connection opens no handle.
    pub fn attach_browser(
        &self,
        connection_id: u64,
        opens: Arc<BrowserOpens>,
        gate: OpenGate,
        org: SessionOrg,
    ) {
        if let Some(connection) = self.connection(connection_id) {
            *connection.browser.write() = Some(BrowserSide { opens, gate, org });
        }
    }

    /// A socket closed: its handles leave their rooms (their authors'
    /// batches are written now) and its outbox stops.
    pub fn drop_connection(&self, connection_id: u64) {
        let removed = self.connections.write().remove(&connection_id);
        if let Some(connection) = &removed {
            connection.outbox.close();
        }
        // The UI session's mirror outlives this socket.
        let opens = removed.as_ref().and_then(|c| c.opens());
        for id in self.handles.of_connection(connection_id) {
            if let Some(handle) = self.handles.remove(id) {
                handle.close();
                tasks::handle_closed(id);
                self.leave_room(&handle);
                if let Some(opens) = &opens {
                    opens.lock().unbind(id);
                }
            }
        }
    }

    // ---------------------------------------------------------------------
    // Handles
    // ---------------------------------------------------------------------

    /// Mints a handle on a document for a UI call of `user_id` on
    /// `connection_id` and greets it with `Hello` (at once for a room in
    /// memory, after the background load otherwise).
    pub fn open(&self, request: OpenRequest) -> Result<(u64, u64), CollabError> {
        if validate_doc_id(&request.key.doc_id).is_err() {
            return Err(CollabError::Invalid);
        }
        if self.addon_closed(&request.key.addon_id) {
            return Err(CollabError::Refused("addon_closed"));
        }
        let connection = self
            .connection(request.connection_id)
            .filter(|c| c.user_id == request.user_id)
            .ok_or(CollabError::NotUiCall)?;
        // The room is of the executor's organization; a handle of it is bound
        // only to a connection whose session is of the same one.
        if connection.session_org().as_deref() != Some(request.key.org_id.as_str()) {
            return Err(CollabError::NotUiCall);
        }
        let opens = connection.opens().ok_or(CollabError::NotUiCall)?;
        // Registered under the connection's opens lock, after checking the
        // panel epoch of the call there: a panel close (which takes the same
        // lock) either finds the handle and closes it, or comes first and
        // the handle is never registered.
        let mut mirror = opens.lock();
        if !mirror.is_live(&request.panel, request.accept_opening) {
            return Err(CollabError::NotUiCall);
        }
        // A room released between the lookup and the registration is out of
        // the map: the handle goes to the next room of the key, read after
        // the released one's last write.
        let (room, client_id, handle) = loop {
            let room = self.room(&request.key, &request.decl)?;
            let client_id = issue_client_id(room.state_vector().as_ref(), &room, &request.user_id)?;
            let handle_id = loop {
                let id = random_id();
                if !self.handles.contains(id) {
                    break id;
                }
            };
            let handle = Arc::new(Handle::new(
                handle_id,
                request.user_id.clone(),
                request.name.clone(),
                connection.connection_id,
                request.key.clone(),
                Origin::Addon(request.panel.clone()),
                request.access,
                client_id,
            ));
            if !self.handles.insert(handle.clone()) {
                return Err(CollabError::Quota);
            }
            // A draft exists only while its parent row is confirmed missing;
            // the check and the registration are serialized with the first
            // write and with the room's release.
            let added = {
                let _first = room.first_write_lock();
                if room.is_retired() {
                    Ok(false)
                } else {
                    let create_row = match &request.create_row {
                        Some(row) => match store::parent_exists(&request.key, &request.decl) {
                            Ok(false) => Some(row.clone()),
                            Ok(true) => None,
                            Err(e) => {
                                self.handles.remove(handle_id);
                                return Err(e);
                            }
                        },
                        None => None,
                    };
                    // The participant registers and its `Hello` is queued
                    // under the closed marker: `close_addon` marks first,
                    // then closes the participants it finds, so a handle
                    // either opens before the mark (and is closed with the
                    // rest) or sees it and never opens.
                    let closed = self.closed_addons.lock();
                    if closed.contains(&request.key.addon_id) {
                        Err(CollabError::Refused("addon_closed"))
                    } else {
                        room.add_handle(handle.clone(), create_row).map(|()| true)
                    }
                }
            };
            match added {
                Ok(true) => break (room, client_id, handle),
                Ok(false) => {
                    self.handles.remove(handle_id);
                }
                Err(e) => {
                    self.handles.remove(handle_id);
                    return Err(e);
                }
            }
        };
        let handle_id = handle.id;
        mirror.bind(&request.panel, handle_id);
        drop(mirror);
        // `drop_connection` takes the handle out of the registry before it
        // leaves the room: gone from it now, the socket closed while the
        // handle was being added and nothing else will remove it.
        if !self.handles.contains(handle_id) {
            let fx = room.remove_handle(&handle);
            self.apply(&room, fx);
            return Err(CollabError::NotUiCall);
        }
        if !room.is_loaded() {
            self.spawn_load(room);
        }
        // The addon read the user's access before this handle existed: a
        // change committed since then revoked nothing of it. The access is
        // read again now that a revoke reaches the handle, and only then
        // does it get the document.
        hooks::spawn_confirm(handle);
        Ok((handle_id, client_id))
    }

    /// Closes the handles of a document (all, or those of `user_id`) with
    /// `Closed{revoked}`. Returns how many closed.
    pub fn revoke(&self, key: &RoomKey, user_id: Option<&str>) -> u32 {
        let forwarded =
            authority::close_matching(|h| &h.room == key && user_id.is_none_or(|u| h.user_id == u));
        let Some(room) = self.rooms.lock().get(key).cloned() else {
            return forwarded;
        };
        let fx = room.close_participants(user_id, CollabCloseReason::Revoked);
        let closed = fx.closed.len() as u32;
        self.apply(&room, fx);
        closed + forwarded
    }

    /// A browser `Open` (§2.2 of the client-server spec): rate and request
    /// id, the gate (permission, store, addon enabled and visible), then
    /// under the connection's opens lock the panel at its epoch with a
    /// committed shell, the pending and handle limits, and the registration
    /// of an unpublished handle. Its access is confirmed off this call and
    /// published by [`Self::publish`]; every other end answers the request
    /// with `OpenRefused`. A repeated or older request id is ignored.
    #[allow(clippy::too_many_arguments)]
    fn open_from_browser(
        &self,
        connection_id: u64,
        request_id: u32,
        addon_id: String,
        panel_id: String,
        epoch: u64,
        doc_id: String,
        want: CollabAccess,
    ) {
        let Some(connection) = self.connection(connection_id) else {
            return;
        };
        let Some((opens, gate)) = connection
            .browser
            .read()
            .as_ref()
            .map(|b| (b.opens.clone(), b.gate.clone()))
        else {
            return;
        };
        let refuse = |reason: CollabOpenRefusal| {
            self.queue(
                connection_id,
                &connection.outbox,
                &[CollabFrame::OpenRefused { request_id, reason }],
            );
        };
        match opens.lock().admit(request_id, Instant::now()) {
            Admission::Stale => return,
            Admission::RateLimited => return refuse(CollabOpenRefusal::RateLimited),
            Admission::Admitted => {}
        }
        if validate_doc_id(&doc_id).is_err() {
            return refuse(CollabOpenRefusal::Unavailable);
        }
        // A storage policy refusal must not disclose the physical row to the browser.
        let started = Instant::now();
        let Ok((decl, org_id, remote)) = gate(&addon_id, &doc_id) else {
            return refuse(CollabOpenRefusal::Unavailable);
        };
        crate::services::pipeline_rate::note_duration("collab.gate", &addon_id, started.elapsed());
        let _timer = crate::services::pipeline_rate::timer("collab.open", &addon_id);
        let panel = PanelRef {
            addon_id: addon_id.clone(),
            panel_id,
            epoch,
        };
        let key = RoomKey {
            org_id,
            addon_id,
            doc_id,
        };
        let name = user_name(&connection.user_id);
        // The cheap refusals come first, so a refused request creates no
        // room and records no client id. A closed addon (an update in
        // progress) has no panel in the mirror either: `Cancelled` first.
        let mut mirror = opens.lock();
        if !mirror.is_live(&panel, false) {
            return refuse(CollabOpenRefusal::Cancelled);
        }
        if mirror.pending_full() {
            return refuse(CollabOpenRefusal::RateLimited);
        }
        if self.handles.connection_full(connection_id) {
            return refuse(CollabOpenRefusal::HandleLimit);
        }
        if self.addon_closed(&key.addon_id) {
            return refuse(CollabOpenRefusal::Unavailable);
        }
        if let Some(remote) = remote {
            let origin = Origin::Browser {
                request_id,
                panel: panel.clone(),
            };
            let Ok((handle, frames)) =
                authority::reserve(&remote, &connection, &mut mirror, key, origin, want, 0)
            else {
                return refuse(CollabOpenRefusal::Unavailable);
            };
            drop(mirror);
            remote.open_browser(handle, frames);
            return;
        }
        let registered = loop {
            // `Busy` answers only a user the addon let in (at publication):
            // an instance out of rooms refuses like a document without
            // access.
            let Ok(room) = self.room(&key, &decl) else {
                break Err(CollabOpenRefusal::Unavailable);
            };
            let Ok(client_id) =
                issue_client_id(room.state_vector().as_ref(), &room, &connection.user_id)
            else {
                break Err(CollabOpenRefusal::Unavailable);
            };
            let handle_id = loop {
                let id = random_id();
                if !self.handles.contains(id) {
                    break id;
                }
            };
            let handle = Arc::new(Handle::new(
                handle_id,
                connection.user_id.clone(),
                name.clone(),
                connection_id,
                key.clone(),
                Origin::Browser {
                    request_id,
                    panel: panel.clone(),
                },
                want,
                client_id,
            ));
            if !self.handles.insert(handle.clone()) {
                break Err(CollabOpenRefusal::HandleLimit);
            }
            let added = {
                let _first = room.first_write_lock();
                let closed = self.closed_addons.lock();
                if room.is_retired() {
                    Ok(false)
                } else if closed.contains(&key.addon_id) {
                    Err(CollabOpenRefusal::Unavailable)
                } else {
                    room.add_handle(handle.clone(), None)
                        .map(|()| true)
                        .map_err(|_| CollabOpenRefusal::Unavailable)
                }
            };
            match added {
                Ok(true) => break Ok((room, handle)),
                Ok(false) => {
                    self.handles.remove(handle_id);
                }
                Err(refusal) => {
                    self.handles.remove(handle_id);
                    break Err(refusal);
                }
            }
        };
        let (room, handle) = match registered {
            Ok(v) => v,
            Err(refusal) => return refuse(refusal),
        };
        mirror.reserve(
            request_id,
            PendingOpen {
                handle_id: handle.id,
                panel: panel.clone(),
            },
        );
        mirror.bind(&panel, handle.id);
        drop(mirror);
        if !room.is_loaded() {
            self.spawn_load(room);
        }
        hooks::spawn_confirm(handle);
    }

    /// Publishes a confirmed browser handle with `allowed` (the addon's
    /// current answer for its user), under the connection's opens lock while
    /// its `Open` is pending: `Opened` with the granted access, or the
    /// refusal. A handle whose `Open` was resolved meanwhile (its panel
    /// closed, it was closed) is left to whoever resolved it.
    pub(crate) fn publish(&self, handle: &Arc<Handle>, allowed: Option<CollabAccess>) {
        let Origin::Browser { request_id, .. } = &handle.origin else {
            return;
        };
        let request_id = *request_id;
        let Some(connection) = self.connection(handle.connection_id) else {
            return;
        };
        let Some(opens) = connection.opens() else {
            return;
        };
        let mut mirror = opens.lock();
        if !mirror
            .pending(request_id)
            .is_some_and(|p| p.handle_id == handle.id)
        {
            return;
        }
        let outbox = connection.outbox.clone();
        let published = match self.room_of(handle) {
            Some(room) => room
                .publish_browser(handle, request_id, allowed, |frames| {
                    self.queue(handle.connection_id, &outbox, &frames)
                })
                .map_err(|(refusal, fx)| (refusal, Some((room, fx)))),
            None => Err((None, None)),
        };
        mirror.take_pending(request_id);
        let after = match published {
            Ok(()) => None,
            Err((refusal, after)) => {
                self.queue(
                    handle.connection_id,
                    &outbox,
                    &[CollabFrame::OpenRefused {
                        request_id,
                        reason: refusal.unwrap_or(CollabOpenRefusal::Unavailable),
                    }],
                );
                after
            }
        };
        drop(mirror);
        if let Some((room, fx)) = after {
            self.apply(&room, fx);
        }
    }

    /// Closes what is bound to a panel of a connection (§2.3), under the
    /// caller's UI session lock: the panel leaves the mirror, its pending
    /// `Open`s are answered `Cancelled`, and its handles (published browser
    /// handles and every addon handle) close with `Closed{expired}`.
    pub fn close_panel_handles(&self, opens: &BrowserOpens, addon_id: &str, panel_id: &str) {
        let mut mirror = opens.lock();
        let Some(removed) = mirror.remove_panel(addon_id, panel_id) else {
            return;
        };
        if let Some(connection) = self.connection(opens.connection_id) {
            let answers: Vec<CollabFrame> = removed
                .pending
                .iter()
                .map(|(request_id, _)| CollabFrame::OpenRefused {
                    request_id: *request_id,
                    reason: CollabOpenRefusal::Cancelled,
                })
                .collect();
            if !answers.is_empty() {
                self.queue(opens.connection_id, &connection.outbox, &answers);
            }
        }
        let mut closing: Vec<(Arc<Room>, Effects)> = Vec::new();
        let ids = removed
            .handles
            .into_iter()
            .chain(removed.pending.iter().map(|(_, p)| p.handle_id));
        for id in ids {
            let Some(handle) = self.handles.get(id) else {
                continue;
            };
            match self.room_of(&handle) {
                Some(room) => {
                    let fx = room.close_participants_handle(&handle, CollabCloseReason::Expired);
                    closing.push((room, fx));
                }
                None => {
                    if handle.close() && handle.relay.is_some() && !handle.is_unpublished_browser()
                    {
                        if let Some(connection) = self.connection(handle.connection_id) {
                            self.queue(
                                handle.connection_id,
                                &connection.outbox,
                                &[CollabFrame::Closed {
                                    handle: id,
                                    reason: CollabCloseReason::Expired,
                                }],
                            );
                        }
                    }
                    self.handles.remove(id);
                    tasks::handle_closed(id);
                    // The panel left the mirror with its handles.
                    if let Some(connection) = self.connection(handle.connection_id) {
                        connection.outbox.forget(id);
                    }
                }
            }
        }
        drop(mirror);
        for (room, fx) in closing {
            self.apply(&room, fx);
        }
    }

    /// Answers the `Open` of browser handles closed before their
    /// publication with `OpenRefused{unavailable}`, unless the request was
    /// resolved already (by a panel close, which answers `Cancelled`, or by
    /// the publication). A connection that is gone gets nothing.
    fn resolve_unpublished(&self, closed: &[(u64, u32, u64)]) {
        for &(connection_id, request_id, handle_id) in closed {
            let Some(connection) = self.connection(connection_id) else {
                continue;
            };
            let Some(opens) = connection.opens() else {
                continue;
            };
            let mut mirror = opens.lock();
            if mirror
                .pending(request_id)
                .is_some_and(|p| p.handle_id == handle_id)
            {
                mirror.take_pending(request_id);
                self.queue(
                    connection_id,
                    &connection.outbox,
                    &[CollabFrame::OpenRefused {
                        request_id,
                        reason: CollabOpenRefusal::Unavailable,
                    }],
                );
            }
        }
    }

    /// The handle `id` if it belongs to `connection_id` and is open.
    pub fn handle_of(&self, connection_id: u64, id: u64) -> Option<Arc<Handle>> {
        self.own_handle(connection_id, id).filter(|h| h.is_active())
    }

    /// The handle `id` if it belongs to `connection_id` and is open, also
    /// while it waits for its access to be confirmed.
    fn own_handle(&self, connection_id: u64, id: u64) -> Option<Arc<Handle>> {
        self.handles
            .get(id)
            .filter(|h| h.connection_id == connection_id && !h.is_closed())
    }

    fn room_of(&self, handle: &Handle) -> Option<Arc<Room>> {
        if handle.relay.is_some() {
            return None;
        }
        self.rooms.lock().get(&handle.room).cloned()
    }

    fn leave_room(&self, handle: &Handle) {
        if let Some(room) = self.room_of(handle) {
            let fx = room.remove_handle(handle);
            self.apply(&room, fx);
        }
    }

    // ---------------------------------------------------------------------
    // Frames from the browser
    // ---------------------------------------------------------------------

    /// Handles one decoded frame of `connection_id`.
    pub fn on_frame(&self, connection_id: u64, mut frame: CollabFrame) -> Result<(), Refusal> {
        // Recording references belong to the browser gateway that received
        // the chunks. Only the resulting editor update travels to the room.
        if !matches!(frame, CollabFrame::Transcribe { .. }) {
            if let Some(id) = authority::handle_id(&mut frame).copied() {
                if let Some(h) = self.own_handle(connection_id, id) {
                    if let Some(relay) = &h.relay {
                        if h.is_active() || matches!(frame, CollabFrame::Leave { .. }) {
                            relay.forward(&h, frame)?;
                        }
                        return Ok(());
                    }
                }
            }
        }
        let now = Instant::now();
        match frame {
            CollabFrame::Part {
                msg,
                index,
                total,
                data,
            } => {
                let connection = self.connection(connection_id).ok_or(Refusal::Malformed)?;
                let whole = connection.parts.lock().push(msg, index, total, data)?;
                if let Some(bytes) = whole {
                    let frame = validate::decode_client_frame(&bytes, true)?;
                    return self.on_frame(connection_id, frame);
                }
                Ok(())
            }
            CollabFrame::Join {
                handle,
                state_vector,
                prior_client_id,
                schema,
                prior_client_ids,
                epoch,
            } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                if self.instance_stopping(&h.room) {
                    return Ok(());
                }
                // Updates a tab made before its socket dropped carry the old
                // client ids (several when it dropped again before `Saved`);
                // only the same user's ids for the same document are taken
                // over.
                for prior in prior_client_id.into_iter().chain(prior_client_ids) {
                    if prior != h.client_id()
                        && matches!(store::client_of_user(&h.room, prior, &h.user_id), Ok(true))
                    {
                        h.accept_prior_client(prior);
                    }
                }
                // A tab that dropped its copy (the note was full) joins
                // with a new one: it gets a new client id in a `Hello`, so
                // its copy never goes on under the id whose structs it
                // gets back from Core. The room gives it the id only with
                // that `Hello`.
                let fresh = if h.needs_client() {
                    room.state_vector()
                        .and_then(|sv| fresh_client_id(&sv, &room, &h.user_id))
                } else {
                    None
                };
                let mut fx = room.join(&h, &state_vector, schema, epoch, fresh);
                // The document was read while the handle was a participant;
                // what it read goes out only while the handle is still open,
                // so a revoke that came meanwhile delivers nothing of it.
                if fx.closed.is_empty() {
                    let frames = std::mem::take(&mut fx.frames);
                    let batches = std::mem::take(&mut fx.batches);
                    h.while_open(|| self.deliver(&frames, &batches));
                }
                self.apply(&room, fx);
                Ok(())
            }
            CollabFrame::Update {
                handle,
                seq,
                data,
                epoch,
            } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                if self.instance_stopping(&h.room) {
                    return Ok(());
                }
                let fx = room.client_update(&h, seq, data, epoch, now);
                self.apply(&room, fx);
                Ok(())
            }
            CollabFrame::Presence {
                handle,
                clock,
                anchor,
                head,
            } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                let fx = room.presence(&h, clock, anchor, head, now);
                self.apply(&room, fx);
                Ok(())
            }
            CollabFrame::Leave { handle } => {
                if self.own_handle(connection_id, handle).is_some() {
                    if let Some(h) = self.handles.remove(handle) {
                        h.close();
                        tasks::handle_closed(handle);
                        self.leave_room(&h);
                        self.retire_handle(&h);
                    }
                }
                Ok(())
            }
            CollabFrame::Flush { handle } => {
                let Some((_, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                let fx = Effects {
                    flush_now: true,
                    ..Effects::default()
                };
                self.apply(&room, fx);
                Ok(())
            }
            CollabFrame::ApplyMarkdown {
                handle,
                text,
                base_sha256,
                seq,
            } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                let request = WriteRequest {
                    key: room.key.clone(),
                    decl: room.decl.clone(),
                    author: h.user_id.clone(),
                    kind: UpdateKind::Edit,
                    content: WriteContent::Markdown { text },
                    mode: CollabApplyMode::Replace,
                    base_sha256: Some(base_sha256),
                    create_row: None,
                    title: None,
                    insert_at: None,
                    selection: None,
                    receipt: None,
                    via: Some(h.clone()),
                    dictated: false,
                    version: None,
                };
                self.markdown_write(connection_id, &h, &room, seq, request);
                Ok(())
            }
            CollabFrame::InsertMarkdown {
                handle,
                text,
                at,
                seq,
                dictated,
                anchor,
                head,
                seen,
            } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                if self.closed_unless_writer(&h, &room) {
                    return Ok(());
                }
                // Past this point the browser waits for `Written` of `seq`:
                // every refusal is that answer, never a transport error.
                let refuse = |error| {
                    self.reply(
                        connection_id,
                        &h,
                        CollabFrame::Written {
                            handle,
                            seq,
                            error: Some(error),
                        },
                    )
                };
                let position = |p: &Vec<u8>| p.len() <= validate::MAX_POSITION_BYTES;
                let selection = match (anchor, head, seen) {
                    (None, None, None) => None,
                    (Some(anchor), Some(head), Some(seen)) => {
                        if !position(&anchor) || !position(&head) {
                            refuse(CollabTaskError::TooLarge);
                            return Ok(());
                        }
                        match validate::decode_state_vector(&seen) {
                            Ok(seen) => Some(PasteSelection { anchor, head, seen }),
                            Err(Refusal::TooLarge) => {
                                refuse(CollabTaskError::TooLarge);
                                return Ok(());
                            }
                            Err(_) => {
                                refuse(CollabTaskError::Failed);
                                return Ok(());
                            }
                        }
                    }
                    _ => {
                        refuse(CollabTaskError::Failed);
                        return Ok(());
                    }
                };
                if !position(&at) {
                    refuse(CollabTaskError::TooLarge);
                    return Ok(());
                }
                let request = WriteRequest {
                    key: room.key.clone(),
                    decl: room.decl.clone(),
                    author: h.user_id.clone(),
                    kind: UpdateKind::Edit,
                    content: WriteContent::Markdown { text },
                    mode: CollabApplyMode::Append,
                    base_sha256: None,
                    create_row: None,
                    title: None,
                    insert_at: Some(at),
                    selection,
                    receipt: None,
                    via: Some(h.clone()),
                    dictated,
                    version: None,
                };
                self.markdown_write(connection_id, &h, &room, seq, request);
                Ok(())
            }
            CollabFrame::GetSource { handle } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                let resync = CollabFrame::Resync { handle: h.id };
                let id = h.id;
                self.answer(connection_id, &h, resync, move || {
                    // The base of a later `ApplyMarkdown`.
                    match source_of(&room) {
                        Some((text, sha256, epoch)) => source_frames(id, &text, sha256, epoch),
                        None => vec![CollabFrame::Resync { handle: id }],
                    }
                });
                Ok(())
            }
            CollabFrame::ReadAttachment { handle, file_id } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                if file_id.is_empty() || file_id.len() > validate::MAX_DOC_ID_BYTES {
                    return Err(Refusal::Malformed);
                }
                let no_grant = |error| CollabFrame::Attachment {
                    handle,
                    file_id: file_id.clone(),
                    grant: None,
                    expires_ms: None,
                    name: None,
                    error,
                };
                let busy = no_grant(Some(CollabTaskError::RateLimited));
                let missing = no_grant(None);
                let task_handle = h.clone();
                self.answer(connection_id, &h, busy, move || {
                    vec![match hooks::exports() {
                        Some(exports) => {
                            tasks::read_attachment(&*exports, &task_handle, &room.decl, file_id)
                        }
                        None => missing,
                    }]
                });
                Ok(())
            }
            CollabFrame::FetchImage {
                handle,
                seq,
                url,
                save,
            } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                if url.len() > validate::MAX_URL_BYTES {
                    return Err(Refusal::TooLarge);
                }
                let busy = tasks::refused_image(handle, seq, CollabTaskError::RateLimited);
                let task_handle = h.clone();
                self.answer(connection_id, &h, busy, move || {
                    vec![match hooks::exports() {
                        Some(exports) => {
                            tasks::fetch_image(&*exports, &task_handle, &room.decl, seq, &url, save)
                        }
                        None => tasks::refused_image(handle, seq, CollabTaskError::Denied),
                    }]
                });
                Ok(())
            }
            CollabFrame::Transcribe {
                handle,
                upload_ref,
                seq,
                final_,
            } => {
                let Some(h) = self.handle_of(connection_id, handle) else {
                    return Ok(());
                };
                let room = self.room_of(&h);
                let Some(decl) = room
                    .as_ref()
                    .map(|r| r.decl.clone())
                    .or_else(|| hooks::decl_of(&h.room.org_id, &h.room.addon_id))
                else {
                    return Ok(());
                };
                let refused = |error| CollabFrame::Transcript {
                    handle,
                    seq,
                    text: String::new(),
                    final_,
                    error: Some(error),
                };
                let busy = refused(CollabTaskError::RateLimited);
                let denied = refused(CollabTaskError::Denied);
                let task_handle = h.clone();
                let reference = upload_ref.clone();
                let started = self.answer(connection_id, &h, busy, move || {
                    vec![match hooks::exports() {
                        Some(exports) => {
                            let frame = tasks::transcribe(
                                &*exports,
                                &task_handle,
                                &decl,
                                &upload_ref,
                                seq,
                                final_,
                                Instant::now(),
                            );
                            // The browser inserts a final transcript itself,
                            // as a plain edit of its copy, so Core tells the
                            // owner addon here.
                            if let CollabFrame::Transcript {
                                text,
                                final_: true,
                                error: None,
                                ..
                            } = &frame
                            {
                                if !text.trim().is_empty() {
                                    if let Some(room) = &room {
                                        transcript_inserted(room, task_handle.user_id.clone());
                                    } else if let Some(relay) = &task_handle.relay {
                                        relay.dictated();
                                    }
                                }
                            }
                            frame
                        }
                        None => denied,
                    }]
                });
                if !started {
                    if let Some(exports) = hooks::exports() {
                        tasks::discard_recording(&*exports, &h, &reference);
                    }
                }
                Ok(())
            }
            CollabFrame::ListVersions { handle, seq } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                // Version rows without their snapshots, read at once like
                // the client registry a `Join` reads: no task slot, so the
                // answer cannot be refused for lack of one.
                let (head, entries) = versions::list(
                    &room.key,
                    &room.decl,
                    h.can_write(),
                    &user_name,
                )
                .unwrap_or_else(|e| {
                    tracing::warn!(addon = %room.key.addon_id, error = e.kind(), "collab: versions not read");
                    (0, Vec::new())
                });
                self.reply(
                    connection_id,
                    &h,
                    CollabFrame::Versions {
                        handle,
                        seq,
                        head,
                        entries,
                    },
                );
                Ok(())
            }
            CollabFrame::GetVersion {
                handle,
                seq,
                version_id,
            } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                if version_id.is_empty() || version_id.len() > validate::MAX_DOC_ID_BYTES {
                    return Err(Refusal::Malformed);
                }
                let state = move |result: Result<Vec<u8>, CollabTaskError>| {
                    let (state, error) = match result {
                        Ok(state) => (Some(state), None),
                        Err(error) => (None, Some(error)),
                    };
                    CollabFrame::VersionState {
                        handle,
                        seq,
                        state,
                        error,
                    }
                };
                // History is for editors (owner decision): a reader sees
                // only how many versions there are.
                if !h.can_write() {
                    self.reply(connection_id, &h, state(Err(CollabTaskError::Denied)));
                    return Ok(());
                }
                let busy = state(Err(CollabTaskError::RateLimited));
                self.answer(connection_id, &h, busy, move || {
                    vec![state(
                        versions::state_of(&room.key, &room.decl, &version_id)
                            .map(|state| state.to_vec()),
                    )]
                });
                Ok(())
            }
            CollabFrame::MarkVersion { handle, seq, name } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                if self.closed_unless_writer(&h, &room) {
                    return Ok(());
                }
                let written = move |error| CollabFrame::Written { handle, seq, error };
                if !versions::valid_name(&name) {
                    self.reply(connection_id, &h, written(Some(CollabTaskError::Failed)));
                    return Ok(());
                }
                let busy = written(Some(CollabTaskError::RateLimited));
                let writer = h.clone();
                self.answer(connection_id, &h, busy, move || {
                    vec![written(
                        global().mark_version(&room, &writer, name.trim()).err(),
                    )]
                });
                Ok(())
            }
            CollabFrame::RestoreVersion {
                handle,
                seq,
                version_id,
                base,
            } => {
                let Some((h, room)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                if version_id.is_empty() || version_id.len() > validate::MAX_DOC_ID_BYTES {
                    return Err(Refusal::Malformed);
                }
                let Ok(base) = yrs::Snapshot::decode_v1(&base) else {
                    return Err(Refusal::Malformed);
                };
                if self.closed_unless_writer(&h, &room) {
                    return Ok(());
                }
                let written = move |error| CollabFrame::Written { handle, seq, error };
                let busy = written(Some(CollabTaskError::RateLimited));
                let task_handle = h.clone();
                self.answer(connection_id, &h, busy, move || {
                    vec![written(
                        global()
                            .restore_version(&room, &task_handle, &version_id, base)
                            .err(),
                    )]
                });
                Ok(())
            }
            CollabFrame::PreviewMarkdown { handle, seq, text } => {
                let Some((h, _)) = self.target(connection_id, handle) else {
                    return Ok(());
                };
                let preview = move |result: Result<(Vec<u8>, Vec<u32>), CollabTaskError>| {
                    let (state, block_lines, error) = match result {
                        Ok((state, lines)) => (Some(state), lines, None),
                        Err(error) => (None, Vec::new(), Some(error)),
                    };
                    CollabFrame::Preview {
                        handle,
                        seq,
                        state,
                        block_lines,
                        error,
                    }
                };
                let busy = preview(Err(CollabTaskError::RateLimited));
                self.answer(connection_id, &h, busy, move || {
                    vec![preview(versions::preview(&text))]
                });
                Ok(())
            }
            CollabFrame::Open {
                request_id,
                addon_id,
                panel_id,
                panel_epoch,
                doc_id,
                want,
            } => {
                self.open_from_browser(
                    connection_id,
                    request_id,
                    addon_id,
                    panel_id,
                    panel_epoch,
                    doc_id,
                    want,
                );
                Ok(())
            }
            _ => Err(Refusal::Malformed),
        }
    }

    /// A markdown write of the source mode or a paste: not keystroke work, so
    /// it leaves the read loop, and its outcome is answered with `Written`
    /// of `seq`. A Read handle is closed instead, like an `Update` from it.
    /// A write frame through a `Read` handle closes it; true when it did.
    fn closed_unless_writer(&self, h: &Arc<Handle>, room: &Arc<Room>) -> bool {
        if h.can_write() {
            return false;
        }
        let fx = room.close_participants_handle(h, CollabCloseReason::Invalid);
        self.apply(room, fx);
        true
    }

    fn markdown_write(
        &self,
        connection_id: u64,
        h: &Arc<Handle>,
        room: &Arc<Room>,
        seq: u64,
        request: WriteRequest,
    ) {
        if self.closed_unless_writer(h, room) {
            return;
        }
        let handle = h.id;
        let written = move |error| CollabFrame::Written { handle, seq, error };
        let busy = written(Some(CollabTaskError::RateLimited));
        self.answer(connection_id, h, busy, move || {
            vec![written(write_error(global().write(request)))]
        });
    }

    // ---------------------------------------------------------------------
    // Versions
    // ---------------------------------------------------------------------

    /// Stores a version of the room's document and sends the new list to
    /// its handles. A version that could not be stored is due again.
    fn record_version(
        &self,
        room: &Arc<Room>,
        snapshot: &yrs::Snapshot,
        version: &VersionRecord,
        actor: Option<&str>,
        name: Option<(&str, &str)>,
        via: Option<&Handle>,
    ) -> Result<(), CollabError> {
        let new = versions::NewVersion {
            kind: version.kind,
            restored_from: version.restored_from.as_deref(),
            name,
            actor,
        };
        match versions::record(&room.key, &room.decl, snapshot, new, via) {
            Ok(changed) => {
                if changed {
                    self.push_versions(room);
                }
                Ok(())
            }
            Err(e) => {
                tracing::warn!(addon = %room.key.addon_id, error = e.kind(), "collab: version not stored");
                room.version_failed();
                Err(e)
            }
        }
    }

    /// Sends the document's versions to every participant of its room
    /// (`seq` 0): the whole list to a `Write` handle, `head` to a `Read`
    /// one.
    pub(crate) fn push_versions(&self, room: &Arc<Room>) {
        let (head, entries) = match versions::list(&room.key, &room.decl, true, &user_name) {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(addon = %room.key.addon_id, error = e.kind(), "collab: versions not read");
                return;
            }
        };
        let frames: Vec<(u64, CollabFrame)> = room
            .participants()
            .iter()
            .map(|h| {
                let frame = CollabFrame::Versions {
                    handle: h.id,
                    seq: 0,
                    head,
                    entries: if h.can_write() {
                        entries.clone()
                    } else {
                        Vec::new()
                    },
                };
                (h.connection_id, frame)
            })
            .collect();
        self.deliver(&frames, &[]);
    }

    /// The edits of this node since the last version become one, once
    /// everything the room applied is stored.
    fn version_edits(&self, room: &Arc<Room>, due: VersionDue) {
        if room.decl.versions_table.is_none() {
            return;
        }
        if let Some(snapshot) = room.version_point(Instant::now(), due) {
            let session = VersionRecord {
                kind: VersionKind::Session,
                restored_from: None,
            };
            let _ = self.record_version(room, &snapshot, &session, None, None, None);
        }
    }

    /// `MarkVersion`: names the document as it is now, after writing what
    /// the room holds unsaved.
    fn mark_version(
        &self,
        room: &Arc<Room>,
        handle: &Handle,
        name: &str,
    ) -> Result<(), CollabTaskError> {
        if handle.is_closed() || !handle.can_write() || room.decl.versions_table.is_none() {
            return Err(CollabTaskError::Denied);
        }
        let first = room.first_write_lock();
        let (fx, stored) = persist_queue(room);
        let point = if stored {
            room.version_point(Instant::now(), VersionDue::Always)
        } else {
            None
        };
        drop(first);
        self.apply(room, fx);
        // Edits arriving while the queue was written: the browser asks
        // again.
        let snapshot = point.ok_or(CollabTaskError::RateLimited)?;
        let session = VersionRecord {
            kind: VersionKind::Session,
            restored_from: None,
        };
        self.record_version(
            room,
            &snapshot,
            &session,
            Some(&handle.user_id),
            Some((name, &handle.user_id)),
            Some(handle),
        )
        .map_err(|error| error.as_task_error())
    }

    /// `RestoreVersion`: the version's title and body written over the live
    /// document as new changes, node for node. Only from the state the user
    /// restored from (`base`): first the document as it is becomes a version
    /// - a restore never goes ahead without it - then the write, stale if
    /// anything (title or body, of anyone) changed since `base`.
    fn restore_version(
        &self,
        room: &Arc<Room>,
        h: &Arc<Handle>,
        version_id: &str,
        base: yrs::Snapshot,
    ) -> Result<(), CollabTaskError> {
        if room.decl.versions_table.is_none() {
            return Err(CollabTaskError::Denied);
        }
        let state = versions::state_of(&room.key, &room.decl, version_id)?;
        let first = room.first_write_lock();
        let (fx, stored) = persist_queue(room);
        // Unsaved edits: the browser asks again. The base is compared under
        // the room's lock before the due version is taken, so a refused
        // restore keeps it.
        let point = if stored {
            room.restore_point(&base)
        } else {
            Err(CollabTaskError::RateLimited)
        };
        drop(first);
        self.apply(room, fx);
        let current = point?;
        let session = VersionRecord {
            kind: VersionKind::Session,
            restored_from: None,
        };
        self.record_version(room, &current, &session, Some(&h.user_id), None, Some(h))
            .map_err(|error| error.as_task_error())?;
        let request = WriteRequest {
            key: room.key.clone(),
            decl: room.decl.clone(),
            author: h.user_id.clone(),
            kind: UpdateKind::Write,
            content: WriteContent::Version { state, base },
            mode: CollabApplyMode::Replace,
            base_sha256: None,
            create_row: None,
            title: None,
            insert_at: None,
            selection: None,
            receipt: None,
            via: Some(h.clone()),
            dictated: false,
            version: Some(VersionRecord {
                kind: VersionKind::Restore,
                restored_from: Some(version_id.to_string()),
            }),
        };
        match write_error(self.write(request)) {
            None => Ok(()),
            Some(error) => Err(error),
        }
    }

    /// Runs a blocking task of a handle off the read loop, in one of the
    /// bounded task slots, and sends its answer (one frame, or several as
    /// one bulk batch) to the connection that asked, and only to it. Without a free slot `busy` is the answer at
    /// once (nothing waits in a queue) and `false` is returned. Either answer
    /// is published while the handle is open, excluding its close: a handle
    /// closed meanwhile gets no answer after its `Closed`.
    fn answer(
        &self,
        connection_id: u64,
        h: &Arc<Handle>,
        busy: CollabFrame,
        task: impl FnOnce() -> Vec<CollabFrame> + Send + 'static,
    ) -> bool {
        let Some(outbox) = self.connection(connection_id).map(|c| c.outbox.clone()) else {
            return false;
        };
        let Some(slot) = tasks::task_slot(h) else {
            tracing::debug!(addon = %h.room.addon_id, "collab: task refused, no free slot");
            h.while_open(|| self.push_to(connection_id, &outbox, std::slice::from_ref(&busy)));
            return false;
        };
        let h = h.clone();
        run_blocking(move || {
            let frames = task();
            drop(slot);
            if !frames.is_empty() {
                h.while_open(|| global().push_to(connection_id, &outbox, &frames));
            }
        });
        true
    }

    /// Answers a handle at once while it is open.
    fn reply(&self, connection_id: u64, h: &Handle, frame: CollabFrame) {
        if let Some(connection) = self.connection(connection_id) {
            h.while_open(|| {
                self.push_to(
                    connection_id,
                    &connection.outbox,
                    std::slice::from_ref(&frame),
                )
            });
        }
    }

    /// Queues one frame, or several as one bulk batch, for a connection; an
    /// overflow rebuilds its outbox.
    fn push_to(&self, connection_id: u64, outbox: &CollabOutbox, frames: &[CollabFrame]) {
        let kind = if frames.len() > 1 {
            OutboxKind::Bulk
        } else {
            OutboxKind::Regular
        };
        if outbox.push_batch(frames, kind) == OutboxPush::Overflow {
            self.rebuild(connection_id, outbox);
        }
    }

    /// Queues control frames (and what goes with them) as regular traffic;
    /// an overflow rebuilds the outbox.
    fn queue(&self, connection_id: u64, outbox: &CollabOutbox, frames: &[CollabFrame]) {
        if outbox.push_batch(frames, OutboxKind::Regular) == OutboxPush::Overflow {
            self.rebuild(connection_id, outbox);
        }
    }

    /// Rebuilds an overflowed outbox from its ledger; `Resync` goes to the
    /// connection's handles the browser knows of. Takes no room lock or
    /// gate, so it may run under a gate; greeting again what the overflow
    /// dropped is left to a task of its own.
    fn rebuild(&self, connection_id: u64, outbox: &CollabOutbox) {
        tracing::debug!(connection_id, "collab: outbox overflow, rebuilt");
        let live: Vec<u64> = self
            .handles
            .of_connection(connection_id)
            .into_iter()
            .filter(|id| {
                self.handles
                    .get(*id)
                    .is_some_and(|h| !h.is_unpublished_browser())
            })
            .collect();
        if outbox.rebuild(&live) {
            let run = move || global().rehello(connection_id);
            match tokio::runtime::Handle::try_current() {
                Ok(rt) => {
                    rt.spawn_blocking(run);
                }
                // Never inline: the caller may hold a gate the greeting
                // takes.
                Err(_) => {
                    std::thread::spawn(run);
                }
            }
        }
    }

    /// The rehello task of a connection: every handle still owed the `Hello`
    /// an overflow dropped gets a fresh one, under its room lock and gate.
    fn rehello(&self, connection_id: u64) {
        let Some(connection) = self.connection(connection_id) else {
            return;
        };
        let outbox = connection.outbox.clone();
        loop {
            let entries = outbox.take_rehello();
            if entries.is_empty() {
                return;
            }
            for (handle_id, version) in entries {
                // Gone from the registry: the path that removed it settles
                // what the browser is owed (its `Closed`, or `forget` on a
                // leave), so nothing of the ledger is touched here.
                let Some(handle) = self.handles.get(handle_id) else {
                    continue;
                };
                if let Some(relay) = &handle.relay {
                    if relay.regreet(&handle, &outbox, version) == OutboxPush::Overflow {
                        self.rebuild(connection_id, &outbox);
                    }
                    continue;
                }
                let Some(room) = self.room_of(&handle) else {
                    continue;
                };
                let mut overflow = false;
                room.regreet(&handle, |hello, state| {
                    overflow = outbox.push_rehello(handle_id, version, hello, state)
                        == OutboxPush::Overflow;
                });
                if overflow {
                    self.rebuild(connection_id, &outbox);
                }
            }
        }
    }

    /// The handle and its room, or `Closed{not_found}` to the sender when
    /// the handle is not one of its open handles.
    fn target(&self, connection_id: u64, handle: u64) -> Option<(Arc<Handle>, Arc<Room>)> {
        let found = self
            .handle_of(connection_id, handle)
            .and_then(|h| self.room_of(&h).map(|room| (h, room)));
        // A handle waiting for its confirmation is not lost: its frames are
        // dropped without closing it.
        if found.is_none() && self.own_handle(connection_id, handle).is_none() {
            if let Some(connection) = self.connection(connection_id) {
                let closed = CollabFrame::Closed {
                    handle,
                    reason: CollabCloseReason::NotFound,
                };
                self.push_to(
                    connection_id,
                    &connection.outbox,
                    std::slice::from_ref(&closed),
                );
            }
        }
        found
    }

    // ---------------------------------------------------------------------
    // Writes without a client
    // ---------------------------------------------------------------------

    /// Writes content into a document without a client: computed on a
    /// private copy under a fresh client id, off the room lock, then stored
    /// after every update the room holds unwritten (the write was computed
    /// on them), applied to the room and sent to its participants.
    pub fn write(&self, request: WriteRequest) -> Result<(CollabApplyStatus, Hash32), CollabError> {
        validate_doc_id(&request.key.doc_id)?;
        // No other write reaches the store meanwhile. The write is computed
        // on a snapshot off the room lock and committed only on the very
        // document it was computed on, with everything in it stored; an edit
        // that landed meanwhile makes it compute again on the live document
        // (a paste then keeps text another tab added to what it deletes).
        // A room released before the lock was taken is out of the map: the
        // write goes to the next room of the key, read after its last write.
        let (room, mut fx, written) = loop {
            let room = self.room(&request.key, &request.decl)?;
            if !room.is_loaded() {
                let (loaded, token) = self.load(&room)?;
                let stale = self.install(&room, loaded, token);
                if !room.is_loaded() {
                    if stale {
                        continue;
                    }
                    return Err(CollabError::Busy);
                }
            }
            let first = room.first_write_lock();
            if room.is_retired() {
                continue;
            }
            if let Some(receipt) = &request.receipt {
                if let Some(answer) = receipt.result(&room.key)? {
                    break (
                        room.clone(),
                        Effects::default(),
                        Ok((answer.status, answer.content_sha256)),
                    );
                }
                if request.create_row.is_some() && store::parent_exists(&room.key, &room.decl)? {
                    return Err(CollabError::Refused("parent_exists"));
                }
            }
            let client_id = issue_client_id(room.state_vector().as_ref(), &room, &request.author)?;
            let version = request.version.clone().or_else(|| {
                (room.decl.versions_table.is_some() && room.participant_count() == 0).then_some(
                    VersionRecord {
                        kind: VersionKind::Write,
                        restored_from: None,
                    },
                )
            });
            let mut fx = Effects::default();
            let written = write_locked(&room, client_id, &request, version.as_ref(), &mut fx)
                .and_then(|(status, content_sha256)| {
                    if let Some(receipt) = &request.receipt {
                        if status != CollabApplyStatus::Applied {
                            receipt.remember(
                                &room.key,
                                &room.decl,
                                tentaflow_sdk_spec::CollabApplyOutput {
                                    status,
                                    content_sha256,
                                },
                            )?;
                        }
                    }
                    Ok((status, content_sha256))
                });
            drop(first);
            if version.is_some() && matches!(written, Ok((CollabApplyStatus::Applied, _))) {
                self.push_versions(&room);
            }
            break (room, fx, written);
        };
        if matches!(written, Ok((CollabApplyStatus::Applied, _))) {
            tracing::debug!(addon = %request.key.addon_id, "collab: write without a client applied");
            if request.dictated {
                fx.dictated = Some(request.author.clone());
            }
        }
        self.apply(&room, fx);
        self.feed(&room);
        // A room nobody has open is released once the write is stored, not
        // after the idle delay: a bulk write (a tag renamed on every note)
        // would otherwise hold one room slot per document for minutes and
        // stop at the instance's room cap. One that could not store
        // everything stays and keeps retrying.
        if room.participant_count() == 0 {
            self.retire(&room, false);
        }
        written
    }

    // ---------------------------------------------------------------------
    // Rooms
    // ---------------------------------------------------------------------

    /// The room of `key`, created when missing; refused while the instance
    /// stops (checked under the rooms lock, where `stop_instance` marks it,
    /// so no room appears after it collected the instance's rooms).
    /// At the instance's room cap an idle room (no handle, everything
    /// stored) is released to make space; only rooms in use refuse a new one.
    fn room(&self, key: &RoomKey, decl: &Arc<CollabStoreDecl>) -> Result<Arc<Room>, CollabError> {
        loop {
            let mut rooms = self.rooms.lock();
            if self.instance_stopping(key) {
                return Err(CollabError::Refused("stopping"));
            }
            if let Some(room) = rooms.get(key).filter(|room| !room.is_retired()) {
                return Ok(room.clone());
            }
            let instance: Vec<Arc<Room>> = rooms
                .iter()
                .filter(|(k, _)| k.org_id == key.org_id && k.addon_id == key.addon_id)
                .map(|(_, room)| room.clone())
                .collect();
            if instance.len() < MAX_ROOMS_PER_INSTANCE {
                let room = Arc::new(Room::new(key.clone(), decl.clone()));
                rooms.insert(key.clone(), room.clone());
                drop(rooms);
                self.start_ticker();
                return Ok(room);
            }
            drop(rooms);
            // `retire` checks idleness again under the room's first-write
            // lock, where a handle registers.
            let freed = instance
                .iter()
                .filter(|room| room.participant_count() == 0)
                .any(|room| self.retire(room, false));
            if !freed {
                return Err(CollabError::Quota);
            }
        }
    }

    /// Loads a room off the async runtime. A failure a later attempt may not
    /// repeat (busy or locked database, pool timeout) is retried after
    /// `LOAD_RETRY_DELAYS`: right after a start the store is often busy with
    /// other writers, and closing the handles then made an existing note look
    /// deleted. What still fails closes them `unavailable` (`expired` while
    /// the instance stops), never `not_found`: a load confirms no document
    /// missing.
    fn spawn_load(&self, room: Arc<Room>) {
        if !room.claim_load() {
            return;
        }
        let timer = crate::services::pipeline_rate::timer("collab.load", &room.key.addon_id);
        run_blocking(move || {
            let _timer = timer;
            let started = Instant::now();
            let mut retries = LOAD_RETRY_DELAYS.iter();
            let error = loop {
                match global().load(&room) {
                    Ok((loaded, token)) => {
                        if global().install(&room, loaded, token) {
                            return;
                        }
                        tracing::debug!(
                            addon = %room.key.addon_id,
                            ms = started.elapsed().as_millis() as u64,
                            "collab: room loaded"
                        );
                        return;
                    }
                    Err(e) if e.is_retryable() => match retries.next() {
                        Some(delay) => {
                            tracing::debug!(addon = %room.key.addon_id, error = e.kind(), "collab: room load retried");
                            std::thread::sleep(*delay);
                        }
                        None => break e,
                    },
                    Err(e) => break e,
                }
            };
            room.load_failed();
            tracing::warn!(addon = %room.key.addon_id, error = error.kind(), "collab: room load failed");
            let reason = match error {
                CollabError::Refused("stopping") => CollabCloseReason::Expired,
                _ => CollabCloseReason::Unavailable,
            };
            let fx = room.close_participants(None, reason);
            global().apply(&room, fx);
        });
    }

    /// Reads a room's document, after marking its collab store in use by
    /// this process and reading its crash counter (refused when that cannot
    /// be written: no room of the instance is greeted then), with the load
    /// token taken before the read.
    fn load(&self, room: &Room) -> Result<(store::LoadedDoc, u64), CollabError> {
        if self.instance_stopping(&room.key) {
            return Err(CollabError::Refused("stopping"));
        }
        let id = (room.key.org_id.clone(), room.key.addon_id.clone());
        let crash_gen = {
            let mut boots = self.boots.lock();
            match boots.get(&id) {
                Some(crash_gen) => *crash_gen,
                None => {
                    let crash_gen = store::arm_running(&id.0, &id.1)?;
                    boots.insert(id, crash_gen);
                    crash_gen
                }
            }
        };
        room.set_crash_gen(crash_gen);
        let token = room.load_token();
        Ok((store::load(&room.key, &room.decl)?, token))
    }

    fn instance_stopping(&self, key: &RoomKey) -> bool {
        self.stopping
            .lock()
            .contains(&(key.org_id.clone(), key.addon_id.clone()))
    }

    /// Installs a loaded document. Its `Hello`s are queued under the closed
    /// marker: once `close_addon` marked the addon, the waiting participants
    /// are closed and none is greeted. A generation raised after a refusal
    /// is stored first: a room the store cannot take it for greets nobody
    /// and closes its handles (`Closed{expired}`, the tabs keep their edits).
    /// Storing and installing run under `first_write_lock`, so no batch is
    /// refused in between; a load read before the document was dropped
    /// again is not installed but read once more (`true` then).
    fn install(&self, room: &Arc<Room>, loaded: store::LoadedDoc, token: u64) -> bool {
        let size = NoteSize::of(&loaded.doc).unwrap_or_default();
        let first = room.first_write_lock();
        if !store_epoch(room) {
            drop(first);
            room.load_failed();
            let fx = room.close_participants(None, CollabCloseReason::Expired);
            self.apply(room, fx);
            return false;
        }
        let closed = self.closed_addons.lock();
        let mut fx = if closed.contains(&room.key.addon_id) {
            room.close_participants(None, CollabCloseReason::Revoked)
        } else {
            Effects::default()
        };
        // The tabs that dropped their copies are greeted with new client
        // ids, issued against the document about to be installed; the room
        // hands them over only if the install greets.
        let sv = loaded.doc.transact().state_vector();
        let fresh: HashMap<u64, u64> = room
            .needing_client()
            .into_iter()
            .filter_map(|h| Some((h.id, fresh_client_id(&sv, room, &h.user_id)?)))
            .collect();
        let installed = room.install(loaded, token, size, &fresh);
        let done = matches!(installed, room::Installed::Done(_));
        let reload = match installed {
            room::Installed::Done(more) => {
                fx.merge(more);
                false
            }
            room::Installed::Refused => {
                fx.merge(room.close_participants(None, CollabCloseReason::Expired));
                false
            }
            room::Installed::Stale => true,
            room::Installed::Waiting | room::Installed::Skipped => false,
        };
        self.deliver(
            &std::mem::take(&mut fx.frames),
            &std::mem::take(&mut fx.batches),
        );
        self.deliver_greetings(&std::mem::take(&mut fx.greetings));
        drop(closed);
        drop(first);
        // Closing handles may audit an abandoned recording, and the effects
        // may flush: off the locks.
        self.apply(room, fx);
        // Rows stored while the load read (a replicated predecessor of a
        // row it saw) were announced to a room that was not loaded yet:
        // they are read now, or the document would wait for them.
        if done {
            self.feed(room);
        }
        if reload {
            self.spawn_load(room.clone());
        }
        reload
    }

    /// Queues frames for their connections, in order: single frames as
    /// regular traffic, batches as bulk.
    fn deliver(&self, frames: &[(u64, CollabFrame)], batches: &[(u64, Vec<CollabFrame>)]) {
        let items: Vec<(u64, &[CollabFrame], OutboxKind)> = frames
            .iter()
            .map(|(c, f)| (*c, std::slice::from_ref(f), OutboxKind::Regular))
            .chain(
                batches
                    .iter()
                    .map(|(c, b)| (*c, b.as_slice(), OutboxKind::Bulk)),
            )
            .collect();
        // Per connection, the item that overflowed its queue: that item was
        // recorded by its push, the ones after it were never offered.
        let mut overflowed: Vec<(u64, usize)> = Vec::new();
        {
            let connections = self.connections.read();
            for (index, (connection_id, batch, kind)) in items.iter().enumerate() {
                if overflowed.iter().any(|(c, _)| c == connection_id) {
                    continue;
                }
                let Some(connection) = connections.get(connection_id) else {
                    continue;
                };
                if connection.outbox.push_batch(batch, *kind) == OutboxPush::Overflow {
                    overflowed.push((*connection_id, index));
                }
            }
        }
        for (connection_id, at) in overflowed {
            if let Some(connection) = self.connection(connection_id) {
                // What the overflow made this delivery skip still owes the
                // browser its control frames: the rebuild restores them.
                let skipped = items
                    .iter()
                    .enumerate()
                    .filter(|(index, (c, _, _))| *index > at && *c == connection_id)
                    .flat_map(|(_, (_, batch, _))| batch.iter())
                    .filter(|f| {
                        matches!(
                            f,
                            CollabFrame::Hello { .. }
                                | CollabFrame::Closed { .. }
                                | CollabFrame::Opened { .. }
                                | CollabFrame::OpenRefused { .. }
                        )
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                connection.outbox.note_skipped(&skipped);
                self.rebuild(connection_id, &connection.outbox);
            }
        }
    }

    /// Queues the greetings of handles under each handle's gate.
    fn deliver_greetings(&self, greetings: &[(Arc<Handle>, Vec<CollabFrame>)]) {
        for (handle, frames) in greetings {
            let Some(connection) = self.connection(handle.connection_id) else {
                continue;
            };
            handle.while_open(|| self.queue(handle.connection_id, &connection.outbox, frames));
        }
    }

    /// Forgets a handle that left its connection (closed, left, dropped)
    /// in the connection's ledger and panel mirror. Takes the opens lock:
    /// never called under it.
    fn retire_handle(&self, handle: &Handle) {
        let Some(connection) = self.connection(handle.connection_id) else {
            return;
        };
        connection.outbox.forget(handle.id);
        if let Some(opens) = connection.opens() {
            opens.lock().unbind(handle.id);
        }
    }

    /// Carries out what a room operation asked for.
    fn apply(&self, room: &Arc<Room>, fx: Effects) {
        let closed: Vec<Arc<Handle>> = fx
            .closed
            .iter()
            .filter_map(|id| {
                tasks::handle_closed(*id);
                self.handles.remove(*id)
            })
            .collect();
        self.resolve_unpublished(&fx.unpublished);
        self.deliver(&fx.frames, &fx.batches);
        self.deliver_greetings(&fx.greetings);
        // After the `Closed` frames were recorded: the ledger keeps them.
        for handle in &closed {
            self.retire_handle(handle);
        }
        if room.is_retired() {
            let mut rooms = self.rooms.lock();
            if rooms.get(&room.key).is_some_and(|r| Arc::ptr_eq(r, room)) {
                rooms.remove(&room.key);
            }
        } else {
            if fx.flush_now {
                self.flush(room.clone(), None);
            } else if fx.flush_later {
                self.flush(room.clone(), Some(room.batch_delay()));
            }
            if fx.reload {
                self.reload(room.clone());
            }
            if fx.materialize {
                materialize::schedule(&room.key, &room.decl, materialize::ROOM_IDLE);
            }
        }
        if let Some(author) = fx.created {
            room_created(room, author);
        }
        if let Some(author) = fx.dictated {
            notify_dictated(&room.key, &room.decl, author);
        }
    }

    /// Applies the update rows of the room's document past what it holds
    /// (written by a peer, the backfill or another path of this node) and
    /// sends them to its participants. Its own rows are skipped by id.
    pub(crate) fn feed(&self, room: &Arc<Room>) {
        if !room.is_loaded() {
            return;
        }
        let skip = room.own_rows();
        match store::read_after(&room.key, &room.decl, room.upto_rowid(), &skip) {
            Ok((rows, last)) => {
                let fx = room.catch_up(rows, last);
                self.apply(room, fx);
            }
            Err(e) => {
                tracing::warn!(addon = %room.key.addon_id, error = e.kind(), "collab: reading new rows failed")
            }
        }
    }

    /// Tells an open room whether the addon's view holds its document.
    pub(crate) fn mark_unindexed(&self, key: &RoomKey, unindexed: bool) {
        if let Some(room) = self.room_of_key(key) {
            let fx = room.set_unindexed(unindexed);
            self.apply(&room, fx);
        }
    }

    /// The open room of a document.
    pub(crate) fn room_of_key(&self, key: &RoomKey) -> Option<Arc<Room>> {
        self.rooms.lock().get(key).cloned()
    }

    /// Open rooms of one addon instance.
    pub(crate) fn rooms_of(&self, org_id: &str, addon_id: &str) -> Vec<Arc<Room>> {
        self.rooms
            .lock()
            .values()
            .filter(|r| r.key.org_id == org_id && r.key.addon_id == addon_id)
            .cloned()
            .collect()
    }

    /// Closes every handle of an addon that is being disabled or removed with
    /// `Closed{revoked}`; closing drops their file grants and recordings. No
    /// handle opens on it until [`Self::reopen_addon`]. Returns how many
    /// closed.
    pub fn close_addon(&self, addon_id: &str) -> u32 {
        self.closed_addons.lock().insert(addon_id.to_owned());
        let rooms: Vec<Arc<Room>> = self
            .rooms
            .lock()
            .values()
            .filter(|r| r.key.addon_id == addon_id)
            .cloned()
            .collect();
        let mut closed = authority::close_matching(|h| h.room.addon_id == addon_id);
        for room in rooms {
            let fx = room.close_participants(None, CollabCloseReason::Revoked);
            closed += fx.closed.len() as u32;
            self.apply(&room, fx);
        }
        closed
    }

    /// Lets handles open on an addon again (enabled, or its runtime
    /// registered after an install or update).
    pub fn reopen_addon(&self, addon_id: &str) {
        self.closed_addons.lock().remove(addon_id);
    }

    fn addon_closed(&self, addon_id: &str) -> bool {
        self.closed_addons.lock().contains(addon_id)
    }

    /// Closes the handles of `user_id` on a document whose access is more
    /// than `allowed` (`None` = no access) with `Closed{revoked}`.
    pub(crate) fn restrict(
        &self,
        key: &RoomKey,
        user_id: &str,
        allowed: Option<CollabAccess>,
    ) -> u32 {
        let forwarded = authority::close_matching(|h| {
            &h.room == key
                && h.user_id == user_id
                && (allowed.is_none()
                    || (allowed == Some(CollabAccess::Read) && h.requested == CollabAccess::Write))
        });
        let Some(room) = self.room_of_key(key) else {
            return forwarded;
        };
        // A browser handle not published yet keeps its open: a read-only
        // answer lowers its ceiling, so the publication grants at most read.
        // Ceiling and grant change only under the handle's gate, so a lowered
        // ceiling either reaches the publication or finds the handle
        // published with write and closes it.
        let fx = room.close_where(
            |h| {
                h.user_id == user_id
                    && match allowed {
                        None => true,
                        Some(CollabAccess::Read) => {
                            !h.lower_ceiling() && h.access() == Some(CollabAccess::Write)
                        }
                        Some(CollabAccess::Write) => false,
                    }
            },
            CollabCloseReason::Revoked,
        );
        let closed = fx.closed.len() as u32;
        self.apply(&room, fx);
        closed + forwarded
    }

    /// Graceful shutdown: every room writes what its participants typed and its
    /// merged state, then every pending materialization runs. A clean exit
    /// loses no edit, and the addon's view matches the stored document.
    pub fn shutdown(&self) {
        let mut instances: HashSet<(String, String)> = self.boots.lock().keys().cloned().collect();
        instances.extend(
            self.rooms
                .lock()
                .keys()
                .map(|k| (k.org_id.clone(), k.addon_id.clone())),
        );
        let count = instances.len();
        for (org_id, addon_id) in instances {
            self.stop_instance(&org_id, &addon_id);
        }
        let materialized = materialize::run_all_now();
        tracing::info!(
            instances = count,
            materialized,
            "collab: flushed on shutdown"
        );
    }

    /// Stops one collab instance in order: nothing new is admitted, every
    /// room writes out under its `first_write_lock` (so a write in flight
    /// ends first), and the in-use mark is cleared only when no room left a
    /// piece or a generation unwritten; otherwise the next process counts
    /// a crash. `false` when something stayed unwritten.
    pub fn stop_instance(&self, org_id: &str, addon_id: &str) -> bool {
        let id = (org_id.to_owned(), addon_id.to_owned());
        let rooms: Vec<Arc<Room>> = {
            let rooms = self.rooms.lock();
            self.stopping.lock().insert(id.clone());
            rooms
                .values()
                .filter(|r| r.key.org_id == org_id && r.key.addon_id == addon_id)
                .cloned()
                .collect()
        };
        let mut written = true;
        for room in rooms {
            written &= self.retire(&room, true);
        }
        if written && self.boots.lock().contains_key(&id) {
            if let Err(e) = store::disarm_running(org_id, addon_id) {
                tracing::warn!(addon = %addon_id, error = e.kind(), "collab: in-use mark not cleared");
                written = false;
            }
        }
        written
    }

    /// Models the end of a process and the start of the next one for one
    /// instance: its rooms vanish unwritten (as after a crash, unless
    /// `stop_instance` ran first) and its in-use mark is read again on the
    /// next load.
    #[cfg(test)]
    pub(crate) fn restart_instance_for_test(&self, org_id: &str, addon_id: &str) {
        let id = (org_id.to_owned(), addon_id.to_owned());
        let mut rooms = self.rooms.lock();
        rooms.retain(|k, _| k.org_id != org_id || k.addon_id != addon_id);
        self.boots.lock().remove(&id);
        self.stopping.lock().remove(&id);
    }

    /// Writes the room's batch, now or after `delay`.
    fn flush(&self, room: Arc<Room>, delay: Option<Duration>) {
        let run = move || {
            if room.has_queued() {
                let fx = write_batch(&room);
                global().apply(&room, fx);
                global().feed(&room);
            }
        };
        match (delay, tokio::runtime::Handle::try_current()) {
            (Some(delay), Ok(rt)) => {
                rt.spawn(async move {
                    tokio::time::sleep(delay).await;
                    let _ = tokio::task::spawn_blocking(run).await;
                });
            }
            _ => run_blocking(run),
        }
    }

    /// Rebuilds a room from the store: after its held updates went over
    /// budget, or after the store refused a batch the room had applied.
    /// Unwritten batches are written, the document is read again and every
    /// participant joins again.
    fn reload(&self, room: Arc<Room>) {
        tracing::warn!(addon = %room.key.addon_id, "collab: room rebuilt from the store");
        let (fx, reload) = room.unload();
        self.apply(&room, fx);
        if reload {
            run_blocking(move || global().finish_rebuild(room));
        }
    }

    /// Second half of a rebuild: the updates queued before it are stored
    /// first, and only then is the document read again (every batch stored
    /// without a document makes earlier reads stale). A transient failure is
    /// retried by `persist_queue`, which comes back here while the room has
    /// no document: the one retry path of a rebuild.
    pub(crate) fn finish_rebuild(&self, room: Arc<Room>) {
        store_epoch(&room);
        let first = room.first_write_lock();
        // Without a document no update is queued meanwhile: written whole,
        // the queue is empty.
        let (fx, saved) = persist_queue(&room);
        drop(first);
        self.apply(&room, fx);
        if saved {
            self.spawn_load(room);
        }
    }

    /// Writes everything a room holds and drops it, closing its handles
    /// (`Closed{expired}`): models the end of a process that wrote its
    /// rooms (tests). `false` when something stayed unwritten.
    pub fn release(&self, key: &RoomKey) -> bool {
        let Some(room) = self.rooms.lock().get(key).cloned() else {
            return true;
        };
        self.retire(&room, true)
    }

    /// Releases a room: its last batch is written, then its generation is
    /// stored, and only then does it leave the map. All of it under
    /// `first_write_lock`, where `open` registers a handle, so a document
    /// opened meanwhile is read after the room's last write and with its
    /// final generation. `force`: its handles close and the room goes even
    /// with something unwritten (shutdown; the in-use mark then stays);
    /// otherwise a room that got a handle meanwhile or whose generation the
    /// store did not take stays. `false` when something stayed unwritten,
    /// a piece the room applied (queued, held or kept for a recheck) too.
    fn retire(&self, room: &Arc<Room>, force: bool) -> bool {
        let first = room.first_write_lock();
        if room.is_retired() {
            return true;
        }
        // Idleness is checked again here, where a handle registers: one may
        // have joined (and left) since the maintenance pass decided.
        let mut fx = if force {
            room.close_participants(None, CollabCloseReason::Expired)
        } else if room.participant_count() > 0 || room.is_loading() {
            return false;
        } else {
            Effects::default()
        };
        // An update decoded before the participants closed may still be on
        // its way to the room lock: from here the room takes none, so what
        // the last write leaves unsaved is final.
        room.seal(true);
        let (more, stored) = persist_queue(room);
        fx.merge(more);
        if room.is_retired() {
            drop(first);
            self.apply(room, fx);
            return false;
        }
        if stored {
            self.version_edits(room, VersionDue::Edited);
        }
        let (more, due) = room.maintain(Instant::now() + room::ROOM_IDLE_RELEASE);
        fx.merge(more);
        if let Some((state, upto, schema)) = due.save {
            if let Err(e) = store::save_state(&room.key, &room.decl, &state, upto, schema) {
                tracing::warn!(addon = %room.key.addon_id, error = e.kind(), "collab: state save failed");
            }
        }
        let epoch_stored = store_epoch(room);
        let written = stored && epoch_stored && !room.has_unsaved_pieces();
        // An idle room that could not write everything stays, unsealed,
        // and keeps retrying; an exhausted one stays until shutdown.
        if !force && !written {
            room.seal(false);
            drop(first);
            self.apply(room, fx);
            return false;
        }
        // Nothing is retried or rebuilt on a room that is going.
        fx.flush_now = false;
        fx.flush_later = false;
        fx.reload = false;
        {
            let mut rooms = self.rooms.lock();
            room.retire();
            if rooms.get(&room.key).is_some_and(|r| Arc::ptr_eq(r, room)) {
                rooms.remove(&room.key);
            }
        }
        drop(first);
        // A pending materialization of the document is due now; it reads
        // the rows just written.
        let materialize = fx.materialize || materialize::is_pending(&room.key);
        fx.materialize = false;
        self.apply(room, fx);
        if materialize {
            materialize::schedule(&room.key, &room.decl, Duration::ZERO);
        }
        written
    }

    fn start_ticker(&self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.ticker.swap(true, Ordering::AcqRel) {
            return;
        }
        rt.spawn(async {
            let mut tick = tokio::time::interval(MAINTENANCE_TICK);
            let mut checks = hooks::StorageChecks::default();
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                checks = tokio::task::spawn_blocking(move || {
                    global().maintain(&mut checks);
                    checks
                })
                .await
                .unwrap_or_default();
            }
        });
    }

    /// One maintenance pass over every room.
    fn maintain(&self, checks: &mut hooks::StorageChecks) {
        let now = Instant::now();
        let rooms: Vec<Arc<Room>> = self.rooms.lock().values().cloned().collect();
        if let Some(exports) = hooks::exports() {
            checks.check(&*exports, &rooms, now);
        }
        for room in rooms {
            if room.is_retired() {
                continue;
            }
            let (mut fx, due) = room.maintain(now);
            fx.merge(room.close_unconfirmed(now));
            self.apply(&room, fx);
            if let Some((state, upto, schema)) = due.save {
                if let Err(e) = store::save_state(&room.key, &room.decl, &state, upto, schema) {
                    tracing::warn!(addon = %room.key.addon_id, error = e.kind(), "collab: state save failed");
                }
            }
            self.version_edits(&room, VersionDue::Idle);
            if due.release {
                self.retire(&room, false);
            }
        }
        materialize::run_due(now);
        tasks::sweep_recordings(now);
        hooks::prune_clients();
        hooks::recheck_open_handles();
    }

    #[cfg(test)]
    pub(crate) fn room_for_test(&self, key: &RoomKey) -> Option<Arc<Room>> {
        self.rooms.lock().get(key).cloned()
    }
}

/// The answer of a markdown write to the browser: `None` = written or
/// unchanged.
fn write_error(
    result: Result<(CollabApplyStatus, Hash32), CollabError>,
) -> Option<CollabTaskError> {
    match result {
        Ok((CollabApplyStatus::Applied | CollabApplyStatus::Unchanged, _)) => None,
        // A base the note moved past, or a position in edits the room does
        // not hold yet: the browser reads it again.
        Ok(_) => Some(CollabTaskError::Stale),
        Err(error) => Some(error.as_task_error()),
    }
}

/// The canonical markdown of what the room holds, its SHA-256 and the
/// room's generation, read off the room lock.
fn source_of(room: &Room) -> Option<(String, Hash32, u64)> {
    let snapshot = room.snapshot()?;
    let copy = tentaflow_richdoc::new_ydoc(None);
    let update = Update::decode_v1(&snapshot.state).ok()?;
    copy.transact_mut().apply_update(update).ok()?;
    let txn = copy.transact();
    let (text, sha256) = room::markdown_of(&txn).ok()?;
    Some((text, sha256, snapshot.epoch))
}

/// The name a version shows for one of its authors.
fn user_name(user_id: &str) -> String {
    hooks::exports().map_or_else(|| user_id.to_string(), |e| e.user_name(user_id))
}

/// Tells the owning addon, and no other, that the first edit of a draft
/// created its parent row, so its UI shows what exists only for stored
/// documents. Delivered to `on_event` directly, never through the bus,
/// which would hand the document id to every subscriber.
fn notify_created(key: &RoomKey, decl: &CollabStoreDecl, author: String) {
    let event = CollabCreatedEvent {
        store: decl.name.clone(),
        doc_id: key.doc_id.clone(),
    };
    notify_addon(key, COLLAB_CREATED_EVENT, &event, author);
}

/// `collab.created` of a draft that has just been stored, then the
/// `collab.dictated` it held: the addon finds the parent row for both.
fn room_created(room: &Room, author: String) {
    notify_created(&room.key, &room.decl, author);
    if let Some(dictating) = room.take_dictated() {
        notify_dictated(&room.key, &room.decl, dictating);
    }
}

/// A final transcript the browser inserts itself: `collab.dictated` now, or
/// once the draft it went into has its parent row.
fn transcript_inserted(room: &Room, author: String) {
    if !room.hold_dictated(author.clone()) {
        notify_dictated(&room.key, &room.decl, author);
    }
}

/// `collab.dictated`: text from dictation reached the document - written by
/// Core (`InsertMarkdown.dictated`) or inserted by the browser after a final
/// `Transcript`.
fn notify_dictated(key: &RoomKey, decl: &CollabStoreDecl, author: String) {
    let event = CollabDictatedEvent {
        store: decl.name.clone(),
        doc_id: key.doc_id.clone(),
    };
    notify_addon(key, COLLAB_DICTATED_EVENT, &event, author);
}

/// Delivers one collab event to the owning addon's `on_event` (never the
/// bus), off the caller's thread; events of one room keep their order only
/// as far as the blocking pool runs them in order.
fn notify_addon<T: minicbor::Encode<()>>(
    key: &RoomKey,
    event_type: &'static str,
    event: &T,
    author: String,
) {
    let (addon_id, org_id) = (key.addon_id.clone(), key.org_id.clone());
    let Some(payload) = minicbor::to_vec(event)
        .ok()
        .and_then(|bytes| minicbor::decode(&bytes).ok())
    else {
        return;
    };
    run_blocking(move || {
        let Some(exports) = hooks::exports() else {
            return;
        };
        let delivery = EventDelivery {
            event_type: event_type.to_string(),
            payload,
            source_addon: Some(addon_id.clone()),
            source_user: Some(author),
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
        };
        if let Err(e) = exports.notify(&addon_id, &org_id, &delivery) {
            tracing::warn!(addon = %addon_id, error = %e, "collab: event not delivered");
        }
    });
}

/// Times a write without a client is computed again because the document
/// changed under it before it was busy for good.
const WRITE_ATTEMPTS: usize = 4;

/// A write without a client computed on a snapshot.
enum Prepared {
    /// Nothing to write, on the document at `revision`.
    Unchanged(CollabApplyStatus, Hash32, u64),
    Ready(ReadyWrite),
}

/// A computed write, cut into stored rows and fan-out pieces.
struct ReadyWrite {
    outcome: WriteOutcome,
    data: Vec<u8>,
    rows: Vec<NewRow>,
    fanout: Vec<Vec<u8>>,
    /// The revision of the document the write was computed on.
    revision: u64,
}

/// Computes a write on the room's document as it is now, off the room lock.
fn prepare_write(
    room: &Room,
    client_id: u64,
    request: &WriteRequest,
    version: bool,
) -> Result<Prepared, CollabError> {
    let snapshot = room.snapshot().ok_or(CollabError::Busy)?;
    let mut outcome = compute_write(&snapshot, client_id, request, version)?;
    let Some(data) = outcome.update.take() else {
        return Ok(Prepared::Unchanged(
            outcome.status,
            outcome.sha,
            snapshot.revision,
        ));
    };
    let cut = |budget| split::pieces(&data, budget).map_err(|_| CollabError::TooLarge);
    let rows = cut(ROW_MAX_BYTES)?
        .into_iter()
        .map(|data| NewRow {
            kind: request.kind,
            data,
        })
        .collect();
    let fanout = cut(SYNC_PIECE_BYTES)?;
    Ok(Prepared::Ready(ReadyWrite {
        outcome,
        data,
        rows,
        fanout,
        revision: snapshot.revision,
    }))
}

/// The write loop under `first_write_lock`: compute, store the room's
/// queue, commit (or answer "nothing to write") when the document is still
/// the one computed on and stored whole, compute again otherwise. The last attempt holds client updates back while it
/// computes, so a busy document still takes the write. Effects to carry
/// out go to `fx`.
fn write_locked(
    room: &Room,
    client_id: u64,
    request: &WriteRequest,
    version: Option<&VersionRecord>,
    fx: &mut Effects,
) -> Result<(CollabApplyStatus, Hash32), CollabError> {
    for attempt in 1..=WRITE_ATTEMPTS {
        if attempt == WRITE_ATTEMPTS {
            let (queued, stored) = persist_queue(room);
            fx.merge_write(queued);
            if !stored || !room.begin_commit(None) {
                return Err(CollabError::Busy);
            }
            return match prepare_write(room, client_id, request, version.is_some()) {
                Ok(Prepared::Ready(ready)) => commit_write(room, request, ready, version, fx),
                Ok(Prepared::Unchanged(status, sha, _)) => {
                    fx.merge(room.end_commit(None));
                    Ok((status, sha))
                }
                Err(e) => {
                    fx.merge(room.end_commit(None));
                    Err(e)
                }
            };
        }
        let prepared = prepare_write(room, client_id, request, version.is_some())?;
        let (queued, stored) = persist_queue(room);
        fx.merge_write(queued);
        if !stored {
            return Err(CollabError::Busy);
        }
        match prepared {
            // "Nothing to write" is an answer about the stored note only
            // when the document it was computed on is stored whole and is
            // still the room's document.
            Prepared::Unchanged(status, sha, revision) => {
                if room.begin_commit(Some(revision)) {
                    fx.merge(room.end_commit(None));
                    return Ok((status, sha));
                }
            }
            Prepared::Ready(ready) => {
                if room.begin_commit(Some(ready.revision)) {
                    return commit_write(room, request, ready, version, fx);
                }
            }
        }
    }
    Err(CollabError::Busy)
}

/// Stores a write the room began committing and ends the commit.
fn commit_write(
    room: &Room,
    request: &WriteRequest,
    ready: ReadyWrite,
    version: Option<&VersionRecord>,
    fx: &mut Effects,
) -> Result<(CollabApplyStatus, Hash32), CollabError> {
    let stored = (|| {
        let pending = room.pending_create_row();
        let create = request.create_row.as_ref().or(pending.as_ref());
        let guard = match (&request.receipt, request.via.as_deref()) {
            (Some(receipt), _) => Some(store::WriteGuard::Apply(
                receipt,
                tentaflow_sdk_spec::CollabApplyOutput {
                    status: ready.outcome.status,
                    content_sha256: ready.outcome.sha,
                },
            )),
            (_, Some(handle)) => Some(store::WriteGuard::live(handle, &room.decl)?),
            _ => None,
        };
        // The metadata must not depend on the session surviving the
        // content commit, especially for a restore's source version.
        let history = if let Some(record) = version {
            let snapshot = ready
                .outcome
                .snapshot
                .as_ref()
                .ok_or(CollabError::Corrupt)?;
            versions::statement(
                &room.key,
                &room.decl,
                snapshot,
                versions::NewVersion {
                    kind: record.kind,
                    restored_from: record.restored_from.as_deref(),
                    name: None,
                    actor: Some(&request.author),
                },
                Some((&ready.data, &request.author)),
            )?
        } else {
            None
        };
        store::persist(
            &room.key,
            &room.decl,
            &[(request.author.as_str(), ready.rows.as_slice())],
            create,
            guard,
            history,
        )
        .map(|()| pending.is_some() && room.mark_created())
    })();
    match stored {
        Ok(created) => {
            let row_ids = ready
                .rows
                .iter()
                .map(|r| store::row_id(&room.key.doc_id, &r.data))
                .collect();
            fx.merge(room.end_commit(Some(room::OwnWrite {
                data: &ready.data,
                row_ids,
                pieces: ready.fanout,
                size: ready.outcome.size,
                version: version.is_some(),
            })));
            if created {
                fx.created = Some(request.author.clone());
            }
            Ok((ready.outcome.status, ready.outcome.sha))
        }
        Err(e) => {
            fx.merge(room.end_commit(None));
            Err(e)
        }
    }
}

/// Writes the room's unsaved updates and ends the batch; the effects are
/// carried out by the caller, after `first_write_lock` is released.
fn write_batch(room: &Room) -> Effects {
    let _first = room.first_write_lock();
    persist_queue(room).0
}

/// Writes the room's unsaved updates in one transaction, in the order the
/// room applied them and each with its author, creating a draft's parent
/// row with them. One transaction: a held update released by the one it
/// built on is queued before it, so a crash or a refusal between two
/// writes would store an update without what it needs. Called under
/// `first_write_lock`. Returns the batch's effects and whether everything
/// queued was written: a retried batch is written alone, and what was
/// queued behind it follows at once, or a caller that drops the room or
/// reads the store next (shutdown, a rebuild) would lose it.
fn persist_queue(room: &Room) -> (Effects, bool) {
    let mut fx = Effects::default();
    loop {
        let Some(batch) = room.take_batch() else {
            return (fx, true);
        };
        let left_queued = batch.left_queued;
        let (more, stored) = persist_batch(room, batch);
        fx.merge_write(more);
        if !stored || !left_queued {
            return (fx, stored);
        }
    }
}

/// Writes one batch taken by [`Room::take_batch`] and schedules its retry.
fn persist_batch(room: &Room, batch: room::Batch) -> (Effects, bool) {
    let started = Instant::now();
    let pending = room.pending_create_row();
    let runs: Vec<(&str, &[NewRow])> = batch
        .runs
        .iter()
        .map(|run| (run.author.as_str(), run.rows.as_slice()))
        .collect();
    let outcome = batch
        .authorization_epoch(&room.key, &room.decl)
        .and_then(|epoch| {
            store::persist(
                &room.key,
                &room.decl,
                &runs,
                pending.as_ref(),
                epoch.map(store::WriteGuard::Session),
                None,
            )
        });
    let created = (outcome.is_ok() && pending.is_some() && room.mark_created())
        .then(|| batch.runs[0].author.clone());
    tracing::debug!(
        addon = %room.key.addon_id,
        runs = batch.runs.len(),
        written = outcome.is_ok(),
        bytes = batch.runs.iter().flat_map(|r| &r.rows).map(|r| r.data.len()).sum::<usize>(),
        ms = started.elapsed().as_millis() as u64,
        "collab: batch written"
    );
    let stored = outcome.is_ok();
    let mut fx = room.finish_batch(batch, outcome);
    fx.created = created;
    store_epoch(room);
    if fx.retry {
        // Retried after a pause, not in a tight loop.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let room_key = room.key.clone();
            let delay = room.retry_delay();
            rt.spawn(async move {
                tokio::time::sleep(delay).await;
                let room = global().rooms.lock().get(&room_key).cloned();
                match room {
                    Some(room) if room.is_loaded() => global().flush(room, None),
                    Some(room) => run_blocking(move || global().finish_rebuild(room)),
                    None => {}
                }
            });
        }
    }
    (fx, stored)
}

/// Writes the room's rebuild generation when the store does not hold it
/// yet, so a room loaded later (after a release or a restart) keeps
/// refusing copies of the old generation. `false` while it is not stored.
fn store_epoch(room: &Room) -> bool {
    let Some(epoch) = room.unsaved_epoch() else {
        return true;
    };
    match store::save_epoch(&room.key, &room.decl, epoch) {
        Ok(()) => {
            room.epoch_stored(epoch);
            true
        }
        Err(e) => {
            tracing::error!(
                addon = %room.key.addon_id,
                error = e.kind(),
                "collab: rebuild generation not stored, room kept in memory"
            );
            false
        }
    }
}

/// The source of a note as `Source` frames: one, or a batch of chunks of at
/// most [`SYNC_PIECE_BYTES`] cut at char boundaries, which the browser joins.
fn source_frames(handle: u64, text: &str, sha256: Hash32, epoch: u64) -> Vec<CollabFrame> {
    let mut chunks: Vec<&str> = Vec::new();
    let mut rest = text;
    while rest.len() > SYNC_PIECE_BYTES {
        let mut at = SYNC_PIECE_BYTES;
        while !rest.is_char_boundary(at) {
            at -= 1;
        }
        let (chunk, tail) = rest.split_at(at);
        chunks.push(chunk);
        rest = tail;
    }
    chunks.push(rest);
    let batch = (chunks.len() > 1).then(room::next_batch);
    let last = chunks.len() - 1;
    let total = batch.map(|_| chunks.len() as u32);
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, chunk)| CollabFrame::Source {
            handle,
            text: chunk.to_owned(),
            sha256,
            batch,
            left: batch.map(|_| (last - i) as u32),
            total,
            epoch,
        })
        .collect()
}

/// Outcome of [`compute_write`].
struct WriteOutcome {
    status: CollabApplyStatus,
    sha: Hash32,
    update: Option<Vec<u8>>,
    snapshot: Option<yrs::Snapshot>,
    /// The document's exact size with the update.
    size: NoteSize,
}

/// [`issue_client_id`] for a handle whose tab dropped its copy; `None`
/// (logged) when it cannot be registered, and the room then closes the
/// handle rather than greet it under its old id.
fn fresh_client_id(sv: &yrs::StateVector, room: &Room, user_id: &str) -> Option<u64> {
    issue_client_id(Some(sv), room, user_id)
        .map_err(|e| {
            tracing::warn!(addon = %room.key.addon_id, error = e.kind(), "collab: client id not renewed")
        })
        .ok()
}

/// A client id for `user_id` on the room's document: random, not in the
/// document (`sv`, when it is loaded) and registered on this node.
fn issue_client_id(
    sv: Option<&yrs::StateVector>,
    room: &Room,
    user_id: &str,
) -> Result<u64, CollabError> {
    loop {
        let id = random_id();
        if sv.is_some_and(|sv| sv.contains_client(&yrs::ClientID::new(id))) {
            continue;
        }
        if store::register_client(&room.key, &room.decl, id, user_id)? {
            return Ok(id);
        }
    }
}

/// Applies a write to a private copy of the document under `client_id` and
/// returns the update it produced. The base check and the canonical
/// comparison read the same copy. The result must keep the schema's content
/// rules and, when it grows the note, stay within its size limit.
fn compute_write(
    snapshot: &room::Snapshot,
    client_id: u64,
    request: &WriteRequest,
    version: bool,
) -> Result<WriteOutcome, CollabError> {
    let copy = tentaflow_richdoc::new_ydoc(Some(client_id));
    copy.transact_mut()
        .apply_update(Update::decode_v1(&snapshot.state).map_err(|_| CollabError::Corrupt)?)
        .map_err(|_| CollabError::Corrupt)?;
    let (current_md, current_sha) = room::markdown_of(&copy.transact())?;
    let current_title = copy
        .transact()
        .get_text(tentaflow_richdoc::TITLE)
        .map(|t| yrs::GetString::get_string(&t, &copy.transact()))
        .unwrap_or_default();
    let before = NoteSize {
        note: current_title.len() + current_md.len(),
        state: snapshot.state.len(),
    };
    let unchanged = |status| {
        Ok(WriteOutcome {
            status,
            sha: current_sha,
            update: None,
            snapshot: None,
            size: before,
        })
    };
    match request.mode {
        CollabApplyMode::Create if !snapshot.state_vector.is_empty() => {
            return unchanged(CollabApplyStatus::Stale)
        }
        CollabApplyMode::Replace => match (&request.content, request.base_sha256) {
            // The whole document, title included, must be the one the user
            // restored from: a title or a body changed meanwhile is stale.
            (WriteContent::Version { base, .. }, _) => {
                if !versions::same_snapshot(&copy.transact().snapshot(), base) {
                    return unchanged(CollabApplyStatus::Stale);
                }
            }
            (_, None) => return Err(CollabError::Invalid),
            (_, Some(base)) if base != current_sha => return unchanged(CollabApplyStatus::Stale),
            (_, Some(_)) => {}
        },
        _ => {}
    }
    if request
        .title
        .as_ref()
        .is_some_and(|t| t.len() > validate::MAX_TITLE_BYTES)
    {
        return Err(CollabError::TooLarge);
    }
    let title_changes = request.title.as_ref().is_some_and(|t| *t != current_title);
    let update = match &request.content {
        WriteContent::Version { state, .. } => {
            if request.mode != CollabApplyMode::Replace || request.title.is_some() {
                return Err(CollabError::Invalid);
            }
            let source = tentaflow_richdoc::new_ydoc(None);
            source
                .transact_mut()
                .apply_update(Update::decode_v1(state).map_err(|_| CollabError::Corrupt)?)
                .map_err(|_| CollabError::Corrupt)?;
            let mut txn = copy.transact_mut();
            ensure_schema(&mut txn);
            tentaflow_richdoc::restore_from(&mut txn, &source.transact())
                .map_err(|_| CollabError::Unreadable)?;
            txn.encode_update_v1()
        }
        WriteContent::Markdown { text } => {
            // Cheap first: text past the limit can only be refused.
            if text.len() > COLLAB_NOTE_MAX_BYTES && text.len() > before.note {
                return Err(CollabError::NoteFull);
            }
            if request.mode == CollabApplyMode::Replace
                && !title_changes
                && tentaflow_richdoc::serialize(&tentaflow_richdoc::parse(text)) == current_md
            {
                return unchanged(CollabApplyStatus::Unchanged);
            }
            let mut txn = copy.transact_mut();
            match request.mode {
                CollabApplyMode::Create => tentaflow_richdoc::to_ydoc(
                    &mut txn,
                    request.title.as_deref().unwrap_or(""),
                    &tentaflow_richdoc::parse(text),
                    tentaflow_richdoc::Order::LastFirst,
                ),
                CollabApplyMode::Append => {
                    ensure_schema(&mut txn);
                    if let Some(selection) = &request.selection {
                        // `seen` is the browser's word for what it had
                        // seen; it only narrows the deletion to structs the
                        // room holds anyway. One past the room's state is
                        // not a state the browser could have, and is stale.
                        let ahead = selection
                            .seen
                            .iter()
                            .any(|(client, clock)| *clock > snapshot.state_vector.get(client));
                        if ahead {
                            return Err(CollabError::Invalid);
                        }
                        // A position the document no longer resolves: the
                        // browser reads the note again.
                        tentaflow_richdoc::delete_range(
                            &mut txn,
                            &selection.anchor,
                            &selection.head,
                            &selection.seen,
                        )
                        .ok_or(CollabError::Invalid)?;
                    }
                    let edit = match &request.insert_at {
                        None => tentaflow_richdoc::MarkdownEdit::Append(text),
                        Some(at) => tentaflow_richdoc::MarkdownEdit::Insert(
                            text,
                            tentaflow_richdoc::body_index(&txn, at).ok_or(CollabError::Invalid)?,
                        ),
                    };
                    tentaflow_richdoc::apply_markdown(&mut txn, edit)
                        .map_err(|_| CollabError::Unreadable)?;
                }
                CollabApplyMode::Replace => {
                    ensure_schema(&mut txn);
                    tentaflow_richdoc::apply_markdown(
                        &mut txn,
                        tentaflow_richdoc::MarkdownEdit::Replace(text),
                    )
                    .map_err(|_| CollabError::Unreadable)?;
                }
            }
            if request.mode != CollabApplyMode::Create {
                if let Some(title) = &request.title {
                    tentaflow_richdoc::set_title(&mut txn, title);
                }
            }
            txn.encode_update_v1()
        }
        WriteContent::Update { data } => {
            let update = validate::check_addon_update(data, &snapshot.state_vector)?;
            let mut txn = copy.transact_mut();
            txn.apply_update(update)
                .map_err(|_| CollabError::Refused("malformed"))?;
            if txn.has_missing_updates() {
                return Err(CollabError::Refused("missing_predecessors"));
            }
            match &request.title {
                // The title goes under this call's client id, after the
                // addon's structures; the row carries both.
                Some(title) if title_changes => {
                    tentaflow_richdoc::set_title(&mut txn, title);
                    drop(txn);
                    copy.transact()
                        .encode_state_as_update_v1(&snapshot.state_vector)
                }
                _ => data.clone(),
            }
        }
    };
    let changed = Update::decode_v1(&update).is_ok_and(|u| !u.is_empty());
    if !changed {
        return unchanged(CollabApplyStatus::Unchanged);
    }
    let txn = copy.transact();
    tentaflow_richdoc::check_schema(&txn).map_err(|_| CollabError::Unreadable)?;
    let (title, body) = tentaflow_richdoc::from_ydoc(&txn).map_err(|_| CollabError::Unreadable)?;
    let markdown = tentaflow_richdoc::serialize(&body);
    let size = NoteSize {
        note: title.len() + markdown.len(),
        state: txn
            .encode_state_as_update_v1(&yrs::StateVector::default())
            .len(),
    };
    let grows = size.note > before.note.max(COLLAB_NOTE_MAX_BYTES)
        || size.state > before.state.max(handles::SYNC_MAX_BYTES);
    if grows {
        return Err(CollabError::NoteFull);
    }
    Ok(WriteOutcome {
        status: CollabApplyStatus::Applied,
        sha: Hash32(Sha256::digest(markdown.as_bytes()).into()),
        update: Some(update),
        snapshot: version.then(|| txn.snapshot()),
        size,
    })
}

/// `meta.schema` of a document written to before it had one, and its `body`
/// root: a relative position into the body of an empty draft resolves only
/// against a root the transaction knows.
fn ensure_schema(txn: &mut yrs::TransactionMut) {
    txn.get_or_insert_xml_fragment(tentaflow_richdoc::BODY);
    if tentaflow_richdoc::schema_version(txn).is_none() {
        let meta = txn.get_or_insert_map(tentaflow_richdoc::META);
        meta.insert(
            txn,
            "schema",
            Any::from(i64::from(tentaflow_richdoc::SCHEMA_VERSION)),
        );
    }
}

fn validate_doc_id(doc_id: &str) -> Result<(), CollabError> {
    if doc_id.is_empty() || doc_id.len() > validate::MAX_DOC_ID_BYTES {
        return Err(CollabError::Invalid);
    }
    Ok(())
}

/// A random nonzero id below 2^53, so the browser keeps it as a Number.
fn random_id() -> u64 {
    loop {
        let id = yrs::ClientID::random().get();
        if id != 0 {
            return id;
        }
    }
}

/// Runs blocking work off the async threads when a runtime exists, inline
/// otherwise (unit tests without a runtime).
fn run_blocking(f: impl FnOnce() + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => {
            rt.spawn_blocking(f);
        }
        Err(_) => f(),
    }
}

#[cfg(test)]
pub(crate) mod tests;
