// =============================================================================
// File: flow_runtime/tests/parser_tests.rs - schema + cycle detection coverage
// =============================================================================

use crate::flow_runtime::parser::{compile, parse_flow_definition};
use crate::flow_runtime::types::FlowCompileError;

#[test]
fn reject_cycle_3_nodes() {
    let json = r#"{
        "schema_version": 1,
        "id": "x",
        "operators": [
            { "id": "a", "type": "Source",    "params": {} },
            { "id": "b", "type": "Threshold", "params": {} },
            { "id": "c", "type": "Sink",      "params": {} }
        ],
        "edges": [
            { "from": "a", "to": "b" },
            { "from": "b", "to": "c" },
            { "from": "c", "to": "a" }
        ]
    }"#;
    let def = parse_flow_definition(json).expect("parse");
    match compile(def) {
        Err(FlowCompileError::Cycle { involved }) => {
            assert!(
                involved.contains(&"a".to_string())
                    && involved.contains(&"b".to_string())
                    && involved.contains(&"c".to_string()),
                "cycle should mention a, b, c - got {involved:?}"
            );
        }
        other => panic!("expected Cycle, got {other:?}"),
    }
}
