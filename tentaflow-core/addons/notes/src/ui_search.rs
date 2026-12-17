// =============================================================================
// File: addons/notes/src/ui_search.rs
// Purpose: meaning half of the workspace Search tab (mockup n05). A static
//          hero (prominent search box + scope chips) lives in the panel
//          shell; every search re-renders the
//          results slot: streamed LLM answer card with source citations,
//          ranked result cards (snippet with structural term highlight, scope
//          badge, score bar, method badge, graph-path breadcrumb) and a right
//          rail (entities in results, graph narrowing). The answer stream is
//          handed to Core, which writes it into the bound answer Text; a newer
//          search or opening a note ends it. The query, scope and narrowing
//          of this tab live in the session record (H15).
// =============================================================================

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{self as ui, bound, lit, state_path};
use tentaflow_addon_sdk::ui_v1::{
    Badge, BadgeVariant, Card, CardVariant, Chip, ChipVariant, Cluster, Component, DimensionToken,
    EmptyState, EmptyStateVariant, EventKind, FilterChipDef, FilterChips, FilterChipsMode, Flex,
    FlexAlign, FlexDirection, FlexJustify, FlexWrap, IconName, PatchOp, PatchOpKind, SearchBox,
    SearchVariant, ShadowToken, StateEntry, Text, TextStyle, Tone, Value as CborValue, ValueFormat,
};
use tentaflow_addon_sdk::{generate_stream_start, log, ui_stream_cancel, AbiError, LlmOptions};

use crate::analysis;
use crate::db::{self, UserCtx};
use crate::search::{self, Method, SearchHit, SearchOutput};
use crate::ui::{backend, open_note_literal, t, t_with, title_or_untitled, tr};

pub const SLOT_RESULTS: &str = "search-results";

// State paths of the search view.
pub const SP_QUERY: &str = "search.query";
pub const SP_SCOPE: &str = "search.scope";
const SP_ANSWER: &str = "search.answer";
const SP_STREAMING: &str = "search.streaming";
/// Recency chip selected flag.
const SP_RECENT: &str = "search.recent";

// =============================================================================
// Shell subtree - hero (search box + scope chips), never re-rendered
// =============================================================================

pub(crate) fn initial_search_state() -> Vec<StateEntry> {
    vec![
        StateEntry {
            path: state_path(SP_QUERY),
            value: CborValue::Text(String::new()),
        },
        StateEntry {
            path: state_path(SP_SCOPE),
            value: CborValue::Array(vec![CborValue::Text("all".into())]),
        },
        StateEntry {
            path: state_path(SP_ANSWER),
            value: CborValue::Text(String::new()),
        },
        StateEntry {
            path: state_path(SP_STREAMING),
            value: CborValue::Bool(false),
        },
        StateEntry {
            path: state_path(SP_RECENT),
            value: CborValue::Bool(false),
        },
    ]
}

/// The hero: prominent search box (Enter/blur commits → run_search) and the
/// scope filter chips underneath (mockup search-hero).
pub(crate) fn search_hero_component() -> Component {
    let mut big_search = crate::ui::with_a11y(
        SearchBox {
            bind_path: state_path(SP_QUERY),
            placeholder: t("notes.search.placeholder"),
            debounce_ms: 300,
            variant: SearchVariant::Prominent,
            shortcut_hint: None,
            on_search_action_id: None,
            lane: None,
            size: None,
            icon: None,
        }
        .into_component("search-hero-box")
        .expect("SearchBox encode"),
        "notes.search.label",
    );
    big_search.handlers = Some(backend(EventKind::Change, "run_search"));

    let chip = |id: &str, key: &str, icon_name: IconName| FilterChipDef {
        id: id.into(),
        label: t(key),
        icon: Some(crate::ui::icon(icon_name)),
        badge: None,
        count_path: None,
    };
    let mut chips = FilterChips {
        chips: vec![
            chip("all", "notes.search.scope_all", IconName::Filter),
            chip("mine", "notes.search.scope_mine", IconName::User),
            chip("group", "notes.search.scope_group", IconName::Users),
            chip("org", "notes.search.scope_org", IconName::Users),
        ],
        selected_ids: state_path(SP_SCOPE),
        mode: FilterChipsMode::Single,
        clearable: false,
    }
    .into_component("search-scope-chips")
    .expect("FilterChips encode");
    chips.handlers = Some(backend(EventKind::Change, "search_scope"));

    // Standalone recency toggle after the scope chips (mockup n05): a real
    // filter - its selected state binds to SP_RECENT and drives run_search.
    let mut recent_chip = Chip {
        variant: ChipVariant::Soft,
        tone: Tone::Neutral,
        label: t("notes.search.recent"),
        icon: Some(crate::ui::icon(IconName::Clock)),
        avatar: None,
        selected: Some(bound(SP_RECENT)),
        removable: false,
        dot: None,
        prefix: None,
    }
    .into_component("search-recent-chip")
    .expect("Chip encode");
    recent_chip.handlers = Some(backend(EventKind::Click, "search_recent_toggle"));

    let filters = Cluster {
        gap: ui::Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::Start,
        children: vec![chips, recent_chip],
        wrap: Some(true),
        overflow_indicator: None,
    }
    .into_component("search-filters")
    .expect("Cluster encode");

    let children: Vec<Component> = vec![big_search, filters];

    ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children,
        style: None,
        direction: Some(FlexDirection::Column),
        gap: Some(ui::Spacing::Sm),
        align: Some(FlexAlign::Stretch),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component("search-hero")
    .expect("Box encode")
}

// =============================================================================
// Results slot fragment
// =============================================================================

fn method_badge(id: &str, method: &Method) -> Component {
    let (tone, icon_name, label) = match method {
        Method::Vector => (
            Tone::Primary,
            IconName::Sparkle,
            t("notes.search.method_vector"),
        ),
        Method::Graph { hops, .. } => (
            Tone::Info,
            IconName::Branch,
            t_with(
                "notes.search.method_graph",
                vec![("hops", ui::lit_value(CborValue::U64(u64::from(*hops))))],
            ),
        ),
        Method::Text => (
            Tone::Neutral,
            IconName::FileText,
            t("notes.search.method_text"),
        ),
    };
    Badge {
        variant: BadgeVariant::Soft,
        tone,
        label,
        icon: Some(crate::ui::icon(icon_name)),
        count: None,
        max: 0,
        pulse: false,
    }
    .into_component(id)
    .expect("Badge encode")
}

/// Word-level snippet with structural highlight: matched words render as
/// BodyStrong - the content string is never treated as markup.
fn snippet_component(id: &str, snippet: &[(String, bool)]) -> Component {
    let words: Vec<Component> = snippet
        .iter()
        .enumerate()
        .map(|(i, (word, is_match))| {
            Text {
                content: lit(word),
                style: if *is_match {
                    TextStyle::CaptionStrong
                } else {
                    TextStyle::Caption
                },
                tone: if *is_match { None } else { Some(Tone::Muted) },
                align: None,
                wrap: None,
                max_lines: None,
                format: None,
                streaming: None,
                highlights: None,
            }
            .into_component(format!("{id}-w{i}"))
            .expect("Text encode")
        })
        .collect();
    Cluster {
        gap: ui::Spacing::Xs,
        align: FlexAlign::Center,
        justify: FlexJustify::Start,
        children: words,
        wrap: Some(true),
        overflow_indicator: None,
    }
    .into_component(id)
    .expect("Cluster encode")
}

fn breadcrumb(id: &str, entity: &str, via: Option<&str>, result_title: &str) -> Component {
    let node = |nid: String, label: &str, tone: Tone| {
        Chip {
            variant: ChipVariant::Soft,
            tone,
            label: lit(label),
            icon: None,
            avatar: None,
            selected: None,
            removable: false,
            dot: None,
            prefix: None,
        }
        .into_component(nid)
        .expect("Chip encode")
    };
    let arrow =
        |aid: String| crate::ui::text_c(&aid, lit("→"), TextStyle::Caption, Some(Tone::Muted));
    let mut children = vec![node(format!("{id}-e"), entity, Tone::Info)];
    if let Some(v) = via {
        children.push(arrow(format!("{id}-a1")));
        children.push(node(format!("{id}-v"), v, Tone::Neutral));
    }
    children.push(arrow(format!("{id}-a2")));
    children.push(node(format!("{id}-n"), result_title, Tone::Neutral));
    Cluster {
        gap: ui::Spacing::Xs,
        align: FlexAlign::Center,
        justify: FlexJustify::Start,
        children,
        wrap: Some(true),
        overflow_indicator: None,
    }
    .into_component(id)
    .expect("Cluster encode")
}

fn result_card(
    index: usize,
    hit: &SearchHit,
    names: &std::collections::HashMap<String, String>,
) -> Component {
    let id = format!("res-{index}");
    let title = hit.title.as_str();
    let title_text = crate::ui::button(
        &format!("{id}-title"),
        title_or_untitled(title),
        ui::ButtonVariant::Ghost,
        Tone::Primary,
        Some(IconName::FileText),
        open_note_literal(&hit.note_id),
    );
    let title_text = crate::ui::tested(title_text, "search-result-open");

    let date = Text {
        content: ui::lit_value(CborValue::U64((hit.updated_at.max(0) as u64) * 1000)),
        style: TextStyle::Caption,
        tone: Some(Tone::Muted),
        align: None,
        wrap: None,
        max_lines: None,
        format: Some(ValueFormat::Date {
            style: ui::DateStyle::Medium,
        }),
        streaming: None,
        highlights: None,
    }
    .into_component(format!("{id}-date"))
    .expect("Text encode");

    let meta = Cluster {
        gap: ui::Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::Start,
        children: vec![
            crate::ui::scope_badge(
                &format!("{id}-scope"),
                hit.is_owner,
                &hit.scope,
                hit.group_name.as_deref(),
            ),
            date,
            crate::ui::text_c(
                &format!("{id}-author"),
                lit(names
                    .get(&hit.owner_user_id)
                    .cloned()
                    .unwrap_or_else(|| hit.owner_user_id.clone())),
                TextStyle::Caption,
                Some(Tone::Muted),
            ),
        ],
        wrap: Some(true),
        overflow_indicator: None,
    }
    .into_component(format!("{id}-meta"))
    .expect("Cluster encode");

    let mut left_children = vec![
        title_text,
        snippet_component(&format!("{id}-snip"), &hit.snippet),
        meta,
    ];
    if let Method::Graph { entity, via, .. } = &hit.method {
        left_children.push(breadcrumb(
            &format!("{id}-path"),
            entity,
            via.as_deref(),
            &if title.is_empty() {
                tr("notes.workspace.untitled")
            } else {
                title.to_string()
            },
        ));
    }
    let left = ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children: left_children,
        style: Some(ui::BoxStyle {
            min_width: Some(DimensionToken::Px { value: 0 }),
            ..Default::default()
        }),
        direction: Some(FlexDirection::Column),
        gap: Some(ui::Spacing::Xs),
        align: Some(FlexAlign::Stretch),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component(format!("{id}-left"))
    .expect("Box encode");

    // Score column (mockup n05 desktop): method badge on top, below it a
    // vertical fill bar (grows bottom→top) with the percent to its right.
    let bar = ui::Box {
        width: Some(DimensionToken::Px { value: 6 }),
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: vec![ui::ProgressBar {
            value: ui::lit_value(CborValue::F64(hit.percent as f64 / 100.0)),
            max: 1.0,
            variant: ui::ProgressVariant::Default,
            tone: Tone::Primary,
            show_label: false,
            label: None,
            size: ui::ProgressSize::Sm,
            orientation: Some(ui::ProgressOrientation::Vertical),
        }
        .into_component(format!("{id}-bar"))
        .expect("ProgressBar encode")],
        style: Some(ui::BoxStyle {
            width: Some(DimensionToken::Px { value: 6 }),
            height: Some(DimensionToken::Px { value: 46 }),
            ..Default::default()
        }),
        direction: Some(FlexDirection::Column),
        gap: None,
        align: Some(FlexAlign::Stretch),
        justify: Some(FlexJustify::End),
        responsive: None,
        collapse_priority: None,
    }
    .into_component(format!("{id}-barwrap"))
    .expect("Box encode");

    let bar_row = Cluster {
        gap: ui::Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::End,
        children: vec![
            bar,
            crate::ui::text_c(
                &format!("{id}-pct"),
                lit(format!("{}%", hit.percent)),
                TextStyle::BodyStrong,
                Some(Tone::Primary),
            ),
        ],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component(format!("{id}-barrow"))
    .expect("Cluster encode");

    let score = ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: vec![method_badge(&format!("{id}-method"), &hit.method), bar_row],
        style: None,
        direction: Some(FlexDirection::Column),
        gap: Some(ui::Spacing::Sm),
        align: Some(FlexAlign::End),
        justify: Some(FlexJustify::Center),
        responsive: Some(vec![ui::ResponsiveRule {
            max_width: ui::ContainerWidth::Px(600),
            direction: Some(FlexDirection::Row),
            gap: Some(ui::Spacing::Sm),
            align: Some(FlexAlign::Center),
            justify: Some(FlexJustify::SpaceBetween),
            padding: None,
            min_height: None,
            order: None,
            hidden: None,
            width: Some(DimensionToken::Full),
            hidden_unless: None,
            sheet: None,
            wrap: None,
        }]),
        collapse_priority: None,
    }
    .into_component(format!("{id}-score"))
    .expect("Box encode");

    let card = Card {
        variant: CardVariant::Outlined,
        padding: ui::Spacing::Md,
        gap: ui::Spacing::Sm,
        radius: ui::RadiusToken::Lg,
        shadow: ShadowToken::None,
        border: ui::BorderToken::Hairline,
        background: ui::BackgroundToken::Subtle,
        accent: None,
        children: vec![Flex {
            direction: FlexDirection::Row,
            gap: ui::Spacing::Md,
            justify: FlexJustify::SpaceBetween,
            align: FlexAlign::Center,
            wrap: FlexWrap::NoWrap,
            children: vec![left, score],
            padding: None,
            background: None,
            radius: None,
            style: None,
            responsive: Some(vec![ui::ResponsiveRule {
                max_width: ui::ContainerWidth::Px(600),
                direction: Some(FlexDirection::Column),
                gap: Some(ui::Spacing::Sm),
                align: Some(FlexAlign::Stretch),
                justify: None,
                padding: None,
                min_height: None,
                order: None,
                hidden: None,
                width: None,
                hidden_unless: None,
                sheet: None,
                wrap: None,
            }]),
        }
        .into_component(format!("{id}-row"))
        .expect("Flex encode")],
        interactive: false,
        clickable: false,
        style: None,
    }
    .into_component(id.clone())
    .expect("Card encode");
    crate::ui::tested(card, "search-result")
}

/// Citation pill label for source `index` (0-based): a bracketed number that
/// mirrors the inline `[n]` markers the LLM emits in the answer body, followed
/// by the source title. Pure - unit-tested.
fn citation_label(index: usize, title: &str) -> String {
    let untitled = tr("notes.workspace.untitled");
    let title = if title.trim().is_empty() {
        untitled.as_str()
    } else {
        title.trim()
    };
    format!("[{}] {title}", index + 1)
}

/// The streamed answer card: overline header + streaming chip, a bound Text
/// with the semantic streaming caret, and the numbered source chips (klik →
/// otwiera notatkę).
fn answer_card(sources: &[&SearchHit]) -> Component {
    let title = crate::ui::text_c(
        "ans-title",
        t("notes.search.answer"),
        TextStyle::Overline,
        Some(Tone::Primary),
    );
    // Streaming chip labels with the REAL notes-llm target (mockup shows a
    // sample model - never hardcode it). Falls back to a bare "streaming" when
    // the alias target can't be resolved.
    let streaming_label = match analysis::llm_target() {
        Some(model) => t_with("notes.search.streaming_model", vec![("model", lit(model))]),
        None => t("notes.search.streaming"),
    };
    let streaming_chip = crate::ui::with_visible_bound(
        Chip {
            variant: ChipVariant::Soft,
            tone: Tone::Primary,
            label: streaming_label,
            icon: None,
            avatar: None,
            selected: None,
            removable: false,
            dot: Some(Tone::Primary),
            prefix: None,
        }
        .into_component("ans-streaming")
        .expect("Chip encode"),
        SP_STREAMING,
    );
    let head = Flex {
        direction: FlexDirection::Row,
        gap: ui::Spacing::Sm,
        justify: FlexJustify::SpaceBetween,
        align: FlexAlign::Center,
        wrap: FlexWrap::NoWrap,
        children: vec![title, streaming_chip],
        padding: None,
        background: None,
        radius: None,
        style: None,
        responsive: None,
    }
    .into_component("ans-head")
    .expect("Flex encode");

    let body = Text {
        content: bound(SP_ANSWER),
        style: TextStyle::Body,
        tone: None,
        align: None,
        wrap: Some(ui::TextWrap::Wrap),
        max_lines: None,
        format: None,
        streaming: Some(bound(SP_STREAMING)),
        highlights: None,
    }
    .into_component("ans-body")
    .expect("Text encode");

    let mut src_children: Vec<Component> = vec![crate::ui::text_c(
        "ans-src-label",
        t("notes.search.sources"),
        TextStyle::Caption,
        Some(Tone::Muted),
    )];
    for (i, hit) in sources.iter().enumerate() {
        let cite = crate::ui::button(
            &format!("ans-cite-{i}"),
            lit(citation_label(i, &hit.title)),
            ui::ButtonVariant::Ghost,
            Tone::Primary,
            None,
            open_note_literal(&hit.note_id),
        );
        let cite = crate::ui::tested(cite, "search-citation");
        src_children.push(cite);
    }
    let sources_row = Cluster {
        gap: ui::Spacing::Xs,
        align: FlexAlign::Center,
        justify: FlexJustify::Start,
        children: src_children,
        wrap: Some(true),
        overflow_indicator: None,
    }
    .into_component("ans-sources")
    .expect("Cluster encode");

    Card {
        variant: CardVariant::Outlined,
        padding: ui::Spacing::Md,
        gap: ui::Spacing::Sm,
        radius: ui::RadiusToken::Lg,
        shadow: ShadowToken::None,
        border: ui::BorderToken::Accent {
            tone: Tone::Primary,
        },
        background: ui::BackgroundToken::Subtle,
        accent: Some(Tone::Primary),
        children: vec![head, body, sources_row],
        interactive: false,
        clickable: false,
        // The accent-glow halo is applied through the BoxStyle `style` path,
        // which the Card renderer maps via applyBoxStyle (var(--tf-glow-accent)).
        // The Card `shadow` prop enum does not carry accent_glow.
        style: Some(ui::BoxStyle {
            shadow: Some(ShadowToken::AccentGlow),
            ..Default::default()
        }),
    }
    .into_component("answer-card")
    .expect("Card encode")
}

fn rail_title(id: &str, key: &str) -> Component {
    crate::ui::text_c(id, t(key), TextStyle::Overline, Some(Tone::Primary))
}

fn rail_card(id: &str, children: Vec<Component>) -> Component {
    Card {
        variant: CardVariant::Outlined,
        padding: ui::Spacing::Md,
        gap: ui::Spacing::Sm,
        radius: ui::RadiusToken::Lg,
        shadow: ShadowToken::None,
        border: ui::BorderToken::Hairline,
        background: ui::BackgroundToken::Subtle,
        accent: None,
        children,
        interactive: false,
        clickable: false,
        style: None,
    }
    .into_component(id)
    .expect("Card encode")
}

fn right_rail(output: &SearchOutput, narrow_name: Option<&str>) -> Component {
    let mut cards: Vec<Component> = Vec::new();

    // Active narrowing indicator with a clear affordance.
    if let Some(name) = narrow_name {
        let mut clear = Chip {
            variant: ChipVariant::Soft,
            tone: Tone::Info,
            label: t_with("notes.search.narrowed", vec![("name", lit(name))]),
            icon: None,
            avatar: None,
            selected: None,
            removable: true,
            dot: None,
            prefix: None,
        }
        .into_component("rail-narrow-active")
        .expect("Chip encode");
        clear.handlers = Some(backend(EventKind::Remove, "search_narrow_clear"));
        cards.push(rail_card("rail-active", vec![clear]));
    }

    // Entities in results.
    let mut ent_children = vec![rail_title("rail-ent-title", "notes.search.entities")];
    if output.entities.is_empty() {
        ent_children.push(crate::ui::text_c(
            "rail-ent-empty",
            t("notes.search.entities_empty"),
            TextStyle::Caption,
            Some(Tone::Muted),
        ));
    } else {
        let chips: Vec<Component> = output
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut chip = Chip {
                    variant: ChipVariant::Soft,
                    tone: Tone::Neutral,
                    label: lit(format!("{} · {}", e.name, e.count)),
                    icon: None,
                    avatar: None,
                    selected: None,
                    removable: false,
                    dot: Some(crate::ui::entity_tone(&e.entity_type)),
                    prefix: None,
                }
                .into_component(format!("rail-ent-{i}"))
                .expect("Chip encode");
                chip.handlers = Some(crate::ui::backend_params(
                    EventKind::Click,
                    "search_narrow",
                    vec![
                        ("entity_id", CborValue::Text(e.id.clone())),
                        ("entity_name", CborValue::Text(e.name.clone())),
                    ],
                ));
                chip
            })
            .collect();
        ent_children.push(
            Cluster {
                gap: ui::Spacing::Xs,
                align: FlexAlign::Center,
                justify: FlexJustify::Start,
                children: chips,
                wrap: Some(true),
                overflow_indicator: None,
            }
            .into_component("rail-ent-chips")
            .expect("Cluster encode"),
        );
    }
    cards.push(rail_card("rail-entities", ent_children));

    // Graph narrowing suggestions (top entities).
    let mut narrow_children = vec![rail_title("rail-narrow-title", "notes.search.narrow_title")];
    if output.entities.is_empty() {
        narrow_children.push(crate::ui::text_c(
            "rail-narrow-empty",
            t("notes.search.narrow_empty"),
            TextStyle::Caption,
            Some(Tone::Muted),
        ));
    }
    for (i, e) in output
        .entities
        .iter()
        .take(search::MAX_NARROW_SUGGESTIONS)
        .enumerate()
    {
        let item = crate::ui::button(
            &format!("rail-nr-{i}"),
            t_with("notes.search.narrow_to", vec![("name", lit(&e.name))]),
            ui::ButtonVariant::Ghost,
            Tone::Info,
            Some(IconName::Branch),
            crate::ui::backend_handler(
                "search_narrow",
                vec![
                    ("entity_id", CborValue::Text(e.id.clone())),
                    ("entity_name", CborValue::Text(e.name.clone())),
                ],
                &[],
            ),
        );
        let item = crate::ui::tested(item, "search-narrow");
        narrow_children.push(item);
    }
    cards.push(rail_card("rail-narrow", narrow_children));

    ui::Box {
        width: Some(DimensionToken::Px { value: 300 }),
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: cards,
        style: Some(ui::BoxStyle {
            min_width: Some(DimensionToken::Px { value: 300 }),
            ..Default::default()
        }),
        direction: Some(FlexDirection::Column),
        gap: Some(ui::Spacing::Md),
        align: Some(FlexAlign::Stretch),
        justify: None,
        responsive: Some(vec![ui::ResponsiveRule {
            max_width: ui::ContainerWidth::Px(1080),
            direction: None,
            gap: None,
            align: None,
            justify: None,
            padding: None,
            min_height: None,
            order: None,
            hidden: None,
            width: Some(DimensionToken::Full),
            hidden_unless: None,
            sheet: None,
            wrap: None,
        }]),
        collapse_priority: None,
    }
    .into_component("search-rail")
    .expect("Box encode")
}

/// Full results-slot fragment. `with_answer` renders the streamed answer card
/// (hybrid mode with hits); the whole tree is visibility-bound to the search
/// view because the slot container lives outside the shell subtree.
fn results_fragment(
    output: &SearchOutput,
    names: &std::collections::HashMap<String, String>,
    query: &str,
    narrow_name: Option<&str>,
    with_answer: bool,
) -> Component {
    let mut main_children: Vec<Component> = Vec::new();
    if with_answer {
        let sources: Vec<&SearchHit> = output.hits.iter().take(search::ANSWER_SOURCES).collect();
        main_children.push(answer_card(&sources));
    }
    if output.hits.is_empty() {
        let (heading, message) = if query.trim().is_empty() {
            ("notes.search.idle_title", "notes.search.idle_hint")
        } else {
            ("notes.search.none_title", "notes.search.none_hint")
        };
        main_children.push(
            EmptyState {
                icon: crate::ui::icon(IconName::Search),
                heading: t(heading),
                message: Some(t(message)),
                primary_action: None,
                secondary_action: None,
                variant: EmptyStateVariant::Default,
            }
            .into_component("search-empty")
            .expect("EmptyState encode"),
        );
    }
    for (i, hit) in output.hits.iter().enumerate() {
        main_children.push(result_card(i, hit, names));
    }

    let main = ui::Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children: main_children,
        style: Some(ui::BoxStyle {
            min_width: Some(DimensionToken::Px { value: 0 }),
            ..Default::default()
        }),
        direction: Some(FlexDirection::Column),
        gap: Some(ui::Spacing::Sm),
        align: Some(FlexAlign::Stretch),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component("search-main")
    .expect("Box encode");

    let layout = Flex {
        direction: FlexDirection::Row,
        gap: ui::Spacing::Md,
        justify: FlexJustify::Start,
        align: FlexAlign::Start,
        wrap: FlexWrap::NoWrap,
        children: vec![main, right_rail(output, narrow_name)],
        padding: None,
        background: None,
        radius: None,
        style: None,
        responsive: Some(vec![ui::ResponsiveRule {
            max_width: ui::ContainerWidth::Px(1080),
            direction: Some(FlexDirection::Column),
            gap: Some(ui::Spacing::Md),
            align: None,
            justify: None,
            padding: None,
            min_height: None,
            order: None,
            hidden: None,
            width: None,
            hidden_unless: None,
            sheet: None,
            wrap: None,
        }]),
    }
    .into_component("search-layout")
    .expect("Flex encode");

    crate::ui::tested(
        ui::Box {
            width: None,
            grow: None,
            align_self: None,
            padding: None,
            margin: None,
            children: vec![layout],
            style: None,
            direction: Some(FlexDirection::Column),
            gap: None,
            align: Some(FlexAlign::Stretch),
            justify: None,
            responsive: None,
            collapse_priority: None,
        }
        .into_component("search-root")
        .expect("Box encode"),
        "search-root",
    )
}

/// Placeholder pushed at panel open / view entry (before the first query).
pub(crate) fn send_search_placeholder() {
    let output = SearchOutput::default();
    crate::ui::send_slot(
        SLOT_RESULTS,
        results_fragment(&output, &std::collections::HashMap::new(), "", None, false),
        None,
    );
}

// =============================================================================
// Actions
// =============================================================================

fn set_answer_ops(text: &str, streaming: bool) -> Vec<PatchOp> {
    vec![
        PatchOp {
            path: state_path(SP_ANSWER),
            op: PatchOpKind::Set {
                value: CborValue::Text(text.to_string()),
            },
        },
        PatchOp {
            path: state_path(SP_STREAMING),
            op: PatchOpKind::Set {
                value: CborValue::Bool(streaming),
            },
        },
    ]
}

/// Ends the answer stream Core writes into this panel's answer Text. `true`
/// when one was running; nothing bound (finished or never started) is the
/// normal case, not an error.
pub(crate) fn cancel_answer_stream() -> bool {
    match ui_stream_cancel(state_path(SP_ANSWER)) {
        Ok(()) => true,
        Err(AbiError::StreamNotFound) => false,
        Err(e) => {
            log::warn(&format!("notes: answer stream cancel failed: {e:?}"));
            false
        }
    }
}

/// Leaving the semantic results (another note, a new one, the graph) stops
/// their answer.
pub(crate) fn leave_answer() {
    if cancel_answer_stream() {
        send_answer_idle();
    }
}

/// Lowers the streaming flag after a cancel: Core sends no final patch for a
/// cancelled stream, and the text written so far stays.
fn send_answer_idle() {
    crate::ui::send_state_patch(vec![PatchOp {
        path: state_path(SP_STREAMING),
        op: PatchOpKind::Set {
            value: CborValue::Bool(false),
        },
    }]);
}

/// Runs a search (query commit, scope change, narrowing). Renders the results
/// slot, then - in hybrid mode - hands the answer synthesis to Core and
/// returns without waiting for it.
pub(crate) fn run_search(ctx: &UserCtx) -> JsonValue {
    let sess = crate::ui::load_session();
    let query = sess.s_query.clone();
    let scope = sess.s_scope.clone();
    let narrow = if sess.s_narrow.is_empty() {
        None
    } else {
        Some(sess.s_narrow.as_str())
    };
    let narrow_name = if sess.s_narrow_name.is_empty() {
        None
    } else {
        Some(sess.s_narrow_name.as_str())
    };

    // The previous answer belongs to the previous results. Core ends it on its
    // own only when this very action bound it, or once a new answer binds;
    // another search action, or a search without hits, must stop it here.
    cancel_answer_stream();

    let output = match search::run_hybrid(ctx, &query, &scope, narrow, sess.s_recent) {
        Ok(o) => o,
        Err(e) => {
            crate::ui::send_slot(
                SLOT_RESULTS,
                crate::ui::error_fragment("search-error", &e),
                None,
            );
            crate::ui::send_state_patch(set_answer_ops("", false));
            return crate::ui::fail(&e);
        }
    };

    let with_answer = !output.text_fallback && !output.hits.is_empty();
    let names = db::display_names(ctx, output.hits.iter().map(|h| h.owner_user_id.as_str()));
    crate::ui::send_slot(
        SLOT_RESULTS,
        results_fragment(&output, &names, &query, narrow_name, with_answer),
        None,
    );
    crate::ui::send_state_patch(set_answer_ops("", with_answer));

    if with_answer {
        bind_answer(&query, &output);
    }
    json!({"ok": true, "results": output.hits.len(), "fallback": output.text_fallback})
}

/// Sources the answer prompt numbers `[1]..[n]`, as (title, content).
fn answer_sources(output: &SearchOutput) -> Vec<(String, String)> {
    output
        .hits
        .iter()
        .take(search::ANSWER_SOURCES)
        .map(|h| {
            (
                if h.title.is_empty() {
                    tr("notes.workspace.untitled")
                } else {
                    h.title.clone()
                },
                h.content.clone(),
            )
        })
        .collect()
}

/// Starts the LLM synthesis and binds it to the answer Text and streaming
/// flag. Core writes it from here on and drops `[k]` markers that cite no
/// source given to the model, so a slow answer never holds this action open.
fn bind_answer(query: &str, output: &SearchOutput) {
    let sources = answer_sources(output);
    let prompt = search::build_answer_prompt(query, &sources);

    let stream = match generate_stream_start(
        &prompt,
        Some(analysis::ANSWER_ALIAS),
        LlmOptions {
            temperature: Some(0.3),
            max_tokens: Some(700),
            ..Default::default()
        },
    ) {
        Ok(s) => s,
        Err(e) => {
            log::warn(&format!("notes: answer stream start failed: {e:?}"));
            crate::ui::send_state_patch(set_answer_ops(&tr("notes.search.start_failed"), false));
            return;
        }
    };
    // ANSWER_SOURCES is a small constant, so the count always fits.
    let cited = u32::try_from(sources.len()).unwrap_or(u32::MAX);
    match stream.bind_to_panel(
        state_path(SP_ANSWER),
        state_path(SP_STREAMING),
        Some(cited),
        None,
    ) {
        Ok(()) => {}
        // The panel closed or a newer search superseded this call: nobody is
        // waiting for this answer, and the refused stream is already dropped.
        Err(AbiError::Operation) => {
            log::info("notes: answer stream not bound - panel gone or call superseded");
        }
        Err(e) => {
            log::warn(&format!("notes: answer stream bind failed: {e:?}"));
            crate::ui::send_state_patch(set_answer_ops(&tr("notes.search.start_failed"), false));
        }
    }
}

/// Query commit from the hero search box.
pub(crate) fn action_run_search(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let value = params.get("value").and_then(|v| v.as_str()).unwrap_or("");
    let mut sess = crate::ui::load_session();
    sess.s_query = value.trim().to_string();
    // A fresh query drops the previous narrowing.
    sess.s_narrow.clear();
    sess.s_narrow_name.clear();
    if !crate::ui::store_session(&sess) {
        return crate::ui::superseded();
    }
    run_search(ctx)
}

/// Scope chip change.
pub(crate) fn action_search_scope(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let scope = params
        .get("chip_id")
        .and_then(|v| v.as_str())
        .unwrap_or("all");
    let scope = if matches!(scope, "all" | "mine" | "group" | "org") {
        scope
    } else {
        "all"
    };
    let mut sess = crate::ui::load_session();
    sess.s_scope = scope.to_string();
    if !crate::ui::store_session(&sess) {
        return crate::ui::superseded();
    }
    run_search(ctx)
}

/// Narrow results to notes connected to an entity (right rail).
pub(crate) fn action_search_narrow(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let entity_id = params
        .get("entity_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if entity_id.is_empty() {
        return json!({"ok": false, "error": "missing entity_id"});
    }
    let name = params
        .get("entity_name")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let mut sess = crate::ui::load_session();
    sess.s_narrow = entity_id.to_string();
    sess.s_narrow_name = name.to_string();
    if !crate::ui::store_session(&sess) {
        return crate::ui::superseded();
    }
    run_search(ctx)
}

/// Target state of the recency chip: the browser sends the state it
/// shows as the top-level boolean `selected`. Flipping the stored flag instead
/// would invert the filter whenever a click and the stored session disagree
/// (two tabs, a superseded call), so a missing value is refused, not guessed.
fn recent_from_params(params: &JsonValue) -> Result<bool, &'static str> {
    params
        .get("selected")
        .and_then(JsonValue::as_bool)
        .ok_or("missing selected (bool)")
}

/// Sets the recency filter and re-runs the search.
pub(crate) fn action_search_recent_toggle(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let recent = match recent_from_params(params) {
        Ok(recent) => recent,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let mut sess = crate::ui::load_session();
    sess.s_recent = recent;
    if !crate::ui::store_session(&sess) {
        return crate::ui::superseded();
    }
    // Reflect the new chip state immediately (the hero is not re-rendered).
    crate::ui::send_state_patch(vec![PatchOp {
        path: state_path(SP_RECENT),
        op: PatchOpKind::Set {
            value: CborValue::Bool(sess.s_recent),
        },
    }]);
    run_search(ctx)
}

pub(crate) fn action_search_narrow_clear(ctx: &UserCtx) -> JsonValue {
    let mut sess = crate::ui::load_session();
    sess.s_narrow.clear();
    sess.s_narrow_name.clear();
    if !crate::ui::store_session(&sess) {
        return crate::ui::superseded();
    }
    run_search(ctx)
}

#[cfg(test)]
mod tests {
    use super::{citation_label, method_badge, recent_from_params, Method};
    use serde_json::json;
    use tentaflow_sdk_spec::protocol::ui::walk::{validate_tree, TreeScope};

    /// Result rows reach the browser in a slot fragment, which Core checks:
    /// a method badge (a label, no count) must pass the spec's limits.
    #[test]
    fn method_badges_pass_the_fragment_check() {
        for method in [Method::Vector, Method::Text] {
            validate_tree(&method_badge("m", &method), TreeScope::Panel).expect("badge is valid");
        }
    }

    #[test]
    fn recent_filter_follows_the_chip_state_and_never_flips() {
        assert_eq!(recent_from_params(&json!({"selected": true})), Ok(true));
        assert_eq!(
            recent_from_params(&json!({"selected": false, "__panel_epoch": 7})),
            Ok(false)
        );
        // No state, or one that is not a boolean, is refused - not guessed.
        assert!(recent_from_params(&json!({"__panel_epoch": 7})).is_err());
        assert!(recent_from_params(&json!({"selected": "true"})).is_err());
        assert!(recent_from_params(&json!({"value": {"selected": true}})).is_err());
    }

    #[test]
    fn citation_label_is_bracketed_one_based_and_titled() {
        assert_eq!(citation_label(0, "Plan rollbacku"), "[1] Plan rollbacku");
        assert_eq!(citation_label(2, "  spacje  "), "[3] spacje");
        // Mirrors the inline [n] markers the LLM emits in the answer body.
        assert_eq!(
            citation_label(0, ""),
            format!("[1] {}", crate::ui::tr("notes.workspace.untitled"))
        );
    }
}
