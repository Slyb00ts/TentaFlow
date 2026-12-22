// ============ File: dialog.rs - Local Notes dialogs populated from panel data ============
use crate::{
    rpc,
    widgets::{local, *},
};
use tentaflow_addon_sdk::ui_v1::{self as ui, *};
#[cfg(feature = "client")]
use {crate::browser::*, tentaflow_addon_sdk::prelude::*};

/// What a dialog does when submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DialogOp {
    FolderNew,
    FolderRename,
    FolderMove,
    FolderDelete,
    TagRename,
    TagDelete,
    NoteMove,
    NoteUnlink,
    NoteTrash,
}

impl DialogOp {
    fn id(self) -> &'static str {
        match self {
            DialogOp::FolderNew => "folder_new",
            DialogOp::FolderRename => "folder_rename",
            DialogOp::FolderMove => "folder_move",
            DialogOp::FolderDelete => "folder_delete",
            DialogOp::TagRename => "tag_rename",
            DialogOp::TagDelete => "tag_delete",
            DialogOp::NoteMove => "note_move",
            DialogOp::NoteUnlink => "note_unlink",
            DialogOp::NoteTrash => "note_trash",
        }
    }

    fn destructive(self) -> bool {
        matches!(
            self,
            DialogOp::FolderDelete | DialogOp::TagDelete | DialogOp::NoteTrash
        )
    }

    fn submit_key(self) -> &'static str {
        match self {
            DialogOp::NoteTrash => "notes.trash.move",
            DialogOp::NoteUnlink => "notes.share.unlink",
            op if op.destructive() => "notes.dialog.delete",
            _ => "notes.dialog.save",
        }
    }
}

pub(crate) struct DialogSpec {
    pub(crate) op: DialogOp,
    /// Folder id / tag the dialog acts on ("" for a root folder).
    pub(crate) target: String,
    pub(crate) title_key: &'static str,
    pub(crate) message: Option<BindRef>,
    pub(crate) text: Option<String>,
    /// A move: what a folder offered as its destination must meet.
    pub(crate) destinations: Option<Vec<QueryCondition>>,
}

/// Height of a destination row and of the list showing them.
const DEST_ROW_PX: u32 = 32;
const DEST_LIST_PX: u32 = 7 * DEST_ROW_PX;

/// Destination of a move: the choice by its path, the root, and the folders
/// of the panel's collection narrowed by a typed text. The browser draws the
/// rows it shows; a control with one option per folder would be built here,
/// and a few hundred folders run this module out of fuel.
fn folder_picker(conditions: Vec<QueryCondition>) -> Vec<Component> {
    let chosen = match_ref(
        bound(UI_DLG_TARGET),
        vec![(text(ROOT_TARGET), t("notes.folders.root"))],
        collection_field(FOLDERS, UI_DLG_TARGET, "title"),
    );
    let label = text_c(
        "ws-dlg-dest-label",
        t("notes.dialog.target"),
        TextStyle::Caption,
        Some(Tone::Muted),
    );
    let chosen = tested(
        text_c("ws-dlg-target", chosen, TextStyle::BodyStrong, None),
        "ws-dlg-target",
    );
    let root = button(
        "ws-dlg-root",
        t("notes.folders.root"),
        ButtonVariant::Secondary,
        Tone::Neutral,
        None,
        local(LocalAction::SetState {
            path: state_path(UI_DLG_TARGET),
            value: text(ROOT_TARGET),
        }),
    );
    let mut filter = SearchBox {
        bind_path: state_path(UI_DLG_TEXT),
        placeholder: t("notes.workspace.filter"),
        debounce_ms: 0,
        variant: SearchVariant::Default,
        shortcut_hint: None,
        on_search_action_id: None,
        lane: None,
        size: Some(InputSize::Sm),
        icon: Some(IconName::Filter),
    }
    .into_component("ws-dlg-filter")
    .expect("SearchBox encode");
    filter.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_DLG_TEXT),
    });
    let empty = EmptyState {
        icon: icon(IconName::Folder),
        heading: t("notes.folders.empty"),
        message: None,
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Compact,
    }
    .into_component("ws-dlg-folders-empty")
    .expect("EmptyState encode");
    let list = List {
        items_path: state_path(""),
        item_template_id: TPL_DLG_FOLDER.into(),
        divider: false,
        density: Density::Compact,
        virtualize: true,
        empty_state: Some(empty),
        max_visible: None,
        collection_id: Some(FOLDERS.into()),
        query: Some(CollectionQuery {
            conditions,
            sort: vec![QuerySortKey {
                field: "title".into(),
                direction: SortDirection::Asc,
            }],
            text_fields: vec!["title".into()],
            text: Some(bound(UI_DLG_TEXT)),
            sort_presets: Vec::new(),
            sort_preset_path: None,
        }),
        row_height_px: Some(DEST_ROW_PX),
        selected_path: Some(state_path(UI_DLG_TARGET)),
        orientation: None,
    }
    .into_component("ws-dlg-folders")
    .expect("List encode");
    let list = with_a11y(tested(list, "ws-dlg-folders"), "notes.folders.title");
    let mut viewport = column_box(vec![list], ui::Spacing::Zero);
    viewport.style = Some(BoxStyle::new().height(DimensionToken::Px {
        value: DEST_LIST_PX,
    }));
    let root = shown_when(
        root,
        match_ref(
            bound(UI_DLG_TARGET),
            vec![(text(ROOT_TARGET), lit_value(ui::Value::Bool(false)))],
            lit_value(ui::Value::Bool(true)),
        ),
    );
    vec![
        row("ws-dlg-dest", vec![label, chosen, root]),
        with_a11y(tested(filter, "ws-dlg-filter"), "notes.workspace.filter"),
        viewport
            .into_component("ws-dlg-folders-viewport")
            .expect("Box encode"),
    ]
}

pub(crate) fn text_input(
    id: &str,
    path: &str,
    key: &str,
    limit: usize,
    labelled: bool,
) -> Component {
    let mut input = Input {
        r#type: InputType::Text,
        bind_path: state_path(path),
        placeholder: Some(t(key)),
        label: labelled.then(|| t(key)),
        hint: None,
        leading_icon: None,
        trailing_icon: None,
        prefix: None,
        suffix: None,
        validators: Vec::new(),
        max_length: Some(limit as u16),
        min_length: None,
        pattern: None,
        autocomplete: None,
        input_mode: None,
        disabled: None,
        readonly: None,
        error: None,
        size: InputSize::Md,
        variant: Some(InputVariant::Outlined),
    }
    .into_component(id)
    .expect("Input encode");
    input.bind = Some(BindSpec::TwoWay {
        path: state_path(path),
    });
    with_a11y(tested(input, id), key)
}

pub(crate) fn cancel_button() -> Component {
    button(
        "ws-dlg-cancel",
        t("notes.dialog.cancel"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        None,
        local(LocalAction::HideModal {
            slot_id: SLOT_DIALOG.into(),
        }),
    )
}

pub(crate) fn error_message() -> Component {
    with_visible_bound(
        tested(
            text_c(
                "ws-dlg-error",
                bound(UI_DLG_ERROR),
                TextStyle::Caption,
                Some(Tone::Critical),
            ),
            "ws-dlg-error",
        ),
        UI_DLG_ERROR_SHOWN,
    )
}

pub(crate) fn dialog_fragment(spec: &DialogSpec, token: &str) -> Component {
    let mut children = Vec::new();
    if let Some(m) = &spec.message {
        children.push(text_c("ws-dlg-message", m.clone(), TextStyle::Body, None));
    }
    if spec.text.is_some() {
        children.push(text_input(
            "ws-dlg-input",
            UI_DLG_TEXT,
            "notes.dialog.name",
            NAME_MAX_CHARS,
            false,
        ));
    }
    if let Some(conditions) = &spec.destinations {
        children.extend(folder_picker(conditions.clone()));
    }
    let mut submit_handler = rpc::SUBMIT.handler(
        CborMap(vec![
            ("op".into(), text(spec.op.id())),
            ("target".into(), text(&spec.target)),
            ("dialog".into(), text(token)),
        ]),
        [UI_DLG_TEXT, UI_DLG_TARGET].map(state_path).to_vec(),
    );
    if spec.op == DialogOp::FolderNew && !spec.target.is_empty() {
        // The tree draws a folder's children only while it is expanded, and
        // a folder that had none has no expanded state to keep: without this
        // the new subfolder arrives under a collapsed parent and stays out
        // of sight. Expanded ids live under `__ui`, so the click writes it.
        submit_handler = sequence(vec![
            local(LocalAction::ListAdd {
                path: state_path(UI_TREE_EXPANDED),
                value: lit(&spec.target),
                max_len: tentaflow_sdk_spec::protocol::ui::handler::LIST_MAX_LEN,
                select_path: None,
            }),
            submit_handler,
        ]);
    }
    let submit = button(
        "ws-dlg-submit",
        t(spec.op.submit_key()),
        if spec.op.destructive() {
            ButtonVariant::Destructive
        } else {
            ButtonVariant::Primary
        },
        if spec.op.destructive() {
            Tone::Critical
        } else {
            Tone::Primary
        },
        None,
        submit_handler,
    );
    let cancel = cancel_button();
    children.push(error_message());
    let actions = Cluster {
        gap: ui::Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::End,
        children: vec![cancel, submit],
        wrap: Some(true),
        overflow_indicator: None,
    };
    children.push(
        actions
            .into_component("ws-dlg-actions")
            .expect("Cluster encode"),
    );
    with_a11y(
        tested(column("ws-dlg", children, ui::Spacing::Md), "ws-dlg"),
        spec.title_key,
    )
}

#[cfg(feature = "client")]
pub(crate) fn begin(cx: &ClientCx, title_key: &str) -> Result<String, ClientError> {
    let mut nonce = [0; 8];
    cx.random_bytes(&mut nonce)?;
    let token = hex::encode(nonce);
    cx.state_write(&[
        set_op(UI_DIALOG, text(&token)),
        set_op(UI_DLG_ERROR, text("")),
        set_op(UI_DLG_ERROR_SHOWN, Value::Bool(false)),
        set_op(
            UI_DLG_TITLE,
            text(&cx.i18n(title_key, &CborMap::default())?),
        ),
    ])?;
    Ok(token)
}

#[cfg(feature = "client")]
fn open_dialog(cx: &ClientCx, spec: DialogSpec, destination: &str) -> Result<(), ClientError> {
    let token = begin(cx, spec.title_key)?;
    cx.state_write(&[
        set_op(UI_DLG_TEXT, text(spec.text.as_deref().unwrap_or(""))),
        set_op(UI_DLG_TARGET, text(destination)),
    ])?;
    cx.render_slot(SLOT_DIALOG, dialog_fragment(&spec, &token))?;
    cx.run_local(&local(LocalAction::ShowModal {
        slot_id: SLOT_DIALOG.into(),
    }))?;
    if spec.text.is_some() {
        cx.render(&UiPayload::Command(Command::Focus {
            component_id: "ws-dlg-input".into(),
        }))?;
    }
    Ok(())
}

/// What a destination of `folder` must meet: neither the folder nor anything
/// under it. A folder past the collection's cap has no record to tell that
/// by; the server refuses a move into the own subtree whatever was offered.
#[cfg(feature = "client")]
fn outside(cx: &ClientCx, folder: &str) -> Result<Vec<QueryCondition>, ClientError> {
    // A folder's subtree can span thousands of ids. Read only the
    // level and the matching lineage field in the same WASM segment.
    let found = cx.collection_item(FOLDERS, folder, &["level"])?;
    let Some(Value::U64(level)) = found.as_ref().and_then(|item| field(item, "level")) else {
        return Ok(Vec::new());
    };
    let name = level_field(*level);
    let place = cx
        .collection_item(FOLDERS, folder, &[&name])?
        .and_then(|item| field(&item, &name).cloned())
        .map(|mark| (name, mark));
    Ok(place
        .map(|(field, mark)| QueryCondition {
            field,
            op: QueryOp::Ne,
            value: lit_value(mark),
        })
        .into_iter()
        .collect())
}

#[cfg(feature = "client")]
pub(crate) fn folder(cx: &ClientCx, ev: &EventDetail) -> Result<(), ClientError> {
    if string(ev.param("id")) == Some("new_root") {
        return open_dialog(
            cx,
            DialogSpec {
                op: DialogOp::FolderNew,
                target: String::new(),
                title_key: "notes.folders.new_root",
                message: None,
                text: Some(String::new()),
                destinations: None,
            },
            ROOT_TARGET,
        );
    }
    let item = required(field(&ev.detail, "id"))?;
    let folder = required(field(&ev.detail, "node_id"))?;
    let Some(name) = string(field(&ev.detail, "node_label")) else {
        return notice(cx, "notes.folders.none_selected");
    };
    let spec = match item {
        "new_child" => DialogSpec {
            op: DialogOp::FolderNew,
            target: folder.to_string(),
            title_key: "notes.folders.new_child",
            message: Some(t_with(
                "notes.folders.new_child_in",
                vec![("name", lit(name))],
            )),
            text: Some(String::new()),
            destinations: None,
        },
        "rename" => DialogSpec {
            op: DialogOp::FolderRename,
            target: folder.to_string(),
            title_key: "notes.folders.rename",
            message: None,
            text: Some(name.to_owned()),
            destinations: None,
        },
        "move" => DialogSpec {
            op: DialogOp::FolderMove,
            target: folder.to_string(),
            title_key: "notes.folders.move",
            message: Some(t_with("notes.folders.move_what", vec![("name", lit(name))])),
            text: None,
            destinations: Some(outside(cx, folder)?),
        },
        "delete" => DialogSpec {
            op: DialogOp::FolderDelete,
            target: folder.to_string(),
            title_key: "notes.folders.delete",
            message: Some(t_with(
                "notes.folders.delete_confirm",
                vec![("name", lit(name))],
            )),
            text: None,
            destinations: None,
        },
        _ => return notice(cx, INVALID),
    };
    open_dialog(cx, spec, ROOT_TARGET)
}

/// Tag menu: rename (or merge into an existing tag) and delete.
#[cfg(feature = "client")]
pub(crate) fn tag(cx: &ClientCx, ev: &EventDetail) -> Result<(), ClientError> {
    let item = required(field(&ev.detail, "id"))?;
    let Some(tag) = string(ev.state(UI_TAG)).filter(|s| !s.is_empty()) else {
        return notice(cx, "notes.tags.none_selected");
    };
    let spec = match item {
        "rename" => DialogSpec {
            op: DialogOp::TagRename,
            target: tag.to_string(),
            title_key: "notes.tags.rename",
            message: Some(t("notes.tags.rename_hint")),
            text: Some(tag.to_string()),
            destinations: None,
        },
        "delete" => DialogSpec {
            op: DialogOp::TagDelete,
            target: tag.to_string(),
            title_key: "notes.tags.delete",
            message: Some(t_with("notes.tags.delete_confirm", vec![("tag", lit(tag))])),
            text: None,
            destinations: None,
        },
        _ => return notice(cx, INVALID),
    };
    open_dialog(cx, spec, ROOT_TARGET)
}

/// The move dialog of a note now in `folder`.
#[cfg(feature = "client")]
pub(crate) fn note_move(cx: &ClientCx, note_id: &str, folder: &str) -> Result<(), ClientError> {
    let spec = DialogSpec {
        op: DialogOp::NoteMove,
        target: note_id.to_string(),
        title_key: "notes.meta.move",
        message: None,
        text: None,
        destinations: Some(Vec::new()),
    };
    open_dialog(cx, spec, folder)
}

/// The note's "⋯" menu: the dialog of the chosen item.
#[cfg(feature = "client")]
pub(crate) fn note(cx: &ClientCx, ev: &EventDetail) -> Result<(), ClientError> {
    let note_id = active_id(ev)?;
    let spec = match string(field(&ev.detail, "id")) {
        Some("move") => return note_move(cx, &note_id, required(ev.param("folder"))?),
        Some("unlink") => DialogSpec {
            op: DialogOp::NoteUnlink,
            target: note_id.to_string(),
            title_key: "notes.share.unlink",
            message: Some(t("notes.share.unlink_confirmation")),
            text: None,
            destinations: None,
        },
        Some("trash") => DialogSpec {
            op: DialogOp::NoteTrash,
            target: note_id.to_string(),
            title_key: "notes.trash.move_confirm_title",
            message: Some(t("notes.trash.move_confirm_message")),
            text: None,
            destinations: None,
        },
        _ => return notice(cx, INVALID),
    };
    open_dialog(cx, spec, ROOT_TARGET)
}
