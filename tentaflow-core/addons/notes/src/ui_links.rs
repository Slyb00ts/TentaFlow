// ============ File: ui_links.rs - Context tabs for wiki-links, the local graph, contents, properties and history ============

use tentaflow_addon_sdk::ui_v1::{self as ui, bound, lit, lit_value, match_ref, state_path};
use tentaflow_addon_sdk::ui_v1::{
    BindSpec, ButtonVariant, Card, CardVariant, Component, Density, EmptyState, EmptyStateVariant,
    EventKind, IconName, PersistShape, ShadowToken, TabItem, Tabs, TabsVariant, TagInput,
    TextStyle, Tone, Value as CborValue, ValueFormat,
};

use crate::db::{self, NoteDetail, UserCtx};
use crate::ui::{
    button, column, error_fragment, icon, in_zone, on, phone_only, responsive_row, row,
    scope_badge, send_state_patch, set_op, shown_when, t, t_with, tested, text_c,
    with_visible_bound, zone, PhoneZone, UI_ACTIVE_TAB,
};
use crate::widgets::{
    context_path, text, CTX_TAB_GRAPH, FOLDERS, ROOT_TARGET, SLOT_CTX_BODY, SP_CTX_DATA,
    UI_CTX_CREATED, UI_CTX_TAB, UI_CTX_TAGS,
};
use crate::wikilinks::{InLink, OutLink};

/// The panel's frame and the shared body below the active strip.
pub(crate) const SLOT_CTX: &str = "ws-ctx";
pub(crate) const CTX_TAB_LINKS: &str = "links";
const CTX_TAB_TOC: &str = "toc";
pub(crate) const CTX_TAB_INFO: &str = "info";
const CTX_TAB_HISTORY: &str = "history";

/// Values `UI_CTX_TAB` may persist: every tab of the panel.
pub(crate) fn ctx_tab_shape() -> PersistShape {
    PersistShape::Enum {
        values: [
            CTX_TAB_LINKS,
            CTX_TAB_TOC,
            CTX_TAB_GRAPH,
            CTX_TAB_INFO,
            CTX_TAB_HISTORY,
        ]
        .map(String::from)
        .to_vec(),
    }
}

const MAX_TOC: usize = 64;

fn section_title(id: &str, key: &str) -> Component {
    text_c(id, t(key), TextStyle::Overline, Some(Tone::Muted))
}

fn caption(id: &str, content: ui::BindRef) -> Component {
    text_c(id, content, TextStyle::Caption, Some(Tone::Muted))
}

pub(crate) fn access_is_write(expected: bool) -> ui::BindRef {
    crate::split::workspace::active(
        crate::ui_workspace::UI_ED_ACCESS,
        crate::split::workspace::ACCESS,
        |access| {
            match_ref(
                access,
                vec![(
                    CborValue::Text("write".into()),
                    crate::ui::lit_bool(expected),
                )],
                crate::ui::lit_bool(!expected),
            )
        },
    )
}

/// The strip outlives both the note's content and changes to its write
/// handle. Only the history tab depends on that handle.
pub(crate) fn ctx_frame() -> Component {
    // Switching between notes hides the previous body immediately. A
    // pending read is neither an empty workspace nor an access refusal.
    let empty = shown_when(
        empty_state(
            "ws-ctx-empty",
            IconName::Sparkle,
            t("notes.links.none_title"),
            t("notes.links.none_hint"),
        ),
        match_ref(
            bound(UI_ACTIVE_TAB),
            vec![(CborValue::Null, crate::ui::lit_bool(true))],
            crate::ui::lit_bool(false),
        ),
    );
    let mut back = ui::Box::try_from_component(&responsive_row(
        "ws-ctx-phone",
        vec![button(
            "ws-ctx-back",
            t("notes.phone.back_to_note"),
            ButtonVariant::Ghost,
            Tone::Neutral,
            Some(IconName::ArrowLeft),
            zone(PhoneZone::Editor),
        )],
        phone_only(),
    ))
    .expect("Box decode");
    back.padding = Some(ui::Spacing::Sm);
    let back = back.into_component("ws-ctx-phone").expect("Box encode");
    let item = |id: &str, key: &str| TabItem {
        id: id.into(),
        label: t(key),
        icon: None,
        badge: None,
        locked: false,
        content_template_id: None,
        visible_when: (id == CTX_TAB_HISTORY).then(|| access_is_write(true)),
    };
    let tabs = Tabs {
        variant: TabsVariant::Underlined,
        items: vec![
            item(CTX_TAB_HISTORY, "notes.ctx.history"),
            item(CTX_TAB_LINKS, "notes.ctx.links"),
            item(CTX_TAB_TOC, "notes.ctx.toc"),
            item(CTX_TAB_GRAPH, "notes.ctx.graph"),
            item(CTX_TAB_INFO, "notes.ctx.info"),
        ],
        active_id: bound(UI_CTX_TAB),
        content_slot: SLOT_CTX_BODY.into(),
        density: Density::Compact,
    }
    .into_component("ws-ctx-tabs")
    .expect("Tabs encode");
    let mut style = crate::ui::panel_style();
    style.overflow_y = Some(ui::Overflow::Auto);
    // N01: the strip stands at the panel's top edge and its line runs the
    // panel's full width; the panes keep their own inset (`ctx_body`).
    let frame = ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children: vec![back, tested(tabs, "ws-ctx-tabs"), empty],
        style: Some(style),
        direction: Some(ui::FlexDirection::Column),
        gap: Some(ui::Spacing::Zero),
        align: Some(ui::FlexAlign::Stretch),
        justify: None,
        responsive: Some(sheet_zone()),
        collapse_priority: None,
    }
    .into_component("ws-ctx-frame")
    .expect("Box encode");
    tested(frame, "ws-ctx-frame")
}

/// The context zone of a phone: a sheet over the lower half of the note,
/// which stays in its own zone above it.
fn sheet_zone() -> Vec<ui::ResponsiveRule> {
    let mut rules = in_zone("ctx");
    for rule in &mut rules {
        rule.sheet = Some(ui::SheetDetent::Medium);
    }
    rules
}

/// Shown while tab `tab` of the panel is active (Powiązania without one,
/// and in place of Historia on a note without it).
fn tab_visible(tab: &str, history: bool) -> ui::BindRef {
    let case = |id: &str, shown: bool| {
        (
            CborValue::Text(id.into()),
            lit_value(CborValue::Bool(shown)),
        )
    };
    let history_visible = if history && matches!(tab, CTX_TAB_HISTORY | CTX_TAB_LINKS) {
        access_is_write(tab == CTX_TAB_HISTORY)
    } else {
        crate::ui::lit_bool(tab == CTX_TAB_LINKS)
    };
    match_ref(
        bound(UI_CTX_TAB),
        vec![
            case(CTX_TAB_TOC, tab == CTX_TAB_TOC),
            case(CTX_TAB_GRAPH, tab == CTX_TAB_GRAPH),
            case(CTX_TAB_INFO, tab == CTX_TAB_INFO),
            (CborValue::Text(CTX_TAB_HISTORY.into()), history_visible),
        ],
        lit_value(CborValue::Bool(tab == CTX_TAB_LINKS)),
    )
}

/// The panes of the tabs, each shown while its tab is active; `history` is
/// the Historia pane of a note the user may write.
fn ctx_body(
    graph: Vec<Component>,
    links: Vec<Component>,
    toc: Vec<Component>,
    info: Vec<Component>,
    history: Option<Component>,
    draft: bool,
) -> Component {
    let has_history = history.is_some();
    let pane = |id: &str, tab: &str, children: Vec<Component>| {
        shown_when(
            tested(column(id, children, ui::Spacing::Md), id),
            tab_visible(tab, has_history),
        )
    };
    // History already needs three matches for the tab, active pane and write access.
    // Gate their common parent so the first save only reveals existing controls.
    let mut panes = vec![
        pane("ws-ctx-pane-links", CTX_TAB_LINKS, links),
        pane("ws-ctx-pane-toc", CTX_TAB_TOC, toc),
        pane("ws-ctx-pane-graph", CTX_TAB_GRAPH, graph),
        pane("ws-ctx-pane-info", CTX_TAB_INFO, info),
    ];
    if let Some(history) = history {
        panes.push(pane("ws-ctx-pane-history", CTX_TAB_HISTORY, vec![history]));
    }
    let panes = with_visible_bound(
        column("ws-ctx-panes", panes, ui::Spacing::Md),
        UI_CTX_CREATED,
    );
    let placeholder = draft.then(|| {
        let mut fresh = empty_state(
            "ws-ctx-draft",
            IconName::Edit,
            t("notes.links.draft_title"),
            t("notes.links.draft_hint"),
        );
        fresh.bind = Some(BindSpec::Show {
            path: state_path(UI_CTX_CREATED),
            negate: true,
        });
        fresh
    });
    // The panes stand in from the panel's edge (N01) and start one step below
    // the tab strip, whatever their first element is; the phone sheet has its
    // own side inset.
    let inset = |side: ui::SpaceValue| ui::EdgeValues {
        top: Some(ui::Spacing::Sm.into()),
        right: Some(side),
        bottom: None,
        left: Some(side),
    };
    let mut phone = ui::ResponsiveRule::at(ui::ContainerWidth::Px(crate::ui::PHONE_MAX_PX));
    phone.padding = Some(inset(0u16.into()));
    let panel = ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: placeholder.into_iter().chain([panes]).collect(),
        style: Some(ui::BoxStyle {
            // N01 `.nt-ctx-body`: 16 px from the panel's edge.
            padding: Some(inset(ui::Spacing::Lg.into())),
            ..ui::BoxStyle::new()
        }),
        direction: Some(ui::FlexDirection::Column),
        gap: Some(ui::Spacing::Md),
        align: Some(ui::FlexAlign::Stretch),
        justify: None,
        responsive: Some(vec![phone]),
        collapse_priority: None,
    }
    .into_component("ws-ctx-panel")
    .expect("Box encode");
    tested(panel, "ws-ctx-panel")
}

fn empty_state(
    id: &str,
    icon_name: IconName,
    heading: ui::BindRef,
    hint: ui::BindRef,
) -> Component {
    tested(
        EmptyState {
            icon: icon(icon_name),
            heading,
            message: Some(hint),
            primary_action: None,
            secondary_action: None,
            variant: EmptyStateVariant::Compact,
        }
        .into_component(id)
        .expect("EmptyState encode"),
        id,
    )
}

pub(crate) fn unavailable() -> Component {
    empty_state(
        "ws-ctx-unavailable",
        IconName::Sparkle,
        t("notes.links.unavailable"),
        lit(""),
    )
}

/// The panel of a draft: "new note" until its first edit creates the note,
/// then the panel of that (still empty) note, switched by the same flag that
/// shows the note's controls in the editor. Core tells the addon about the
/// creation as an event, outside any call of this tab, so the switch is
/// state the panel already holds rather than a repaint.
pub(crate) fn draft_body(ctx: &UserCtx, note_id: &str, folder_id: Option<&str>) -> Component {
    let note = NoteDetail {
        id: note_id.to_string(),
        title: String::new(),
        content: String::new(),
        owner_user_id: ctx.user_id.clone(),
        created_at: db::now_unix(),
        tags: Vec::new(),
        scope: "private".into(),
        group_name: None,
        project_id: None,
        project_name: None,
        shares: Vec::new(),
        can_write: true,
        is_owner: true,
        folder_id: folder_id.map(str::to_string),
        trashed: false,
    };
    let data = PanelData {
        version: 0,
        outgoing: Vec::new(),
        incoming: Vec::new(),
        headings: Vec::new(),
    };
    publish_panel(&note, Some(&data));
    ctx_fragment(ctx, &note, &data, true)
}

/// Only the browser that still shows this note may mount the returned controls.
pub(crate) fn note_body(ctx: &UserCtx, n: &NoteDetail) -> (Component, bool) {
    match read_panel(ctx, n) {
        Ok(data) => {
            publish_panel(n, Some(&data));
            (ctx_fragment(ctx, n, &data, false), !n.trashed)
        }
        Err(e) => {
            publish_panel(n, None);
            (error_fragment("ws-ctx-error", &e), false)
        }
    }
}

// Backlinks and headings can exceed the server function's reply limit.
// Keep variable data in state, separate from the bounded control tree.
fn publish_panel(n: &NoteDetail, data: Option<&PanelData>) {
    let details = CborValue::Map(vec![
        (
            text("folder"),
            text(n.folder_id.as_deref().unwrap_or(ROOT_TARGET)),
        ),
        (
            text("project"),
            n.project_id.as_deref().map_or(CborValue::Null, text),
        ),
        (
            text("incoming"),
            incoming_value(data.map_or(&[], |d| d.incoming.as_slice())),
        ),
        (
            text("toc"),
            CborValue::Array(
                data.into_iter()
                    .flat_map(|d| &d.headings)
                    .map(|h| {
                        let indent = "  ".repeat(usize::from(h.level.saturating_sub(1)));
                        CborValue::Text(format!("{indent}{}", h.text))
                    })
                    .collect(),
            ),
        ),
    ]);
    let mut ops = vec![set_op(
        SP_CTX_DATA,
        CborValue::Map(vec![(text(&n.id), details)]),
    )];
    if let Some(data) = data {
        ops.push(set_op(&out_path(&n.id), outgoing_value(&data.outgoing)));
        ops.push(set_op(
            &crate::links::stale_path(&n.id, data.version),
            CborValue::Bool(false),
        ));
    }
    send_state_patch(ops);
}

/// What the panel shows besides the note itself.
struct PanelData {
    /// Link version the panel is rendered at (its stale notice).
    version: i64,
    outgoing: Vec<OutLink>,
    incoming: Vec<InLink>,
    headings: Vec<crate::markup::Heading>,
}

/// Opening a note needs a single SQL batch. Core materialises its local
/// graph separately, only when that tab is visible.
fn read_panel(ctx: &UserCtx, n: &NoteDetail) -> Result<PanelData, crate::errors::NotesError> {
    let mut rows = db::read_lists(&[
        crate::links::version_list(&n.id),
        crate::wikilinks::links_list(&n.id),
        crate::wikilinks::targets_list(ctx, &n.id),
        crate::wikilinks::incoming_list(ctx, &n.id, &n.title),
    ])?
    .into_iter();
    let mut next = || rows.next().unwrap_or_default();
    let version = next()
        .first()
        .and_then(|row| row.first())
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let outgoing = crate::wikilinks::outgoing_from_rows(&next(), &next(), &ctx.user_id);
    let incoming = crate::wikilinks::incoming_from_rows(&next(), &n.title);
    Ok(PanelData {
        version,
        outgoing,
        incoming,
        headings: crate::markup::parse(&n.content)
            .headings
            .into_iter()
            .take(MAX_TOC)
            .collect(),
    })
}

fn ctx_fragment(ctx: &UserCtx, n: &NoteDetail, data: &PanelData, draft: bool) -> Component {
    let mut links = vec![stale_notice(&n.id, data.version)];
    links.extend(wikilink_sections(&n.id, data));
    let graph = if n.trashed {
        vec![caption("ws-ctx-graph-trash", t("notes.links.unavailable"))]
    } else {
        vec![crate::ui_knowledge::local_graph(&n.id)]
    };
    ctx_body(
        graph,
        links,
        toc_section(&n.id, &data.headings),
        properties_section(ctx, n),
        (n.can_write && !n.trashed).then(history_component),
        draft,
    )
}

/// The note's version history on the editor's room handle: Core lists the
/// versions over the room channel, and the picked one goes to the `__ui`
/// path the editor compares against.
fn history_component() -> Component {
    let history = ui::DocHistory {
        doc_path: state_path(crate::ui_workspace::SP_ED_HANDLES),
        version_path: state_path(crate::ui_workspace::UI_ED_VERSION),
        doc_id: Some(crate::ui_workspace::editor_doc_id()),
        handles_path: Some(state_path(crate::ui_workspace::SP_ED_HANDLES)),
        version_map_path: Some(state_path(crate::ui_workspace::UI_ED_VERSION)),
    }
    .into_component("ws-ctx-history")
    .expect("DocHistory encode");
    tested(history, "ws-ctx-history")
}

/// "Links changed" notice of a panel rendered at `version`: shown once the
/// service tick flags that version stale.
fn stale_notice(note_id: &str, version: i64) -> Component {
    let refresh = button(
        "ws-ctx-refresh",
        t("notes.links.refresh"),
        ButtonVariant::Secondary,
        Tone::Primary,
        Some(IconName::Refresh),
        crate::widgets::client_handler(crate::rpc::SHOW_CTX, &[]),
    );
    with_visible_bound(
        tested(
            column(
                "ws-ctx-stale",
                vec![
                    caption("ws-ctx-stale-text", t("notes.links.changed")),
                    refresh,
                ],
                ui::Spacing::Xs,
            ),
            "ws-ctx-stale",
        ),
        &crate::links::stale_path(note_id, version),
    )
}

// =============================================================================
// Wiki-links
// =============================================================================

/// Title of the note "Utwórz" makes, read by `new_note` (browser-only).
pub(crate) const UI_LINK_TITLE: &str = "__ui.link_title";

/// One linked note as a card (N01): the whole card opens it (in a new tab,
/// as every link of a note does); its title, the folder it is in and when
/// it last changed, and for a backlink what it says around the link with
/// the link marked.
fn link_card(id: &str, backlink: bool) -> Component {
    let name = match_ref(
        bound("__item.title"),
        vec![(
            CborValue::Text(String::new()),
            t("notes.workspace.untitled"),
        )],
        bound("__item.title"),
    );
    let folder = folder_title(state_path("__item.folder"));
    let title = ui::Text {
        content: name.clone(),
        style: TextStyle::BodyStrong,
        tone: None,
        align: None,
        wrap: None,
        max_lines: Some(1),
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component(format!("{id}-title"))
    .expect("Text encode");
    let date = ui::Text {
        content: bound("__item.updated"),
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
    .into_component(format!("{id}-date"))
    .expect("Text encode");
    let path = |id: String, content| {
        shown_when(
            caption(&id, content),
            match_ref(
                folder.clone(),
                vec![(CborValue::Null, crate::ui::lit_bool(false))],
                crate::ui::lit_bool(true),
            ),
        )
    };
    let place = vec![
        path(format!("{id}-path"), folder.clone()),
        path(format!("{id}-dot"), lit("·")),
        date,
    ];
    // N01 `.nt-card-title`: the note's glyph before its title.
    let head = ui::Cluster {
        gap: ui::Spacing::Xs,
        align: ui::FlexAlign::Center,
        justify: ui::FlexJustify::Start,
        children: vec![
            crate::ui::glyph(
                &format!("{id}-icon"),
                IconName::FileText,
                ui::IconSize::Sm,
                Some(Tone::Muted),
                None,
            ),
            tested(title, "ws-ctx-card-title"),
        ],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component(format!("{id}-head"))
    .expect("Cluster encode");
    let mut children = vec![
        head,
        ui::Cluster {
            gap: ui::Spacing::Xs,
            align: ui::FlexAlign::Center,
            justify: ui::FlexJustify::Start,
            children: place,
            wrap: Some(true),
            overflow_indicator: None,
        }
        .into_component(format!("{id}-place"))
        .expect("Cluster encode"),
    ];
    if backlink {
        let snippet = ui::Text {
            content: bound("__item.snippet"),
            style: TextStyle::Caption,
            tone: None,
            align: None,
            wrap: None,
            max_lines: Some(3),
            format: None,
            streaming: None,
            highlights: Some(bound("__item.marks")),
        }
        .into_component(format!("{id}-snippet"))
        .expect("Text encode");
        children.push(shown_when(
            snippet,
            match_ref(
                bound("__item.snippet"),
                vec![(CborValue::Text(String::new()), crate::ui::lit_bool(false))],
                crate::ui::lit_bool(true),
            ),
        ));
    }
    let mut card = Card {
        variant: CardVariant::Outlined,
        padding: ui::Spacing::Sm,
        gap: ui::Spacing::Xs,
        radius: ui::RadiusToken::Md,
        shadow: ShadowToken::None,
        border: ui::BorderToken::Hairline,
        background: ui::BackgroundToken::Subtle,
        accent: None,
        children,
        interactive: true,
        clickable: true,
        style: None,
    }
    .into_component(id)
    .expect("Card encode");
    card.handlers = Some(on(
        EventKind::Click,
        crate::ui::open_note_handler(bound("__item.note")),
    ));
    card.a11y = Some(ui::Accessibility {
        label: Some(name),
        ..Default::default()
    });
    tested(card, id)
}

pub(crate) const TPL_IN_ROW: &str = "ws-in-row";

pub(crate) fn in_row_template() -> Component {
    link_card(TPL_IN_ROW, true)
}

fn incoming_value(links: &[InLink]) -> CborValue {
    let text = |s: &str| CborValue::Text(s.to_owned());
    CborValue::Array(
        links
            .iter()
            .map(|link| {
                let marks = link
                    .highlights
                    .iter()
                    .map(|[start, len]| {
                        CborValue::Array(vec![
                            CborValue::U64(u64::from(*start)),
                            CborValue::U64(u64::from(*len)),
                        ])
                    })
                    .collect();
                CborValue::Map(vec![
                    (text("id"), text(&link.note_id)),
                    (text("note"), text(&link.note_id)),
                    (text("title"), text(link.title.trim())),
                    (
                        text("updated"),
                        CborValue::U64((link.updated_at.max(0) as u64) * 1000),
                    ),
                    (text("folder"), folder_value(link.folder_id.as_deref())),
                    (text("snippet"), text(&link.snippet)),
                    (text("marks"), CborValue::Array(marks)),
                ])
            })
            .collect(),
    )
}

fn wikilink_sections(note_id: &str, data: &PanelData) -> Vec<Component> {
    // Backlinks first, as in N01: what points here is what a reader of the
    // note looks for.
    let mut head = vec![section_title("ws-ctx-in-title", "notes.links.incoming")];
    if !data.incoming.is_empty() {
        head.push(caption(
            "ws-ctx-in-count",
            lit_value(CborValue::U64(data.incoming.len() as u64)),
        ));
    }
    let mut out = vec![tested(row("ws-ctx-in-head", head), "ws-ctx-in-head")];
    if data.incoming.is_empty() {
        out.push(caption("ws-ctx-in-empty", t("notes.links.incoming_empty")));
    } else {
        out.push(link_list(
            "ws-ctx-in",
            &context_path(note_id, "incoming"),
            TPL_IN_ROW,
        ));
    }

    // The outgoing links come from state, not from this fragment: the index
    // re-derives them after the panel was drawn, and the fan-out patches the
    // list of this note in every reader's open tabs.
    let out_root = out_path(note_id);
    let out_head = vec![
        section_title("ws-ctx-out-title", "notes.links.outgoing"),
        with_visible_bound(
            caption("ws-ctx-out-count", bound(&format!("{out_root}.count"))),
            &format!("{out_root}.has_items"),
        ),
    ];
    out.push(tested(row("ws-ctx-out-head", out_head), "ws-ctx-out-head"));
    out.push(with_visible_bound(
        caption("ws-ctx-out-empty", t("notes.links.outgoing_empty")),
        &format!("{out_root}.none"),
    ));
    out.push(link_list(
        "ws-ctx-out",
        &format!("{out_root}.items"),
        TPL_OUT_ROW,
    ));
    out
}

/// Template of one outgoing link: a card of the note it resolves to, or
/// "Utwórz" when the reader has no note under its title.
pub(crate) const TPL_OUT_ROW: &str = "ws-out-row";
/// Root of the outgoing links per note (`ctx.out.<note_id>`): `none` and
/// `items`, as [`outgoing_value`] builds them.
const SP_CTX_OUT: &str = "ctx.out";

/// State path of the outgoing links of `note_id`; note ids hold no `.`.
pub(crate) fn out_path(note_id: &str) -> String {
    format!("{SP_CTX_OUT}.{note_id}")
}

fn folder_value(id: Option<&str>) -> CborValue {
    id.map_or(CborValue::Null, |id| CborValue::Text(id.into()))
}

/// Path of the folder named at `id_path`, from the collection the panel
/// already holds; null without a folder.
fn folder_title(id_path: ui::StatePath) -> ui::BindRef {
    ui::BindRef::CollectionField {
        collection_id: FOLDERS.into(),
        id_path,
        field: "title".into(),
    }
}

fn link_list(id: &str, path: &str, template: &str) -> Component {
    let list = ui::List {
        items_path: state_path(path),
        item_template_id: template.into(),
        divider: false,
        density: Density::Compact,
        virtualize: false,
        empty_state: None,
        max_visible: None,
        collection_id: None,
        query: None,
        row_height_px: None,
        selected_path: None,
        orientation: None,
    }
    .into_component(id)
    .expect("List encode");
    tested(list, id)
}

/// The outgoing links of a note as one reader resolved them, in the order
/// of the text: each note a link resolves to (`kind` "note"), or the link's
/// title when it resolves to none (`kind` "missing"). A note the reader may
/// not open is not a candidate, so its link looks missing. Pure -
/// unit-tested.
pub(crate) fn outgoing_value(outgoing: &[OutLink]) -> CborValue {
    let field = |k: &str, v: CborValue| (CborValue::Text(k.into()), v);
    let text = |v: &str| CborValue::Text(v.into());
    let mut items = Vec::new();
    for (i, l) in outgoing.iter().enumerate() {
        if l.targets.is_empty() {
            items.push(CborValue::Map(vec![
                field("id", text(&format!("m{i}"))),
                field("kind", text("missing")),
                field("title", text(&l.target_title)),
            ]));
            continue;
        }
        for (k, target) in l.targets.iter().enumerate() {
            items.push(CborValue::Map(vec![
                field("id", text(&format!("o{i}-{k}"))),
                field("kind", text("note")),
                field("note", text(&target.note_id)),
                field("title", text(&target.title)),
                field("folder", folder_value(target.folder_id.as_deref())),
                field(
                    "updated",
                    CborValue::U64((target.updated_at.max(0) as u64) * 1000),
                ),
            ]));
        }
    }
    let count = items.len() as u64;
    CborValue::Map(vec![
        field("none", CborValue::Bool(items.is_empty())),
        field("has_items", CborValue::Bool(!items.is_empty())),
        field("count", CborValue::U64(count)),
        field("items", CborValue::Array(items)),
    ])
}

/// Sends the outgoing links of `note_ids`, whose wiki-links the index just
/// changed, to every reader's open tabs, each resolved with that reader's
/// access. Readers who resolve them alike share one message. Background
/// work: a failure costs only the live update (the next open reads them
/// anew), so it is logged.
pub(crate) fn push_outgoing(note_ids: &[String]) {
    if note_ids.is_empty() {
        return;
    }
    if let Err(e) = push_outgoing_of(note_ids) {
        tentaflow_addon_sdk::log::warn(&format!(
            "notes: outgoing links not pushed: {}",
            e.log_text()
        ));
    }
}

fn push_outgoing_of(note_ids: &[String]) -> Result<(), crate::errors::NotesError> {
    use crate::errors::NotesError;
    use crate::links::Reader;
    use tentaflow_addon_sdk::{directory_users, sql_query, SqlValue};

    let ph = vec!["?"; note_ids.len()].join(", ");
    let ids: Vec<SqlValue> = note_ids
        .iter()
        .map(|id| SqlValue::String(id.clone()))
        .collect();
    // A trashed note is its owner's only and read-only: nothing to push.
    let owners: Vec<(String, String)> = sql_query(
        &format!(
            "SELECT id, owner_user_id FROM notes \
             WHERE id IN ({ph}) AND deleted_at IS NULL AND purged_at IS NULL"
        ),
        &ids,
    )
    .map_err(|e| NotesError::internal("outgoing owners", e))?
    .iter()
    .filter_map(|r| {
        Some((
            r.first()?.as_str()?.to_string(),
            r.get(1)?.as_str()?.to_string(),
        ))
    })
    .collect();
    if owners.is_empty() {
        return Ok(());
    }
    let (sql, params) = crate::links::shares_stmt(note_ids);
    let shares =
        sql_query(&sql, &params).map_err(|e| NotesError::internal("outgoing shares", e))?;
    let directory = crate::links::active_readers(
        directory_users().map_err(|e| NotesError::internal("directory", e))?,
    )?;
    for (note_id, owner) in &owners {
        let note_shares: Vec<(String, String)> = shares
            .iter()
            .filter(|r| r.first().and_then(|v| v.as_str()) == Some(note_id.as_str()))
            .filter_map(|r| {
                Some((
                    r.get(1)?.as_str()?.to_string(),
                    r.get(2)?.as_str().unwrap_or("").to_string(),
                ))
            })
            .collect();
        let audience = crate::links::readers_of(owner, &note_shares, &directory);
        let mut lists = db::read_lists(&[
            crate::wikilinks::links_list(note_id),
            crate::wikilinks::all_targets_list(note_id),
            crate::wikilinks::target_shares_list(note_id),
        ])?
        .into_iter();
        let mut next = || lists.next().unwrap_or_default();
        let (links, candidates, target_shares) = (next(), next(), next());
        let mut by_value: Vec<(CborValue, Vec<&str>)> = Vec::new();
        for user in &audience {
            // An owner gone from the directory still reads their notes.
            let reader = directory
                .iter()
                .find(|r| &r.id == user)
                .cloned()
                .unwrap_or(Reader {
                    id: user.clone(),
                    groups: Vec::new(),
                    projects: Vec::new(),
                });
            let resolved =
                crate::wikilinks::outgoing_for(&links, &candidates, &target_shares, &reader);
            let value = outgoing_value(&resolved);
            match by_value.iter_mut().find(|(v, _)| v == &value) {
                Some((_, users)) => users.push(user),
                None => by_value.push((value, vec![user])),
            }
        }
        for (value, users) in by_value {
            let payload = ui::UiPayload::StatePatch(ui::StatePatch {
                addon_id: crate::ui::ADDON_ID.into(),
                panel_id: crate::ui::PANEL_ID.into(),
                panel_epoch: 0,
                base_revision: 0,
                new_revision: 0,
                ops: vec![crate::ui::set_op(&out_path(note_id), value)],
            });
            for chunk in users.chunks(ui::RENDER_AUDIENCE_MAX) {
                if let Err(e) = ui::render_to(&payload, chunk) {
                    tentaflow_addon_sdk::log::warn(&format!(
                        "notes: outgoing links of '{note_id}' not delivered: {e}"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Row of the outgoing list. Both forms are in every row and the item's
/// `kind` shows one; a missing target and one the reader may not open look
/// the same.
pub(crate) fn out_row_template() -> Component {
    let when = |kind: &str, visible: ui::BindRef| {
        match_ref(
            bound("__item.kind"),
            vec![(CborValue::Text(kind.into()), visible)],
            crate::ui::lit_bool(false),
        )
    };
    let title = bound("__item.title");
    let card = link_card("ws-out-card", false);
    let create = button(
        "ws-out-create",
        t_with("notes.links.create", vec![("title", title.clone())]),
        ButtonVariant::Ghost,
        Tone::Warning,
        Some(IconName::Plus),
        crate::ui_workspace::create_handler(crate::ui_workspace::NewNote::Link(title.clone())),
    );
    tested(
        column(
            "ws-out-row",
            vec![
                shown_when(card, when("note", crate::ui::lit_bool(true))),
                shown_when(
                    create,
                    when("missing", crate::ui_workspace::link_creation_visible(title)),
                ),
            ],
            ui::Spacing::Xs,
        ),
        "ws-out-row",
    )
}

// =============================================================================
// Table of contents
// =============================================================================

fn toc_section(note_id: &str, headings: &[crate::markup::Heading]) -> Vec<Component> {
    if headings.is_empty() {
        return vec![caption("ws-ctx-toc-empty", t("notes.links.toc_empty"))];
    }
    let rows = headings
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let mut path = state_path(&context_path(note_id, "toc"));
            path.segments.push(ui::PathSegment::Index(i as u32));
            text_c(
                &format!("ws-ctx-toc-{i}"),
                ui::BindRef::Bound(path),
                if h.level <= 1 {
                    TextStyle::BodyStrong
                } else {
                    TextStyle::Body
                },
                None,
            )
        })
        .collect();
    vec![tested(
        column("ws-ctx-toc", rows, ui::Spacing::Xs),
        "ws-ctx-toc",
    )]
}

// =============================================================================
// Properties
// =============================================================================

fn date_text(id: &str, unix_secs: i64) -> Component {
    ui::Text {
        content: match_ref(
            crate::ui_workspace::note_field("created_at"),
            vec![(
                CborValue::Null,
                lit_value(CborValue::U64((unix_secs.max(0) as u64) * 1000)),
            )],
            crate::ui_workspace::note_field("created_at"),
        ),
        style: TextStyle::Caption,
        tone: Some(Tone::Muted),
        align: None,
        wrap: None,
        max_lines: None,
        format: Some(ValueFormat::DateTime {
            style: ui::DateTimeStyle::Medium,
        }),
        streaming: None,
        highlights: None,
    }
    .into_component(id)
    .expect("Text encode")
}

fn properties_section(ctx: &UserCtx, n: &NoteDetail) -> Vec<Component> {
    let owner = if n.is_owner {
        ctx.display_name.clone()
    } else {
        db::user_display_name(&n.owner_user_id)
    };
    let mut rows = vec![
        row(
            "ws-ctx-owner",
            vec![
                caption("ws-ctx-owner-label", t("notes.links.owner")),
                text_c("ws-ctx-owner-name", lit(owner), TextStyle::Body, None),
                scope_badge(
                    "ws-ctx-scope",
                    n.is_owner,
                    &n.scope,
                    n.group_name.as_deref(),
                ),
            ],
        ),
        row(
            "ws-ctx-created",
            vec![
                caption("ws-ctx-created-label", t("notes.links.created")),
                date_text("ws-ctx-created-at", n.created_at),
            ],
        ),
    ];
    if n.is_owner && !n.trashed {
        rows.push(shown_when(folder_row(&n.id), access_is_write(true)));
    }
    let writable = n.can_write && !n.trashed;
    if writable {
        let mut tags = TagInput {
            values_path: state_path(&format!("{UI_CTX_TAGS}.{}", n.id)),
            placeholder: Some(t("notes.links.tags_add")),
            validators: vec![ui::ValidationRule::MaxLength { value: 64 }],
            max_tags: Some(32),
            separator: vec![",".into()],
            dedupe: true,
        }
        .into_component("ws-ctx-tags")
        .expect("TagInput encode");
        tags.handlers = Some(on(
            EventKind::Change,
            crate::rpc::EDIT_TAGS
                .handler(ui::CborMap(vec![("id".into(), text(&n.id))]), Vec::new()),
        ));
        rows.push(shown_when(
            crate::ui::with_a11y(tested(tags, "ws-ctx-tags"), "notes.links.tags"),
            access_is_write(true),
        ));
    }
    let line = bound(&format!("{UI_CTX_TAGS}.line"));
    rows.push(shown_when(
        caption("ws-ctx-tags-ro", line.clone()),
        match_ref(
            line,
            vec![(CborValue::Text(String::new()), crate::ui::lit_bool(false))],
            if writable {
                access_is_write(false)
            } else {
                crate::ui::lit_bool(true)
            },
        ),
    ));
    vec![tested(
        column("ws-ctx-props", rows, ui::Spacing::Sm),
        "ws-ctx-props",
    )]
}

/// The note's folder by its path, and the move dialog, whose list the
/// browser draws from the folders collection.
pub(crate) fn folder_row(id: &str) -> Component {
    let folder = context_path(id, "folder");
    let name = match_ref(
        bound(&folder),
        vec![(CborValue::Text(ROOT_TARGET.into()), t("notes.folders.root"))],
        folder_title(state_path(&folder)),
    );
    let change = button(
        "ws-ctx-folder-move",
        t("notes.meta.move"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        Some(IconName::Folder),
        crate::widgets::client_handler(crate::rpc::NOTE_MOVE, &[UI_ACTIVE_TAB]),
    );
    row(
        "ws-ctx-folder-row",
        vec![
            caption("ws-ctx-folder-label", t("notes.links.folder")),
            tested(
                text_c("ws-ctx-folder", name, TextStyle::Body, None),
                "ws-ctx-folder",
            ),
            change,
        ],
    )
}
