// ============ File: graph.rs - Visible knowledge graph and incremental columnar pages ============

use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeEdgeKind as Edge, KnowledgeGraphPage, KnowledgeLabel, KnowledgeNodeKind as Kind,
    KnowledgeViewInput,
};

use super::reader::{Document, Grants, ReadSet, Viewer};

const MAX_EDGES: usize = 250_000;
const PAGE_BUDGET: usize = 192 * 1024;
const DAY_MS: i64 = 86_400_000;

// The graph timeline and tooltips expose UTC days. Keep exact timestamps
// in the reader for search and access filtering, outside the graph stream.
fn graph_day(doc: &Document) -> i64 {
    doc.metadata
        .updated_ms
        .div_euclid(DAY_MS)
        .saturating_mul(DAY_MS)
}

#[derive(PartialEq)]
struct Inputs {
    topology: [u8; 32],
    labels: [u8; 32],
}

impl Inputs {
    /// Recompute only after the canonical document and project checks.
    /// Variable-length inputs need framing so one tag, title or link can
    /// never stand in for several. Reuse the same CBOR buffer for every row.
    fn read(
        set: &ReadSet,
        grants: &Grants,
        request: &KnowledgeViewInput,
        scope: &str,
    ) -> Result<Self> {
        let mut topology = Sha256::new();
        let mut labels = Sha256::new();
        let mut bytes = Vec::new();
        minicbor::encode(
            (scope, &request.center, request.depth, request.limit),
            &mut bytes,
        )?;
        for store in &set.stores {
            let project = store.project.as_ref().map(|p| (&p.project_id, &p.name));
            minicbor::encode(
                (
                    &store.key,
                    &store.graph_source,
                    store.dimension.is_some(),
                    project,
                ),
                &mut bytes,
            )?;
        }
        topology.update(&bytes);
        for (id, doc) in &set.documents {
            let m = &doc.metadata;
            let project = m
                .project
                .as_ref()
                .map(|p| (&p.subject_id, grants.projects.get(&p.subject_id)));
            let extracted = doc.graph_seq.map(|seq| (doc.class, seq));
            bytes.clear();
            minicbor::encode(
                (
                    id,
                    doc.shared,
                    &doc.owner,
                    set.authors.get(&doc.owner),
                    &m.title_norm,
                    &m.tags,
                    &m.aliases,
                    &m.targets,
                    &m.links,
                    project,
                    extracted,
                ),
                &mut bytes,
            )?;
            topology.update(&bytes);
            bytes.clear();
            minicbor::encode((&doc.title, &m.folder, graph_day(doc)), &mut bytes)?;
            labels.update(&bytes);
        }
        Ok(Self {
            topology: topology.finalize().into(),
            labels: labels.finalize().into(),
        })
    }
}

#[derive(Clone, PartialEq)]
struct Node {
    kind: Kind,
    group: u16,
    weight: f32,
    label: KnowledgeLabel,
}

#[derive(Default)]
struct Network {
    nodes: BTreeMap<String, Node>,
    links: BTreeMap<(String, String, u16), u8>,
}

impl Network {
    fn node(&mut self, key: &str, kind: Kind, title: &str, group: u16) -> &mut KnowledgeLabel {
        &mut self
            .nodes
            .entry(key.into())
            .or_insert_with(|| Node {
                kind,
                group,
                weight: 1.0,
                label: KnowledgeLabel {
                    stable_key: hex::encode(&Sha256::digest(key.as_bytes())[..16]),
                    label: title.chars().take(512).collect(),
                    doc_id: None,
                    tags: vec![],
                    folder: None,
                    owner: None,
                    project: None,
                    project_id: None,
                    date: None,
                },
            })
            .label
    }

    fn link(&mut self, a: &str, b: &str, kind: Edge, weight: u8) {
        if a == b || self.links.len() >= MAX_EDGES {
            return;
        }
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        self.links
            .entry((a.into(), b.into(), kind.number()))
            .and_modify(|n| *n = (*n).max(weight))
            .or_insert(weight);
    }

    fn load(set: &ReadSet, grants: &Grants, request: &KnowledgeViewInput) -> Result<Self> {
        let mut graph = Self::default();
        // A newly created center can precede its index row. Missing or
        // withdrawn centers expose the same empty, still subscribed view.
        if request
            .center
            .as_ref()
            .is_some_and(|id| !set.documents.contains_key(id))
        {
            return Ok(graph);
        }
        for (id, doc) in &set.documents {
            let key = format!("n:{id}");
            let label = graph.node(&key, Kind::Note, &doc.title, if doc.shared { 2 } else { 1 });
            label.doc_id = Some(id.clone());
            label.tags = doc.metadata.tags.clone();
            label.folder = doc.metadata.folder.clone();
            label.date = Some(graph_day(doc));
            label.owner = set.authors.get(&doc.owner).cloned();
            if let Some(project) = &doc.metadata.project {
                if let Some(name) = grants.projects.get(&project.subject_id) {
                    label.project = Some(name.clone());
                }
            }
        }
        for (src, dst) in set.links() {
            graph.link(
                &format!("n:{src}"),
                &format!("n:{dst}"),
                Edge::WikiLink,
                100,
            );
        }
        for (id, doc) in &set.documents {
            let key = format!("n:{id}");
            for tag in &doc.metadata.tags {
                let t = format!("t:{tag}");
                graph.node(&t, Kind::Tag, tag, 3);
                graph.link(&key, &t, Edge::Mention, 75);
            }
            if let Some(name) = set.authors.get(&doc.owner) {
                let owner = format!("u:{}", doc.owner);
                graph.node(&owner, Kind::Person, name, 4);
                graph.link(&key, &owner, Edge::Mention, 25);
            }
            if let Some(project) = &doc.metadata.project {
                if let Some(name) = grants.projects.get(&project.subject_id) {
                    let p = format!("p:{}", project.subject_id);
                    graph.node(&p, Kind::Project, name, 5).project_id =
                        Some(project.subject_id.clone());
                    graph.link(&key, &p, Edge::ProjectLink, 90);
                }
            }
        }
        for store in &set.stores {
            let project = store.project.as_ref().map(|p| {
                let key = format!("p:{}", p.project_id);
                graph.node(&key, Kind::Project, &p.name, 5).project_id = Some(p.project_id.clone());
                key
            });
            if store.dimension.is_none() {
                continue;
            }
            let mut stmt = store.conn.prepare(
                "SELECT p.doc_id,e.entity_id,e.display_name,count(*) FROM tg_passage_entities pe
                 JOIN tg_passages p USING(passage_id) JOIN tg_entities e USING(entity_id)
                 GROUP BY p.doc_id,e.entity_id ORDER BY p.doc_id,e.entity_id LIMIT 250000",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if graph.links.len() >= MAX_EDGES {
                    break;
                }
                let doc: String = row.get(0)?;
                let entity = format!("e:{}", row.get::<_, String>(1)?);
                let name: String = row.get(2)?;
                let count: i64 = row.get(3)?;
                graph.node(&entity, Kind::Entity, &name, 6);
                if let Some(key) = &project {
                    graph.link(key, &entity, Edge::Bridge, 60);
                } else {
                    graph.link(
                        &format!("n:{doc}"),
                        &entity,
                        Edge::Mention,
                        (50 + count).min(100) as u8,
                    );
                }
            }
            for pair in crate::services::tentagraf::entity_pair_weights(&store.conn)? {
                if graph.links.len() >= MAX_EDGES {
                    break;
                }
                let a = format!("e:{}", pair.a);
                let b = format!("e:{}", pair.b);
                if graph.nodes.contains_key(&a) && graph.nodes.contains_key(&b) {
                    let edge = if pair.fact_count > 0 {
                        Edge::Relation
                    } else {
                        Edge::Similarity
                    };
                    graph.link(&a, &b, edge, (pair.weight * 100.).clamp(1., 100.) as u8);
                }
            }
        }
        graph.retain(request);
        Ok(graph)
    }

    fn retain(&mut self, request: &KnowledgeViewInput) {
        let limit = (request.limit as usize).min(50_000);
        if let Some(doc) = &request.center {
            let key = format!("n:{doc}");
            let mut keep = BTreeSet::from([key]);
            for _ in 0..request.depth {
                let mut next = BTreeSet::new();
                for (a, b, _) in self.links.keys() {
                    if keep.contains(a) && !keep.contains(b) {
                        next.insert(b.clone());
                    }
                    if keep.contains(b) && !keep.contains(a) {
                        next.insert(a.clone());
                    }
                }
                if next.is_empty() {
                    break;
                }
                keep.extend(next.into_iter().take(limit.saturating_sub(keep.len())));
                if keep.len() >= limit {
                    break;
                }
            }
            self.nodes.retain(|key, _| keep.contains(key));
        } else if self.nodes.len() > limit {
            // Reserve room for documents before derived layers.
            let keep: HashSet<_> = self
                .nodes
                .keys()
                .filter(|k| k.starts_with("n:"))
                .chain(self.nodes.keys().filter(|k| !k.starts_with("n:")))
                .take(limit)
                .cloned()
                .collect();
            self.nodes.retain(|key, _| keep.contains(key));
        }
        self.links
            .retain(|(a, b, _), _| self.nodes.contains_key(a) && self.nodes.contains_key(b));
        for (a, b, _) in self.links.keys() {
            for id in [a, b] {
                if let Some(node) = self.nodes.get_mut(id) {
                    node.weight += 1.0;
                }
            }
        }
    }
}

struct Pages {
    pending: KnowledgeGraphPage,
    pages: Vec<KnowledgeGraphPage>,
    cost: usize,
    center_id: Option<u32>,
}

impl Pages {
    fn new(scope: String) -> Self {
        Self {
            pending: KnowledgeGraphPage {
                start: true,
                scope,
                depth: 1,
                ..Default::default()
            },
            pages: Vec::new(),
            cost: 0,
            center_id: None,
        }
    }

    fn reserve(&mut self, extra: usize) -> &mut KnowledgeGraphPage {
        if self.cost + extra > PAGE_BUDGET {
            self.pages.push(std::mem::take(&mut self.pending));
            self.cost = 0;
        }
        self.cost += extra;
        &mut self.pending
    }

    fn node(&mut self, id: u32, node: &Node) -> Result<()> {
        let cost = minicbor::to_vec(&node.label)?.len() + 24;
        ensure!(cost <= PAGE_BUDGET, "graph label exceeds page limit");
        let page = self.reserve(cost);
        page.nodes.push(id);
        page.types.push(node.kind);
        page.weights.push(node.weight);
        page.groups.push(node.group);
        page.labels.push(node.label.clone());
        Ok(())
    }

    fn finish(mut self, first: bool) -> Vec<KnowledgeGraphPage> {
        if first || self.cost > 0 {
            self.pending.done = true;
            self.pages.push(self.pending);
            self.pages[0].center_id = self.center_id;
        }
        self.pages
    }
}

/// A view never reuses a removed number. Late clicks and layout messages
/// cannot be interpreted as referring to a different document.
#[derive(Default)]
pub(super) struct Graph {
    nodes: HashMap<String, (u32, Node)>,
    edges: HashMap<(u32, u32, u16), (u32, u8)>,
    next_node: u32,
    next_edge: u32,
    inputs: Option<Inputs>,
}

impl Graph {
    pub fn withdraw(&mut self, viewer: &Viewer) -> Result<Vec<KnowledgeGraphPage>> {
        let mut pages = Pages::new(viewer.key());
        self.diff(Network::default(), None, &mut pages)?;
        self.inputs = None;
        Ok(pages.finish(false))
    }

    pub fn update(
        &mut self,
        set: &ReadSet,
        viewer: &Viewer,
        grants: &Grants,
        request: &KnowledgeViewInput,
    ) -> Result<Vec<KnowledgeGraphPage>> {
        let scope = viewer.key();
        let inputs = Inputs::read(set, grants, request, &scope)?;
        if self.inputs.as_ref() == Some(&inputs) {
            return Ok(Vec::new());
        }
        let mut pages = Pages::new(scope);
        pages.pending.depth = request.depth;
        let center = request.center.as_deref();
        if self
            .inputs
            .as_ref()
            .is_some_and(|old| old.topology == inputs.topology)
        {
            self.labels(set, center, &mut pages)?;
        } else {
            self.diff(Network::load(set, grants, request)?, center, &mut pages)?;
        }
        let first = self.inputs.replace(inputs).is_none();
        Ok(pages.finish(first))
    }

    fn labels(&mut self, set: &ReadSet, center: Option<&str>, pages: &mut Pages) -> Result<()> {
        for (id, node) in self.nodes.values_mut() {
            let Some(doc_id) = node.label.doc_id.as_deref() else {
                continue;
            };
            if center == Some(doc_id) {
                pages.center_id = Some(*id);
            }
            let doc = set
                .documents
                .get(doc_id)
                .ok_or_else(|| anyhow::anyhow!("graph document unavailable"))?;
            let date = Some(graph_day(doc));
            let same_title = doc.title == node.label.label
                || doc.title.chars().take(512).eq(node.label.label.chars());
            if same_title && node.label.folder == doc.metadata.folder && node.label.date == date {
                continue;
            }
            if !same_title {
                node.label.label = doc.title.chars().take(512).collect();
            }
            node.label.folder.clone_from(&doc.metadata.folder);
            node.label.date = date;
            pages.node(*id, node)?;
        }
        Ok(())
    }

    fn diff(&mut self, network: Network, center: Option<&str>, pages: &mut Pages) -> Result<()> {
        let mut nodes = HashMap::with_capacity(network.nodes.len());
        for (key, node) in network.nodes {
            let previous = self.nodes.remove(&key);
            let id = if let Some((id, _)) = previous {
                id
            } else {
                self.next_node = self
                    .next_node
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("graph id overflow"))?;
                self.next_node
            };
            if center.is_some() && node.label.doc_id.as_deref() == center {
                pages.center_id = Some(id);
            }
            if previous.as_ref().is_none_or(|(_, old)| *old != node) {
                pages.node(id, &node)?;
            }
            nodes.insert(key, (id, node));
        }
        for (_, (id, _)) in self.nodes.drain() {
            pages.reserve(5).remove_nodes.push(id);
        }
        let mut edges = HashMap::with_capacity(network.links.len());
        for ((a, b, kind), strength) in network.links {
            let (src, dst) = (nodes[&a].0, nodes[&b].0);
            let key = (src, dst, kind);
            let previous = self.edges.remove(&key);
            let id = if let Some((id, _)) = previous {
                id
            } else {
                self.next_edge = self
                    .next_edge
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("graph id overflow"))?;
                self.next_edge
            };
            if previous.is_none_or(|(_, old)| old != strength) {
                let page = pages.reserve(20);
                page.edges.push(id);
                page.sources.push(src);
                page.targets.push(dst);
                page.kinds.push(
                    Edge::from_number(kind).ok_or_else(|| anyhow::anyhow!("invalid graph edge"))?,
                );
                page.strengths.push(strength);
            }
            edges.insert(key, (id, strength));
        }
        for (_, (id, _)) in self.edges.drain() {
            pages.reserve(5).remove_edges.push(id);
        }
        self.nodes = nodes;
        self.edges = edges;
        Ok(())
    }
}
