// =============================================================================
// File: addons/notes/src/ui_workspace.rs
// Purpose: the Notes workspace (mockups n01/n09): the panel shell (sidebar
//          with views, folders, tags and the note list over the `notes`
//          collection; note tabs, Search and Graph tabs; the work area and
//          the context panel), the palette, the shortcuts, the editor slot
//          (a collaborative RichEditor bound to the note's room; the text
//          never passes through the addon), drafts, wiki-links and palette.
//          Client events and server functions share their contract in rpc.rs.
// Example: ui_workspace::send_shell(&drafts::reserve(&ctx)?);
// =============================================================================

use crate::errors::NotesError;
use crate::rpc;
use crate::split::{self, workspace as panes};
use crate::widgets::*;
use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{
    self as ui, bound, collection_count, collection_field, lit, lit_value, match_ref, state_path,
};
use tentaflow_addon_sdk::ui_v1::{
    Accessibility, BadgeVariant, BindRef, BindSpec, BoxStyle, Button, ButtonSize, ButtonVariant,
    CachePolicy, Callout, Chip, ChipVariant, CollectionDecl, CollectionDerive, CollectionQuery,
    Command, Component, Density, DimensionToken, EmptyState, EmptyStateVariant, EventKind, Handler,
    HandlerMap, IconButton, IconName, InlineBadge, InputSize, List, ListOrientation, LocalAction,
    Markdown, MarkdownFeature, MenuButton, MenuItem, MenuPlacement, Modal, ModalSize,
    PaletteBackend, PaletteCommand, PaletteDecl, PaletteSource, PanelShell, PersistField,
    PersistShape, QueryCondition, QueryOp, QuerySortKey, QuerySortPreset, SearchBox, SearchVariant,
    ShortcutDecl, Sidebar, SidebarItem, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility,
    SortDirection, Split, SplitDivider, SplitOrientation, SplitSize, StateCondition, StatePatch,
    TemplateDecl, TextStyle, Tone, Tree, TreeVariant, UiDecl, UiPayload, Value as CborValue,
    ValueFormat,
};

use tentaflow_addon_sdk::{collab_open, CollabAccess};

use crate::db::{self, NoteDetail, UserCtx};
use crate::jobs::{self, Job};
use crate::ui::{
    active_tab, add_tab, backend_handler, button, column, delete_state, desktop_only, entry, fail,
    follow_active, glyph, icon, in_zone, lit_bool, local, on, open_note_handler, open_note_literal,
    pane_visible, param_str, phone_only, responsive_row, row, scope_badge, send_command,
    send_state_patch, sequence, set_from, set_op, set_state, shown_when, t, t_with, tested, text_c,
    tr, with_a11y, with_visible_bound, zone, PhoneZone, TabRecord, TAB_DRAFT, TAB_GRAPH, TAB_NOTE,
    TAB_SEARCH, UI_ACTIVE_TAB, UI_LIST_SELECTED, UI_PH, UI_TABS,
};

// =============================================================================
// Slots, templates, state paths
// =============================================================================

const SLOT_SIDE: &str = "ws-side";
const SLOT_MAIN: &str = "ws-main";
const SLOT_STAGE: &str = "ws-stage";
const SLOT_EDITOR: &str = "ws-editor";
const SLOT_LEFT: &str = "ws-doc-left";
const SLOT_RIGHT: &str = "ws-doc-right";
/// Right of the note's title: the pin.
const SLOT_ED_ASIDE: &str = "ws-ed-aside";
const SLOT_ED_ASIDE_RIGHT: &str = "ws-ed-aside-right";
const TPL_TAB: &str = "ws-tab";
const TPL_NOTE_ROW: &str = "ws-note-row";
const TPL_TAG_ROW: &str = "ws-tag-row";
const TPL_PROJECT_ROW: &str = "ws-project-row";
const TPL_FTS_ROW: &str = "ws-fts-row";
const TPL_SCOPE_FOLDER: &str = "ws-ph-folder";

const TAGS_COLLECTION: &str = "tags";
const MAX_TAG_ROWS: u32 = 200;
const NOTES_MAX: u32 = 10_000;
/// Height of a note-list row: a title line and two preview lines.
const NOTE_ROW_PX: u32 = 76;

// Browser-only paths.
const UI_SIDE_OPEN: &str = "__ui.side_open";
const UI_SIDE_WIDTH: &str = "__ui.side_width";
const UI_CTX_WIDTH: &str = "__ui.ctx_width";
/// Sidebar layout: the note list beside the navigation instead of under it.
/// A boolean, because a Show binding tests truthiness only.
const UI_SIDE_BESIDE: &str = "__ui.side_beside";
/// A phone's list head shows the views, folders and tags while set.
const UI_PH_NAV: &str = "__ui.ph_nav";
/// Platform focus mode (the dashboard's own sidebar collapses with it).
const UI_FOCUS_MODE: &str = "__ui.__focus_mode";
/// The panel states focus mode hid, restored when it ends.
const UI_FOCUS_SIDE: &str = "__ui.focus_side";
const UI_FOCUS_CTX: &str = "__ui.focus_ctx";
const UI_SORT: &str = "__ui.sort";
const UI_FILTER_TEXT: &str = "__ui.filter_text";
/// The list's view: one map written by one step (`view` names it, the
/// flags filter the list; an absent flag switches its condition off).
const UI_Q_TRASHED: &str = "__ui.q.trashed";
const UI_Q_PINNED: &str = "__ui.q.pinned";
const UI_Q_MINE: &str = "__ui.q.mine";
const UI_Q_SHARED: &str = "__ui.q.shared";
const UI_V_ALL: &str = "__ui.q.all";
const UI_VIEW: &str = "__ui.q.view";
const VIEW_FOLDER: &str = "folder";
const VIEW_PROJECT: &str = "project";
const VIEW_TAG: &str = "tag";
const UI_SEARCH_FTS: &str = "__ui.search_fts";
const UI_FTS_PICK: &str = "__ui.fts_pick";
/// Id of the note a clicked wiki-link names, written by the editor.
const UI_LINK_TARGET: &str = "__ui.link_target";
/// The editor's view mode and save state, kept by the browser.
const UI_ED_MODE: &str = "__ui.ed_mode";
const UI_ED_STATUS: &str = "__ui.ed_status";
/// True while the editor's text has focus (written by the browser).
const UI_ED_FOCUS: &str = "__ui.ed_focus";
const UI_DICTATION_PROMPT: &str = "__ui.dictation_prompt";
/// Version of the open note picked in its history (per note: a version id
/// names one note's document only).
pub(crate) const UI_ED_VERSION: &str = "__ui.ed_version";
pub(crate) const UI_ED_ACCESS: &str = "__ui.ed_access";
const UI_NEW_SPENT: &str = "__ui.ws.new_spent";
const UI_TAB_CLOSING: &str = "__ui.tab_closing";

pub(crate) const SP_ED_HANDLES: &str = "ed.handles";
const SP_PALETTE_FTS: &str = "palette.fts";
const SP_JOB_RUNNING: &str = "jobs.running";
/// Completion action of the workspace jobs; Core alone calls it, so no
/// handler of the panel may name it.
pub(crate) const JOB_DONE: &str = "job_done";

const MAX_TITLE_CHARS: usize = 512;
const PALETTE_HITS: usize = 20;

fn cond(field: &str, op: QueryOp, value: BindRef) -> QueryCondition {
    QueryCondition {
        field: field.into(),
        op,
        value,
    }
}

fn not_trashed() -> QueryCondition {
    cond("trashed", QueryOp::Eq, lit_value(CborValue::Bool(false)))
}

fn sort_key(field: &str, direction: SortDirection) -> QuerySortKey {
    QuerySortKey {
        field: field.into(),
        direction,
    }
}

// =============================================================================
// Shell
// =============================================================================

fn static_slot(id: &str, semantics: SlotSemantics, fragment: Component) -> SlotDecl {
    SlotDecl {
        id: id.into(),
        semantics,
        default_state: SlotDefault::Static { fragment },
        cache_policy: CachePolicy::None,
        visibility: SlotVisibility::Always,
        max_payload_bytes: None,
        owner: None,
    }
}

fn filled_slot(id: &str, semantics: SlotSemantics, visibility: SlotVisibility) -> SlotDecl {
    SlotDecl {
        id: id.into(),
        semantics,
        default_state: SlotDefault::Empty,
        cache_policy: CachePolicy::None,
        visibility,
        max_payload_bytes: None,
        owner: None,
    }
}

fn modal_slot(id: &str) -> SlotDecl {
    filled_slot(id, SlotSemantics::Modal, SlotVisibility::Hidden)
}

fn split(
    id: &str,
    orientation: SplitOrientation,
    size: SplitSize,
    primary: &str,
    secondary: &str,
    min_primary: u32,
    size_path: Option<&str>,
) -> Component {
    tested(
        Split {
            orientation,
            primary_size: size,
            min_primary,
            max_primary: 1600,
            resizable: size_path.is_some(),
            primary_slot: primary.into(),
            secondary_slot: secondary.into(),
            collapse_below: Some(ui::Breakpoint::Xs),
            divider: Some(SplitDivider::Line),
            grow: Some(true),
            size_path: size_path.map(state_path),
        }
        .into_component(id)
        .expect("Split encode"),
        id,
    )
}

/// A column filling its parent's height, so only the scroll containers
/// inside it (the list, the editor, the context panel) scroll; `zone` makes
/// it one zone of the phone layout.
pub(crate) fn full_height_column(
    id: &str,
    children: Vec<Component>,
    zone: Option<&str>,
) -> Component {
    let mut style = BoxStyle::new();
    style.height = Some(DimensionToken::Full);
    ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children,
        style: Some(style),
        direction: Some(ui::FlexDirection::Column),
        gap: Some(ui::Spacing::Zero),
        align: Some(ui::FlexAlign::Stretch),
        justify: None,
        responsive: zone.map(in_zone),
        collapse_priority: None,
    }
    .into_component(id)
    .expect("Box encode")
}

/// The `__ui` paths the browser keeps across reloads, each with the only
/// shape it may store (spec D13): ids, fixed words, flags and pixel sizes,
/// never free text.
fn persisted_ui() -> Vec<(&'static str, PersistShape)> {
    let words = |values: &[&str]| PersistShape::Enum {
        values: values.iter().map(|v| (*v).to_string()).collect(),
    };
    let field = |key: &str, shape: PersistShape, optional: bool| PersistField {
        key: key.into(),
        shape,
        optional,
    };
    let tab_id = || PersistShape::OneOf {
        shapes: vec![PersistShape::Id, words(&[TAB_SEARCH, TAB_GRAPH])],
    };
    let px = || PersistShape::Record {
        fields: vec![
            field("kind", words(&["px"]), false),
            field("value", PersistShape::Int { min: 0, max: 10_000 }, false),
        ],
    };
    vec![
        (UI_SIDE_OPEN, PersistShape::Bool),
        (UI_CTX_OPEN, PersistShape::Bool),
        (UI_SIDE_WIDTH, px()),
        (UI_CTX_WIDTH, px()),
        (panes::WIDTH, px()),
        (UI_SIDE_BESIDE, PersistShape::Bool),
        (
            UI_TREE_EXPANDED,
            PersistShape::List {
                max_len: 256,
                element: Box::new(PersistShape::Id),
            },
        ),
        (UI_SORT, words(&["updated", "created", "title"])),
        (
            UI_TABS,
            PersistShape::Records {
                max_len: crate::ui::MAX_TABS as u16,
                fields: vec![
                    field("id", tab_id(), false),
                    field("kind", words(&[TAB_NOTE, TAB_DRAFT, TAB_SEARCH, TAB_GRAPH]), false),
                ],
            },
        ),
        (UI_ACTIVE_TAB, tab_id()),
        (UI_LIST_SELECTED, tab_id()),
        (UI_FOCUS_MODE, PersistShape::Bool),
        (UI_FOCUS_SIDE, PersistShape::Bool),
        (UI_FOCUS_CTX, PersistShape::Bool),
        (UI_ED_MODE, words(&["visual", "source", "reading"])),
        (UI_CTX_TAB, crate::ui_links::ctx_tab_shape()),
        (
            UI_PH,
            PersistShape::Record {
                fields: ["side", "main", "editor", "ctx"]
                    .into_iter()
                    .map(|k| field(k, PersistShape::Bool, true))
                    .collect(),
            },
        ),
    ]
}

/// The panel shell: everything a browser-only interaction touches is in it,
/// so views, filters, tabs, panes and panel toggles send nothing to Core.
/// `new_id` is the draft id "Nowa notatka" opens next, issued to this user
/// (`drafts::reserve`); empty when none could be issued.
fn shell(new_id: &str, stt: bool) -> PanelShell {
    let mut layout = full_height_column(
        "ws-root",
        vec![
            split(
                "ws-split",
                SplitOrientation::Horizontal,
                SplitSize::Px { value: 288 },
                SLOT_SIDE,
                SLOT_MAIN,
                200,
                Some(UI_SIDE_WIDTH),
            ),
            mode_bar(),
            dialog_modal(),
            crate::vault_rpc::modal(),
            crate::ui_share::modal(),
        ],
        None,
    );
    layout.handlers = Some(on(
        EventKind::Loaded,
        sequence(vec![
            rpc::SHOW_CTX.handler(
                ui::CborMap(vec![("loaded".into(), CborValue::Bool(true))]),
                Vec::new(),
            ),
            client_handler(rpc::WATCH_PANEL, &[]),
            client_handler(rpc::COMMIT_TAGS, &[]),
            rpc::SEARCH_WORDS.handler(
                ui::CborMap(vec![("loaded".into(), CborValue::Bool(true))]),
                vec![state_path(UI_FTS_QUERY)],
            ),
        ]),
    ));
    let mut initial_state = vec![
        entry(crate::folders::TREE_PATH, CborValue::Map(Vec::new())),
        entry(SP_ED_HANDLES, CborValue::Map(Vec::new())),
        entry(crate::ui::SP_STATUS_ON, CborValue::Bool(false)),
        entry(SP_ED_CREATED, CborValue::Map(Vec::new())),
        entry(SP_JOB_RUNNING, CborValue::Bool(false)),
        entry(SP_REFRESH, CborValue::Null),
        entry(SP_SEARCH_ACCESS, text("")),
        entry(SP_SEARCH_TEXT, text("")),
        entry(tentaflow_addon_sdk::COLLAB_STORE_REVISION, text("")),
    ];
    if !new_id.is_empty() {
        initial_state.push(entry(crate::ui::SP_NEW_ID, text(new_id)));
    }
    initial_state.extend(crate::ui_knowledge::initial_graph_state());
    initial_state.extend(crate::ui_share::initial_share_state());

    let ui_default = |path: &str, value: CborValue| entry(path, value);
    let persisted = persisted_ui();
    PanelShell {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: crate::ui::panel_epoch(),
        layout,
        // Parents first: a slot's container is created by the static
        // fragment of the slot before it.
        slots: vec![
            filled_slot_static_side(stt),
            static_slot(SLOT_MAIN, SlotSemantics::MainContent, main_fragment()),
            // Takes room only while a message is shown (`ui::show_status`).
            filled_slot(
                crate::ui::SLOT_STATUS,
                SlotSemantics::Custom,
                SlotVisibility::Conditional {
                    path: state_path(crate::ui::SP_STATUS_ON),
                },
            ),
            static_slot(SLOT_STAGE, SlotSemantics::MainContent, stage_fragment()),
            static_slot(
                SLOT_EDITOR,
                SlotSemantics::MainContent,
                tested(
                    full_height_column(
                        "ws-ed",
                        vec![split(
                            "ws-note-split",
                            SplitOrientation::Horizontal,
                            SplitSize::Percent { value: 50.0 },
                            SLOT_LEFT,
                            SLOT_RIGHT,
                            200,
                            Some(panes::WIDTH),
                        )],
                        Some("editor"),
                    ),
                    "ws-ed",
                ),
            ),
            static_slot(
                SLOT_LEFT,
                SlotSemantics::MainContent,
                editor_fragment(stt, false),
            ),
            SlotDecl {
                visibility: SlotVisibility::Conditional {
                    path: state_path(panes::ON),
                },
                ..static_slot(
                    SLOT_RIGHT,
                    SlotSemantics::MainContent,
                    editor_fragment(stt, true),
                )
            },
            SlotDecl {
                visibility: SlotVisibility::Conditional {
                    path: state_path(UI_CTX_OPEN),
                },
                ..static_slot(
                    crate::ui_links::SLOT_CTX,
                    SlotSemantics::SidePanel,
                    crate::ui_links::ctx_frame(),
                )
            },
            SlotDecl {
                owner: Some(ui::SlotOwner::Client),
                ..filled_slot(
                    SLOT_CTX_BODY,
                    SlotSemantics::TabPane,
                    SlotVisibility::Always,
                )
            },
            // The editor supplies these hosts inside its title bar.
            SlotDecl {
                owner: Some(ui::SlotOwner::Client),
                ..filled_slot(SLOT_ED_META, SlotSemantics::Custom, SlotVisibility::Always)
            },
            SlotDecl {
                owner: Some(ui::SlotOwner::Client),
                ..filled_slot(
                    split::SLOT_META,
                    SlotSemantics::Custom,
                    SlotVisibility::Always,
                )
            },
            static_slot(SLOT_ED_ASIDE, SlotSemantics::Custom, aside_fragment(false)),
            static_slot(
                SLOT_ED_ASIDE_RIGHT,
                SlotSemantics::Custom,
                aside_fragment(true),
            ),
            SlotDecl {
                owner: Some(ui::SlotOwner::Client),
                ..modal_slot(SLOT_DIALOG)
            },
            SlotDecl {
                default_state: SlotDefault::Static {
                    fragment: crate::vault_rpc::body(),
                },
                ..modal_slot(crate::vault_rpc::SLOT)
            },
        ],
        initial_state,
        // A Modal renders open. The panel starts with all dialogs closed.
        initial_commands: vec![
            Command::HideModal {
                slot_id: crate::vault_rpc::SLOT.into(),
            },
            Command::HideModal {
                slot_id: SLOT_DIALOG.into(),
            },
        ],
        ui: Some(UiDecl {
            defaults: vec![
                ui_default(UI_SIDE_OPEN, CborValue::Bool(true)),
                ui_default(UI_CTX_OPEN, CborValue::Bool(true)),
                ui_default(UI_GRAPH_PROJECTS, CborValue::Bool(false)),
                ui_default(UI_SIDE_BESIDE, CborValue::Bool(false)),
                ui_default(UI_FOCUS_MODE, CborValue::Bool(false)),
                ui_default(UI_TREE_EXPANDED, CborValue::Array(Vec::new())),
                ui_default(UI_SORT, text("updated")),
                ui_default(UI_TABS, CborValue::Array(Vec::new())),
                ui_default(UI_Q, view_value(VIEW_ALL)),
                ui_default(UI_FILTER_TEXT, text("")),
                ui_default(UI_SEARCH_FTS, CborValue::Bool(true)),
                ui_default(UI_SEARCH_SEM, CborValue::Bool(false)),
                ui_default(UI_FTS_QUERY, text("")),
                ui_default(UI_FTS_ITEMS, CborValue::Array(Vec::new())),
                ui_default(UI_ED_MODE, text("visual")),
                ui_default(panes::MODE, text("visual")),
                ui_default(split::OPEN, CborValue::Bool(false)),
                ui_default(split::PANES, split::value(None, None, false)),
                ui_default(UI_CTX_TAB, text(crate::ui_links::CTX_TAB_LINKS)),
                ui_default(UI_PH, PhoneZone::List.value()),
            ]
            .into_iter()
            .chain(crate::ui_search::defaults())
            .chain(crate::ui_share::defaults())
            .chain(crate::vault_rpc::defaults())
            .collect(),
            persist: persisted.iter().map(|(p, _)| state_path(p)).collect(),
            persist_shapes: persisted.into_iter().map(|(_, shape)| shape).collect(),
        }),
        templates: vec![
            TemplateDecl {
                id: TPL_TAB.into(),
                root: tab_template(),
            },
            TemplateDecl {
                id: TPL_NOTE_ROW.into(),
                root: note_row_template(),
            },
            TemplateDecl {
                id: TPL_PROJECT_ROW.into(),
                root: project_row_template(),
            },
            TemplateDecl {
                id: TPL_TAG_ROW.into(),
                root: tag_row_template(),
            },
            TemplateDecl {
                id: TPL_FTS_ROW.into(),
                root: fts_row_template(),
            },
            TemplateDecl {
                id: TPL_SCOPE_FOLDER.into(),
                root: scope_folder_template(),
            },
            TemplateDecl {
                id: TPL_DLG_FOLDER.into(),
                root: text_c(TPL_DLG_FOLDER, bound("__item.title"), TextStyle::Body, None),
            },
            TemplateDecl {
                id: crate::ui_links::TPL_IN_ROW.into(),
                root: crate::ui_links::in_row_template(),
            },
            TemplateDecl {
                id: crate::ui_links::TPL_OUT_ROW.into(),
                root: crate::ui_links::out_row_template(),
            },
        ],
        collections: vec![
            CollectionDecl {
                id: COLLECTION_ID.into(),
                max_items: NOTES_MAX,
                derive: None,
            },
            CollectionDecl {
                id: FOLDERS.into(),
                max_items: crate::folders::COLLECTION_MAX,
                derive: None,
            },
            CollectionDecl {
                id: PROJECTS.into(),
                max_items: ui::COLLECTION_MAX_ITEMS,
                derive: None,
            },
            CollectionDecl {
                id: TAGS_COLLECTION.into(),
                max_items: MAX_TAG_ROWS,
                derive: Some(CollectionDerive {
                    source: COLLECTION_ID.into(),
                    field: "tags".into(),
                    conditions: vec![not_trashed(), folder_filter(), project_filter()],
                }),
            },
        ],
        i18n: None,
        shortcuts: vec![
            ShortcutDecl {
                chord: "Mod+Backslash".into(),
                handler: local(LocalAction::Toggle {
                    path: state_path(UI_SIDE_OPEN),
                }),
                in_editable: false,
            },
            ShortcutDecl {
                chord: "Mod+Shift+Backslash".into(),
                handler: local(LocalAction::Toggle {
                    path: state_path(UI_CTX_OPEN),
                }),
                in_editable: false,
            },
            ShortcutDecl {
                chord: "Escape".into(),
                handler: local(LocalAction::Conditional {
                    when: StateCondition::IsTruthy {
                        path: state_path(UI_FOCUS_MODE),
                    },
                    then: Box::new(sequence(exit_focus_steps())),
                    else_branch: None,
                }),
                // Focus mode is mostly spent typing in the editor.
                in_editable: true,
            },
        ],
        palette: Some(palette()),
        client: None,
        client_unavailable: None,
    }
}

pub(crate) fn send_shell(new_id: &str) {
    crate::ui::send(UiPayload::PanelShell(shell(new_id, stt_ready())));
}

fn filled_slot_static_side(stt: bool) -> SlotDecl {
    SlotDecl {
        id: SLOT_SIDE.into(),
        semantics: SlotSemantics::SidePanel,
        default_state: SlotDefault::Static {
            fragment: sidebar_fragment(stt),
        },
        cache_policy: CachePolicy::None,
        visibility: SlotVisibility::Conditional {
            path: state_path(UI_SIDE_OPEN),
        },
        max_payload_bytes: None,
        owner: None,
    }
}

// =============================================================================
// Palette
// =============================================================================

fn palette() -> PaletteDecl {
    let command = |id: &str, key: &str, handler: Handler| PaletteCommand {
        id: id.into(),
        label: t(key),
        handler,
    };
    PaletteDecl {
        sources: vec![
            PaletteSource {
                id: "notes".into(),
                label: t("notes.palette.notes"),
                collection_id: COLLECTION_ID.into(),
                title_field: "title".into(),
                subtitle_field: Some("owner_name".into()),
                conditions: vec![not_trashed()],
                handler: open_note_handler(bound("__item.id")),
            },
            PaletteSource {
                id: "folders".into(),
                label: t("notes.palette.folders"),
                collection_id: FOLDERS.into(),
                title_field: "title".into(),
                subtitle_field: None,
                conditions: Vec::new(),
                handler: sequence(folder_scope_steps(Some(bound("__item.id")))),
            },
            PaletteSource {
                id: PROJECTS.into(),
                label: t("notes.projects.title"),
                collection_id: PROJECTS.into(),
                title_field: "name".into(),
                subtitle_field: None,
                conditions: Vec::new(),
                handler: sequence(project_scope_steps(Some(bound("__item.id")))),
            },
            PaletteSource {
                id: "tags".into(),
                label: t("notes.palette.tags"),
                collection_id: TAGS_COLLECTION.into(),
                title_field: "id".into(),
                subtitle_field: None,
                conditions: Vec::new(),
                handler: sequence(tag_scope_steps(Some(bound("__item.id")))),
            },
        ],
        commands: vec![
            command("new-note", "notes.palette.new_note", new_note_handler()),
            command("daily", "notes.templates.daily", note_tool("daily")),
            command("templates", "notes.templates.title", note_tool("templates")),
            command("vault", "notes.vault.title", note_tool("vault")),
            command("search", "notes.palette.search", search_tab_handler()),
            command("graph", "notes.palette.graph", graph_tab_handler()),
            command(
                "toggle-side",
                "notes.palette.toggle_side",
                local(LocalAction::Toggle {
                    path: state_path(UI_SIDE_OPEN),
                }),
            ),
            command(
                "toggle-ctx",
                "notes.palette.toggle_ctx",
                local(LocalAction::Toggle {
                    path: state_path(UI_CTX_OPEN),
                }),
            ),
            command(
                "focus-mode",
                "notes.palette.focus_mode",
                focus_toggle_handler(),
            ),
            command(
                "side-layout",
                "notes.palette.side_layout",
                local(LocalAction::Toggle {
                    path: state_path(UI_SIDE_BESIDE),
                }),
            ),
        ],
        backend: Some(PaletteBackend {
            label: t("notes.palette.fulltext"),
            action_id: "palette_fts".into(),
            results_path: state_path(SP_PALETTE_FTS),
            min_query_chars: 2,
            handler: open_note_handler(bound("__item.id")),
        }),
    }
}

// =============================================================================
// Shared handlers
// =============================================================================

/// "Nowa notatka": a tab under the pre-issued draft id; the note row is
/// written by its first save.
fn new_note_handler() -> Handler {
    create_handler(NewNote::Write)
}

fn note_tool(id: &str) -> Handler {
    crate::properties::TEMPLATE_MENU.handler(
        ui::CborMap(vec![("id".into(), text(id))]),
        vec![state_path(UI_FOLDER)],
    )
}

pub(crate) enum NewNote {
    Write,
    Dictate,
    Link(BindRef),
}

/// A link row can outlive its resolution. The collection learns of a
/// newly created target before the source note's links are indexed again.
pub(crate) fn link_creation_visible(title: BindRef) -> BindRef {
    let matches = collection_count(
        COLLECTION_ID,
        vec![not_trashed(), cond("title", QueryOp::Eq, title)],
    );
    match_ref(
        bound(UI_ED_CREATING),
        vec![(
            CborValue::Null,
            match_ref(
                matches,
                vec![(CborValue::U64(0), lit_bool(true))],
                lit_bool(false),
            ),
        )],
        lit_bool(false),
    )
}

/// Reserve locally before adding the tab. Both entry points must reject
/// another click until the server has published the next reservation.
pub(crate) fn create_handler(start: NewNote) -> Handler {
    let refresh = || backend_handler("new_id_refresh", Vec::new(), &[UI_NEW_SPENT]);
    let mut steps = vec![
        set_from(UI_NEW_SPENT, bound(crate::ui::SP_NEW_ID)),
        set_from(UI_ED_CREATING, bound(crate::ui::SP_NEW_ID)),
    ];
    if matches!(start, NewNote::Dictate) {
        steps.push(set_from(UI_DICTATION_PROMPT, bound(crate::ui::SP_NEW_ID)));
        steps.push(local(LocalAction::Conditional {
            when: StateCondition::IsTruthy {
                path: state_path(panes::NEW_RIGHT),
            },
            then: Box::new(set_state(panes::MODE, text("visual"))),
            else_branch: Some(Box::new(set_state(UI_ED_MODE, text("visual")))),
        }));
    } else {
        steps.push(delete_state(UI_DICTATION_PROMPT));
    }
    let (kind, extra) = if let NewNote::Link(title) = start {
        steps.push(set_from(crate::ui_links::UI_LINK_TITLE, title));
        (TAB_NOTE, crate::ui_links::UI_LINK_TITLE)
    } else {
        (TAB_DRAFT, UI_FOLDER)
    };
    steps.extend([
        add_tab(bound(crate::ui::SP_NEW_ID), kind),
        set_from(UI_LIST_SELECTED, bound(UI_ACTIVE_TAB)),
        zone(PhoneZone::Editor),
        backend_handler("new_note", Vec::new(), &[UI_ACTIVE_TAB, extra, UI_TABS]),
    ]);
    local(LocalAction::Conditional {
        when: StateCondition::IsFalsy {
            path: state_path(crate::ui::SP_NEW_ID),
        },
        then: Box::new(refresh()),
        else_branch: Some(Box::new(local(LocalAction::Conditional {
            when: StateCondition::EqualsPath {
                path: state_path(UI_NEW_SPENT),
                other: state_path(crate::ui::SP_NEW_ID),
            },
            then: Box::new(refresh()),
            else_branch: Some(Box::new(sequence(steps))),
        }))),
    })
}

/// Focus mode hides both panels and the tab bar; the panel states it found
/// are kept and put back on exit. All three persist, so a reload in focus
/// mode stays in it and Escape still restores the panels.
fn enter_focus_steps() -> Vec<Handler> {
    vec![
        set_from(UI_FOCUS_SIDE, bound(UI_SIDE_OPEN)),
        set_from(UI_FOCUS_CTX, bound(UI_CTX_OPEN)),
        set_state(UI_SIDE_OPEN, CborValue::Bool(false)),
        set_state(UI_CTX_OPEN, CborValue::Bool(false)),
        set_state(UI_FOCUS_MODE, CborValue::Bool(true)),
    ]
}

fn exit_focus_steps() -> Vec<Handler> {
    vec![
        set_from(UI_SIDE_OPEN, bound(UI_FOCUS_SIDE)),
        set_from(UI_CTX_OPEN, bound(UI_FOCUS_CTX)),
        set_state(UI_FOCUS_MODE, CborValue::Bool(false)),
    ]
}

fn focus_toggle_handler() -> Handler {
    local(LocalAction::Conditional {
        when: StateCondition::IsTruthy {
            path: state_path(UI_FOCUS_MODE),
        },
        then: Box::new(sequence(exit_focus_steps())),
        else_branch: Some(Box::new(sequence(enter_focus_steps()))),
    })
}

fn search_tab_steps() -> Vec<Handler> {
    vec![
        add_tab(lit(TAB_SEARCH), TAB_SEARCH),
        follow_active(),
        zone(PhoneZone::Work),
    ]
}

fn search_tab_handler() -> Handler {
    sequence(search_tab_steps())
}

/// N01 "Szukaj lub przejdź do...": the query typed at the top of the notes
/// column runs as a word search in the Search tab, where a hit opens its
/// note. It shares the Search tab's query, so the two fields agree.
fn go_to_box() -> Component {
    let mut field = SearchBox {
        bind_path: state_path(UI_FTS_QUERY),
        placeholder: t("notes.workspace.go_to"),
        debounce_ms: 250,
        variant: SearchVariant::Subtle,
        shortcut_hint: Some("Mod+K".into()),
        on_search_action_id: None,
        lane: None,
        size: Some(InputSize::Sm),
        icon: None,
    }
    .into_component("ws-go-to")
    .expect("SearchBox encode");
    field.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_FTS_QUERY),
    });
    // `change` comes with Enter (and leaving a changed field), never per key.
    let mut steps = search_tab_steps();
    steps.push(set_state(UI_SEARCH_FTS, CborValue::Bool(true)));
    steps.push(set_state(UI_SEARCH_SEM, CborValue::Bool(false)));
    steps.push(client_handler(rpc::SEARCH_WORDS, &[UI_FTS_QUERY]));
    field.handlers = Some(on(EventKind::Change, sequence(steps)));
    let field = with_a11y(tested(field, "ws-go-to"), "notes.workspace.go_to");
    let mut row = ui::Box::try_from_component(&desktop_group(
        "ws-go-to-row",
        vec![sized("ws-go-to-box", field, None)],
    ))
    .expect("Box decode");
    row.padding = Some(ui::Spacing::Sm);
    row.into_component("ws-go-to-row").expect("Box encode")
}

fn graph_tab_handler() -> Handler {
    sequence(vec![
        add_tab(lit(TAB_GRAPH), TAB_GRAPH),
        follow_active(),
        zone(PhoneZone::Work),
        crate::ui_knowledge::refresh_handler(),
    ])
}

// The strip has already selected the next tab. Compare it to the old list
// selection before follow_active updates it, including on an inactive close.
fn tab_activate_handler() -> Handler {
    let is = |tab: &str| StateCondition::Equals {
        path: state_path(UI_ACTIVE_TAB),
        value: CborValue::Text(tab.into()),
    };
    local(LocalAction::Conditional {
        when: StateCondition::NotEqualsPath {
            path: state_path(UI_ACTIVE_TAB),
            other: state_path(UI_LIST_SELECTED),
        },
        then: Box::new(local(LocalAction::Conditional {
            when: is(TAB_GRAPH),
            then: Box::new(crate::ui_knowledge::refresh_handler()),
            else_branch: Some(Box::new(local(LocalAction::Conditional {
                when: is(TAB_SEARCH),
                then: Box::new(local(LocalAction::Noop)),
                else_branch: Some(Box::new(client_handler(rpc::SHOW_CTX, &[]))),
            }))),
        })),
        else_branch: Some(Box::new(local(LocalAction::Noop))),
    })
}

/// Steps switching the list to `view`; the folder and tag scopes are
/// dropped.
fn view_steps(view: &str) -> Vec<Handler> {
    vec![
        set_state(UI_Q, view_value(view)),
        delete_state(UI_PROJECT),
        delete_state(UI_FOLDER),
        delete_state(UI_TAG),
    ]
}

/// The folder chosen (in the tree, which writes it itself, or `value` from
/// the palette) becomes the scope: every other view flag is dropped.
fn folder_scope_steps(value: Option<BindRef>) -> Vec<Handler> {
    let mut steps = vec![
        set_state(UI_Q, view_value(VIEW_FOLDER)),
        delete_state(UI_PROJECT),
        delete_state(UI_TAG),
    ];
    if let Some(v) = value {
        steps.push(set_from(UI_FOLDER, v));
    }
    steps
}

fn project_scope_steps(value: Option<BindRef>) -> Vec<Handler> {
    let mut steps = vec![
        set_state(UI_Q, view_value(VIEW_PROJECT)),
        delete_state(UI_FOLDER),
        delete_state(UI_TAG),
    ];
    if let Some(v) = value {
        steps.push(set_from(UI_PROJECT, v));
    }
    steps
}

/// The cloud narrows the current folder or project. An explicit tag from
/// the editor or palette also works outside the current scope.
fn tag_scope_steps(value: Option<BindRef>) -> Vec<Handler> {
    let mut steps = vec![set_state(UI_Q, view_value(VIEW_TAG))];
    if let Some(v) = value {
        steps.push(delete_state(UI_FOLDER));
        steps.push(delete_state(UI_PROJECT));
        steps.push(set_from(UI_TAG, v));
    }
    steps
}

/// Compact empty state of a list (a List takes an EmptyState only).
fn compact_empty(id: &str, key: &str) -> Component {
    EmptyState {
        icon: icon(IconName::Info),
        heading: t(key),
        message: None,
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Compact,
    }
    .into_component(id)
    .expect("EmptyState encode")
}

fn icon_button(id: &str, icon_name: IconName, label_key: &str, handler: Handler) -> Component {
    let mut c = IconButton {
        icon: icon(icon_name),
        variant: ButtonVariant::Ghost,
        tone: Tone::Neutral,
        size: ButtonSize::Sm,
        aria_label: tr(label_key),
        disabled: None,
        loading: None,
    }
    .into_component(id)
    .expect("IconButton encode");
    c.handlers = Some(on(EventKind::Click, handler));
    tested(c, id)
}

fn overline(id: &str, key: &str) -> Component {
    text_c(id, t(key), TextStyle::Overline, Some(Tone::Muted))
}

/// Head of a sidebar section (N01): its name at the left, its tools at the
/// right edge.
fn section_head(id: &str, title_id: &str, key: &str, tools: Vec<Component>) -> Component {
    spread_row(id, vec![overline(title_id, key)], tools, Vec::new())
}

// =============================================================================
// Sidebar
// =============================================================================

/// The views with their counters (N01 `Widoki`): one row per view, the
/// active one marked by its flag.
fn views_section() -> Component {
    let yes = || lit_value(CborValue::Bool(true));
    let no = || lit_value(CborValue::Bool(false));
    let item =
        |view: &str, key: &str, icon_name: IconName, active: &str, count: Vec<QueryCondition>| {
            let steps = match sequence(view_steps(view)) {
                Handler::Local(action) => action,
                _ => unreachable!("sequence is a local action"),
            };
            SidebarItem {
                id: view.into(),
                icon: Some(icon(icon_name)),
                label: t(key),
                badge: Some(InlineBadge {
                    variant: BadgeVariant::Soft,
                    tone: Tone::Muted,
                    label: None,
                    count: Some(collection_count(COLLECTION_ID, count)),
                    icon: None,
                    pulse: false,
                }),
                active_path: Some(state_path(active)),
                action_id: None,
                local_action: Some(steps),
                children: None,
            }
        };
    let nav = Sidebar {
        header_slot: None,
        items: vec![
            item(
                VIEW_ALL,
                "notes.views.all",
                IconName::FileText,
                UI_V_ALL,
                vec![not_trashed()],
            ),
            item(
                VIEW_PINNED,
                "notes.views.pinned",
                IconName::Pin,
                UI_Q_PINNED,
                vec![not_trashed(), cond("pinned", QueryOp::Eq, yes())],
            ),
            item(
                VIEW_MINE,
                "notes.views.mine",
                IconName::User,
                UI_Q_MINE,
                vec![not_trashed(), cond("is_owner", QueryOp::Eq, yes())],
            ),
            item(
                VIEW_SHARED,
                "notes.views.shared",
                IconName::Users,
                UI_Q_SHARED,
                vec![not_trashed(), cond("is_owner", QueryOp::Eq, no())],
            ),
            item(
                VIEW_TRASH,
                "notes.views.trash",
                IconName::Trash,
                UI_Q_TRASHED,
                vec![cond("trashed", QueryOp::Eq, yes())],
            ),
        ],
        footer_slot: None,
        collapsed: None,
    }
    .into_component("ws-views-nav")
    .expect("Sidebar encode");
    folded_section(
        "ws-views",
        "views",
        overline("ws-views-title", "notes.views.title"),
        vec![with_a11y(tested(nav, "ws-views-nav"), "notes.views.title")],
    )
}

/// A sidebar section the user folds by its head (N01 A8), open until
/// folded: `__ui.sidebar.<key>_collapsed` holds the choice per browser.
fn folded_section(id: &str, key: &str, head: Component, body: Vec<Component>) -> Component {
    let path = format!("__ui.sidebar.{key}_collapsed");
    let mut c = ui::Collapsible {
        header: head,
        body,
        expanded: match_ref(
            bound(&path),
            vec![(CborValue::Bool(true), lit_value(CborValue::Bool(false)))],
            lit_value(CborValue::Bool(true)),
        ),
        animated: false,
    }
    .into_component(id)
    .expect("Collapsible encode");
    let toggle = || {
        local(LocalAction::Toggle {
            path: state_path(&path),
        })
    };
    let mut handlers = on(EventKind::Open, toggle());
    handlers.0.push((EventKind::Close, toggle()));
    c.handlers = Some(handlers);
    tested(c, id)
}

fn menu_item(id: &str, key: &str, icon_name: IconName, danger: bool) -> MenuItem {
    MenuItem {
        id: id.into(),
        label: t(key),
        icon: Some(icon(icon_name)),
        badge: None,
        shortcut: None,
        danger,
        disabled: None,
        divider_after: false,
    }
}

fn menu_button(id: &str, label_key: &str, items: Vec<MenuItem>, handler: Handler) -> Component {
    let mut c = MenuButton {
        trigger_label: None,
        trigger_icon: Some(icon(IconName::More)),
        trigger_variant: ButtonVariant::Ghost,
        items,
        placement: MenuPlacement::BottomEnd,
        selected_path: None,
    }
    .into_component(id)
    .expect("MenuButton encode");
    c.handlers = Some(on(EventKind::Select, handler));
    c.a11y = Some(Accessibility {
        label: Some(t(label_key)),
        ..Accessibility::default()
    });
    tested(c, id)
}

fn folders_section() -> Component {
    // N01: "+" in the head makes a top-level folder; each row's "⋯" acts on
    // that row's folder (the menu's choice comes with `node_id`).
    let new_root = icon_button(
        "ws-folder-new",
        IconName::Plus,
        "notes.folders.new_root",
        rpc::FOLDER_DIALOG.handler(
            ui::CborMap(vec![("id".into(), text("new_root"))]),
            Vec::new(),
        ),
    );
    let mut tree = Tree {
        nodes_path: state_path(crate::folders::TREE_PATH),
        expanded_ids: bound(UI_TREE_EXPANDED),
        selected_id: Some(bound(UI_FOLDER)),
        variant: TreeVariant::WithIcons,
        lazy_load: false,
        row_menu: Some(vec![
            menu_item(
                "new_child",
                "notes.folders.new_child",
                IconName::Folder,
                false,
            ),
            menu_item("rename", "notes.folders.rename", IconName::Edit, false),
            menu_item("move", "notes.folders.move", IconName::Arrow, false),
            menu_item("share", "notes.share.open", IconName::Share, false),
            menu_item("delete", "notes.folders.delete", IconName::Trash, true),
        ]),
    }
    .into_component("ws-folder-tree")
    .expect("Tree encode");
    let mut handlers = on(EventKind::Select, sequence(folder_scope_steps(None)));
    handlers.0.push((
        EventKind::ContextMenu,
        client_handler(rpc::FOLDER_DIALOG, &[]),
    ));
    handlers
        .0
        .push((EventKind::Drop, client_handler(rpc::DROP_FOLDER, &[])));
    tree.handlers = Some(handlers);
    let tree = with_a11y(tested(tree, "ws-folder-tree"), "notes.folders.title");
    folded_section(
        "ws-folders",
        "folders",
        section_head(
            "ws-folders-head",
            "ws-folders-title",
            "notes.folders.title",
            vec![new_root],
        ),
        vec![
            tree,
            empty_hint("ws-folders-empty", "notes.folders.empty", FOLDERS),
        ],
    )
}

/// One muted line while `collection` holds nothing (N01): a List's empty
/// state is a block with an icon, too tall for a sidebar section. Hidden while
/// the collection loads (its count is null then).
fn empty_hint(id: &str, key: &str, collection: &str) -> Component {
    let empty = match_ref(
        collection_count(collection, Vec::new()),
        vec![(CborValue::U64(0), lit_value(CborValue::Bool(true)))],
        lit_value(CborValue::Bool(false)),
    );
    shown_when(
        tested(
            text_c(id, t(key), TextStyle::Caption, Some(Tone::Muted)),
            id,
        ),
        empty,
    )
}

fn project_row_template() -> Component {
    let title = text_c(
        "ws-project-name",
        bound("__item.name"),
        TextStyle::BodySm,
        None,
    );
    let status = text_c(
        "ws-project-archive",
        t("notes.projects.archived"),
        TextStyle::Caption,
        Some(Tone::Muted),
    );
    let entry = row_tight(
        TPL_PROJECT_ROW,
        vec![
            glyph(
                "ws-project-icon",
                IconName::Folder,
                ui::IconSize::Sm,
                Some(Tone::Muted),
                None,
            ),
            clipped("ws-project-label", tested(title, "ws-project-name")),
            with_visible_bound(status, "__item.archived"),
        ],
    );
    tested(entry, TPL_PROJECT_ROW)
}

fn projects_section() -> Component {
    let mut list = List {
        items_path: state_path(""),
        item_template_id: TPL_PROJECT_ROW.into(),
        divider: false,
        density: Density::Compact,
        virtualize: true,
        empty_state: None,
        max_visible: None,
        collection_id: Some(PROJECTS.into()),
        query: Some(CollectionQuery {
            conditions: Vec::new(),
            sort: vec![
                sort_key("archived", SortDirection::Asc),
                sort_key("name", SortDirection::Asc),
            ],
            text_fields: Vec::new(),
            text: None,
            sort_presets: Vec::new(),
            sort_preset_path: None,
        }),
        row_height_px: Some(32),
        selected_path: Some(state_path(UI_PROJECT)),
        orientation: None,
    }
    .into_component("ws-project-list")
    .expect("List encode");
    let mut handlers = on(EventKind::ItemClick, sequence(project_scope_steps(None)));
    handlers.0.push((
        EventKind::Drop,
        client_handler(crate::ui_share::DROP_PROJECT, &[]),
    ));
    list.handlers = Some(handlers);
    let list = with_a11y(tested(list, "ws-project-list"), "notes.projects.title");
    let mut viewport = column_box(vec![list], ui::Spacing::Zero);
    viewport.style = Some(BoxStyle {
        min_height: Some(DimensionToken::Px { value: 32 }),
        max_height: Some(DimensionToken::Px { value: 192 }),
        ..BoxStyle::new()
    });
    let group = folded_section(
        "ws-projects",
        "projects",
        section_head(
            "ws-projects-head",
            "ws-projects-title",
            "notes.projects.title",
            Vec::new(),
        ),
        vec![viewport
            .into_component("ws-project-viewport")
            .expect("Box encode")],
    );
    with_visible_bound(group, crate::ui_knowledge::CAN_PROJECTS)
}

fn tags_section() -> Component {
    let add = icon_button(
        "ws-tag-add",
        IconName::Plus,
        "notes.links.tags_add",
        sequence(vec![
            set_state(UI_CTX_OPEN, CborValue::Bool(true)),
            set_state(UI_CTX_TAB, text(crate::ui_links::CTX_TAB_INFO)),
            zone(PhoneZone::Context),
            local(LocalAction::Focus {
                component_id: "ws-ctx-tags".into(),
            }),
        ]),
    );
    let writable = match_ref(
        note_field("trashed"),
        vec![(
            CborValue::Bool(false),
            crate::ui_links::access_is_write(true),
        )],
        lit_bool(false),
    );
    let menu = menu_button(
        "ws-tag-menu",
        "notes.tags.menu",
        vec![
            menu_item("rename", "notes.tags.rename", IconName::Edit, false),
            menu_item("delete", "notes.tags.delete", IconName::Trash, true),
        ],
        client_handler(rpc::TAG_DIALOG, &[UI_TAG]),
    );
    let mut list = List {
        items_path: state_path(""),
        item_template_id: TPL_TAG_ROW.into(),
        divider: false,
        density: Density::Compact,
        virtualize: false,
        empty_state: None,
        max_visible: Some(12),
        collection_id: Some(TAGS_COLLECTION.into()),
        query: Some(CollectionQuery {
            conditions: Vec::new(),
            sort: vec![
                sort_key("count", SortDirection::Desc),
                sort_key("id", SortDirection::Asc),
            ],
            text_fields: Vec::new(),
            text: None,
            sort_presets: Vec::new(),
            sort_preset_path: None,
        }),
        row_height_px: None,
        selected_path: Some(state_path(UI_TAG)),
        orientation: Some(ListOrientation::Wrap),
    }
    .into_component("ws-tag-list")
    .expect("List encode");
    list.handlers = Some(on(EventKind::ItemClick, sequence(tag_scope_steps(None))));
    let list = with_a11y(tested(list, "ws-tag-list"), "notes.tags.title");
    folded_section(
        "ws-tags",
        "tags",
        section_head(
            "ws-tags-head",
            "ws-tags-title",
            "notes.tags.title",
            vec![shown_when(add, writable), menu],
        ),
        vec![
            list,
            empty_hint("ws-tags-empty", "notes.tags.empty", TAGS_COLLECTION),
        ],
    )
}

fn trash_bar() -> Component {
    let empty = button(
        "ws-empty-trash",
        t("notes.trash.empty"),
        ButtonVariant::Ghost,
        Tone::Critical,
        Some(IconName::Trash),
        local(LocalAction::Confirm {
            title: tr("notes.trash.empty_confirm_title"),
            message: tr("notes.trash.empty_confirm_message"),
            destructive: true,
            then: Box::new(client_handler(rpc::EMPTY, &[])),
        }),
    );
    let mut bar = ui::Box::try_from_component(&column(
        "ws-trash-bar",
        vec![
            text_c(
                "ws-trash-note",
                t("notes.trash.retention"),
                TextStyle::Caption,
                Some(Tone::Muted),
            ),
            empty,
        ],
        ui::Spacing::Xs,
    ))
    .expect("Box decode");
    // Same inset as the list head below it.
    bar.padding = Some(ui::Spacing::Sm);
    let bar = bar.into_component("ws-trash-bar").expect("Box encode");
    with_visible_bound(tested(bar, "ws-trash-bar"), UI_Q_TRASHED)
}

fn job_progress() -> Component {
    with_visible_bound(
        tested(
            text_c(
                "ws-job-progress",
                t_with(
                    "notes.jobs.progress",
                    vec![
                        ("done", bound("jobs.progress.done")),
                        ("total", bound("jobs.progress.total")),
                    ],
                ),
                TextStyle::Caption,
                Some(Tone::Info),
            ),
            "ws-job-progress",
        ),
        SP_JOB_RUNNING,
    )
}

fn folder_filter() -> QueryCondition {
    cond(
        "folder_id",
        QueryOp::In,
        collection_field(FOLDERS, UI_FOLDER, "subtree"),
    )
}

fn project_filter() -> QueryCondition {
    cond("project_id", QueryOp::Eq, bound(UI_PROJECT))
}

fn view_conditions() -> Vec<QueryCondition> {
    vec![
        cond("trashed", QueryOp::Eq, bound(UI_Q_TRASHED)),
        cond("pinned", QueryOp::Eq, bound(UI_Q_PINNED)),
        cond("is_owner", QueryOp::Eq, bound(UI_Q_MINE)),
        cond("is_owner", QueryOp::Ne, bound(UI_Q_SHARED)),
        folder_filter(),
        project_filter(),
        cond("tags", QueryOp::Contains, bound(UI_TAG)),
    ]
}

/// Name of the list's scope ("Wszystkie notatki", a view, a folder, `#tag`).
fn view_title() -> BindRef {
    let case = |view: &str, label: BindRef| (text(view), label);
    match_ref(
        bound(UI_VIEW),
        vec![
            case(VIEW_PINNED, t("notes.views.pinned")),
            case(VIEW_MINE, t("notes.views.mine")),
            case(VIEW_SHARED, t("notes.views.shared")),
            case(VIEW_TRASH, t("notes.views.trash")),
            case(VIEW_FOLDER, collection_field(FOLDERS, UI_FOLDER, "name")),
            case(VIEW_PROJECT, collection_field(PROJECTS, UI_PROJECT, "name")),
            case(
                VIEW_TAG,
                t_with("notes.meta.tag", vec![("tag", bound(UI_TAG))]),
            ),
        ],
        t("notes.list.all"),
    )
}

/// Notes in the list's scope (the filter text aside).
fn view_count() -> BindRef {
    collection_count(COLLECTION_ID, view_conditions())
}

fn count_text(id: &str) -> Component {
    text_c(id, view_count(), TextStyle::Caption, Some(Tone::Muted))
}

/// The list's title with its counter (N01 `Wszystkie notatki 2 431`).
fn list_head() -> Component {
    desktop_group(
        "ws-list-head",
        vec![
            text_c("ws-list-title", view_title(), TextStyle::BodyXsStrong, None),
            count_text("ws-list-count"),
        ],
    )
}

fn note_list() -> Component {
    let sort_preset = |id: &str, keys: Vec<QuerySortKey>| QuerySortPreset {
        id: id.into(),
        sort: keys,
    };
    let query = CollectionQuery {
        conditions: view_conditions(),
        sort: vec![
            sort_key("pinned", SortDirection::Desc),
            sort_key("updated_at", SortDirection::Desc),
        ],
        text_fields: vec!["title".into(), "preview".into(), "owner_name".into()],
        text: Some(bound(UI_FILTER_TEXT)),
        sort_presets: vec![
            sort_preset(
                "updated",
                vec![
                    sort_key("pinned", SortDirection::Desc),
                    sort_key("updated_at", SortDirection::Desc),
                ],
            ),
            sort_preset(
                "created",
                vec![
                    sort_key("pinned", SortDirection::Desc),
                    sort_key("created_at", SortDirection::Desc),
                ],
            ),
            sort_preset(
                "title",
                vec![
                    sort_key("pinned", SortDirection::Desc),
                    sort_key("title", SortDirection::Asc),
                ],
            ),
        ],
        sort_preset_path: Some(state_path(UI_SORT)),
    };
    let empty = EmptyState {
        icon: icon(IconName::FileText),
        heading: t("notes.workspace.list_empty"),
        message: None,
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Compact,
    }
    .into_component("ws-note-list-empty")
    .expect("EmptyState encode");
    let mut list = List {
        items_path: state_path(""),
        item_template_id: TPL_NOTE_ROW.into(),
        divider: true,
        density: Density::Compact,
        virtualize: true,
        empty_state: Some(empty),
        max_visible: None,
        collection_id: Some(COLLECTION_ID.into()),
        query: Some(query),
        row_height_px: Some(NOTE_ROW_PX),
        selected_path: Some(state_path(UI_LIST_SELECTED)),
        orientation: None,
    }
    .into_component("ws-note-list")
    .expect("List encode");
    // A plain click opens the note in the current tab, Ctrl/Cmd+click or
    // the middle button in a new one (NOTATKI_PLAN, workspace).
    let mut handlers = on(EventKind::ItemClick, crate::ui::open_note_here_handler());
    handlers
        .0
        .push((EventKind::DragStart, local(LocalAction::Noop)));
    handlers.0.push((
        EventKind::ItemAuxClick,
        open_note_handler(bound(UI_LIST_SELECTED)),
    ));
    list.handlers = Some(handlers);
    let list = with_a11y(tested(list, "ws-note-list"), "notes.workspace.list");
    // A virtual list needs a bounded viewport: the rest of the column's
    // height (N01: the list runs to the bottom of the panel).
    filling(column(
        "ws-note-list-viewport",
        vec![list],
        ui::Spacing::Zero,
    ))
}

/// `c` (a Box) takes the rest of its column's height and may shrink below
/// its content, so a scroll container inside it gets a bounded height.
fn filling(c: Component) -> Component {
    let id = c.id.clone();
    let mut b = ui::Box::try_from_component(&c).expect("Box decode");
    b.grow = Some(true);
    let mut style = b.style.take().unwrap_or_default();
    style.min_height = Some(DimensionToken::Px { value: 0 });
    b.style = Some(style);
    let mut out = b.into_component(id).expect("Box encode");
    out.test_id = c.test_id;
    out.bind = c.bind;
    out
}

fn list_block() -> Component {
    let mut filter = SearchBox {
        bind_path: state_path(UI_FILTER_TEXT),
        placeholder: t("notes.workspace.filter"),
        debounce_ms: 0,
        variant: SearchVariant::Default,
        shortcut_hint: None,
        on_search_action_id: None,
        lane: None,
        size: Some(InputSize::Sm),
        // N01: the box narrows the list, it does not search.
        icon: Some(IconName::Filter),
    }
    .into_component("ws-filter")
    .expect("SearchBox encode");
    filter.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_FILTER_TEXT),
    });
    let filter = with_a11y(tested(filter, "ws-filter"), "notes.workspace.filter");

    // N01: the sort is an icon; the browser stores the chosen preset under
    // `UI_SORT` (the list's `sort_preset_path`) and marks it in the menu.
    let option = |value: &str, key: &str| MenuItem {
        id: value.into(),
        label: t(key),
        icon: None,
        badge: None,
        shortcut: None,
        danger: false,
        disabled: None,
        divider_after: false,
    };
    let mut sort = MenuButton {
        trigger_label: None,
        trigger_icon: Some(icon(IconName::Sort)),
        trigger_variant: ButtonVariant::Ghost,
        items: vec![
            option("updated", "notes.workspace.sort_updated"),
            option("created", "notes.workspace.sort_created"),
            option("title", "notes.workspace.sort_title"),
        ],
        placement: MenuPlacement::BottomEnd,
        selected_path: Some(state_path(UI_SORT)),
    }
    .into_component("ws-sort")
    .expect("MenuButton encode");
    sort.handlers = Some(on(EventKind::Select, local(LocalAction::Noop)));
    let sort = with_a11y(tested(sort, "ws-sort"), "notes.workspace.sort");

    // N01: the filter and the sort share one row under the list's title.
    let tools = ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: vec![sized("ws-filter-box", filter, None), sort],
        style: None,
        direction: Some(ui::FlexDirection::Row),
        gap: Some(ui::Spacing::Xs),
        align: Some(ui::FlexAlign::Center),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component("ws-list-tools")
    .expect("Box encode");
    let mut head = ui::Box::try_from_component(&column(
        "ws-list-top",
        vec![list_head(), tools],
        ui::Spacing::Sm,
    ))
    .expect("Box decode");
    head.padding = Some(ui::Spacing::Sm);
    let head = head.into_component("ws-list-top").expect("Box encode");
    let mut block = ui::Box::try_from_component(&column(
        "ws-list-block",
        vec![head, note_list()],
        ui::Spacing::Zero,
    ))
    .expect("Box decode");
    block.style = Some(BoxStyle {
        border: Some(ui::BorderEdges {
            top: Some(ui::BorderSide::new(1, ui::BorderColor::Default)),
            right: None,
            bottom: None,
            left: None,
        }),
        ..BoxStyle::new()
    });
    let block = filling(block.into_component("ws-list-block").expect("Box encode"));
    tested(block, "ws-list-block")
}

/// Share of the sidebar's height the views, folders and tags may take
/// before they scroll (N01 keeps the list below them in view).
const SCOPES_MAX_PERCENT: u8 = 50;

/// `c` in a box of `width` px, or taking the row's free width without one.
fn sized(id: &str, c: Component, width: Option<u32>) -> Component {
    ui::Box {
        width: None,
        grow: Some(width.is_none()),
        align_self: None,
        padding: None,
        margin: None,
        children: vec![c],
        style: Some(BoxStyle {
            width: width.map(|value| DimensionToken::Px { value }),
            min_width: Some(DimensionToken::Px {
                value: width.unwrap_or(0),
            }),
            ..BoxStyle::new()
        }),
        direction: Some(ui::FlexDirection::Column),
        gap: None,
        align: Some(ui::FlexAlign::Stretch),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component(id)
    .expect("Box encode")
}

/// The sidebar's zone of a phone, where it is a column across the whole
/// width.
fn side_zone() -> Vec<ui::ResponsiveRule> {
    let mut rules = in_zone("side");
    for rule in &mut rules {
        rule.direction = Some(ui::FlexDirection::Column);
        rule.align = Some(ui::FlexAlign::Stretch);
    }
    rules
}

/// The "+" of a list head: a new note.
fn new_note_icon(id: &str) -> Component {
    let mut c = IconButton {
        icon: icon(IconName::Plus),
        variant: ButtonVariant::Secondary,
        tone: Tone::Primary,
        size: ButtonSize::Sm,
        aria_label: tr("notes.workspace.new_note"),
        disabled: None,
        loading: None,
    }
    .into_component(id)
    .expect("IconButton encode");
    c.handlers = Some(on(EventKind::Click, new_note_handler()));
    tested(c, id)
}

/// Inset of the sidebar's sections from the panel's edge (N01 `.nt-nav`).
const PANEL_INSET_PX: u16 = 6;

/// Height of a column's head row (N01: the sidebar head, the tab bar and
/// the context panel's tabs line up).
const HEAD_ROW_PX: u32 = 38;
/// A small icon button and the `Xs` gap between two (design tokens).
const ICON_BUTTON_PX: u32 = 28;
const GAP_XS_PX: u32 = 4;

/// `row` (a Box) as the head of a column: a fixed-height bar with a line
/// under it.
fn column_head(row: Component) -> Component {
    let id = row.id.clone();
    let test_id = row.test_id.clone();
    let mut b = ui::Box::try_from_component(&row).expect("Box decode");
    b.padding = None;
    b.style = Some(BoxStyle {
        padding: Some(ui::EdgeValues::x(ui::Spacing::Sm)),
        height: Some(DimensionToken::Px { value: HEAD_ROW_PX }),
        min_height: Some(DimensionToken::Px { value: HEAD_ROW_PX }),
        border: Some(ui::BorderEdges {
            top: None,
            right: None,
            bottom: Some(ui::BorderSide::new(1, ui::BorderColor::Default)),
            left: None,
        }),
        ..b.style.take().unwrap_or_default()
    });
    let mut out = b.into_component(id).expect("Box encode");
    out.test_id = test_id;
    out
}

/// A non-wrapping row whose children touch.
fn row_tight(id: &str, children: Vec<Component>) -> Component {
    let mut b = ui::Box::try_from_component(&bar_row(id, false, children)).expect("Box decode");
    b.gap = Some(ui::Spacing::Zero);
    b.into_component(id).expect("Box encode")
}

/// One non-wrapping row of a bar; `grow` makes it take its parent's free
/// width.
fn bar_row(id: &str, grow: bool, children: Vec<Component>) -> Component {
    ui::Box {
        width: None,
        grow: Some(grow),
        align_self: None,
        padding: None,
        margin: None,
        children,
        style: Some(BoxStyle {
            min_width: Some(DimensionToken::Px { value: 0 }),
            ..BoxStyle::new()
        }),
        direction: Some(ui::FlexDirection::Row),
        gap: Some(ui::Spacing::Xs),
        align: Some(ui::FlexAlign::Center),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component(id)
    .expect("Box encode")
}

/// `child` in a box a non-wrapping row hides when it runs out of room,
/// higher `priority` first (N01 meta row).
fn collapsible(id: &str, priority: u8, child: Component) -> Component {
    let mut b = ui::Box::try_from_component(&bar_row(id, false, vec![child])).expect("Box decode");
    b.collapse_priority = Some(priority);
    b.into_component(id).expect("Box encode")
}

/// What the meta row gives up first when it is short: the "Saved <time>" text,
/// then the author's name, then the folder; the tags fold under "+N" in their
/// own row.
const META_HIDE_SAVE: u8 = 3;
const META_HIDE_NAME: u8 = 2;
const META_HIDE_FOLDER: u8 = 1;

/// Empty space taking a row's free width, pushing what follows to the end.
fn spacer(id: &str) -> Component {
    bar_row(id, true, Vec::new())
}

/// A row with `start` at the left edge and `end` at the right.
fn spread_row(
    id: &str,
    start: Vec<Component>,
    end: Vec<Component>,
    responsive: Vec<ui::ResponsiveRule>,
) -> Component {
    let mut outer = ui::Box::try_from_component(&responsive_row(
        id,
        vec![
            row(&format!("{id}-start"), start),
            row(&format!("{id}-end"), end),
        ],
        responsive,
    ))
    .expect("Box decode");
    outer.justify = Some(ui::FlexJustify::SpaceBetween);
    outer.align = Some(ui::FlexAlign::Center);
    tested(outer.into_component(id).expect("Box encode"), id)
}

/// `c` in a box that may shrink below its content, so a long title ends in
/// an ellipsis instead of pushing the row's tools out.
fn clipped(id: &str, c: Component) -> Component {
    ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: vec![c],
        style: Some(BoxStyle {
            min_width: Some(DimensionToken::Px { value: 0 }),
            overflow_x: Some(ui::Overflow::Hidden),
            ..BoxStyle::new()
        }),
        direction: None,
        gap: None,
        align: None,
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component(id)
    .expect("Box encode")
}

/// N10 `.nt-ph-scopes`: the views and the folders as one horizontal strip
/// of chips under the phone's head; it scrolls sideways, never wraps.
fn phone_scope_bar() -> Component {
    let yes = || lit_value(CborValue::Bool(true));
    let no = || lit_value(CborValue::Bool(false));
    let chip = |view: &str, key: &str, selected: &str, count_conds: Vec<QueryCondition>| {
        let id = format!("ws-ph-scope-{view}");
        // Raised neutral chips with live counts; active chip takes accent border + tint (N10).
        let mut c = Chip {
            variant: ChipVariant::Raised,
            tone: Tone::Neutral,
            label: t_with(
                key,
                vec![("count", collection_count(COLLECTION_ID, count_conds))],
            ),
            icon: None,
            avatar: None,
            selected: Some(bound(selected)),
            removable: false,
            dot: None,
            prefix: None,
        }
        .into_component(&id)
        .expect("Chip encode");
        c.handlers = Some(on(EventKind::Click, sequence(view_steps(view))));
        tested(c, &id)
    };
    let mut folders = List {
        items_path: state_path(""),
        item_template_id: TPL_SCOPE_FOLDER.into(),
        divider: false,
        density: Density::Compact,
        virtualize: false,
        empty_state: None,
        max_visible: None,
        collection_id: Some(FOLDERS.into()),
        query: Some(CollectionQuery {
            conditions: Vec::new(),
            sort: vec![
                sort_key("name", SortDirection::Asc),
                sort_key("id", SortDirection::Asc),
            ],
            text_fields: Vec::new(),
            text: None,
            sort_presets: Vec::new(),
            sort_preset_path: None,
        }),
        row_height_px: None,
        selected_path: Some(state_path(UI_FOLDER)),
        orientation: Some(ListOrientation::Horizontal),
    }
    .into_component("ws-ph-folders")
    .expect("List encode");
    folders.handlers = Some(on(EventKind::ItemClick, sequence(folder_scope_steps(None))));
    let folders = with_a11y(tested(folders, "ws-ph-folders"), "notes.folders.title");
    let mut bar = ui::Box::try_from_component(&phone_group(
        "ws-ph-scopes",
        vec![
            chip(VIEW_ALL, "notes.phone.scope_all", UI_V_ALL, vec![not_trashed()]),
            chip(
                VIEW_PINNED,
                "notes.phone.scope_pinned",
                UI_Q_PINNED,
                vec![not_trashed(), cond("pinned", QueryOp::Eq, yes())],
            ),
            chip(
                VIEW_MINE,
                "notes.phone.scope_mine",
                UI_Q_MINE,
                vec![not_trashed(), cond("is_owner", QueryOp::Eq, yes())],
            ),
            chip(
                VIEW_SHARED,
                "notes.phone.scope_shared",
                UI_Q_SHARED,
                vec![not_trashed(), cond("is_owner", QueryOp::Eq, no())],
            ),
            folders,
        ],
    ))
    .expect("Box decode");
    bar.gap = Some(ui::Spacing::Xs);
    bar.padding = Some(ui::Spacing::Sm);
    bar.align = Some(ui::FlexAlign::Center);
    bar.style = Some(BoxStyle {
        overflow_x: Some(ui::Overflow::Auto),
        min_width: Some(DimensionToken::Px { value: 0 }),
        ..BoxStyle::new()
    });
    let bar = bar.into_component("ws-ph-scopes").expect("Box encode");
    with_a11y(tested(bar, "ws-ph-scopes"), "notes.views.title")
}

/// A folder of the phone's scope strip.
fn scope_folder_template() -> Component {
    let c = Chip {
        variant: ChipVariant::Raised,
        tone: Tone::Neutral,
        label: t_with(
            "notes.phone.scope_folder",
            vec![("name", bound("__item.name")), ("count", bound("__item.count"))],
        ),
        icon: Some(icon(IconName::Folder)),
        avatar: None,
        selected: None,
        removable: false,
        dot: None,
        prefix: None,
    }
    .into_component("ws-ph-folder")
    .expect("Chip encode");
    tested(c, "ws-ph-folder")
}

fn sidebar_fragment(stt: bool) -> Component {
    let layout = icon_button(
        "ws-side-layout",
        IconName::GridRows,
        "notes.workspace.side_layout",
        local(LocalAction::Toggle {
            path: state_path(UI_SIDE_BESIDE),
        }),
    );
    let tools = |id| {
        menu_button(
            id,
            "notes.templates.menu",
            vec![
                menu_item("daily", "notes.templates.daily", IconName::Clock, false),
                menu_item(
                    "templates",
                    "notes.templates.title",
                    IconName::Document,
                    false,
                ),
                menu_item("vault", "notes.vault.title", IconName::Download, false),
            ],
            client_handler(crate::properties::TEMPLATE_MENU, &[UI_FOLDER]),
        )
    };
    let desk_head = spread_row(
        "ws-side-head",
        vec![text_c(
            "ws-side-title",
            t("notes.list.title"),
            TextStyle::BodySmStrong,
            None,
        )],
        vec![new_note_icon("ws-new-note"), tools("ws-note-tools"), layout],
        desktop_only(),
    );
    let desk_head = column_head(desk_head);
    // N10 `.nt-ph-head`: the scope's name as the screen's big title with its
    // count; it and the chevron open the views, folders and tags above it.
    let toggle_nav = || {
        local(LocalAction::Toggle {
            path: state_path(UI_PH_NAV),
        })
    };
    let mut title = text_c("ws-phone-title", view_title(), TextStyle::H3, None);
    title.handlers = Some(on(EventKind::Click, toggle_nav()));
    let scope = icon_button(
        "ws-phone-scope",
        IconName::ChevronDown,
        "notes.phone.scopes",
        toggle_nav(),
    );
    let phone_head = spread_row(
        "ws-phone-head",
        vec![
            clipped("ws-phone-title-box", tested(title, "ws-phone-title")),
            count_text("ws-phone-count"),
            scope,
        ],
        vec![
            icon_button(
                "ws-phone-search",
                IconName::Search,
                "notes.workspace.tab_search",
                search_tab_handler(),
            ),
            tools("ws-phone-tools"),
            new_note_icon("ws-phone-new"),
        ],
        phone_only(),
    );
    let phone_head = column_head(phone_head);
    // N01: the views, folders and tags scroll on their own above the list,
    // which keeps the rest of the column.
    let mut scopes = ui::Box::try_from_component(&column(
        "ws-scopes",
        vec![
            views_section(),
            folders_section(),
            tags_section(),
            projects_section(),
        ],
        ui::Spacing::Xxs,
    ))
    .expect("Box decode");
    scopes.padding = None;
    scopes.style = Some(BoxStyle {
        padding: Some(ui::EdgeValues::all(ui::SpaceValue::Px {
            value: PANEL_INSET_PX,
        })),
        max_height: Some(DimensionToken::Percent {
            value: SCOPES_MAX_PERCENT,
        }),
        overflow_y: Some(ui::Overflow::Auto),
        ..BoxStyle::new()
    });
    let mut folded = ui::ResponsiveRule::at(ui::ContainerWidth::Px(crate::ui::PHONE_MAX_PX));
    folded.hidden_unless = Some(state_path(UI_PH_NAV));
    scopes.responsive = Some(vec![folded]);
    let scopes = tested(
        scopes.into_component("ws-scopes").expect("Box encode"),
        "ws-scopes",
    );
    let mut nav = ui::Box::try_from_component(&column(
        "ws-side-nav",
        vec![
            desk_head,
            go_to_box(),
            phone_head,
            phone_scope_bar(),
            shown_when(
                phone_group("ws-phone-start", vec![start_actions("ws-phone-start", stt)]),
                match_ref(
                    collection_count(COLLECTION_ID, vec![not_trashed()]),
                    vec![(CborValue::U64(0), lit_bool(true))],
                    lit_bool(false),
                ),
            ),
            scopes,
            trash_bar(),
            job_progress(),
        ],
        ui::Spacing::Zero,
    ))
    .expect("Box decode");
    nav.grow = Some(true);
    nav.style = Some(BoxStyle {
        min_width: Some(DimensionToken::Px { value: 0 }),
        min_height: Some(DimensionToken::Px { value: 0 }),
        ..BoxStyle::new()
    });
    // Keep a single list and query subscription in both sidebar layouts.
    let stacked = |class_name: &str| BindSpec::ClassToggle {
        class_name: class_name.into(),
        path: state_path(UI_SIDE_BESIDE),
        negate: true,
    };
    let mut nav = nav.into_component("ws-side-nav").expect("Box encode");
    nav.bind = Some(stacked(ui::BOX_CONTENTS_CLASS));
    let mut side = ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children: vec![nav, list_block()],
        style: Some(crate::ui::panel_style()),
        direction: Some(ui::FlexDirection::Row),
        gap: Some(ui::Spacing::Zero),
        align: Some(ui::FlexAlign::Stretch),
        justify: None,
        responsive: Some(side_zone()),
        collapse_priority: None,
    }
    .into_component("ws-sidebar")
    .expect("Box encode");
    side.bind = Some(stacked(ui::BOX_STACK_CLASS));
    tested(side, "ws-sidebar")
}

// =============================================================================
// Templates
// =============================================================================

/// One tab of the bar: its label by kind (a note's title, "Nowa notatka"
/// before the first save, "Bez tytułu" for an empty title, Search, Graph)
/// and its close button. A click on the row activates it through the
/// strip's `item_click`; the close button's click is its own.
fn tab_template() -> Component {
    let title = collection_field(COLLECTION_ID, "__item.id", "title");
    let titled = |missing: BindRef| {
        match_ref(
            title.clone(),
            vec![
                (CborValue::Null, missing),
                (
                    CborValue::Text(String::new()),
                    t("notes.workspace.untitled"),
                ),
            ],
            title.clone(),
        )
    };
    // A note the collection does not hold is gone for this reader (trashed
    // by another owner, unshared) - but only once the collection has loaded;
    // until then its count is null too and the label stays empty.
    let unavailable = match_ref(
        collection_count(COLLECTION_ID, Vec::new()),
        vec![(CborValue::Null, lit(""))],
        t("notes.workspace.tab_unavailable"),
    );
    let label = match_ref(
        bound("__item.kind"),
        vec![
            (
                CborValue::Text(TAB_SEARCH.into()),
                t("notes.workspace.tab_search"),
            ),
            (
                CborValue::Text(TAB_GRAPH.into()),
                t("notes.workspace.tab_graph"),
            ),
            // A draft has no row before its first save.
            (
                CborValue::Text(TAB_DRAFT.into()),
                titled(t("notes.workspace.tab_draft")),
            ),
        ],
        titled(unavailable),
    );
    // N01: the title fills the tab, whose width the bar caps; a longer one
    // ends in an ellipsis.
    let label = tested(
        clamped("ws-tab-label", label, TextStyle::CaptionStrong, None, 1),
        "ws-tab-label",
    );
    let label = ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children: vec![label],
        style: Some(BoxStyle {
            min_width: Some(DimensionToken::Px { value: 0 }),
            ..BoxStyle::new()
        }),
        direction: None,
        gap: None,
        align: None,
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component("ws-tab-label-box")
    .expect("Box encode");
    let close = icon_button(
        "ws-tab-close",
        IconName::X,
        "notes.workspace.tab_close",
        sequence(vec![
            set_from(UI_TAB_CLOSING, bound("__item.id")),
            local(LocalAction::ListRemove {
                path: state_path(UI_TABS),
                value: bound("__item"),
                select_path: Some(state_path(UI_ACTIVE_TAB)),
            }),
            tab_activate_handler(),
            follow_active(),
            backend_handler("tab_close", Vec::new(), &[UI_TAB_CLOSING]),
        ]),
    );
    // N01 `.nt-tab`: the kind's glyph before the title.
    let kind_icon = |id: &str, name: IconName, tone: Option<Tone>, kinds: &[&str], other: bool| {
        let cases = kinds
            .iter()
            .map(|k| (text(k), lit_value(CborValue::Bool(!other))))
            .collect();
        shown_when(
            glyph(id, name, ui::IconSize::Sm, tone, None),
            match_ref(
                bound("__item.kind"),
                cases,
                lit_value(CborValue::Bool(other)),
            ),
        )
    };
    let icons = [
        kind_icon(
            "ws-tab-icon-search",
            IconName::Search,
            None,
            &[TAB_SEARCH],
            false,
        ),
        kind_icon(
            "ws-tab-icon-graph",
            IconName::Branch,
            None,
            &[TAB_GRAPH],
            false,
        ),
        // A note's glyph carries the note colour (`--k-note`).
        kind_icon(
            "ws-tab-icon-note",
            IconName::FileText,
            Some(Tone::Primary),
            &[TAB_SEARCH, TAB_GRAPH],
            true,
        ),
    ];
    let mut children = icons.to_vec();
    children.extend([label, close]);
    tested(row("ws-tab", children), "ws-tab")
}

/// Text cut to `lines` lines.
fn clamped(
    id: &str,
    content: BindRef,
    style: TextStyle,
    tone: Option<Tone>,
    lines: u8,
) -> Component {
    ui::Text {
        content,
        style,
        tone,
        align: None,
        wrap: None,
        max_lines: Some(lines),
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component(id)
    .expect("Text encode")
}

fn note_icon(id: &str, value: BindRef) -> Component {
    shown_when(
        tested(text_c(id, value.clone(), TextStyle::Body, None), id),
        match_ref(
            value,
            vec![
                (text(""), lit_bool(false)),
                (CborValue::Null, lit_bool(false)),
            ],
            lit_bool(true),
        ),
    )
}

/// One row of the note list (mockup n01 `.nt-row`): the title with its pin
/// mark and the date of the last change, then two lines of the note's plain
/// text.
fn note_row_template() -> Component {
    let title = tested(
        clamped(
            "ws-row-title",
            bound("__item.title"),
            TextStyle::BodySmStrong,
            None,
            1,
        ),
        "ws-row-title",
    );
    // N01 `.nt-row-ex`: two lines of the text; a folder's list, which holds
    // its whole subtree, gives the second to the note's folder path.
    let preview = |id: &str, lines: u8, in_folder: bool| {
        let mut c = clamped(
            id,
            bound("__item.preview"),
            TextStyle::BodyXs,
            Some(Tone::Muted),
            lines,
        );
        c.bind = Some(BindSpec::Show {
            path: state_path(UI_FOLDER),
            negate: !in_folder,
        });
        c
    };
    // N01 `.nt-row-marks`: a pin and, for a note anyone else reads, the
    // people mark; icons, so the title keeps the width.
    let mut pin = glyph(
        "ws-row-pin",
        IconName::Pin,
        ui::IconSize::Xs,
        Some(Tone::Primary),
        Some(t("notes.workspace.pinned")),
    );
    pin.bind = Some(BindSpec::Show {
        path: state_path("__item.pinned"),
        negate: false,
    });
    let shared = shown_when(
        glyph(
            "ws-row-shared",
            IconName::Users,
            ui::IconSize::Xs,
            Some(Tone::Muted),
            Some(t("notes.scope.shared")),
        ),
        match_ref(
            bound("__item.scope"),
            vec![(text("private"), lit_value(CborValue::Bool(false)))],
            lit_value(CborValue::Bool(true)),
        ),
    );
    let date = tested(
        ui::Text {
            content: bound("__item.updated_at"),
            style: TextStyle::Caption,
            tone: Some(Tone::Muted),
            align: None,
            wrap: None,
            max_lines: Some(1),
            format: Some(ValueFormat::DateTime {
                style: ui::DateTimeStyle::Compact,
            }),
            streaming: None,
            highlights: None,
        }
        .into_component("ws-row-date")
        .expect("Text encode"),
        "ws-row-date",
    );
    // The title takes what the pin mark and the date leave, so the date
    // stays at the right edge (mockup n01 `.nt-row-top`).
    let title = ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children: vec![title],
        style: None,
        direction: None,
        gap: None,
        align: None,
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component("ws-row-title-box")
    .expect("Box encode");
    let head = ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: vec![
            note_icon("ws-row-icon", bound("__item.icon")),
            title,
            tested(pin, "ws-row-pin"),
            shared,
            date,
        ],
        style: None,
        direction: Some(ui::FlexDirection::Row),
        gap: Some(ui::Spacing::Xs),
        align: Some(ui::FlexAlign::Center),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component("ws-row-head")
    .expect("Box encode");
    // N01 `.nt-row-meta`: the folder the note is in, as its path; a list of
    // a folder holds its whole subtree, so the row says which part.
    let folder = collection_field(FOLDERS, "__item.folder_id", "title");
    let path = text_c(
        "ws-row-path",
        folder.clone(),
        TextStyle::Caption,
        Some(Tone::Muted),
    );
    let place = shown_when(
        ui::Cluster {
            gap: ui::Spacing::Xs,
            align: ui::FlexAlign::Center,
            justify: ui::FlexJustify::Start,
            children: vec![
                glyph(
                    "ws-row-path-icon",
                    IconName::Folder,
                    ui::IconSize::Xs,
                    Some(Tone::Muted),
                    None,
                ),
                tested(path, "ws-row-path"),
            ],
            wrap: Some(false),
            overflow_indicator: None,
        }
        .into_component("ws-row-place")
        .expect("Cluster encode"),
        // Null both for an unfiled note and while the folders load.
        match_ref(
            folder,
            vec![(CborValue::Null, lit_value(CborValue::Bool(false)))],
            lit_value(CborValue::Bool(true)),
        ),
    );
    // The folder's list only; a box of its own, since `place` already has
    // a visibility rule for the unfiled note.
    let mut place = bar_row("ws-row-place-box", false, vec![place]);
    place.bind = Some(BindSpec::Show {
        path: state_path(UI_FOLDER),
        negate: false,
    });
    tested(
        column(
            "ws-note-row",
            vec![
                head,
                preview("ws-row-preview", 2, false),
                preview("ws-row-preview-short", 1, true),
                place,
            ],
            ui::Spacing::Xxs,
        ),
        "ws-note-row",
    )
}

/// Height of a chip of the tag cloud (N01 `.nt-tagchip`).
const TAG_CHIP_PX: u32 = 22;

fn tag_row_template() -> Component {
    // A chip of the tag cloud (N01 `.nt-tagchip`): "#" in the tag colour,
    // the name and its count.
    let mark = text_c(
        "ws-tag-row-mark",
        lit("#"),
        TextStyle::CaptionStrong,
        Some(Tone::Tag),
    );
    let name = text_c(
        "ws-tag-row-text",
        bound("__item.id"),
        TextStyle::CaptionSemibold,
        None,
    );
    let count = text_c(
        "ws-tag-row-count",
        bound("__item.count"),
        TextStyle::Caption,
        Some(Tone::Muted),
    );
    let chip = ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: vec![
            // The mark sits against the name, the count a gap away.
            row_tight(
                "ws-tag-row-name",
                vec![mark, tested(name, "ws-tag-row-text")],
            ),
            tested(count, "ws-tag-row-count"),
        ],
        style: Some(
            BoxStyle::new()
                .padding_x(ui::Spacing::Sm)
                .border(1, ui::BorderColor::Default)
                .bg(ui::BackgroundToken::Raised)
                .radius(ui::RadiusValue::Token {
                    value: ui::RadiusToken::Pill,
                })
                .height(DimensionToken::Px { value: TAG_CHIP_PX }),
        ),
        direction: Some(ui::FlexDirection::Row),
        gap: Some(ui::Spacing::Xs),
        align: Some(ui::FlexAlign::Center),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component("ws-tag-row")
    .expect("Box encode");
    tested(chip, "ws-tag-row")
}

fn fts_row_template() -> Component {
    let snippet = Markdown {
        content: bound("__item.snippet"),
        allowed_features: vec![MarkdownFeature::Strong],
        max_height_px: Some(80),
        link_target: ui::LinkTarget::SelfTarget,
    }
    .into_component("ws-fts-snippet")
    .expect("Markdown encode");
    tested(
        column(
            "ws-fts-row",
            vec![
                text_c(
                    "ws-fts-title",
                    bound("__item.title"),
                    TextStyle::BodyStrong,
                    None,
                ),
                snippet,
            ],
            ui::Spacing::Xs,
        ),
        "ws-fts-row",
    )
}

// =============================================================================
// Main area
// =============================================================================

/// Opener of the Search or Graph tab, marked while that tab is active.
/// `children` shown on wider panels only (the phone has the mode bar).
fn desktop_group(id: &str, children: Vec<Component>) -> Component {
    tested(responsive_row(id, children, desktop_only()), id)
}

/// The tab strip on wider panels: as wide as its tabs, it shrinks and
/// scrolls inside the bar when they do not fit.
fn strip_group(strip: Component) -> Component {
    let mut b =
        ui::Box::try_from_component(&stretched(desktop_group("ws-tabbar-strip", vec![strip])))
            .expect("Box decode");
    b.grow = None;
    b.style = Some(BoxStyle {
        min_width: Some(DimensionToken::Px { value: 0 }),
        overflow_x: Some(ui::Overflow::Auto),
        ..BoxStyle::new()
    });
    tested(
        b.into_component("ws-tabbar-strip").expect("Box encode"),
        "ws-tabbar-strip",
    )
}

/// Every child of a row shrinks before the row overflows; the tools of the
/// tab bar keep the width of their `buttons` icon buttons, so only the tab
/// strip gives way (and scrolls).
fn keep_width(mut c: Component, buttons: u32) -> Component {
    let mut b = ui::Box::try_from_component(&c).expect("Box decode");
    let width = buttons * ICON_BUTTON_PX + buttons.saturating_sub(1) * GAP_XS_PX;
    b.style = Some(BoxStyle {
        min_width: Some(DimensionToken::Px { value: width }),
        ..b.style.unwrap_or_default()
    });
    let (id, test_id) = (c.id.clone(), c.test_id.take());
    let mut out = b.into_component(id).expect("Box encode");
    out.test_id = test_id;
    out
}

/// Box `c` with its children at its full height: the tabs of the tab bar
/// reach from its top to its bottom line (N01 `.nt-tab`).
fn stretched(mut c: Component) -> Component {
    let mut b = ui::Box::try_from_component(&c).expect("Box decode");
    b.align = Some(ui::FlexAlign::Stretch);
    c.fields = b.into_component(c.id.clone()).expect("Box encode").fields;
    c
}

/// The tab bar's surface (N01 `.nt-tabs`): its own background with a line
/// above it as well as the column head's line below.
fn tab_bar_surface(c: Component) -> Component {
    let mut c = stretched(c);
    let mut b = ui::Box::try_from_component(&c).expect("Box decode");
    let mut style = b.style.take().unwrap_or_default();
    style.background = Some(ui::BackgroundToken::Surface);
    let border = style.border.get_or_insert_with(ui::BorderEdges::default);
    border.top = Some(ui::BorderSide::new(1, ui::BorderColor::Default));
    b.style = Some(style);
    c.fields = b.into_component(c.id.clone()).expect("Box encode").fields;
    c
}

/// `children` shown on a phone only.
fn phone_group(id: &str, children: Vec<Component>) -> Component {
    tested(responsive_row(id, children, phone_only()), id)
}

fn main_fragment() -> Component {
    // A tab list: the active tab is highlighted, ArrowLeft / ArrowRight move
    // it, Enter and a click activate it.
    let mut strip = List {
        items_path: state_path(UI_TABS),
        item_template_id: TPL_TAB.into(),
        // The divided horizontal list is the tab bar's look (N01 `.nt-tab`).
        divider: true,
        density: Density::Compact,
        virtualize: false,
        empty_state: None,
        max_visible: None,
        collection_id: None,
        query: None,
        row_height_px: None,
        selected_path: Some(state_path(UI_ACTIVE_TAB)),
        orientation: Some(ListOrientation::Horizontal),
    }
    .into_component("ws-tab-strip")
    .expect("List encode");
    strip.handlers = Some(on(
        EventKind::ItemClick,
        sequence(vec![tab_activate_handler(), follow_active()]),
    ));
    let strip = with_a11y(tested(strip, "ws-tab-strip"), "notes.workspace.tabs");
    // On a phone the back button names its destination. The editor already
    // shows the document title directly below this bar.
    let phone_title = shown_when(
        tested(
            column(
                "ws-phone-ed-title",
                vec![
                    clamped(
                        "ws-phone-ed-name",
                        view_title(),
                        TextStyle::BodyStrong,
                        None,
                        1,
                    ),
                    save_state("ws-phone-ed-save", true),
                ],
                ui::Spacing::Zero,
            ),
            "ws-phone-ed-title",
        ),
        pane_visible(TAB_NOTE),
    );
    // In focus mode only the button leaving it stays.
    let mut tabs = bar_row(
        "ws-tabbar-tabs",
        true,
        vec![
            keep_width(
                phone_group(
                    "ws-tabbar-back",
                    vec![icon_button(
                        "ws-phone-back",
                        IconName::ArrowLeft,
                        "notes.phone.back_to_list",
                        sequence(vec![
                            set_state(UI_SIDE_OPEN, CborValue::Bool(true)),
                            zone(PhoneZone::List),
                        ]),
                    )],
                ),
                1,
            ),
            keep_width(
                desktop_group(
                    "ws-tabbar-side",
                    vec![icon_button(
                        "ws-toggle-side",
                        IconName::PanelLeft,
                        "notes.workspace.toggle_side",
                        local(LocalAction::Toggle {
                            path: state_path(UI_SIDE_OPEN),
                        }),
                    )],
                ),
                1,
            ),
            strip_group(strip),
            // N01: "+" right after the tabs, the tools at the bar's right edge.
            keep_width(
                desktop_group(
                    "ws-tabbar-new",
                    vec![icon_button(
                        "ws-tab-new",
                        IconName::Plus,
                        "notes.workspace.new_note",
                        new_note_handler(),
                    )],
                ),
                1,
            ),
            phone_group("ws-tabbar-title", vec![phone_title]),
            spacer("ws-tabbar-gap"),
            keep_width(
                desktop_group(
                    "ws-tabbar-panes",
                    vec![
                        icon_button(
                            "ws-tab-search",
                            IconName::Search,
                            "notes.workspace.tab_search",
                            search_tab_handler(),
                        ),
                        icon_button(
                            "ws-tab-graph",
                            IconName::Branch,
                            "notes.workspace.tab_graph",
                            graph_tab_handler(),
                        ),
                        split_control(false),
                        split_control(true),
                        icon_button(
                            "ws-toggle-ctx",
                            IconName::PanelRight,
                            "notes.workspace.toggle_ctx",
                            local(LocalAction::Toggle {
                                path: state_path(UI_CTX_OPEN),
                            }),
                        ),
                    ],
                ),
                4,
            ),
            keep_width(
                phone_group(
                    "ws-tabbar-ctx",
                    vec![
                        shown_when(
                            properties_button("ws-phone-properties"),
                            match_ref(
                                note_field("trashed"),
                                vec![(CborValue::Bool(false), pane_visible(TAB_NOTE))],
                                lit_bool(false),
                            ),
                        ),
                        icon_button(
                            "ws-phone-ed-search",
                            IconName::Search,
                            "notes.workspace.tab_search",
                            search_tab_handler(),
                        ),
                        icon_button(
                            "ws-phone-ctx",
                            IconName::PanelRight,
                            "notes.phone.context",
                            sequence(vec![
                                set_state(UI_CTX_OPEN, CborValue::Bool(true)),
                                zone(PhoneZone::Context),
                            ]),
                        ),
                    ],
                ),
                3,
            ),
        ],
    );
    tabs.bind = Some(BindSpec::Show {
        path: state_path(UI_FOCUS_MODE),
        negate: true,
    });
    let tabs = stretched(tabs);
    let bar = tested(
        tab_bar_surface(column_head(bar_row(
            "ws-tabbar",
            false,
            vec![
                tabs,
                keep_width(
                    desktop_group(
                        "ws-tabbar-focus",
                        vec![icon_button(
                            "ws-focus-mode",
                            IconName::Focus,
                            "notes.workspace.focus_mode",
                            focus_toggle_handler(),
                        )],
                    ),
                    1,
                ),
            ],
        ))),
        "ws-tabbar",
    );
    // The status line sits above the work area and takes no room while it
    // is hidden (no message), so nothing stands between the tabs and the
    // note.
    let mut work = Split {
        orientation: SplitOrientation::Vertical,
        primary_size: SplitSize::Auto,
        min_primary: 0,
        max_primary: 1600,
        resizable: false,
        primary_slot: crate::ui::SLOT_STATUS.into(),
        secondary_slot: SLOT_STAGE.into(),
        collapse_below: None,
        divider: Some(SplitDivider::None),
        grow: Some(true),
        size_path: None,
    }
    .into_component("ws-status-split")
    .expect("Split encode");
    work = tested(work, "ws-status-split");
    full_height_column("ws-main-col", vec![bar, work], Some("main"))
}

fn split_control(open: bool) -> Component {
    let (id, icon, key) = if open {
        ("ws-unsplit", IconName::Max, "notes.split.close")
    } else {
        ("ws-split-note", IconName::Dashboard, "notes.split.open")
    };
    shown_when(
        icon_button(
            id,
            icon,
            key,
            local(LocalAction::Toggle {
                path: state_path(split::OPEN),
            }),
        ),
        match_ref(
            bound(panes::ON),
            vec![(
                CborValue::Bool(open),
                match_ref(
                    bound(UI_ACTIVE_TAB),
                    vec![
                        (CborValue::Null, lit_bool(false)),
                        (text(TAB_GRAPH), lit_bool(false)),
                        (text(TAB_SEARCH), lit_bool(false)),
                    ],
                    lit_bool(true),
                ),
            )],
            lit_bool(false),
        ),
    )
}

/// The panes of the work area, one shown per active tab: search, graph, or
/// the note (its editor beside its context panel). The editor slot is a pane
/// of the split itself, so nothing frames it.
fn stage_fragment() -> Component {
    let search_pane = shown_when(
        tested(search_pane(), "ws-search-pane"),
        pane_visible(TAB_SEARCH),
    );
    let graph_pane = shown_when(
        tested(crate::ui_knowledge::graph_view_component(), "ws-graph-pane"),
        pane_visible(TAB_GRAPH),
    );
    let note_pane = shown_when(
        tested(
            split(
                "ws-work",
                SplitOrientation::Horizontal,
                SplitSize::Percent { value: 64.0 },
                SLOT_EDITOR,
                crate::ui_links::SLOT_CTX,
                200,
                Some(UI_CTX_WIDTH),
            ),
            "ws-note-pane",
        ),
        pane_visible(TAB_NOTE),
    );
    full_height_column(
        "ws-stage-col",
        vec![search_pane, graph_pane, note_pane],
        None,
    )
}

/// Bottom bar of the phone layout (mockup n10 `.nt-modebar`): the list, the
/// search, the graph, the notes shared with the user and a new note.
fn mode_bar() -> Component {
    // Equal columns, the icon above the label (N10).
    let item = |id: &str, key: &str, icon_name: IconName, handler: Handler| {
        let mut b = Button {
            variant: ButtonVariant::Ghost,
            tone: Tone::Neutral,
            label: t(key),
            icon_leading: Some(icon(icon_name)),
            icon_trailing: None,
            size: ButtonSize::Sm,
            full_width: true,
            disabled: None,
            loading: None,
            density: Density::Compact,
            icon_position: Some(ui::ButtonIconPosition::Top),
        }
        .into_component(id)
        .expect("Button encode");
        b.handlers = Some(on(EventKind::Click, handler));
        ui::Box {
            width: None,
            grow: Some(true),
            align_self: None,
            padding: None,
            margin: None,
            children: vec![tested(b, id)],
            style: Some(BoxStyle {
                width: Some(DimensionToken::Px { value: 0 }),
                ..BoxStyle::new()
            }),
            direction: Some(ui::FlexDirection::Column),
            gap: None,
            align: Some(ui::FlexAlign::Stretch),
            justify: None,
            responsive: None,
            collapse_priority: None,
        }
        .into_component(format!("{id}-cell"))
        .expect("Box encode")
    };
    let mut shared = view_steps(VIEW_SHARED);
    shared.push(zone(PhoneZone::List));
    let mut bar = ui::Box::try_from_component(&phone_group(
        "ws-modebar",
        vec![
            item(
                "ws-mode-notes",
                "notes.phone.mode_notes",
                IconName::FileText,
                sequence(vec![
                    set_state(UI_SIDE_OPEN, CborValue::Bool(true)),
                    zone(PhoneZone::List),
                ]),
            ),
            item(
                "ws-mode-search",
                "notes.workspace.tab_search",
                IconName::Search,
                search_tab_handler(),
            ),
            item(
                "ws-mode-graph",
                "notes.workspace.tab_graph",
                IconName::Branch,
                graph_tab_handler(),
            ),
            item(
                "ws-mode-shared",
                "notes.phone.mode_shared",
                IconName::Users,
                sequence(shared),
            ),
            item(
                "ws-mode-new",
                "notes.phone.mode_new",
                IconName::Plus,
                new_note_handler(),
            ),
        ],
    ))
    .expect("Box decode");
    bar.gap = Some(ui::Spacing::Zero);
    bar.padding = Some(ui::Spacing::Xs);
    bar.style = Some(BoxStyle {
        background: Some(ui::BackgroundToken::Subtle),
        border: Some(ui::BorderEdges {
            top: Some(ui::BorderSide::new(1, ui::BorderColor::Default)),
            right: None,
            bottom: None,
            left: None,
        }),
        ..BoxStyle::new()
    });
    let bar = bar.into_component("ws-modebar").expect("Box encode");
    // While the editor has focus its toolbar sits over the keyboard where
    // this bar is (N10): the bar steps aside.
    let bar = shown_when(
        bar,
        panes::active(UI_ED_FOCUS, panes::FOCUS, |focus| {
            match_ref(
                focus,
                vec![(CborValue::Bool(true), lit_bool(false))],
                lit_bool(true),
            )
        }),
    );
    with_a11y(tested(bar, "ws-modebar"), "notes.phone.modes")
}

fn search_pane() -> Component {
    let words = pane_mode_chip("ws-search-words", "notes.search.words", UI_SEARCH_FTS, true);
    let meaning = pane_mode_chip(
        "ws-search-meaning",
        "notes.search.meaning",
        UI_SEARCH_SEM,
        false,
    );

    let mut fts_box = SearchBox {
        bind_path: state_path(UI_FTS_QUERY),
        placeholder: t("notes.search.words_placeholder"),
        debounce_ms: 250,
        variant: SearchVariant::Prominent,
        shortcut_hint: None,
        on_search_action_id: None,
        lane: None,
        size: None,
        icon: None,
    }
    .into_component("ws-fts-box")
    .expect("SearchBox encode");
    fts_box.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_FTS_QUERY),
    });
    // The box commits once after a pause or immediately on Enter.
    // Losing focus while selecting a hit must not restart the search.
    fts_box.handlers = Some(on(
        EventKind::Commit,
        client_handler(rpc::SEARCH_WORDS, &[UI_FTS_QUERY]),
    ));
    let fts_box = with_a11y(
        tested(fts_box, "ws-fts-box"),
        "notes.search.words_placeholder",
    );

    let mut hits = List {
        items_path: state_path(UI_FTS_ITEMS),
        item_template_id: TPL_FTS_ROW.into(),
        divider: true,
        density: Density::Default,
        virtualize: false,
        empty_state: Some(compact_empty("ws-fts-empty", "notes.search.words_empty")),
        max_visible: None,
        collection_id: None,
        query: None,
        row_height_px: None,
        selected_path: Some(state_path(UI_FTS_PICK)),
        orientation: None,
    }
    .into_component("ws-fts-list")
    .expect("List encode");
    hits.handlers = Some(on(
        EventKind::ItemClick,
        open_note_handler(bound(UI_FTS_PICK)),
    ));
    let hits = with_a11y(tested(hits, "ws-fts-list"), "notes.search.words_results");

    let words_mode = with_visible_bound(
        column("ws-fts", vec![fts_box, hits], ui::Spacing::Sm),
        UI_SEARCH_FTS,
    );
    let meaning_mode = with_visible_bound(crate::ui_search::pane(), UI_SEARCH_SEM);
    let mut search = ui::Box::try_from_component(&column(
        "ws-search",
        vec![
            row("ws-search-modes", vec![words, meaning]),
            words_mode,
            meaning_mode,
        ],
        ui::Spacing::Md,
    ))
    .expect("Box decode");
    search.padding = Some(ui::Spacing::Md);
    search.into_component("ws-search").expect("Box encode")
}

fn pane_mode_chip(id: &str, key: &str, selected: &str, words: bool) -> Component {
    let mut c = Chip {
        variant: ChipVariant::Soft,
        tone: Tone::Primary,
        label: t(key),
        icon: None,
        avatar: None,
        selected: Some(bound(selected)),
        removable: false,
        dot: None,
        prefix: None,
    }
    .into_component(id)
    .expect("Chip encode");
    c.handlers = Some(on(
        EventKind::Click,
        sequence(vec![
            set_state(UI_SEARCH_FTS, CborValue::Bool(words)),
            set_state(UI_SEARCH_SEM, CborValue::Bool(!words)),
        ]),
    ));
    tested(c, id)
}

// =============================================================================
// Dialog (folder and tag operations)
// =============================================================================

fn dialog_modal() -> Component {
    tested(
        Modal {
            title: bound(UI_DLG_TITLE),
            subtitle: None,
            body_slot: SLOT_DIALOG.into(),
            footer_slot: None,
            size: ModalSize::Sm,
            dismissible: true,
            prevent_scroll: false,
            closable: true,
            icon: None,
        }
        .into_component("ws-dialog-modal")
        .expect("Modal encode"),
        "ws-dialog-modal",
    )
}

pub(crate) fn start_job(job: &Job) -> Result<(), NotesError> {
    jobs::start(job, Some(JOB_DONE))?;
    send_state_patch(vec![
        set_op(SP_JOB_RUNNING, CborValue::Bool(true)),
        set_op(
            jobs::PROGRESS_PATH,
            CborValue::Map(vec![
                (text("job"), text(job.name())),
                (text("done"), CborValue::U64(0)),
                (text("total"), CborValue::U64(0)),
            ]),
        ),
    ]);
    Ok(())
}

/// Core's report that a workspace job ended (host-only).
pub(crate) fn action_job_done(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    if !tentaflow_addon_sdk::is_host_completion(params) {
        return json!({"ok": false, "error": "host completion only"});
    }
    send_state_patch(vec![set_op(SP_JOB_RUNNING, CborValue::Bool(false))]);
    let result = params.get("result").cloned().unwrap_or(JsonValue::Null);
    let status = param_str(params, "status").unwrap_or("");
    if status == "done" && result.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        let key = match result.get("job").and_then(|v| v.as_str()) {
            Some(jobs::JOB_EMPTY_TRASH) => "notes.jobs.done_empty_trash",
            Some(jobs::JOB_DELETE_FOLDER) => "notes.jobs.done_delete_folder",
            Some(jobs::JOB_RENAME_TAG) => "notes.jobs.done_rename_tag",
            _ => "notes.jobs.done_delete_tag",
        };
        crate::ui::show_info(t(key));
    } else {
        // A failed job names its error by key (jobs::job_failure).
        match result
            .get("error")
            .and_then(|v| v.as_str())
            .filter(|k| k.starts_with("notes.errors."))
        {
            Some(key) => crate::ui::show_error_text(t(key)),
            None => crate::ui::show_error_text(t("notes.jobs.failed")),
        }
    }
    if !matches!(
        result.get("job").and_then(|v| v.as_str()),
        Some(jobs::JOB_RENAME_TAG | jobs::JOB_DELETE_TAG)
    ) {
        send_folder_tree(ctx);
    }
    if let Err(e) = crate::feed::send_own(ctx, &[]) {
        tentaflow_addon_sdk::log::warn(&format!("notes: job changes not sent: {}", e.log_text()));
    }
    json!({"ok": true})
}

// =============================================================================
// Folder tree
// =============================================================================

/// The acting tab needs the change before the next feed tick acknowledges
/// it to every tab of this owner, for example when expanding a new parent.
pub(crate) fn send_folder_tree(ctx: &UserCtx) {
    let sent = crate::folders::publish(&ctx.user_id);
    if let Err(e) = sent {
        tentaflow_addon_sdk::log::warn(&format!("notes: folder tree not sent: {}", e.log_text()));
    }
}

// =============================================================================
// Editor
// =============================================================================

/// Alias of the dictation model; the editor offers dictation only while it
/// is bound to a live target (Core runs the dictation itself).
const STT_ALIAS: &str = "notes-stt";

fn stt_ready() -> bool {
    tentaflow_addon_sdk::alias_get(STT_ALIAS)
        .is_ok_and(|info| info.is_active && !info.current_target.is_empty())
}

pub(crate) fn editor_doc_id() -> BindRef {
    let empty = |id| (text(id), lit_value(CborValue::Null));
    match_ref(
        bound(UI_ACTIVE_TAB),
        vec![empty(TAB_SEARCH), empty(TAB_GRAPH)],
        bound(UI_ACTIVE_TAB),
    )
}

pub(crate) fn note_field(name: &str) -> BindRef {
    collection_field(COLLECTION_ID, UI_ACTIVE_TAB, name)
}

fn start_actions(prefix: &str, stt: bool) -> Component {
    row(
        &format!("{prefix}-actions"),
        vec![
            button(
                &format!("{prefix}-write"),
                t("notes.start.write"),
                ButtonVariant::Primary,
                Tone::Primary,
                Some(IconName::FileText),
                new_note_handler(),
            ),
            button(
                &format!("{prefix}-dictate"),
                t("notes.start.dictate"),
                ButtonVariant::Secondary,
                Tone::Neutral,
                Some(IconName::Mic),
                if stt {
                    create_handler(NewNote::Dictate)
                } else {
                    note_tool("stt_missing")
                },
            ),
            button(
                &format!("{prefix}-import"),
                t("notes.start.import"),
                ButtonVariant::Secondary,
                Tone::Neutral,
                Some(IconName::Download),
                note_tool("vault"),
            ),
        ],
    )
}

fn editor_fragment(stt: bool, right: bool) -> Component {
    let id = |name: &str| {
        if right {
            format!("{name}-right")
        } else {
            name.to_owned()
        }
    };
    let doc = if right {
        bound(split::RIGHT)
    } else {
        panes::primary(editor_doc_id(), None)
    };
    let active = if right { split::SECOND } else { panes::FIRST };
    let empty = EmptyState {
        icon: icon(IconName::FileText),
        heading: t(if right {
            "notes.split.choose"
        } else {
            "notes.workspace.no_note"
        }),
        message: Some(t(if right {
            "notes.split.hint"
        } else {
            "notes.workspace.no_note_hint"
        })),
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Default,
    }
    .into_component(id("ws-ed-empty"))
    .expect("EmptyState encode");
    let visible = |open: bool| {
        match_ref(
            bound(if right { split::RIGHT } else { UI_ACTIVE_TAB }),
            vec![(CborValue::Null, lit_bool(!open))],
            lit_bool(open),
        )
    };
    let mut actions = vec![tested(empty, &id("ws-ed-empty"))];
    if !right {
        actions.push(start_actions("ws-start", stt));
    }
    let mut welcome = column_box(actions, ui::Spacing::Md);
    welcome.align = Some(ui::FlexAlign::Center);
    welcome.justify = Some(ui::FlexJustify::Center);
    welcome.grow = Some(true);
    let empty = shown_when(
        welcome.into_component(id("ws-start")).expect("Box encode"),
        visible(false),
    );
    let editor = shown_when(rich_editor(stt, right, doc), visible(true));
    let actions = vec![
        button(
            &id("ws-ed-restore"),
            t("notes.trash.restore"),
            ButtonVariant::Secondary,
            Tone::Neutral,
            Some(IconName::Refresh),
            client_handler(rpc::RESTORE, &[UI_ACTIVE_TAB]),
        ),
        button(
            &id("ws-ed-purge"),
            t("notes.trash.purge"),
            ButtonVariant::Ghost,
            Tone::Critical,
            Some(IconName::Delete),
            local(LocalAction::Confirm {
                title: tr("notes.trash.purge_confirm_title"),
                message: tr("notes.trash.purge_confirm_message"),
                destructive: true,
                then: Box::new(client_handler(rpc::PURGE, &[UI_ACTIVE_TAB])),
            }),
        ),
    ];
    let trashed = Callout {
        tone: Tone::Warning,
        icon: Some(icon(IconName::Trash)),
        title: Some(t("notes.trash.in_trash")),
        content: vec![shown_when(
            row(&id("ws-ed-trash-actions"), actions),
            note_field("is_owner"),
        )],
    }
    .into_component(id("ws-ed-trashed"))
    .expect("Callout encode");
    let trashed = shown_when(
        tested(trashed, &id("ws-ed-trashed")),
        match_ref(
            note_field("trashed"),
            vec![(CborValue::Bool(true), bound(active))],
            lit_bool(false),
        ),
    );
    let mut phone = ui::ResponsiveRule::at(ui::ContainerWidth::Px(crate::ui::PHONE_MAX_PX));
    phone.hidden_unless = Some(state_path(active));
    let host = id("ws-doc");
    let mut pane = ui::Box::try_from_component(&full_height_column(
        &host,
        vec![empty, trashed, editor],
        None,
    ))
    .expect("Box decode");
    pane.responsive = Some(vec![phone]);
    tested(
        pane.into_component(host.clone()).expect("Box encode"),
        &host,
    )
}

fn rich_editor(stt: bool, right: bool, doc: BindRef) -> Component {
    let id = if right {
        "note-editor-right"
    } else {
        "note-editor"
    };
    let target = if right { split::RIGHT } else { split::LEFT };
    let mut editor = ui::RichEditor {
        doc_path: state_path(SP_ED_HANDLES),
        read_only: None,
        placeholder: Some(t("notes.workspace.content_placeholder")),
        toolbar: true,
        mode_path: Some(state_path(if right { panes::MODE } else { UI_ED_MODE })),
        status_path: Some(state_path(if right { panes::STATUS } else { UI_ED_STATUS })),
        // Without the model the microphone stays in view, disabled, and
        // says why.
        dictation: true,
        link_action_id: Some("open_link".into()),
        link_collection_id: Some(COLLECTION_ID.into()),
        link_title_field: Some("title".into()),
        link_target_path: Some(state_path(UI_LINK_TARGET)),
        aside_slot: Some(
            if right {
                SLOT_ED_ASIDE_RIGHT
            } else {
                SLOT_ED_ASIDE
            }
            .into(),
        ),
        meta_slot: Some(
            if right {
                split::SLOT_META
            } else {
                SLOT_ED_META
            }
            .into(),
        ),
        version_path: None,
        dictation_disabled_reason: (!stt).then(|| t("notes.editor.stt_missing")),
        focus_path: Some(state_path(if right { panes::FOCUS } else { UI_ED_FOCUS })),
        doc_id: Some(doc),
        writable: Some(collection_field(
            COLLECTION_ID,
            if right { split::RIGHT } else { UI_ACTIVE_TAB },
            "can_write",
        )),
        handles_path: Some(state_path(SP_ED_HANDLES)),
        version_map_path: Some(state_path(UI_ED_VERSION)),
        pending_title: Some(if right {
            collection_field(COLLECTION_ID, split::RIGHT, "title")
        } else {
            panes::primary(note_field("title"), Some("title"))
        }),
        access_path: Some(state_path(if right { panes::ACCESS } else { UI_ED_ACCESS })),
        reissue_action_id: Some("note_reissue".into()),
        creating_path: Some(state_path(UI_ED_CREATING)),
        create_action_id: Some("new_note".into()),
        dictation_prompt_path: Some(state_path(UI_DICTATION_PROMPT)),
    }
    .into_component(id)
    .expect("RichEditor encode");
    editor.handlers = Some(HandlerMap(vec![
        (
            EventKind::ItemClick,
            open_note_handler(bound(UI_LINK_TARGET)),
        ),
        (EventKind::PointerDown, panes::activate(target)),
        (EventKind::Focus, panes::activate(target)),
    ]));
    tested(editor, id)
}

// Keep the same controls and parents from reservation to saved note. A
// metadata refresh must not close a menu opened after the first edit.
fn after_creation(mut c: Component) -> Component {
    c.bind = Some(BindSpec::Show {
        path: state_path(UI_CTX_CREATED),
        negate: false,
    });
    c
}

/// Save state of the open note in words, from what the editor writes to
/// `__ui.ed_status`, paired with the note's last saved timestamp.
fn save_state(id: &str, saved_text: bool) -> Component {
    let case = |state: &str, key: &str| (text(state), t(key));
    let mut cases = vec![
        case("connecting", "notes.meta.connecting"),
        case("saving", "notes.meta.saving"),
        case("unsaved", "notes.meta.unsaved"),
        case("offline", "notes.meta.offline"),
    ];
    if saved_text {
        cases.push(case("saved", "notes.meta.saved"));
    }
    let is_saved = || {
        panes::active(UI_ED_STATUS, panes::STATUS, |status| {
            match_ref(
                status,
                vec![(text("saved"), lit_value(CborValue::Bool(true)))],
                lit_value(CborValue::Bool(false)),
            )
        })
    };
    let label = text_c(
        &format!("{id}-text"),
        panes::active(UI_ED_STATUS, panes::STATUS, |status| {
            match_ref(status, cases.clone(), lit(""))
        }),
        TextStyle::Caption,
        Some(Tone::Muted),
    );
    let saved_at = shown_when(
        ui::Text {
            content: note_field("updated_at"),
            style: TextStyle::Caption,
            tone: Some(Tone::Muted),
            align: None,
            wrap: None,
            max_lines: Some(1),
            format: Some(ValueFormat::DateTime {
                style: ui::DateTimeStyle::Compact,
            }),
            streaming: None,
            highlights: None,
        }
        .into_component(format!("{id}-time"))
        .expect("Text encode"),
        is_saved(),
    );
    // N01/N02/N10 `.nt-save`: green check + status label + compact timestamp when saved.
    let saved = shown_when(
        glyph(
            &format!("{id}-saved"),
            IconName::Check,
            ui::IconSize::Sm,
            Some(Tone::Success),
            Some(t("notes.meta.saved")),
        ),
        is_saved(),
    );
    let mut parts = vec![saved, label];
    if saved_text {
        parts.push(saved_at);
    }
    tested(bar_row(id, false, parts), id)
}

/// Desktop collapsible "Zapisano <time>" text placed as a direct child of `ws-meta`
/// so narrow 3-pane layouts drop the text before the author name and keep the green check.
fn meta_save_text() -> Component {
    let is_saved = || {
        panes::active(UI_ED_STATUS, panes::STATUS, |status| {
            match_ref(
                status,
                vec![(text("saved"), lit_value(CborValue::Bool(true)))],
                lit_value(CborValue::Bool(false)),
            )
        })
    };
    let word = shown_when(
        text_c(
            "ws-meta-save-word",
            t("notes.meta.saved"),
            TextStyle::Caption,
            Some(Tone::Muted),
        ),
        is_saved(),
    );
    let time = shown_when(
        ui::Text {
            content: note_field("updated_at"),
            style: TextStyle::Caption,
            tone: Some(Tone::Muted),
            align: None,
            wrap: None,
            max_lines: Some(1),
            format: Some(ValueFormat::DateTime {
                style: ui::DateTimeStyle::Compact,
            }),
            streaming: None,
            highlights: None,
        }
        .into_component("ws-meta-save-time")
        .expect("Text encode"),
        is_saved(),
    );
    let mut b = ui::Box::try_from_component(&desktop_group(
        "ws-meta-save-text-box",
        vec![word, time],
    ))
    .expect("Box decode");
    b.collapse_priority = Some(META_HIDE_SAVE);
    b.into_component("ws-meta-save-text-box").expect("Box encode")
}

/// N01 `.nt-meta-sep`: a short line between the meta row's groups.
fn meta_sep(id: &str) -> Component {
    ui::Divider {
        orientation: ui::DividerOrientation::Vertical,
        variant: ui::DividerVariant::Default,
        spacing: ui::Spacing::Zero,
        label: None,
    }
    .into_component(id)
    .expect("Divider encode")
}

/// The author's avatar (always stays visible in the meta row).
fn author_avatar(name: &str) -> Component {
    tested(
        ui::Avatar {
            source: ui::AvatarRef::Initials {
                initials: crate::ui_share::initials(name),
            },
            size: ui::AvatarSize::Sm,
            shape: ui::AvatarShape::Circle,
            status: None,
            tone: None,
        }
        .into_component("ws-meta-avatar")
        .expect("Avatar encode"),
        "ws-meta-avatar",
    )
}

/// The author's name (N01/N02 `.nt-author`: 12px semibold default text).
/// Direct collapsible child of `ws-meta` so `watchCollapse` hides it after save text.
fn author_name_box(name: &str) -> Component {
    collapsible(
        "ws-meta-author-name-box",
        META_HIDE_NAME,
        tested(
            text_c(
                "ws-meta-author-name",
                match_ref(
                    note_field("owner_name"),
                    vec![(CborValue::Null, lit(name))],
                    note_field("owner_name"),
                ),
                TextStyle::BodySmStrong,
                None,
            ),
            "ws-meta-author-name",
        ),
    )
}

/// The note's folder; a click makes it the list's scope. Named by the
/// folders collection, so a rename shows without a repaint.
fn folder_chip(id: &str) -> Component {
    let folder = context_path(id, "folder");
    let mut chip = Chip {
        variant: ChipVariant::Outline,
        tone: Tone::Neutral,
        label: collection_field(FOLDERS, &folder, "name"),
        icon: Some(icon(IconName::Folder)),
        avatar: None,
        selected: None,
        removable: false,
        dot: None,
        prefix: None,
    }
    .into_component("ws-meta-folder")
    .expect("Chip encode");
    chip.handlers = Some(on(
        EventKind::Click,
        sequence(folder_scope_steps(Some(bound(&folder)))),
    ));
    chip.visibility = Some(ui::Visibility {
        visible: Some(match_ref(
            bound(&folder),
            vec![
                (text(ROOT_TARGET), lit_bool(false)),
                (CborValue::Null, lit_bool(false)),
            ],
            lit_value(CborValue::Bool(true)),
        )),
        ..ui::Visibility::default()
    });
    tested(chip, "ws-meta-folder")
}

/// The active header follows its collection row. Stable chip positions keep
/// the overflow menu open when another writer changes the labels.
fn tag_list() -> Component {
    let chips = (0..META_TAGS_MAX)
        .map(|i| {
            let mut at = state_path(UI_META_TAGS);
            at.segments.push(ui::PathSegment::Index(i));
            let tag = BindRef::Bound(at);
            // N02 `.nt-tagchip`: the tag's name after a "#" in the tag colour.
            let mut chip = Chip {
                variant: ChipVariant::Raised,
                tone: Tone::Neutral,
                label: tag.clone(),
                icon: None,
                avatar: None,
                selected: None,
                removable: false,
                dot: None,
                prefix: Some(ui::ChipPrefix {
                    text: "#".into(),
                    tone: Some(Tone::Tag),
                }),
            }
            .into_component(format!("ws-meta-tag-{i}"))
            .expect("Chip encode");
            chip.handlers = Some(on(
                EventKind::Click,
                sequence(tag_scope_steps(Some(tag.clone()))),
            ));
            let chip = tested(chip, "ws-meta-tag");
            // An absent position shows nothing; a short row hides the last
            // tags first.
            shown_when(
                collapsible(&format!("ws-meta-tag-box-{i}"), (i + 1) as u8, chip),
                match_ref(
                    tag,
                    vec![(CborValue::Null, lit_value(CborValue::Bool(false)))],
                    lit_value(CborValue::Bool(true)),
                ),
            )
        })
        .collect();
    let tags = ui::Cluster {
        gap: ui::Spacing::Xs,
        align: ui::FlexAlign::Center,
        justify: ui::FlexJustify::Start,
        children: chips,
        wrap: Some(false),
        overflow_indicator: Some(true),
    }
    .into_component("ws-meta-tags")
    .expect("Cluster encode");
    tested(tags, "ws-meta-tags")
}

// An ordinary edit can change the matches of an active search, but only
// an access loss invalidates open dialogs and requires a new context.
pub(crate) fn search_change(seq: i64, lost: bool) -> ui::PatchOp {
    set_op(
        if lost {
            SP_SEARCH_ACCESS
        } else {
            SP_SEARCH_TEXT
        },
        text(&seq.to_string()),
    )
}

pub(crate) fn audience_patch(change: ui::PatchOp) -> UiPayload {
    UiPayload::StatePatch(StatePatch {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: 0,
        base_revision: 0,
        new_revision: 0,
        ops: vec![change],
    })
}

/// The owner can clear a link even after losing directory access. The
/// menu must not reveal whether a hidden project is still attached.
fn note_menu(folder_id: Option<&str>) -> Component {
    menu_button(
        "ws-meta-menu",
        "notes.meta.menu",
        vec![
            menu_item("move", "notes.meta.move", IconName::Folder, false),
            menu_item("unlink", "notes.share.unlink", IconName::Folder, false),
            menu_item("trash", "notes.trash.move", IconName::Trash, true),
        ],
        rpc::NOTE_MENU.handler(
            ui::CborMap(vec![(
                "folder".into(),
                text(folder_id.unwrap_or(ROOT_TARGET)),
            )]),
            vec![state_path(UI_ACTIVE_TAB)],
        ),
    )
}

fn properties_button(id: &str) -> Component {
    icon_button(
        id,
        IconName::Info,
        "notes.props.title",
        client_handler(crate::properties::PROPERTIES_OPEN, &[UI_ACTIVE_TAB]),
    )
}

/// The meta row under the title (mockup n01 `.nt-meta`, SPEC point 32):
/// author, save state, recipients with "Udostępnij", folder, tags and the
/// project and note menu.
fn meta_fragment(
    ctx: &UserCtx,
    id: &str,
    detail: Option<&NoteDetail>,
    owner_name: &str,
    folder_id: Option<&str>,
) -> Component {
    let properties = || {
        desktop_group(
            "ws-meta-properties",
            vec![properties_button("ws-properties")],
        )
    };
    // A phone shows the save state in the editor head already.
    let mut children = vec![
        note_icon("ws-ed-icon", note_field("icon")),
        author_avatar(owner_name),
        author_name_box(owner_name),
        desktop_group(
            "ws-meta-save-box",
            vec![
                meta_sep("ws-meta-sep-author"),
                save_state("ws-meta-save", false),
            ],
        ),
        meta_save_text(),
        desktop_group("ws-meta-save-sep-end", vec![meta_sep("ws-meta-sep-save")]),
    ];
    let owner = detail.is_none_or(|n| n.is_owner && !n.trashed);
    if owner {
        if detail.is_none() {
            let mut badge = scope_badge("ws-ed-scope", true, "private", None);
            badge.bind = Some(BindSpec::Show {
                path: state_path(UI_CTX_CREATED),
                negate: true,
            });
            children.push(badge);
        }
        let shares = detail.map_or(&[][..], |n| n.shares.as_slice());
        children.push(after_creation(crate::ui_share::share_button(
            ctx, id, shares,
        )));
        children.push(crate::ui_share::project_button(id));
    } else if let Some(n) = detail {
        children.push(scope_badge(
            "ws-ed-scope",
            n.is_owner,
            &n.scope,
            n.group_name.as_deref(),
        ));
        if n.project_id.is_some() && !n.trashed {
            children.push(crate::ui_share::project_badge(id));
        }
        if !n.can_write && !n.trashed {
            children.push(tested(
                ui::Badge {
                    variant: ui::BadgeVariant::Soft,
                    tone: Tone::Neutral,
                    label: t("notes.workspace.readonly"),
                    icon: Some(icon(IconName::Lock)),
                    count: None,
                    max: 0,
                    pulse: false,
                }
                .into_component("ws-ed-readonly")
                .expect("Badge encode"),
                "ws-ed-readonly",
            ));
        }
    }
    children.push(meta_folder(id));
    children.push(tag_list());
    if detail.is_none_or(|n| !n.trashed) {
        children.push(after_creation(properties()));
    }
    children.push(spacer("ws-meta-gap"));
    if owner {
        children.push(after_creation(note_menu(folder_id)));
    }
    // One line on wider panels (N01): what does not fit is given up by
    // priority, the menu stays at the right edge. A phone wraps it instead
    // (N10), so nothing is given up there.
    let mut phone = ui::ResponsiveRule::at(ui::ContainerWidth::Px(crate::ui::PHONE_MAX_PX));
    phone.wrap = Some(true);
    let meta = ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children,
        style: Some(BoxStyle {
            min_width: Some(DimensionToken::Px { value: 0 }),
            ..BoxStyle::new()
        }),
        direction: Some(ui::FlexDirection::Row),
        gap: Some(ui::Spacing::Sm),
        align: Some(ui::FlexAlign::Center),
        justify: None,
        responsive: Some(vec![phone]),
        collapse_priority: None,
    }
    .into_component("ws-meta")
    .expect("Box encode");
    tested(meta, "ws-meta")
}

/// The folder chip, hidden before the save state and the sharing when the
/// row is short.
fn meta_folder(id: &str) -> Component {
    collapsible("ws-meta-folder-box", META_HIDE_FOLDER, folder_chip(id))
}

fn aside_fragment(right: bool) -> Component {
    // N02: a filled 28 px button at the height of the title.
    let pin_button = |button_id: &str, pinned: bool| {
        let mut c = IconButton {
            icon: icon(IconName::Pin),
            variant: ButtonVariant::Secondary,
            tone: if pinned { Tone::Primary } else { Tone::Neutral },
            size: ButtonSize::Sm,
            aria_label: tr(if pinned {
                "notes.workspace.unpin"
            } else {
                "notes.workspace.pin"
            }),
            disabled: None,
            loading: None,
        }
        .into_component(button_id)
        .expect("IconButton encode");
        c.handlers = Some(on(
            EventKind::Click,
            rpc::PIN.handler(
                ui::CborMap(vec![("pinned".into(), CborValue::Bool(pinned))]),
                vec![state_path(UI_ACTIVE_TAB)],
            ),
        ));
        shown_when(
            tested(c, button_id),
            match_ref(
                note_field("pinned"),
                vec![(CborValue::Bool(pinned), lit_bool(true))],
                lit_bool(false),
            ),
        )
    };
    let id = if right {
        SLOT_ED_ASIDE_RIGHT
    } else {
        SLOT_ED_ASIDE
    };
    let pin = row(
        id,
        vec![
            pin_button(
                if right {
                    "ws-ed-pin-right"
                } else {
                    "ws-ed-pin"
                },
                false,
            ),
            pin_button(
                if right {
                    "ws-ed-unpin-right"
                } else {
                    "ws-ed-unpin"
                },
                true,
            ),
        ],
    );
    let owner = match_ref(
        note_field("is_owner"),
        vec![(
            CborValue::Bool(true),
            bound(if right { split::SECOND } else { panes::FIRST }),
        )],
        lit_bool(false),
    );
    shown_when(
        tested(pin, id),
        match_ref(
            note_field("trashed"),
            vec![(CborValue::Bool(false), owner)],
            lit_bool(false),
        ),
    )
}

fn render_meta(
    ctx: &UserCtx,
    id: &str,
    detail: Option<&NoteDetail>,
    folder: Option<&str>,
) -> Component {
    let owner_name = match detail {
        Some(n) if !n.is_owner => db::user_display_name(&n.owner_user_id),
        _ => ctx.display_name.clone(),
    };
    meta_fragment(ctx, id, detail, &owner_name, folder)
}

pub(crate) fn refresh_context(id: &str) {
    send_state_patch(vec![set_op(SP_REFRESH, text(id))]);
}

/// A remote store has no UI connection to deliver its own fan-out to.
/// Only rows in the reader's authorized delta can enable draft controls.
pub(crate) fn resume_editor(
    ctx: &UserCtx,
    id: &str,
    created: bool,
    rows: &crate::feed::ReaderRows,
) {
    if !created
        && rows.notes.iter().any(|(row, _, visible)| {
            *visible
                && row.id == id
                && !row.purged
                && row.trashed_at.is_none()
                && row.owner_id == ctx.user_id
        })
    {
        send_state_patch(vec![set_op(&created_path(id), CborValue::Bool(true))]);
    }
}

pub(crate) fn resume_search(seq: i64, lost: bool) {
    send_state_patch(vec![search_change(seq, lost)]);
}

/// A note can be opened by a link before its row reaches this panel.
fn meta_tags(note_id: &str) -> Vec<String> {
    db::indexed_tags(note_id).unwrap_or_else(|e| {
        tentaflow_addon_sdk::log::warn(&format!("notes: meta tags not read: {}", e.log_text()));
        Vec::new()
    })
}

/// Core's `collab.created`: the first edit of a draft of `user_id` created
/// the note. Its tabs that show the draft switch to the note's controls and
/// context panel.
pub(crate) fn note_created(user_id: &str, note_id: &str) {
    if !crate::ui::valid_note_id(note_id) {
        return;
    }
    let payload = audience_patch(set_op(&created_path(note_id), CborValue::Bool(true)));
    let _ = ui::render_to(&payload, &[user_id]);
}

/// A room handle for `note_id` with the access the acting user has now.
/// A draft's handle carries the row Core inserts with the first edit.
fn open_room(
    ctx: &UserCtx,
    note_id: &str,
    access: CollabAccess,
    draft_folder: Option<&str>,
    draft: bool,
) -> Result<u64, NotesError> {
    let create_row = if draft {
        Some(db::create_row(ctx, note_id, draft_folder, "{}")?)
    } else {
        None
    };
    collab_open(note_id, access, create_row)
        .map(|o| o.handle)
        .map_err(|e| NotesError::internal("collab open", format!("{e:?}")))
}

pub(crate) fn render_context(
    ctx: &UserCtx,
    id: &str,
    missing: bool,
) -> Result<rpc::NoteContext, NotesError> {
    let detail = match db::get_note(ctx, id)? {
        None => db::get_own_trashed_note(ctx, id)?,
        note => note,
    };
    let (meta, body, graph, draft, private_owner, tags) = if let Some(n) = detail {
        let (body, graph) = crate::ui_links::note_body(ctx, &n);
        let meta = render_meta(ctx, id, Some(&n), n.folder_id.as_deref());
        let private_owner = n.is_owner
            && n.can_write
            && !n.trashed
            && n.scope == "private"
            && n.shares.is_empty()
            && n.project_id.is_none();
        (Some(meta), body, graph, false, private_owner, n.tags)
    } else if let Some(draft) = crate::drafts::is_open(ctx, id)? {
        let folder = draft.folder.as_deref();
        let body = crate::ui_links::draft_body(ctx, id, folder);
        (
            Some(render_meta(ctx, id, None, folder)),
            body,
            true,
            true,
            true,
            Vec::new(),
        )
    } else {
        (
            None,
            crate::ui_links::unavailable(),
            false,
            false,
            false,
            Vec::new(),
        )
    };
    let labels = if missing && meta.is_some() && !draft {
        meta_tags(id)
    } else {
        Vec::new()
    };
    Ok(rpc::NoteContext {
        labels,
        meta: meta.map(|component| for_note(component, id).into()),
        body: for_note(body, id).into(),
        graph,
        draft,
        private_owner,
        tags,
    })
}

type PanelRecord = Result<Option<TabRecord>, NotesError>;

/// Rotate durably before claiming the spent id. A second browser tab may
/// already have saved it, and an older request must never rewind the pointer.
fn ensure_reservation(
    ctx: &UserCtx,
    record: PanelRecord,
    spent: Option<&str>,
) -> Result<(TabRecord, bool), NotesError> {
    let record = record?;
    let rotated = record
        .as_ref()
        .is_some_and(|r| Some(r.new_id.as_str()) == spent);
    let mut tab = match record {
        Some(tab) if !rotated => return Ok((tab, false)),
        Some(tab) => tab,
        None => TabRecord {
            locale: crate::ui::locale(),
            new_id: String::new(),
            entries: Vec::new(),
        },
    };
    tab.new_id = crate::drafts::reserve(ctx)?;
    crate::ui::store_tab(&tab)?;
    Ok((tab, rotated))
}

fn remove_handle(id: &str) -> ui::PatchOp {
    ui::PatchOp {
        path: state_path(&format!("{SP_ED_HANDLES}.{id}")),
        op: ui::PatchOpKind::Delete,
    }
}

pub(crate) fn draft_expired(user: &str, id: &str) {
    if !crate::ui::valid_note_id(id) {
        return;
    }
    let payload = audience_patch(remove_handle(id));
    let _ = ui::render_to(&payload, &[user]);
}

pub(crate) fn action_tab_close(params: &JsonValue, record: PanelRecord) -> JsonValue {
    if let Some(id) = param_str(params, UI_TAB_CLOSING).filter(|id| crate::ui::valid_note_id(id)) {
        send_state_patch(vec![remove_handle(id)]);
        if let Ok(Some(mut tab)) = record {
            let count = tab.entries.len();
            tab.entries.retain(|(key, _)| key != id);
            if tab.entries.len() != count {
                if let Err(e) = crate::ui::store_tab(&tab) {
                    return fail(&e);
                }
            }
        }
    }
    json!({"ok": true})
}

enum Issued {
    Handle(u64),
    Gone,
    Retry,
}

fn handle_op(id: &str, result: &Issued, nonce: Option<&str>) -> ui::PatchOp {
    let mut fields = vec![
        (text("note_id"), text(id)),
        match result {
            Issued::Handle(h) => (text("handle"), CborValue::U64(*h)),
            Issued::Gone => (text("gone"), CborValue::Bool(true)),
            Issued::Retry => (text("retry"), CborValue::Bool(true)),
        },
    ];
    if let Some(nonce) = nonce {
        fields.push((text("nonce"), text(nonce)));
    }
    set_op(&format!("{SP_ED_HANDLES}.{id}"), CborValue::Map(fields))
}

fn reserve_handles(
    tab: &mut TabRecord,
    params: &JsonValue,
    ids: &[&str],
    reset: bool,
) -> Vec<ui::PatchOp> {
    let mut ops = Vec::new();
    if reset {
        ops.push(set_op(SP_ED_HANDLES, CborValue::Map(Vec::new())));
    }
    let tabs: Vec<_> = params
        .get(UI_TABS)
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
        .take(crate::ui::MAX_TABS as usize)
        .filter_map(|t| param_str(t, "id"))
        .collect();
    tab.entries.retain(|(key, _)| !ids.contains(&key.as_str()));
    while tab.entries.len() + ids.len() > 64 {
        // Never evict this batch's own answers, even when they are retries.
        let index = tab
            .entries
            .iter()
            .position(|(_, negative)| *negative)
            .or_else(|| {
                tab.entries
                    .iter()
                    .position(|(id, _)| !tabs.contains(&id.as_str()))
            })
            .expect("at most 20 tabs and 16 results");
        ops.push(remove_handle(&tab.entries.remove(index).0));
    }
    tab.entries
        .extend(ids.iter().map(|id| ((*id).to_owned(), false)));
    ops
}

/// Core cannot close a single unpublished handle on the addon's behalf.
/// Commit all required KV writes before opening the first room.
fn prepare_handles(
    tab: &mut TabRecord,
    params: &JsonValue,
    ids: &[&str],
    reset: bool,
) -> Result<Vec<ui::PatchOp>, NotesError> {
    let ops = reserve_handles(tab, params, ids, reset);
    crate::ui::store_tab(tab)?;
    Ok(ops)
}

fn retry_ops(ids: &[&str], nonce: &str) -> Vec<ui::PatchOp> {
    ids.iter()
        .map(|id| handle_op(id, &Issued::Retry, Some(nonce)))
        .collect()
}

pub(crate) fn action_refresh(ctx: &UserCtx, params: &JsonValue, record: PanelRecord) -> JsonValue {
    let spent = param_str(params, UI_NEW_SPENT);
    let reset = matches!(record, Ok(None));
    let (tab, rotated) = match ensure_reservation(ctx, record, spent) {
        Ok(v) => v,
        Err(e) => return fail(&e),
    };
    if let Some(id) = spent.filter(|_| rotated) {
        if let Err(e) = crate::drafts::claim(ctx, id, true, None) {
            if e != NotesError::UnknownDraft
                || !matches!(db::get_note(ctx, id), Ok(Some(n)) if n.is_owner)
            {
                return fail(&e);
            }
        }
    }
    let mut ops = vec![set_op(crate::ui::SP_NEW_ID, text(&tab.new_id))];
    if reset {
        ops.push(set_op(SP_ED_HANDLES, CborValue::Map(Vec::new())));
    }
    send_state_patch(ops);
    send_command(Command::Toast {
        tone: Tone::Neutral,
        title: tr("notes.workspace.new_pending"),
        body: None,
        duration_ms: None,
        action_label: None,
        action_id: None,
    });
    json!({"ok": true})
}

fn reissue(
    ctx: &UserCtx,
    id: &str,
    access: Option<CollabAccess>,
    reserved: bool,
) -> Result<u64, NotesError> {
    if let Some(access) = access {
        return open_room(ctx, id, access, None, false);
    }
    crate::drafts::claim(ctx, id, reserved, None)?;
    let draft = crate::drafts::is_open(ctx, id)?
        .ok_or_else(|| NotesError::internal("reissue", "draft spent during open"))?;
    open_room(ctx, id, CollabAccess::Write, draft.folder.as_deref(), true)
}

fn reissue_ids(params: &JsonValue) -> Option<(Vec<&str>, &str)> {
    let nonce = param_str(params, "nonce")?;
    if nonce.len() != 32 || !nonce.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let ids = params.get("doc_ids")?.as_array()?;
    if !(1..=16).contains(&ids.len()) {
        return None;
    }
    let mut unique = Vec::new();
    for value in ids {
        let id = value.as_str()?;
        if !crate::ui::valid_note_id(id) || unique.contains(&id) {
            return None;
        }
        unique.push(id);
    }
    Some((unique, nonce))
}

pub(crate) fn action_reissue(
    ctx: Result<UserCtx, NotesError>,
    params: &JsonValue,
    record: PanelRecord,
) -> JsonValue {
    let Some((ids, nonce)) = reissue_ids(params) else {
        return fail(&NotesError::UnknownDraft);
    };
    let reset = matches!(record, Ok(None));
    let spent = record
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .and_then(|tab| ids.iter().copied().find(|id| *id == tab.new_id));
    let outcome: Result<(), NotesError> = (|| {
        let ctx = &ctx?;
        let (mut tab, rotated) = ensure_reservation(ctx, record, spent)?;
        let (pairs, access) =
            crate::access::answer_pairs(ids.iter().map(|id| (*id, ctx.user_id.as_str())))?;
        let mut ops = prepare_handles(&mut tab, params, &ids, reset)?;
        let first = tab.entries.len() - ids.len();
        let mut next = reset;
        for (i, &id) in ids.iter().enumerate() {
            let result = if pairs.is_empty() {
                Issued::Gone
            } else {
                match reissue(ctx, id, access[i], rotated && spent == Some(id)) {
                    Ok(handle) => Issued::Handle(handle),
                    Err(NotesError::UnknownDraft) => Issued::Gone,
                    Err(e) => {
                        tentaflow_addon_sdk::log::warn(&format!(
                            "notes: reissue: {}",
                            e.log_text()
                        ));
                        Issued::Retry
                    }
                }
            };
            let issued = matches!(result, Issued::Handle(_));
            tab.entries[first + i].1 = !issued;
            next |= issued && rotated && spent == Some(id);
            ops.push(handle_op(id, &result, Some(nonce)));
        }
        if next {
            ops.insert(0, set_op(crate::ui::SP_NEW_ID, text(&tab.new_id)));
        }
        send_state_patch(ops);
        // A failure here can only affect the next eviction's priority.
        // All ids are already recorded and all open handles must be delivered.
        if tab.entries[first..].iter().any(|(_, negative)| *negative) {
            if let Err(e) = crate::ui::store_tab(&tab) {
                tentaflow_addon_sdk::log::warn(&format!(
                    "notes: eviction priority: {}",
                    e.log_text()
                ));
            }
        }
        Ok(())
    })();
    if let Err(e) = outcome {
        tentaflow_addon_sdk::log::warn(&format!("notes: reissue batch: {}", e.log_text()));
        send_state_patch(retry_ops(&ids, nonce));
    }
    json!({"ok": true})
}

pub(crate) fn action_new_note(ctx: &UserCtx, params: &JsonValue, record: PanelRecord) -> JsonValue {
    let Some(id) = note_param(params) else {
        return fail(&NotesError::UnknownDraft);
    };
    let reset = matches!(record, Ok(None));
    let result = (|| {
        let (mut tab, reserved) = ensure_reservation(ctx, record, Some(id))?;
        let folder = crate::folders::draft_destination(ctx, param_str(params, UI_FOLDER))?;
        let claimed = crate::drafts::claim(ctx, id, reserved, folder);
        if let Err(e) = claimed {
            if e != NotesError::UnknownDraft
                || !crate::drafts::issued_to(ctx, id)?
                || !matches!(db::get_note(ctx, id)?, Some(n) if n.is_owner)
            {
                return Err(e);
            }
        }
        let mut draft = crate::drafts::is_open(ctx, id)?;
        if let (Some(d), Some(title)) = (&draft, param_str(params, crate::ui_links::UI_LINK_TITLE))
        {
            db::create_note_with_id(
                ctx,
                id,
                db::NewNote {
                    title: bounded_title(title),
                    folder_id: d.folder.clone(),
                    ..db::NewNote::default()
                },
            )?;

            draft = None;
        }
        if let (None, Some(f)) = (&draft, folder) {
            crate::folders::place_draft(ctx, id, f)?;
        }
        let mut ops = prepare_handles(&mut tab, params, &[id], reset)?;
        let handle = match open_room(
            ctx,
            id,
            CollabAccess::Write,
            draft.as_ref().and_then(|d| d.folder.as_deref()),
            draft.is_some(),
        ) {
            Ok(handle) => handle,
            Err(e) => {
                // The panel record already accounts for these evictions.
                if !ops.is_empty() {
                    send_state_patch(ops);
                }
                return Err(e);
            }
        };
        ops.insert(0, set_op(crate::ui::SP_NEW_ID, text(&tab.new_id)));
        ops.push(handle_op(id, &Issued::Handle(handle), None));
        send_state_patch(ops);
        if param_str(params, crate::ui_links::UI_LINK_TITLE).is_some() {
            crate::ui::clear_status();
        }
        if let Some(f) = folder {
            crate::folders::place_draft(ctx, id, f)?;
        }
        if draft.is_none() {
            if let Err(e) = crate::feed::send_own(ctx, &[id.to_owned()]) {
                tentaflow_addon_sdk::log::warn(&format!(
                    "notes: collection not sent: {}",
                    e.log_text()
                ));
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        return fail(&e);
    }
    refresh_context(id);
    json!({"ok": true})
}

fn bounded_title(value: &str) -> String {
    value
        .replace(['\r', '\n'], " ")
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}

/// A wiki-link clicked in the editor (`{title}`). The panel's tabs live in
/// browser state the addon cannot write, so the target opens from a button
/// in the status line, which runs the same tab sequence as the list; a
/// title no note answers to offers to create one.
pub(crate) fn action_open_link(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(title) = param_str(params, "title")
        .map(bounded_title)
        .filter(|t| !t.trim().is_empty())
    else {
        return json!({"ok": false, "error": "missing title"});
    };
    let targets = match crate::wikilinks::resolve(ctx, &title) {
        Ok(t) => t,
        Err(e) => return fail(&e),
    };
    let (label, handler, key) = match targets.first() {
        Some(target) => (
            t("notes.workspace.link_open"),
            open_note_literal(&target.note_id),
            "notes.workspace.link_found",
        ),
        None => (
            t_with("notes.links.create", vec![("title", lit(&title))]),
            create_handler(NewNote::Link(lit(&title))),
            "notes.workspace.link_missing",
        ),
    };
    let mut action = button(
        "ws-status-open-link",
        label,
        ButtonVariant::Secondary,
        Tone::Primary,
        None,
        handler,
    );
    if targets.is_empty() {
        action = shown_when(action, link_creation_visible(lit(&title)));
    }
    crate::ui::show_info_with_action(t_with(key, vec![("title", lit(&title))]), action);
    json!({"ok": true, "found": !targets.is_empty()})
}

fn note_param(params: &JsonValue) -> Option<&str> {
    active_tab(params).filter(|id| crate::ui::valid_note_id(id))
}

pub(crate) fn publish_change(ctx: &UserCtx, id: &str) {
    if let Err(e) = crate::feed::send_own(ctx, &[id.to_string()]) {
        crate::ui::log_error(&e);
    }
}

pub(crate) fn after_trash_change(ctx: &UserCtx, id: &str, purged: bool) {
    publish_change(ctx, id);
    send_folder_tree(ctx);
    if purged {
        send_state_patch(vec![remove_handle(id)]);
    } else {
        refresh_context(id);
    }
}

// =============================================================================
// Full-text search
// =============================================================================

/// Markdown of a snippet: matched segments bold, everything else escaped.
pub(crate) fn snippet_markdown(segments: &[(String, bool)]) -> String {
    let escape = |s: &str| {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            if "\\`*_{}[]()#+-.!<>|~".contains(c) {
                out.push('\\');
            }
            out.push(if c == '\n' { ' ' } else { c });
        }
        out
    };
    segments
        .iter()
        .map(|(s, hit)| {
            let e = escape(s);
            if *hit && !s.trim().is_empty() {
                format!("**{e}**")
            } else {
                e
            }
        })
        .collect()
}

fn hit_value(hit: &crate::fts::Hit) -> CborValue {
    let title = if hit.title.trim().is_empty() {
        tr("notes.workspace.untitled")
    } else {
        hit.title.clone()
    };
    let snippet: String = hit.snippet.iter().map(|(s, _)| s.as_str()).collect();
    CborValue::Map(vec![
        (text("id"), text(&hit.note_id)),
        (text("title"), text(&title)),
        (text("subtitle"), text(&snippet)),
    ])
}

/// Full-text source of the palette: `{query, items: [{id, title, subtitle}]}`.
/// The palette's answer `{query, items}`. `query` is the text exactly as
/// the client sent it, cut to [`MAX_QUERY_CHARS`] like the client cuts it
/// (the client shows items only while the echo equals its text, so a
/// server-side trim, whose whitespace set differs from JavaScript's, could
/// hide a valid answer). Pure - unit-tested.
fn palette_answer(echo: &str, hits: &[crate::fts::Hit]) -> CborValue {
    CborValue::Map(vec![
        (text("query"), text(echo)),
        (
            text("items"),
            CborValue::Array(hits.iter().take(PALETTE_HITS).map(hit_value).collect()),
        ),
    ])
}

/// Text of the palette's `query` param as sent, cut to [`MAX_QUERY_CHARS`].
fn palette_echo(params: &JsonValue) -> String {
    params
        .get(tentaflow_addon_sdk::ui_v1::PALETTE_QUERY_PARAM)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(MAX_QUERY_CHARS)
        .collect()
}

pub(crate) fn action_palette_fts(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let echo = palette_echo(params);
    let query = echo.trim();
    let (hits, outcome) = if query.chars().count() < crate::fts::MIN_TERM_CHARS {
        (Vec::new(), json!({"ok": true}))
    } else {
        match crate::fts::panel_search(ctx, query) {
            Ok((hits, true)) if hits.is_empty() => (hits, fail(&NotesError::IndexBuilding)),
            Ok((hits, _)) => (hits, json!({"ok": true})),
            // The answer still names the query, so the palette stops
            // waiting instead of running into its timeout.
            Err(e) => (Vec::new(), fail(&e)),
        }
    };
    send_state_patch(vec![set_op(SP_PALETTE_FTS, palette_answer(&echo, &hits))]);
    outcome
}

// =============================================================================
// Tests - shell structure (native target, no host calls)
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::{dialog_fragment, DialogOp, DialogSpec};
    use std::collections::BTreeSet;
    use tentaflow_sdk_spec::protocol::ui::bind::PathSegment;
    use tentaflow_sdk_spec::protocol::ui::walk::{
        validate_shell_tree, validate_tree, walk_component, walk_handler, Site, SiteField,
        TreeScope, TreeVisitor, WalkContext,
    };

    /// Discriminants of the manifest's local capabilities, resolved through
    /// the spec's variant table (its names are the manifest spelling).
    fn declared_local_kinds() -> BTreeSet<u16> {
        let manifest = include_str!("../manifest.toml");
        let line = manifest
            .lines()
            .skip_while(|l| l.trim() != "[local_capabilities]")
            .find(|l| l.trim_start().starts_with("declarations"))
            .expect("manifest declares local capabilities");
        line.split('"').skip(1).step_by(2).map(local_kind).collect()
    }

    /// Wire discriminant of a local action named as in the manifest.
    fn local_kind(name: &str) -> u16 {
        LocalAction::META
            .variants
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("unknown local capability '{name}'"))
            .discriminant
    }

    #[test]
    fn shell_passes_the_spec_walk_with_declared_capabilities_and_texts() {
        let report = validate_shell_tree(&shell("note_1_a", false)).expect("shell is valid");
        let declared = declared_local_kinds();
        for kind in &report.local_actions {
            assert!(
                declared.contains(kind),
                "manifest does not declare local action {kind}"
            );
        }
        assert!(!report.local_actions.contains(&local_kind("copy")));
        let en: serde_json::Map<String, JsonValue> =
            serde_json::from_str(include_str!("../i18n/en.json")).expect("json");
        for key in &report.i18n_keys {
            assert!(en.contains_key(key.as_str()), "missing i18n key '{key}'");
        }
        assert!(report.collection_refs.contains(COLLECTION_ID));
    }

    #[test]
    fn persisted_words_and_action_lanes_match_the_workspace_contract() {
        let shell = shell("", false);
        let report = validate_shell_tree(&shell).unwrap();
        for action in ["note_reissue", "new_note", "new_id_refresh", "tab_close"] {
            assert_eq!(
                report.backend_actions.get(action),
                Some(&crate::ui::action_lane(action)),
                "{action}"
            );
        }
        for name in [
            "show_ctx",
            "watch_panel",
            "pin",
            "folder_dialog",
            "tag_dialog",
            "search_words",
            "empty",
            "restore",
            "purge",
        ] {
            assert!(report.client_handlers.contains(name), "{name}");
        }
        for name in [
            "note_ctx",
            "set_pinned",
            "fts_search",
            "folder_dialog",
            "tag_dialog",
            "note_menu",
            "dialog_submit",
            "save_tag",
            "move_note",
            "trash_note",
            "restore_note",
            "purge_note",
            "empty_trash",
            JOB_DONE,
        ] {
            assert!(!report.backend_actions.contains_key(name), "{name}");
        }
        let decl = shell.ui.unwrap();
        for (path, values) in [
            (UI_SORT, &["updated", "created", "title"][..]),
            (UI_ED_MODE, &["visual", "source", "reading"][..]),
            (
                UI_CTX_TAB,
                &["links", "toc", "graph", "info", "history"][..],
            ),
        ] {
            let i = decl
                .persist
                .iter()
                .position(|p| p == &state_path(path))
                .unwrap();
            assert_eq!(
                decl.persist_shapes[i],
                PersistShape::Enum {
                    values: values.iter().map(|s| s.to_string()).collect()
                }
            );
        }
        for path in [
            UI_ED_CREATING,
            UI_NEW_SPENT,
            UI_TAB_CLOSING,
            UI_ED_ACCESS,
            UI_ED_VERSION,
        ] {
            assert!(!decl.persist.contains(&state_path(path)));
        }
        create_handler(NewNote::Link(bound("__item.title")))
            .validate()
            .unwrap();
    }

    #[test]
    fn fts_box_searches_while_typing_with_debounce_and_on_enter() {
        fn find_by_id(c: &Component, id: &str) -> Option<Component> {
            if c.id == id {
                return Some(c.clone());
            }
            let kids = match c.tag {
                ui::Box::TAG => ui::Box::try_from_component(c).ok().map(|b| b.children),
                _ => None,
            };
            for child in kids.into_iter().flatten() {
                if let Some(found) = find_by_id(&child, id) {
                    return Some(found);
                }
            }
            None
        }
        let pane = search_pane();
        let comp = find_by_id(&pane, "ws-fts-box").expect("ws-fts-box present");
        let box_spec = SearchBox::try_from_component(&comp).expect("SearchBox decode");
        assert_eq!(box_spec.debounce_ms, 250);
        assert!(box_spec.on_search_action_id.is_none());
        assert_eq!(box_spec.lane, None);
        let handlers = comp.handlers.as_ref().expect("handlers present");
        assert!(matches!(
            handlers.0.as_slice(),
            [(EventKind::Commit, Handler::Client { handler, .. })] if handler == rpc::SEARCH_WORDS.name()
        ));
    }

    #[test]
    fn reissue_bounds_and_eviction_keep_current_answers_and_open_tabs() {
        let nonce = "0123456789abcdef0123456789abcdef";
        let request = |ids: Vec<&str>| json!({"nonce":nonce,"doc_ids":ids, (UI_TABS):[{"id":"note_0","kind":"note"}]});
        assert!(reissue_ids(&request(vec!["note_0", "note_0"])).is_none());
        assert!(reissue_ids(&request(vec!["note_0.bad"])).is_none());
        assert!(reissue_ids(&request(vec!["note_0"; 17])).is_none());
        let params = request(vec!["note_a", "note_b"]);
        let (ids, n) = reissue_ids(&params).unwrap();
        let mut tab = TabRecord {
            locale: "en".into(),
            new_id: "note_c".into(),
            entries: (0..64).map(|i| (format!("note_{i}"), i == 17)).collect(),
        };
        assert_eq!(
            retry_ops(&ids, n),
            vec![
                handle_op(ids[0], &Issued::Retry, Some(n)),
                handle_op(ids[1], &Issued::Retry, Some(n)),
            ]
        );
        let mut ops = reserve_handles(&mut tab, &params, &ids, false);
        ops.push(handle_op(ids[0], &Issued::Retry, Some(n)));
        ops.push(handle_op(ids[1], &Issued::Handle(42), Some(n)));
        assert_eq!(ops[0], remove_handle("note_17"));
        assert_eq!(ops[1], remove_handle("note_1"));
        assert_eq!(tab.entries.len(), 64);
        assert!(tab.entries.iter().any(|(id, _)| id == "note_0"));
        let ui::PatchOpKind::Set {
            value: CborValue::Map(fields),
        } = &ops[3].op
        else {
            panic!("missing handle")
        };
        assert!(fields.contains(&(text("nonce"), text(nonce))));
        assert!(fields.contains(&(text("handle"), CborValue::U64(42))));
    }

    #[test]
    fn snippet_markdown_bolds_hits_and_escapes_the_rest() {
        let md = snippet_markdown(&[
            ("a *b* ".into(), false),
            ("match".into(), true),
            (" [x](y)".into(), false),
        ]);
        assert_eq!(md, "a \\*b\\* **match** \\[x\\]\\(y\\)");
    }

    #[test]
    fn titles_are_one_line_and_bounded() {
        assert_eq!(bounded_title("a\nb\r\nc"), "a b  c");
        assert_eq!(
            bounded_title(&"x".repeat(600)).chars().count(),
            MAX_TITLE_CHARS
        );
    }

    /// Whether a handler sends an action (directly or after a local step).
    #[derive(Default)]
    struct SendsAction(bool);

    impl TreeVisitor for SendsAction {
        fn handler(&mut self, h: &Handler, _site: &Site<'_>, _nested: bool, _ctx: &WalkContext) {
            self.0 |= !matches!(h, Handler::Local(_));
        }
    }

    /// Two-way fields whose edit nothing carries: a two-way bind on addon
    /// state writes the store only through an action fired by the same
    /// control, so without an input/change handler that sends one the typed
    /// value is lost. A Select reports a pick through both events.
    #[derive(Default)]
    struct UncarriedTwoWay(Vec<String>);

    impl TreeVisitor for UncarriedTwoWay {
        fn component(&mut self, c: &Component, _ctx: &WalkContext) {
            let Some(BindSpec::TwoWay { path }) = &c.bind else {
                return;
            };
            let client_root = matches!(
                path.segments.first(),
                Some(PathSegment::Key(root)) if root == "__ui" || root == "__draft"
            );
            let carried = c.handlers.as_ref().is_some_and(|h| {
                h.0.iter().any(|(kind, handler)| {
                    if !matches!(kind, EventKind::Input | EventKind::Change) {
                        return false;
                    }
                    let site = Site {
                        component: Some(c),
                        field: SiteField::Event(*kind),
                    };
                    let mut sends = SendsAction::default();
                    walk_handler(handler, &site, &mut sends);
                    sends.0
                })
            });
            if !client_root && !carried {
                self.0.push(c.id.clone());
            }
        }
    }

    /// Literal ids a fragment's handlers add to the tree's expanded set.
    #[derive(Default)]
    struct ExpandedAdds(Vec<CborValue>);

    impl TreeVisitor for ExpandedAdds {
        fn local_action(&mut self, a: &LocalAction, _site: &Site<'_>, _ctx: &WalkContext) {
            if let LocalAction::ListAdd {
                path,
                value: BindRef::Literal(v),
                ..
            } = a
            {
                if *path == state_path(UI_TREE_EXPANDED) {
                    self.0.push(v.clone());
                }
            }
        }
    }

    /// The meta row's menu and tags arrive in a slot fragment, which Core
    /// checks on every send: a handler past the limits (a `Match` in a list
    /// op was one) is refused and the note never opens.
    #[test]
    fn meta_row_parts_pass_the_fragment_check() {
        for fragment in [
            note_menu(Some("f1")),
            note_menu(None),
            tag_list(),
            folder_chip("note_row"),
            crate::ui_links::folder_row("note_row"),
            // A label badge carries no count and the encoded max 0.
            scope_badge("s", false, "private", None),
        ] {
            validate_tree(&fragment, TreeScope::Panel).expect("fragment is valid");
        }
    }

    #[test]
    fn saving_a_subfolder_expands_its_parent() {
        let spec = |target: &str| DialogSpec {
            op: DialogOp::FolderNew,
            target: target.into(),
            title_key: "notes.folders.new_child",
            message: None,
            text: Some(String::new()),
            destinations: None,
        };
        let adds = |target: &str| {
            let fragment = dialog_fragment(&spec(target), "token");
            validate_tree(&fragment, TreeScope::Panel).expect("dialog is valid");
            let mut v = ExpandedAdds::default();
            walk_component(&fragment, false, &mut v).expect("walk");
            v.0
        };
        assert_eq!(adds("f1"), vec![CborValue::Text("f1".into())]);
        assert!(adds("").is_empty(), "a root folder has no parent to expand");
    }

    #[test]
    fn dialog_fields_keep_what_the_user_typed() {
        let confirm = |op| DialogSpec {
            op,
            target: "f1".into(),
            title_key: "notes.dialog.delete",
            message: Some(t("notes.folders.delete_confirm")),
            text: None,
            destinations: None,
        };
        for spec in [
            confirm(DialogOp::FolderDelete),
            confirm(DialogOp::TagDelete),
            confirm(DialogOp::NoteTrash),
            confirm(DialogOp::NoteUnlink),
            DialogSpec {
                text: Some("old".into()),
                ..confirm(DialogOp::TagRename)
            },
            DialogSpec {
                destinations: Some(Vec::new()),
                ..confirm(DialogOp::NoteMove)
            },
            DialogSpec {
                op: DialogOp::FolderRename,
                target: "f1".into(),
                title_key: "notes.folders.rename",
                message: None,
                text: Some("Old".into()),
                destinations: None,
            },
            DialogSpec {
                op: DialogOp::FolderMove,
                target: "f1".into(),
                title_key: "notes.folders.move",
                message: None,
                text: None,
                destinations: Some(Vec::new()),
            },
        ] {
            let fragment = dialog_fragment(&spec, "token");
            validate_tree(&fragment, TreeScope::Panel).expect("dialog is valid");
            let mut v = UncarriedTwoWay::default();
            walk_component(&fragment, false, &mut v).expect("walk");
            assert!(v.0.is_empty(), "edits of {:?} never reach the store", v.0);
        }
    }
}
