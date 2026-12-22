// ============ File: collab/authority/panel.rs - Resume opted-in UI collections at their storage authority ============

use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use iroh::endpoint::{RecvStream, SendStream};
use minicbor::{Decode, Encode};
use parking_lot::Mutex;
use tentaflow_sdk_spec::{
    protocol::{
        ui::{
            bind::{PathSegment, StatePath},
            collection::{is_valid_collection_id, PANEL_MAX_COLLECTIONS},
            patch::{PatchOp, PatchOpKind},
            state::StatePatch,
        },
        value::Value,
    },
    UiPayload, COLLAB_NOTICE_REVISION, COLLAB_STORE_REVISION,
};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

use super::{receive, send_bytes, server::Current, Operation, Remote, Request, OPEN_TIMEOUT};
use crate::{
    addon::{
        host_functions::{
            collab::store_location,
            sql::{collection_origin, storage_authority, StorageAuthority},
            ui::{route_ui_payload, RoutePolicy},
        },
        ui_session::{
            CallId, CompletionMark, LaneTicket, SessionRegistry, UiCallKind, UiCallStamp,
            UiConnection,
        },
    },
    collab::hooks,
    db::{repository, DbPool},
    dispatch::state::AppState,
    routing::router::Router,
};

static WATCHERS: Mutex<Vec<Weak<Listener>>> = Mutex::new(Vec::new());
static LIMIT: Semaphore = Semaphore::const_new(256);
const CHECK: Duration = Duration::from_secs(5);
const PERMISSIONS: &[&str] = &["ui", "collab", "sql.read"];
const _: () = assert!(PANEL_MAX_COLLECTIONS <= u8::BITS as usize);

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct Changes {
    #[n(0)]
    collections: u8,
    #[n(1)]
    notice: bool,
}

impl Changes {
    fn include(&mut self, payload: &UiPayload, panel: &str, collections: &[String]) {
        match payload {
            UiPayload::Batch(batch) => {
                for member in &batch.members {
                    self.include(&member.body, panel, collections);
                }
            }
            UiPayload::CollectionDelta(delta) if delta.panel_id == panel => {
                // Empty windows advance unrelated readers' local clocks.
                // Do not expose their timing to another node.
                if delta.reset || !delta.upserts.is_empty() || !delta.removes.is_empty() {
                    if let Some(bit) = collections.iter().position(|id| id == &delta.collection_id)
                    {
                        self.collections |= 1 << bit;
                    }
                }
            }
            UiPayload::StatePatch(patch) if patch.panel_id == panel => {
                self.notice |= patch.ops.iter().any(|op| {
                    matches!(op.path.segments.as_slice(),
                        [PathSegment::Key(key)] if key == COLLAB_NOTICE_REVISION)
                });
            }
            _ => {}
        }
    }
}

#[derive(Encode, Decode)]
enum Event {
    #[n(0)]
    Ready,
    #[n(1)]
    Changed(#[n(0)] Changes),
    #[n(2)]
    Denied,
}

struct Listener {
    org: String,
    addon: String,
    user: String,
    panel: String,
    collections: Vec<String>,
    changes: Mutex<Changes>,
    wake: Notify,
}

/// Called only after approval of a targeted background UI delivery. No
/// payload, item identifier, sequence or peer-supplied path leaves this node.
pub(crate) fn rendered(org: &str, addon: &str, users: &[String], payload: &UiPayload) {
    WATCHERS.lock().retain(|weak| {
        let Some(listener) = weak.upgrade() else {
            return false;
        };
        if listener.org == org && listener.addon == addon && users.contains(&listener.user) {
            let mut changes = listener.changes.lock();
            let before = *changes;
            changes.include(payload, &listener.panel, &listener.collections);
            if *changes != before {
                listener.wake.notify_one();
            }
        }
        true
    });
}

impl Listener {
    fn allowed(&self, db: &DbPool, local: &str, peer: &str) -> Result<bool> {
        for _ in 0..2 {
            let epoch = repository::get_sync_permission_epoch(db, &self.org)?;
            let result = self.check(db, local, peer);
            if repository::get_sync_permission_epoch(db, &self.org)? == epoch {
                return result;
            }
        }
        anyhow::bail!("panel policy changing")
    }

    fn check(&self, db: &DbPool, local: &str, peer: &str) -> Result<bool> {
        let org = &self.org;
        let addon = &self.addon;
        if let Err(error) = super::authorize_actor(db, peer, org, addon, &self.user, PERMISSIONS) {
            return if error.is::<super::server::Denied>() {
                Ok(false)
            } else {
                Err(error)
            };
        }
        let decl = hooks::decl_of(org, addon).context("missing store")?;
        let table = &decl.parent_table;
        let rule = repository::get_effective_sync_policy(db, org, addon, table, "")?;
        let authoritative = rule.is_some_and(|rule| {
            rule.is_enabled
                && rule.mode.is_authority_backed()
                && rule.authority_node_id.as_deref() == Some(local)
        });
        ensure!(authoritative, "panel authority changed");
        Ok(
            repository::can_node_access_sync_resource(db, peer, org, addon, table, "", "read")?
                .allowed,
        )
    }
}

pub(super) async fn serve(
    db: DbPool,
    local: String,
    peer: String,
    current: Current,
    request: Request,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<()> {
    let Operation::Observe { panel, collections } = request.operation else {
        anyhow::bail!("invalid panel request");
    };
    ensure!(
        !panel.is_empty()
            && panel.len() <= 256
            && collections.len() <= PANEL_MAX_COLLECTIONS
            && collections.iter().enumerate().all(|(index, id)| {
                is_valid_collection_id(id) && !collections[..index].contains(id)
            }),
        "invalid panel binding"
    );
    let _slot = LIMIT.try_acquire().context("too many panel streams")?;
    let listener = Arc::new(Listener {
        org: request.org,
        addon: request.addon,
        user: request.user,
        panel,
        collections,
        changes: Mutex::default(),
        wake: Notify::new(),
    });
    let mut ready = false;
    loop {
        ensure!(current(), "stale panel connection");
        let (reader, db, local, peer) = (listener.clone(), db.clone(), local.clone(), peer.clone());
        let allowed =
            tokio::task::spawn_blocking(move || reader.allowed(&db, &local, &peer)).await?;
        ensure!(current(), "stale panel connection");
        if !allowed? {
            send_bytes(&mut send, &minicbor::to_vec(Event::Denied)?).await?;
            send.finish()?;
            return Ok(());
        }
        if !ready {
            {
                let mut watchers = WATCHERS.lock();
                watchers.retain(|w| w.strong_count() > 0);
                watchers.push(Arc::downgrade(&listener));
            }
            send_bytes(&mut send, &minicbor::to_vec(Event::Ready)?).await?;
            ready = true;
        }
        let changes = std::mem::take(&mut *listener.changes.lock());
        if changes != Changes::default() {
            send_bytes(&mut send, &minicbor::to_vec(Event::Changed(changes))?).await?;
        }
        tokio::select! {
            _ = recv.read_to_end(0) => return Ok(()),
            _ = listener.wake.notified() => tokio::time::sleep(Duration::from_millis(32)).await,
            _ = tokio::time::sleep(CHECK) => {}
        }
    }
}

struct Panel {
    db: DbPool,
    router: Weak<Router>,
    sessions: Weak<SessionRegistry>,
    addon: String,
    user: String,
    stamp: UiCallStamp,
    notices: bool,
    collections: Vec<String>,
    revisions: Mutex<Vec<(Value, Value)>>,
}

enum Route {
    Local,
    Remote(Remote),
    Offline,
    Denied,
}

impl Panel {
    fn locate(&self) -> Result<Route> {
        let addon = &self.addon;
        let org = &self.stamp.org_id;
        let Some(decl) = hooks::decl_of(org, addon) else {
            return Ok(Route::Denied);
        };
        let router = self.router.upgrade().context("router stopped")?;
        let authority =
            storage_authority(&self.db, Some(&router), org, addon, &decl.parent_table, "");
        if matches!(authority, StorageAuthority::Local) {
            return Ok(Route::Local);
        }
        // Local access can expire even while the authority is unreachable.
        let exports = hooks::exports().context("missing addon manager")?;
        if !exports.permitted(addon, org, &self.user, PERMISSIONS)? {
            return Ok(Route::Denied);
        }
        let StorageAuthority::Remote(peer, mesh) = authority else {
            // An explicit trust revocation is terminal even when no
            // connection survives to tell the remote panel about it.
            if let Some(peer) =
                repository::get_effective_sync_policy(&self.db, org, addon, &decl.parent_table, "")?
                    .and_then(|rule| rule.authority_node_id)
            {
                if repository::is_node_revoked(&self.db, &peer)? {
                    return Ok(Route::Denied);
                }
            }
            return Ok(Route::Offline);
        };
        if !mesh
            .supports_document_feature(&peer, tentaflow_protocol::mesh::MESH_FEATURE_COLLAB_PANEL)
        {
            return Ok(Route::Offline);
        }
        Ok(
            match store_location(&self.db, Some(&router), org, addon, "", &decl, None) {
                Ok((Some(remote), _)) => Route::Remote(remote),
                Ok((None, _)) => Route::Local,
                Err(_) => Route::Offline,
            },
        )
    }

    async fn route(self: &Arc<Self>) -> Route {
        let panel = self.clone();
        tokio::task::spawn_blocking(move || panel.locate())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(Route::Offline)
    }

    fn deny(&self) {
        let Some(registry) = self.sessions.upgrade() else {
            return;
        };
        let Some(connection) = registry.get(self.stamp.connection_id) else {
            return;
        };
        if connection.belongs_to(&self.user, &self.stamp.org_id) {
            registry.unload_panel_epochs(
                &connection,
                &self.addon,
                [(self.stamp.panel_id.clone(), self.stamp.panel_epoch)],
            );
        }
    }

    fn deliver(&self, changes: Changes, origin: u64) -> Result<()> {
        let registry = self.sessions.upgrade().context("panel registry gone")?;
        let connection = registry
            .get(self.stamp.connection_id)
            .context("panel closed")?;
        ensure!(
            connection.belongs_to(&self.user, &self.stamp.org_id),
            "panel identity changed"
        );
        let op = |key: &str, value| PatchOp {
            path: StatePath::new(vec![PathSegment::Key(key.into())]),
            op: PatchOpKind::Set { value },
        };
        let mut stamp = self.stamp.clone();
        let mut ops = Vec::new();
        let revision = Value::Text(uuid::Uuid::new_v4().simple().to_string());
        {
            let state = connection.lock();
            let owner =
                state.panel_at_epoch(&self.addon, &self.stamp.panel_id, self.stamp.panel_epoch)?;
            stamp.intent = state.last_completed_intent();
            // The browser may coalesce consecutive state notifications.
            // Retain the latest wake for each independent collection.
            let mut revisions = self.revisions.lock();
            let mut changed = false;
            for (index, id) in self.collections.iter().enumerate() {
                if changes.collections & (1 << index) == 0 {
                    continue;
                }
                let mut wake = vec![(Value::Text("revision".into()), revision.clone())];
                if let Some((seq, current)) = owner.resume_cursor(id, Some(origin)) {
                    wake.push((Value::Text("seq".into()), Value::U64(seq)));
                    wake.push((Value::Text("current".into()), Value::Bool(current)));
                }
                revisions[index].1 = Value::Map(wake);
                changed = true;
            }
            if changed {
                ops.push(op(COLLAB_STORE_REVISION, Value::Map(revisions.clone())));
            }
        }
        if self.notices && changes.notice {
            ops.push(op(COLLAB_NOTICE_REVISION, revision));
        }
        if ops.is_empty() {
            return Ok(());
        }
        let payload = UiPayload::StatePatch(StatePatch {
            addon_id: self.addon.clone(),
            panel_id: stamp.panel_id.clone(),
            panel_epoch: stamp.panel_epoch,
            base_revision: 0,
            new_revision: 0,
            ops,
        });
        ensure!(
            route_ui_payload(
                &registry,
                &self.addon,
                Some(&self.user),
                Some(&stamp),
                CompletionMark::now(),
                CallId::next(),
                payload,
                &RoutePolicy::default(),
            )
            .is_ok_and(|n| n == 1),
            "panel closed"
        );
        Ok(())
    }

    async fn listen(self: &Arc<Self>, remote: &Remote, previous: &mut Option<u64>) -> Result<()> {
        let origin = collection_origin(Some(&remote.peer));
        let request = Request {
            org: self.stamp.org_id.clone(),
            addon: self.addon.clone(),
            user: self.user.clone(),
            operation: Operation::Observe {
                panel: self.stamp.panel_id.clone(),
                collections: self.collections.clone(),
            },
        };
        // Keep the send half open as the authority's cancellation signal.
        let (_send, mut recv) = remote
            .while_connected(OPEN_TIMEOUT, remote.connect(&request))
            .await?;
        let mut ready = false;
        loop {
            let event: Event = if ready {
                receive(&mut recv, 128).await?
            } else {
                remote
                    .while_connected(OPEN_TIMEOUT, receive(&mut recv, 128))
                    .await?
            };
            ensure!(remote.current(), "stale panel connection");
            match self.route().await {
                Route::Denied => {
                    self.deny();
                    return Ok(());
                }
                Route::Remote(r) if r.peer == remote.peer && remote.current() => {}
                _ => anyhow::bail!("panel authority moved"),
            }
            match event {
                Event::Denied => {
                    self.deny();
                    return Ok(());
                }
                Event::Ready => {
                    ensure!(!ready, "duplicate panel greeting");
                    ready = true;
                    // Independent authorities can have equal counters for
                    // unrelated versions. Only the same source can resume.
                    self.deliver(
                        Changes {
                            collections: u8::MAX,
                            notice: true,
                        },
                        origin,
                    )?;
                    *previous = Some(origin);
                }
                Event::Changed(changes) => {
                    ensure!(ready, "missing panel greeting");
                    self.deliver(changes, origin)?;
                }
            }
        }
    }

    async fn run(self: Arc<Self>, mut previous: Option<u64>) {
        let mut delay = Duration::from_millis(500);
        loop {
            match self.route().await {
                Route::Local => {
                    let origin = collection_origin(None);
                    if previous != Some(origin) {
                        if self
                            .deliver(
                                Changes {
                                    collections: u8::MAX,
                                    notice: true,
                                },
                                origin,
                            )
                            .is_err()
                        {
                            return;
                        }
                        previous = Some(origin);
                    }
                    if self
                        .router
                        .upgrade()
                        .and_then(|router| router.mesh_manager())
                        .is_none()
                    {
                        return;
                    }
                    // A policy edit can move a live panel to another
                    // authority without any write in the original store.
                    delay = Duration::from_millis(500);
                    tokio::time::sleep(CHECK).await;
                    continue;
                }
                Route::Denied => {
                    self.deny();
                    return;
                }
                Route::Remote(remote) => {
                    let started = tokio::time::Instant::now();
                    let monitor = async {
                        loop {
                            tokio::time::sleep(CHECK).await;
                            match self.route().await {
                                Route::Remote(ref r)
                                    if r.peer == remote.peer && remote.check_liveness() => {}
                                Route::Denied => {
                                    self.deny();
                                    return Ok(());
                                }
                                _ => anyhow::bail!("panel route changed"),
                            }
                        }
                    };
                    let end: Result<()> = tokio::select! {
                        result = self.listen(&remote, &mut previous) => result,
                        result = monitor => result,
                    };
                    if end.is_ok() {
                        return;
                    }
                    if started.elapsed() > CHECK {
                        delay = Duration::from_millis(500);
                    }
                }
                Route::Offline => {}
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    }
}

/// Bind the browser's report before the guest reads it. A policy change
/// between open and the first observer greeting can otherwise splice two
/// independent clocks together even when their counters are equal.
pub(crate) fn scope_open(
    state: &AppState,
    addon: &str,
    stamp: &UiCallStamp,
    cursors: &mut Vec<tentaflow_sdk_spec::protocol::ui::collection::CollectionCursor>,
) {
    let Some(decl) = hooks::decl_of(&stamp.org_id, addon) else {
        cursors.retain(|c| c.origin.is_none());
        return;
    };
    let origin = match storage_authority(
        &state.db,
        Some(&state.router),
        &stamp.org_id,
        addon,
        &decl.parent_table,
        "",
    ) {
        StorageAuthority::Local => collection_origin(None),
        StorageAuthority::Remote(peer, _) => collection_origin(Some(&peer)),
        StorageAuthority::Unknown => {
            cursors.clear();
            return;
        }
    };
    let pinned = *stamp.ticket.store_origin.get_or_init(|| origin);
    cursors.retain(|c| c.origin == Some(pinned) && pinned == origin);
}

/// Start after PanelOpen has emitted its initial collection windows. The
/// first greeting can then resume those cursors even if a write raced open.
pub(crate) fn observe(
    state: &AppState,
    addon: &str,
    connection: &UiConnection,
    user: &str,
    call: &UiCallStamp,
) {
    if call.kind != UiCallKind::PanelOpen
        || connection.connection_id != call.connection_id
        || !connection.belongs_to(user, &call.org_id)
    {
        return;
    }
    let (cancel, notices, runtime, collections) = {
        let mut session = connection.lock();
        let Some(owner) = session.get_panel_mut(addon, &call.panel_id) else {
            return;
        };
        if owner.panel_epoch != call.panel_epoch
            || !owner.observes_collab_store
            || owner.store_watch.is_some()
        {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cancel = CancellationToken::new();
        owner.store_watch = Some(Arc::new(cancel.clone().drop_guard()));
        let collections = owner
            .server_collections()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        (cancel, owner.observes_collab_notices, runtime, collections)
    };
    let opened = call.ticket.store_origin.get().copied();
    let panel = Arc::new(Panel {
        db: state.db.clone(),
        router: Arc::downgrade(&state.router),
        sessions: Arc::downgrade(&state.ui_sessions),
        addon: addon.to_owned(),
        user: connection.user_id.clone(),
        stamp: UiCallStamp {
            kind: UiCallKind::Background,
            ticket: LaneTicket::new(),
            ..call.clone()
        },
        notices,
        revisions: Mutex::new(
            collections
                .iter()
                .map(|id| (Value::Text(id.clone()), Value::Null))
                .collect(),
        ),
        collections,
    });
    runtime.spawn(async move {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {}
            _ = panel.run(opened) => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_sdk_spec::protocol::ui::collection::CollectionDelta;

    #[test]
    fn only_a_targeted_change_can_wake_an_authorized_panel() {
        let listener = Arc::new(Listener {
            org: "panel-org".into(),
            addon: "panel-addon".into(),
            user: "recipient".into(),
            panel: "main".into(),
            collections: vec!["folders".into(), "docs".into()],
            changes: Mutex::default(),
            wake: Notify::new(),
        });
        WATCHERS.lock().push(Arc::downgrade(&listener));
        let delta = |panel: &str, removes| {
            UiPayload::CollectionDelta(CollectionDelta {
                origin: None,
                addon_id: listener.addon.clone(),
                panel_id: panel.into(),
                panel_epoch: 0,
                collection_id: "docs".into(),
                base_seq: 10,
                seq: 11,
                upserts: Vec::new(),
                removes,
                reset: false,
                final_chunk: true,
            })
        };
        let recipients = std::slice::from_ref(&listener.user);
        let removed = delta("main", vec!["private-doc".into()]);
        rendered("another-org", &listener.addon, recipients, &removed);
        rendered(&listener.org, "another-addon", recipients, &removed);
        rendered(&listener.org, &listener.addon, &["other".into()], &removed);
        rendered(
            &listener.org,
            &listener.addon,
            recipients,
            &delta("other", vec!["doc".into()]),
        );
        rendered(
            &listener.org,
            &listener.addon,
            recipients,
            &delta("main", vec![]),
        );
        assert_eq!(*listener.changes.lock(), Changes::default());
        rendered(&listener.org, &listener.addon, recipients, &removed);
        assert_eq!(listener.changes.lock().collections, 0b10);
        let mut other = delta("main", vec!["private-doc".into()]);
        let UiPayload::CollectionDelta(ref mut body) = other else {
            unreachable!()
        };
        body.collection_id = "undeclared".into();
        rendered(&listener.org, &listener.addon, recipients, &other);
        assert_eq!(listener.changes.lock().collections, 0b10);
        let notice = UiPayload::StatePatch(StatePatch {
            addon_id: listener.addon.clone(),
            panel_id: listener.panel.clone(),
            panel_epoch: 0,
            base_revision: 0,
            new_revision: 0,
            ops: vec![PatchOp {
                path: StatePath::new(vec![PathSegment::Key(COLLAB_NOTICE_REVISION.into())]),
                op: PatchOpKind::Set {
                    value: Value::Text("private-doc".into()),
                },
            }],
        });
        rendered(&listener.org, &listener.addon, recipients, &notice);
        assert_eq!(
            *listener.changes.lock(),
            Changes {
                collections: 0b10,
                notice: true
            }
        );
        let bytes = minicbor::to_vec(Event::Changed(*listener.changes.lock())).unwrap();
        assert!(!bytes.windows(11).any(|s| s == b"private-doc"));
    }
}
