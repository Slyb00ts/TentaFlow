// ============ File: ui_share.rs - Owner-authorized sharing and independent project links for Notes ============

use crate::widgets::*;
use minicbor::{Decode, Encode};
use tentaflow_addon_sdk::{client, server};
#[cfg(feature = "client")]
use {crate::browser::*, tentaflow_addon_sdk::prelude::*};
#[cfg(not(feature = "client"))]
use {
    crate::{
        db::{self, ShareEntry, UserCtx},
        errors::NotesError,
        rpc, ui, ui_workspace as ws,
    },
    std::collections::HashMap,
    tentaflow_addon_sdk::{
        directory_groups, directory_users, knowledge_status, projects_for_user,
        server_fn::ServerCx,
        ui_v1::{
            bound, collection_field, lit, match_ref, state_path, Avatar, AvatarGroup,
            AvatarOverlap, AvatarRef, AvatarShape, AvatarSize, Button, ButtonSize, ButtonVariant,
            CborMap, Cluster, Component, Density, EventKind, FlexAlign, FlexJustify, Handler,
            HandlerMap, IconName, LocalAction, ShareDialog, Spacing, StateEntry, TextStyle, Tone,
            Value,
        },
    },
};

const DIALOG: &str = "__ui.share_dialog";
const MATCHES: &str = "__ui.share_matches";
#[cfg(feature = "client")]
const REQUEST: &str = "__ui.share_request";
#[cfg(not(feature = "client"))]
const PROGRESS: &str = "share.progress";

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct Target {
    #[n(0)]
    kind: String,
    #[n(1)]
    id: String,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct Grant {
    #[n(0)]
    kind: String,
    #[n(1)]
    id: String,
    #[n(2)]
    access: String,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Recipient {
    #[n(0)]
    grant: Grant,
    #[n(1)]
    name: String,
    #[n(2)]
    description: String,
    #[n(3)]
    inherited: bool,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Page {
    #[n(0)]
    title: String,
    #[n(1)]
    revision: String,
    #[n(2)]
    entries: Vec<Recipient>,
    #[n(3)]
    can_org: bool,
    #[n(4)]
    can_projects: bool,
    #[n(5)]
    next: Option<u32>,
    #[n(6)]
    reconfirm: bool,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct Change {
    #[n(0)]
    target: Target,
    #[n(1)]
    revision: String,
    #[n(2)]
    entries: Vec<Grant>,
    #[n(3)]
    request: String,
    #[n(4)]
    active: Option<String>,
}

#[cfg(not(feature = "client"))]
fn authorize(ctx: &UserCtx, target: &Target) -> Result<(), NotesError> {
    match target.kind.as_str() {
        "note" | "link" => rpc::owned_note(ctx, &target.id, true),
        "folder" if !target.id.is_empty() => {
            crate::folders::check_destination(ctx, Some(&target.id))
        }
        _ => Err(NotesError::NotFound),
    }
}

#[cfg(not(feature = "client"))]
fn page(ctx: &UserCtx, target: &Target, start: usize) -> Result<Page, NotesError> {
    authorize(ctx, target)?;
    let mut result = Page {
        title: String::new(),
        revision: String::new(),
        entries: Vec::new(),
        can_org: false,
        can_projects: false,
        next: None,
        reconfirm: false,
    };
    if target.kind == "link" {
        let detail = db::get_note(ctx, &target.id)?.ok_or(NotesError::NotFound)?;
        result.title = detail.title;
        result.can_projects = projects_for_user().is_ok_and(|list| !list.is_empty());
        if !result.can_projects {
            return Err(NotesError::NotFound);
        }
        if let (Some(id), Some(name)) = (detail.project_id, detail.project_name) {
            result.revision = id.clone();
            result.entries.push(Recipient {
                grant: Grant {
                    kind: "project".into(),
                    id,
                    access: "read".into(),
                },
                name,
                description: String::new(),
                inherited: false,
            });
        }
        return Ok(result);
    }
    let snapshot = db::share_snapshot(ctx, &target.kind, &target.id)?;
    result.title = snapshot.title;
    result.revision = snapshot.revision;
    result.reconfirm = snapshot.reconfirm;
    result.can_org = knowledge_status(crate::index::COLLAB_STORE, Vec::new())
        .is_ok_and(|status| status.can_share_org);
    let projects: HashMap<_, _> = projects_for_user()
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    result.can_projects = !projects.is_empty();
    // Bound a reply by the encoded bytes, never by dropping recipients from
    // the submitted draft. All pages must have the same ACL revision.
    let rows = snapshot
        .direct
        .into_iter()
        .map(|e| (e, false))
        .chain(snapshot.inherited.into_iter().map(|e| (e, true)))
        .skip(start)
        .take(257)
        .collect::<Vec<_>>();
    let users = db::display_names(
        ctx,
        rows.iter()
            .filter(|(e, _)| e.subject_type == "user")
            .map(|(e, _)| e.subject_id.as_str()),
    );
    let groups = if rows.iter().any(|(e, _)| e.subject_type == "group") {
        db::group_name_map()
    } else {
        HashMap::new()
    };
    let mut bytes = ui::encoded_len(&result);
    for (i, (e, inherited)) in rows.into_iter().enumerate() {
        if i >= 256 {
            result.next = Some((start + i) as u32);
            break;
        }
        let name = match e.subject_type.as_str() {
            "user" => users.get(&e.subject_id).unwrap_or(&e.subject_id),
            "group" => groups.get(&e.subject_id).unwrap_or(&e.subject_id),
            // Links and project recipients are visible only to members.
            // A lost project between the snapshot and the directory read
            // must not turn a partial draft into a revocation on save.
            "project" => projects
                .get(&e.subject_id)
                .ok_or(NotesError::ShareProject)?,
            "org" => &e.subject_id,
            _ => return Err(NotesError::ShareSubjectUnknown),
        };
        let row = Recipient {
            name: name.chars().take(200).collect(),
            description: String::new(),
            inherited,
            grant: Grant {
                kind: e.subject_type,
                id: e.subject_id,
                access: e.access,
            },
        };
        bytes += ui::encoded_len(&row);
        if bytes > 64_000 {
            if i == 0 {
                return Err(NotesError::ShareSubjectUnknown);
            }
            result.next = Some((start + i) as u32);
            break;
        }
        result.entries.push(row);
    }
    Ok(result)
}

#[server(lane = "latest", max_arg_bytes = 512, max_reply_bytes = 65536)]
fn share_read(cx: &ServerCx, request: (Target, u32)) -> Result<Page, String> {
    rpc::call(cx, |ctx| page(ctx, &request.0, request.1 as usize))
}

#[server(lane = "latest", max_arg_bytes = 2048, max_reply_bytes = 65536)]
fn share_find(cx: &ServerCx, request: (Target, String)) -> Result<Vec<Recipient>, String> {
    let (target, term) = request;
    rpc::call(cx, |ctx| {
        authorize(ctx, &target)?;
        let term = term.trim().to_lowercase();
        let mut out = Vec::new();
        // Keep every kind reachable even when many names share a prefix.
        let mut per_kind = [0; 3];
        let mut offer = |kind: &str, id: String, name: String, description: String| {
            let index = match kind {
                "user" => 0,
                "group" => 1,
                _ => 2,
            };
            if per_kind[index] < 12
                && id.len() <= 256
                && (name.to_lowercase().contains(&term)
                    || description.to_lowercase().contains(&term))
            {
                per_kind[index] += 1;
                out.push(Recipient {
                    name: name.chars().take(160).collect(),
                    description: description.chars().take(100).collect(),
                    inherited: false,
                    grant: Grant {
                        kind: kind.into(),
                        id,
                        access: "read".into(),
                    },
                });
            }
        };
        if target.kind != "link" {
            if term.is_empty() {
                return Ok(Vec::new());
            }
            for user in directory_users().map_err(|e| NotesError::from_host("user directory", e))? {
                if user.id != ctx.user_id && user.is_active {
                    offer(
                        "user",
                        user.id.clone(),
                        db::shown_name(&user),
                        user.email.unwrap_or_default(),
                    );
                }
            }
            for group in
                directory_groups().map_err(|e| NotesError::from_host("group directory", e))?
            {
                offer(
                    "group",
                    group.id,
                    group.name,
                    ui::tr_with(
                        "notes.share.group_members",
                        &[("count", &group.member_count.to_string())],
                    ),
                );
            }
        }
        if let Ok(projects) = projects_for_user() {
            for project in projects {
                if !project.archived {
                    offer("project", project.id, project.name, String::new());
                }
            }
        }
        Ok(out)
    })
}

#[cfg(not(feature = "client"))]
fn may_share(cx: &ServerCx, change: &Change) -> Result<(), NotesError> {
    authorize(&rpc::session(cx)?, &change.target)
}

#[cfg(not(feature = "client"))]
fn apply(ctx: &UserCtx, change: Change) -> Result<Option<String>, NotesError> {
    let Change {
        target,
        revision,
        request,
        entries,
        active,
    } = change;
    authorize(ctx, &target)?;
    if request.is_empty()
        || request.len() > 64
        || !request.bytes().all(|b| b.is_ascii_digit() || b == b'-')
    {
        return Err(NotesError::ShareSubjectUnknown);
    }
    let id = &target.id;
    let result = if target.kind == "link" {
        let project = match entries.as_slice() {
            [] => None,
            [entry]
                if entry.kind == "project" && entry.access == "read" && !entry.id.is_empty() =>
            {
                Some(entry.id.as_str())
            }
            _ => return Err(NotesError::ShareSubjectUnknown),
        };
        db::set_note_project(ctx, id, &revision, project)
    } else {
        let grants = entries
            .into_iter()
            .map(|g| ShareEntry {
                subject_type: g.kind,
                subject_id: g.id,
                access: g.access,
            })
            .collect::<Vec<_>>();
        let mut last = None;
        db::save_shares(ctx, &target.kind, id, &revision, &grants, |done, total| {
            if total < 2 {
                return;
            }
            let percent = done.saturating_mul(100) / total;
            if last == Some(percent) {
                return;
            }
            last = Some(percent);
            ui::send_state_patch(vec![set_op(
                PROGRESS,
                Value::Map(vec![
                    (text("requestId"), text(&request)),
                    (text("done"), Value::U64(done as u64)),
                    (text("total"), Value::U64(total as u64)),
                ]),
            )]);
        })
    };
    let warning = match result {
        Ok(()) => None,
        Err(e)
            if matches!(
                e.key(),
                "notes.errors.share_index"
                    | "notes.errors.share_changed"
                    | "notes.errors.share_project"
            ) =>
        {
            ui::log_error(&e);
            Some(e.key().to_owned())
        }
        Err(e) => return Err(e),
    };
    // An index error can follow a committed ACL change. The new revision
    // and lowered access must already be visible when the warning arrives.
    ui::one_message(|| {
        if target.kind == "folder" {
            if let Some(note) = active.filter(|v| valid_note_id(v)) {
                ws::publish_change(ctx, &note);
                ws::refresh_context(&note);
            }
        } else {
            ws::publish_change(ctx, id);
            ws::refresh_context(id);
        }
    });
    Ok(warning)
}

// Streaming progress must leave the call before the final metadata batch.
#[server(lane = "serial", mutates, replay = may_share, max_arg_bytes = 524288, max_reply_bytes = 512)]
fn share_write(cx: &ServerCx, change: Change) -> Result<Option<String>, String> {
    rpc::session(cx)
        .and_then(|ctx| apply(&ctx, change))
        .or_else(|e| {
            ui::log_error(&e);
            let key = e.key().to_owned();
            if matches!(
                e,
                NotesError::NotFound
                    | NotesError::NoIdentity
                    | NotesError::OwnerShare
                    | NotesError::FolderMissing
            ) {
                // This target is no longer editable. Drop its draft even
                // if the access notification has not reached the panel.
                Ok(Some(key))
            } else {
                Err(key)
            }
        })
}

#[cfg(not(feature = "client"))]
pub(crate) fn modal() -> Component {
    let mut dialog = ShareDialog {
        dialog_path: state_path(DIALOG),
        suggestions_path: state_path(MATCHES),
        progress_path: state_path(PROGRESS),
    }
    .into_component("share-modal")
    .expect("ShareDialog encode");
    dialog.handlers = Some(HandlerMap(vec![
        (
            EventKind::Input,
            ui::local(LocalAction::Debounce {
                ms: 175,
                then: Box::new(client_handler(SHARE_QUERY, &[])),
            }),
        ),
        (EventKind::Submit, client_handler(SHARE_SUBMIT, &[])),
        (EventKind::Close, client_handler(SHARE_CLOSE, &[])),
    ]));
    tested(dialog, "share-modal")
}

#[cfg(not(feature = "client"))]
pub(crate) fn initial_share_state() -> Vec<StateEntry> {
    vec![
        ui::entry(PROGRESS, Value::Null),
        ui::entry(tentaflow_addon_sdk::COLLAB_NOTICE_REVISION, Value::Null),
    ]
}

#[cfg(not(feature = "client"))]
pub(crate) fn defaults() -> Vec<StateEntry> {
    vec![
        ui::entry(DIALOG, Value::Null),
        ui::entry(MATCHES, Value::Null),
    ]
}

#[cfg(not(feature = "client"))]
fn open_handler(note: &str, kind: &str) -> Handler {
    SHARE_OPEN.handler(
        CborMap(vec![("id".into(), text(note)), ("kind".into(), text(kind))]),
        Vec::new(),
    )
}

#[cfg(not(feature = "client"))]
pub(crate) fn project_button(note: &str) -> Component {
    // The directory removes a project as soon as membership ends, even
    // when the note still holds its previous id until the next feed tick.
    let name = collection_field(PROJECTS, &context_path(note, "project"), "name");
    let title = match_ref(
        name.clone(),
        vec![(Value::Null, t("notes.share.link_project"))],
        name,
    );
    let project = button(
        "ws-note-project",
        title,
        ButtonVariant::Ghost,
        Tone::Neutral,
        Some(IconName::Folder),
        open_handler(note, "link"),
    );
    shown_when(
        project,
        match_ref(
            bound(UI_CTX_CREATED),
            vec![(Value::Bool(true), bound(crate::ui_knowledge::CAN_PROJECTS))],
            ui::lit_bool(false),
        ),
    )
}

#[cfg(not(feature = "client"))]
pub(crate) fn project_badge(note: &str) -> Component {
    tested(
        text_c(
            "ws-note-project",
            collection_field(PROJECTS, &context_path(note, "project"), "name"),
            TextStyle::BodySmStrong,
            None,
        ),
        "ws-note-project",
    )
}

#[cfg(not(feature = "client"))]
pub(crate) fn initials(display_name: &str) -> String {
    display_name
        .split_whitespace()
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(|c| c.to_uppercase())
        .collect()
}

#[cfg(not(feature = "client"))]
pub(crate) fn share_button(ctx: &db::UserCtx, note_id: &str, shares: &[ShareEntry]) -> Component {
    // Keep the editor metadata under the server function's reply budget,
    // even when a folder grants access to thousands of people.
    use crate::feed::VISIBLE_RECIPIENTS;
    let remaining = shares.len().saturating_sub(VISIBLE_RECIPIENTS);
    let shares = &shares[..shares.len().min(VISIBLE_RECIPIENTS)];
    let mut children: Vec<Component> = Vec::new();
    let names = db::display_names(
        ctx,
        shares
            .iter()
            .filter(|s| s.subject_type == "user")
            .map(|s| s.subject_id.as_str()),
    );

    let mut avatars: Vec<Component> = Vec::new();
    for (i, s) in shares.iter().enumerate() {
        let source = match s.subject_type.as_str() {
            "user" => AvatarRef::Initials {
                initials: initials(names.get(&s.subject_id).unwrap_or(&s.subject_id)),
            },
            _ => AvatarRef::Icon {
                icon: crate::ui::icon(IconName::Users),
            },
        };
        // Initials sources auto-color from their text (B2); the group icon
        // keeps an explicit Info tone.
        let tone = match s.subject_type.as_str() {
            "user" => None,
            _ => Some(Tone::Info),
        };
        avatars.push(
            Avatar {
                source,
                size: AvatarSize::Sm,
                shape: AvatarShape::Circle,
                status: None,
                tone,
            }
            .into_component(format!("share-av-{i}"))
            .expect("Avatar encode"),
        );
    }
    if !avatars.is_empty() {
        children.push(
            AvatarGroup {
                avatars,
                max_visible: VISIBLE_RECIPIENTS as _,
                overlap: AvatarOverlap::Loose,
                size: AvatarSize::Sm,
            }
            .into_component("share-avgroup")
            .expect("AvatarGroup encode"),
        );
        if remaining > 0 {
            children.push(text_c(
                "share-others",
                lit(format!("+{remaining}")),
                TextStyle::BodySmStrong,
                None,
            ));
        }
    }

    let mut btn = Button {
        variant: ButtonVariant::Secondary,
        tone: Tone::Primary,
        label: t("notes.share.open"),
        icon_leading: Some(crate::ui::icon(IconName::Share)),
        icon_trailing: None,
        size: ButtonSize::Sm,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Default,
        icon_position: None,
    }
    .into_component("btn-share-open")
    .expect("Button encode");
    btn.handlers = Some(crate::ui::on(
        EventKind::Click,
        open_handler(note_id, "note"),
    ));
    children.push(crate::ui::tested(btn, "btn-share-open"));

    Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::End,
        children,
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component("share-pill")
    .expect("Cluster encode")
}

#[cfg(feature = "client")]
fn recipient_value(entry: Recipient) -> Value {
    Value::Map(vec![
        (text("kind"), text(&entry.grant.kind)),
        (text("id"), text(&entry.grant.id)),
        (text("access"), text(&entry.grant.access)),
        (text("name"), text(&entry.name)),
        (text("description"), text(&entry.description)),
    ])
}

#[cfg(feature = "client")]
fn current(cx: &ClientCx, request: &str) -> bool {
    cx.state_read::<String>(REQUEST).ok().as_deref() == Some(request)
}

#[cfg(feature = "client")]
fn clear(cx: &ClientCx) -> Result<(), ClientError> {
    cx.state_write(&[
        set_op(REQUEST, Value::Null),
        set_op(DIALOG, Value::Null),
        set_op(MATCHES, Value::Null),
    ])
}

#[cfg(feature = "client")]
pub(crate) fn access_changed(cx: &ClientCx) -> Result<(), ClientError> {
    // A project may exist only in the picker's unsaved draft. Drop the
    // request as well so late directory pages cannot reopen the dialog.
    if cx.state_read::<String>(REQUEST).is_ok() {
        clear(cx)?;
    }
    Ok(())
}

#[cfg(feature = "client")]
fn target(cx: &ClientCx) -> Result<Target, ClientError> {
    Ok(Target {
        kind: cx.state_read(&format!("{DIALOG}.target"))?,
        id: cx.state_read(&format!("{DIALOG}.targetId"))?,
    })
}

#[cfg(feature = "client")]
async fn suggest(
    cx: &ClientCx,
    request: &str,
    target: Target,
    query: &str,
) -> Result<(), ClientError> {
    let items =
        if (query.is_empty() && target.kind != "link") || query.chars().count() > MAX_QUERY_CHARS {
            Vec::new()
        } else {
            let access = access_stamp(cx)?;
            let reply = share_find((target, query.to_owned())).await;
            if !current(cx, request) || access_stamp(cx)? != access {
                return Ok(());
            }
            let denied = matches!(&reply, Ok(Err(_)) | Err(ServerError::Rejected(_)));
            let Some(items) = read_reply(cx, reply)? else {
                if denied {
                    return clear(cx);
                }
                return cx.state_write(&[set_op(MATCHES, Value::Null)]);
            };
            items.into_iter().map(recipient_value).collect()
        };
    cx.state_write(&[set_op(
        MATCHES,
        Value::Map(vec![
            (text("requestId"), text(request)),
            (text("query"), text(query)),
            (text("items"), Value::Array(items)),
        ]),
    )])
}

#[cfg(feature = "client")]
pub(crate) async fn open(cx: &ClientCx, kind: &str, id: &str) -> Result<(), ClientError> {
    let access = access_stamp(cx)?;
    let target = Target {
        kind: kind.into(),
        id: id.into(),
    };
    let request = format!("{}-{}", cx.now_ms(), cx.segment_id());
    cx.state_write(&[
        set_op(REQUEST, text(&request)),
        set_op(DIALOG, Value::Null),
        set_op(MATCHES, Value::Null),
    ])?;
    let mut offset = 0;
    let mut revision = String::new();
    let mut direct = Vec::new();
    let mut inherited = Vec::new();
    let model = loop {
        let reply = share_read((target.clone(), offset)).await;
        if !current(cx, &request) {
            return Ok(());
        }
        if access_stamp(cx)? != access {
            return clear(cx);
        }
        if kind != "folder" && cx.state_read::<String>(UI_ACTIVE_TAB).ok().as_deref() != Some(id) {
            return clear(cx);
        }
        let Some(page) = read_reply(cx, reply)? else {
            return clear(cx);
        };
        if offset != 0 && revision != page.revision {
            clear(cx)?;
            return notice(cx, "notes.errors.share_changed");
        }
        revision = page.revision;
        for entry in page.entries {
            if entry.inherited {
                inherited.push(recipient_value(entry));
            } else {
                direct.push(recipient_value(entry));
            }
        }
        if let Some(next) = page.next {
            if next <= offset {
                clear(cx)?;
                return notice(cx, INVALID);
            }
            offset = next;
            continue;
        }
        break Value::Map(vec![
            (text("requestId"), text(&request)),
            (text("target"), text(kind)),
            (text("targetId"), text(id)),
            (
                text("mode"),
                text(if kind == "link" { "link" } else { "share" }),
            ),
            (text("folder"), Value::Bool(kind == "folder")),
            (
                text("itemId"),
                if kind == "note" {
                    text(id)
                } else {
                    Value::Null
                },
            ),
            (text("title"), text(&page.title)),
            (text("revision"), text(&revision)),
            (text("canOrg"), Value::Bool(page.can_org)),
            (text("canProjects"), Value::Bool(page.can_projects)),
            (text("reconfirm"), Value::Bool(page.reconfirm)),
            (text("busy"), Value::Bool(false)),
            (text("direct"), Value::Array(direct)),
            (text("inherited"), Value::Array(inherited)),
        ]);
    };
    cx.state_write(&[set_op(DIALOG, model)])?;
    if kind == "link" {
        suggest(cx, &request, target, "").await?;
    }
    Ok(())
}

#[client(lane = "latest")]
async fn share_open(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    open(cx, required(ev.param("kind"))?, required(ev.param("id"))?).await
}

#[client(lane = "latest")]
async fn share_query(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let request = required(field(&ev.detail, "requestId"))?;
    if !current(cx, request) {
        return Ok(());
    }
    suggest(
        cx,
        request,
        target(cx)?,
        required(field(&ev.detail, "query"))?,
    )
    .await
}

#[client]
async fn drop_project(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let Some((note, project)) = dropped_note(cx, &ev)? else {
        return notice(cx, INVALID);
    };
    let current = string(field(&note, "project_id")).unwrap_or_default();
    if current == project {
        return Ok(());
    }
    let Some(destination) = cx.collection_item(PROJECTS, &project, &["archived"])? else {
        return notice(cx, "notes.errors.share_project");
    };
    if field(&destination, "archived") != Some(&Value::Bool(false)) {
        return notice(cx, "notes.errors.share_project");
    }
    change_project(cx, required(field(&note, "id"))?, current, Some(project)).await?;
    Ok(())
}

#[cfg(feature = "client")]
pub(crate) async fn unlink(cx: &ClientCx, id: &str) -> Result<Option<()>, ClientError> {
    let Some(note) = cx.collection_item(COLLECTION_ID, id, &["project_id"])? else {
        notice(cx, INVALID)?;
        return Ok(None);
    };
    let current = string(field(&note, "project_id")).unwrap_or_default();
    change_project(cx, id, current, None).await
}

#[cfg(feature = "client")]
async fn change_project(
    cx: &ClientCx,
    id: &str,
    current: &str,
    project: Option<String>,
) -> Result<Option<()>, ClientError> {
    let change = Change {
        target: Target {
            kind: "link".into(),
            id: id.into(),
        },
        entries: project
            .into_iter()
            .map(|id| Grant {
                kind: "project".into(),
                id,
                access: "read".into(),
            })
            .collect(),
        request: format!("{}-{}", cx.now_ms(), cx.segment_id()),
        revision: current.to_owned(),
        active: None,
    };
    let outcome = mutate(cx, "share_write", change, share_write).await?;
    if let Some(Some(key)) = &outcome {
        notice(cx, key)?;
    }
    Ok(outcome.map(|_| ()))
}

#[client]
async fn share_submit(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let request = required(field(&ev.detail, "requestId"))?;
    let busy = format!("{DIALOG}.busy");
    if !current(cx, request) || cx.state_read::<bool>(&busy)? {
        return Ok(());
    }
    let Some(Value::Array(rows)) = field(&ev.detail, "entries") else {
        return notice(cx, INVALID);
    };
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        entries.push(Grant {
            kind: required(field(row, "kind"))?.into(),
            id: required(field(row, "id"))?.into(),
            access: required(field(row, "access"))?.into(),
        });
    }
    let target = target(cx)?;
    let change = Change {
        target: target.clone(),
        entries,
        request: request.into(),
        revision: cx.state_read(&format!("{DIALOG}.revision"))?,
        active: cx
            .state_read::<String>(UI_ACTIVE_TAB)
            .ok()
            .filter(|id| valid_note_id(id)),
    };
    cx.state_write(&[set_op(&busy, Value::Bool(true))])?;
    let outcome = mutate(cx, "share_write", change, share_write).await;
    if !current(cx, request) {
        return Ok(());
    }
    match outcome {
        Ok(Some(None)) => clear(cx),
        Ok(Some(Some(key))) => {
            clear(cx)?;
            notice(cx, &key)?;
            if matches!(
                key.as_str(),
                "notes.errors.share_changed" | "notes.errors.share_project"
            ) {
                open(cx, &target.kind, &target.id).await?;
            }
            Ok(())
        }
        failed => {
            cx.state_write(&[set_op(&busy, Value::Bool(false))])?;
            failed.map(|_| ())
        }
    }
}

#[client]
async fn share_close(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    if current(cx, required(field(&ev.detail, "requestId"))?) {
        clear(cx)?;
    }
    Ok(())
}
