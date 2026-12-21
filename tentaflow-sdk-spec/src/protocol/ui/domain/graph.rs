// =============================================================================
// File: protocol/ui/domain/graph.rs - Graph and Core knowledge views (catalog §9)
// =============================================================================

use super::super::super::value::Value;
use super::super::bind::StatePath;
use super::super::component::Component;
use super::super::tokens::GraphLayout;
use super::super::typed_field::{
    decode_from_value, encode_to_value, ensure_no_duplicate_keys, ensure_tag, missing_field,
    unknown_field, IntoComponentError,
};
use super::component;

/// Force-directed relation graph (catalog §9 0x0703). Nodes and edges are
/// live state (`Array<GraphNode>` / `Array<GraphEdge>` shapes), so the
/// browser keeps its layout across patches instead of re-rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct RelationGraph {
    pub nodes_path: StatePath,
    pub edges_path: StatePath,
    pub layout: GraphLayout,
    pub interactive: bool,
    /// Rendering cap; the addon prunes its graph to it.
    pub max_nodes: u32,
    /// Bound id of the selected node, so the addon can drive or clear the
    /// highlight without re-rendering the canvas.
    pub selected_path: Option<StatePath>,
    /// Local search, layer filters, navigation and accessible list controls.
    pub controls: Option<bool>,
}

impl RelationGraph {
    pub const TAG: u16 = 0x0703;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(7);
        e.push((0, encode_to_value(&self.nodes_path)?));
        e.push((1, encode_to_value(&self.edges_path)?));
        e.push((2, encode_to_value(&self.layout)?));
        e.push((3, encode_to_value(&self.interactive)?));
        e.push((4, encode_to_value(&self.max_nodes)?));
        if let Some(v) = &self.selected_path {
            e.push((5, encode_to_value(v)?));
        }
        if let Some(v) = &self.controls {
            e.push((6, encode_to_value(v)?));
        }
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "RelationGraph")?;
        ensure_no_duplicate_keys("RelationGraph", &c.fields.0)?;
        let mut nodes_path = None;
        let mut edges_path = None;
        let mut layout = None;
        let mut interactive = None;
        let mut max_nodes = None;
        let mut selected_path = None;
        let mut controls = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => nodes_path = Some(decode_from_value(v)?),
                1 => edges_path = Some(decode_from_value(v)?),
                2 => layout = Some(decode_from_value(v)?),
                3 => interactive = Some(decode_from_value(v)?),
                4 => max_nodes = Some(decode_from_value(v)?),
                5 => selected_path = Some(decode_from_value(v)?),
                6 => controls = Some(decode_from_value(v)?),
                other => return Err(unknown_field("RelationGraph", *other)),
            }
        }
        Ok(RelationGraph {
            nodes_path: nodes_path.ok_or_else(|| missing_field("RelationGraph", "nodes_path"))?,
            edges_path: edges_path.ok_or_else(|| missing_field("RelationGraph", "edges_path"))?,
            layout: layout.ok_or_else(|| missing_field("RelationGraph", "layout"))?,
            interactive: interactive
                .ok_or_else(|| missing_field("RelationGraph", "interactive"))?,
            max_nodes: max_nodes.ok_or_else(|| missing_field("RelationGraph", "max_nodes"))?,
            selected_path,
            controls,
        })
    }
}

/// View of a Core-issued knowledge handle. Only the handle belongs to the
/// addon state. Project sources, answer text and graph data stay in the host.
#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeView {
    pub handle_path: StatePath,
    pub controls: bool,
}

impl KnowledgeView {
    pub const TAG: u16 = 0x070B;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let fields = vec![
            (0, encode_to_value(&self.handle_path)?),
            (1, encode_to_value(&self.controls)?),
        ];
        Ok(component(Self::TAG, id, fields))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "KnowledgeView")?;
        ensure_no_duplicate_keys("KnowledgeView", &c.fields.0)?;
        let mut handle_path = None;
        let mut controls = None;
        for (key, value) in &c.fields.0 {
            match key {
                0 => handle_path = Some(decode_from_value(value)?),
                1 => controls = Some(decode_from_value(value)?),
                other => return Err(unknown_field("KnowledgeView", *other)),
            }
        }
        Ok(Self {
            handle_path: handle_path
                .ok_or_else(|| missing_field("KnowledgeView", "handle_path"))?,
            controls: controls.ok_or_else(|| missing_field("KnowledgeView", "controls"))?,
        })
    }
}
