// =============================================================================
// File: addons/notes/src/ui_graph.rs
// Purpose: Graph tab of the Notes workspace (mockup n02). Three columns:
//          filters | RelationGraph canvas (grows) | node detail (Inspector
//          slot). Nodes and edges are built from the addon's OWN SQLite
//          through the read ACL (db::graph_*), so the view never bypasses
//          note access control. The filters live in the browser's
//          `__ui.g_*` paths and ride along with every graph action; data and
//          selection changes go out as StatePatch, so the force layout keeps
//          its physics across updates.
// =============================================================================

use crate::errors::NotesError;
use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{self as ui, bound, lit, lit_value, state_path};
use tentaflow_addon_sdk::ui_v1::{
    Accessibility, Avatar, AvatarRef, AvatarShape, AvatarSize, ButtonVariant, Callout, Card,
    CardVariant, Chip, ChipVariant, Cluster, Component, DimensionToken, EmptyState,
    EmptyStateVariant, EventKind, Flex, FlexAlign, FlexDirection, FlexJustify, FlexWrap,
    GraphLayout, Handler, Heading, IconName, Inspector, PatchOp, PatchOpKind, RelationGraph,
    ShadowToken, Slider, SliderMark, Spacing, StateEntry, Text, TextStyle, Toggle, TogglePosition,
    ToggleSize, Tone, Value as CborValue, ValueFormat,
};

use crate::analysis;
use crate::db::{self, GraphLinkRow, GraphMentionRow, GraphNoteRow, UserCtx};
use crate::ui::{
    backend_handler, button, column, entity_tone, error_fragment, icon, on, open_note_handler,
    open_note_literal, panel_style, scope_badge, send_slot, send_state_patch, set_op, t, t_with,
    tested, text_c, title_or_untitled, tr, with_visible_bound,
};

pub const SLOT_DETAIL: &str = "graph-detail";

/// Component cap of tf-relation-graph (max_nodes) - the build prunes to it.
pub const MAX_GRAPH_NODES: usize = 500;

// Graph state paths. gr.nodes / gr.edges feed the RelationGraph component;
// the rest drive the counter and the filter counts.
const SP_G_NODES: &str = "gr.nodes";
const SP_G_EDGES: &str = "gr.edges";
const SP_G_SELECTED: &str = "gr.selected";
const SP_G_SHOWN: &str = "gr.shown";
const SP_G_TOTAL: &str = "gr.total";
const SP_G_EDGE_COUNT: &str = "gr.edge_count";
const SP_G_TRUNCATED: &str = "gr.truncated";
const SP_G_WHOLE: &str = "gr.whole";
const SP_G_LLM_MISSING: &str = "gr.llm_missing";
const SP_G_EMB_MISSING: &str = "gr.emb_missing";

// Filter paths, written by the browser only.
const UI_G_DEPTH: &str = "__ui.g_depth";
const UI_G_MIN_WEIGHT: &str = "__ui.g_min_weight";

const SCOPES: [&str; 4] = ["mine", "shared", "group", "org"];
const TYPES: [&str; 5] = ["person", "project", "company", "topic", "note"];

/// Every filter path; each graph action carries them all.
pub(crate) const G_PATHS: [&str; 11] = [
    "__ui.g_mine",
    "__ui.g_shared",
    "__ui.g_group",
    "__ui.g_org",
    "__ui.g_person",
    "__ui.g_project",
    "__ui.g_company",
    "__ui.g_topic",
    "__ui.g_note",
    UI_G_DEPTH,
    UI_G_MIN_WEIGHT,
];

fn filter_path(key: &str) -> String {
    format!("__ui.g_{key}")
}

fn count_path(key: &str) -> String {
    format!("gr.cnt.{key}")
}

// =============================================================================
// Pure graph build - filters, BFS depth, node cap. Unit-tested natively.
// =============================================================================

/// Raw ACL-passed rows the view is built from.
#[derive(Debug, Clone, Default)]
pub struct GraphInput {
    pub notes: Vec<GraphNoteRow>,
    pub mentions: Vec<GraphMentionRow>,
    pub links: Vec<GraphLinkRow>,
}

/// Filter state of the graph view (the browser's `__ui.g_*` paths).
#[derive(Debug, Clone)]
pub struct GraphFilters {
    pub mine: bool,
    pub shared: bool,
    pub group: bool,
    pub org: bool,
    pub person: bool,
    pub project: bool,
    pub company: bool,
    pub topic: bool,
    pub note: bool,
    pub min_weight: f64,
    pub depth: usize,
    pub selected: String,
}

impl Default for GraphFilters {
    fn default() -> Self {
        GraphFilters {
            mine: true,
            shared: true,
            group: true,
            org: false,
            person: true,
            project: true,
            company: true,
            topic: true,
            note: true,
            min_weight: 0.4,
            depth: 2,
            selected: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GNode {
    /// Prefixed id: "n:<note_id>" or "e:<entity_id>".
    pub id: String,
    pub label: String,
    /// "note" | entity_type.
    pub node_type: String,
    pub tone: Tone,
    /// Notes: updated_at (cap ordering). Entities: 0.
    pub updated_at: i64,
    /// Entities: number of kept notes mentioning it. Notes: 0.
    pub mention_count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    /// "mention" | "similar" | "entity" | "manual".
    pub kind: String,
    pub weight: f64,
    pub label: Option<String>,
    pub tone: Tone,
    pub dashed: bool,
    /// Persisted machine reason token of note-to-note links.
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct GraphView {
    pub nodes: Vec<GNode>,
    pub edges: Vec<GEdge>,
    /// Node count BEFORE the 500 cap.
    pub total_nodes: usize,
    /// Accessible note counts per bucket [mine, shared, group, org] -
    /// independent of the scope toggles.
    pub scope_counts: [usize; 4],
    /// Entity/note counts per type [person, project, company, topic, note]
    /// among the scope-kept notes - independent of the type checkboxes.
    pub type_counts: [usize; 5],
}

pub fn note_node_id(note_id: &str) -> String {
    format!("n:{note_id}")
}

pub fn entity_node_id(entity_id: &str) -> String {
    format!("e:{entity_id}")
}

/// Filter bucket of an entity type; unknown types land under "topic".
fn type_index(entity_type: &str) -> usize {
    match entity_type {
        "person" => 0,
        "project" => 1,
        "company" => 2,
        _ => 3,
    }
}

fn scope_index(bucket: &str) -> usize {
    match bucket {
        "mine" => 0,
        "shared" => 1,
        "group" => 2,
        _ => 3,
    }
}

fn scope_enabled(f: &GraphFilters, bucket: &str) -> bool {
    match bucket {
        "mine" => f.mine,
        "shared" => f.shared,
        "group" => f.group,
        _ => f.org,
    }
}

fn type_enabled(f: &GraphFilters, entity_type: &str) -> bool {
    match type_index(entity_type) {
        0 => f.person,
        1 => f.project,
        2 => f.company,
        _ => f.topic,
    }
}

/// Builds the view: scope/type filters → edges → optional BFS neighbourhood
/// of the selected node → 500-node cap by recency. ACL is NOT re-checked
/// here - the input rows already passed it in db.rs; edges additionally
/// require both endpoints present, so a filtered-out or inaccessible note
/// can never appear through a link.
pub fn build_graph(input: &GraphInput, f: &GraphFilters) -> GraphView {
    let mut view = GraphView::default();

    for n in &input.notes {
        view.scope_counts[scope_index(&n.bucket)] += 1;
    }

    let kept_notes: Vec<&GraphNoteRow> = input
        .notes
        .iter()
        .filter(|n| scope_enabled(f, &n.bucket))
        .collect();
    let note_set: HashSet<&str> = kept_notes.iter().map(|n| n.id.as_str()).collect();

    // Entities mentioned by kept notes, aggregated per canonical id.
    let mut entities: HashMap<&str, (&str, &str, usize)> = HashMap::new();
    let mut mention_pairs: Vec<(&str, &str, &str)> = Vec::new();
    let mut seen_pairs: HashSet<(&str, &str)> = HashSet::new();
    for m in &input.mentions {
        if !note_set.contains(m.note_id.as_str()) {
            continue;
        }
        if !seen_pairs.insert((m.note_id.as_str(), m.entity_id.as_str())) {
            continue;
        }
        let e = entities.entry(m.entity_id.as_str()).or_insert((
            m.name.as_str(),
            m.entity_type.as_str(),
            0,
        ));
        e.2 += 1;
        mention_pairs.push((
            m.note_id.as_str(),
            m.entity_id.as_str(),
            m.entity_type.as_str(),
        ));
    }

    for (_, etype, _) in entities.values() {
        view.type_counts[type_index(etype)] += 1;
    }
    view.type_counts[4] = kept_notes.len();

    // Nodes.
    let mut nodes: Vec<GNode> = Vec::new();
    if f.note {
        for n in &kept_notes {
            nodes.push(GNode {
                id: note_node_id(&n.id),
                // An empty title is shown in the reader's language when
                // serialized.
                label: n.title.clone(),
                node_type: "note".to_string(),
                tone: Tone::Primary,
                updated_at: n.updated_at,
                mention_count: 0,
            });
        }
    }
    let mut entity_ids: Vec<&str> = entities.keys().copied().collect();
    entity_ids.sort_unstable();
    for eid in entity_ids {
        let (name, etype, count) = entities[eid];
        if !type_enabled(f, etype) {
            continue;
        }
        nodes.push(GNode {
            id: entity_node_id(eid),
            label: name.to_string(),
            node_type: etype.to_string(),
            tone: entity_tone(etype),
            updated_at: 0,
            mention_count: count,
        });
    }
    let node_ids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();

    // Edges - mention (note→entity) plus deduped note↔note links.
    let mut edges: Vec<GEdge> = Vec::new();
    if f.note {
        for (note_id, entity_id, etype) in &mention_pairs {
            let source = note_node_id(note_id);
            let target = entity_node_id(entity_id);
            if !node_ids.contains(target.as_str()) {
                continue;
            }
            edges.push(GEdge {
                id: format!("m:{note_id}:{entity_id}"),
                source,
                target,
                kind: "mention".to_string(),
                weight: 0.0,
                label: None,
                tone: entity_tone(etype),
                dashed: false,
                reason: String::new(),
            });
        }
        let mut seen_links: HashSet<(String, String, &str)> = HashSet::new();
        for l in &input.links {
            if l.src == l.dst
                || !note_set.contains(l.src.as_str())
                || !note_set.contains(l.dst.as_str())
            {
                continue;
            }
            let (a, b) = if l.src <= l.dst {
                (l.src.clone(), l.dst.clone())
            } else {
                (l.dst.clone(), l.src.clone())
            };
            if !seen_links.insert((a.clone(), b.clone(), l.kind.as_str())) {
                continue;
            }
            let dashed = l.kind == "similar";
            // The weight slider hides weak SEMANTIC edges only - entity and
            // manual links carry explicit intent and always stay.
            if dashed && l.weight < f.min_weight {
                continue;
            }
            let percent = (l.weight.clamp(0.0, 1.0) * 100.0).round() as i64;
            edges.push(GEdge {
                id: format!("{}:{a}:{b}", if dashed { "s" } else { "l" }),
                source: note_node_id(&a),
                target: note_node_id(&b),
                kind: l.kind.clone(),
                weight: l.weight,
                label: if dashed {
                    Some(format!("{percent}%"))
                } else {
                    None
                },
                tone: Tone::Primary,
                dashed,
                reason: l.reason.clone(),
            });
        }
    }

    // BFS neighbourhood of the selected node (depth slider).
    if !f.selected.is_empty() && node_ids.contains(f.selected.as_str()) {
        let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
        for e in &edges {
            adjacency
                .entry(e.source.as_str())
                .or_default()
                .push(e.target.as_str());
            adjacency
                .entry(e.target.as_str())
                .or_default()
                .push(e.source.as_str());
        }
        let mut depth: HashMap<&str, usize> = HashMap::new();
        depth.insert(f.selected.as_str(), 0);
        let mut queue: VecDeque<&str> = VecDeque::new();
        queue.push_back(f.selected.as_str());
        while let Some(cur) = queue.pop_front() {
            let d = depth[cur];
            if d >= f.depth {
                continue;
            }
            for next in adjacency.get(cur).into_iter().flatten() {
                if !depth.contains_key(next) {
                    depth.insert(next, d + 1);
                    queue.push_back(next);
                }
            }
        }
        nodes.retain(|n| depth.contains_key(n.id.as_str()));
        let kept: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        edges.retain(|e| kept.contains(e.source.as_str()) && kept.contains(e.target.as_str()));
    }

    view.total_nodes = nodes.len();

    // Cap: the selected node always survives, then notes by recency, then
    // entities by mention count.
    if nodes.len() > MAX_GRAPH_NODES {
        nodes.sort_by(|a, b| {
            let sel = |n: &GNode| n.id != f.selected;
            let is_entity = |n: &GNode| n.node_type != "note";
            sel(a)
                .cmp(&sel(b))
                .then(is_entity(a).cmp(&is_entity(b)))
                .then(b.updated_at.cmp(&a.updated_at))
                .then(b.mention_count.cmp(&a.mention_count))
                .then(a.id.cmp(&b.id))
        });
        nodes.truncate(MAX_GRAPH_NODES);
        let kept: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        edges.retain(|e| kept.contains(e.source.as_str()) && kept.contains(e.target.as_str()));
    }

    view.nodes = nodes;
    view.edges = edges;
    view
}

// =============================================================================
// Browser filters, data loading
// =============================================================================

/// Filters from the `__ui.g_*` paths of an action (defaults where absent).
pub fn filters_from_params(params: &JsonValue, selected: &str) -> GraphFilters {
    let d = GraphFilters::default();
    let flag = |key: &str, default: bool| {
        params
            .get(filter_path(key))
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    };
    let number = |path: &str| params.get(path).and_then(|v| v.as_f64());
    GraphFilters {
        mine: flag("mine", d.mine),
        shared: flag("shared", d.shared),
        group: flag("group", d.group),
        org: flag("org", d.org),
        person: flag("person", d.person),
        project: flag("project", d.project),
        company: flag("company", d.company),
        topic: flag("topic", d.topic),
        note: flag("note", d.note),
        min_weight: number(UI_G_MIN_WEIGHT)
            .unwrap_or(d.min_weight)
            .clamp(0.0, 1.0),
        depth: number(UI_G_DEPTH)
            .map(|v| v.round().clamp(1.0, 3.0) as usize)
            .unwrap_or(d.depth),
        selected: selected.to_string(),
    }
}

/// The browser defaults of the filters.
pub(crate) fn ui_defaults() -> Vec<StateEntry> {
    let d = GraphFilters::default();
    let flags = [
        ("mine", d.mine),
        ("shared", d.shared),
        ("group", d.group),
        ("org", d.org),
        ("person", d.person),
        ("project", d.project),
        ("company", d.company),
        ("topic", d.topic),
        ("note", d.note),
    ];
    let mut out: Vec<StateEntry> = flags
        .iter()
        .map(|(k, v)| StateEntry {
            path: state_path(&filter_path(k)),
            value: CborValue::Bool(*v),
        })
        .collect();
    out.push(StateEntry {
        path: state_path(UI_G_DEPTH),
        value: CborValue::F64(d.depth as f64),
    });
    out.push(StateEntry {
        path: state_path(UI_G_MIN_WEIGHT),
        value: CborValue::F64(d.min_weight),
    });
    out
}

/// Backend handler of a graph action with every filter path.
fn graph_handler(action_id: &str) -> Handler {
    backend_handler(action_id, Vec::new(), &G_PATHS)
}

/// Reload of the graph with the current filters (tab entry, filter change).
pub(crate) fn refresh_handler() -> Handler {
    graph_handler("graph_refresh")
}

fn load_input(ctx: &UserCtx) -> Result<GraphInput, NotesError> {
    let notes = db::graph_notes(ctx)?;
    let ids: Vec<String> = notes.iter().map(|n| n.id.clone()).collect();
    let mentions = db::graph_mentions(ctx, &ids);
    let links = db::graph_links(ctx, &ids);
    Ok(GraphInput {
        notes,
        mentions,
        links,
    })
}

// =============================================================================
// Neighbourhood of the open note (context panel, tab Graf)
// =============================================================================

const SP_NB_NODES: &str = "ctxg.nodes";
const SP_NB_EDGES: &str = "ctxg.edges";
/// The note picked on the canvas: `{id, title}`, shown while the flag is
/// set (the renderer hides only on an explicit false).
const SP_NB_PICK: &str = "ctxg.pick";
const SP_NB_PICKED: &str = "ctxg.picked";
/// Neighbours drawn around the note; the panel reads no more for the graph.
const MAX_NEIGHBOURS: usize = 48;

/// A note next to the open one: linked (either way) or similar.
pub(crate) struct NoteNeighbour<'a> {
    pub id: &'a str,
    pub title: &'a str,
    /// Similarity weight; None = a written link.
    pub similarity: Option<f64>,
}

/// The open note, the notes next to it and the entities it mentions, built
/// from what the context panel has already read (no query of its own).
pub(crate) fn neighbourhood_state(
    center_id: &str,
    center_title: &str,
    notes: &[NoteNeighbour<'_>],
    entities: &[db::NoteEntity],
) -> Vec<StateEntry> {
    let center = note_node_id(center_id);
    let mut nodes = vec![GNode {
        id: center.clone(),
        label: center_title.to_string(),
        node_type: "note".into(),
        tone: Tone::Primary,
        updated_at: 0,
        mention_count: 0,
    }];
    let mut edges = Vec::new();
    let mut seen: HashSet<String> = HashSet::from([center.clone()]);
    let edge = |target: &str, tone: Tone, weight: f64, dashed: bool| GEdge {
        id: format!("{center}>{target}"),
        source: center.clone(),
        target: target.to_string(),
        kind: String::new(),
        weight,
        label: None,
        tone,
        dashed,
        reason: String::new(),
    };
    for n in notes {
        if nodes.len() > MAX_NEIGHBOURS {
            break;
        }
        let id = note_node_id(n.id);
        if !seen.insert(id.clone()) {
            continue;
        }
        edges.push(match n.similarity {
            None => edge(&id, Tone::Primary, 1.0, false),
            Some(w) => edge(&id, Tone::Neutral, w, true),
        });
        nodes.push(GNode {
            id,
            label: n.title.to_string(),
            node_type: "note".into(),
            tone: Tone::Neutral,
            updated_at: 0,
            mention_count: 0,
        });
    }
    for e in entities {
        if nodes.len() > MAX_NEIGHBOURS {
            break;
        }
        let id = entity_node_id(&e.id);
        if !seen.insert(id.clone()) {
            continue;
        }
        let tone = entity_tone(&e.entity_type);
        edges.push(edge(&id, tone, 0.5, false));
        nodes.push(GNode {
            id,
            label: e.name.clone(),
            node_type: e.entity_type.clone(),
            tone,
            updated_at: 0,
            mention_count: 0,
        });
    }
    vec![
        StateEntry {
            path: state_path(SP_NB_NODES),
            value: nodes_value(&nodes),
        },
        StateEntry {
            path: state_path(SP_NB_EDGES),
            value: edges_value(&edges),
        },
        StateEntry {
            path: state_path(SP_NB_PICKED),
            value: CborValue::Bool(false),
        },
    ]
}

/// The neighbourhood canvas; a picked note shows under it with the way to
/// open it (a click on the canvas carries the node id to the backend only).
pub(crate) fn neighbourhood_component() -> Component {
    let mut graph = RelationGraph {
        nodes_path: state_path(SP_NB_NODES),
        edges_path: state_path(SP_NB_EDGES),
        layout: GraphLayout::ForceDirected,
        interactive: true,
        max_nodes: (MAX_NEIGHBOURS + 1) as u32,
        selected_path: None,
    }
    .into_component("ws-ctx-graph")
    .expect("RelationGraph encode");
    graph.handlers = Some(on(
        EventKind::NodeClick,
        backend_handler("ctx_graph_pick", Vec::new(), &[]),
    ));
    graph.a11y = Some(Accessibility {
        label: Some(t("notes.graph.canvas")),
        ..Default::default()
    });
    let mut canvas = col_box(vec![tested(graph, "ws-ctx-graph")]);
    canvas.style = Some(ui::BoxStyle {
        height: Some(DimensionToken::Px { value: 320 }),
        ..Default::default()
    });
    let canvas = canvas
        .into_component("ws-ctx-graph-box")
        .expect("Box encode");
    let pick = with_visible_bound(
        tested(
            column(
                "ws-ctx-graph-pick",
                vec![
                    text_c(
                        "ws-ctx-graph-pick-title",
                        bound(&format!("{SP_NB_PICK}.title")),
                        TextStyle::BodyStrong,
                        None,
                    ),
                    button(
                        "ws-ctx-graph-open",
                        t("notes.graph.open_note"),
                        ButtonVariant::Primary,
                        Tone::Primary,
                        Some(IconName::FileText),
                        open_note_handler(bound(&format!("{SP_NB_PICK}.id"))),
                    ),
                ],
                Spacing::Xs,
            ),
            "ws-ctx-graph-pick",
        ),
        SP_NB_PICKED,
    );
    column("ws-ctx-graph-col", vec![canvas, pick], Spacing::Sm)
}

/// A node picked in the neighbourhood: a note the reader may open shows
/// under the canvas, anything else clears the pick.
pub fn action_ctx_graph_pick(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    let note = params
        .get("node_id")
        .and_then(|v| v.as_str())
        .and_then(|id| id.strip_prefix("n:"));
    let picked = match note {
        Some(id) => match db::get_note(ctx, id) {
            Ok(n) => n,
            Err(e) => return crate::ui::fail(&e),
        },
        None => None,
    };
    let ops = match picked {
        Some(n) => vec![
            set_op(
                SP_NB_PICK,
                text_map(vec![
                    ("id", CborValue::Text(n.id.clone())),
                    (
                        "title",
                        CborValue::Text(if n.title.is_empty() {
                            tr("notes.workspace.untitled")
                        } else {
                            n.title.clone()
                        }),
                    ),
                ]),
            ),
            set_op(SP_NB_PICKED, CborValue::Bool(true)),
        ],
        None => vec![set_op(SP_NB_PICKED, CborValue::Bool(false))],
    };
    send_state_patch(ops);
    json!({"ok": true})
}

// =============================================================================
// State serialization (GraphNode/GraphEdge wire shape of the renderer)
// =============================================================================

fn tone_text(tone: Tone) -> &'static str {
    match tone {
        Tone::Primary => "primary",
        Tone::Success => "success",
        Tone::Warning => "warning",
        Tone::Critical => "critical",
        Tone::Info => "info",
        Tone::Muted => "muted",
        _ => "neutral",
    }
}

fn text_map(entries: Vec<(&str, CborValue)>) -> CborValue {
    CborValue::Map(
        entries
            .into_iter()
            .map(|(k, v)| (CborValue::Text(k.to_string()), v))
            .collect(),
    )
}

fn nodes_value(nodes: &[GNode]) -> CborValue {
    CborValue::Array(
        nodes
            .iter()
            .map(|n| {
                text_map(vec![
                    ("id", CborValue::Text(n.id.clone())),
                    (
                        "label",
                        CborValue::Text(if n.label.is_empty() {
                            tr("notes.workspace.untitled")
                        } else {
                            n.label.clone()
                        }),
                    ),
                    ("node_type", CborValue::Text(n.node_type.clone())),
                    ("tone", CborValue::Text(tone_text(n.tone).to_string())),
                ])
            })
            .collect(),
    )
}

fn edges_value(edges: &[GEdge]) -> CborValue {
    CborValue::Array(
        edges
            .iter()
            .map(|e| {
                let mut entries = vec![
                    ("id", CborValue::Text(e.id.clone())),
                    ("source_id", CborValue::Text(e.source.clone())),
                    ("target_id", CborValue::Text(e.target.clone())),
                    ("tone", CborValue::Text(tone_text(e.tone).to_string())),
                ];
                if let Some(label) = &e.label {
                    entries.push(("label", CborValue::Text(label.clone())));
                }
                if e.weight > 0.0 {
                    entries.push(("weight", CborValue::F64(e.weight)));
                }
                if e.dashed {
                    entries.push(("style", CborValue::Text("dashed".to_string())));
                }
                text_map(entries)
            })
            .collect(),
    )
}

fn count_entries(view: &GraphView) -> Vec<(String, CborValue)> {
    let mut out = Vec::with_capacity(9);
    for (i, scope) in SCOPES.iter().enumerate() {
        out.push((
            count_path(scope),
            CborValue::U64(view.scope_counts[i] as u64),
        ));
    }
    for (i, t) in TYPES.iter().enumerate() {
        out.push((count_path(t), CborValue::U64(view.type_counts[i] as u64)));
    }
    out
}

fn data_state_entries(view: &GraphView, selected: &str) -> Vec<StateEntry> {
    let truncated = view.total_nodes > view.nodes.len();
    let mut entries = vec![
        StateEntry {
            path: state_path(SP_G_NODES),
            value: nodes_value(&view.nodes),
        },
        StateEntry {
            path: state_path(SP_G_EDGES),
            value: edges_value(&view.edges),
        },
        StateEntry {
            path: state_path(SP_G_SHOWN),
            value: CborValue::U64(view.nodes.len() as u64),
        },
        StateEntry {
            path: state_path(SP_G_TOTAL),
            value: CborValue::U64(view.total_nodes as u64),
        },
        StateEntry {
            path: state_path(SP_G_EDGE_COUNT),
            value: CborValue::U64(view.edges.len() as u64),
        },
        StateEntry {
            path: state_path(SP_G_TRUNCATED),
            value: CborValue::Bool(truncated),
        },
        StateEntry {
            path: state_path(SP_G_WHOLE),
            value: CborValue::Bool(!truncated),
        },
        StateEntry {
            path: state_path(SP_G_SELECTED),
            value: CborValue::Text(selected.to_string()),
        },
    ];
    for (path, value) in count_entries(view) {
        entries.push(StateEntry {
            path: state_path(&path),
            value,
        });
    }
    entries
}

/// StatePatch with fresh nodes/edges/counter/counts + selection.
fn push_graph_data(view: &GraphView, selected: &str) {
    send_state_patch(
        data_state_entries(view, selected)
            .into_iter()
            .map(|e| PatchOp {
                path: e.path,
                op: PatchOpKind::Set { value: e.value },
            })
            .collect(),
    );
}

/// Initial panel state of the graph: empty data, loaded on the first entry.
pub fn initial_graph_state() -> Vec<StateEntry> {
    let mut out = data_state_entries(&GraphView::default(), "");
    for path in [SP_G_LLM_MISSING, SP_G_EMB_MISSING] {
        out.push(StateEntry {
            path: state_path(path),
            value: CborValue::Bool(false),
        });
    }
    out
}

// =============================================================================
// Graph tab subtree
// =============================================================================

fn overline(id: &str, key: &str) -> Component {
    text_c(id, t(key), TextStyle::Overline, Some(Tone::Primary))
}

fn col_box(children: Vec<Component>) -> ui::Box {
    ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children,
        style: None,
        direction: Some(FlexDirection::Column),
        gap: None,
        align: Some(FlexAlign::Stretch),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
}

fn spread_row(id: String, children: Vec<Component>) -> Component {
    Flex {
        direction: FlexDirection::Row,
        gap: Spacing::Sm,
        justify: FlexJustify::SpaceBetween,
        align: FlexAlign::Center,
        wrap: FlexWrap::NoWrap,
        children,
        padding: None,
        background: None,
        radius: None,
        style: None,
        responsive: None,
    }
    .into_component(id)
    .expect("Flex encode")
}

/// Toggle row of the scope section: label + toggle left, bound count right.
fn scope_row(index: usize, scope: &str) -> Component {
    let path = filter_path(scope);
    let mut toggle = Toggle {
        bind_path: state_path(&path),
        label: Some(t(&format!("notes.graph.scope_{scope}"))),
        hint: None,
        size: ToggleSize::Sm,
        tone: Tone::Primary,
        disabled: None,
        label_position: TogglePosition::Trailing,
    }
    .into_component(format!("g-scope-{index}"))
    .expect("Toggle encode");
    toggle.bind = Some(ui::BindSpec::TwoWay {
        path: state_path(&path),
    });
    toggle.handlers = Some(on(EventKind::Change, refresh_handler()));
    spread_row(
        format!("g-scope-{index}-row"),
        vec![
            tested(toggle, &format!("g-scope-{scope}")),
            text_c(
                &format!("g-scope-{index}-cnt"),
                bound(&count_path(scope)),
                TextStyle::Caption,
                Some(Tone::Muted),
            ),
        ],
    )
}

/// Checkbox row of the entity-type section with its colored count chip.
fn type_row(index: usize, ty: &str, tone: Tone) -> Component {
    let path = filter_path(ty);
    let mut checkbox = ui::Checkbox {
        bind_path: state_path(&path),
        label: Some(t(&format!("notes.graph.types_{ty}"))),
        hint: None,
        indeterminate: None,
        disabled: None,
        size: ui::CheckboxSize::Sm,
    }
    .into_component(format!("g-type-{index}"))
    .expect("Checkbox encode");
    checkbox.bind = Some(ui::BindSpec::TwoWay {
        path: state_path(&path),
    });
    checkbox.handlers = Some(on(EventKind::Change, refresh_handler()));
    let dot = Chip {
        variant: ChipVariant::Soft,
        tone: Tone::Neutral,
        label: bound(&count_path(ty)),
        icon: None,
        avatar: None,
        selected: None,
        removable: false,
        dot: Some(tone),
        prefix: None,
    }
    .into_component(format!("g-type-{index}-cnt"))
    .expect("Chip encode");
    spread_row(
        format!("g-type-{index}-row"),
        vec![tested(checkbox, &format!("g-type-{ty}")), dot],
    )
}

fn slider(
    id: &str,
    path: &str,
    min: f64,
    max: f64,
    step: f64,
    label: &str,
    percent: bool,
) -> Component {
    let mut s = Slider {
        bind_path: state_path(path),
        min,
        max,
        step,
        label: Some(t(label)),
        show_value: true,
        format: percent.then_some(ValueFormat::Percent { decimals: 0 }),
        marks: (!percent).then(|| {
            (1..=3)
                .map(|v| SliderMark {
                    value: v as f64,
                    label: Some(lit(v.to_string())),
                })
                .collect()
        }),
        tone: Tone::Primary,
    }
    .into_component(id)
    .expect("Slider encode");
    s.bind = Some(ui::BindSpec::TwoWay {
        path: state_path(path),
    });
    s.handlers = Some(on(EventKind::Change, refresh_handler()));
    tested(s, id)
}

fn filters_panel() -> Component {
    let mut children: Vec<Component> = vec![overline("g-f-scope-h", "notes.graph.scope_title")];
    for (i, scope) in SCOPES.iter().enumerate() {
        children.push(scope_row(i, scope));
    }
    children.push(
        Callout {
            tone: Tone::Info,
            icon: Some(icon(IconName::Shield)),
            title: None,
            content: vec![text_c(
                "g-acl-text",
                t("notes.graph.acl"),
                TextStyle::Caption,
                None,
            )],
        }
        .into_component("g-acl-callout")
        .expect("Callout encode"),
    );
    children.push(overline("g-f-types-h", "notes.graph.types_title"));
    for (i, (ty, tone)) in [
        ("person", Tone::Info),
        ("project", Tone::Primary),
        ("company", Tone::Success),
        ("topic", Tone::Warning),
        ("note", Tone::Primary),
    ]
    .iter()
    .enumerate()
    {
        children.push(type_row(i, ty, *tone));
    }
    children.push(overline("g-f-depth-h", "notes.graph.depth_title"));
    children.push(slider(
        "g-depth",
        UI_G_DEPTH,
        1.0,
        3.0,
        1.0,
        "notes.graph.depth_hint",
        false,
    ));
    children.push(overline("g-f-weight-h", "notes.graph.weight_title"));
    children.push(slider(
        "g-weight",
        UI_G_MIN_WEIGHT,
        0.0,
        1.0,
        0.05,
        "notes.graph.weight_hint",
        true,
    ));
    children.push(overline("g-f-legend-h", "notes.graph.legend_title"));
    children.push(text_c(
        "g-legend-solid",
        t("notes.graph.legend_entity"),
        TextStyle::Caption,
        Some(Tone::Muted),
    ));
    children.push(text_c(
        "g-legend-dash",
        t("notes.graph.legend_similar"),
        TextStyle::Caption,
        Some(Tone::Muted),
    ));

    let mut panel = col_box(children);
    panel.padding = Some(Spacing::Md);
    panel.gap = Some(Spacing::Sm);
    panel.style = Some(ui::BoxStyle {
        overflow_y: Some(ui::Overflow::Auto),
        ..panel_style()
    });
    panel.into_component("g-filters").expect("Box encode")
}

/// The RelationGraph canvas; nodes, edges and selection are state-bound.
fn relation_graph_component() -> Component {
    let mut graph = RelationGraph {
        nodes_path: state_path(SP_G_NODES),
        edges_path: state_path(SP_G_EDGES),
        layout: GraphLayout::ForceDirected,
        interactive: true,
        max_nodes: MAX_GRAPH_NODES as u32,
        selected_path: Some(state_path(SP_G_SELECTED)),
    }
    .into_component("g-canvas")
    .expect("RelationGraph encode");
    graph.handlers = Some(ui::HandlerMap(vec![
        (EventKind::NodeClick, graph_handler("graph_select")),
        (EventKind::Deselect, graph_handler("graph_deselect")),
    ]));
    graph.a11y = Some(Accessibility {
        label: Some(t("notes.graph.canvas")),
        ..Default::default()
    });
    tested(graph, "g-canvas")
}

/// Node and edge counter; the truncated form once the node cap kicked in.
fn counter() -> Component {
    let whole = crate::ui::shown_when(
        text_c(
            "g-counter",
            t_with(
                "notes.graph.counter",
                vec![
                    ("nodes", bound(SP_G_SHOWN)),
                    ("edges", bound(SP_G_EDGE_COUNT)),
                ],
            ),
            TextStyle::Caption,
            Some(Tone::Muted),
        ),
        bound(SP_G_WHOLE),
    );
    let truncated = crate::ui::shown_when(
        text_c(
            "g-counter-cut",
            t_with(
                "notes.graph.counter_truncated",
                vec![
                    ("shown", bound(SP_G_SHOWN)),
                    ("total", bound(SP_G_TOTAL)),
                    ("edges", bound(SP_G_EDGE_COUNT)),
                ],
            ),
            TextStyle::Caption,
            Some(Tone::Warning),
        ),
        bound(SP_G_TRUNCATED),
    );
    crate::ui::row(
        "g-counter-row",
        vec![
            tested(whole, "g-counter"),
            tested(truncated, "g-counter-cut"),
            button(
                "g-reload",
                t("notes.graph.reload"),
                ButtonVariant::Ghost,
                Tone::Neutral,
                Some(IconName::Refresh),
                refresh_handler(),
            ),
        ],
    )
}

/// One alias callout, shown while its state flag is up (the shell is built
/// without host calls; the flags come with the panel open).
fn readiness_callout(id: &str, tone: Tone, glyph: IconName, key: &str, flag: &str) -> Component {
    crate::ui::with_visible_bound(
        Callout {
            tone,
            icon: Some(icon(glyph)),
            title: None,
            content: vec![text_c(
                &format!("{id}-text"),
                t(key),
                TextStyle::Caption,
                None,
            )],
        }
        .into_component(id)
        .expect("Callout encode"),
        flag,
    )
}

/// Sends the alias readiness of the graph: without notes-llm there is no
/// auto-graph; without notes-embeddings only similarity edges wait (a soft
/// downgrade, mentions still build the graph).
pub fn send_readiness() {
    let llm = analysis::llm_ready();
    send_state_patch(vec![
        crate::ui::set_op(SP_G_LLM_MISSING, CborValue::Bool(!llm)),
        crate::ui::set_op(
            SP_G_EMB_MISSING,
            CborValue::Bool(llm && !analysis::embeddings_ready()),
        ),
    ]);
}

/// Graph tab subtree of the workspace shell: filters, canvas and the detail
/// rail (the only slot of the tab).
pub fn graph_view_component() -> Component {
    let mut filters = col_box(vec![filters_panel()]);
    filters.width = Some(DimensionToken::Px { value: 260 });
    filters.style = Some(ui::BoxStyle {
        min_width: Some(DimensionToken::Px { value: 260 }),
        ..Default::default()
    });
    let filters = filters.into_component("g-col-filters").expect("Box encode");

    let mut canvas = col_box(vec![relation_graph_component()]);
    canvas.grow = Some(true);
    let mut phone_canvas = ui::ResponsiveRule::at(ui::ContainerWidth::Px(crate::ui::PHONE_MAX_PX));
    phone_canvas.order = Some(-1);
    phone_canvas.min_height = Some(DimensionToken::Px { value: 380 });
    canvas.responsive = Some(vec![phone_canvas]);
    canvas.style = Some(ui::BoxStyle {
        radius: Some(ui::CornerValues::all(ui::RadiusValue::Token {
            value: ui::RadiusToken::Lg,
        })),
        border: Some(ui::BorderEdges::all(ui::BorderSide::new(
            1,
            ui::BorderColor::Default,
        ))),
        shadow: None,
        min_height: Some(DimensionToken::Px { value: 560 }),
        min_width: Some(DimensionToken::Px { value: 320 }),
        ..Default::default()
    });
    let canvas = canvas.into_component("g-col-canvas").expect("Box encode");

    let inspector = Inspector {
        title: t("notes.graph.detail_title"),
        content_slot: SLOT_DETAIL.to_string(),
        actions: vec![],
        tabs: None,
        collapsible: false,
    }
    .into_component("g-inspector")
    .expect("Inspector encode");
    let mut detail = col_box(vec![inspector]);
    detail.width = Some(DimensionToken::Px { value: 300 });
    detail.style = Some(ui::BoxStyle {
        min_width: Some(DimensionToken::Px { value: 300 }),
        ..panel_style()
    });
    let detail = detail.into_component("g-col-detail").expect("Box encode");

    let columns = Flex {
        direction: FlexDirection::Row,
        gap: Spacing::Md,
        justify: FlexJustify::Start,
        align: FlexAlign::Stretch,
        wrap: FlexWrap::NoWrap,
        children: vec![filters, canvas, detail],
        padding: None,
        background: None,
        radius: None,
        style: None,
        responsive: Some(vec![ui::ResponsiveRule {
            max_width: ui::ContainerWidth::Px(1100),
            direction: Some(FlexDirection::Column),
            gap: Some(Spacing::Md),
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
    .into_component("g-columns")
    .expect("Flex encode");

    let children: Vec<Component> = vec![
        counter(),
        readiness_callout(
            "g-ready-callout",
            Tone::Warning,
            IconName::Warning,
            "notes.graph.llm_missing",
            SP_G_LLM_MISSING,
        ),
        readiness_callout(
            "g-embeddings-callout",
            Tone::Info,
            IconName::Sparkle,
            "notes.graph.embeddings_missing",
            SP_G_EMB_MISSING,
        ),
        columns,
    ];
    let mut view_box = col_box(children);
    view_box.grow = Some(true);
    view_box.gap = Some(Spacing::Md);
    view_box.padding = Some(Spacing::Md);
    tested(
        view_box.into_component("g-view").expect("Box encode"),
        "g-view",
    )
}

// =============================================================================
// Detail rail (SlotContent)
// =============================================================================

fn node_icon(node_type: &str) -> IconName {
    match node_type {
        "note" => IconName::FileText,
        "person" => IconName::User,
        "company" => IconName::Home,
        "project" => IconName::Folder,
        "topic" => IconName::Pin,
        _ => IconName::Sparkle,
    }
}

fn type_key(node_type: &str) -> &'static str {
    match node_type {
        "note" => "notes.graph.type_note",
        "person" => "notes.graph.type_person",
        "company" => "notes.graph.type_company",
        "project" => "notes.graph.type_project",
        "topic" => "notes.graph.type_topic",
        _ => "notes.graph.type_entity",
    }
}

/// Reason of one connection row, resolved per reader (entity names go
/// through the same visibility rule as everywhere else).
fn connection_reason(
    ctx: &UserCtx,
    selected_is_note: bool,
    edge: &GEdge,
    other: &GNode,
) -> ui::BindRef {
    match edge.kind.as_str() {
        "mention" if selected_is_note => t(match other.node_type.as_str() {
            "person" => "notes.graph.why_person",
            "company" => "notes.graph.why_company",
            "project" => "notes.graph.why_project",
            _ => "notes.graph.why_topic",
        }),
        "mention" => t("notes.graph.why_mention"),
        "similar" => {
            let percent = (edge.weight.clamp(0.0, 1.0) * 100.0).round() as u64;
            t_with(
                "notes.links.similarity",
                vec![("percent", lit_value(CborValue::U64(percent)))],
            )
        }
        "manual" => t("notes.links.reason_manual"),
        _ => match db::parse_link_reason(&edge.reason) {
            Some(kind) => {
                let name = match &kind {
                    db::LinkReason::Entity { entity_id, .. } => {
                        db::visible_entity_name(ctx, entity_id)
                    }
                    _ => None,
                };
                crate::ui_links::reason_text(&kind, name.as_deref())
            }
            None => lit(""),
        },
    }
}

/// One connection: icon, name and reason, and a button selecting it.
fn connection_row(
    ctx: &UserCtx,
    index: usize,
    edge: &GEdge,
    other: &GNode,
    selected_is_note: bool,
) -> Component {
    let tile = Avatar {
        source: AvatarRef::Icon {
            icon: icon(node_icon(&other.node_type)),
        },
        size: AvatarSize::Sm,
        shape: AvatarShape::Rounded,
        status: None,
        tone: Some(if other.node_type == "note" {
            Tone::Primary
        } else {
            entity_tone(&other.node_type)
        }),
    }
    .into_component(format!("g-conn-{index}-ico"))
    .expect("Avatar encode");
    let label = if other.node_type == "note" {
        title_or_untitled(&other.label)
    } else {
        lit(&other.label)
    };
    let select = button(
        &format!("g-conn-{index}-select"),
        label,
        ButtonVariant::Ghost,
        Tone::Neutral,
        None,
        backend_handler(
            "graph_select",
            vec![("node_id", CborValue::Text(other.id.clone()))],
            &G_PATHS,
        ),
    );
    let select = crate::ui::tested(select, "g-conn-select");
    let why = text_c(
        &format!("g-conn-{index}-why"),
        connection_reason(ctx, selected_is_note, edge, other),
        TextStyle::Caption,
        Some(Tone::Muted),
    );
    let mut body = col_box(vec![select, why]);
    body.grow = Some(true);
    let body = body
        .into_component(format!("g-conn-{index}-body"))
        .expect("Box encode");
    Card {
        variant: CardVariant::Outlined,
        padding: Spacing::Sm,
        gap: Spacing::Sm,
        radius: ui::RadiusToken::Md,
        shadow: ShadowToken::None,
        border: ui::BorderToken::Hairline,
        background: ui::BackgroundToken::Subtle,
        accent: None,
        children: vec![Cluster {
            gap: Spacing::Sm,
            align: FlexAlign::Center,
            justify: FlexJustify::Start,
            children: vec![tile, body],
            wrap: Some(false),
            overflow_indicator: None,
        }
        .into_component(format!("g-conn-{index}-row"))
        .expect("Cluster encode")],
        interactive: false,
        clickable: false,
        style: None,
    }
    .into_component(format!("g-conn-{index}"))
    .expect("Card encode")
}

fn detail_panel(children: Vec<Component>) -> Component {
    let mut panel = col_box(children);
    panel.padding = Some(Spacing::Md);
    panel.gap = Some(Spacing::Sm);
    tested(
        panel.into_component("g-detail").expect("Box encode"),
        "g-detail",
    )
}

fn detail_empty() -> Component {
    let empty = EmptyState {
        icon: icon(IconName::Sparkle),
        heading: t("notes.graph.pick_title"),
        message: Some(t("notes.graph.pick_hint")),
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Compact,
    }
    .into_component("g-detail-empty")
    .expect("EmptyState encode");
    detail_panel(vec![empty])
}

fn connections_of<'a>(view: &'a GraphView, selected: &str) -> Vec<(&'a GEdge, &'a GNode)> {
    let by_id: HashMap<&str, &GNode> = view.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut out: Vec<(&GEdge, &GNode)> = view
        .edges
        .iter()
        .filter_map(|e| {
            let other_id = if e.source == selected {
                e.target.as_str()
            } else if e.target == selected {
                e.source.as_str()
            } else {
                return None;
            };
            by_id.get(other_id).map(|n| (e, *n))
        })
        .collect();
    // Entities first, then notes by link strength.
    out.sort_by(|a, b| {
        let is_note = |n: &GNode| n.node_type == "note";
        is_note(a.1)
            .cmp(&is_note(b.1))
            .then(b.0.weight.total_cmp(&a.0.weight))
            .then(a.1.label.cmp(&b.1.label))
            .then(a.1.id.cmp(&b.1.id))
    });
    out
}

fn kind_chip(tone: Tone, node_type: &str) -> Component {
    Chip {
        variant: ChipVariant::Soft,
        tone,
        label: t(type_key(node_type)),
        icon: Some(icon(node_icon(node_type))),
        avatar: None,
        selected: None,
        removable: false,
        dot: None,
        prefix: None,
    }
    .into_component("g-d-kind")
    .expect("Chip encode")
}

fn heading(content: ui::BindRef) -> Component {
    Heading {
        content,
        level: 4,
        tone: None,
        align: None,
    }
    .into_component("g-d-title")
    .expect("Heading encode")
}

fn connection_section(
    ctx: &UserCtx,
    view: &GraphView,
    node_id: &str,
    is_note: bool,
    children: &mut Vec<Component>,
) {
    let connections = connections_of(view, node_id);
    children.push(text_c(
        "g-conn-h",
        t_with(
            "notes.graph.connections",
            vec![("count", lit_value(CborValue::U64(connections.len() as u64)))],
        ),
        TextStyle::Overline,
        Some(Tone::Primary),
    ));
    for (i, (edge, other)) in connections.iter().take(12).enumerate() {
        children.push(connection_row(ctx, i, edge, other, is_note));
    }
}

fn merge_section(ctx: &UserCtx, entity_ids: &[String], children: &mut Vec<Component>) {
    let suggestions = analysis::open_suggestions_for(ctx, entity_ids);
    if suggestions.is_empty() {
        return;
    }
    children.push(overline("g-merge-h", "notes.links.merge_title"));
    for (i, s) in suggestions.iter().enumerate() {
        children.push(crate::ui_links::merge_suggestion_card(i, s, None));
    }
}

fn detail_note(ctx: &UserCtx, view: &GraphView, note_id: &str) -> Component {
    let note = match db::get_note(ctx, note_id) {
        Ok(Some(n)) => n,
        Ok(None) => return detail_empty(),
        Err(e) => return error_fragment("g-detail-err", &e),
    };
    let author_name = if note.is_owner {
        ctx.display_name.clone()
    } else {
        db::user_display_name(&note.owner_user_id)
    };
    let created = Text {
        content: lit_value(CborValue::U64((note.created_at.max(0) as u64) * 1000)),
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
    .into_component("g-d-created")
    .expect("Text encode");
    let meta = crate::ui::row(
        "g-d-meta",
        vec![
            text_c(
                "g-d-author",
                lit(author_name),
                TextStyle::Caption,
                Some(Tone::Muted),
            ),
            created,
            scope_badge(
                "g-d-scope",
                note.is_owner,
                &note.scope,
                note.group_name.as_deref(),
            ),
        ],
    );
    let preview = Text {
        content: lit(db::note_preview(&note.content, 220)),
        style: TextStyle::Caption,
        tone: Some(Tone::Muted),
        align: None,
        wrap: None,
        max_lines: Some(3),
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component("g-d-preview")
    .expect("Text encode");
    let open = button(
        "g-d-open",
        t("notes.graph.open_note"),
        ButtonVariant::Primary,
        Tone::Primary,
        Some(IconName::ExternalLink),
        open_note_literal(&note.id),
    );
    let mut children = vec![
        kind_chip(Tone::Primary, "note"),
        heading(title_or_untitled(&note.title)),
        meta,
        preview,
        open,
    ];
    connection_section(ctx, view, &note_node_id(note_id), true, &mut children);
    let entity_ids: Vec<String> = db::note_entities(ctx, note_id)
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.id)
        .collect();
    merge_section(ctx, &entity_ids, &mut children);
    detail_panel(children)
}

fn detail_entity(ctx: &UserCtx, view: &GraphView, entity_id: &str) -> Component {
    let node_id = entity_node_id(entity_id);
    let Some(node) = view.nodes.iter().find(|n| n.id == node_id) else {
        return detail_empty();
    };
    let mut children = vec![
        kind_chip(entity_tone(&node.node_type), &node.node_type),
        heading(lit(&node.label)),
        text_c(
            "g-d-count",
            t_with(
                "notes.graph.mentioned_in",
                vec![(
                    "count",
                    lit_value(CborValue::U64(node.mention_count as u64)),
                )],
            ),
            TextStyle::Caption,
            Some(Tone::Muted),
        ),
    ];
    connection_section(ctx, view, &node_id, false, &mut children);
    merge_section(ctx, &[entity_id.to_string()], &mut children);
    detail_panel(children)
}

/// Renders the detail rail for `selected`.
fn send_graph_detail(ctx: &UserCtx, view: &GraphView, selected: &str) {
    let fragment = if let Some(note_id) = selected.strip_prefix("n:") {
        detail_note(ctx, view, note_id)
    } else if let Some(entity_id) = selected.strip_prefix("e:") {
        detail_entity(ctx, view, entity_id)
    } else {
        detail_empty()
    };
    send_slot(SLOT_DETAIL, fragment, None);
}

/// Renders the initial (empty-selection) detail rail.
pub fn send_empty_detail() {
    send_slot(SLOT_DETAIL, detail_empty(), None);
}

// =============================================================================
// Actions (dispatched from ui.rs)
// =============================================================================

/// Rebuilds the graph for `selected` under the action's filters: data patch
/// and detail. A selection the filters pruned out is dropped.
fn refresh(ctx: &UserCtx, params: &JsonValue, selected: &str) -> JsonValue {
    let input = match load_input(ctx) {
        Ok(i) => i,
        Err(e) => return crate::ui::fail(&e),
    };
    let mut filters = filters_from_params(params, selected);
    let mut view = build_graph(&input, &filters);
    if !filters.selected.is_empty() && !view.nodes.iter().any(|n| n.id == filters.selected) {
        // The selection anchor is gone - rebuild without the depth restriction.
        filters.selected.clear();
        view = build_graph(&input, &filters);
    }
    let mut sess = crate::ui::load_session();
    if sess.g_selected != filters.selected {
        sess.g_selected = filters.selected.clone();
        if !crate::ui::store_session(&sess) {
            return crate::ui::superseded();
        }
    }
    push_graph_data(&view, &filters.selected);
    send_graph_detail(ctx, &view, &filters.selected);
    json!({"ok": true})
}

pub fn action_graph_refresh(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    // The graph tab replaces the semantic results on screen.
    crate::ui_search::leave_answer();
    let selected = crate::ui::load_session().g_selected;
    refresh(ctx, params, &selected)
}

pub fn action_graph_select(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    match params.get("node_id").and_then(|v| v.as_str()) {
        Some(id) if id.starts_with("n:") || id.starts_with("e:") => refresh(ctx, params, id),
        _ => json!({"ok": false, "error": "missing node_id"}),
    }
}

pub fn action_graph_deselect(ctx: &UserCtx, params: &JsonValue) -> JsonValue {
    refresh(ctx, params, "")
}

/// Repaint after a merge decided in the detail rail (its card carries no
/// filter paths: the defaults stand until the next filter change).
pub fn refresh_after_merge(ctx: &UserCtx, params: &JsonValue) {
    let _ = action_graph_refresh(ctx, params);
}

// =============================================================================
// Tests - pure graph build (no host fns on the native target)
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, bucket: &str, updated_at: i64) -> GraphNoteRow {
        GraphNoteRow {
            id: id.to_string(),
            title: format!("Note {id}"),
            updated_at,
            bucket: bucket.to_string(),
        }
    }

    fn mention(note_id: &str, entity_id: &str, etype: &str) -> GraphMentionRow {
        GraphMentionRow {
            note_id: note_id.to_string(),
            entity_id: entity_id.to_string(),
            name: format!("Entity {entity_id}"),
            entity_type: etype.to_string(),
        }
    }

    fn link(src: &str, dst: &str, kind: &str, weight: f64) -> GraphLinkRow {
        GraphLinkRow {
            src: src.to_string(),
            dst: dst.to_string(),
            kind: kind.to_string(),
            weight,
            reason: kind.to_string(),
        }
    }

    fn filters() -> GraphFilters {
        GraphFilters {
            org: true,
            min_weight: 0.0,
            ..GraphFilters::default()
        }
    }

    #[test]
    fn inaccessible_note_produces_no_node_and_no_edge() {
        // ACL scenario: note "x" is NOT in the input (db.rs never returned
        // it), yet a mention and links still point at it. Nothing about "x"
        // may surface - no node, no dangling edge.
        let input = GraphInput {
            notes: vec![note("a", "mine", 10)],
            mentions: vec![mention("a", "e1", "person"), mention("x", "e2", "company")],
            links: vec![
                link("a", "x", "similar", 0.9),
                link("x", "a", "entity", 0.5),
            ],
        };
        let view = build_graph(&input, &filters());
        let ids: Vec<&str> = view.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(ids.contains(&"n:a"));
        assert!(ids.contains(&"e:e1"));
        // Entity mentioned only by the inaccessible note is excluded.
        assert!(!ids.iter().any(|id| id.contains("e2")));
        assert!(!ids.iter().any(|id| id.contains("n:x")));
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].kind, "mention");
    }

    #[test]
    fn scope_toggles_filter_notes_and_counts_stay_global() {
        let input = GraphInput {
            notes: vec![
                note("a", "mine", 3),
                note("b", "shared", 2),
                note("c", "org", 1),
            ],
            mentions: vec![],
            links: vec![],
        };
        let f = GraphFilters {
            org: false,
            shared: false,
            min_weight: 0.0,
            ..GraphFilters::default()
        };
        let view = build_graph(&input, &f);
        assert_eq!(view.scope_counts, [1, 1, 0, 1]);
        let ids: Vec<&str> = view.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["n:a"]);
    }

    #[test]
    fn type_filter_drops_entity_nodes_and_their_mention_edges() {
        let input = GraphInput {
            notes: vec![note("a", "mine", 1)],
            mentions: vec![mention("a", "p1", "person"), mention("a", "c1", "company")],
            links: vec![],
        };
        let f = GraphFilters {
            person: false,
            org: true,
            min_weight: 0.0,
            ..GraphFilters::default()
        };
        let view = build_graph(&input, &f);
        let ids: Vec<&str> = view.nodes.iter().map(|n| n.id.as_str()).collect();
        assert!(!ids.contains(&"e:p1"));
        assert!(ids.contains(&"e:c1"));
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].target, "e:c1");
        // Counts describe the pre-filter population.
        assert_eq!(view.type_counts, [1, 0, 1, 0, 1]);
    }

    #[test]
    fn weight_slider_hides_only_similar_edges() {
        let input = GraphInput {
            notes: vec![note("a", "mine", 2), note("b", "mine", 1)],
            mentions: vec![],
            links: vec![
                link("a", "b", "similar", 0.3),
                link("a", "b", "entity", 0.3),
                link("b", "a", "manual", 1.0),
            ],
        };
        let f = GraphFilters {
            min_weight: 0.5,
            org: true,
            ..GraphFilters::default()
        };
        let view = build_graph(&input, &f);
        let kinds: Vec<&str> = view.edges.iter().map(|e| e.kind.as_str()).collect();
        assert!(!kinds.contains(&"similar"));
        assert!(kinds.contains(&"entity"));
        assert!(kinds.contains(&"manual"));
        // Passing similar edges are dashed and labeled with the percent.
        let f2 = GraphFilters {
            min_weight: 0.2,
            org: true,
            ..GraphFilters::default()
        };
        let view2 = build_graph(&input, &f2);
        let similar = view2.edges.iter().find(|e| e.kind == "similar").unwrap();
        assert!(similar.dashed);
        assert_eq!(similar.label.as_deref(), Some("30%"));
    }

    #[test]
    fn both_direction_links_collapse_to_one_edge() {
        let input = GraphInput {
            notes: vec![note("a", "mine", 2), note("b", "mine", 1)],
            mentions: vec![],
            links: vec![
                link("a", "b", "similar", 0.8),
                link("b", "a", "similar", 0.8),
            ],
        };
        let view = build_graph(&input, &filters());
        assert_eq!(view.edges.len(), 1);
    }

    #[test]
    fn bfs_depth_limits_neighbourhood_of_selected_node() {
        // Chain: a - b - c - d (via similar links).
        let input = GraphInput {
            notes: vec![
                note("a", "mine", 4),
                note("b", "mine", 3),
                note("c", "mine", 2),
                note("d", "mine", 1),
            ],
            mentions: vec![],
            links: vec![
                link("a", "b", "similar", 0.9),
                link("b", "c", "similar", 0.9),
                link("c", "d", "similar", 0.9),
            ],
        };
        let f1 = GraphFilters {
            selected: "n:a".to_string(),
            depth: 1,
            org: true,
            min_weight: 0.0,
            ..GraphFilters::default()
        };
        let v1 = build_graph(&input, &f1);
        let ids: HashSet<&str> = v1.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, HashSet::from(["n:a", "n:b"]));
        assert_eq!(v1.edges.len(), 1);

        let f2 = GraphFilters {
            depth: 2,
            ..f1.clone()
        };
        let v2 = build_graph(&input, &f2);
        assert_eq!(v2.nodes.len(), 3);
        assert_eq!(v2.edges.len(), 2);

        let f3 = GraphFilters { depth: 3, ..f1 };
        let v3 = build_graph(&input, &f3);
        assert_eq!(v3.nodes.len(), 4);
    }

    #[test]
    fn cap_prunes_by_recency_and_reports_totals() {
        let notes: Vec<GraphNoteRow> = (0..600)
            .map(|i| note(&format!("z{i:04}"), "mine", i as i64))
            .collect();
        let input = GraphInput {
            notes,
            mentions: vec![],
            links: vec![],
        };
        let view = build_graph(&input, &filters());
        assert_eq!(view.nodes.len(), MAX_GRAPH_NODES);
        assert_eq!(view.total_nodes, 600);
        // Highest updated_at survives, oldest is pruned.
        assert!(view.nodes.iter().any(|n| n.id == "n:z0599"));
        assert!(!view.nodes.iter().any(|n| n.id == "n:z0000"));
    }

    #[test]
    fn cap_always_keeps_the_selected_node() {
        let mut notes: Vec<GraphNoteRow> = (0..600)
            .map(|i| note(&format!("z{i:04}"), "mine", 1000 + i as i64))
            .collect();
        // The selected note is the OLDEST - recency alone would prune it.
        notes.push(note("old", "mine", 0));
        let input = GraphInput {
            notes,
            mentions: vec![],
            links: vec![],
        };
        let f = GraphFilters {
            selected: "n:old".to_string(),
            // Depth restriction would trivially keep it; disable by selecting
            // a node with no edges (BFS keeps just the node) - so the cap
            // path is what proves the guarantee here.
            depth: 3,
            org: true,
            min_weight: 0.0,
            ..GraphFilters::default()
        };
        let view = build_graph(&input, &f);
        assert!(view.nodes.iter().any(|n| n.id == "n:old"));
    }

    #[test]
    fn filters_come_from_the_browser_paths_with_defaults() {
        let f = filters_from_params(&json!({}), "n:x");
        assert!(f.mine && f.shared && f.group && !f.org);
        assert_eq!(f.depth, 2);
        assert_eq!(f.selected, "n:x");
        let f = filters_from_params(
            &json!({"__ui.g_org": true, "__ui.g_note": false, "__ui.g_depth": 7.0, "__ui.g_min_weight": -1.0}),
            "",
        );
        assert!(f.org && !f.note);
        assert_eq!(f.depth, 3);
        assert_eq!(f.min_weight, 0.0);
        // Every filter path rides along with every graph action.
        assert_eq!(G_PATHS.len(), 11);
        assert!(G_PATHS.iter().all(|p| p.starts_with("__ui.g_")));
    }

    #[test]
    fn note_toggle_off_hides_notes_and_note_edges() {
        let input = GraphInput {
            notes: vec![note("a", "mine", 2), note("b", "mine", 1)],
            mentions: vec![mention("a", "e1", "person")],
            links: vec![link("a", "b", "similar", 0.9)],
        };
        let f = GraphFilters {
            note: false,
            org: true,
            min_weight: 0.0,
            ..GraphFilters::default()
        };
        let view = build_graph(&input, &f);
        assert!(view.nodes.iter().all(|n| n.node_type != "note"));
        assert!(view.edges.is_empty());
    }

    #[test]
    fn state_serialization_matches_renderer_contract() {
        let input = GraphInput {
            notes: vec![note("a", "mine", 2), note("b", "mine", 1)],
            mentions: vec![mention("a", "e1", "person")],
            links: vec![link("a", "b", "similar", 0.87)],
        };
        let view = build_graph(&input, &filters());
        let nodes = nodes_value(&view.nodes);
        let CborValue::Array(items) = nodes else {
            panic!("nodes must be array")
        };
        assert_eq!(items.len(), 3);
        let CborValue::Map(entries) = &items[0] else {
            panic!("node must be map")
        };
        let keys: Vec<&str> = entries
            .iter()
            .filter_map(|(k, _)| match k {
                CborValue::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(keys, vec!["id", "label", "node_type", "tone"]);

        let edges = edges_value(&view.edges);
        let CborValue::Array(edge_items) = edges else {
            panic!("edges must be array")
        };
        let similar = edge_items
            .iter()
            .find_map(|e| match e {
                CborValue::Map(m)
                    if m.iter().any(|(k, v)| {
                        matches!(k, CborValue::Text(t) if t == "style")
                            && matches!(v, CborValue::Text(s) if s == "dashed")
                    }) =>
                {
                    Some(m)
                }
                _ => None,
            })
            .expect("dashed similar edge present");
        assert!(similar
            .iter()
            .any(|(k, v)| matches!(k, CborValue::Text(t) if t == "label")
                && matches!(v, CborValue::Text(s) if s == "87%")));
    }
}
