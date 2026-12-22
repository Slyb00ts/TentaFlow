// ============ File: rpc.rs - Typed Notes calls and browser event entry points ============
use crate::widgets::*;
use minicbor::{Decode, Encode};
use tentaflow_addon_sdk::client::SlotFragment;
use tentaflow_addon_sdk::{client, server};

#[cfg(not(feature = "client"))]
use crate::{db, errors::NotesError, folders, jobs::Job, tags, trash, ui, ui_workspace as ws};
#[cfg(not(feature = "client"))]
use tentaflow_addon_sdk::server_fn::ServerCx;
#[cfg(feature = "client")]
use {crate::browser::*, tentaflow_addon_sdk::prelude::*};

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct Pin {
    #[n(0)]
    id: String,
    #[n(1)]
    pinned: bool,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct TagEdit {
    #[n(0)]
    id: String,
    #[n(1)]
    tag: String,
    #[n(2)]
    present: bool,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct Move {
    #[n(0)]
    id: String,
    #[n(1)]
    folder: String,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct Submission {
    #[n(0)]
    op: String,
    #[n(1)]
    target: String,
    #[n(2)]
    name: String,
    #[n(3)]
    destination: String,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Hit {
    #[n(0)]
    id: String,
    #[n(1)]
    title: String,
    #[n(2)]
    snippet: String,
    #[n(3)]
    needs_membership: bool,
    #[n(4)]
    needs_project: bool,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct SearchPage {
    #[n(0)]
    hits: Vec<Hit>,
    #[n(1)]
    pending: bool,
}

#[derive(Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct ContextGraph {
    #[n(0)]
    note: String,
    #[n(1)]
    projects: bool,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct StoreResume {
    #[n(0)]
    note: Option<String>,
    #[n(1)]
    notes: Option<CollectionResume>,
    #[n(2)]
    created: bool,
    #[n(3)]
    folders: Option<CollectionResume>,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct CollectionResume {
    #[n(0)]
    cursor: Option<u64>,
}

#[cfg(not(feature = "client"))]
pub(crate) fn session(cx: &ServerCx) -> Result<db::UserCtx, NotesError> {
    ui::begin_call();
    ui::set_session_user(Some(cx.user_id()));
    ui::set_call_epoch(cx.panel_epoch());
    ui::set_call_locale(cx.locale().unwrap_or(ui::FALLBACK_LOCALE));
    if cx.panel_id() != ui::PANEL_ID || cx.panel_epoch() == 0 {
        return Err(NotesError::NoIdentity);
    }
    db::resolve_user_ctx(cx.user_id())
}

#[cfg(not(feature = "client"))]
pub(crate) fn call<T>(
    cx: &ServerCx,
    f: impl FnOnce(&db::UserCtx) -> Result<T, NotesError>,
) -> Result<T, String> {
    session(cx)
        .and_then(|ctx| ui::one_message(|| f(&ctx)))
        .map_err(|e| {
            ui::log_error(&e);
            e.key().to_owned()
        })
}

#[cfg(not(feature = "client"))]
fn note_id(id: &str) -> Result<(), NotesError> {
    valid_note_id(id).then_some(()).ok_or(NotesError::NotFound)
}

#[server(lane = "latest", max_arg_bytes = 128, max_reply_bytes = 128)]
fn resolve_item(cx: &ServerCx, id: String) -> Result<(), String> {
    call(cx, |ctx| {
        note_id(&id)?;
        let target = db::write_target(ctx, &id)?;
        if !target.can_read || target.trashed {
            return Err(NotesError::NotFound);
        }
        Ok(())
    })
}

#[derive(Clone, PartialEq, Encode)]
#[cfg_attr(feature = "client", derive(Decode))]
#[cbor(map)]
pub(crate) struct NoteContext {
    #[n(0)]
    pub(crate) meta: Option<SlotFragment>,
    #[n(1)]
    pub(crate) body: SlotFragment,
    #[n(2)]
    pub(crate) graph: bool,
    #[n(3)]
    pub(crate) draft: bool,
    #[n(4)]
    pub(crate) private_owner: bool,
    #[n(5)]
    pub(crate) tags: Vec<String>,
    #[n(6)]
    pub(crate) labels: Vec<String>,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct ContextRead {
    #[n(0)]
    id: String,
    #[n(1)]
    missing: bool,
}

#[server(lane = "latest", max_arg_bytes = 128, max_reply_bytes = 65536)]
fn note_ctx(cx: &ServerCx, request: ContextRead) -> Result<NoteContext, String> {
    call(cx, |ctx| {
        note_id(&request.id)?;
        ws::render_context(ctx, &request.id, request.missing)
    })
}

#[server(lane = "latest", max_arg_bytes = 1030, max_reply_bytes = 65536)]
fn fts_search(cx: &ServerCx, query: String) -> Result<SearchPage, String> {
    call(cx, |ctx| {
        let q = query
            .trim()
            .chars()
            .take(MAX_QUERY_CHARS)
            .collect::<String>();
        let mut hits = Vec::new();
        let mut bytes = 0;
        let (rows, pending) = crate::fts::panel_search(ctx, &q)?;
        let dependencies = crate::fts::dependencies(ctx, &rows)?;
        for hit in rows {
            let (needs_membership, needs_project) =
                if hit.is_owner || (ctx.group_ids.is_empty() && ctx.project_ids.is_empty()) {
                    (false, false)
                } else if let Some(&grants) = dependencies.get(&hit.note_id) {
                    grants
                } else {
                    // A concurrent withdrawal removed the last grant.
                    continue;
                };
            let item = Hit {
                needs_membership,
                needs_project,
                id: hit.note_id,
                title: if hit.title.trim().is_empty() {
                    ui::tr("notes.workspace.untitled")
                } else {
                    hit.title
                },
                snippet: ws::snippet_markdown(&hit.snippet)
                    .chars()
                    .take(512)
                    .collect(),
            };
            // Leave room for the result union and the array header.
            bytes += minicbor::to_vec(&item)
                .map_err(|e| NotesError::internal("search hit", e))?
                .len();
            if bytes > 65520 {
                break;
            }
            hits.push(item);
        }
        Ok(SearchPage { hits, pending })
    })
}

#[server(lane = "latest", max_arg_bytes = 128, max_reply_bytes = 256)]
fn note_graph(cx: &ServerCx, graph: ContextGraph) -> Result<String, String> {
    call(cx, |_| {
        note_id(&graph.note)?;
        crate::ui_knowledge::graph_handle(Some(graph.note), graph.projects)
    })
}

#[cfg(not(feature = "client"))]
fn destination(id: &str) -> Option<&str> {
    (id != ROOT_TARGET).then_some(id)
}

#[cfg(not(feature = "client"))]
fn authorize_dialog(ctx: &db::UserCtx, a: &Submission) -> Result<(), NotesError> {
    let owned = |id: &str| folders::check_destination(ctx, Some(id));
    match a.op.as_str() {
        "folder_new" if a.target.is_empty() => Ok(()),
        "folder_new" | "folder_rename" | "folder_delete" => owned(&a.target),
        "folder_move" => {
            owned(&a.target)?;
            folders::check_destination(ctx, destination(&a.destination))
        }
        // A tag has no global owner. The job scans only this user's notes.
        "tag_delete" | "tag_rename" => {
            let from = tags::validate(&a.target)?;
            if a.op == "tag_rename" && from == tags::validate(&a.name)? {
                return Err(NotesError::TagSame);
            }
            Ok(())
        }
        _ => Err(NotesError::NotFound),
    }
}

#[cfg(not(feature = "client"))]
fn may_submit(cx: &ServerCx, a: &Submission) -> Result<(), NotesError> {
    authorize_dialog(&session(cx)?, a)
}

#[server(lane = "serial", mutates, replay = may_submit, max_arg_bytes = 4096)]
fn dialog_submit(cx: &ServerCx, a: Submission) -> Result<(), String> {
    call(cx, |ctx| {
        authorize_dialog(ctx, &a)?;
        match a.op.as_str() {
            "folder_new" => {
                folders::create(
                    ctx,
                    (!a.target.is_empty()).then_some(a.target.as_str()),
                    &a.name,
                )?;
            }
            "folder_rename" => folders::rename(ctx, &a.target, &a.name)?,
            "folder_move" => folders::move_folder(ctx, &a.target, destination(&a.destination))?,
            "folder_delete" => {
                return ws::start_job(&Job::DeleteFolder {
                    folder_id: a.target,
                })
            }
            "tag_rename" => {
                return ws::start_job(&Job::RenameTag {
                    from: tags::validate(&a.target)?,
                    to: tags::validate(&a.name)?,
                })
            }
            "tag_delete" => {
                return ws::start_job(&Job::DeleteTag {
                    tag: tags::validate(&a.target)?,
                })
            }
            _ => return Err(NotesError::NotFound),
        }
        ws::send_folder_tree(ctx);
        Ok(())
    })
}

#[cfg(not(feature = "client"))]
fn may_save_tag(cx: &ServerCx, a: &TagEdit) -> Result<(), NotesError> {
    let ctx = session(cx)?;
    note_id(&a.id)?;
    let t = db::write_target(&ctx, &a.id)?;
    (t.can_write && !t.trashed)
        .then_some(())
        .ok_or(NotesError::NoWrite)
}

#[server(lane = "serial", mutates, replay = may_save_tag)]
fn save_tag(cx: &ServerCx, a: TagEdit) -> Result<String, String> {
    call(cx, |ctx| {
        note_id(&a.id)?;
        if a.tag.chars().count() > crate::markup::MAX_TAG_CHARS {
            return Err(NotesError::TagInvalid);
        }
        let tag = tags::validate(&a.tag)?;
        db::set_explicit_tag(ctx, &a.id, &tag, a.present)?;
        ws::publish_change(ctx, &a.id);
        Ok(tag)
    })
}

#[cfg(not(feature = "client"))]
pub(crate) fn owned_note(ctx: &db::UserCtx, id: &str, live: bool) -> Result<(), NotesError> {
    note_id(id)?;
    let t = db::write_target(ctx, id)?;
    (t.is_owner && (!live || !t.trashed))
        .then_some(())
        .ok_or(NotesError::NotFound)
}

#[cfg(not(feature = "client"))]
fn may_pin(cx: &ServerCx, a: &Pin) -> Result<(), NotesError> {
    owned_note(&session(cx)?, &a.id, true)
}

#[server(lane = "serial", mutates, replay = may_pin, max_arg_bytes = 128)]
fn set_pinned(cx: &ServerCx, a: Pin) -> Result<(), String> {
    call(cx, |ctx| {
        note_id(&a.id)?;
        db::toggle_pinned(ctx, &a.id, a.pinned)?;
        ws::publish_change(ctx, &a.id);
        Ok(())
    })
}

#[cfg(not(feature = "client"))]
fn may_move(cx: &ServerCx, a: &Move) -> Result<(), NotesError> {
    let ctx = session(cx)?;
    owned_note(&ctx, &a.id, true)?;
    folders::check_destination(&ctx, destination(&a.folder))
}

#[server(lane = "serial", mutates, replay = may_move, max_arg_bytes = 256)]
fn move_note(cx: &ServerCx, a: Move) -> Result<(), String> {
    call(cx, |ctx| {
        note_id(&a.id)?;
        folders::move_note(ctx, &a.id, destination(&a.folder))?;
        ws::publish_change(ctx, &a.id);
        ws::send_folder_tree(ctx);
        ws::refresh_context(&a.id);
        Ok(())
    })
}

// Trash and restore change liveness. A purge leaves no readable target,
// so replay of its result is denied once the tombstone is visible.
#[cfg(not(feature = "client"))]
fn may_change_trash(cx: &ServerCx, id: &String) -> Result<(), NotesError> {
    owned_note(&session(cx)?, id, false)
}

#[server(lane = "serial", mutates, replay = may_change_trash, max_arg_bytes = 128)]
fn trash_note(cx: &ServerCx, id: String) -> Result<(), String> {
    call(cx, |ctx| {
        note_id(&id)?;
        trash::move_to_trash(ctx, std::slice::from_ref(&id))?;
        ws::after_trash_change(ctx, &id, false);
        Ok(())
    })
}

#[server(lane = "serial", mutates, replay = may_change_trash, max_arg_bytes = 128)]
fn restore_note(cx: &ServerCx, id: String) -> Result<(), String> {
    call(cx, |ctx| {
        note_id(&id)?;
        trash::restore(ctx, std::slice::from_ref(&id))?;
        ws::after_trash_change(ctx, &id, false);
        Ok(())
    })
}

#[server(lane = "serial", mutates, replay = may_change_trash, max_arg_bytes = 128)]
fn purge_note(cx: &ServerCx, id: String) -> Result<(), String> {
    call(cx, |ctx| {
        note_id(&id)?;
        trash::purge(ctx, std::slice::from_ref(&id))?;
        ws::after_trash_change(ctx, &id, true);
        Ok(())
    })
}

#[cfg(not(feature = "client"))]
fn may_use_panel(cx: &ServerCx, _: &()) -> Result<(), NotesError> {
    session(cx).map(|_| ())
}

#[server(lane = "serial", mutates, replay = may_use_panel, max_arg_bytes = 8)]
fn empty_trash(cx: &ServerCx, _: ()) -> Result<(), String> {
    call(cx, |_| ws::start_job(&Job::EmptyTrash))
}

#[server(lane = "serial", mutates, replay = may_use_panel, max_arg_bytes = 8)]
fn receive_shares(cx: &ServerCx, _: ()) -> Result<(), String> {
    call(cx, crate::share_notice::receive)
}

#[server(lane = "latest", max_arg_bytes = 256, max_reply_bytes = 512)]
fn resume_store(cx: &ServerCx, request: StoreResume) -> Result<(), String> {
    call(cx, |ctx| {
        if let Some(id) = request.note.as_deref() {
            note_id(id)?;
        }
        // The authority may have moved again since the wake. Only a
        // cursor scoped to the current SQL destination can resume.
        let current = |id: &str, resume: CollectionResume| {
            if resume.cursor.is_none() {
                return Ok(None);
            }
            crate::feed::panel_cursor(id)
        };
        if let Some(notes) = request.notes {
            if let Some((rows, lost)) = crate::feed::catch_up(ctx, current(COLLECTION_ID, notes)?)?
            {
                if lost || !rows.notes.is_empty() {
                    ws::resume_search(rows.clock, lost);
                }
                if let Some(id) = request.note.as_deref() {
                    ws::resume_editor(ctx, id, request.created, &rows);
                }
            }
        }
        if let Some(tree) = request.folders {
            folders::catch_up(
                &ctx.user_id,
                ui::panel_epoch(),
                current(FOLDERS, tree)?,
                false,
            )?;
        }
        Ok(())
    })
}

#[server(lane = "latest", max_arg_bytes = 8, max_reply_bytes = 512)]
fn project_access(cx: &ServerCx, _: ()) -> Result<(), String> {
    call(cx, |_| crate::ui_knowledge::send_readiness(true))
}

#[cfg(feature = "client")]
thread_local! {
    static TAG_EDITS: std::cell::RefCell<std::collections::VecDeque<TagEdit>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
    static MOUNTED: std::cell::RefCell<Option<MountedContext>> = const { std::cell::RefCell::new(None) };
    static ACCESS: std::cell::RefCell<(String, String)> =
        const { std::cell::RefCell::new((String::new(), String::new())) };
}

#[cfg(feature = "client")]
async fn sync_store(cx: &ClientCx, last: &mut (String, String)) -> Result<(), ClientError> {
    let change: Value = cx.state_read(tentaflow_addon_sdk::COLLAB_STORE_REVISION)?;
    let mut seen = last.clone();
    let pending = |id: &str, last: &mut String, needs_tree: bool| {
        let signal = field(&change, id)?;
        let revision = string(field(signal, "revision"))?;
        if revision == last.as_str() {
            return None;
        }
        revision.clone_into(last);
        // A collection survives PanelOpen. Its companion state does not.
        let current = matches!(field(signal, "current"), Some(Value::Bool(true)));
        let cursor = match field(signal, "seq") {
            Some(Value::U64(seq)) if current || !needs_tree => Some(*seq),
            _ => None,
        };
        Some(CollectionResume { cursor })
    };
    let notes = pending(COLLECTION_ID, &mut seen.0, false);
    let folders = pending(FOLDERS, &mut seen.1, true);
    if notes.is_none() && folders.is_none() {
        return Ok(());
    }
    let note = notes.as_ref().and_then(|_| {
        cx.state_read::<String>(UI_ACTIVE_TAB)
            .ok()
            .filter(|id| valid_note_id(id))
    });
    let request = StoreResume {
        created: note
            .as_ref()
            .is_some_and(|id| cx.state_read::<bool>(&created_path(id)) == Ok(true)),
        note,
        notes,
        folders,
    };
    // A successful stream greeting can precede SQL readiness on restart.
    // A later wake already covers this cursor and replaces the retry.
    for attempt in 0..=3 {
        let delay = match resume_store(request.clone()).await {
            Ok(Ok(())) => {
                *last = seen;
                break;
            }
            Ok(Err(key)) if key == "notes.errors.internal" => 250 << attempt,
            Err(ServerError::RateLimited { retry_after_ms }) => retry_after_ms.unwrap_or(500),
            Err(ServerError::QueueOverflowed(_) | ServerError::QueueExpired(_)) => 250 << attempt,
            _ => break,
        };
        if attempt == 3 {
            break;
        }
        cx.sleep(delay)?.await;
        if cx.state_read::<Value>(tentaflow_addon_sdk::COLLAB_STORE_REVISION)? != change {
            break;
        }
    }
    Ok(())
}

#[cfg(feature = "client")]
#[derive(Clone, PartialEq)]
struct MountedContext {
    id: String,
    controls: NoteContext,
    tags_received: u64,
    slot: &'static str,
}

#[cfg(feature = "client")]
impl MountedContext {
    fn created(&self, cx: &ClientCx) -> bool {
        !self.controls.draft || cx.state_read::<bool>(&created_path(&self.id)) == Ok(true)
    }
}

#[cfg(feature = "client")]
fn mount_context(cx: &ClientCx, next: Option<MountedContext>) {
    // Moving the controls between panes leaves the other pane and the body intact.
    let result = MOUNTED.with_borrow_mut(|current| {
        let header =
            |m: &MountedContext| m.controls.meta.clone().map(|fragment| (m.slot, fragment));
        let old = current.as_ref().and_then(header);
        let new = next.as_ref().and_then(header);
        if old != new {
            if let Some((slot, _)) =
                old.filter(|(slot, _)| new.as_ref().is_none_or(|(s, _)| slot != s))
            {
                cx.clear_slot(slot)?;
            }
            if let Some((slot, fragment)) = new {
                cx.render_slot(slot, fragment)?;
            }
        }
        let body = next.as_ref().map(|m| &m.controls.body);
        if current.as_ref().map(|m| &m.controls.body) != body {
            if let Some(fragment) = body {
                cx.render_slot(SLOT_CTX_BODY, fragment.clone())?;
            } else {
                cx.clear_slot(SLOT_CTX_BODY)?;
            }
        }
        let ready = next.as_ref().map(|m| m.id.as_str());
        let mut ops = Vec::new();
        let created = next.as_ref().is_some_and(|m| m.created(cx));
        if cx.state_read::<bool>(UI_CTX_CREATED) != Ok(created) {
            ops.push(set_op(UI_CTX_CREATED, Value::Bool(created)));
        }
        // Only a confirmed reply may initialize the editable tag field.
        // Keep the unsubmitted chip text intact on unrelated updates.
        fn tags(m: &MountedContext) -> (&str, &[String]) {
            (&m.id, &m.controls.tags)
        }
        if current.as_ref().map(tags) != next.as_ref().map(tags) {
            ops.push(tag_state(next.as_ref()));
        }
        let labels = next.as_ref().map(|m| &m.controls.labels);
        if current.as_ref().map(|m| &m.controls.labels) != labels {
            ops.push(label_state(labels.map_or(&[], Vec::as_slice)));
        }
        if cx.state_read::<String>(UI_CTX_READY).as_deref().ok() != ready {
            ops.push(set_op(UI_CTX_READY, ready.map_or(Value::Null, text)));
        }
        if !ops.is_empty() {
            cx.state_write(&ops)?;
        }
        *current = next;
        Ok::<_, ClientError>(())
    });
    if let Err(e) = result {
        // The first fragment may already have passed validation before
        // the second one failed. Never reuse that half-mounted context.
        MOUNTED.with_borrow_mut(|current| *current = None);
        let _ = cx.state_write(&[
            set_op(UI_CTX_READY, Value::Null),
            set_op(UI_CTX_TAGS, Value::Map(Vec::new())),
            label_state(&[]),
        ]);
        for slot in [SLOT_ED_META, crate::split::SLOT_META, SLOT_CTX_BODY] {
            let _ = cx.clear_slot(slot);
        }
        log::warn(&e.to_string());
    }
}

#[cfg(feature = "client")]
fn update_context(cx: &ClientCx, note: Option<(String, NoteContext)>) {
    let next = note.map(|(id, controls)| MountedContext {
        slot: if cx.state_read::<String>(crate::split::RIGHT).as_ref() == Ok(&id) {
            crate::split::SLOT_META
        } else {
            SLOT_ED_META
        },
        controls,
        tags_received: cx.segment_id(),
        id,
    });
    mount_context(cx, next);
}

// Collapsing the pair while the right pane is active moves its controls
// without refetching context or replaying a previous document's response.
#[cfg(feature = "client")]
pub(crate) fn move_meta(cx: &ClientCx, second: bool) {
    let slot = if second {
        crate::split::SLOT_META
    } else {
        SLOT_ED_META
    };
    let next = MOUNTED.with_borrow(|mounted| {
        mounted
            .as_ref()
            .filter(|m| {
                m.slot != slot && cx.state_read::<String>(UI_ACTIVE_TAB).as_ref() == Ok(&m.id)
            })
            .cloned()
    });
    if let Some(mut mounted) = next {
        mounted.slot = slot;
        mount_context(cx, Some(mounted));
    }
}

#[cfg(feature = "client")]
fn local_graph_request(cx: &ClientCx) -> Option<ContextGraph> {
    if !cx.state_read::<bool>(UI_CTX_OPEN).ok()?
        || cx.state_read::<String>(UI_CTX_TAB).ok()? != CTX_TAB_GRAPH
    {
        return None;
    }
    let note = cx.state_read::<String>(UI_ACTIVE_TAB).ok()?;
    if !MOUNTED.with_borrow(|slot| {
        slot.as_ref()
            .is_some_and(|m| m.id == note && m.controls.graph && m.created(cx))
    }) {
        return None;
    }
    Some(ContextGraph {
        note,
        projects: cx.state_read(UI_GRAPH_PROJECTS).ok()?,
    })
}

#[cfg(feature = "client")]
async fn sync_local_graph(cx: &ClientCx, access: &(String, String)) -> Result<(), ClientError> {
    let owner = cx
        .state_read::<String>(&format!("{UI_LOCAL_GRAPH}.owner"))
        .ok();
    let cached_projects = cx
        .state_read::<bool>(&format!("{UI_LOCAL_GRAPH}.projects"))
        .ok();
    let request = local_graph_request(cx);
    if request.as_ref().is_some_and(|r| {
        owner.as_ref() == Some(&r.note)
            && cached_projects == Some(r.projects)
            && cx
                .state_read::<(String, String)>(&format!("{UI_LOCAL_GRAPH}.access"))
                .as_ref()
                == Ok(access)
    }) {
        return Ok(());
    }
    if owner.is_some() {
        cx.state_write(&[set_op(UI_LOCAL_GRAPH, Value::Null)])?;
    }
    let Some(request) = request else {
        return Ok(());
    };
    let reply = note_graph(request.clone()).await;
    // A reply that crossed a note switch, a closed panel or a source-set
    // change must not expose even a transient view of the former context.
    if local_graph_request(cx).as_ref() == Some(&request) && access_stamp(cx)? == *access {
        if let Some(handle) = read_reply(cx, reply)? {
            cx.state_write(&[set_op(
                UI_LOCAL_GRAPH,
                Value::Map(vec![
                    (text("owner"), text(&request.note)),
                    (
                        text("access"),
                        Value::Array(vec![text(&access.0), text(&access.1)]),
                    ),
                    (text("projects"), Value::Bool(request.projects)),
                    (text(&request.note), text(&handle)),
                ]),
            )])?;
        }
    }
    Ok(())
}

#[cfg(feature = "client")]
async fn refresh_current(cx: &ClientCx, id: String, labels: Option<Vec<String>>) {
    let access = access_stamp(cx).ok();
    let result = note_ctx(ContextRead {
        id: id.clone(),
        missing: labels.is_none(),
    })
    .await;
    if access.is_some()
        && access_stamp(cx).ok() == access
        && cx.state_read::<String>(UI_ACTIVE_TAB).as_ref() == Ok(&id)
    {
        match result {
            Ok(Ok(mut controls)) => {
                if let Some(labels) = labels.filter(|_| controls.meta.is_some()) {
                    controls.labels = labels;
                }
                update_context(cx, Some((id, controls)));
            }
            other => {
                update_context(cx, None);
                if let Err(e) = read_reply(cx, other) {
                    log::warn(&e.to_string());
                }
            }
        }
    }
}

// These subscriptions belong to the panel. Selecting a different document
// cancels its own reads, but cannot acknowledge or cancel a directory change.
#[client(lane = "latest")]
async fn watch_panel(cx: &ClientCx, _: EventDetail) -> Result<(), ClientError> {
    use std::future::{poll_fn, Future};
    use std::task::Poll;

    let mut projects = std::pin::pin!(watch_projects(cx));
    let mut notices = std::pin::pin!(async {
        let mut shares = cx.watch(tentaflow_addon_sdk::COLLAB_NOTICE_REVISION)?;
        let mut store = cx.watch(tentaflow_addon_sdk::COLLAB_STORE_REVISION)?;
        let mut seen = (String::new(), String::new());
        let mut received = None;
        loop {
            if let Err(e) = sync_store(cx, &mut seen).await {
                log::warn(&e.to_string());
            }
            if let Ok(wake) = cx.state_read::<String>(tentaflow_addon_sdk::COLLAB_NOTICE_REVISION) {
                if received.as_ref() != Some(&wake)
                    && matches!(receive_shares(()).await, Ok(Ok(())))
                {
                    received = Some(wake);
                }
            }
            Watch::changed_any([&mut shares, &mut store]).await;
        }
    });
    poll_fn(|waker| {
        if let Poll::Ready(result) = projects.as_mut().poll(waker) {
            return Poll::Ready(result);
        }
        notices.as_mut().poll(waker)
    })
    .await
}

#[cfg(feature = "client")]
async fn watch_projects(cx: &ClientCx) -> Result<(), ClientError> {
    let mut revision = cx.watch(tentaflow_addon_sdk::PROJECT_ACCESS_REVISION)?;
    let current = || cx.state_read::<String>(tentaflow_addon_sdk::PROJECT_ACCESS_REVISION);
    if current()?.is_empty() {
        revision.changed().await;
    }
    loop {
        let target = current()?;
        crate::ui_search::projects_changed(cx)?;
        let mut delay = 250;
        while let Some(reply) = Watch::until_changed([&mut revision], project_access(())).await {
            if current()? != target {
                break;
            }
            match reply {
                Ok(Ok(())) => {
                    if let Ok(id) = cx.state_read::<String>(UI_PROJECT) {
                        if cx.collection_item(PROJECTS, &id, &["id"])?.is_none() {
                            cx.state_write(&[
                                set_op(UI_Q, view_value(VIEW_ALL)),
                                set_op(UI_PROJECT, Value::Null),
                                set_op(UI_TAG, Value::Null),
                            ])?;
                        }
                    }
                    revision.changed().await;
                    break;
                }
                Ok(Err(key)) if key == "notes.errors.internal" => {}
                Err(ServerError::RateLimited { retry_after_ms }) => {
                    delay = delay.max(retry_after_ms.unwrap_or_default()).min(60_000);
                }
                Err(
                    ServerError::QueueExpired(_)
                    | ServerError::QueueOverflowed(_)
                    | ServerError::Disconnected(_)
                    | ServerError::Error(_)
                    | ServerError::Superseded,
                ) => {}
                other => {
                    read_reply(cx, other)?;
                    revision.changed().await;
                    break;
                }
            }
            if Watch::until_changed([&mut revision], cx.sleep(delay)?)
                .await
                .is_none()
            {
                break;
            }
            delay = (delay * 2).min(8000);
        }
    }
}

#[client(lane = "latest")]
async fn show_ctx(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    use std::future::{poll_fn, Future};
    use std::task::Poll;
    // A replacement panel can inherit view state, but no previous WASM
    // future can complete a pending dialog or file transfer in this epoch.
    if ev.param("loaded") == Some(&Value::Bool(true)) {
        crate::ui_share::access_changed(cx)?;
        crate::vault_rpc::interrupt_transfer(cx)?;
    }
    // Both subscriptions follow this panel's lifetime. Keep pane navigation
    // responsive while the context awaits the server or a remote store.
    let mut panes = std::pin::pin!(crate::split::follow(cx));
    let mut context = std::pin::pin!(watch_context(cx));
    poll_fn(|waker| {
        if let Poll::Ready(result) = panes.as_mut().poll(waker) {
            return Poll::Ready(result);
        }
        context.as_mut().poll(waker)
    })
    .await
}

#[cfg(feature = "client")]
async fn watch_context(cx: &ClientCx) -> Result<(), ClientError> {
    let mut selection = cx.watch(UI_ACTIVE_TAB)?;
    let mut linked = None;
    if let Some(id) = cx.take_panel_item()? {
        if let Some(reply) = Watch::until_changed([&mut selection], resolve_item(id.clone())).await
        {
            if read_reply(cx, reply)?.is_some() {
                cx.run_local(&select_note(&id))?;
                linked = Some(id);
            }
        }
    }

    // Most note clicks start this handler after the local tab change. The
    // search, graph, draft and last-tab close can change it without a click.
    let selected = || {
        cx.state_read::<String>(UI_ACTIVE_TAB)
            .ok()
            .filter(|id| valid_note_id(id))
    };
    loop {
        // A pending local step takes effect at the end of the WASM segment.
        let active = linked.take().or_else(selected);
        if active.is_none() {
            update_context(cx, None);
        } else if cx
            .state_read::<String>(UI_CTX_READY)
            .is_ok_and(|ready| Some(&ready) != active.as_ref())
        {
            // A fast return to the previous id must wait for its own data.
            cx.state_write(&[set_op(UI_CTX_READY, Value::Null)])?;
        }
        if let Ok(owner) = cx.state_read::<String>(&format!("{UI_LOCAL_GRAPH}.owner")) {
            if active.as_ref() != Some(&owner) {
                cx.state_write(&[set_op(UI_LOCAL_GRAPH, Value::Null)])?;
            }
        }
        let mut current = std::pin::pin!(watch_note(cx, active.as_deref()));
        loop {
            if let Some(result) = Watch::until_changed([&mut selection], current.as_mut()).await {
                return result;
            }
            if selected() != active {
                break;
            }
        }
    }
}

#[cfg(feature = "client")]
fn matches_private_context(cx: &ClientCx, id: &str) -> Result<bool, ClientError> {
    if !MOUNTED.with_borrow(|slot| {
        slot.as_ref()
            .is_some_and(|m| m.id == id && m.controls.private_owner)
    }) {
        return Ok(false);
    }
    let Some(row) = cx.collection_item(
        COLLECTION_ID,
        id,
        &[
            "can_write",
            "is_owner",
            "trashed",
            "folder_id",
            "project_id",
            "scope",
        ],
    )?
    else {
        return Ok(false);
    };
    let folder = string(field(&row, "folder_id")).unwrap_or(ROOT_TARGET);
    Ok(field(&row, "can_write") == Some(&Value::Bool(true))
        && field(&row, "is_owner") == Some(&Value::Bool(true))
        && field(&row, "trashed") == Some(&Value::Bool(false))
        && string(field(&row, "scope")) == Some("private")
        && matches!(field(&row, "project_id"), None | Some(Value::Null))
        && cx
            .state_read::<String>(&context_path(id, "folder"))
            .as_deref()
            == Ok(folder))
}

#[cfg(feature = "client")]
async fn watch_note(cx: &ClientCx, active: Option<&str>) -> Result<(), ClientError> {
    use std::future::{poll_fn, Future};
    use std::task::Poll;
    let mut refresh = cx.watch(SP_REFRESH)?;
    let mut access = [
        cx.watch(tentaflow_addon_sdk::PROJECT_ACCESS_REVISION)?,
        cx.watch(SP_SEARCH_ACCESS)?,
    ];
    let mut graph = [
        cx.watch(UI_CTX_TAB)?,
        cx.watch(UI_CTX_OPEN)?,
        cx.watch(UI_GRAPH_PROJECTS)?,
    ];
    let mut creation = active.map(|id| cx.watch(&created_path(id))).transpose()?;
    let mut labels = active
        .map(|id| cx.watch_item(COLLECTION_ID, id, TAG_FIELDS))
        .transpose()?;
    loop {
        let version = access_stamp(cx)?;
        let previous = ACCESS.with(|last| last.replace(version.clone()));
        if previous != version {
            crate::ui_share::access_changed(cx)?;
            if cx
                .state_read::<String>(&format!("{UI_LOCAL_GRAPH}.owner"))
                .is_ok()
            {
                cx.state_write(&[set_op(UI_LOCAL_GRAPH, Value::Null)])?;
            }
            // A removal elsewhere invalidates search results and backlinks.
            // Keep the mounted controls when this row is still readable.
            let mounted = MOUNTED.with_borrow(|mounted| mounted.as_ref().map(|m| m.id.clone()));
            if let Some(id) = mounted {
                if !live_note(cx, &id)? {
                    update_context(cx, None);
                }
            }
        }
        // Only a committed change to this note's controls needs a server
        // read. Titles, previews and indexed tags have their own bindings.
        let mut metadata = active
            .map(|id| {
                cx.watch_item(
                    COLLECTION_ID,
                    id,
                    &[
                        "can_write",
                        "is_owner",
                        "owner_name",
                        "trashed",
                        "folder_id",
                        "project_id",
                        "scope",
                        "recipients",
                    ],
                )
            })
            .transpose()?;
        let mut missing = false;
        if let Some(id) = active {
            let row = cx.collection_item(COLLECTION_ID, id, &["tags"])?;
            missing = row.is_none();
            // The serial new_note action must claim its reservation before a
            // read can distinguish the draft from an unavailable document.
            let creating = cx.state_read::<String>(UI_ED_CREATING).as_deref() == Ok(id);
            if !creating || cx.state_read::<String>(SP_REFRESH).as_deref() == Ok(id) {
                let labels = row.as_ref().map(header_tags).transpose()?;
                refresh_current(cx, id.to_owned(), labels).await;
            }
        }
        // The data patch can arrive separately from the reply. A superseded
        // read must never leave the active controls bound to a missing record.
        let mut data = active
            .map(|id| cx.watch(&context_path(id, "folder")))
            .transpose()?;
        loop {
            let mut sync = std::pin::pin!(sync_local_graph(cx, &version));
            let mut synced = false;
            let (item_changed, requested, lost_data, created, tags_changed) = poll_fn(|waker| {
                let mut changed =
                    |watch: &mut Watch| std::pin::pin!(watch.changed()).poll(waker).is_ready();
                // Drain the notifications of one commit before requesting
                // another fragment. A changed input cancels a pending graph.
                let item = metadata.as_mut().is_some_and(&mut changed);
                let requested = changed(&mut refresh);
                let lost_data = data.as_mut().is_some_and(&mut changed)
                    && active.is_some_and(|id| {
                        MOUNTED.with_borrow(|slot| {
                            slot.as_ref()
                                .is_some_and(|m| m.id == id && m.controls.meta.is_some())
                        }) && cx
                            .state_read::<String>(&context_path(id, "folder"))
                            .is_err()
                    });
                let created = creation.as_mut().is_some_and(&mut changed);
                let tags = labels.as_mut().is_some_and(&mut changed);
                let grants = std::pin::pin!(Watch::changed_any(access.each_mut()))
                    .poll(waker)
                    .is_ready();
                let settings = std::pin::pin!(Watch::changed_any(graph.each_mut()))
                    .poll(waker)
                    .is_ready();
                if item || requested || lost_data || grants || settings || created || tags {
                    return Poll::Ready((item, requested, lost_data, created, tags));
                }
                if !synced {
                    if let Poll::Ready(result) = sync.as_mut().poll(waker) {
                        synced = true;
                        if let Err(e) = result {
                            log::warn(&e.to_string());
                        }
                    }
                }
                Poll::Pending
            })
            .await;
            if created
                && MOUNTED.with_borrow(|slot| {
                    slot.as_ref().is_some_and(|m| {
                        Some(m.id.as_str()) == active && m.controls.draft && m.created(cx)
                    })
                })
            {
                cx.state_write(&[set_op(UI_CTX_CREATED, Value::Bool(true))])?;
            }
            if lost_data {
                cx.state_write(&[set_op(UI_CTX_READY, Value::Null)])?;
            }
            if lost_data || access_stamp(cx)? != version {
                break;
            }
            if let Some(id) = active {
                if tags_changed {
                    sync_tags(cx, id)?;
                }
                if requested && cx.state_read::<String>(SP_REFRESH).as_deref() == Ok(id) {
                    break;
                }
                // A first save publishes the row that the draft controls
                // already describe. Keep an open menu and its focus intact.
                if item_changed
                    && !(std::mem::take(&mut missing) && matches_private_context(cx, id)?)
                {
                    break;
                }
            }
        }
    }
}

#[cfg(feature = "client")]
fn live_note(cx: &ClientCx, id: &str) -> Result<bool, ClientError> {
    Ok(cx
        .collection_item(COLLECTION_ID, id, &["trashed"])?
        .is_some_and(|row| field(&row, "trashed") == Some(&Value::Bool(false))))
}

#[cfg(feature = "client")]
fn prune_results(cx: &ClientCx, projects: bool, memberships: bool) -> Result<(), ClientError> {
    let items = cx.state_read::<Vec<Value>>(UI_FTS_ITEMS)?;
    let count = items.len();
    let mut kept = Vec::with_capacity(count);
    for item in items {
        if (projects && field(&item, "project") == Some(&Value::Bool(true)))
            || (memberships && field(&item, "member") == Some(&Value::Bool(true)))
        {
            continue;
        }
        if let Some(id) = string(field(&item, "id")) {
            if live_note(cx, id)? {
                kept.push(item);
            }
        }
    }
    if kept.len() != count {
        cx.state_write(&[set_op(UI_FTS_ITEMS, Value::Array(kept))])?;
    }
    Ok(())
}

#[client(lane = "latest")]
async fn search_words(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let query = string(ev.state(UI_FTS_QUERY)).unwrap_or_default();
    let mut grants = [
        cx.watch(tentaflow_addon_sdk::PROJECT_ACCESS_REVISION)?,
        cx.watch(SP_SEARCH_ACCESS)?,
    ];
    let mut access = access_stamp(cx)?;
    if ev.param("loaded") == Some(&Value::Bool(true)) {
        // Reconnecting can keep local UI state across a collection reset.
        prune_results(cx, false, false)?;
    }
    loop {
        // A remote RPC or a retry timer must never delay a withdrawal.
        let result =
            Watch::until_changed(grants.each_mut(), refresh_words(cx, query, &access)).await;
        let next = access_stamp(cx)?;
        if let Some(result) = result {
            if next == access {
                return result;
            }
        }
        let directory = next.1 != access.1;
        prune_results(
            cx,
            next.0 != access.0 || (directory && next.1.starts_with(SEARCH_PROJECT_LOSS)),
            directory && next.1.starts_with(SEARCH_GROUP_LOSS),
        )?;
        access = next;
    }
}

#[cfg(feature = "client")]
async fn refresh_words(
    cx: &ClientCx,
    query: &str,
    access: &(String, String),
) -> Result<(), ClientError> {
    let publish = |items| {
        let next = Value::Array(items);
        if cx.state_read::<Value>(UI_FTS_ITEMS).as_ref() != Ok(&next) {
            cx.state_write(&[set_op(UI_FTS_ITEMS, next)])?;
        }
        Ok(())
    };
    if query.trim().is_empty() {
        return publish(Vec::new());
    }
    let open = || {
        Ok::<_, ClientError>(
            cx.state_read::<String>(UI_FTS_QUERY)?.as_str() == query
                && !cx.state_read::<bool>(UI_SEARCH_SEM)?
                && cx
                    .state_read::<Vec<Value>>(UI_TABS)?
                    .iter()
                    .any(|tab| string(field(tab, "id")) == Some(TAB_SEARCH)),
        )
    };
    let active = || Ok::<_, ClientError>(cx.state_read::<String>(UI_ACTIVE_TAB)? == TAB_SEARCH);
    let mut inputs = [
        cx.watch(SP_SEARCH_TEXT)?,
        cx.watch(UI_TABS)?,
        cx.watch(UI_ACTIVE_TAB)?,
        cx.watch(UI_SEARCH_SEM)?,
        cx.watch(UI_FTS_QUERY)?,
    ];
    let mut rendered = None;
    let mut retries = 0u32;
    'refresh: loop {
        let revision = cx.state_read::<String>(SP_SEARCH_TEXT)?;
        if !open()? || rendered.as_ref() == Some(&revision) {
            retries = 0;
            Watch::changed_any(inputs.each_mut()).await;
            continue;
        }
        // Coalesce edits to an open background tab. Merely switching to
        // another tab and back must not trigger a new server call.
        if !active()? {
            if retries > 0 {
                while open()? && !active()? {
                    Watch::changed_any(inputs.each_mut()).await;
                }
                retries = 0;
                continue;
            }
            if Watch::until_changed(inputs.each_mut(), cx.sleep(1200)?)
                .await
                .is_none()
            {
                continue;
            }
        }
        // Abandon an obsolete read immediately. A tab reorder that leaves
        // this search open must keep the same in-flight request.
        let mut request = std::pin::pin!(fts_search(query.chars().take(MAX_QUERY_CHARS).collect()));
        let reply = loop {
            let [_, tabs, _, mode, terms] = &mut inputs;
            if let Some(reply) = Watch::until_changed([tabs, mode, terms], request.as_mut()).await {
                break reply;
            }
            if !open()? {
                continue 'refresh;
            }
        };
        // The host can yield a chain of watch notifications to the next
        // turn. A reply delivered first still sees the committed state.
        if access_stamp(cx)? != *access {
            return Ok(());
        }
        if !open()? {
            continue;
        }
        let mut delay = 250 << retries.min(5);
        let mut status = "notes.errors.index_building";
        match reply {
            Ok(Ok(page)) => {
                let items = page
                    .hits
                    .into_iter()
                    .map(|h| {
                        Value::Map(vec![
                            (text("id"), Value::Text(h.id)),
                            (text("title"), Value::Text(h.title)),
                            (text("member"), Value::Bool(h.needs_membership)),
                            (text("project"), Value::Bool(h.needs_project)),
                            (text("snippet"), Value::Text(h.snippet)),
                        ])
                    })
                    .collect();
                publish(items)?;
                if !page.pending {
                    retries = 0;
                    rendered = Some(revision);
                    continue;
                }
            }
            Ok(Err(key)) if key == "notes.errors.index_building" => {}
            Err(ServerError::RateLimited { retry_after_ms }) => {
                delay = delay.max(retry_after_ms.unwrap_or_default()).min(60_000);
                status = "notes.client.busy";
            }
            Ok(Err(key)) if key == "notes.errors.internal" => {
                status = "notes.client.read_failed";
            }
            Err(
                err @ (ServerError::QueueExpired(_)
                | ServerError::QueueOverflowed(_)
                | ServerError::Disconnected(_)
                | ServerError::Error(_)
                | ServerError::Superseded),
            ) => status = message(err, false),
            other => {
                publish(Vec::new())?;
                if active()? {
                    read_reply(cx, other)?;
                }
                // A refusal is final for this submission. Only an explicit
                // commit or a fresh panel can submit the query again.
                return Ok(());
            }
        }
        // A text refresh can finish without a new edit. One notice is
        // enough, and inactive tabs never poll.
        if retries == 4 && active()? {
            notice(cx, status)?;
        }
        retries = (retries + 1).min(5);
        // A newly published index or a tab change supersedes the timer.
        let _ = Watch::until_changed(inputs.each_mut(), cx.sleep(delay)?).await;
    }
}

#[client]
async fn folder_dialog(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    if string(field(&ev.detail, "id")) == Some("share") {
        return crate::ui_share::open(cx, "folder", required(field(&ev.detail, "node_id"))?).await;
    }
    crate::dialog::folder(cx, &ev)
}

#[client]
async fn tag_dialog(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    crate::dialog::tag(cx, &ev)
}

#[client]
async fn note_menu(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    crate::dialog::note(cx, &ev)
}

#[client]
async fn drop_folder(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let Some((note, folder)) = dropped_note(cx, &ev)? else {
        return notice(cx, INVALID);
    };
    let id = required(field(&note, "id"))?.to_owned();
    if string(field(&note, "folder_id")) != Some(&folder) {
        mutate(cx, "move_note", Move { id, folder }, move_note).await?;
    }
    Ok(())
}

#[client]
async fn note_move(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let id = active_id(&ev)?;
    crate::dialog::note_move(
        cx,
        &id,
        &cx.state_read::<String>(&context_path(&id, "folder"))?,
    )
}

#[client]
async fn submit(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let token = required(ev.param("dialog"))?;
    let current = cx.state_read::<String>(UI_DIALOG)?;
    if current.is_empty() {
        // A second queued submit of a dialog that already succeeded.
        return Ok(());
    }
    if current != token {
        return notice(cx, "notes.client.superseded");
    }
    let op = required(ev.param("op"))?;
    let target = required(ev.param("target"))?.to_owned();
    let destination = required(ev.state(UI_DLG_TARGET))?.to_owned();
    let ok = match op {
        "note_trash" => mutate(cx, "trash_note", target, trash_note).await?,
        "note_unlink" => crate::ui_share::unlink(cx, &target).await?,
        "note_move" => {
            mutate(
                cx,
                "move_note",
                Move {
                    id: target,
                    folder: destination,
                },
                move_note,
            )
            .await?
        }
        _ => {
            mutate(
                cx,
                "dialog_submit",
                Submission {
                    op: op.into(),
                    target,
                    name: string(ev.state(UI_DLG_TEXT)).unwrap_or_default().into(),
                    destination,
                },
                dialog_submit,
            )
            .await?
        }
    };
    if ok.is_some() && cx.state_read::<String>(UI_DIALOG)?.as_str() == token {
        cx.state_write(&[set_op(UI_DIALOG, text(""))])?;
        cx.run_local(&local(tentaflow_addon_sdk::ui_v1::LocalAction::HideModal {
            slot_id: SLOT_DIALOG.into(),
        }))?;
    }
    Ok(())
}

#[client]
async fn pin(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let Some(Value::Bool(pinned)) = ev.param("pinned") else {
        return notice(cx, INVALID);
    };
    mutate(
        cx,
        "set_pinned",
        Pin {
            id: active_id(&ev)?,
            pinned: *pinned,
        },
        set_pinned,
    )
    .await?;
    Ok(())
}

#[cfg(feature = "client")]
const TAG_FIELDS: &[&str] = &["tags", "explicit_tags"];

#[cfg(feature = "client")]
fn apply_tag(tags: &mut Vec<String>, tag: &str, present: bool) {
    if !present {
        tags.retain(|t| t != tag);
    } else if !tags.iter().any(|t| t == tag) {
        tags.push(tag.to_owned());
    }
}

// Compose pending edits over the last authorized data, even if a refresh
// overtook the response to an earlier edit on the same connection.
#[cfg(feature = "client")]
fn tag_state(mounted: Option<&MountedContext>) -> tentaflow_addon_sdk::ui_v1::PatchOp {
    let mut fields = Vec::new();
    if let Some(m) = mounted {
        let mut tags = m.controls.tags.clone();
        TAG_EDITS.with_borrow(|queue| {
            for edit in queue.iter().filter(|e| e.id == m.id) {
                apply_tag(&mut tags, &edit.tag, edit.present);
            }
        });
        let line = tags
            .iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(" ");
        fields.push((text("line"), text(&line)));
        fields.push((
            text(&m.id),
            Value::Array(tags.iter().map(|t| text(t)).collect()),
        ));
    }
    set_op(UI_CTX_TAGS, Value::Map(fields))
}

#[cfg(feature = "client")]
fn header_tags(row: &Value) -> Result<Vec<String>, ClientError> {
    let Some(Value::Array(labels)) = field(row, "tags") else {
        return Ok(Vec::new());
    };
    // Collection order puts explicit tags first for the input. The header
    // uses the same alphabetical order as a direct read of the index.
    let mut sorted = labels
        .iter()
        .map(|v| required(Some(v)))
        .collect::<Result<Vec<_>, _>>()?;
    sorted.sort_unstable();
    Ok(sorted
        .into_iter()
        .take(META_TAGS_MAX as usize)
        .map(str::to_owned)
        .collect())
}

#[cfg(feature = "client")]
fn label_state(labels: &[String]) -> tentaflow_addon_sdk::ui_v1::PatchOp {
    set_op(
        UI_META_TAGS,
        Value::Array(labels.iter().map(|t| text(t)).collect()),
    )
}

#[cfg(feature = "client")]
fn sync_tags(cx: &ClientCx, id: &str) -> Result<(), ClientError> {
    let Some(row) = cx.collection_item(COLLECTION_ID, id, TAG_FIELDS)? else {
        return Ok(());
    };
    let count = match field(&row, "explicit_tags") {
        Some(Value::U64(n)) => *n as usize,
        _ => 0,
    };
    let Some(Value::Array(labels)) = field(&row, "tags") else {
        return Ok(());
    };
    let tags = labels
        .iter()
        .take(count)
        .map(|v| required(Some(v)).map(str::to_owned))
        .collect::<Result<Vec<_>, _>>()?;
    MOUNTED.with_borrow_mut(|current| {
        if let Some(m) = current
            .as_mut()
            .filter(|m| m.id == id && m.controls.meta.is_some())
        {
            let mut ops = Vec::new();
            if m.controls.tags != tags {
                m.controls.tags = tags;
                m.tags_received = cx.segment_id();
                ops.push(tag_state(Some(m)));
            }
            let labels = header_tags(&row)?;
            if m.controls.labels != labels {
                m.controls.labels = labels;
                ops.push(label_state(&m.controls.labels));
            }
            if !ops.is_empty() {
                cx.state_write(&ops)?;
            }
        }
        Ok(())
    })
}

#[cfg(feature = "client")]
const TAG_WAKE: &str = "__ui.tag_wake";

#[client]
async fn edit_tags(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let id = required(ev.param("id"))?;
    let (tag, present) = match (
        string(field(&ev.detail, "added")),
        string(field(&ev.detail, "removed")),
    ) {
        (Some(t), None) => (t, true),
        (None, Some(t)) => (t, false),
        _ => return notice(cx, INVALID),
    };
    let queued = TAG_EDITS.with_borrow_mut(|queue| {
        if queue.len() >= 32 {
            return false;
        }
        queue.push_back(TagEdit {
            id: id.into(),
            tag: tag.into(),
            present,
        });
        true
    });
    let display = MOUNTED.with_borrow(|current| tag_state(current.as_ref()));
    if !queued {
        cx.state_write(&[set_op(UI_CTX_TAGS, Value::Null), display])?;
        return notice(cx, "notes.client.busy");
    }
    cx.state_write(&[display, set_op(TAG_WAKE, Value::U64(cx.segment_id()))])
}

// The event handler must be free to stage a second chip while the first
// request waits. One writer drains the panel queue in gesture order.
#[client(lane = "latest")]
async fn commit_tags(cx: &ClientCx, _: EventDetail) -> Result<(), ClientError> {
    let mut wake = cx.watch(TAG_WAKE)?;
    loop {
        let Some(edit) = TAG_EDITS.with_borrow(|queue| queue.front().cloned()) else {
            wake.changed().await;
            continue;
        };
        let before = MOUNTED.with_borrow(|current| {
            current
                .as_ref()
                .filter(|m| m.id == edit.id)
                .map(|m| m.tags_received)
        });
        let result = mutate(cx, "save_tag", edit.clone(), save_tag).await;
        TAG_EDITS.with_borrow_mut(|queue| queue.pop_front());
        MOUNTED.with_borrow_mut(|current| {
            if let Some(m) = current
                .as_mut()
                .filter(|m| m.id == edit.id && m.controls.meta.is_some())
            {
                // Another writer may already have removed our new chip.
                // Comparing labels misses add/remove pairs before the reply.
                if let Ok(Some(label)) = &result {
                    if before == Some(m.tags_received) {
                        apply_tag(&mut m.controls.tags, label, edit.present);
                        m.controls.tags.sort();
                    }
                }
                cx.state_write(&[tag_state(Some(m))])?;
            }
            Ok::<_, ClientError>(())
        })?;
        if let Err(e) = result {
            log::warn(&e.to_string());
        }
    }
}

#[client]
async fn restore(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    mutate(cx, "restore_note", active_id(&ev)?, restore_note).await?;
    Ok(())
}

#[client]
async fn purge(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let id = active_id(&ev)?;
    if mutate(cx, "purge_note", id.clone(), purge_note)
        .await?
        .is_some()
        && cx.state_read::<String>(UI_ACTIVE_TAB).as_ref() == Ok(&id)
    {
        update_context(cx, None);
    }
    Ok(())
}

#[client]
async fn empty(cx: &ClientCx, _: EventDetail) -> Result<(), ClientError> {
    mutate(cx, "empty_trash", (), empty_trash).await?;
    Ok(())
}
