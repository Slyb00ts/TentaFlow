// =============================================================================
// File: addons/notes/src/ui_links.rs
// Purpose: context panel of the open note (mockup n01 `.nt-ctx`): tabs
//          Powiązania (its wiki-links, outgoing resolved for the reader with a
//          missing target offered for creation, incoming backlinks, and the
//          automatic links of the analysis: related notes, entities, merge
//          suggestions with their actions), Spis treści (its headings) and Info
//          (owner, scope, dates, folder, explicit tags). A draft shows a "new
//          note" panel that turns into the note's own once its first edit
//          created it.
// Example: ui_links::send_ctx(&ctx, "note_18f_1");
// =============================================================================

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{self as ui, bound, lit, lit_value, match_ref, state_path};
use tentaflow_addon_sdk::ui_v1::{
    BindSpec, ButtonVariant, Card, CardVariant, Chip, ChipVariant, Component, Density, EmptyState,
    EmptyStateVariant, EventKind, IconName, InputSize, PersistShape, Select, SelectOption,
    SelectValue, ShadowToken, TabItem, Tabs, TabsVariant, TagInput, TextStyle, Tone, Value as CborValue,
    ValueFormat,
};

use std::collections::HashMap;

use tentaflow_addon_sdk::SqlRow;

use crate::analysis;
use crate::db::{self, LinkReason, NoteDetail, UserCtx};
use crate::folders::Folder;
use crate::ui::{
    backend_handler, button, column, entity_tone, entry, error_fragment, fail, icon, in_zone, on,
    open_note_literal, param_str, phone_only, responsive_row, row, scope_badge, send_slot,
    shown_when, t, t_with, tested, text_c, title_or_untitled, with_visible_bound, zone, PhoneZone,
    UI_ACTIVE_TAB,
};
use crate::ui_graph::NoteNeighbour;
use crate::wikilinks::{InLink, OutLink};

/// The panel's frame and the shared body below the active strip.
pub(crate) const SLOT_CTX: &str = "ws-ctx";
/// Tabs requires a distinct slot host for each strip.
pub(crate) const SLOT_CTX_BODY: &str = "ws-ctx-body";
pub(crate) const SLOT_CTX_BODY_READ: &str = "ws-ctx-body-read";
/// Active tab of the panel (browser-only; the tab strip writes it).
pub(crate) const UI_CTX_TAB: &str = "__ui.ctx_tab";
pub(crate) const CTX_TAB_LINKS: &str = "links";
const CTX_TAB_TOC: &str = "toc";
const CTX_TAB_GRAPH: &str = "graph";
const CTX_TAB_INFO: &str = "info";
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

const SP_CTX_TAGS: &str = "ctx.tags";
pub(crate) const SP_CTX_FOLDER: &str = "ctx.folder";
/// A link created within this time is marked new.
const FRESH_LINK_SECS: i64 = 86_400;
/// Table-of-contents entries shown.
const MAX_TOC: usize = 64;

fn section_title(id: &str, key: &str) -> Component {
    text_c(id, t(key), TextStyle::Overline, Some(Tone::Muted))
}

fn caption(id: &str, content: ui::BindRef) -> Component {
    text_c(id, content, TextStyle::Caption, Some(Tone::Muted))
}

fn access_is_write(expected: bool) -> ui::BindRef {
    match_ref(
        bound(crate::ui_workspace::UI_ED_ACCESS),
        vec![(
            CborValue::Text("write".into()),
            crate::ui::lit_bool(expected),
        )],
        crate::ui::lit_bool(!expected),
    )
}

/// Keep one body outside both tab strips so a pending or downgraded
/// handle cannot hide the note's links, graph or properties.
pub(crate) fn ctx_frame(body: Option<Component>) -> Component {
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
    };
    let strip = |id: &str, history: bool| {
        let mut items = vec![
            item(CTX_TAB_LINKS, "notes.ctx.links"),
            item(CTX_TAB_TOC, "notes.ctx.toc"),
            item(CTX_TAB_GRAPH, "notes.ctx.graph"),
            item(CTX_TAB_INFO, "notes.ctx.info"),
        ];
        // N08 opens the strip with Historia.
        if history {
            items.insert(0, item(CTX_TAB_HISTORY, "notes.ctx.history"));
        }
        let tabs = Tabs {
            variant: TabsVariant::Underlined,
            items,
            active_id: bound(UI_CTX_TAB),
            content_slot: body_slot(history).into(),
            density: Density::Compact,
        }
        .into_component(id)
        .expect("Tabs encode");
        shown_when(tested(tabs, id), access_is_write(history))
    };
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
        children: [
            back,
            strip("ws-ctx-tabs", true),
            strip("ws-ctx-tabs-read", false),
        ]
        .into_iter()
        .chain(body)
        .collect(),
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
    links: Vec<Component>,
    toc: Vec<Component>,
    info: Vec<Component>,
    history: Option<Component>,
) -> Component {
    let has_history = history.is_some();
    let pane = |id: &str, tab: &str, children: Vec<Component>| {
        shown_when(
            tested(column(id, children, ui::Spacing::Md), id),
            tab_visible(tab, has_history),
        )
    };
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
        children: vec![
            pane("ws-ctx-pane-links", CTX_TAB_LINKS, links),
            pane("ws-ctx-pane-toc", CTX_TAB_TOC, toc),
            pane(
                "ws-ctx-pane-graph",
                CTX_TAB_GRAPH,
                vec![crate::ui_graph::neighbourhood_component()],
            ),
            pane("ws-ctx-pane-info", CTX_TAB_INFO, info),
        ]
        .into_iter()
        .chain(history.map(|h| pane("ws-ctx-pane-history", CTX_TAB_HISTORY, vec![h])))
        .collect(),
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

fn empty_state(id: &str, icon_name: IconName, heading: &str, hint: &str) -> Component {
    tested(
        EmptyState {
            icon: icon(icon_name),
            heading: t(heading),
            message: Some(t(hint)),
            primary_action: None,
            secondary_action: None,
            variant: EmptyStateVariant::Compact,
        }
        .into_component(id)
        .expect("EmptyState encode"),
        id,
    )
}

fn body_slot(history: bool) -> &'static str {
    if history {
        SLOT_CTX_BODY
    } else {
        SLOT_CTX_BODY_READ
    }
}

fn send_ctx_body(fragment: Component, overlay: Option<Vec<ui::StateEntry>>) {
    send_slot(SLOT_CTX, ctx_frame(Some(fragment)), overlay);
}

pub(crate) fn send_ctx_placeholder() {
    send_ctx_body(
        empty_state(
            "ws-ctx-empty",
            IconName::Sparkle,
            "notes.links.none_title",
            "notes.links.none_hint",
        ),
        None,
    );
}

/// The panel of a draft: "new note" until its first edit creates the note,
/// then the panel of that (still empty) note, switched by the same flag that
/// shows the note's controls in the editor. Core tells the addon about the
/// creation as an event, outside any call of this tab, so the switch is
/// state the panel already holds rather than a repaint.
pub(crate) fn send_ctx_draft(ctx: &UserCtx, note_id: &str, folder_id: Option<&str>) {
    let folders = match crate::folders::tree_of(&ctx.user_id) {
        Ok(f) => f,
        Err(e) => return send_ctx_error(&e),
    };
    let note = NoteDetail {
        id: note_id.to_string(),
        title: String::new(),
        content: String::new(),
        owner_user_id: ctx.user_id.clone(),
        created_at: db::now_unix(),
        tags: Vec::new(),
        scope: "private".into(),
        group_name: None,
        shares: Vec::new(),
        can_write: true,
        is_owner: true,
        folder_id: folder_id.map(str::to_string),
        trashed: false,
    };
    let data = PanelData {
        version: 0,
        queued: None,
        outgoing: Vec::new(),
        incoming: Vec::new(),
        folders: Some(folders),
        folder_paths: HashMap::new(),
        related: Vec::new(),
        entities: Vec::new(),
        suggestions: Vec::new(),
        merges: Vec::new(),
    };
    let created = crate::ui_workspace::created_path(note_id);
    let mut fresh = empty_state(
        "ws-ctx-draft",
        IconName::Edit,
        "notes.links.draft_title",
        "notes.links.draft_hint",
    );
    fresh.bind = Some(BindSpec::Show {
        path: state_path(&created),
        negate: true,
    });
    let mut panel = ctx_fragment(ctx, &note, &data);
    panel.bind = Some(BindSpec::Show {
        path: state_path(&created),
        negate: false,
    });
    send_ctx_body(
        crate::ui_workspace::for_note(
            tested(
                column("ws-ctx-draft-body", vec![fresh, panel], ui::Spacing::Md),
                "ws-ctx-draft-body",
            ),
            note_id,
        ),
        Some(ctx_overlay(&note, &data, None)),
    );
}

/// Repaints the context panel of `note_id` for this tab.
pub(crate) fn send_ctx(ctx: &UserCtx, note_id: &str) {
    match db::get_note(ctx, note_id) {
        Ok(Some(n)) => send_ctx_for(ctx, &n),
        Ok(None) => match db::get_own_trashed_note(ctx, note_id).ok().flatten() {
            Some(n) => send_ctx_for(ctx, &n),
            None => send_ctx_placeholder(),
        },
        Err(e) => send_ctx_error(&e),
    }
}

/// Repaints the context panel of a note the caller already read through the
/// reader's ACL (or the owner's trash).
pub(crate) fn send_ctx_for(ctx: &UserCtx, n: &NoteDetail) {
    let data = match read_panel(ctx, n) {
        Ok(d) => d,
        Err(e) => return send_ctx_error(&e),
    };
    send_ctx_body(
        crate::ui_workspace::for_note(ctx_fragment(ctx, n, &data), &n.id),
        Some(ctx_overlay(n, &data, Some(data.version))),
    );
}

/// State the panel's fields edit and its graph draws; `version` marks the
/// links the panel shows as current.
fn ctx_overlay(n: &NoteDetail, data: &PanelData, version: Option<i64>) -> Vec<ui::StateEntry> {
    let mut overlay = vec![
        entry(
            SP_CTX_TAGS,
            CborValue::Array(n.tags.iter().map(|t| CborValue::Text(t.clone())).collect()),
        ),
        entry(
            SP_CTX_FOLDER,
            CborValue::Text(n.folder_id.clone().unwrap_or_else(|| ROOT.to_string())),
        ),
    ];
    overlay.push(entry(
        &out_path(&n.id),
        outgoing_value(&data.outgoing, &data.folder_paths),
    ));
    if let Some(v) = version {
        overlay.push(entry(
            &crate::links::stale_path(&n.id, v),
            CborValue::Bool(false),
        ));
    }
    let linked = |id, title| NoteNeighbour {
        id,
        title,
        similarity: None,
    };
    let neighbours: Vec<NoteNeighbour<'_>> = data
        .incoming
        .iter()
        .map(|l| linked(l.note_id.as_str(), l.title.as_str()))
        .chain(data.outgoing.iter().flat_map(|l| {
            l.targets
                .iter()
                .map(|t| linked(t.note_id.as_str(), t.title.as_str()))
        }))
        .chain(data.related.iter().map(|r| NoteNeighbour {
            id: &r.id,
            title: &r.title,
            similarity: Some(r.weight),
        }))
        .collect();
    overlay.extend(crate::ui_graph::neighbourhood_state(
        &n.id,
        &n.title,
        &neighbours,
        &data.entities,
    ));
    overlay
}

fn send_ctx_error(e: &crate::errors::NotesError) {
    send_ctx_body(error_fragment("ws-ctx-error", e), None);
}

/// What the panel shows besides the note itself.
struct PanelData {
    /// Link version the panel is rendered at (its stale notice).
    version: i64,
    /// Analysis attempts of a note still in the queue.
    queued: Option<i64>,
    outgoing: Vec<OutLink>,
    incoming: Vec<InLink>,
    /// The owner's folders for the move select; None = no select.
    folders: Option<Vec<Folder>>,
    /// The reader's folder paths by id, for the cards of the linking notes.
    folder_paths: HashMap<String, String>,
    related: Vec<db::RelatedNote>,
    entities: Vec<db::NoteEntity>,
    suggestions: Vec<analysis::MergeSuggestionView>,
    merges: Vec<analysis::RecentMergeView>,
}

/// Reads the panel of `n` in at most two host SQL calls: one for every list
/// of the note, and one for what hangs on its entities (names in the
/// reasons, merge suggestions, recent merges) when it has any. A call
/// costs the panel lane far more than its query, and the panel is read on
/// every note switch.
fn read_panel(ctx: &UserCtx, n: &NoteDetail) -> Result<PanelData, crate::errors::NotesError> {
    let with_folders = n.is_owner && !n.trashed;
    let mut lists = vec![
        crate::links::version_list(&n.id),
        analysis::queue_list(&n.id),
        crate::wikilinks::links_list(&n.id),
        crate::wikilinks::targets_list(ctx, &n.id),
        crate::wikilinks::incoming_list(ctx, &n.id, &n.title),
        db::related_list(ctx, &n.id),
        db::note_entities_list(ctx, &n.id),
    ];
    lists.push(crate::folders::tree_list(&ctx.user_id));
    let mut rows = db::read_lists(&lists)?.into_iter();
    let mut next = || rows.next().unwrap_or_default();
    let first_i64 = |rows: Vec<SqlRow>| {
        rows.first()
            .and_then(|r| r.first())
            .and_then(|v| v.as_i64())
    };
    let version = first_i64(next()).unwrap_or(0);
    let queued = first_i64(next());
    let links = next();
    let outgoing = crate::wikilinks::outgoing_from_rows(&links, &next(), &ctx.user_id);
    let incoming = crate::wikilinks::incoming_from_rows(&next(), &n.title);
    let mut related = db::related_from_rows(&next());
    let entities = db::note_entities_from_rows(&next());
    let all_folders = crate::folders::parse_tree(&next());
    let folder_paths = crate::folders::paths(&all_folders);
    let folders = with_folders.then_some(all_folders);

    let named = db::related_entity_ids(&related);
    let entity_ids: Vec<String> = entities.iter().map(|e| e.id.clone()).collect();
    let mut dependent = Vec::new();
    if !named.is_empty() {
        dependent.push(db::visible_names_list(ctx, &named));
    }
    if !entity_ids.is_empty() {
        dependent.push(analysis::suggestions_list(ctx, &entity_ids));
        dependent.push(analysis::recent_merges_list(ctx, &entity_ids));
    }
    let mut rows = db::read_lists(&dependent)?.into_iter();
    let mut next = || rows.next().unwrap_or_default();
    if !named.is_empty() {
        db::name_related(&mut related, &next());
    }
    let (suggestions, merges) = if entity_ids.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        (
            analysis::suggestions_from_rows(&next()),
            analysis::recent_merges_from_rows(&next()),
        )
    };
    Ok(PanelData {
        version,
        queued,
        outgoing,
        incoming,
        folders,
        folder_paths,
        related,
        entities,
        suggestions,
        merges,
    })
}

/// Root of the folder choice (a Select needs a non-null value).
const ROOT: &str = "__root";

fn ctx_fragment(ctx: &UserCtx, n: &NoteDetail, data: &PanelData) -> Component {
    let mut links = vec![stale_notice(&n.id, data.version)];
    links.extend(wikilink_sections(&n.id, data));
    links.extend(auto_links_section(n, data));
    ctx_body(
        links,
        toc_section(&n.content),
        properties_section(ctx, n, data.folders.as_deref()),
        (n.can_write && !n.trashed).then(history_component),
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
        backend_handler(
            "links_refresh",
            vec![("note_id", CborValue::Text(note_id.into()))],
            &[],
        ),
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
fn link_card(id: &str, link: CardLink<'_>) -> Component {
    let title = ui::Text {
        content: link.title.clone(),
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
        content: link.updated_ms,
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
    let mut place = Vec::new();
    if let Some(path) = link.folder_path {
        let dynamic = !matches!(&path, ui::BindRef::Literal(_));
        let path_el = caption(&format!("{id}-path"), path.clone());
        let dot_el = caption(&format!("{id}-dot"), lit("·"));
        if dynamic {
            let has_path = match_ref(
                path,
                vec![(CborValue::Text(String::new()), crate::ui::lit_bool(false))],
                crate::ui::lit_bool(true),
            );
            place.push(shown_when(path_el, has_path.clone()));
            place.push(shown_when(dot_el, has_path));
        } else {
            place.push(path_el);
            place.push(dot_el);
        }
    }
    place.push(date);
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
    if let Some((snippet, marks)) = link.snippet.filter(|(s, _)| !s.is_empty()) {
        let marks = CborValue::Array(
            marks
                .iter()
                .map(|[start, len]| {
                    CborValue::Array(vec![
                        CborValue::U64(u64::from(*start)),
                        CborValue::U64(u64::from(*len)),
                    ])
                })
                .collect(),
        );
        children.push(
            ui::Text {
                content: lit(snippet),
                style: TextStyle::Caption,
                tone: None,
                align: None,
                wrap: None,
                max_lines: Some(3),
                format: None,
                streaming: None,
                highlights: Some(lit_value(marks)),
            }
            .into_component(format!("{id}-snippet"))
            .expect("Text encode"),
        );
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
    card.handlers = Some(on(EventKind::Click, link.open));
    card.a11y = Some(ui::Accessibility {
        label: Some(link.title),
        ..Default::default()
    });
    tested(card, id)
}

/// What a link card shows of one linked note, and what its click does.
struct CardLink<'a> {
    title: ui::BindRef,
    open: ui::Handler,
    /// Last change, ms since the epoch.
    updated_ms: ui::BindRef,
    folder_path: Option<ui::BindRef>,
    /// Text around the link and the `[start, len]` ranges marked in it.
    snippet: Option<(&'a str, &'a [[u32; 2]])>,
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
        let rows = data
            .incoming
            .iter()
            .enumerate()
            .map(|(i, l)| {
                link_card(
                    &format!("ws-ctx-in-{i}"),
                    CardLink {
                        title: title_or_untitled(&l.title),
                        open: open_note_literal(&l.note_id),
                        updated_ms: lit_value(CborValue::U64((l.updated_at.max(0) as u64) * 1000)),
                        folder_path: l
                            .folder_id
                            .as_ref()
                            .and_then(|f| data.folder_paths.get(f))
                            .map(|p| lit(p.as_str())),
                        snippet: Some((&l.snippet, &l.highlights)),
                    },
                )
            })
            .collect();
        out.push(tested(
            column("ws-ctx-in", rows, ui::Spacing::Sm),
            "ws-ctx-in",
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
    out.push(outgoing_list(note_id));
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

fn outgoing_list(note_id: &str) -> Component {
    let list = ui::List {
        items_path: state_path(&format!("{}.items", out_path(note_id))),
        item_template_id: TPL_OUT_ROW.into(),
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
    .into_component("ws-ctx-out")
    .expect("List encode");
    tested(list, "ws-ctx-out")
}

/// The outgoing links of a note as one reader resolved them, in the order
/// of the text: each note a link resolves to (`kind` "note"), or the link's
/// title when it resolves to none (`kind` "missing"). A note the reader may
/// not open is not a candidate, so its link looks missing. Pure -
/// unit-tested.
pub(crate) fn outgoing_value(
    outgoing: &[OutLink],
    folder_paths: &HashMap<String, String>,
) -> CborValue {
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
            let folder = target
                .folder_id
                .as_ref()
                .and_then(|f| folder_paths.get(f))
                .map(String::as_str)
                .unwrap_or("");
            items.push(CborValue::Map(vec![
                field("id", text(&format!("o{i}-{k}"))),
                field("kind", text("note")),
                field("note", text(&target.note_id)),
                field("title", text(&target.title)),
                field("folder", text(folder)),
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
    let directory: Vec<Reader> = directory_users()
        .map_err(|e| NotesError::internal("directory", format!("{e:?}")))?
        .into_iter()
        .filter(|u| u.is_active)
        .map(|u| Reader {
            id: u.id,
            groups: u.groups,
        })
        .collect();
    let mut folder_cache: HashMap<String, HashMap<String, String>> = HashMap::new();
    let empty_paths: HashMap<String, String> = HashMap::new();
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
                });
            let resolved =
                crate::wikilinks::outgoing_for(&links, &candidates, &target_shares, &reader);
            let needs_paths = resolved
                .iter()
                .any(|l| l.targets.iter().any(|t| t.folder_id.is_some()));
            let paths = if needs_paths {
                folder_cache.entry(user.clone()).or_insert_with(|| {
                    crate::folders::tree_of(user)
                        .map(|f| crate::folders::paths(&f))
                        .unwrap_or_default()
                })
            } else {
                &empty_paths
            };
            let value = outgoing_value(&resolved, paths);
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
    let card = link_card(
        "ws-out-card",
        CardLink {
            title: match_ref(
                title.clone(),
                vec![(
                    CborValue::Text(String::new()),
                    t("notes.workspace.untitled"),
                )],
                title.clone(),
            ),
            open: crate::ui::open_note_handler(bound("__item.note")),
            updated_ms: bound("__item.updated"),
            folder_path: Some(bound("__item.folder")),
            snippet: None,
        },
    );
    let create = button(
        "ws-out-create",
        t_with("notes.links.create", vec![("title", title.clone())]),
        ButtonVariant::Ghost,
        Tone::Warning,
        Some(IconName::Plus),
        crate::ui_workspace::create_handler(Some(title.clone())),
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

fn toc_section(content: &str) -> Vec<Component> {
    let parsed = crate::markup::parse(content);
    if parsed.headings.is_empty() {
        return vec![caption("ws-ctx-toc-empty", t("notes.links.toc_empty"))];
    }
    let rows = parsed
        .headings
        .iter()
        .take(MAX_TOC)
        .enumerate()
        .map(|(i, h)| {
            let indent = "  ".repeat(usize::from(h.level.saturating_sub(1)));
            text_c(
                &format!("ws-ctx-toc-{i}"),
                lit(format!("{indent}{}", h.text)),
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

fn properties_section(ctx: &UserCtx, n: &NoteDetail, folders: Option<&[Folder]>) -> Vec<Component> {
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
    if let Some(folders) = folders {
        rows.push(shown_when(folder_select(folders), access_is_write(true)));
    }
    let writable = n.can_write && !n.trashed;
    if writable {
        let mut tags = TagInput {
            values_path: state_path(SP_CTX_TAGS),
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
            backend_handler("save_tags", Vec::new(), &[UI_ACTIVE_TAB]),
        ));
        rows.push(shown_when(
            crate::ui::with_a11y(tested(tags, "ws-ctx-tags"), "notes.links.tags"),
            access_is_write(true),
        ));
    }
    if !n.tags.is_empty() {
        let tags = caption(
            "ws-ctx-tags-ro",
            lit(n
                .tags
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(" ")),
        );
        rows.push(if writable {
            shown_when(tags, access_is_write(false))
        } else {
            tags
        });
    }
    vec![tested(
        column("ws-ctx-props", rows, ui::Spacing::Sm),
        "ws-ctx-props",
    )]
}

fn folder_select(folders: &[Folder]) -> Component {
    let mut options = vec![SelectOption {
        value: SelectValue::Text(ROOT.into()),
        label: t("notes.folders.root"),
        icon: None,
        disabled: false,
        group_id: None,
        description: None,
    }];
    options.extend(folders.iter().map(|f| SelectOption {
        value: SelectValue::Text(f.id.clone()),
        label: lit(&f.name),
        icon: Some(icon(IconName::Folder)),
        disabled: false,
        group_id: None,
        description: None,
    }));
    let mut select = Select {
        bind_path: state_path(SP_CTX_FOLDER),
        options,
        placeholder: None,
        label: Some(t("notes.links.folder")),
        searchable: true,
        clearable: false,
        virtualize: false,
        disabled: None,
        size: InputSize::Sm,
        groups: None,
    }
    .into_component("ws-ctx-folder")
    .expect("Select encode");
    select.bind = Some(BindSpec::TwoWay {
        path: state_path(SP_CTX_FOLDER),
    });
    select.handlers = Some(on(
        EventKind::Change,
        backend_handler("move_note", Vec::new(), &[UI_ACTIVE_TAB]),
    ));
    tested(select, "ws-ctx-folder")
}

// =============================================================================
// Automatic links (analysis)
// =============================================================================

/// Translated reason of an automatic link.
pub(crate) fn reason_text(kind: &LinkReason, name: Option<&str>) -> ui::BindRef {
    match kind {
        LinkReason::Similar => t("notes.links.reason_similar"),
        LinkReason::Manual => t("notes.links.reason_manual"),
        LinkReason::Entity { shared, .. } => match (name, *shared) {
            (Some(n), s) if s > 1 => t_with(
                "notes.links.reason_entities",
                vec![
                    ("name", lit(n)),
                    ("more", lit_value(CborValue::U64((s - 1) as u64))),
                ],
            ),
            (Some(n), _) => t_with("notes.links.reason_entity", vec![("name", lit(n))]),
            (None, s) if s > 1 => t("notes.links.reason_entities_hidden"),
            (None, _) => t("notes.links.reason_entity_hidden"),
        },
    }
}

fn related_card(index: usize, r: &db::RelatedNote, now: i64) -> Component {
    let fresh = now - r.created_at < FRESH_LINK_SECS;
    let percent = (r.weight.clamp(0.0, 1.0) * 100.0).round() as u64;
    let mut children = vec![ui::Text {
        content: title_or_untitled(&r.title),
        style: TextStyle::BodyStrong,
        tone: None,
        align: None,
        wrap: None,
        max_lines: Some(1),
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component(format!("ws-rel-{index}-title"))
    .expect("Text encode")];
    let mut meta = vec![caption(
        &format!("ws-rel-{index}-pct"),
        t_with(
            "notes.links.similarity",
            vec![("percent", lit_value(CborValue::U64(percent)))],
        ),
    )];
    if fresh {
        meta.push(
            Chip {
                variant: ChipVariant::Soft,
                tone: Tone::Success,
                label: t("notes.links.fresh"),
                icon: None,
                avatar: None,
                selected: None,
                removable: false,
                dot: None,
                prefix: None,
            }
            .into_component(format!("ws-rel-{index}-fresh"))
            .expect("Chip encode"),
        );
    }
    children.push(row(&format!("ws-rel-{index}-meta"), meta));
    if let Some(kind) = &r.kind {
        children.push(caption(
            &format!("ws-rel-{index}-reason"),
            reason_text(kind, r.entity_name.as_deref()),
        ));
    }
    tested(
        Card {
            variant: CardVariant::Outlined,
            padding: ui::Spacing::Sm,
            gap: ui::Spacing::Xs,
            radius: ui::RadiusToken::Md,
            shadow: ShadowToken::None,
            border: ui::BorderToken::Hairline,
            background: ui::BackgroundToken::Subtle,
            accent: fresh.then_some(Tone::Primary),
            children,
            interactive: true,
            clickable: true,
            style: None,
        }
        .into_component(format!("ws-rel-{index}"))
        .map(|mut card| {
            card.handlers = Some(on(EventKind::Click, open_note_literal(&r.id)));
            card
        })
        .expect("Card encode"),
        "ws-rel",
    )
}

fn merge_params(id_key: &str, id: &str, note_id: Option<&str>) -> Vec<(&'static str, CborValue)> {
    let key: &'static str = if id_key == "merge_id" {
        "merge_id"
    } else {
        "suggestion_id"
    };
    let mut p = vec![(key, CborValue::Text(id.into()))];
    if let Some(n) = note_id {
        p.push(("note_id", CborValue::Text(n.into())));
    }
    p
}

/// Merge suggestion with its actions; `note_id` is the note whose context
/// panel shows it (repainted after the decision), `None` in the graph.
pub(crate) fn merge_suggestion_card(
    index: usize,
    s: &analysis::MergeSuggestionView,
    note_id: Option<&str>,
) -> Component {
    let percent = (s.similarity.clamp(0.0, 1.0) * 100.0).round() as u64;
    let text = text_c(
        &format!("msug-{index}-text"),
        t_with(
            "notes.links.merge_text",
            vec![
                ("a", lit(&s.name_a)),
                ("b", lit(&s.name_b)),
                ("percent", lit_value(CborValue::U64(percent))),
            ],
        ),
        TextStyle::Caption,
        None,
    );
    let actions = row(
        &format!("msug-{index}-actions"),
        vec![
            button(
                &format!("msug-{index}-accept"),
                t("notes.links.merge_accept"),
                ButtonVariant::Primary,
                Tone::Primary,
                None,
                backend_handler(
                    "merge_accept",
                    merge_params("suggestion_id", &s.id, note_id),
                    &[],
                ),
            ),
            button(
                &format!("msug-{index}-reject"),
                t("notes.links.merge_reject"),
                ButtonVariant::Ghost,
                Tone::Neutral,
                None,
                backend_handler(
                    "merge_reject",
                    merge_params("suggestion_id", &s.id, note_id),
                    &[],
                ),
            ),
        ],
    );
    Card {
        variant: CardVariant::Outlined,
        padding: ui::Spacing::Sm,
        gap: ui::Spacing::Sm,
        radius: ui::RadiusToken::Md,
        shadow: ShadowToken::None,
        border: ui::BorderToken::Accent { tone: Tone::Info },
        background: ui::BackgroundToken::Subtle,
        accent: Some(Tone::Info),
        children: vec![text, actions],
        interactive: false,
        clickable: false,
        style: None,
    }
    .into_component(format!("msug-{index}"))
    .expect("Card encode")
}

fn recent_merge_card(index: usize, m: &analysis::RecentMergeView, note_id: &str) -> Component {
    let text = caption(
        &format!("mundo-{index}-text"),
        t_with(
            "notes.links.merged",
            vec![("from", lit(&m.from_name)), ("into", lit(&m.into_name))],
        ),
    );
    let undo = button(
        &format!("mundo-{index}-btn"),
        t("notes.links.merge_undo"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        None,
        backend_handler(
            "merge_undo",
            merge_params("merge_id", &m.merge_id, Some(note_id)),
            &[],
        ),
    );
    column(&format!("mundo-{index}"), vec![text, undo], ui::Spacing::Xs)
}

fn entity_chip(index: usize, name: &str, entity_type: &str) -> Component {
    Chip {
        variant: ChipVariant::Soft,
        tone: Tone::Neutral,
        label: lit(name),
        icon: None,
        avatar: None,
        selected: None,
        removable: false,
        dot: Some(entity_tone(entity_type)),
        prefix: None,
    }
    .into_component(format!("ent-{index}"))
    .expect("Chip encode")
}

fn auto_links_section(n: &NoteDetail, data: &PanelData) -> Vec<Component> {
    let mut out = vec![section_title("ws-ctx-auto-title", "notes.links.auto")];
    if !analysis::llm_ready() {
        out.push(tested(
            text_c(
                "analysis-status",
                t("notes.links.llm_missing"),
                TextStyle::Caption,
                Some(Tone::Warning),
            ),
            "analysis-status",
        ));
    } else {
        if !analysis::embeddings_ready() {
            out.push(caption(
                "analysis-embeddings-hint",
                t("notes.links.embeddings_missing"),
            ));
        }
        if let Some(attempts) = data.queued {
            let (key, tone) = if analysis::is_pending(attempts) {
                ("notes.links.queued", Tone::Muted)
            } else {
                ("notes.links.failed", Tone::Critical)
            };
            out.push(tested(
                text_c("analysis-status", t(key), TextStyle::Caption, Some(tone)),
                "analysis-status",
            ));
        }
    }

    if data.related.is_empty() {
        out.push(caption(
            "ws-ctx-related-empty",
            t("notes.links.related_empty"),
        ));
    } else {
        let now = db::now_unix();
        out.push(tested(
            column(
                "ws-ctx-related",
                data.related
                    .iter()
                    .enumerate()
                    .map(|(i, r)| related_card(i, r, now))
                    .collect(),
                ui::Spacing::Sm,
            ),
            "ws-ctx-related",
        ));
    }

    out.push(section_title(
        "ws-ctx-entities-title",
        "notes.links.entities",
    ));
    if data.entities.is_empty() {
        out.push(caption(
            "ws-ctx-entities-empty",
            t("notes.links.entities_empty"),
        ));
    } else {
        out.push(row(
            "entity-chips",
            data.entities
                .iter()
                .enumerate()
                .map(|(i, e)| entity_chip(i, &e.name, &e.entity_type))
                .collect(),
        ));
    }
    let mut decisions = Vec::new();
    if !data.suggestions.is_empty() {
        decisions.push(section_title(
            "ws-ctx-merge-title",
            "notes.links.merge_title",
        ));
        for (i, s) in data.suggestions.iter().enumerate() {
            decisions.push(merge_suggestion_card(i, s, Some(&n.id)));
        }
    }
    for (i, m) in data.merges.iter().enumerate() {
        decisions.push(recent_merge_card(i, m, &n.id));
    }
    if !decisions.is_empty() {
        out.push(shown_when(
            column("ws-ctx-decisions", decisions, ui::Spacing::Md),
            access_is_write(true),
        ));
    }
    out
}

// =============================================================================
// Actions
// =============================================================================

/// "Odśwież powiązania" of a panel whose links changed.
pub(crate) fn action_links_refresh(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(note_id) = param_str(params, "note_id") else {
        return json!({"ok": false, "error": "missing note_id"});
    };
    send_ctx(ctx, note_id);
    json!({"ok": true})
}

/// The panel that showed a merge card repaints after the decision.
fn after_merge(ctx: &UserCtx, params: &JsonValue) {
    match param_str(params, "note_id") {
        Some(note_id) => send_ctx(ctx, note_id),
        None => crate::ui_graph::refresh_after_merge(ctx, params),
    }
}

pub(crate) fn action_merge_decision(ctx: &UserCtx, params: &JsonValue, accept: bool) -> JsonValue {
    let Some(id) = param_str(params, "suggestion_id") else {
        return json!({"ok": false, "error": "missing suggestion_id"});
    };
    let outcome = if accept {
        analysis::merge_accept(ctx, id)
    } else {
        analysis::merge_reject(ctx, id)
    };
    match outcome {
        Ok(()) => {
            after_merge(ctx, params);
            json!({"ok": true})
        }
        Err(e) => fail(&e),
    }
}

pub(crate) fn action_merge_undo(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let Some(id) = param_str(params, "merge_id") else {
        return json!({"ok": false, "error": "missing merge_id"});
    };
    match analysis::merge_undo(ctx, id) {
        Ok(()) => {
            after_merge(ctx, params);
            json!({"ok": true})
        }
        Err(e) => fail(&e),
    }
}
