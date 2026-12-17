// =============================================================================
// File: addons/notes/src/ui_workspace.rs
// Purpose: the Notes workspace (mockups n01/n09): the panel shell (sidebar
//          with views, folders, tags and the note list over the `notes`
//          collection; note tabs, Search and Graph tabs; the work area and
//          the context panel), the palette, the shortcuts, the editor slot
//          (a collaborative RichEditor bound to the note's room; the text
//          never passes through the addon) and every workspace action -
//          open, draft, wiki-link open, pin, move, trash, restore, purge,
//          folder and tag operations (long ones as jobs), FTS and the
//          palette's full-text source. Browser-only interactions (views, filters, tabs, panes,
//          panel toggles) are local actions on `__ui`.
// Example: ui_workspace::send_shell(&drafts::reserve(&ctx)?);
//          ui_workspace::render_context(&ctx, active_tab(&params));
// =============================================================================

use crate::errors::NotesError;
use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{
    self as ui, bound, collection_count, collection_field, lit, lit_value, match_ref, state_path,
};
use tentaflow_addon_sdk::ui_v1::{
    Accessibility, BadgeVariant, BindRef, BindSpec, BoxStyle, Button, ButtonSize, ButtonVariant,
    CachePolicy, Callout, Chip, ChipVariant, CollectionDecl, CollectionDerive, CollectionQuery,
    Command, Component, Density, DimensionToken, EmptyState, EmptyStateVariant, EventKind, Handler,
    HandlerMap, IconButton, IconName, InlineBadge, Input, InputSize, InputType, InputVariant,
    Inspector, List,
    ListOrientation, LocalAction, Markdown, MarkdownFeature, MenuButton, MenuItem, MenuPlacement,
    Modal, ModalSize, PaletteBackend, PaletteCommand, PaletteDecl, PaletteSource, PanelShell,
    PersistField, PersistShape,
    QueryCondition, QueryOp, QuerySortKey, QuerySortPreset, SearchBox, SearchVariant, Select,
    SelectOption, SelectValue, ShortcutDecl, Sidebar, SidebarItem, SlotDecl, SlotDefault,
    SlotSemantics, SlotVisibility, SortDirection, Split, SplitDivider, SplitOrientation, SplitSize,
    StateCondition, StatePatch, TemplateDecl, TextStyle, Tone, Tree, TreeVariant, UiDecl,
    UiPayload, Value as CborValue, ValueFormat,
};

use tentaflow_addon_sdk::{collab_open, CollabAccess};

use crate::db::{self, NoteDetail, UserCtx};
use crate::jobs::{self, Job};
use crate::ui::{
    active_tab, add_tab, backend_handler, button, column, delete_state, desktop_only, entry, fail,
    follow_active, glyph, icon, in_zone, lit_bool, local, on, open_note_handler, open_note_literal,
    pane_visible, param_str, phone_only, responsive_row, row, scope_badge, send_command, send_slot,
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
/// Meta row under the note's title (author, save state, sharing, folder,
/// tags, the note menu), drawn by the editor beside its title.
const SLOT_ED_META: &str = "ws-ed-meta-ctx";
/// Right of the note's title: the pin.
const SLOT_ED_ASIDE: &str = "ws-ed-aside";
const SLOT_DIALOG: &str = "ws-dialog";

const TPL_TAB: &str = "ws-tab";
const TPL_NOTE_ROW: &str = "ws-note-row";
const TPL_TAG_ROW: &str = "ws-tag-row";
const TPL_FTS_ROW: &str = "ws-fts-row";
const TPL_SCOPE_FOLDER: &str = "ws-ph-folder";

const TAGS_COLLECTION: &str = "tags";
const MAX_TAG_ROWS: u32 = 200;
const NOTES_MAX: u32 = 10_000;
/// Height of a note-list row: a title line and two preview lines.
const NOTE_ROW_PX: u32 = 76;

// Browser-only paths.
const UI_SIDE_OPEN: &str = "__ui.side_open";
const UI_CTX_OPEN: &str = "__ui.ctx_open";
const UI_SIDE_WIDTH: &str = "__ui.side_width";
const UI_CTX_WIDTH: &str = "__ui.ctx_width";
const UI_TREE_EXPANDED: &str = "__ui.tree_expanded";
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
pub(crate) const UI_FOLDER: &str = "__ui.folder";
pub(crate) const UI_TAG: &str = "__ui.tag";
const UI_FILTER_TEXT: &str = "__ui.filter_text";
/// The list's view: one map written by one step (`view` names it, the
/// flags filter the list; an absent flag switches its condition off).
const UI_Q: &str = "__ui.q";
const UI_Q_TRASHED: &str = "__ui.q.trashed";
const UI_Q_PINNED: &str = "__ui.q.pinned";
const UI_Q_MINE: &str = "__ui.q.mine";
const UI_Q_SHARED: &str = "__ui.q.shared";
const UI_V_ALL: &str = "__ui.q.all";
const UI_VIEW: &str = "__ui.q.view";
const VIEW_ALL: &str = "all";
const VIEW_PINNED: &str = "pinned";
const VIEW_MINE: &str = "mine";
const VIEW_SHARED: &str = "shared";
const VIEW_TRASH: &str = "trash";
const VIEW_FOLDER: &str = "folder";
const VIEW_TAG: &str = "tag";
const UI_SEARCH_FTS: &str = "__ui.search_fts";
const UI_SEARCH_SEM: &str = "__ui.search_sem";
const UI_FTS_QUERY: &str = "__ui.fts_query";
const UI_FTS_PICK: &str = "__ui.fts_pick";
/// Id of the note a clicked wiki-link names, written by the editor.
const UI_LINK_TARGET: &str = "__ui.link_target";
const UI_DLG_TEXT: &str = "__ui.dlg_text";
const UI_DLG_TARGET: &str = "__ui.dlg_target";

/// The editor's view mode and save state, kept by the browser.
const UI_ED_MODE: &str = "__ui.ed_mode";
const UI_ED_STATUS: &str = "__ui.ed_status";
/// True while the editor's text has focus (written by the browser).
const UI_ED_FOCUS: &str = "__ui.ed_focus";
/// Version of the open note picked in its history (per note: a version id
/// names one note's document only).
pub(crate) const UI_ED_VERSION: &str = "__ui.ed_version";
pub(crate) const UI_ED_ACCESS: &str = "__ui.ed_access";
const UI_ED_CREATING: &str = "__ui.ed_creating";
const UI_NEW_SPENT: &str = "__ui.ws.new_spent";
const UI_TAB_CLOSING: &str = "__ui.tab_closing";

pub(crate) const SP_ED_HANDLES: &str = "ed.handles";
/// Folder id of the open note (null at the root), named in the meta row
/// through the folders collection.
const SP_ED_FOLDER: &str = "ed.folder";
/// `{<note_id>: true}` for drafts whose first edit created the note
/// ([`note_created`]); a draft's note controls show under its entry.
const SP_ED_CREATED: &str = "ed.created";
/// Tags of a note as the meta row lists them, per note id; the feed fan-out
/// patches them when the index re-derives a note's tags.
const SP_ED_TAGS: &str = "ed.tags";
const SP_FTS: &str = "search.fts";
const SP_PALETTE_FTS: &str = "palette.fts";
const SP_JOB_RUNNING: &str = "jobs.running";
/// Starting text of the dialog's name field; the field edits `UI_DLG_TEXT`.
const SP_DLG_TEXT: &str = "dlg.text";

/// Completion action of the workspace jobs; Core alone calls it, so no
/// handler of the panel may name it.
pub(crate) const JOB_DONE: &str = "job_done";

/// Folder choice standing for the root (a Select needs a non-null value).
const ROOT_TARGET: &str = "__root";

const MAX_TITLE_CHARS: usize = 512;
const MAX_TAGS: usize = 32;
const MAX_TAG_CHARS: usize = 64;
const MAX_QUERY_CHARS: usize = 256;
const PALETTE_HITS: usize = 20;

fn text(s: &str) -> CborValue {
    CborValue::Text(s.to_string())
}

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
fn full_height_column(id: &str, children: Vec<Component>, zone: Option<&str>) -> Component {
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
        (crate::ui_links::UI_CTX_TAB, crate::ui_links::ctx_tab_shape()),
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
    let layout = full_height_column(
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
            crate::ui_share::share_modal_component(),
        ],
        None,
    );
    let mut initial_state = vec![
        entry(crate::folders::TREE_PATH, CborValue::Array(Vec::new())),
        entry(SP_ED_HANDLES, CborValue::Map(Vec::new())),
        entry(SP_ED_FOLDER, CborValue::Null),
        entry(crate::ui::SP_STATUS_ON, CborValue::Bool(false)),
        entry(SP_ED_CREATED, CborValue::Map(Vec::new())),
        entry(SP_ED_TAGS, CborValue::Map(Vec::new())),
        entry(
            SP_FTS,
            CborValue::Map(vec![
                (text("query"), text("")),
                (text("items"), CborValue::Array(Vec::new())),
            ]),
        ),
        entry(SP_JOB_RUNNING, CborValue::Bool(false)),
        entry(SP_DLG_TEXT, text("")),
    ];
    if !new_id.is_empty() {
        initial_state.push(entry(crate::ui::SP_NEW_ID, text(new_id)));
    }
    initial_state.extend(crate::ui_graph::initial_graph_state());
    initial_state.extend(crate::ui_search::initial_search_state());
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
            filled_slot_static_side(),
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
                editor_fragment(stt),
            ),
            SlotDecl {
                id: crate::ui_links::SLOT_CTX.into(),
                semantics: SlotSemantics::SidePanel,
                default_state: SlotDefault::Static {
                    fragment: crate::ui_links::ctx_frame(None),
                },
                cache_policy: CachePolicy::None,
                visibility: SlotVisibility::Conditional {
                    path: state_path(UI_CTX_OPEN),
                },
                max_payload_bytes: None,
                owner: None,
            },
            filled_slot(
                crate::ui_links::SLOT_CTX_BODY,
                SlotSemantics::TabPane,
                SlotVisibility::Always,
            ),
            filled_slot(
                crate::ui_links::SLOT_CTX_BODY_READ,
                SlotSemantics::TabPane,
                SlotVisibility::Always,
            ),
            // The editor supplies these hosts inside its title bar.
            filled_slot(SLOT_ED_META, SlotSemantics::Custom, SlotVisibility::Always),
            static_slot(SLOT_ED_ASIDE, SlotSemantics::Custom, aside_fragment()),
            filled_slot(
                crate::ui_search::SLOT_RESULTS,
                SlotSemantics::MainContent,
                SlotVisibility::Always,
            ),
            filled_slot(
                crate::ui_graph::SLOT_DETAIL,
                SlotSemantics::SidePanel,
                SlotVisibility::Always,
            ),
            modal_slot(SLOT_DIALOG),
            modal_slot(crate::ui_share::SLOT_SHARE_BODY),
            modal_slot(crate::ui_share::SLOT_SHARE_FOOT),
        ],
        initial_state,
        // A Modal renders open; the panel starts with both closed.
        initial_commands: vec![
            Command::HideModal {
                slot_id: SLOT_DIALOG.into(),
            },
            Command::HideModal {
                slot_id: crate::ui_share::SLOT_SHARE_BODY.into(),
            },
        ],
        ui: Some(UiDecl {
            defaults: vec![
                ui_default(UI_SIDE_OPEN, CborValue::Bool(true)),
                ui_default(UI_CTX_OPEN, CborValue::Bool(true)),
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
                ui_default(UI_ED_MODE, text("visual")),
                ui_default(
                    crate::ui_links::UI_CTX_TAB,
                    text(crate::ui_links::CTX_TAB_LINKS),
                ),
                ui_default(UI_PH, PhoneZone::List.value()),
            ]
            .into_iter()
            .chain(crate::ui_graph::ui_defaults())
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
                id: crate::ui_links::TPL_OUT_ROW.into(),
                root: crate::ui_links::out_row_template(),
            },
        ],
        collections: vec![
            CollectionDecl {
                id: crate::feed::COLLECTION_ID.into(),
                max_items: NOTES_MAX,
                derive: None,
            },
            CollectionDecl {
                id: crate::folders::COLLECTION_ID.into(),
                max_items: crate::folders::COLLECTION_MAX,
                derive: None,
            },
            CollectionDecl {
                id: TAGS_COLLECTION.into(),
                max_items: MAX_TAG_ROWS,
                derive: Some(CollectionDerive {
                    source: crate::feed::COLLECTION_ID.into(),
                    field: "tags".into(),
                    conditions: vec![not_trashed()],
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

fn filled_slot_static_side() -> SlotDecl {
    SlotDecl {
        id: SLOT_SIDE.into(),
        semantics: SlotSemantics::SidePanel,
        default_state: SlotDefault::Static {
            fragment: sidebar_fragment(),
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
                collection_id: crate::feed::COLLECTION_ID.into(),
                title_field: "title".into(),
                subtitle_field: Some("owner_name".into()),
                conditions: vec![not_trashed()],
                handler: open_note_handler(bound("__item.id")),
            },
            PaletteSource {
                id: "folders".into(),
                label: t("notes.palette.folders"),
                collection_id: crate::folders::COLLECTION_ID.into(),
                title_field: "title".into(),
                subtitle_field: None,
                conditions: Vec::new(),
                handler: sequence(folder_scope_steps(Some(bound("__item.id")))),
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
    create_handler(None)
}

/// A link row can outlive its resolution. The collection learns of a
/// newly created target before the source note's links are indexed again.
pub(crate) fn link_creation_visible(title: BindRef) -> BindRef {
    let matches = collection_count(
        crate::feed::COLLECTION_ID,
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
pub(crate) fn create_handler(title: Option<BindRef>) -> Handler {
    let refresh = || backend_handler("new_id_refresh", Vec::new(), &[UI_NEW_SPENT]);
    let mut steps = vec![
        set_from(UI_NEW_SPENT, bound(crate::ui::SP_NEW_ID)),
        set_from(UI_ED_CREATING, bound(crate::ui::SP_NEW_ID)),
    ];
    let (kind, extra) = if let Some(title) = title {
        steps.push(set_from(crate::ui_links::UI_LINK_TITLE, title));
        (TAB_NOTE, crate::ui_links::UI_LINK_TITLE)
    } else {
        (TAB_DRAFT, UI_FOLDER)
    };
    steps.extend([
        add_tab(bound(crate::ui::SP_NEW_ID), kind),
        follow_active(),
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
    steps.push(backend_handler("fts_search", Vec::new(), &[]));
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
        crate::ui_graph::refresh_handler(),
    ])
}

/// What becomes of the tab that just became active (a click, Enter, the
/// neighbour of a closed one): the graph reloads, a note loads, the search
/// keeps its state. No Sequence inside, so it can follow a step of one.
fn tab_activate_handler() -> Handler {
    let is = |tab: &str| StateCondition::Equals {
        path: state_path(UI_ACTIVE_TAB),
        value: CborValue::Text(tab.into()),
    };
    local(LocalAction::Conditional {
        when: is(TAB_GRAPH),
        then: Box::new(crate::ui_graph::refresh_handler()),
        else_branch: Some(Box::new(local(LocalAction::Conditional {
            when: is(TAB_SEARCH),
            then: Box::new(local(LocalAction::Noop)),
            else_branch: Some(Box::new(backend_handler(
                "note_ctx",
                Vec::new(),
                &[UI_ACTIVE_TAB],
            ))),
        }))),
    })
}

/// The `__ui.q` map of view `view`. The trash flag is always present: the
/// list shows trashed notes only in the trash.
fn view_value(view: &str) -> CborValue {
    let mut entries = vec![
        (text("view"), text(view)),
        (text("trashed"), CborValue::Bool(view == VIEW_TRASH)),
    ];
    let flag = match view {
        VIEW_ALL => Some("all"),
        VIEW_PINNED => Some("pinned"),
        VIEW_MINE => Some("mine"),
        VIEW_SHARED => Some("shared"),
        _ => None,
    };
    if let Some(flag) = flag {
        entries.push((text(flag), CborValue::Bool(true)));
    }
    CborValue::Map(entries)
}

/// Steps switching the list to `view`; the folder and tag scopes are
/// dropped.
fn view_steps(view: &str) -> Vec<Handler> {
    vec![
        set_state(UI_Q, view_value(view)),
        delete_state(UI_FOLDER),
        delete_state(UI_TAG),
    ]
}

/// The folder chosen (in the tree, which writes it itself, or `value` from
/// the palette) becomes the scope: every other view flag is dropped.
fn folder_scope_steps(value: Option<BindRef>) -> Vec<Handler> {
    let mut steps = vec![
        set_state(UI_Q, view_value(VIEW_FOLDER)),
        delete_state(UI_TAG),
    ];
    if let Some(v) = value {
        steps.push(set_from(UI_FOLDER, v));
    }
    steps
}

/// The tag chosen (by the list, or `value` from the palette) becomes the
/// scope.
fn tag_scope_steps(value: Option<BindRef>) -> Vec<Handler> {
    let mut steps = vec![
        set_state(UI_Q, view_value(VIEW_TAG)),
        delete_state(UI_FOLDER),
    ];
    if let Some(v) = value {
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
                    count: Some(collection_count(crate::feed::COLLECTION_ID, count)),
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
        dialog_opener(backend_handler(
            "folder_dialog",
            vec![("id", text("new_root"))],
            &[],
        )),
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
            menu_item("delete", "notes.folders.delete", IconName::Trash, true),
        ]),
    }
    .into_component("ws-folder-tree")
    .expect("Tree encode");
    let mut handlers = on(EventKind::Select, sequence(folder_scope_steps(None)));
    handlers.0.push((
        EventKind::ContextMenu,
        dialog_opener(backend_handler("folder_dialog", Vec::new(), &[])),
    ));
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
            empty_hint(
                "ws-folders-empty",
                "notes.folders.empty",
                crate::folders::COLLECTION_ID,
            ),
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

fn tags_section() -> Component {
    let menu = menu_button(
        "ws-tag-menu",
        "notes.tags.menu",
        vec![
            menu_item("rename", "notes.tags.rename", IconName::Edit, false),
            menu_item("delete", "notes.tags.delete", IconName::Trash, true),
        ],
        dialog_opener(backend_handler("tag_dialog", Vec::new(), &[UI_TAG])),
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
            vec![menu],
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
            then: Box::new(backend_handler("empty_trash", Vec::new(), &[])),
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

/// The scope of the note list: the view's flags, the folder and the tag.
fn view_conditions() -> Vec<QueryCondition> {
    vec![
        cond("trashed", QueryOp::Eq, bound(UI_Q_TRASHED)),
        cond("pinned", QueryOp::Eq, bound(UI_Q_PINNED)),
        cond("is_owner", QueryOp::Eq, bound(UI_Q_MINE)),
        cond("is_owner", QueryOp::Ne, bound(UI_Q_SHARED)),
        // A folder lists its whole subtree, so the count matches the tree's.
        cond(
            "folder_id",
            QueryOp::In,
            collection_field(crate::folders::COLLECTION_ID, UI_FOLDER, "subtree"),
        ),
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
            case(
                VIEW_FOLDER,
                collection_field(crate::folders::COLLECTION_ID, UI_FOLDER, "name"),
            ),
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
    collection_count(crate::feed::COLLECTION_ID, view_conditions())
}

fn count_text(id: &str) -> Component {
    text_c(id, view_count(), TextStyle::Caption, Some(Tone::Muted))
}

/// The list's title with its counter (N01 `Wszystkie notatki 2 431`).
fn list_head(suffix: &str) -> Component {
    let id = |base: &str| format!("{base}{suffix}");
    desktop_group(
        &id("ws-list-head"),
        vec![
            text_c(
                &id("ws-list-title"),
                view_title(),
                TextStyle::BodyXsStrong,
                None,
            ),
            count_text(&id("ws-list-count")),
        ],
    )
}

/// The note list of the sidebar; `suffix` tells the copy shown in the
/// beside layout apart (component ids are unique per panel).
fn note_list(suffix: &str) -> Component {
    let id = |base: &str| format!("{base}{suffix}");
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
    .into_component(id("ws-note-list-empty"))
    .expect("EmptyState encode");
    let mut list = List {
        items_path: state_path(""),
        item_template_id: TPL_NOTE_ROW.into(),
        divider: true,
        density: Density::Compact,
        virtualize: true,
        empty_state: Some(empty),
        max_visible: None,
        collection_id: Some(crate::feed::COLLECTION_ID.into()),
        query: Some(query),
        row_height_px: Some(NOTE_ROW_PX),
        selected_path: Some(state_path(UI_LIST_SELECTED)),
        orientation: None,
    }
    .into_component(id("ws-note-list"))
    .expect("List encode");
    // A plain click opens the note in the current tab, Ctrl/Cmd+click or
    // the middle button in a new one (NOTATKI_PLAN, workspace).
    let mut handlers = on(
        EventKind::ItemClick,
        crate::ui::open_note_here_handler(bound(UI_LIST_SELECTED)),
    );
    handlers.0.push((
        EventKind::ItemAuxClick,
        open_note_handler(bound(UI_LIST_SELECTED)),
    ));
    list.handlers = Some(handlers);
    let list = with_a11y(tested(list, &id("ws-note-list")), "notes.workspace.list");
    // A virtual list needs a bounded viewport: the rest of the column's
    // height (N01: the list runs to the bottom of the panel).
    filling(column(
        &id("ws-note-list-viewport"),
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

/// Filter, sort and the note list: under the navigation, or beside it
/// (`__ui.side_beside`). Both copies exist and one is shown, since a layout
/// cannot move a component; the hidden list renders only its first rows.
fn list_block(suffix: &str, beside: bool) -> Component {
    let id = |base: &str| format!("{base}{suffix}");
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
    .into_component(id("ws-filter"))
    .expect("SearchBox encode");
    filter.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_FILTER_TEXT),
    });
    let filter = with_a11y(tested(filter, &id("ws-filter")), "notes.workspace.filter");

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
    .into_component(id("ws-sort"))
    .expect("MenuButton encode");
    sort.handlers = Some(on(EventKind::Select, local(LocalAction::Noop)));
    let sort = with_a11y(tested(sort, &id("ws-sort")), "notes.workspace.sort");

    // N01: the filter and the sort share one row under the list's title.
    let tools = ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: vec![sized(&id("ws-filter-box"), filter, None), sort],
        style: None,
        direction: Some(ui::FlexDirection::Row),
        gap: Some(ui::Spacing::Xs),
        align: Some(ui::FlexAlign::Center),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component(id("ws-list-tools"))
    .expect("Box encode");
    let mut head = ui::Box::try_from_component(&column(
        &id("ws-list-top"),
        vec![list_head(suffix), tools],
        ui::Spacing::Sm,
    ))
    .expect("Box decode");
    head.padding = Some(ui::Spacing::Sm);
    let head = head.into_component(id("ws-list-top")).expect("Box encode");
    let mut block = ui::Box::try_from_component(&column(
        &id("ws-list-block"),
        vec![head, note_list(suffix)],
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
    let mut block = filling(
        block
            .into_component(id("ws-list-block"))
            .expect("Box encode"),
    );
    block.bind = Some(BindSpec::Show {
        path: state_path(UI_SIDE_BESIDE),
        negate: !beside,
    });
    tested(block, &id("ws-list-block"))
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
                vec![(
                    "count",
                    collection_count(crate::feed::COLLECTION_ID, count_conds),
                )],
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
        collection_id: Some(crate::folders::COLLECTION_ID.into()),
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

fn sidebar_fragment() -> Component {
    let layout = icon_button(
        "ws-side-layout",
        IconName::GridRows,
        "notes.workspace.side_layout",
        local(LocalAction::Toggle {
            path: state_path(UI_SIDE_BESIDE),
        }),
    );
    // N01: the module's name, a new note and the layout switch.
    let desk_head = spread_row(
        "ws-side-head",
        vec![text_c(
            "ws-side-title",
            t("notes.list.title"),
            TextStyle::BodySmStrong,
            None,
        )],
        vec![new_note_icon("ws-new-note"), layout],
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
            new_note_icon("ws-phone-new"),
        ],
        phone_only(),
    );
    let phone_head = column_head(phone_head);
    // N01: the views, folders and tags scroll on their own above the list,
    // which keeps the rest of the column.
    let mut scopes = ui::Box::try_from_component(&column(
        "ws-scopes",
        vec![views_section(), folders_section(), tags_section()],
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
            scopes,
            trash_bar(),
            job_progress(),
            list_block("", false),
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
    let nav = nav.into_component("ws-side-nav").expect("Box encode");
    let mut side = ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children: vec![nav, list_block("-beside", true)],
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
    side = tested(side, "ws-sidebar");
    side
}

// =============================================================================
// Templates
// =============================================================================

/// One tab of the bar: its label by kind (a note's title, "Nowa notatka"
/// before the first save, "Bez tytułu" for an empty title, Search, Graph)
/// and its close button. A click on the row activates it through the
/// strip's `item_click`; the close button's click is its own.
fn tab_template() -> Component {
    let title = collection_field(crate::feed::COLLECTION_ID, "__item.id", "title");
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
        collection_count(crate::feed::COLLECTION_ID, Vec::new()),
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
            follow_active(),
            tab_activate_handler(),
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
        children: vec![title, tested(pin, "ws-row-pin"), shared, date],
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
    let folder = collection_field(crate::folders::COLLECTION_ID, "__item.folder_id", "title");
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
        sequence(vec![follow_active(), tab_activate_handler()]),
    ));
    let strip = with_a11y(tested(strip, "ws-tab-strip"), "notes.workspace.tabs");
    // A phone shows one note at a time (N10): its title and save state stand
    // where the tabs are.
    let phone_title = shown_when(
        tested(
            column(
                "ws-phone-ed-title",
                vec![
                    clamped(
                        "ws-phone-ed-name",
                        collection_field(crate::feed::COLLECTION_ID, UI_ACTIVE_TAB, "title"),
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
                3,
            ),
            keep_width(
                phone_group(
                    "ws-tabbar-ctx",
                    vec![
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
                2,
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

/// The panes of the work area, one shown per active tab: search, graph, or
/// the note (its editor beside its context panel). The editor slot is a pane
/// of the split itself, so nothing frames it.
fn stage_fragment() -> Component {
    let search_pane = shown_when(
        tested(search_pane(), "ws-search-pane"),
        pane_visible(TAB_SEARCH),
    );
    let graph_pane = shown_when(
        tested(crate::ui_graph::graph_view_component(), "ws-graph-pane"),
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
    let mut bar = bar;
    bar.bind = Some(BindSpec::Show {
        path: state_path(UI_ED_FOCUS),
        negate: true,
    });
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
        on_search_action_id: Some("fts_search".into()),
        lane: Some(crate::ui::action_lane("fts_search")),
        size: None,
        icon: None,
    }
    .into_component("ws-fts-box")
    .expect("SearchBox encode");
    fts_box.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_FTS_QUERY),
    });
    fts_box.handlers = Some(HandlerMap(vec![
        (
            EventKind::Input,
            local(LocalAction::Debounce {
                ms: 250,
                then: Box::new(backend_handler("fts_search", Vec::new(), &[])),
            }),
        ),
        (
            EventKind::Change,
            backend_handler("fts_search", Vec::new(), &[]),
        ),
    ]));
    let fts_box = with_a11y(
        tested(fts_box, "ws-fts-box"),
        "notes.search.words_placeholder",
    );

    let mut hits = List {
        items_path: state_path(&format!("{SP_FTS}.items")),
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
    let meaning_mode = with_visible_bound(
        column(
            "ws-sem",
            vec![
                crate::ui_search::search_hero_component(),
                tested(
                    Inspector {
                        title: t("notes.search.words_results"),
                        content_slot: crate::ui_search::SLOT_RESULTS.into(),
                        actions: Vec::new(),
                        tabs: None,
                        collapsible: false,
                    }
                    .into_component("ws-sem-results")
                    .expect("Inspector encode"),
                    "ws-sem-results",
                ),
            ],
            ui::Spacing::Sm,
        ),
        UI_SEARCH_SEM,
    );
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

/// Menu handler opening a dialog: the fields the dialog edits live under
/// `__ui`, which the addon cannot write, so they are reset here before the
/// request. The name field takes its starting text on first focus.
fn dialog_opener(open: Handler) -> Handler {
    sequence(vec![
        delete_state(UI_DLG_TEXT),
        set_state(UI_DLG_TARGET, text(ROOT_TARGET)),
        open,
    ])
}

fn dialog_modal() -> Component {
    tested(
        Modal {
            title: bound("dlg.title"),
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

/// What a dialog does when submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogOp {
    FolderNew,
    FolderRename,
    FolderMove,
    FolderDelete,
    TagRename,
    TagDelete,
    NoteMove,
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
            DialogOp::NoteTrash => "note_trash",
        }
    }

    fn parse(s: &str) -> Option<DialogOp> {
        [
            DialogOp::FolderNew,
            DialogOp::FolderRename,
            DialogOp::FolderMove,
            DialogOp::FolderDelete,
            DialogOp::TagRename,
            DialogOp::TagDelete,
            DialogOp::NoteMove,
            DialogOp::NoteTrash,
        ]
        .into_iter()
        .find(|op| op.id() == s)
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
            op if op.destructive() => "notes.dialog.delete",
            _ => "notes.dialog.save",
        }
    }
}

struct DialogSpec {
    op: DialogOp,
    /// Folder id / tag the dialog acts on ("" for a root folder).
    target: String,
    title_key: &'static str,
    message: Option<BindRef>,
    text: Option<String>,
    /// Folder choices of a move: (id, name), root first.
    folders: Option<Vec<(String, String)>>,
}

fn dialog_fragment(spec: &DialogSpec) -> Component {
    let mut children = Vec::new();
    if let Some(m) = &spec.message {
        children.push(text_c("ws-dlg-message", m.clone(), TextStyle::Body, None));
    }
    if spec.text.is_some() {
        let mut input = Input {
            r#type: InputType::Text,
            bind_path: state_path(UI_DLG_TEXT),
            placeholder: Some(t("notes.dialog.name")),
            label: None,
            hint: None,
            leading_icon: None,
            trailing_icon: None,
            prefix: None,
            suffix: None,
            validators: Vec::new(),
            max_length: Some(crate::folders::NAME_MAX_CHARS as u16),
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
        .into_component("ws-dlg-input")
        .expect("Input encode");
        // Two-way binding writes the store only on a client-owned root; on
        // addon state it rides the action of the same event, and this field
        // fires none, so the typed name would never reach the store. The
        // field therefore edits `__ui`, which only the browser may write: the
        // opening menu clears it and the first focus (the dialog focuses the
        // field on open) copies in the starting text the addon sent.
        input.bind = Some(BindSpec::TwoWay {
            path: state_path(UI_DLG_TEXT),
        });
        input.handlers = Some(on(
            EventKind::Focus,
            local(LocalAction::Conditional {
                when: StateCondition::Equals {
                    path: state_path(UI_DLG_TEXT),
                    value: CborValue::Null,
                },
                then: Box::new(set_from(UI_DLG_TEXT, bound(SP_DLG_TEXT))),
                else_branch: None,
            }),
        ));
        children.push(with_a11y(
            tested(input, "ws-dlg-input"),
            "notes.dialog.name",
        ));
    }
    if let Some(folders) = &spec.folders {
        let options = folders
            .iter()
            .map(|(id, name)| SelectOption {
                value: SelectValue::Text(id.clone()),
                label: if id == ROOT_TARGET {
                    t("notes.folders.root")
                } else {
                    lit(name)
                },
                icon: None,
                disabled: false,
                group_id: None,
                description: None,
            })
            .collect();
        let mut select = Select {
            bind_path: state_path(UI_DLG_TARGET),
            options,
            placeholder: None,
            label: Some(t("notes.dialog.target")),
            searchable: true,
            clearable: false,
            virtualize: false,
            disabled: None,
            size: InputSize::Md,
            groups: None,
        }
        .into_component("ws-dlg-target")
        .expect("Select encode");
        // Same rule as the name field: the opening menu sets the root.
        select.bind = Some(BindSpec::TwoWay {
            path: state_path(UI_DLG_TARGET),
        });
        children.push(tested(select, "ws-dlg-target"));
    }
    let mut submit_handler = backend_handler(
        "dialog_submit",
        vec![("op", text(spec.op.id())), ("target", text(&spec.target))],
        &[UI_DLG_TEXT, UI_DLG_TARGET],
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
        ButtonVariant::Primary,
        if spec.op.destructive() {
            Tone::Critical
        } else {
            Tone::Primary
        },
        None,
        submit_handler,
    );
    let cancel = button(
        "ws-dlg-cancel",
        t("notes.dialog.cancel"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        None,
        local(LocalAction::HideModal {
            slot_id: SLOT_DIALOG.into(),
        }),
    );
    children.push(with_visible_bound(
        tested(
            text_c(
                "ws-dlg-error",
                bound("dlg.error"),
                TextStyle::Caption,
                Some(Tone::Critical),
            ),
            "ws-dlg-error",
        ),
        "dlg.error_shown",
    ));
    children.push(row("ws-dlg-actions", vec![cancel, submit]));
    tested(column("ws-dlg", children, ui::Spacing::Md), "ws-dlg")
}

fn open_dialog(spec: DialogSpec) {
    let overlay = vec![
        entry("dlg.title", text(&tr(spec.title_key))),
        entry(SP_DLG_TEXT, text(spec.text.as_deref().unwrap_or(""))),
        entry("dlg.error", text("")),
        entry("dlg.error_shown", CborValue::Bool(false)),
    ];
    send_slot(SLOT_DIALOG, dialog_fragment(&spec), Some(overlay));
    send_command(Command::ShowModal {
        slot_id: SLOT_DIALOG.into(),
    });
    if spec.text.is_some() {
        // The field's first focus fills it with the starting text.
        send_command(Command::Focus {
            component_id: "ws-dlg-input".into(),
        });
    }
}

fn dialog_error(e: &NotesError) -> JsonValue {
    crate::ui::log_error(e);
    send_state_patch(vec![
        set_op("dlg.error", text(&crate::ui::error_text_plain(e))),
        set_op("dlg.error_shown", CborValue::Bool(true)),
    ]);
    json!({"ok": false, "error": e.key()})
}

fn close_dialog() {
    send_command(Command::HideModal {
        slot_id: SLOT_DIALOG.into(),
    });
}

/// Folder menu: the dialog of the chosen item for the selected folder.
pub(crate) fn action_folder_dialog(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let item = param_str(params, "id").unwrap_or("");
    let selected = param_str(params, "node_id");
    let folders = match crate::folders::tree_of(&ctx.user_id) {
        Ok(f) => f,
        Err(e) => return fail(&e),
    };
    let name_of = |id: &str| folders.iter().find(|f| f.id == id).map(|f| f.name.clone());
    if item == "new_root" {
        open_dialog(DialogSpec {
            op: DialogOp::FolderNew,
            target: String::new(),
            title_key: "notes.folders.new_root",
            message: None,
            text: Some(String::new()),
            folders: None,
        });
        return json!({"ok": true});
    }
    let Some(folder) = selected.filter(|id| name_of(id).is_some()) else {
        crate::ui::show_error_text(t("notes.folders.none_selected"));
        return json!({"ok": false, "error": "no folder selected"});
    };
    let name = name_of(folder).unwrap_or_default();
    let spec = match item {
        "new_child" => DialogSpec {
            op: DialogOp::FolderNew,
            target: folder.to_string(),
            title_key: "notes.folders.new_child",
            message: Some(t_with(
                "notes.folders.new_child_in",
                vec![("name", lit(&name))],
            )),
            text: Some(String::new()),
            folders: None,
        },
        "rename" => DialogSpec {
            op: DialogOp::FolderRename,
            target: folder.to_string(),
            title_key: "notes.folders.rename",
            message: None,
            text: Some(name),
            folders: None,
        },
        "move" => {
            // Neither the folder nor anything under it can be its parent.
            let parents: Vec<(String, Option<String>)> = folders
                .iter()
                .map(|f| (f.id.clone(), f.parent_id.clone()))
                .collect();
            let own = crate::folders::subtree(&parents, folder);
            let mut choices = vec![(ROOT_TARGET.to_string(), String::new())];
            choices.extend(
                folders
                    .iter()
                    .filter(|f| !own.contains(&f.id))
                    .map(|f| (f.id.clone(), f.name.clone())),
            );
            DialogSpec {
                op: DialogOp::FolderMove,
                target: folder.to_string(),
                title_key: "notes.folders.move",
                message: Some(t_with(
                    "notes.folders.move_what",
                    vec![("name", lit(&name))],
                )),
                text: None,
                folders: Some(choices),
            }
        }
        "delete" => DialogSpec {
            op: DialogOp::FolderDelete,
            target: folder.to_string(),
            title_key: "notes.folders.delete",
            message: Some(t_with(
                "notes.folders.delete_confirm",
                vec![("name", lit(&name))],
            )),
            text: None,
            folders: None,
        },
        _ => return json!({"ok": false, "error": "unknown menu item"}),
    };
    open_dialog(spec);
    json!({"ok": true})
}

/// Tag menu: rename (or merge into an existing tag) and delete.
pub(crate) fn action_tag_dialog(params: &JsonValue) -> JsonValue {
    let item = param_str(params, "id").unwrap_or("");
    let Some(tag) = param_str(params, UI_TAG) else {
        crate::ui::show_error_text(t("notes.tags.none_selected"));
        return json!({"ok": false, "error": "no tag selected"});
    };
    let spec = match item {
        "rename" => DialogSpec {
            op: DialogOp::TagRename,
            target: tag.to_string(),
            title_key: "notes.tags.rename",
            message: Some(t("notes.tags.rename_hint")),
            text: Some(tag.to_string()),
            folders: None,
        },
        "delete" => DialogSpec {
            op: DialogOp::TagDelete,
            target: tag.to_string(),
            title_key: "notes.tags.delete",
            message: Some(t_with("notes.tags.delete_confirm", vec![("tag", lit(tag))])),
            text: None,
            folders: None,
        },
        _ => return json!({"ok": false, "error": "unknown menu item"}),
    };
    open_dialog(spec);
    json!({"ok": true})
}

/// The note's "⋯" menu: the dialog of the chosen item.
pub(crate) fn action_note_menu(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    let spec = match param_str(params, "id") {
        Some("move") => {
            let folders = match crate::folders::tree_of(&ctx.user_id) {
                Ok(f) => f,
                Err(e) => return fail(&e),
            };
            let mut choices = vec![(ROOT_TARGET.to_string(), String::new())];
            choices.extend(folders.into_iter().map(|f| (f.id, f.name)));
            DialogSpec {
                op: DialogOp::NoteMove,
                target: note_id.to_string(),
                title_key: "notes.meta.move",
                message: None,
                text: None,
                folders: Some(choices),
            }
        }
        Some("trash") => DialogSpec {
            op: DialogOp::NoteTrash,
            target: note_id.to_string(),
            title_key: "notes.trash.move_confirm_title",
            message: Some(t("notes.trash.move_confirm_message")),
            text: None,
            folders: None,
        },
        _ => return json!({"ok": false, "error": "unknown menu item"}),
    };
    open_dialog(spec);
    json!({"ok": true})
}

/// Runs a submitted dialog.
pub(crate) fn action_dialog_submit(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(op) = param_str(params, "op").and_then(DialogOp::parse) else {
        return json!({"ok": false, "error": "unknown dialog"});
    };
    let target = param_str(params, "target").unwrap_or("").to_string();
    let typed = params
        .get(UI_DLG_TEXT)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let chosen = param_str(params, UI_DLG_TARGET)
        .filter(|v| *v != ROOT_TARGET)
        .map(str::to_string);
    let folder_changed = |r: Result<(), NotesError>| -> JsonValue {
        match r {
            Ok(()) => {
                close_dialog();
                send_folder_tree(ctx);
                json!({"ok": true})
            }
            Err(e) => dialog_error(&e),
        }
    };
    match op {
        DialogOp::FolderNew => {
            let parent = (!target.is_empty()).then_some(target.as_str());
            folder_changed(crate::folders::create(ctx, parent, &typed).map(|_| ()))
        }
        DialogOp::FolderRename => folder_changed(crate::folders::rename(ctx, &target, &typed)),
        DialogOp::FolderMove => {
            folder_changed(crate::folders::move_folder(ctx, &target, chosen.as_deref()))
        }
        DialogOp::FolderDelete => start_job(&Job::DeleteFolder { folder_id: target }),
        DialogOp::TagRename => match crate::tags::validate(&typed) {
            Ok(to) => start_job(&Job::RenameTag { from: target, to }),
            Err(e) => dialog_error(&e),
        },
        DialogOp::TagDelete => start_job(&Job::DeleteTag { tag: target }),
        DialogOp::NoteMove => match move_note_to(ctx, &target, chosen.as_deref()) {
            Ok(()) => {
                close_dialog();
                json!({"ok": true})
            }
            Err(e) => dialog_error(&e),
        },
        DialogOp::NoteTrash => match crate::trash::move_to_trash(ctx, &[target.clone()]) {
            Ok(_) => {
                close_dialog();
                after_trash_change(ctx, &target, false)
            }
            Err(e) => dialog_error(&e),
        },
    }
}

// =============================================================================
// Jobs
// =============================================================================

fn start_job(job: &Job) -> JsonValue {
    match jobs::start(job, Some(JOB_DONE)) {
        Ok(id) => {
            close_dialog();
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
            json!({"ok": true, "job_id": id})
        }
        Err(e) => dialog_error(&e),
    }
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
    send_folder_tree(ctx);
    if let Err(e) = crate::feed::send_own(ctx, &[]) {
        tentaflow_addon_sdk::log::warn(&format!("notes: job changes not sent: {}", e.log_text()));
    }
    json!({"ok": true})
}

pub(crate) fn action_empty_trash() -> JsonValue {
    start_job(&Job::EmptyTrash)
}

// =============================================================================
// Folder tree
// =============================================================================

/// The fresh tree and folders collection for the panel of the running call.
/// Every browser action and job completion is a stamped call, and Core
/// refuses an audience send (`folders::send_tree_to`) from one
/// (`audience_on_ui_call`): the tree would then wait for the next feed
/// fan-out, and a parent expanded before it arrives shows no child.
pub(crate) fn send_folder_tree(ctx: &UserCtx) {
    match crate::folders::clock_and_tree(&ctx.user_id) {
        Ok((clock, f)) => {
            send_state_patch(vec![crate::folders::tree_patch_op(&f)]);
            let delta = crate::folders::collection_reset(crate::ui::panel_epoch(), clock, &f);
            crate::ui::send(UiPayload::CollectionDelta(delta));
        }
        Err(e) => tentaflow_addon_sdk::log::warn(&format!(
            "notes: folder tree not sent: {}",
            e.log_text()
        )),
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
    collection_field(crate::feed::COLLECTION_ID, UI_ACTIVE_TAB, name)
}

pub(crate) fn for_note(component: Component, id: &str) -> Component {
    shown_when(
        component,
        match_ref(
            bound(UI_ACTIVE_TAB),
            vec![(text(id), lit_bool(true))],
            lit_bool(false),
        ),
    )
}

fn editor_fragment(stt: bool) -> Component {
    let empty = EmptyState {
        icon: icon(IconName::FileText),
        heading: t("notes.workspace.no_note"),
        message: Some(t("notes.workspace.no_note_hint")),
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Default,
    }
    .into_component("ws-ed-empty")
    .expect("EmptyState encode");
    let visible = |open: bool| {
        match_ref(
            bound(UI_ACTIVE_TAB),
            vec![(CborValue::Null, lit_bool(!open))],
            lit_bool(open),
        )
    };
    let empty = shown_when(tested(empty, "ws-ed-empty"), visible(false));
    let editor = shown_when(rich_editor(stt), visible(true));
    let actions = vec![
        button(
            "ws-ed-restore",
            t("notes.trash.restore"),
            ButtonVariant::Secondary,
            Tone::Neutral,
            Some(IconName::Refresh),
            backend_handler("restore_note", Vec::new(), &[UI_ACTIVE_TAB]),
        ),
        button(
            "ws-ed-purge",
            t("notes.trash.purge"),
            ButtonVariant::Ghost,
            Tone::Critical,
            Some(IconName::Delete),
            local(LocalAction::Confirm {
                title: tr("notes.trash.purge_confirm_title"),
                message: tr("notes.trash.purge_confirm_message"),
                destructive: true,
                then: Box::new(backend_handler("purge_note", Vec::new(), &[UI_ACTIVE_TAB])),
            }),
        ),
    ];
    let trashed = Callout {
        tone: Tone::Warning,
        icon: Some(icon(IconName::Trash)),
        title: Some(t("notes.trash.in_trash")),
        content: vec![shown_when(
            row("ws-ed-trash-actions", actions),
            note_field("is_owner"),
        )],
    }
    .into_component("ws-ed-trashed")
    .expect("Callout encode");
    let trashed = shown_when(
        tested(trashed, "ws-ed-trashed"),
        match_ref(
            note_field("trashed"),
            vec![(CborValue::Bool(true), lit_bool(true))],
            lit_bool(false),
        ),
    );
    tested(
        full_height_column("ws-ed", vec![empty, trashed, editor], Some("editor")),
        "ws-ed",
    )
}

fn rich_editor(stt: bool) -> Component {
    let mut editor = ui::RichEditor {
        doc_path: state_path(SP_ED_HANDLES),
        read_only: None,
        placeholder: Some(t("notes.workspace.content_placeholder")),
        toolbar: true,
        mode_path: Some(state_path(UI_ED_MODE)),
        status_path: Some(state_path(UI_ED_STATUS)),
        // Without the model the microphone stays in view, disabled, and
        // says why.
        dictation: true,
        link_action_id: Some("open_link".into()),
        link_collection_id: Some(crate::feed::COLLECTION_ID.into()),
        link_title_field: Some("title".into()),
        link_target_path: Some(state_path(UI_LINK_TARGET)),
        aside_slot: Some(SLOT_ED_ASIDE.into()),
        meta_slot: Some(SLOT_ED_META.into()),
        version_path: None,
        dictation_disabled_reason: (!stt).then(|| t("notes.editor.stt_missing")),
        focus_path: Some(state_path(UI_ED_FOCUS)),
        doc_id: Some(editor_doc_id()),
        writable: Some(note_field("can_write")),
        handles_path: Some(state_path(SP_ED_HANDLES)),
        version_map_path: Some(state_path(UI_ED_VERSION)),
        pending_title: Some(note_field("title")),
        access_path: Some(state_path(UI_ED_ACCESS)),
        reissue_action_id: Some("note_reissue".into()),
        creating_path: Some(state_path(UI_ED_CREATING)),
        create_action_id: Some("new_note".into()),
    }
    .into_component("note-editor")
    .expect("RichEditor encode");
    editor.handlers = Some(on(
        EventKind::ItemClick,
        open_note_handler(bound(UI_LINK_TARGET)),
    ));
    tested(editor, "note-editor")
}

pub(crate) fn created_path(note_id: &str) -> String {
    format!("{SP_ED_CREATED}.{note_id}")
}

/// Shows `c` only before (`created == false`) or after the first edit of the
/// draft `note_id` created its note.
fn draft_bound(mut c: Component, note_id: &str, created: bool) -> Component {
    c.bind = Some(BindSpec::Show {
        path: state_path(&created_path(note_id)),
        negate: !created,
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
        match_ref(
            bound(UI_ED_STATUS),
            vec![(text("saved"), lit_value(CborValue::Bool(true)))],
            lit_value(CborValue::Bool(false)),
        )
    };
    let label = text_c(
        &format!("{id}-text"),
        match_ref(bound(UI_ED_STATUS), cases, lit("")),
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
        match_ref(
            bound(UI_ED_STATUS),
            vec![(text("saved"), lit_value(CborValue::Bool(true)))],
            lit_value(CborValue::Bool(false)),
        )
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
fn folder_chip() -> Component {
    let mut chip = Chip {
        variant: ChipVariant::Outline,
        tone: Tone::Neutral,
        label: collection_field(crate::folders::COLLECTION_ID, SP_ED_FOLDER, "name"),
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
        sequence(folder_scope_steps(Some(bound(SP_ED_FOLDER)))),
    ));
    chip.visibility = Some(ui::Visibility {
        visible: Some(match_ref(
            bound(SP_ED_FOLDER),
            vec![(CborValue::Null, lit_value(CborValue::Bool(false)))],
            lit_value(CborValue::Bool(true)),
        )),
        ..ui::Visibility::default()
    });
    tested(chip, "ws-meta-folder")
}

/// State path of the tags the meta row of `note_id` lists.
fn tags_path(note_id: &str) -> String {
    format!("{SP_ED_TAGS}.{note_id}")
}

/// Tags the meta row has a chip for; the index derives fewer for a note.
const META_TAGS_MAX: u32 = 12;

/// The note's tags as chips; a click filters the list by the tag. One chip
/// per position of `ed.tags.<id>`, so a re-derived tag set stays one state
/// patch; the chips that do not fit go under "+N" from the last (N01).
fn tag_list(note_id: &str) -> Component {
    let path = tags_path(note_id);
    let chips = (0..META_TAGS_MAX)
        .map(|i| {
            let mut at = state_path(&path);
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

/// The meta-row tags of notes whose tags the index re-derived, for the
/// readers' open panels: one patch, nothing repainted.
pub(crate) fn note_tags_patch(notes: &[(&str, &[String])]) -> UiPayload {
    UiPayload::StatePatch(StatePatch {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: 0,
        base_revision: 0,
        new_revision: 0,
        ops: notes
            .iter()
            .map(|(id, tags)| set_op(&tags_path(id), tags_value(tags)))
            .collect(),
    })
}

fn tags_value(tags: &[String]) -> CborValue {
    CborValue::Array(tags.iter().map(|t| text(t)).collect())
}

/// "⋯" of the note: move to a folder, move to the trash (owner only).
fn note_menu(folder_id: Option<&str>) -> Component {
    menu_button(
        "ws-meta-menu",
        "notes.meta.menu",
        vec![
            menu_item("move", "notes.meta.move", IconName::Folder, false),
            menu_item("trash", "notes.trash.move", IconName::Trash, true),
        ],
        // The move dialog starts at the note's folder, the root when it has
        // none; a move repaints the row, so the literal stays current.
        sequence(vec![
            delete_state(UI_DLG_TEXT),
            set_state(UI_DLG_TARGET, text(folder_id.unwrap_or(ROOT_TARGET))),
            backend_handler("note_menu", Vec::new(), &[UI_ACTIVE_TAB]),
        ]),
    )
}

/// The meta row under the title (mockup n01 `.nt-meta`, SPEC point 32):
/// author, save state, recipients with "Udostępnij", folder, tags and the
/// note's menu. The project joins it with N7.
fn meta_fragment(
    ctx: &UserCtx,
    id: &str,
    detail: Option<&NoteDetail>,
    owner_name: &str,
    folder_id: Option<&str>,
) -> Component {
    // A phone shows the save state in the editor head already.
    let mut children = vec![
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
    match detail {
        Some(n) => {
            if n.is_owner && !n.trashed {
                children.push(crate::ui_share::share_button(ctx, &n.id, &n.shares));
            } else {
                children.push(scope_badge(
                    "ws-ed-scope",
                    n.is_owner,
                    &n.scope,
                    n.group_name.as_deref(),
                ));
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
            children.push(meta_folder());
            children.push(tag_list(&n.id));
            children.push(spacer("ws-meta-gap"));
            if n.is_owner && !n.trashed {
                children.push(note_menu(folder_id));
            }
        }
        // A draft is private until its first edit creates the note; Core's
        // `collab.created` then swaps the badge for the note's controls.
        None => {
            children.push(draft_bound(
                scope_badge("ws-ed-scope", true, "private", None),
                id,
                false,
            ));
            children.push(meta_folder());
            children.push(tag_list(id));
            children.push(spacer("ws-meta-gap"));
            children.push(draft_bound(
                row(
                    "ws-ed-created",
                    vec![
                        crate::ui_share::share_button(ctx, id, &[]),
                        note_menu(folder_id),
                    ],
                ),
                id,
                true,
            ));
        }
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
fn meta_folder() -> Component {
    collapsible("ws-meta-folder-box", META_HIDE_FOLDER, folder_chip())
}

fn aside_fragment() -> Component {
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
            backend_handler("set_pinned", Vec::new(), &[UI_ACTIVE_TAB]),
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
    let pin = row(
        "ws-ed-aside",
        vec![
            pin_button("ws-ed-pin", false),
            pin_button("ws-ed-unpin", true),
        ],
    );
    let owner = match_ref(
        note_field("is_owner"),
        vec![(CborValue::Bool(true), lit_bool(true))],
        lit_bool(false),
    );
    shown_when(
        tested(pin, "ws-ed-aside"),
        match_ref(
            note_field("trashed"),
            vec![(CborValue::Bool(false), owner)],
            lit_bool(false),
        ),
    )
}

fn render_meta(ctx: &UserCtx, id: &str, detail: Option<&NoteDetail>, folder: Option<&str>) {
    let owner_name = match detail {
        Some(n) if !n.is_owner => db::user_display_name(&n.owner_user_id),
        _ => ctx.display_name.clone(),
    };
    let tags = if detail.is_some() {
        meta_tags(id)
    } else {
        Vec::new()
    };
    send_slot(
        SLOT_ED_META,
        for_note(meta_fragment(ctx, id, detail, &owner_name, folder), id),
        Some(vec![
            entry(SP_ED_FOLDER, folder.map_or(CborValue::Null, text)),
            entry(&tags_path(id), tags_value(&tags)),
        ]),
    );
}

pub(crate) fn send_meta(ctx: &UserCtx, note_id: &str) {
    match db::get_note(ctx, note_id) {
        Ok(Some(n)) => render_meta(ctx, note_id, Some(&n), n.folder_id.as_deref()),
        Ok(None) => (),
        Err(e) => {
            tentaflow_addon_sdk::log::warn(&format!("notes: meta row not sent: {}", e.log_text()))
        }
    }
}

/// Indexed tags of an open note; a failed read leaves the row without tags
/// (the next fan-out patch fills it) instead of failing the open.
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
    let payload = UiPayload::StatePatch(StatePatch {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: 0,
        base_revision: 0,
        new_revision: 0,
        ops: vec![set_op(&created_path(note_id), CborValue::Bool(true))],
    });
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
        Some(db::create_row(ctx, note_id, draft_folder, &[])?)
    } else {
        None
    };
    collab_open(note_id, access, create_row)
        .map(|o| o.handle)
        .map_err(|e| NotesError::internal("collab open", format!("{e:?}")))
}

/// A late response may only display metadata for the tab that requested it.
pub(crate) fn render_context(ctx: &UserCtx, active: Option<&str>) -> JsonValue {
    if let Some(id) = active.filter(|id| crate::ui::valid_note_id(id)) {
        let detail = match db::get_note(ctx, id) {
            Ok(None) => db::get_own_trashed_note(ctx, id),
            result => result,
        };
        match detail {
            Ok(Some(n)) => {
                render_meta(ctx, id, Some(&n), n.folder_id.as_deref());
                crate::ui_links::send_ctx_for(ctx, &n);
                return json!({"ok": true});
            }
            Err(e) => return fail(&e),
            Ok(None) => match crate::drafts::is_open(ctx, id) {
                Ok(Some(draft)) => {
                    render_meta(ctx, id, None, draft.folder.as_deref());
                    crate::ui_links::send_ctx_draft(ctx, id, draft.folder.as_deref());
                    return json!({"ok": true});
                }
                Ok(None) => (),
                Err(e) => return fail(&e),
            },
        }
    }
    send_slot(
        SLOT_ED_META,
        column("ws-meta-empty", Vec::new(), ui::Spacing::Xs),
        None,
    );
    crate::ui_links::send_ctx_placeholder();
    json!({"ok": true})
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
    let payload = UiPayload::StatePatch(StatePatch {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: 0,
        base_revision: 0,
        new_revision: 0,
        ops: vec![remove_handle(id)],
    });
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
    crate::ui_search::leave_answer();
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
            crate::analysis::enqueue(id);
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
    render_context(ctx, Some(id))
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
            create_handler(Some(lit(&title))),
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

pub(crate) fn action_save_tags(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    let tags: Vec<String> = params
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if tags.len() > MAX_TAGS || tags.iter().any(|t| t.chars().count() > MAX_TAG_CHARS) {
        crate::ui::show_error_text(t("notes.errors.tags_limit"));
        return json!({"ok": false, "error": "tags over the limit"});
    }
    match db::set_explicit_tags(ctx, note_id, &tags) {
        Ok(()) => {
            if let Err(e) = crate::feed::send_own(ctx, &[note_id.to_string()]) {
                tentaflow_addon_sdk::log::warn(&format!(
                    "notes: collection not sent: {}",
                    e.log_text()
                ));
            }
            send_meta(ctx, note_id);
            crate::analysis::enqueue(note_id);
            json!({"ok": true})
        }
        Err(e) => fail(&e),
    }
}

pub(crate) fn action_set_pinned(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    match db::toggle_pinned(ctx, note_id) {
        Ok(()) => {
            if let Err(e) = crate::feed::send_own(ctx, &[note_id.to_string()]) {
                tentaflow_addon_sdk::log::warn(&format!(
                    "notes: collection not sent: {}",
                    e.log_text()
                ));
            }
            json!({"ok": true})
        }
        Err(e) => fail(&e),
    }
}

/// Folder of a note from the context panel's Select (`value`).
pub(crate) fn action_move_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    let folder = param_str(params, "value").filter(|v| *v != ROOT_TARGET);
    match move_note_to(ctx, note_id, folder) {
        Ok(()) => json!({"ok": true}),
        Err(e) => fail(&e),
    }
}

/// Moves the note and shows it moved: the list, the folder counts, the
/// meta row's folder and the context panel's choice.
fn move_note_to(ctx: &UserCtx, note_id: &str, folder: Option<&str>) -> Result<(), NotesError> {
    crate::folders::move_note(ctx, note_id, folder)?;
    if let Err(e) = crate::feed::send_own(ctx, &[note_id.to_string()]) {
        tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
    }
    send_folder_tree(ctx);
    // The meta row carries the folder in its chip and in the move dialog's
    // starting point.
    send_meta(ctx, note_id);
    send_state_patch(vec![set_op(
        crate::ui_links::SP_CTX_FOLDER,
        text(folder.unwrap_or(ROOT_TARGET)),
    )]);
    Ok(())
}

/// Trash, restore and purge share their aftermath: the collection, the
/// folder counts and the editor of the note.
fn after_trash_change(ctx: &UserCtx, note_id: &str, purged: bool) -> JsonValue {
    if let Err(e) = crate::feed::send_own(ctx, &[note_id.to_string()]) {
        tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
    }
    send_folder_tree(ctx);
    if purged {
        send_state_patch(vec![remove_handle(note_id)]);
        crate::ui_links::send_ctx_placeholder();
        return json!({"ok": true});
    }
    render_context(ctx, Some(note_id))
}

pub(crate) fn action_restore_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    match crate::trash::restore(ctx, &[note_id.to_string()]) {
        Ok(_) => after_trash_change(ctx, note_id, false),
        Err(e) => fail(&e),
    }
}

pub(crate) fn action_purge_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    match crate::trash::purge(ctx, &[note_id.to_string()]) {
        Ok(_) => after_trash_change(ctx, note_id, true),
        Err(e) => fail(&e),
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

fn hit_value(hit: &crate::fts::Hit, with_snippet: bool) -> CborValue {
    let title = if hit.title.trim().is_empty() {
        tr("notes.workspace.untitled")
    } else {
        hit.title.clone()
    };
    let mut entries = vec![
        (text("id"), text(&hit.note_id)),
        (text("title"), text(&title)),
    ];
    let snippet: String = hit.snippet.iter().map(|(s, _)| s.as_str()).collect();
    if with_snippet {
        entries.push((text("snippet"), text(&snippet_markdown(&hit.snippet))));
    } else {
        entries.push((text("subtitle"), text(&snippet)));
    }
    CborValue::Map(entries)
}

fn query_param(params: &JsonValue) -> String {
    params
        .get("value")
        .or_else(|| params.get("query"))
        .or_else(|| params.get(UI_FTS_QUERY))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(MAX_QUERY_CHARS)
        .collect()
}

/// Words mode of the Search tab.
pub(crate) fn action_fts_search(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let query = query_param(params);
    let hits = if query.is_empty() {
        Vec::new()
    } else {
        match crate::fts::search(ctx, &query) {
            Ok(h) => h,
            Err(e) => return fail(&e),
        }
    };
    send_state_patch(vec![set_op(
        SP_FTS,
        CborValue::Map(vec![
            (text("query"), text(&query)),
            (
                text("items"),
                CborValue::Array(hits.iter().map(|h| hit_value(h, true)).collect()),
            ),
        ]),
    )]);
    json!({"ok": true, "hits": hits.len()})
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
            CborValue::Array(
                hits.iter()
                    .take(PALETTE_HITS)
                    .map(|h| hit_value(h, false))
                    .collect(),
            ),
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
        match crate::fts::search(ctx, query) {
            Ok(h) => (h, json!({"ok": true})),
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
    use std::collections::BTreeSet;
    use tentaflow_sdk_spec::protocol::ui::bind::PathSegment;
    use tentaflow_sdk_spec::protocol::ui::walk::{
        validate_shell, validate_tree, walk_component, walk_handler, Site, SiteField, TreeScope,
        TreeVisitor, WalkContext,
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
        let report = validate_shell(&shell("note_1_a", false)).expect("shell is valid");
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
        assert!(report.collection_refs.contains(crate::feed::COLLECTION_ID));
    }

    #[test]
    fn persisted_words_and_action_lanes_match_the_workspace_contract() {
        let shell = shell("", false);
        let report = validate_shell(&shell).unwrap();
        for action in [
            "note_ctx",
            "note_reissue",
            "new_note",
            "new_id_refresh",
            "tab_close",
            "set_pinned",
        ] {
            assert_eq!(
                report.backend_actions.get(action),
                Some(&crate::ui::action_lane(action)),
                "{action}"
            );
        }
        let decl = shell.ui.unwrap();
        for (path, values) in [
            (UI_SORT, &["updated", "created", "title"][..]),
            (UI_ED_MODE, &["visual", "source", "reading"][..]),
            (
                crate::ui_links::UI_CTX_TAB,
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
        create_handler(Some(bound("__item.title")))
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
        assert_eq!(box_spec.on_search_action_id.as_deref(), Some("fts_search"));
        assert_eq!(box_spec.lane, Some(crate::ui::action_lane("fts_search")));
        let handlers = comp.handlers.as_ref().expect("handlers present");
        assert!(handlers.0.iter().any(|(kind, h)| {
            *kind == EventKind::Input
                && matches!(
                    h,
                    Handler::Local(LocalAction::Debounce { ms: 250, then })
                        if matches!(then.as_ref(), Handler::Backend { action_id, .. } if action_id == "fts_search")
                )
        }));
        assert!(handlers.0.iter().any(|(kind, h)| {
            *kind == EventKind::Change
                && matches!(h, Handler::Backend { action_id, .. } if action_id == "fts_search")
        }));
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
            tag_list("note_1"),
            folder_chip(),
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
            folders: None,
        };
        let adds = |target: &str| {
            let fragment = dialog_fragment(&spec(target));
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
        for spec in [
            DialogSpec {
                op: DialogOp::FolderRename,
                target: "f1".into(),
                title_key: "notes.folders.rename",
                message: None,
                text: Some("Old".into()),
                folders: None,
            },
            DialogSpec {
                op: DialogOp::FolderMove,
                target: "f1".into(),
                title_key: "notes.folders.move",
                message: None,
                text: None,
                folders: Some(vec![(ROOT_TARGET.into(), String::new())]),
            },
        ] {
            let fragment = dialog_fragment(&spec);
            validate_tree(&fragment, TreeScope::Panel).expect("dialog is valid");
            let mut v = UncarriedTwoWay::default();
            walk_component(&fragment, false, &mut v).expect("walk");
            assert!(v.0.is_empty(), "edits of {:?} never reach the store", v.0);
        }
    }
}
