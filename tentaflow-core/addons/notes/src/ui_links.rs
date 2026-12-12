// =============================================================================
// File: addons/notes/src/ui_links.rs
// Purpose: context panel of the open note: its wiki-links (outgoing, resolved
//          for the reader, a missing target offered for creation; incoming
//          backlinks), the table of contents from its headings, its
//          properties (owner, scope, dates, folder, explicit tags, counts)
//          and the automatic links of the analysis (related notes, entities,
//          merge suggestions with their actions).
// Example: ui_links::send_ctx(&ctx, "note_18f_1");
// =============================================================================

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{self as ui, bound, lit, lit_value, state_path};
use tentaflow_addon_sdk::ui_v1::{
    BindSpec, ButtonVariant, Card, CardVariant, Chip, ChipVariant, Component, EmptyState,
    EmptyStateVariant, EventKind, IconName, InputSize, Select, SelectOption, SelectValue,
    ShadowToken, TagInput, TextStyle, Tone, Value as CborValue, ValueFormat,
};

use tentaflow_addon_sdk::SqlRow;

use crate::analysis;
use crate::db::{self, LinkReason, NoteDetail, UserCtx};
use crate::folders::Folder;
use crate::wikilinks::{InLink, OutLink};
use crate::ui::{
    add_tab, backend_handler, button, column, entity_tone, entry, error_fragment, fail, icon, on,
    open_note_literal, param_str, row, scope_badge, send_slot, sequence, t, t_with, tested, text_c,
    title_or_untitled, with_visible_bound, TAB_NOTE, UI_ACTIVE_TAB,
};

pub(crate) const SLOT_CTX: &str = "ws-ctx";

const SP_CTX_TAGS: &str = "ctx.tags";
const SP_CTX_FOLDER: &str = "ctx.folder";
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

fn ctx_panel(children: Vec<Component>) -> Component {
    let c = tested(
        column("ws-ctx-panel", children, ui::Spacing::Md),
        "ws-ctx-panel",
    );
    let mut b = ui::Box::try_from_component(&c).expect("Box decode");
    b.padding = Some(ui::Spacing::Md);
    b.style = Some(crate::ui::panel_style());
    tested(
        b.into_component("ws-ctx-panel").expect("Box encode"),
        "ws-ctx-panel",
    )
}

pub(crate) fn send_ctx_placeholder() {
    let empty = EmptyState {
        icon: icon(IconName::Sparkle),
        heading: t("notes.links.none_title"),
        message: Some(t("notes.links.none_hint")),
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Compact,
    }
    .into_component("ws-ctx-empty")
    .expect("EmptyState encode");
    send_slot(
        SLOT_CTX,
        ctx_panel(vec![tested(empty, "ws-ctx-empty")]),
        None,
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
    let overlay = vec![
        entry(
            SP_CTX_TAGS,
            CborValue::Array(n.tags.iter().map(|t| CborValue::Text(t.clone())).collect()),
        ),
        entry(
            SP_CTX_FOLDER,
            CborValue::Text(n.folder_id.clone().unwrap_or_else(|| ROOT.to_string())),
        ),
        entry(
            &crate::links::stale_path(&n.id, data.version),
            CborValue::Bool(false),
        ),
    ];
    send_slot(SLOT_CTX, ctx_fragment(ctx, n, &data), Some(overlay));
}

fn send_ctx_error(e: &crate::errors::NotesError) {
    send_slot(
        SLOT_CTX,
        ctx_panel(vec![error_fragment("ws-ctx-error", e)]),
        None,
    );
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
    if with_folders {
        lists.push(crate::folders::tree_list(&ctx.user_id));
    }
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
    let incoming = crate::wikilinks::incoming_from_rows(&next());
    let mut related = db::related_from_rows(&next());
    let entities = db::note_entities_from_rows(&next());
    let folders = with_folders.then(|| crate::folders::parse_tree(&next()));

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
        related,
        entities,
        suggestions,
        merges,
    })
}

/// Root of the folder choice (a Select needs a non-null value).
const ROOT: &str = "__root";

fn ctx_fragment(ctx: &UserCtx, n: &NoteDetail, data: &PanelData) -> Component {
    let mut children = vec![stale_notice(&n.id, data.version)];
    children.extend(wikilink_sections(data));
    children.extend(toc_section(&n.content));
    children.extend(properties_section(ctx, n, data.folders.as_deref()));
    children.extend(auto_links_section(n, data));
    ctx_panel(children)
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

/// "Utwórz" of a link to a note the reader does not have: a tab under the
/// pre-issued id and a note created at once with the link's title. It
/// switches the editor, so the pending edit goes first (B1).
pub(crate) fn create_from_link(title: &str) -> ui::Handler {
    sequence(vec![
        crate::ui::flush_edits(),
        add_tab(bound(crate::ui::SP_NEW_ID), TAB_NOTE),
        backend_handler(
            "new_note",
            vec![("title", CborValue::Text(title.into()))],
            &[UI_ACTIVE_TAB],
        ),
    ])
}

fn link_button(id: &str, title: &str, note_id: &str) -> Component {
    button(
        id,
        title_or_untitled(title),
        ButtonVariant::Ghost,
        Tone::Primary,
        Some(IconName::FileText),
        open_note_literal(note_id),
    )
}

fn wikilink_sections(data: &PanelData) -> Vec<Component> {
    let mut out = vec![section_title("ws-ctx-out-title", "notes.links.outgoing")];
    if data.outgoing.is_empty() {
        out.push(caption("ws-ctx-out-empty", t("notes.links.outgoing_empty")));
    } else {
        let mut rows = Vec::new();
        for (i, l) in data.outgoing.iter().enumerate() {
            if l.targets.is_empty() {
                rows.push(button(
                    &format!("ws-ctx-out-missing-{i}"),
                    t_with("notes.links.create", vec![("title", lit(&l.target_title))]),
                    ButtonVariant::Ghost,
                    Tone::Warning,
                    Some(IconName::Plus),
                    create_from_link(&l.target_title),
                ));
                continue;
            }
            for (k, target) in l.targets.iter().enumerate() {
                rows.push(link_button(
                    &format!("ws-ctx-out-{i}-{k}"),
                    &target.title,
                    &target.note_id,
                ));
            }
        }
        out.push(tested(
            column("ws-ctx-out", rows, ui::Spacing::Xs),
            "ws-ctx-out",
        ));
    }

    out.push(section_title("ws-ctx-in-title", "notes.links.incoming"));
    if data.incoming.is_empty() {
        out.push(caption("ws-ctx-in-empty", t("notes.links.incoming_empty")));
    } else {
        let rows = data
            .incoming
            .iter()
            .enumerate()
            .map(|(i, l)| link_button(&format!("ws-ctx-in-{i}"), &l.title, &l.note_id))
            .collect();
        out.push(tested(
            column("ws-ctx-in", rows, ui::Spacing::Xs),
            "ws-ctx-in",
        ));
    }
    out
}

// =============================================================================
// Table of contents
// =============================================================================

fn toc_section(content: &str) -> Vec<Component> {
    let parsed = crate::markup::parse(content);
    if parsed.headings.is_empty() {
        return Vec::new();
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
    vec![
        section_title("ws-ctx-toc-title", "notes.links.toc"),
        tested(column("ws-ctx-toc", rows, ui::Spacing::Xs), "ws-ctx-toc"),
    ]
}

// =============================================================================
// Properties
// =============================================================================

fn date_text(id: &str, unix_secs: i64) -> Component {
    ui::Text {
        content: lit_value(CborValue::U64((unix_secs.max(0) as u64) * 1000)),
        style: TextStyle::Caption,
        tone: Some(Tone::Muted),
        align: None,
        wrap: None,
        max_lines: None,
        format: Some(ValueFormat::DateTime {
            style: ui::DateTimeStyle::Medium,
        }),
        streaming: None,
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
        tested(
            caption(
                "ws-ctx-counts",
                t_with(
                    "notes.workspace.counter",
                    vec![
                        ("chars", bound(crate::ui_workspace::SP_ED_CHARS)),
                        ("paragraphs", bound(crate::ui_workspace::SP_ED_PARAGRAPHS)),
                    ],
                ),
            ),
            "ws-ctx-counts",
        ),
    ];
    if let Some(folders) = folders {
        rows.push(folder_select(&n.id, folders));
    }
    if n.can_write {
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
            backend_handler(
                "save_tags",
                vec![("note_id", CborValue::Text(n.id.clone()))],
                &[],
            ),
        ));
        rows.push(crate::ui::with_a11y(
            tested(tags, "ws-ctx-tags"),
            "notes.links.tags",
        ));
    } else if !n.tags.is_empty() {
        rows.push(caption(
            "ws-ctx-tags-ro",
            lit(n
                .tags
                .iter()
                .map(|t| format!("#{t}"))
                .collect::<Vec<_>>()
                .join(" ")),
        ));
    }
    vec![
        section_title("ws-ctx-props-title", "notes.links.properties"),
        tested(
            column("ws-ctx-props", rows, ui::Spacing::Xs),
            "ws-ctx-props",
        ),
    ]
}

fn folder_select(note_id: &str, folders: &[Folder]) -> Component {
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
        backend_handler(
            "move_note",
            vec![("note_id", CborValue::Text(note_id.into()))],
            &[],
        ),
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
    let mut children = vec![link_button(
        &format!("ws-rel-{index}-open"),
        &r.title,
        &r.id,
    )];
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
            interactive: false,
            clickable: false,
            style: None,
        }
        .into_component(format!("ws-rel-{index}"))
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
    if !data.suggestions.is_empty() {
        out.push(section_title(
            "ws-ctx-merge-title",
            "notes.links.merge_title",
        ));
        for (i, s) in data.suggestions.iter().enumerate() {
            out.push(merge_suggestion_card(i, s, Some(&n.id)));
        }
    }
    for (i, m) in data.merges.iter().enumerate() {
        out.push(recent_merge_card(i, m, &n.id));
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
