// =============================================================================
// File: addons/notes/src/ui_workspace.rs
// Purpose: the Notes workspace (mockups n01/n09): the panel shell (sidebar
//          with views, folders, tags and the note list over the `notes`
//          collection; note tabs, Search and Graph tabs; the work area and
//          the context panel), the palette, the shortcuts, the editor slot
//          and every workspace action - open, draft, save with stale-write
//          choice, pin, move, trash, restore, purge, folder and tag
//          operations (long ones as jobs), FTS and the palette's full-text
//          source. Browser-only interactions (views, filters, tabs, panes,
//          panel toggles) are local actions on `__ui`.
// Example: ui_workspace::send_shell(&drafts::issue(&ctx)?);
//          ui_workspace::action_open_note(&ctx, &params);
// =============================================================================

use crate::errors::NotesError;
use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{
    self as ui, bound, collection_count, collection_field, lit, lit_value, match_ref, state_path,
};
use tentaflow_addon_sdk::ui_v1::{
    Accessibility, BindRef, BindSpec, BoxStyle, ButtonSize, ButtonVariant, CachePolicy, Callout,
    Chip, ChipVariant, CollectionDecl, CollectionDerive, CollectionQuery, Command, Component,
    Density, DimensionToken, EmptyState, EmptyStateVariant, EventKind, Handler, HandlerMap,
    IconButton, IconName, Input, InputSize, InputType, InputVariant, Inspector, List,
    ListOrientation, LocalAction, Markdown, MarkdownFeature, MenuButton, MenuItem, MenuPlacement,
    Modal, ModalSize, PaletteBackend, PaletteCommand, PaletteDecl, PaletteSource, PanelShell,
    QueryCondition, QueryOp, QuerySortKey, QuerySortPreset, SearchBox, SearchVariant, Select,
    SelectOption, SelectValue, ShortcutDecl, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility,
    SortDirection, Split, SplitDivider, SplitOrientation, SplitSize, StateCondition, TemplateDecl,
    TextStyle, Textarea, Tone, Tree, TreeVariant, UiDecl, UiPayload, Value as CborValue,
};

use crate::db::{self, NoteDetail, UserCtx};
use crate::jobs::{self, Job};
use crate::ui::{
    active_tab, add_tab, backend_handler, button, column, delete_state, entry, fail, icon, local,
    on, open_note_handler, open_note_literal, pane_visible, param_str, row, scope_badge,
    send_command, send_slot, send_state_patch, sequence, set_from, set_op, set_state, shown_when,
    t, t_with, tested, text_c, tr, with_a11y, with_visible_bound, TAB_DRAFT, TAB_GRAPH, TAB_NOTE, TAB_SEARCH,
    UI_ACTIVE_TAB, UI_TABS,
};

// =============================================================================
// Slots, templates, state paths
// =============================================================================

const SLOT_SIDE: &str = "ws-side";
const SLOT_MAIN: &str = "ws-main";
const SLOT_CENTER: &str = "ws-center";
const SLOT_STAGE: &str = "ws-stage";
pub(crate) const SLOT_EDITOR: &str = "ws-editor";
/// Holds the conflict split above the editor (Inspector takes one slot).
const SLOT_NOTE_BODY: &str = "ws-note-body";
/// The conflict callout: filled only when a save meets a newer version, and
/// shown only while `ed.conflict` holds, which every editor repaint clears.
const SLOT_CONFLICT: &str = "ws-conflict-slot";
const SLOT_DIALOG: &str = "ws-dialog";

const TPL_TAB: &str = "ws-tab";
const TPL_NOTE_ROW: &str = "ws-note-row";
const TPL_TAG_ROW: &str = "ws-tag-row";
const TPL_FTS_ROW: &str = "ws-fts-row";

const TAGS_COLLECTION: &str = "tags";
const MAX_TAG_ROWS: u32 = 200;
const NOTES_MAX: u32 = 10_000;

// Browser-only paths.
const UI_SIDE_OPEN: &str = "__ui.side_open";
const UI_CTX_OPEN: &str = "__ui.ctx_open";
const UI_SIDE_WIDTH: &str = "__ui.side_width";
const UI_CTX_WIDTH: &str = "__ui.ctx_width";
const UI_TREE_EXPANDED: &str = "__ui.tree_expanded";
/// Sidebar layout: the note list beside the navigation instead of under it.
/// A boolean, because a Show binding tests truthiness only.
const UI_SIDE_BESIDE: &str = "__ui.side_beside";
/// Platform focus mode (the dashboard's own sidebar collapses with it).
const UI_FOCUS_MODE: &str = "__ui.__focus_mode";
/// The panel states focus mode hid, restored when it ends.
const UI_FOCUS_SIDE: &str = "__ui.focus_side";
const UI_FOCUS_CTX: &str = "__ui.focus_ctx";
const UI_SORT: &str = "__ui.sort";
pub(crate) const UI_FOLDER: &str = "__ui.folder";
pub(crate) const UI_TAG: &str = "__ui.tag";
const UI_FILTER_TEXT: &str = "__ui.filter_text";
const UI_LIST_SELECTED: &str = "__ui.list_selected";
const UI_Q_TRASHED: &str = "__ui.q_trashed";
const UI_Q_PINNED: &str = "__ui.q_pinned";
const UI_Q_MINE: &str = "__ui.q_mine";
const UI_Q_SHARED: &str = "__ui.q_shared";
const UI_V_ALL: &str = "__ui.v_all";
const UI_SEARCH_FTS: &str = "__ui.search_fts";
const UI_SEARCH_SEM: &str = "__ui.search_sem";
const UI_FTS_QUERY: &str = "__ui.fts_query";
const UI_FTS_PICK: &str = "__ui.fts_pick";
const UI_DLG_TEXT: &str = "__ui.dlg_text";
const UI_DLG_TARGET: &str = "__ui.dlg_target";

// Addon state.
const SP_ED_TITLE: &str = "ed.title";
pub(crate) const SP_ED_CONTENT: &str = "ed.content";
const SP_ED_SAVED: &str = "ed.saved";
const SP_ED_CONFLICT: &str = "ed.conflict";
const SP_ED_PINNED: &str = "ed.pinned";
/// The editor's note exists (saved) / is a draft not saved yet. The first
/// save of a draft flips both, so the note's controls appear without
/// rebuilding the editor the user is typing in.
const SP_ED_EXISTS: &str = "ed.exists";
const SP_ED_DRAFT: &str = "ed.draft";
pub(crate) const SP_ED_CHARS: &str = "ed.chars";
pub(crate) const SP_ED_PARAGRAPHS: &str = "ed.paragraphs";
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
const MAX_CONTENT_BYTES: usize = 256 * 1024;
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
            divider: Some(if size_path.is_some() {
                SplitDivider::Handle
            } else {
                SplitDivider::None
            }),
            grow: Some(true),
            size_path: size_path.map(state_path),
        }
        .into_component(id)
        .expect("Split encode"),
        id,
    )
}

fn full_height_column(id: &str, children: Vec<Component>) -> Component {
    let mut c = column(id, children, ui::Spacing::Sm);
    let mut style = BoxStyle::new();
    style.height = Some(DimensionToken::Full);
    style.min_height = Some(DimensionToken::Vh { value: 80 });
    if let Ok(mut b) = ui::Box::try_from_component(&c) {
        b.style = Some(style);
        b.grow = Some(true);
        c = b.into_component(id).expect("Box encode");
    }
    c
}

/// The panel shell: everything a browser-only interaction touches is in it,
/// so views, filters, tabs, panes and panel toggles send nothing to Core.
/// `new_id` is the draft id "Nowa notatka" opens next, issued to this user
/// (`drafts::issue`); empty when none could be issued.
pub(crate) fn shell(new_id: &str) -> PanelShell {
    let layout = full_height_column(
        "ws-root",
        vec![
            split(
                "ws-split",
                SplitOrientation::Horizontal,
                SplitSize::Px { value: 300 },
                SLOT_SIDE,
                SLOT_MAIN,
                200,
                Some(UI_SIDE_WIDTH),
            ),
            dialog_modal(),
            crate::ui_share::share_modal_component(),
        ],
    );
    let mut initial_state = vec![
        entry(crate::folders::TREE_PATH, CborValue::Array(Vec::new())),
        entry(crate::ui::SP_NEW_ID, text(new_id)),
        entry(SP_ED_TITLE, text("")),
        entry(SP_ED_CONTENT, text("")),
        entry(SP_ED_SAVED, CborValue::Bool(false)),
        entry(SP_ED_CONFLICT, CborValue::Bool(false)),
        entry(SP_ED_PINNED, CborValue::Bool(false)),
        entry(SP_ED_EXISTS, CborValue::Bool(false)),
        entry(SP_ED_DRAFT, CborValue::Bool(false)),
        entry(SP_ED_CHARS, CborValue::U64(0)),
        entry(SP_ED_PARAGRAPHS, CborValue::U64(0)),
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
    initial_state.extend(crate::ui_graph::initial_graph_state());
    initial_state.extend(crate::ui_search::initial_search_state());
    initial_state.extend(crate::ui_share::initial_share_state());
    initial_state.extend(crate::ui_dictate::initial_dictation_state());

    let ui_default = |path: &str, value: CborValue| entry(path, value);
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
            static_slot(SLOT_CENTER, SlotSemantics::MainContent, center_fragment()),
            filled_slot(
                crate::ui_links::SLOT_CTX,
                SlotSemantics::SidePanel,
                SlotVisibility::Conditional {
                    path: state_path(UI_CTX_OPEN),
                },
            ),
            filled_slot(
                crate::ui::SLOT_STATUS,
                SlotSemantics::Custom,
                SlotVisibility::Always,
            ),
            static_slot(SLOT_STAGE, SlotSemantics::MainContent, stage_fragment()),
            static_slot(SLOT_NOTE_BODY, SlotSemantics::MainContent, note_body_fragment()),
            filled_slot(
                SLOT_CONFLICT,
                SlotSemantics::Custom,
                SlotVisibility::Conditional {
                    path: state_path(SP_ED_CONFLICT),
                },
            ),
            filled_slot(
                SLOT_EDITOR,
                SlotSemantics::MainContent,
                SlotVisibility::Always,
            ),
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
                ui_default(UI_Q_TRASHED, CborValue::Bool(false)),
                ui_default(UI_V_ALL, CborValue::Bool(true)),
                ui_default(UI_FILTER_TEXT, text("")),
                ui_default(UI_SEARCH_FTS, CborValue::Bool(true)),
                ui_default(UI_SEARCH_SEM, CborValue::Bool(false)),
                ui_default(UI_FTS_QUERY, text("")),
            ]
            .into_iter()
            .chain(crate::ui_graph::ui_defaults())
            .collect(),
            persist: vec![
                state_path(UI_SIDE_OPEN),
                state_path(UI_CTX_OPEN),
                state_path(UI_SIDE_WIDTH),
                state_path(UI_CTX_WIDTH),
                state_path(UI_SIDE_BESIDE),
                state_path(UI_TREE_EXPANDED),
                state_path(UI_SORT),
                state_path(UI_TABS),
                state_path(UI_ACTIVE_TAB),
                state_path(UI_FOCUS_MODE),
                state_path(UI_FOCUS_SIDE),
                state_path(UI_FOCUS_CTX),
            ],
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
            // The pending debounced save goes out now, once (D19). The
            // editor is where the user presses it.
            ShortcutDecl {
                chord: "Mod+S".into(),
                handler: local(LocalAction::FlushDebounce),
                // The save is pending only while typing in a field.
                in_editable: true,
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
    }
}

pub(crate) fn send_shell(new_id: &str) {
    crate::ui::send(UiPayload::PanelShell(shell(new_id)));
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
    sequence(vec![
        crate::ui::flush_edits(),
        add_tab(bound(crate::ui::SP_NEW_ID), TAB_DRAFT),
        backend_handler("new_note", Vec::new(), &[UI_ACTIVE_TAB, UI_FOLDER]),
    ])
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

fn search_tab_handler() -> Handler {
    sequence(vec![
        crate::ui::flush_edits(),
        add_tab(lit(TAB_SEARCH), TAB_SEARCH),
    ])
}

fn graph_tab_handler() -> Handler {
    sequence(vec![
        crate::ui::flush_edits(),
        add_tab(lit(TAB_GRAPH), TAB_GRAPH),
        crate::ui_graph::refresh_handler(),
    ])
}

/// What becomes of the tab that just became active (a click, Enter, the
/// neighbour of a closed one): the graph reloads, a note loads, the search
/// keeps its state. No Sequence inside, so it can follow a step of one; a
/// caller puts [`crate::ui::flush_edits`] before the step that changes the
/// active tab.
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
                "open_note",
                Vec::new(),
                &[UI_ACTIVE_TAB],
            ))),
        }))),
    })
}

/// Steps resetting the view flags; `keep` names the one scope that stays.
fn view_steps(trashed: bool, pinned: bool, mine: bool, shared: bool, all: bool) -> Vec<Handler> {
    let flag = |path: &str, on: bool| {
        if on {
            set_state(path, CborValue::Bool(true))
        } else {
            delete_state(path)
        }
    };
    vec![
        set_state(UI_Q_TRASHED, CborValue::Bool(trashed)),
        flag(UI_Q_PINNED, pinned),
        flag(UI_Q_MINE, mine),
        flag(UI_Q_SHARED, shared),
        set_state(UI_V_ALL, CborValue::Bool(all)),
        delete_state(UI_FOLDER),
        delete_state(UI_TAG),
    ]
}

/// The folder chosen (in the tree, which writes it itself, or `value` from
/// the palette) becomes the scope: every other view flag is dropped.
fn folder_scope_steps(value: Option<BindRef>) -> Vec<Handler> {
    let mut steps = view_steps(false, false, false, false, false);
    steps.retain(|h| !matches!(h, Handler::Local(LocalAction::DeleteState { path }) if *path == state_path(UI_FOLDER)));
    if let Some(v) = value {
        steps.push(set_from(UI_FOLDER, v));
    }
    steps
}

/// The tag chosen (by the list, or `value` from the palette) becomes the
/// scope.
fn tag_scope_steps(value: Option<BindRef>) -> Vec<Handler> {
    let mut steps = view_steps(false, false, false, false, false);
    steps.retain(|h| !matches!(h, Handler::Local(LocalAction::DeleteState { path }) if *path == state_path(UI_TAG)));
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

// =============================================================================
// Sidebar
// =============================================================================

fn view_chip(
    id: &str,
    key: &str,
    selected: &str,
    count_conds: Vec<QueryCondition>,
    handler: Handler,
) -> Component {
    let mut c = Chip {
        variant: ChipVariant::Soft,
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
    }
    .into_component(id)
    .expect("Chip encode");
    c.handlers = Some(on(EventKind::Click, handler));
    tested(c, id)
}

fn views_section() -> Component {
    let yes = || lit_value(CborValue::Bool(true));
    let no = || lit_value(CborValue::Bool(false));
    let chips = vec![
        view_chip(
            "ws-view-all",
            "notes.views.all",
            UI_V_ALL,
            vec![not_trashed()],
            sequence(view_steps(false, false, false, false, true)),
        ),
        view_chip(
            "ws-view-pinned",
            "notes.views.pinned",
            UI_Q_PINNED,
            vec![not_trashed(), cond("pinned", QueryOp::Eq, yes())],
            sequence(view_steps(false, true, false, false, false)),
        ),
        view_chip(
            "ws-view-mine",
            "notes.views.mine",
            UI_Q_MINE,
            vec![not_trashed(), cond("is_owner", QueryOp::Eq, yes())],
            sequence(view_steps(false, false, true, false, false)),
        ),
        view_chip(
            "ws-view-shared",
            "notes.views.shared",
            UI_Q_SHARED,
            vec![not_trashed(), cond("is_owner", QueryOp::Eq, no())],
            sequence(view_steps(false, false, false, true, false)),
        ),
        view_chip(
            "ws-view-trash",
            "notes.views.trash",
            UI_Q_TRASHED,
            vec![cond("trashed", QueryOp::Eq, yes())],
            sequence(view_steps(true, false, false, false, false)),
        ),
    ];
    column(
        "ws-views",
        vec![
            overline("ws-views-title", "notes.views.title"),
            row("ws-view-chips", chips),
        ],
        ui::Spacing::Xs,
    )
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
    let menu = menu_button(
        "ws-folder-menu",
        "notes.folders.menu",
        vec![
            menu_item("new_root", "notes.folders.new_root", IconName::Plus, false),
            menu_item(
                "new_child",
                "notes.folders.new_child",
                IconName::Folder,
                false,
            ),
            menu_item("rename", "notes.folders.rename", IconName::Edit, false),
            menu_item("move", "notes.folders.move", IconName::Arrow, false),
            menu_item("delete", "notes.folders.delete", IconName::Trash, true),
        ],
        dialog_opener(backend_handler("folder_dialog", Vec::new(), &[UI_FOLDER])),
    );
    let mut tree = Tree {
        nodes_path: state_path(crate::folders::TREE_PATH),
        expanded_ids: bound(UI_TREE_EXPANDED),
        selected_id: Some(bound(UI_FOLDER)),
        variant: TreeVariant::Compact,
        lazy_load: false,
    }
    .into_component("ws-folder-tree")
    .expect("Tree encode");
    tree.handlers = Some(on(EventKind::Select, sequence(folder_scope_steps(None))));
    let tree = with_a11y(tested(tree, "ws-folder-tree"), "notes.folders.title");
    column(
        "ws-folders",
        vec![
            row(
                "ws-folders-head",
                vec![overline("ws-folders-title", "notes.folders.title"), menu],
            ),
            tree,
        ],
        ui::Spacing::Xs,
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
        empty_state: Some(compact_empty("ws-tags-empty", "notes.tags.empty")),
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
        orientation: None,
    }
    .into_component("ws-tag-list")
    .expect("List encode");
    list.handlers = Some(on(EventKind::ItemClick, sequence(tag_scope_steps(None))));
    let list = with_a11y(tested(list, "ws-tag-list"), "notes.tags.title");
    column(
        "ws-tags",
        vec![
            row(
                "ws-tags-head",
                vec![overline("ws-tags-title", "notes.tags.title"), menu],
            ),
            list,
        ],
        ui::Spacing::Xs,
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
    with_visible_bound(
        tested(
            column(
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
            ),
            "ws-trash-bar",
        ),
        UI_Q_TRASHED,
    )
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

/// The note list of the sidebar; `suffix` tells the copy shown in the
/// beside layout apart (component ids are unique per panel).
fn note_list(suffix: &str) -> Component {
    let id = |base: &str| format!("{base}{suffix}");
    let sort_preset = |id: &str, keys: Vec<QuerySortKey>| QuerySortPreset {
        id: id.into(),
        sort: keys,
    };
    let query = CollectionQuery {
        conditions: vec![
            cond("trashed", QueryOp::Eq, bound(UI_Q_TRASHED)),
            cond("pinned", QueryOp::Eq, bound(UI_Q_PINNED)),
            cond("is_owner", QueryOp::Eq, bound(UI_Q_MINE)),
            cond("is_owner", QueryOp::Ne, bound(UI_Q_SHARED)),
            cond("folder_id", QueryOp::Eq, bound(UI_FOLDER)),
            cond("tags", QueryOp::Contains, bound(UI_TAG)),
        ],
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
        row_height_px: Some(64),
        selected_path: Some(state_path(UI_LIST_SELECTED)),
        orientation: None,
    }
    .into_component(id("ws-note-list"))
    .expect("List encode");
    list.handlers = Some(on(
        EventKind::ItemClick,
        open_note_handler(bound(UI_LIST_SELECTED)),
    ));
    let list = with_a11y(tested(list, &id("ws-note-list")), "notes.workspace.list");
    // A virtual list needs a bounded viewport.
    let mut viewport = ui::Box::try_from_component(&column(
        &id("ws-note-list-viewport"),
        vec![list],
        ui::Spacing::Xs,
    ))
    .expect("Box decode");
    let mut style = BoxStyle::new();
    style.height = Some(DimensionToken::Vh { value: 45 });
    style.min_height = Some(DimensionToken::Px { value: 240 });
    viewport.style = Some(style);
    viewport
        .into_component(id("ws-note-list-viewport"))
        .expect("Box encode")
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
    }
    .into_component(id("ws-filter"))
    .expect("SearchBox encode");
    filter.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_FILTER_TEXT),
    });
    let filter = with_a11y(tested(filter, &id("ws-filter")), "notes.workspace.filter");

    let option = |value: &str, key: &str| SelectOption {
        value: SelectValue::Text(value.into()),
        label: t(key),
        icon: None,
        disabled: false,
        group_id: None,
        description: None,
    };
    let mut sort = Select {
        bind_path: state_path(UI_SORT),
        options: vec![
            option("updated", "notes.workspace.sort_updated"),
            option("created", "notes.workspace.sort_created"),
            option("title", "notes.workspace.sort_title"),
        ],
        placeholder: None,
        label: None,
        searchable: false,
        clearable: false,
        virtualize: false,
        disabled: None,
        size: InputSize::Sm,
        groups: None,
    }
    .into_component(id("ws-sort"))
    .expect("Select encode");
    sort.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_SORT),
    });
    let sort = with_a11y(tested(sort, &id("ws-sort")), "notes.workspace.sort");

    let mut block = column(
        &id("ws-list-block"),
        vec![filter, sort, note_list(suffix)],
        ui::Spacing::Md,
    );
    block.bind = Some(BindSpec::Show {
        path: state_path(UI_SIDE_BESIDE),
        negate: !beside,
    });
    tested(block, &id("ws-list-block"))
}

fn sidebar_fragment() -> Component {
    let new_note = button(
        "ws-new-note",
        t("notes.workspace.new_note"),
        ButtonVariant::Primary,
        Tone::Primary,
        Some(IconName::Plus),
        new_note_handler(),
    );
    let layout = icon_button(
        "ws-side-layout",
        IconName::GridRows,
        "notes.workspace.side_layout",
        local(LocalAction::Toggle {
            path: state_path(UI_SIDE_BESIDE),
        }),
    );
    let nav = column(
        "ws-side-nav",
        vec![
            row("ws-side-head", vec![new_note, layout]),
            views_section(),
            folders_section(),
            tags_section(),
            trash_bar(),
            job_progress(),
            list_block("", false),
        ],
        ui::Spacing::Md,
    );
    let mut side = ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: Some(ui::Spacing::Sm),
        margin: None,
        children: vec![nav, list_block("-beside", true)],
        style: Some(crate::ui::panel_style()),
        direction: Some(ui::FlexDirection::Row),
        gap: Some(ui::Spacing::Md),
        align: Some(ui::FlexAlign::Start),
        justify: None,
        responsive: None,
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
    let label = tested(
        text_c("ws-tab-label", label, TextStyle::BodyStrong, None),
        "ws-tab-label",
    );
    let close = icon_button(
        "ws-tab-close",
        IconName::X,
        "notes.workspace.tab_close",
        sequence(vec![
            crate::ui::flush_edits(),
            local(LocalAction::ListRemove {
                path: state_path(UI_TABS),
                value: bound("__item"),
                select_path: Some(state_path(UI_ACTIVE_TAB)),
            }),
            tab_activate_handler(),
        ]),
    );
    tested(row("ws-tab", vec![label, close]), "ws-tab")
}

fn note_row_template() -> Component {
    let title = tested(
        text_c(
            "ws-row-title",
            bound("__item.title"),
            TextStyle::BodyStrong,
            None,
        ),
        "ws-row-title",
    );
    let preview = text_c(
        "ws-row-preview",
        bound("__item.preview"),
        TextStyle::Caption,
        Some(Tone::Muted),
    );
    let owner = text_c(
        "ws-row-owner",
        bound("__item.owner_name"),
        TextStyle::Caption,
        Some(Tone::Muted),
    );
    let mut pin = ui::Badge {
        variant: ui::BadgeVariant::Soft,
        tone: Tone::Primary,
        label: t("notes.workspace.pinned"),
        icon: Some(icon(IconName::Pin)),
        count: None,
        max: 0,
        pulse: false,
    }
    .into_component("ws-row-pin")
    .expect("Badge encode");
    pin.bind = Some(BindSpec::Show {
        path: state_path("__item.pinned"),
        negate: false,
    });
    tested(
        column(
            "ws-note-row",
            vec![row("ws-row-head", vec![title, pin]), preview, owner],
            ui::Spacing::Xs,
        ),
        "ws-note-row",
    )
}

fn tag_row_template() -> Component {
    tested(
        text_c(
            "ws-tag-row-text",
            t_with(
                "notes.tags.item",
                vec![
                    ("tag", bound("__item.id")),
                    ("count", bound("__item.count")),
                ],
            ),
            TextStyle::Body,
            None,
        ),
        "ws-tag-row",
    )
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
fn pane_chip(id: &str, key: &str, icon_name: IconName, tab: &str, handler: Handler) -> Component {
    let mut c = Chip {
        variant: ChipVariant::Soft,
        tone: Tone::Primary,
        label: t(key),
        icon: Some(icon(icon_name)),
        avatar: None,
        selected: Some(pane_visible(tab)),
        removable: false,
        dot: None,
    }
    .into_component(id)
    .expect("Chip encode");
    c.handlers = Some(on(EventKind::Click, handler));
    tested(c, id)
}

fn main_fragment() -> Component {
    // A tab list: the active tab is highlighted, ArrowLeft / ArrowRight move
    // it, Enter and a click activate it.
    let mut strip = List {
        items_path: state_path(UI_TABS),
        item_template_id: TPL_TAB.into(),
        divider: false,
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
        sequence(vec![crate::ui::flush_edits(), tab_activate_handler()]),
    ));
    let strip = with_a11y(tested(strip, "ws-tab-strip"), "notes.workspace.tabs");
    // In focus mode only the button leaving it stays.
    let mut tabs = row(
        "ws-tabbar-tabs",
        vec![
            icon_button(
                "ws-toggle-side",
                IconName::List,
                "notes.workspace.toggle_side",
                local(LocalAction::Toggle {
                    path: state_path(UI_SIDE_OPEN),
                }),
            ),
            strip,
            pane_chip(
                "ws-tab-search",
                "notes.workspace.tab_search",
                IconName::Search,
                TAB_SEARCH,
                search_tab_handler(),
            ),
            pane_chip(
                "ws-tab-graph",
                "notes.workspace.tab_graph",
                IconName::Branch,
                TAB_GRAPH,
                graph_tab_handler(),
            ),
            icon_button(
                "ws-toggle-ctx",
                IconName::Info,
                "notes.workspace.toggle_ctx",
                local(LocalAction::Toggle {
                    path: state_path(UI_CTX_OPEN),
                }),
            ),
        ],
    );
    tabs.bind = Some(BindSpec::Show {
        path: state_path(UI_FOCUS_MODE),
        negate: true,
    });
    let bar = tested(
        row(
            "ws-tabbar",
            vec![
                tabs,
                icon_button(
                    "ws-focus-mode",
                    IconName::Max,
                    "notes.workspace.focus_mode",
                    focus_toggle_handler(),
                ),
            ],
        ),
        "ws-tabbar",
    );
    full_height_column(
        "ws-main-col",
        vec![
            bar,
            split(
                "ws-work",
                SplitOrientation::Horizontal,
                SplitSize::Percent { value: 72.0 },
                SLOT_CENTER,
                crate::ui_links::SLOT_CTX,
                200,
                Some(UI_CTX_WIDTH),
            ),
        ],
    )
}

fn center_fragment() -> Component {
    full_height_column(
        "ws-center-col",
        vec![split(
            "ws-center-split",
            SplitOrientation::Vertical,
            SplitSize::Auto,
            crate::ui::SLOT_STATUS,
            SLOT_STAGE,
            200,
            None,
        )],
    )
}

fn stage_fragment() -> Component {
    let note_pane = shown_when(
        tested(
            Inspector {
                title: t("notes.workspace.note"),
                content_slot: SLOT_NOTE_BODY.into(),
                actions: Vec::new(),
                tabs: None,
                collapsible: false,
            }
            .into_component("ws-note-pane")
            .expect("Inspector encode"),
            "ws-note-pane",
        ),
        pane_visible(TAB_NOTE),
    );
    let search_pane = shown_when(
        tested(search_pane(), "ws-search-pane"),
        pane_visible(TAB_SEARCH),
    );
    let graph_pane = shown_when(
        tested(crate::ui_graph::graph_view_component(), "ws-graph-pane"),
        pane_visible(TAB_GRAPH),
    );
    full_height_column("ws-stage-col", vec![note_pane, search_pane, graph_pane])
}

/// The editor with the conflict callout above it; the callout's pane takes
/// no room while its slot is hidden.
fn note_body_fragment() -> Component {
    split(
        "ws-note-split",
        SplitOrientation::Vertical,
        SplitSize::Auto,
        SLOT_CONFLICT,
        SLOT_EDITOR,
        // The browser applies the minimum also while the slot is hidden.
        0,
        None,
    )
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
    }
    .into_component("ws-fts-box")
    .expect("SearchBox encode");
    fts_box.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_FTS_QUERY),
    });
    fts_box.handlers = Some(on(
        EventKind::Change,
        backend_handler("fts_search", Vec::new(), &[]),
    ));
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
    column(
        "ws-search",
        vec![
            row("ws-search-modes", vec![words, meaning]),
            words_mode,
            meaning_mode,
        ],
        ui::Spacing::Md,
    )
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
        ]
        .into_iter()
        .find(|op| op.id() == s)
    }

    fn destructive(self) -> bool {
        matches!(self, DialogOp::FolderDelete | DialogOp::TagDelete)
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
        t(if spec.op.destructive() {
            "notes.dialog.delete"
        } else {
            "notes.dialog.save"
        }),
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
    let selected = param_str(params, UI_FOLDER);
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
        Err(e) => tentaflow_addon_sdk::log::warn(&format!("notes: folder tree not sent: {}", e.log_text())),
    }
}

// =============================================================================
// Editor
// =============================================================================

/// Characters and non-empty paragraphs of a note body.
pub(crate) fn text_counts(content: &str) -> (u64, u64) {
    let chars = content.chars().count() as u64;
    let paragraphs = content
        .split("\n\n")
        .filter(|p| !p.trim().is_empty())
        .count() as u64;
    (chars, paragraphs)
}

pub(crate) fn count_ops(content: &str) -> Vec<ui::PatchOp> {
    let (chars, paragraphs) = text_counts(content);
    vec![
        set_op(SP_ED_CHARS, CborValue::U64(chars)),
        set_op(SP_ED_PARAGRAPHS, CborValue::U64(paragraphs)),
    ]
}

pub(crate) fn send_editor_placeholder() {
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
    send_editor_slot(tested(empty, "ws-ed-empty"), Vec::new());
}

/// What the editor of one note is built from.
struct EditorInput<'a> {
    note_id: &'a str,
    title: &'a str,
    content: &'a str,
    can_write: bool,
    is_owner: bool,
    trashed: bool,
    pinned: bool,
    /// Draft: the first save creates the note (in `folder`).
    draft: bool,
    folder: Option<&'a str>,
    detail: Option<&'a NoteDetail>,
    /// (title_ms, content_ms) the editor shows; `None` for a draft.
    stamps: Option<(i64, i64)>,
}

/// Version a save started from, carried by the save itself: a save held
/// across a reconnect reaches a new epoch whose record already took the
/// stamps of the reopened editor, so reading the call's record would let an
/// older edit overwrite another author's save unseen.
#[derive(Debug, Clone, Copy, PartialEq)]
struct EditorBase {
    /// Epoch the editor was rendered under; its tab record follows that
    /// editor's own later saves, which its literals cannot.
    epoch: u64,
    /// Stamps the editor was rendered with, for a record no longer kept.
    stamps: Option<(i64, i64)>,
}

impl EditorBase {
    fn of_call() -> Self {
        EditorBase {
            epoch: crate::ui::panel_epoch(),
            stamps: None,
        }
    }

    /// `None` when the save carries no readable base: an action without
    /// one did not come from an editor of this addon.
    fn from_params(params: &JsonValue) -> Option<Self> {
        let epoch = param_str(params, "base_epoch")?.parse().ok()?;
        let title = params.get("seen_title_ms").and_then(|v| v.as_i64());
        let content = params.get("seen_content_ms").and_then(|v| v.as_i64());
        Some(EditorBase {
            epoch,
            stamps: title.zip(content),
        })
    }

    /// Stamps a save of `note_id` started from: the editor's tab record when
    /// it still has the note (it moved with the editor's own saves), else
    /// the stamps the editor was rendered with.
    fn seen(&self, record: &crate::ui::TabRecord, note_id: &str) -> Option<(i64, i64)> {
        record.stamps.get(note_id).copied().or(self.stamps)
    }
}

fn save_handlers(input: &EditorInput, field: &str) -> HandlerMap {
    let stamp = |ms: Option<i64>| ms.map(CborValue::I64).unwrap_or(CborValue::Null);
    let params = || {
        vec![
            ("note_id", text(input.note_id)),
            ("field", text(field)),
            ("draft", CborValue::Bool(input.draft)),
            ("folder", input.folder.map(text).unwrap_or(CborValue::Null)),
            // Text: an epoch past 2^53 would come back from the browser
            // as a BigInt, which the action's JSON does not carry.
            ("base_epoch", text(&crate::ui::panel_epoch().to_string())),
            ("seen_title_ms", stamp(input.stamps.map(|s| s.0))),
            ("seen_content_ms", stamp(input.stamps.map(|s| s.1))),
        ]
    };
    HandlerMap(vec![
        (
            EventKind::Input,
            local(LocalAction::Debounce {
                ms: 300,
                then: Box::new(backend_handler("save_note", params(), &[])),
            }),
        ),
        // Blur sends the edit still waiting in the debounce, with the value
        // its last Input carried; a second save of the same value would run
        // the whole after-write path again.
        (EventKind::Change, crate::ui::flush_edits()),
    ])
}

fn editor_textarea(
    id: &str,
    path: &str,
    placeholder: &str,
    rows: u8,
    input: &EditorInput,
    field: &str,
) -> Component {
    let writable = input.can_write && !input.trashed;
    let mut c = Textarea {
        bind_path: state_path(path),
        placeholder: Some(t(placeholder)),
        label: None,
        hint: None,
        validators: Vec::new(),
        max_length: (field == "title").then_some(MAX_TITLE_CHARS as u16),
        min_length: None,
        disabled: None,
        readonly: (!writable).then(|| lit_value(CborValue::Bool(true))),
        error: None,
        size: if field == "title" {
            InputSize::Lg
        } else {
            InputSize::Md
        },
        rows,
        autoresize: true,
        max_rows: None,
        monospace: false,
        variant: Some(InputVariant::Ghost),
    }
    .into_component(id)
    .expect("Textarea encode");
    if writable {
        c.handlers = Some(save_handlers(input, field));
    }
    with_a11y(tested(c, id), placeholder)
}

/// The callout of a save that met a newer version of `note_id`; its buttons
/// resolve that note, whichever note the editor shows by then.
fn conflict_callout(note_id: &str) -> Component {
    let callout = Callout {
        tone: Tone::Warning,
        icon: Some(icon(IconName::Warning)),
        title: Some(t("notes.workspace.conflict_title")),
        content: vec![
            text_c(
                "ws-conflict-text",
                t("notes.workspace.conflict_text"),
                TextStyle::Body,
                None,
            ),
            row(
                "ws-conflict-actions",
                vec![
                    button(
                        "ws-conflict-overwrite",
                        t("notes.workspace.conflict_overwrite"),
                        ButtonVariant::Primary,
                        Tone::Primary,
                        None,
                        backend_handler("conflict_overwrite", vec![("note_id", text(note_id))], &[]),
                    ),
                    button(
                        "ws-conflict-reload",
                        t("notes.workspace.conflict_reload"),
                        ButtonVariant::Secondary,
                        Tone::Neutral,
                        None,
                        backend_handler("conflict_reload", vec![("note_id", text(note_id))], &[]),
                    ),
                    button(
                        "ws-conflict-copy",
                        t("notes.workspace.conflict_copy"),
                        ButtonVariant::Ghost,
                        Tone::Neutral,
                        None,
                        backend_handler("conflict_copy", vec![("note_id", text(note_id))], &[]),
                    ),
                ],
            ),
        ],
    }
    .into_component("ws-conflict")
    .expect("Callout encode");
    tested(callout, "ws-conflict")
}

fn editor_fragment(ctx: &UserCtx, input: &EditorInput) -> Component {
    let id = input.note_id;
    let mut children = Vec::new();
    if input.trashed {
        let mut actions = Vec::new();
        if input.is_owner {
            actions.push(button(
                "ws-ed-restore",
                t("notes.trash.restore"),
                ButtonVariant::Secondary,
                Tone::Neutral,
                Some(IconName::Refresh),
                backend_handler("restore_note", vec![("note_id", text(id))], &[]),
            ));
            actions.push(button(
                "ws-ed-purge",
                t("notes.trash.purge"),
                ButtonVariant::Ghost,
                Tone::Critical,
                Some(IconName::Delete),
                local(LocalAction::Confirm {
                    title: tr("notes.trash.purge_confirm_title"),
                    message: tr("notes.trash.purge_confirm_message"),
                    destructive: true,
                    then: Box::new(backend_handler(
                        "purge_note",
                        vec![("note_id", text(id))],
                        &[],
                    )),
                }),
            ));
        }
        children.push(tested(
            Callout {
                tone: Tone::Warning,
                icon: Some(icon(IconName::Trash)),
                title: Some(t("notes.trash.in_trash")),
                content: vec![row("ws-ed-trash-actions", actions)],
            }
            .into_component("ws-ed-trashed")
            .expect("Callout encode"),
            "ws-ed-trashed",
        ));
    } else if !input.can_write {
        children.push(tested(
            text_c(
                "ws-ed-readonly",
                t("notes.workspace.readonly"),
                TextStyle::Caption,
                Some(Tone::Muted),
            ),
            "ws-ed-readonly",
        ));
    }


    children.push(editor_textarea(
        "note-title",
        SP_ED_TITLE,
        "notes.workspace.title_placeholder",
        1,
        input,
        "title",
    ));

    // Meta row: scope / share, dictated chip, save badge.
    let mut meta = Vec::new();
    if let Some(n) = input.detail {
        if n.is_owner && !input.trashed {
            meta.push(crate::ui_share::share_button(ctx, &n.id, &n.shares));
        } else {
            meta.push(scope_badge(
                "ws-ed-scope",
                n.is_owner,
                &n.scope,
                n.group_name.as_deref(),
            ));
        }
    } else {
        // A draft is private until its first save; then it is the owner's
        // note and gets the share button.
        meta.push(with_visible_bound(
            scope_badge("ws-ed-scope", true, "private", None),
            SP_ED_DRAFT,
        ));
        meta.push(with_visible_bound(
            crate::ui_share::share_button(ctx, id, &[]),
            SP_ED_EXISTS,
        ));
    }
    meta.push(crate::ui_dictate::dictated_chip());
    meta.push(with_visible_bound(
        tested(
            ui::Badge {
                variant: ui::BadgeVariant::Soft,
                tone: Tone::Success,
                label: t("notes.workspace.saved"),
                icon: Some(icon(IconName::Check)),
                count: None,
                max: 0,
                pulse: false,
            }
            .into_component("ws-ed-saved")
            .expect("Badge encode"),
            "ws-ed-saved",
        ),
        SP_ED_SAVED,
    ));
    children.push(row("ws-ed-meta", meta));

    children.push(editor_textarea(
        "note-content",
        SP_ED_CONTENT,
        "notes.workspace.content_placeholder",
        18,
        input,
        "content",
    ));
    children.push(crate::ui_dictate::partial_line());

    // Toolbar.
    let mut tools = Vec::new();
    if input.can_write && !input.trashed {
        tools.push(with_visible_bound(
            crate::ui_dictate::toolbar_mic(id),
            SP_ED_EXISTS,
        ));
    }
    tools.push(tested(
        text_c(
            "ws-ed-counter",
            t_with(
                "notes.workspace.counter",
                vec![
                    ("chars", bound(SP_ED_CHARS)),
                    ("paragraphs", bound(SP_ED_PARAGRAPHS)),
                ],
            ),
            TextStyle::Caption,
            Some(Tone::Muted),
        ),
        "ws-ed-counter",
    ));
    if input.is_owner && !input.trashed {
        let mut pin = button(
            "ws-ed-pin",
            t("notes.workspace.pin"),
            ButtonVariant::Ghost,
            Tone::Neutral,
            Some(IconName::Pin),
            backend_handler(
                "set_pinned",
                vec![("note_id", text(id)), ("pinned", CborValue::Bool(true))],
                &[],
            ),
        );
        pin.bind = Some(BindSpec::Show {
            path: state_path(SP_ED_PINNED),
            negate: true,
        });
        let mut unpin = button(
            "ws-ed-unpin",
            t("notes.workspace.unpin"),
            ButtonVariant::Ghost,
            Tone::Primary,
            Some(IconName::Pin),
            backend_handler(
                "set_pinned",
                vec![("note_id", text(id)), ("pinned", CborValue::Bool(false))],
                &[],
            ),
        );
        unpin.bind = Some(BindSpec::Show {
            path: state_path(SP_ED_PINNED),
            negate: false,
        });
        let trash = button(
            "ws-ed-trash",
            t("notes.trash.move"),
            ButtonVariant::Ghost,
            Tone::Critical,
            Some(IconName::Trash),
            local(LocalAction::Confirm {
                title: tr("notes.trash.move_confirm_title"),
                message: tr("notes.trash.move_confirm_message"),
                destructive: true,
                then: Box::new(backend_handler(
                    "trash_note",
                    vec![("note_id", text(id))],
                    &[],
                )),
            }),
        );
        tools.push(with_visible_bound(
            row("ws-ed-actions", vec![pin, unpin, trash]),
            SP_ED_EXISTS,
        ));
    }
    children.push(row("ws-ed-toolbar", tools));
    children.push(crate::ui_dictate::dock_area());
    tested(column("ws-ed", children, ui::Spacing::Sm), "ws-ed")
}

fn send_editor(ctx: &UserCtx, input: &EditorInput) {
    let (chars, paragraphs) = text_counts(input.content);
    let mut overlay = vec![
        entry(SP_ED_TITLE, text(input.title)),
        entry(SP_ED_CONTENT, text(input.content)),
        entry(SP_ED_SAVED, CborValue::Bool(false)),
        entry(SP_ED_PINNED, CborValue::Bool(input.pinned)),
        entry(SP_ED_EXISTS, CborValue::Bool(!input.draft)),
        entry(SP_ED_DRAFT, CborValue::Bool(input.draft)),
        entry(SP_ED_CHARS, CborValue::U64(chars)),
        entry(SP_ED_PARAGRAPHS, CborValue::U64(paragraphs)),
    ];
    let dictated = input
        .detail
        .map(|n| n.origin == "dictated")
        .unwrap_or(false);
    overlay.extend(crate::ui_dictate::editor_overlay_entries(dictated));
    send_editor_slot(editor_fragment(ctx, input), overlay);
}

/// Repaints the editor. The conflict callout belongs to the note the editor
/// showed, so every repaint (another note, a draft, the placeholder, a gone
/// note) hides it in the same message: a callout whose buttons name the
/// previous note never stays on screen.
fn send_editor_slot(fragment: Component, mut overlay: Vec<ui::StateEntry>) {
    overlay.push(entry(SP_ED_CONFLICT, CborValue::Bool(false)));
    send_slot(SLOT_EDITOR, fragment, Some(overlay));
}

/// Renders the editor of `note_id` (or a draft under it) and its context
/// panel, and records the versions the editor starts from. At most two
/// messages: the editor alone first, then the panel once its reads are done.
pub(crate) fn render_note(ctx: &UserCtx, note_id: &str, draft_folder: Option<&str>) -> JsonValue {
    crate::ui::one_message(|| render_note_now(ctx, note_id, draft_folder))
}

fn render_note_now(ctx: &UserCtx, note_id: &str, draft_folder: Option<&str>) -> JsonValue {
    let note = match db::get_note(ctx, note_id) {
        Ok(Some(n)) => Some(n),
        Ok(None) => match db::get_own_trashed_note(ctx, note_id) {
            Ok(n) => n,
            Err(e) => return fail(&e),
        },
        Err(e) => return fail(&e),
    };
    let mut tab = crate::ui::load_tab();
    tab.stash.remove(note_id);
    tab.editor = note_id.to_string();
    match note {
        Some(n) => {
            tab.stamps.insert(n.id.clone(), (n.title_ms, n.content_ms));
            crate::ui::store_tab(&mut tab);
            send_editor(
                ctx,
                &EditorInput {
                    note_id: &n.id,
                    title: &n.title,
                    content: &n.content,
                    can_write: n.can_write,
                    is_owner: n.is_owner,
                    trashed: n.trashed,
                    pinned: n.pinned,
                    draft: false,
                    folder: None,
                    detail: Some(&n),
                    stamps: Some((n.title_ms, n.content_ms)),
                },
            );
            // The note is what the click waits for: the browser shows it
            // while the panel is read, and decodes a smaller first message.
            crate::ui::flush_frame();
            crate::ui_links::send_ctx_for(ctx, &n);
            json!({"ok": true})
        }
        None => match crate::drafts::is_open(ctx, note_id) {
            // A remembered tab of a draft never saved: a fresh draft again.
            Ok(true) if crate::ui::valid_note_id(note_id) => {
                tab.stamps.remove(note_id);
                crate::ui::store_tab(&mut tab);
                send_editor(
                    ctx,
                    &EditorInput {
                        note_id,
                        title: "",
                        content: "",
                        can_write: true,
                        is_owner: true,
                        trashed: false,
                        pinned: false,
                        draft: true,
                        folder: draft_folder,
                        detail: None,
                        stamps: None,
                    },
                );
                crate::ui_links::send_ctx_placeholder();
                json!({"ok": true, "draft": true})
            }
            Ok(_) => {
                send_editor_slot(gone_fragment(note_id), Vec::new());
                crate::ui_links::send_ctx_placeholder();
                json!({"ok": false, "error": "not found"})
            }
            Err(e) => fail(&e),
        },
    }
}

pub(crate) fn gone_fragment(note_id: &str) -> Component {
    let close = button(
        "ws-ed-gone-close",
        t("notes.workspace.tab_close"),
        ButtonVariant::Secondary,
        Tone::Neutral,
        Some(IconName::X),
        sequence(vec![
            crate::ui::flush_edits(),
            // Tabs are matched by id, whatever their kind.
            local(LocalAction::ListRemove {
                path: state_path(UI_TABS),
                value: crate::ui::tab_element(lit(note_id), TAB_NOTE),
                select_path: Some(state_path(UI_ACTIVE_TAB)),
            }),
            tab_activate_handler(),
        ]),
    );
    tested(
        EmptyState {
            icon: icon(IconName::Warning),
            heading: t("notes.errors.not_found"),
            message: None,
            primary_action: Some(close),
            secondary_action: None,
            variant: EmptyStateVariant::Default,
        }
        .into_component("ws-ed-gone")
        .expect("EmptyState encode"),
        "ws-ed-gone",
    )
}

/// Leaving the note a dictation writes into ends that dictation like
/// "Zakończ i zapisz" (its partial lands in its own note first).
fn end_dictation(ctx: &UserCtx, next: &str) {
    let sess = crate::ui::load_session();
    if sess.dictating && sess.active != next {
        crate::ui_dictate::action_dictation_finish(ctx);
    }
}

/// Shows the note of the active tab (or the empty editor), as one message.
pub(crate) fn action_open_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    crate::ui::one_message(|| open_note(ctx, params))
}

fn open_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    crate::ui_search::leave_answer();
    let Some(note_id) = active_tab(params).map(str::to_string) else {
        end_dictation(ctx, "");
        send_editor_placeholder();
        crate::ui_links::send_ctx_placeholder();
        return json!({"ok": true});
    };
    end_dictation(ctx, &note_id);
    render_note(ctx, &note_id, None)
}

/// "Nowa notatka": the draft editor under the tab's id, and a fresh id for
/// the next one, as one message.
pub(crate) fn action_new_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    crate::ui::one_message(|| new_note(ctx, params))
}

fn new_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = active_tab(params).filter(|id| crate::ui::valid_note_id(id)) else {
        return json!({"ok": false, "error": "invalid draft id"});
    };
    let note_id = note_id.to_string();
    crate::ui_search::leave_answer();
    let next = match crate::drafts::issue(ctx) {
        Ok(id) => id,
        Err(e) => return fail(&e),
    };
    send_state_patch(vec![set_op(crate::ui::SP_NEW_ID, text(&next))]);
    end_dictation(ctx, &note_id);
    let folder = param_str(params, UI_FOLDER).map(str::to_string);
    // A missing wiki-link target names its note: it is created at once.
    if let Some(title) = param_str(params, "title") {
        let new = db::NewNote {
            title: bounded_title(title),
            ..db::NewNote::default()
        };
        if let Err(e) = db::create_note_with_id(ctx, &note_id, new) {
            return fail(&e);
        }
        if let Err(e) = crate::feed::send_own(ctx, std::slice::from_ref(&note_id)) {
            tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
        }
        crate::analysis::enqueue(&note_id);
    }
    render_note(ctx, &note_id, folder.as_deref())
}

fn bounded_title(value: &str) -> String {
    value
        .replace(['\r', '\n'], " ")
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}

/// Saves the title or the body of a note (or creates a draft's note). The
/// "saved" mark leaves on its own as soon as the write has won; what the
/// write feeds afterwards (collection, context panel) follows as one message.
pub(crate) fn action_save_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    crate::ui::one_message(|| save_note(ctx, params))
}

fn save_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = param_str(params, "note_id").filter(|id| crate::ui::valid_note_id(id))
    else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    let field = param_str(params, "field").unwrap_or("");
    if !matches!(field, "title" | "content") {
        return json!({"ok": false, "error": "invalid field"});
    }
    let Some(raw) = params.get("value").and_then(|v| v.as_str()) else {
        return json!({"ok": false, "error": "missing value"});
    };
    let value = if field == "title" {
        bounded_title(raw)
    } else {
        if raw.len() > MAX_CONTENT_BYTES {
            crate::ui::show_error_text(t("notes.errors.content_too_long"));
            return json!({"ok": false, "error": "content too long"});
        }
        raw.to_string()
    };
    let Some(base) = EditorBase::from_params(params) else {
        return json!({"ok": false, "error": "missing base"});
    };
    let draft = params.get("draft").and_then(|v| v.as_bool()) == Some(true);
    if draft {
        match crate::drafts::is_open(ctx, note_id) {
            Ok(true) => {
                return create_draft(ctx, note_id, field, value, param_str(params, "folder"))
            }
            Ok(false) => {}
            Err(e) => return fail(&e),
        }
    }
    save_field(ctx, note_id, field, value, false, base)
}

fn create_draft(
    ctx: &UserCtx,
    note_id: &str,
    field: &str,
    value: String,
    folder: Option<&str>,
) -> JsonValue {
    let mut new = db::NewNote {
        folder_id: folder.map(str::to_string),
        ..db::NewNote::default()
    };
    if field == "title" {
        new.title = value;
    } else {
        new.content = value;
    }
    if let Err(e) = db::create_note_with_id(ctx, note_id, new) {
        return fail(&e);
    }
    // The note exists now: the same controls and context panel as a note
    // opened from the list (B3), on the editor already on screen.
    send_state_patch(vec![
        set_op(SP_ED_EXISTS, CborValue::Bool(true)),
        set_op(SP_ED_DRAFT, CborValue::Bool(false)),
    ]);
    after_write(ctx, note_id, field == "content");
    if field != "content" {
        crate::ui_links::send_ctx(ctx, note_id);
    }
    json!({"ok": true, "created": true})
}

/// The "saved" mark of an accepted write and the stamps the tab's next save
/// starts from. It leaves before anything else the write causes (index,
/// collection, analysis queue, context panel): the user waits for the mark,
/// not for them. `content` is the stored body when the write changed it.
///
/// A save whose editor was rendered under an earlier epoch (held across a
/// reconnect) also moves that editor's record, and puts the saved `field`
/// value into the reopened editor when it shows the same note: it was
/// rendered from the version this save replaced.
fn mark_saved(
    note_id: &str,
    stamps: (i64, i64),
    content: Option<&str>,
    base: EditorBase,
    field: Option<(&str, &str)>,
) {
    let mut ops = vec![
        set_op(SP_ED_SAVED, CborValue::Bool(true)),
        set_op(SP_ED_CONFLICT, CborValue::Bool(false)),
    ];
    if let Some(content) = content {
        ops.extend(count_ops(content));
    }
    let held = base.epoch != crate::ui::panel_epoch();
    // Read before the mark only when it decides the mark's content: the
    // mark of an ordinary save goes out first.
    let early = held.then(crate::ui::load_tab);
    if let (Some((name, value)), Some(tab)) = (field, &early) {
        if tab.editor == note_id {
            let path = if name == "title" {
                SP_ED_TITLE
            } else {
                SP_ED_CONTENT
            };
            ops.push(set_op(path, text(value)));
        }
    }
    send_state_patch(ops);
    crate::ui::flush_frame();
    let mut tab = early.unwrap_or_else(crate::ui::load_tab);
    if held {
        let mut editor = crate::ui::load_tab_at(base.epoch);
        editor.stamps.insert(note_id.to_string(), stamps);
        crate::ui::store_tab_at(base.epoch, &mut editor);
    }
    tab.stamps.insert(note_id.to_string(), stamps);
    tab.stash.remove(note_id);
    crate::ui::store_tab(&mut tab);
}

/// Collection, analysis and context panel after an accepted write whose mark
/// is sent.
fn after_mark(ctx: &UserCtx, note_id: &str, content_changed: bool) {
    if let Err(e) = crate::feed::send_own(ctx, &[note_id.to_string()]) {
        tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
    }
    crate::analysis::enqueue(note_id);
    if content_changed {
        crate::ui_links::send_ctx(ctx, note_id);
    }
}

/// Mark, stamps, collection, context panel and analysis after an accepted
/// write that reported no stamps (a created draft, a dictation commit).
pub(crate) fn after_write(ctx: &UserCtx, note_id: &str, content_changed: bool) {
    if let Ok(Some(n)) = db::get_note(ctx, note_id) {
        mark_saved(
            &n.id,
            (n.title_ms, n.content_ms),
            content_changed.then_some(n.content.as_str()),
            EditorBase::of_call(),
            None,
        );
    }
    after_mark(ctx, note_id, content_changed);
}

fn save_field(
    ctx: &UserCtx,
    note_id: &str,
    field: &str,
    value: String,
    force: bool,
    base: EditorBase,
) -> JsonValue {
    let seen = base.seen(&crate::ui::load_tab_at(base.epoch), note_id);
    let mut edit = db::NoteEdit {
        force,
        ..db::NoteEdit::default()
    };
    if field == "title" {
        edit.title = Some(value.clone());
        edit.seen_title_ms = seen.map(|s| s.0);
    } else {
        edit.content = Some(value.clone());
        edit.seen_content_ms = seen.map(|s| s.1);
    }
    let content = (field == "content").then(|| db::clean_text(&value));
    let shown = content.as_deref().unwrap_or(&value);
    let saved = |title_ms, content_ms| {
        mark_saved(
            note_id,
            (title_ms, content_ms),
            content.as_deref(),
            base,
            Some((field, shown)),
        )
    };
    match db::save_note(ctx, note_id, edit, saved) {
        Ok(db::SaveOutcome::Saved) => {
            after_mark(ctx, note_id, content.is_some());
            json!({"ok": true})
        }
        Ok(db::SaveOutcome::Conflict(c)) => {
            let mut tab = crate::ui::load_tab();
            tab.stash
                .insert(note_id.to_string(), (c.field.to_string(), value));
            crate::ui::store_tab(&mut tab);
            // Content first: the slot is shown by the patch after it, in the
            // same message, so it never shows a previous note's callout.
            send_slot(SLOT_CONFLICT, conflict_callout(note_id), None);
            send_state_patch(vec![
                set_op(SP_ED_CONFLICT, CborValue::Bool(true)),
                set_op(SP_ED_SAVED, CborValue::Bool(false)),
            ]);
            json!({"ok": true, "conflict": c.field})
        }
        Err(e) => fail(&e),
    }
}

fn stashed(note_id: &str) -> Option<(String, String)> {
    crate::ui::load_tab().stash.get(note_id).cloned()
}

fn note_param(params: &JsonValue) -> Option<&str> {
    param_str(params, "note_id").filter(|id| crate::ui::valid_note_id(id))
}

/// Conflict: keep mine over the stored version.
pub(crate) fn action_conflict_overwrite(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    let Some((field, value)) = stashed(note_id) else {
        send_state_patch(vec![set_op(SP_ED_CONFLICT, CborValue::Bool(false))]);
        return json!({"ok": true});
    };
    save_field(ctx, note_id, &field, value, true, EditorBase::of_call())
}

/// Conflict: drop mine and show the stored version.
pub(crate) fn action_conflict_reload(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    render_note(ctx, note_id, None)
}

/// Conflict: my text goes to a new note; the stored version stays.
pub(crate) fn action_conflict_copy(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    let Some((field, value)) = stashed(note_id) else {
        return render_note(ctx, note_id, None);
    };
    let current = match db::get_note(ctx, note_id) {
        Ok(Some(n)) => n,
        Ok(None) => return fail(&NotesError::NotFound),
        Err(e) => return fail(&e),
    };
    let copy_title = tr_copy_title(&current.title);
    let new = if field == "title" {
        db::NewNote {
            title: value,
            content: current.content.clone(),
            ..db::NewNote::default()
        }
    } else {
        db::NewNote {
            title: copy_title,
            content: value,
            ..db::NewNote::default()
        }
    };
    let copy_id = match db::create_note(ctx, new) {
        Ok(id) => id,
        Err(e) => return fail(&e),
    };
    if let Err(e) = crate::feed::send_own(ctx, std::slice::from_ref(&copy_id)) {
        tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
    }
    crate::analysis::enqueue(&copy_id);
    let result = render_note(ctx, note_id, None);
    crate::ui::show_info_with_action(
        t("notes.workspace.copy_created"),
        button(
            "ws-status-open-copy",
            t("notes.workspace.open_copy"),
            ButtonVariant::Secondary,
            Tone::Primary,
            None,
            open_note_literal(&copy_id),
        ),
    );
    result
}

fn tr_copy_title(title: &str) -> String {
    let base = if title.trim().is_empty() {
        tr("notes.workspace.untitled")
    } else {
        title.to_string()
    };
    bounded_title(&crate::ui::tr_with(
        "notes.workspace.copy_title",
        &[("title", &base)],
    ))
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
                tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
            }
            crate::analysis::enqueue(note_id);
            send_state_patch(vec![set_op(SP_ED_SAVED, CborValue::Bool(true))]);
            json!({"ok": true})
        }
        Err(e) => fail(&e),
    }
}

pub(crate) fn action_set_pinned(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    let pinned = params.get("pinned").and_then(|v| v.as_bool()) == Some(true);
    match db::set_pinned(ctx, note_id, pinned) {
        Ok(()) => {
            send_state_patch(vec![set_op(SP_ED_PINNED, CborValue::Bool(pinned))]);
            if let Err(e) = crate::feed::send_own(ctx, &[note_id.to_string()]) {
                tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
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
    match crate::folders::move_note(ctx, note_id, folder) {
        Ok(()) => {
            if let Err(e) = crate::feed::send_own(ctx, &[note_id.to_string()]) {
                tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
            }
            send_folder_tree(ctx);
            json!({"ok": true})
        }
        Err(e) => fail(&e),
    }
}

/// Trash, restore and purge share their aftermath: the collection, the
/// folder counts and the editor of the note.
fn after_trash_change(ctx: &UserCtx, note_id: &str, purged: bool) -> JsonValue {
    if let Err(e) = crate::feed::send_own(ctx, &[note_id.to_string()]) {
        tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
    }
    send_folder_tree(ctx);
    if purged {
        send_editor_slot(gone_fragment(note_id), Vec::new());
        crate::ui_links::send_ctx_placeholder();
        return json!({"ok": true});
    }
    render_note(ctx, note_id, None)
}

pub(crate) fn action_trash_note(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = note_param(params) else {
        return json!({"ok": false, "error": "invalid note id"});
    };
    end_dictation(ctx, "");
    match crate::trash::move_to_trash(ctx, &[note_id.to_string()]) {
        Ok(_) => after_trash_change(ctx, note_id, false),
        Err(e) => fail(&e),
    }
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

    /// Regression (review CR-002): a save held across a reconnect was checked
    /// against the stamps of the editor reopened under the new epoch, so it
    /// overwrote another author's save without a conflict. Its base is the
    /// editor it came from; that editor's own earlier save is no conflict.
    #[test]
    fn a_held_save_keeps_the_base_of_its_editor() {
        let conn = crate::testdb::migrated();
        crate::testdb::insert_note(&conn, "n", "u1", "Tytuł", "ich wersja");
        conn.execute("UPDATE notes SET title_ms = 1000, content_ms = 5000", [])
            .unwrap();
        let ctx = UserCtx {
            user_id: "u1".into(),
            display_name: "User One".into(),
            group_ids: Vec::new(),
        };
        let target = db::parse_write_target(
            &crate::testdb::rows(&conn, &db::write_target_stmt(&ctx, "n"))[0],
        );
        let base = EditorBase::from_params(&json!({
            "base_epoch": "7",
            "seen_title_ms": 1000,
            "seen_content_ms": 4000,
        }))
        .expect("base of a rendered editor");
        let save = |record: &crate::ui::TabRecord| {
            db::find_conflict(
                &target,
                &db::NoteEdit {
                    content: Some("moja wersja".into()),
                    seen_content_ms: base.seen(record, "n").map(|s| s.1),
                    ..db::NoteEdit::default()
                },
            )
        };
        let record = |stamps: &[(i64, i64)]| crate::ui::TabRecord {
            stamps: stamps.iter().map(|s| ("n".to_string(), *s)).collect(),
            ..crate::ui::TabRecord::default()
        };

        // Another author saved after the editor was rendered.
        assert!(save(&record(&[(1000, 4000)])).is_some());
        assert!(save(&record(&[])).is_some(), "record gone: the literals decide");
        // The 5000 version is the editor's own earlier save.
        assert!(save(&record(&[(1000, 5000)])).is_none());
    }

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
        let report = validate_shell(&shell("note_1_a")).expect("shell is valid");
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

    #[test]
    fn view_handlers_fit_the_sequence_limit() {
        for steps in [
            view_steps(true, false, false, false, false),
            folder_scope_steps(None),
            tag_scope_steps(Some(bound("__item.id"))),
        ] {
            assert!(steps.len() <= 8, "{} steps", steps.len());
        }
        assert_eq!(folder_scope_steps(None).len(), 6);
        assert_eq!(tag_scope_steps(None).len(), 6);
    }
}
