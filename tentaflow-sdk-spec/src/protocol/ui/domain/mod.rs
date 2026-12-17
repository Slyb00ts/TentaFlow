// =============================================================================
// File: protocol/ui/domain/mod.rs - §9 Domain-specific components
// Typed so far: RelationGraph (graph). The other §9 tags have no browser
// renderer and stay outside the schema until one ships.
// =============================================================================

pub mod graph;

pub use graph::RelationGraph;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::bind::{PathSegment, StatePath};
    use crate::protocol::ui::component::{Component, FieldMap};
    use crate::protocol::ui::tokens::GraphLayout;
    use crate::protocol::value::Value;

    fn p(s: &str) -> StatePath {
        StatePath {
            segments: vec![PathSegment::Key(s.into())],
        }
    }

    fn graph(selected: Option<StatePath>) -> RelationGraph {
        RelationGraph {
            nodes_path: p("nodes"),
            edges_path: p("edges"),
            layout: GraphLayout::ForceDirected,
            interactive: true,
            max_nodes: 500,
            selected_path: selected,
        }
    }

    #[test]
    fn relation_graph_wire_keys_match_the_renderer() {
        let c = graph(Some(p("selected"))).into_component("g").unwrap();
        let keys: Vec<u8> = c.fields.0.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(
            c.fields.0[2].1,
            Value::U64(GraphLayout::ForceDirected.number().into())
        );
        assert_eq!(c.fields.0[4].1, Value::U64(500));
        let without = graph(None).into_component("g").unwrap();
        assert_eq!(without.fields.0.len(), 5, "absent selected_path is omitted");
    }

    #[test]
    fn relation_graph_rejects_unknown_key_and_wrong_tag() {
        let mut c = graph(None).into_component("g").unwrap();
        c.fields.0.push((6, Value::Bool(true)));
        assert!(RelationGraph::try_from_component(&c).is_err());
        let bogus = Component {
            tag: 0x0702,
            id: "x".into(),
            fields: FieldMap::default(),
            handlers: None,
            bind: None,
            a11y: None,
            visibility: None,
            test_id: None,
        };
        assert!(RelationGraph::try_from_component(&bogus).is_err());
    }
}
