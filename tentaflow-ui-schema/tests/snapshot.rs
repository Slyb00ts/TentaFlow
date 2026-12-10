// === File: tentaflow-ui-schema/tests/snapshot.rs - JSON snapshot infrastructure for typed panels ===
//
// Backs the P1.b-d migration `json!()` -> typed structs by asserting the
// typed serialization of common UI primitives matches a hand-written JSON
// baseline. Field absence (None Options, empty Vecs) is part of the
// contract, not noise - these snapshots fail if `skip_serializing_if`
// stops emitting the same shape the frontend already consumes.

use serde::Serialize;
use serde_json::Value;

use tentaflow_ui_schema::legacy::LegacyComponent;
use tentaflow_ui_schema::{PanelTree, UiComponent};

/// Compare a typed value's serialization to a hand-written JSON baseline.
/// Whitespace and key order are ignored - `serde_json::Value` equality is
/// structural.
pub fn assert_json_equivalent<T: Serialize>(
    typed_struct: &T,
    expected_json: &str,
) -> Result<(), String> {
    let actual_value: Value = serde_json::to_value(typed_struct)
        .map_err(|e| format!("typed struct serialize failed: {e}"))?;
    let expected_value: Value = serde_json::from_str(expected_json)
        .map_err(|e| format!("expected JSON parse failed: {e}"))?;

    if actual_value != expected_value {
        let actual_pretty = serde_json::to_string_pretty(&actual_value).unwrap_or_default();
        let expected_pretty = serde_json::to_string_pretty(&expected_value).unwrap_or_default();
        return Err(format!(
            "JSON output differs!\n\n=== Expected ===\n{expected_pretty}\n\n=== Actual ===\n{actual_pretty}"
        ));
    }
    Ok(())
}

#[test]
fn snapshot_panel_tree_with_navigation() {
    use tentaflow_ui_schema::container::{
        Breadcrumb, BreadcrumbItem, SidebarItem, SidebarSection,
    };
    use tentaflow_ui_schema::theme::IconName;
    use tentaflow_ui_schema::NavigationSpec;

    let tree = PanelTree {
        root: vec![UiComponent::Legacy(LegacyComponent::Text {
            content: "Welcome".to_string(),
            style: None,
        })],
        overlays: vec![],
        navigation: Some(NavigationSpec {
            breadcrumb: Some(Breadcrumb {
                items: vec![BreadcrumbItem {
                    label: "Home".to_string(),
                    panel_id: Some("dashboard".to_string()),
                }],
            }),
            current_panel: "dashboard".to_string(),
            sidebar: Some(vec![SidebarSection {
                heading: None,
                items: vec![SidebarItem {
                    id: "home".to_string(),
                    label: "Home".to_string(),
                    icon: Some(IconName::Home),
                    badge: None,
                    panel_id: Some("dashboard".to_string()),
                }],
            }]),
        }),
    };
    let expected = r#"{
        "root": [
            { "type": "text", "content": "Welcome" }
        ],
        "navigation": {
            "breadcrumb": {
                "items": [
                    { "label": "Home", "panel_id": "dashboard" }
                ]
            },
            "current_panel": "dashboard",
            "sidebar": [
                {
                    "items": [
                        {
                            "id": "home",
                            "label": "Home",
                            "icon": "home",
                            "panel_id": "dashboard"
                        }
                    ]
                }
            ]
        }
    }"#;
    assert_json_equivalent(&tree, expected).expect("panel_tree snapshot");
}
