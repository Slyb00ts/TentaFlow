// ============ File: view.rs - Session-bound subscriptions for first-party knowledge components ============

use anyhow::{ensure, Result};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeFrame, KnowledgeFrameKind as Frame, KnowledgeSubscription, KnowledgeViewError,
    KnowledgeViewInput, KnowledgeViewKind as Kind, KNOWLEDGE_FRAME_MAX_BYTES,
};
use tokio::sync::{mpsc, Notify, Semaphore};
use tokio_util::sync::CancellationToken;

use super::{
    background,
    graph::Graph,
    interactive_user, query,
    reader::{Grants, ReadSet, Viewer},
    storage_sql, ui_session, Scope, STORAGE,
};
use crate::addon::{
    errors::AbiError,
    host_functions::{
        abi_helpers::PayloadKind,
        cbor_io::{decode_cbor_exact, read_input_cbor, write_cbor_capped},
        check_permission, get_memory,
    },
    runtime::WasmCaller,
    AddonManager, AddonState,
};
use crate::collab::authority::{KnowledgePeer, Remote};
use crate::project_studio::knowledge::access_denied;

struct Handle {
    view: Arc<View>,
    subscription: Option<CancellationToken>,
    touched: Instant,
}

static VIEWS: LazyLock<Mutex<HashMap<String, Handle>>> = LazyLock::new(Default::default);
static SLOTS: Semaphore = Semaphore::const_new(3);
const MAX_HANDLES: usize = 32;

struct Panel {
    connection: u64,
    id: String,
    epoch: u64,
}

pub(super) struct View {
    pub handle: String,
    pub viewer: Viewer,
    pub request: KnowledgeViewInput,
    panel: Option<Panel>,
    changed: Notify,
    revision: AtomicU64,
}

fn valid(input: &KnowledgeViewInput) -> bool {
    let valid_key = |s: &String| !s.is_empty() && s.len() <= 256 && !s.contains('\0');
    let f = &input.filter;
    if input.query.len() > 16 * 1024
        || input.query.contains('\0')
        || input.limit == 0
        || f.from_ms.zip(f.to_ms).is_some_and(|(from, to)| to < from)
        || [&f.tags, &f.authors, &f.projects, &f.folders]
            .into_iter()
            .any(|ids| ids.len() > 128 || !ids.iter().all(valid_key))
    {
        return false;
    }
    match input.kind {
        Kind::Graph => {
            input.limit <= 50_000 && input.center.as_ref().is_none_or(valid_key) && input.depth <= 3
        }
        Kind::Search | Kind::Ask => {
            input.center.is_none() && input.limit <= 50 && !input.query.trim().is_empty()
        }
    }
}

pub(in crate::addon) fn knowledge_view_v1(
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
    let request: KnowledgeViewInput =
        match read_input_cbor(&memory, &caller, ptr, len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    if !valid(&request) {
        return AbiError::Operation.as_i32();
    }
    let state = caller.data();
    let Some((org, user)) = interactive_user(state, "knowledge.read") else {
        return AbiError::Permission.as_i32();
    };
    let Some(stamp) = state.call_provenance.ui.as_ref() else {
        return AbiError::Permission.as_i32();
    };
    if !state.manifest.knowledge_sources.contains(&request.source)
        || (request.federate
            && (!check_permission(state, "knowledge.federate", None)
                || !check_permission(state, "projects.read", None)))
    {
        return AbiError::Permission.as_i32();
    }
    let view = Arc::new(View {
        handle: uuid::Uuid::new_v4().simple().to_string(),
        viewer: Viewer {
            peer: None,
            org: org.into(),
            addon: state.addon_id.clone(),
            source: request.source.clone(),
            user: user.into(),
        },
        panel: Some(Panel {
            connection: stamp.connection_id,
            id: stamp.panel_id.clone(),
            epoch: stamp.panel_epoch,
        }),
        request,
        changed: Notify::new(),
        revision: AtomicU64::new(0),
    });
    let mut views = VIEWS.lock();
    views.retain(|_, h| {
        h.view.viewer.peer.is_some()
            || h.subscription.is_some()
            || h.touched.elapsed() < Duration::from_secs(120)
    });
    if views
        .values()
        .filter(|h| h.view.connection() == Some(stamp.connection_id))
        .count()
        >= MAX_HANDLES
    {
        let candidate = views
            .iter()
            .filter(|(_, h)| {
                h.view.connection() == Some(stamp.connection_id) && h.subscription.is_none()
            })
            .min_by_key(|(_, h)| h.touched)
            .map(|(key, _)| key.clone());
        let Some(key) = candidate else {
            return AbiError::NoAvailableTarget.as_i32();
        };
        views.remove(&key);
    }
    let code = write_cbor_capped(
        &memory,
        &mut caller,
        &view.handle,
        out,
        cap,
        written,
        PayloadKind::ServiceCall,
    );
    if code == 0 {
        views.insert(
            view.handle.clone(),
            Handle {
                view,
                subscription: None,
                touched: Instant::now(),
            },
        );
    }
    code
}

fn includes(scope: &Scope, v: &Viewer) -> bool {
    v.org == scope.org
        && v.addon == scope.addon
        && v.source == scope.source
        && scope.owner.as_ref().is_none_or(|u| u == &v.user)
}

pub(super) fn changed(scope: &Scope) {
    for h in VIEWS.lock().values() {
        if includes(scope, &h.view.viewer) {
            h.view.revision.fetch_add(1, Ordering::AcqRel);
            h.view.changed.notify_one();
        }
    }
}

pub(crate) fn disconnected(connection: u64) {
    VIEWS.lock().retain(|_, h| {
        if h.view.connection() != Some(connection) {
            return true;
        }
        if let Some(token) = h.subscription.take() {
            token.cancel();
        }
        false
    });
}

pub(crate) fn subscribe(connection: u64, bytes: &[u8], tx: mpsc::Sender<Vec<u8>>) -> Result<()> {
    ensure!(bytes.len() <= 128, "knowledge subscription limit");
    let input: KnowledgeSubscription = decode_cbor_exact(bytes).map_err(|_| access_denied())?;
    ensure!(
        input.handle.len() == 32 && input.handle.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid view handle"
    );
    let mut views = VIEWS.lock();
    let Some(h) = views
        .get_mut(&input.handle)
        .filter(|h| h.view.connection() == Some(connection))
    else {
        if input.open {
            let frame = KnowledgeFrame::new(&input.handle, Frame::Clear);
            tx.try_send(minicbor::to_vec(frame)?)?;
        }
        return Ok(());
    };
    h.touched = Instant::now();
    if let Some(token) = h.subscription.take() {
        token.cancel();
    }
    if !input.open {
        return Ok(());
    }
    let token = CancellationToken::new();
    h.subscription = Some(token.clone());
    let view = h.view.clone();
    tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = token.cancelled()=>{},
            _ = tx.closed()=>{},
            result = view.run(&tx)=>{
                if !token.is_cancelled() {
                    let mut frame=KnowledgeFrame::new(&view.handle,Frame::Clear);
                    if let Err(e)=result {
                        tracing::debug!(addon=%view.viewer.addon, error=%e,"knowledge view stopped");
                        frame.kind=Frame::Error;
                        frame.error=Some(KnowledgeViewError::Unavailable);
                    }
                    if let Ok(bytes)=minicbor::to_vec(frame) {let _=tx.send(bytes).await;}
                    let mut views=VIEWS.lock();
                    if !token.is_cancelled(){views.remove(&view.handle);}
                }
            },
        }
    });
    Ok(())
}

// An authority can have a live reader without a browser of its own.
// Never hold the view registry across a DB or permission check.
pub(super) fn remote_readers(scope: &Scope) -> impl Iterator<Item = String> {
    let peers: Vec<_> = VIEWS
        .lock()
        .values()
        .filter(|h| includes(scope, &h.view.viewer))
        .filter_map(|h| h.view.viewer.peer.clone())
        .collect();
    peers
        .into_iter()
        .filter(|peer| peer.authorize().is_ok())
        .map(|peer| peer.identity().2.to_owned())
}

struct Registration(String);

impl Drop for Registration {
    fn drop(&mut self) {
        VIEWS.lock().remove(&self.0);
    }
}

pub(crate) async fn serve(
    peer: KnowledgePeer,
    request: KnowledgeViewInput,
    tx: mpsc::Sender<Vec<u8>>,
) -> Result<()> {
    ensure!(valid(&request), "invalid knowledge request");
    let viewer = Viewer::on_authority(peer, request.source.clone());
    let manager = background::manager().ok_or_else(access_denied)?;
    let view = Arc::new(View {
        handle: uuid::Uuid::new_v4().simple().to_string(),
        viewer,
        request,
        panel: None,
        changed: Notify::new(),
        revision: AtomicU64::new(0),
    });
    view.resolve(&manager, Viewer::permissions).await?;
    let _registration = Registration(view.handle.clone());
    VIEWS.lock().insert(
        view.handle.clone(),
        Handle {
            view: view.clone(),
            subscription: None,
            touched: Instant::now(),
        },
    );
    let runtime = tokio::runtime::Handle::current();
    for shared in [false, true] {
        view.viewer
            .scope(shared)
            .activate(&runtime, false)
            .wake
            .notify_one();
    }
    view.run_local(&manager, &tx).await
}

impl View {
    fn connection(&self) -> Option<u64> {
        self.panel.as_ref().map(|panel| panel.connection)
    }

    fn connected(&self) -> bool {
        let Some(panel) = &self.panel else {
            return self
                .viewer
                .peer
                .as_ref()
                .is_some_and(KnowledgePeer::current);
        };
        ui_session::global_registry()
            .and_then(|r| r.get(panel.connection))
            .is_some_and(|c| {
                c.belongs_to(&self.viewer.user, &self.viewer.org)
                    && c.lock()
                        .panel_at_epoch(&self.viewer.addon, &panel.id, panel.epoch)
                        .is_ok()
            })
    }

    async fn resolve(
        &self,
        manager: &Arc<AddonManager>,
        read: fn(&Viewer, &AddonManager, bool) -> Result<Grants>,
    ) -> Result<Grants> {
        let viewer = self.viewer.clone();
        let federate = self.request.federate;
        let manager = manager.clone();
        tokio::task::spawn_blocking(move || read(&viewer, &manager, federate)).await?
    }

    pub async fn send(&self, tx: &mpsc::Sender<Vec<u8>>, frame: KnowledgeFrame) -> Result<()> {
        let bytes = minicbor::to_vec(frame)?;
        ensure!(
            bytes.len() <= KNOWLEDGE_FRAME_MAX_BYTES,
            "knowledge page exceeds limit"
        );
        let permit = tokio::time::timeout(Duration::from_secs(10), tx.reserve()).await??;
        ensure!(self.connected(), "knowledge session closed");
        permit.send(bytes);
        Ok(())
    }

    /// Recheck affected sources both while the answer streams and while it
    /// remains on screen. Membership notifications also reach idle panels.
    async fn watch_answer(
        &self,
        manager: &Arc<AddonManager>,
        access: Grants,
        sources: &query::Sources,
        mut revision: u64,
    ) -> Result<()> {
        let mut membership = crate::project_studio::repository::project_access_changes();
        let access = access.into_permissions();
        let mut checked = Instant::now();
        while self.connected() {
            let next = self.revision.load(Ordering::Acquire);
            if revision != next || checked.elapsed() >= Duration::from_secs(60) {
                if !sources
                    .current(manager, &self.viewer, &access, self.request.federate)
                    .await?
                {
                    break;
                }
                revision = next;
                checked = Instant::now();
            } else if self
                .resolve(manager, Viewer::permissions)
                .await
                .ok()
                .as_ref()
                != Some(&access)
            {
                break;
            }
            tokio::select! {
                _ = membership.changed() => {},
                _ = self.changed.notified() => {},
                _ = tokio::time::sleep(Duration::from_secs(1)) => {},
            }
        }
        Ok(())
    }

    async fn route(&self, manager: &Arc<AddonManager>) -> Result<Option<Remote>> {
        let viewer = self.viewer.clone();
        let manager = manager.clone();
        tokio::task::spawn_blocking(move || viewer.remote(&manager)).await?
    }

    async fn run(self: &Arc<Self>, tx: &mpsc::Sender<Vec<u8>>) -> Result<()> {
        let manager = background::manager().ok_or_else(access_denied)?;
        let Some(remote) = self.route(&manager).await? else {
            return self.run_local(&manager, tx).await;
        };
        let grants = self.resolve(&manager, Viewer::permissions).await?;
        let mut membership = crate::project_studio::repository::project_access_changes();
        let mut stream = remote
            .knowledge_view(
                &self.viewer.org,
                &self.viewer.addon,
                &self.viewer.user,
                &self.request,
                grants.projects.keys().cloned().collect(),
            )
            .await?;
        let watch = async {
            loop {
                tokio::select! {
                    _=membership.changed()=>{},
                    _=tokio::time::sleep(Duration::from_secs(1))=>{},
                }
                if !self.connected()
                    || !remote.check_liveness()
                    || self
                        .route(&manager)
                        .await?
                        .is_none_or(|r| r.peer != remote.peer)
                    || self
                        .resolve(&manager, Viewer::permissions)
                        .await
                        .ok()
                        .as_ref()
                        != Some(&grants)
                {
                    return Ok(());
                }
            }
        };
        // A watch tick must never cancel a partially read length or CBOR frame.
        let relay = async {
            loop {
                let mut frame = stream.next().await?;
                if !remote.check_liveness() {
                    return Ok(());
                }
                frame.handle.clone_from(&self.handle);
                self.send(tx, frame).await?;
            }
        };
        tokio::select! {
            biased;
            result = watch => result,
            result = relay => result,
        }
    }

    async fn run_local(
        self: &Arc<Self>,
        manager: &Arc<AddonManager>,
        tx: &mpsc::Sender<Vec<u8>>,
    ) -> Result<()> {
        let mut membership = crate::project_studio::repository::project_access_changes();
        let mut graph: Option<Graph> = None;
        let mut ranking = query::Ranking::default();
        let mut last = None;
        let mut seen = None;
        let mut last_projects = Instant::now();
        let mut waiting = false;
        loop {
            if !self.connected() {
                return Ok(());
            }
            let Ok(grants) = self.resolve(manager, Viewer::grants).await else {
                return Ok(());
            };
            let version = self.revision.load(Ordering::Acquire);
            let refresh = seen != Some(version)
                || last.as_ref() != Some(&grants)
                || (self.request.federate && last_projects.elapsed() > Duration::from_secs(60));
            if refresh {
                if ![true, false]
                    .into_iter()
                    .all(|shared| self.viewer.scope(shared).ready(super::Readiness::Published))
                {
                    // A stale index cannot confirm which of the previous
                    // results remain readable after an access change.
                    if seen.is_some() && last.as_ref() != Some(&grants) {
                        return Ok(());
                    }
                    if !waiting {
                        let mut frame = KnowledgeFrame::new(&self.handle, Frame::Finish);
                        frame.pending = true;
                        self.send(tx, frame).await?;
                        if seen.is_some() {
                            ranking.mark_pending();
                        }
                        waiting = true;
                    }
                    tokio::select! {
                        _=membership.changed()=>{},
                        _=self.changed.notified()=>{},
                        _=tokio::time::sleep(Duration::from_secs(1))=>{},
                    }
                    continue;
                }
                let permit = SLOTS.acquire().await?;
                let mut retry = false;
                match self.request.kind {
                    Kind::Graph => {
                        let (worker, identity, access, request) = (
                            manager.clone(),
                            self.viewer.clone(),
                            grants.clone(),
                            self.request.clone(),
                        );
                        let patch = graph.is_some();
                        let mut current = graph.take().unwrap_or_default();
                        let (current, pages, pending, changed) =
                            tokio::task::spawn_blocking(move || -> Result<_> {
                                let _permit = permit;
                                let _guard = STORAGE.try_read().ok_or_else(access_denied)?;
                                ensure!(!storage_sql::addon_storage_frozen(), "storage moving");
                                let set = match ReadSet::open(
                                    &worker,
                                    &identity,
                                    &access,
                                    &request.filter,
                                    request.federate,
                                    None,
                                    &[],
                                ) {
                                    Ok(set) => set,
                                    Err(error) if error.is::<super::SnapshotChanged>() => {
                                        let pages = current.withdraw(&identity)?;
                                        return Ok((current, pages, true, true));
                                    }
                                    Err(error) => return Err(error),
                                };
                                let pages = Graph::update(
                                    &mut current,
                                    &set,
                                    &identity,
                                    &access,
                                    &request,
                                )?;
                                Ok((current, pages, set.pending, false))
                            })
                            .await??;
                        if self.resolve(manager, Viewer::permissions).await.ok()
                            != Some(grants.clone().into_permissions())
                        {
                            return Ok(());
                        }
                        for page in pages {
                            let mut frame = KnowledgeFrame::new(
                                &self.handle,
                                if patch { Frame::Patch } else { Frame::Graph },
                            );
                            frame.page = Some(page);
                            self.send(tx, frame).await?;
                        }
                        retry = changed;
                        graph = (patch || !retry).then_some(current);
                        if !patch || waiting != pending {
                            let mut frame = KnowledgeFrame::new(&self.handle, Frame::Finish);
                            frame.pending = pending;
                            self.send(tx, frame).await?;
                        }
                        waiting = pending;
                    }
                    Kind::Search | Kind::Ask => {
                        let reply = match ranking.prepare(self, manager, &grants).await {
                            Ok(reply) => reply,
                            Err(error) if error.is::<super::SnapshotChanged>() => {
                                // No previous result may survive a failed source
                                // recheck. Keep the query's model cache, though.
                                drop(permit);
                                if let Some(frame) = ranking.delta(&self.handle, &[])? {
                                    self.send(tx, frame).await?;
                                }
                                if !waiting {
                                    let mut frame =
                                        KnowledgeFrame::new(&self.handle, Frame::Finish);
                                    frame.pending = true;
                                    self.send(tx, frame).await?;
                                    ranking.mark_pending();
                                    waiting = true;
                                }
                                seen = None;
                                tokio::time::sleep(Duration::from_millis(150)).await;
                                continue;
                            }
                            Err(error) => return Err(error),
                        };
                        let render = ranking.render(self, manager, &grants, &reply, tx);
                        if self.request.kind == Kind::Ask {
                            let guard =
                                self.watch_answer(manager, grants.clone(), &reply.sources, version);
                            tokio::pin!(guard);
                            tokio::select! {
                                biased;
                                done = &mut guard => return done,
                                sent = render => sent?,
                            }
                            // The display stays subscribed after generation.
                            // Neither its retrieval slot nor model input is needed then.
                            drop(permit);
                            drop(reply.hits);
                            return guard.await;
                        }
                        render.await?;
                        waiting = false;
                    }
                }
                last = Some(grants);
                seen = (!retry).then_some(version);
                last_projects = Instant::now();
            }
            tokio::select! {
                _=membership.changed()=>{},
                _=self.changed.notified()=>{tokio::time::sleep(Duration::from_millis(75)).await;}
                _=tokio::time::sleep(Duration::from_secs(3))=>{},
            }
        }
    }
}
