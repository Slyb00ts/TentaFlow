// ============ File: widgets.rs - Notes controls and paths shared by both WASM modules ============
use tentaflow_addon_sdk::ui_v1::{self as ui, *};
use ui::Value as CborValue;

/// Server collection resumed by the client when its authority changes it.
pub(crate) const COLLECTION_ID: &str = "notes";

/// Id of the shown tab; it also picks the pane of the main area.
pub(crate) const UI_ACTIVE_TAB: &str = "__ui.active_tab";
/// Open tabs, each with a document or special tab id and a kind.
pub(crate) const UI_TABS: &str = "__ui.tabs";
pub(crate) const UI_CTX_OPEN: &str = "__ui.ctx_open";
pub(crate) const UI_CTX_TAB: &str = "__ui.ctx_tab";
pub(crate) const CTX_TAB_GRAPH: &str = "graph";
pub(crate) const UI_GRAPH_PROJECTS: &str = "__ui.graph_projects";
pub(crate) const UI_LOCAL_GRAPH: &str = "__ui.local_graph";
pub(crate) const UI_ED_CREATING: &str = "__ui.ed_creating";
pub(crate) const SLOT_CTX_BODY: &str = "ws-ctx-body";
/// A draft's first edit enables its saved-note controls in the open panel.
pub(crate) const SP_ED_CREATED: &str = "ed.created";

pub(crate) fn created_path(note_id: &str) -> String {
    format!("{SP_ED_CREATED}.{note_id}")
}

pub(crate) const TAB_NOTE: &str = "note";
/// Scratch list the "set a path from a bound value" step writes through
/// (`list_add` with `select_path`): SetState only takes literals.
pub(crate) const UI_SCRATCH: &str = "__ui.scratch";
/// Row of the note list shown selected: the clicked row, then the active
/// tab after every step that changes it (a search, graph or draft tab
/// matches no row). Kept apart from the active tab: a list click writes it
/// before its handler runs, and the tab steps must still see which tab was
/// active.
pub(crate) const UI_LIST_SELECTED: &str = "__ui.list_selected";

/// Open note tabs kept by the browser.
pub(crate) const MAX_TABS: u32 = 20;

/// Zone of the phone layout (on narrow panels one zone shows at a
/// time): a map whose truthy keys (`side`, `main`, `editor`, `ctx`) are what
/// each zone's `hidden_unless` reads. Ignored on wider panels.
pub(crate) const UI_PH: &str = "__ui.ph";
pub(crate) fn set_state(path: &str, value: CborValue) -> Handler {
    local(LocalAction::SetState {
        path: state_path(path),
        value,
    })
}

pub(crate) fn delete_state(path: &str) -> Handler {
    local(LocalAction::DeleteState {
        path: state_path(path),
    })
}

/// Writes the resolved `value` (a bound path) to `target`: SetState takes
/// only literals, `list_add` with a `select_path` writes its value there.
pub(crate) fn set_from(target: &str, value: BindRef) -> Handler {
    local(LocalAction::ListAdd {
        path: state_path(UI_SCRATCH),
        value,
        max_len: 1,
        select_path: Some(state_path(target)),
    })
}

/// Moves the list selection to the active tab, or clears it when no tab is
/// open. No Sequence inside, so it can be a step of one.
pub(crate) fn follow_active() -> Handler {
    local(LocalAction::Conditional {
        when: StateCondition::IsFalsy {
            path: state_path(UI_ACTIVE_TAB),
        },
        then: std::boxed::Box::new(delete_state(UI_LIST_SELECTED)),
        else_branch: Some(std::boxed::Box::new(set_from(
            UI_LIST_SELECTED,
            bound(UI_ACTIVE_TAB),
        ))),
    })
}

/// The tab element `{id, kind}` with the id `id` resolves to.
pub(crate) fn tab_element(id: BindRef, kind: &str) -> BindRef {
    record(vec![("id", id), ("kind", lit(kind))])
}

/// Adds the tab `{id, kind}` (or finds it open) and makes it the active one;
/// its pane shows because the active tab picks the pane.
pub(crate) fn add_tab(id: BindRef, kind: &str) -> Handler {
    local(LocalAction::ListAdd {
        path: state_path(UI_TABS),
        value: tab_element(id, kind),
        max_len: MAX_TABS,
        select_path: Some(state_path(UI_ACTIVE_TAB)),
    })
}

/// The one zone a phone shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PhoneZone {
    /// Navigation and the note list.
    #[cfg(not(feature = "client"))]
    List,
    /// Search or graph pane of the work area.
    #[cfg(not(feature = "client"))]
    Work,
    /// The note editor.
    Editor,
    /// The context panel of the note.
    #[cfg(not(feature = "client"))]
    Context,
}

impl PhoneZone {
    /// The `__ui.ph` map of the zone: one step writes every flag at once.
    pub(crate) fn value(self) -> CborValue {
        let keys: &[&str] = match self {
            #[cfg(not(feature = "client"))]
            PhoneZone::List => &["side"],
            #[cfg(not(feature = "client"))]
            PhoneZone::Work => &["main"],
            PhoneZone::Editor => &["main", "editor"],
            // The context is a sheet over the lower half: the note stays
            // visible above it.
            #[cfg(not(feature = "client"))]
            PhoneZone::Context => &["main", "editor", "ctx"],
        };
        CborValue::Map(
            keys.iter()
                .map(|k| (CborValue::Text((*k).into()), CborValue::Bool(true)))
                .collect(),
        )
    }
}

/// Step switching a phone to `z`; a no-op on wider panels.
pub(crate) fn zone(z: PhoneZone) -> Handler {
    set_state(UI_PH, z.value())
}

pub(crate) fn open_note_steps(value: BindRef) -> Vec<Handler> {
    vec![
        add_tab(value, TAB_NOTE),
        follow_active(),
        zone(PhoneZone::Editor),
    ]
}

#[cfg(feature = "client")]
pub(crate) fn select_note(id: &str) -> Handler {
    sequence(open_note_steps(lit(id)))
}

/// Browser-resolved text `key`.
pub(crate) fn t(key: &str) -> BindRef {
    t_with(key, Vec::new())
}

/// Browser-resolved text `key` with its `{name}` / `{name|...}` arguments.
pub(crate) fn t_with(key: &str, args: Vec<(&str, BindRef)>) -> BindRef {
    BindRef::I18n {
        key: key.into(),
        args: args
            .into_iter()
            .map(|(name, value)| I18nArg {
                name: name.into(),
                value,
            })
            .collect(),
    }
}

pub(crate) fn on(kind: EventKind, handler: Handler) -> HandlerMap {
    HandlerMap(vec![(kind, handler)])
}

pub(crate) fn local(action: LocalAction) -> Handler {
    Handler::Local(action)
}

pub(crate) fn sequence(steps: Vec<Handler>) -> Handler {
    local(LocalAction::Sequence { steps })
}

pub(crate) fn icon(name: IconName) -> IconRef {
    IconRef::Named {
        name,
        size: None,
        tone: None,
    }
}

/// Sets `test_id` (rendered as `data-testid`) for browser tests.
pub(crate) fn tested(mut c: Component, test_id: &str) -> Component {
    c.test_id = TestId::new(test_id).ok();
    c
}

/// Accessible name of a label-less control; the form renderers refuse a
/// SearchBox / Input / Textarea without one.
pub(crate) fn with_a11y(mut c: Component, key: &str) -> Component {
    c.a11y = Some(Accessibility {
        label: Some(t(key)),
        ..Default::default()
    });
    c
}

/// Shows `c` only while `visible` resolves truthy. The renderer hides an
/// element only on an explicit `false`, so every flag used here is written as
/// a boolean.
pub(crate) fn shown_when(mut c: Component, visible: BindRef) -> Component {
    c.visibility = Some(Visibility {
        visible: Some(visible),
        ..Visibility::default()
    });
    c
}

pub(crate) fn with_visible_bound(c: Component, path: &str) -> Component {
    shown_when(c, bound(path))
}

pub(crate) fn text_c(
    id: &str,
    content: BindRef,
    style: TextStyle,
    tone: Option<Tone>,
) -> Component {
    Text {
        content,
        style,
        tone,
        align: None,
        wrap: None,
        max_lines: None,
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component(id)
    .expect("Text encode")
}

/// Small button; `id` doubles as its test id.
pub(crate) fn button(
    id: &str,
    label: BindRef,
    variant: ButtonVariant,
    tone: Tone,
    leading: Option<IconName>,
    handler: Handler,
) -> Component {
    let mut c = Button {
        variant,
        tone,
        label,
        icon_leading: leading.map(icon),
        icon_trailing: None,
        size: ButtonSize::Sm,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Compact,
        icon_position: None,
    }
    .into_component(id)
    .expect("Button encode");
    c.handlers = Some(on(EventKind::Click, handler));
    tested(c, id)
}

/// Plain column box with a gap.
pub(crate) fn column(id: &str, children: Vec<Component>, gap: ui::Spacing) -> Component {
    column_box(children, gap)
        .into_component(id)
        .expect("Box encode")
}

/// The column before it is encoded, for a caller that still sets a property:
/// decoding one back would link every component decoder into the client module.
pub(crate) fn column_box(children: Vec<Component>, gap: ui::Spacing) -> ui::Box {
    ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children,
        style: None,
        direction: Some(FlexDirection::Column),
        gap: Some(gap),
        align: Some(FlexAlign::Stretch),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
}

/// Row of children, wrapping.
pub(crate) fn row(id: &str, children: Vec<Component>) -> Component {
    ui::Cluster {
        gap: ui::Spacing::Sm,
        align: FlexAlign::Center,
        justify: ui::FlexJustify::Start,
        children,
        wrap: Some(true),
        overflow_indicator: None,
    }
    .into_component(id)
    .expect("Cluster encode")
}

pub(crate) fn set_op(path: &str, value: CborValue) -> PatchOp {
    PatchOp {
        path: state_path(path),
        op: PatchOpKind::Set { value },
    }
}

/// A browser id must be safe as a single state path segment. Claiming a
/// reservation additionally requires its exact signed format.
pub(crate) fn valid_note_id(id: &str) -> bool {
    id.len() <= 64
        && id.starts_with("note_")
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Meta row under the note's title (author, save state, sharing, folder,
/// tags, the note menu), drawn by the editor beside its title.
pub(crate) const SLOT_ED_META: &str = "ws-ed-meta-ctx";
pub(crate) const SLOT_DIALOG: &str = "ws-dialog";

pub(crate) const UI_FOLDER: &str = "__ui.folder";
pub(crate) const UI_TREE_EXPANDED: &str = "__ui.tree_expanded";
pub(crate) const UI_PROJECT: &str = "__ui.project";
pub(crate) const PROJECTS: &str = "projects";
pub(crate) const VIEW_ALL: &str = "all";
pub(crate) const VIEW_PINNED: &str = "pinned";
pub(crate) const VIEW_MINE: &str = "mine";
pub(crate) const VIEW_SHARED: &str = "shared";
pub(crate) const VIEW_TRASH: &str = "trash";
pub(crate) const UI_Q: &str = "__ui.q";
pub(crate) const UI_TAG: &str = "__ui.tag";
pub(crate) const TAB_SEARCH: &str = "search";
pub(crate) const UI_SEARCH_SEM: &str = "__ui.search_sem";
pub(crate) const UI_FTS_QUERY: &str = "__ui.fts_query";
#[cfg(any(feature = "client", test))]
pub(crate) const UI_DLG_TEXT: &str = "__ui.dlg_text";
#[cfg(any(feature = "client", test))]
pub(crate) const UI_DLG_TARGET: &str = "__ui.dlg_target";

/// The `__ui.q` map of view `view`. The trash flag is always present: the
/// list shows trashed notes only in the trash.
pub(crate) fn view_value(view: &str) -> CborValue {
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

/// Folder choice standing for the root (a Select needs a non-null value).
pub(crate) const ROOT_TARGET: &str = "__root";

pub(crate) const UI_CTX_READY: &str = "__ui.ctx_ready";
pub(crate) const UI_CTX_CREATED: &str = "__ui.ctx_created";
pub(crate) const UI_CTX_TAGS: &str = "__ui.ctx_tags";
pub(crate) const UI_META_TAGS: &str = "__ui.meta_tags";
pub(crate) const META_TAGS_MAX: u32 = 12;
pub(crate) const SP_CTX_DATA: &str = "ctx.data";

/// Only one document's data is resident. A reply still in flight when the
/// reader switches cannot provide properties to a different document.
pub(crate) fn context_path(note_id: &str, field: &str) -> String {
    format!("{SP_CTX_DATA}.{note_id}.{field}")
}

/// Collection of the owner's folders for queries and pickers.
pub(crate) const FOLDERS: &str = "folders";
/// Field of a folder's record with the number of its ancestor at `level`.
pub(crate) fn level_field(level: u64) -> String {
    format!("c{level}")
}

/// Row of the move dialog's folder list.
pub(crate) const TPL_DLG_FOLDER: &str = "ws-dlg-folder";

pub(crate) fn text(s: &str) -> CborValue {
    CborValue::Text(s.to_string())
}

pub(crate) const SP_SEARCH_ACCESS: &str = "search.access";
pub(crate) const SP_SEARCH_TEXT: &str = "search.text";
pub(crate) const SEARCH_GROUP_LOSS: &str = "groups:";
pub(crate) const SEARCH_PROJECT_LOSS: &str = "projects:";
pub(crate) const UI_FTS_ITEMS: &str = "__ui.fts_items";
pub(crate) const UI_DLG_TITLE: &str = "__ui.dlg_title";
pub(crate) const SP_REFRESH: &str = "ed.refresh";

#[cfg(not(feature = "client"))]
pub(crate) fn client_handler(
    handler: tentaflow_addon_sdk::ClientHandlerRef,
    include: &[&str],
) -> Handler {
    handler.handler(
        CborMap::default(),
        include.iter().map(|p| state_path(p)).collect(),
    )
}
pub(crate) const MAX_QUERY_CHARS: usize = 256;
#[cfg(any(feature = "client", test))]
pub(crate) const UI_DLG_ERROR: &str = "__ui.dlg_error";
#[cfg(any(feature = "client", test))]
pub(crate) const UI_DLG_ERROR_SHOWN: &str = "__ui.dlg_error_shown";
#[cfg(feature = "client")]
pub(crate) const UI_DIALOG: &str = "__ui.dialog";
#[cfg(not(feature = "client"))]
pub(crate) fn for_note(component: Component, id: &str) -> Component {
    let confirmed = match_ref(
        bound(UI_CTX_READY),
        vec![(text(id), lit_value(CborValue::Bool(true)))],
        lit_value(CborValue::Bool(false)),
    );
    shown_when(
        component,
        match_ref(
            bound(UI_ACTIVE_TAB),
            vec![(text(id), confirmed)],
            lit_value(CborValue::Bool(false)),
        ),
    )
}

/// Longest folder name, in characters.
pub(crate) const NAME_MAX_CHARS: usize = 128;
