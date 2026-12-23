// =============================================================================
// File: protocol/ui/domain/mod.rs - §9 Domain-specific components
// Domain tags enter the schema with their browser renderer.
// =============================================================================

use super::super::value::Value;
use super::component::{Component, FieldMap};

pub mod graph;
pub mod records;
pub mod share;

pub use graph::{KnowledgeView, RelationGraph};
pub use records::ProcessRecords;
pub use share::ShareDialog;

#[inline]
fn component(tag: u16, id: impl Into<String>, fields: Vec<(u8, Value)>) -> Component {
    Component {
        tag,
        id: id.into(),
        fields: FieldMap(fields),
        handlers: None,
        bind: None,
        a11y: None,
        visibility: None,
        test_id: None,
    }
}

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
            controls: None,
        }
    }

    #[test]
    fn share_dialog_keeps_suggestions_and_progress_on_their_own_paths() {
        let dialog = ShareDialog {
            dialog_path: p("active"),
            suggestions_path: p("matches"),
            progress_path: p("progress"),
        };
        let mut c = dialog.clone().into_component("share").unwrap();
        assert_eq!(c.tag, 0x070C);
        assert_eq!(ShareDialog::try_from_component(&c).unwrap(), dialog);
        c.fields.0[2].0 = 1;
        assert!(ShareDialog::try_from_component(&c).is_err());
    }

    #[test]
    fn knowledge_view_only_encodes_the_handle_path_and_display_mode() {
        let view = KnowledgeView {
            handle_path: p("active_view"),
            controls: true,
        };
        let mut c = view.clone().into_component("knowledge").unwrap();
        assert_eq!(c.tag, 0x070B);
        assert_eq!(c.fields.0[0].0, 0);
        assert_eq!(c.fields.0[1], (1, Value::Bool(true)));
        assert_eq!(KnowledgeView::try_from_component(&c).unwrap(), view);
        c.fields.0.push((2, Value::Bool(false)));
        assert!(KnowledgeView::try_from_component(&c).is_err());
    }

    #[test]
    fn relation_graph_wire_keys_match_the_renderer() {
        let mut enabled = graph(Some(p("selected")));
        enabled.controls = Some(true);
        let c = enabled.clone().into_component("g").unwrap();
        let keys: Vec<u8> = c.fields.0.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, vec![0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(RelationGraph::try_from_component(&c).unwrap(), enabled);
        assert_eq!(
            c.fields.0[2].1,
            Value::U64(GraphLayout::ForceDirected.number().into())
        );
        assert_eq!(c.fields.0[4].1, Value::U64(500));
        let without = graph(None).into_component("g").unwrap();
        assert_eq!(
            without.fields.0.len(),
            5,
            "absent optional fields are omitted"
        );
    }

    #[test]
    fn relation_graph_rejects_unknown_key_and_wrong_tag() {
        let mut c = graph(None).into_component("g").unwrap();
        c.fields.0.push((7, Value::Bool(true)));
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
