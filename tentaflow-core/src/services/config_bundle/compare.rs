// ===== File: services/config_bundle/compare.rs - what an import would change, for a person to read =====
//
// Compares two settings documents and names the differences the way their
// author sees them: a block of a flow, a route of a bridge, a setting.

use serde_json::{Map, Value};

/// A value longer than this is cut: the reader recognizes it, not reads it whole.
const LONGEST: usize = 200;

/// One difference. No `before`: it is not there now; no `after`: the import
/// takes it away. Both empty: it differs, but not in a way to be shown side by
/// side. An empty `field` means the whole part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    /// Name of the block, route or field the setting belongs to; empty = the
    /// thing itself.
    pub part: String,
    /// Kind of the part when it has one (the type of a block).
    pub kind: String,
    pub field: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// The part a setting belongs to while a document is walked.
#[derive(Clone, Default)]
struct Part {
    name: String,
    kind: String,
}

pub fn values(before: &Value, after: &Value) -> Vec<Change> {
    let mut out = Vec::new();
    walk(&Part::default(), "", before, after, &mut out);
    out
}

/// Differences between two flow documents. Where the blocks stand on the
/// drawing is no difference; it says so by an empty list.
pub fn flows(before: &str, after: &str) -> Vec<Change> {
    let read = |text: &str| {
        let mut flow: Value = serde_json::from_str(text).unwrap_or_default();
        let nodes = flow.get_mut("nodes").and_then(Value::as_array_mut);
        for node in nodes.into_iter().flatten().filter_map(Value::as_object_mut) {
            node.remove("position");
        }
        let edges = flow.as_object_mut().and_then(|flow| flow.remove("edges"));
        (flow, connections(edges.unwrap_or_default()))
    };
    let ((before, before_edges), (after, after_edges)) = (read(before), read(after));
    let mut out = values(&before, &after);
    if before_edges != after_edges {
        // The same number twice would look like no difference at all.
        let count = |edges: &[Value], other: &[Value]| match edges.len() == other.len() {
            true => String::new(),
            false => edges.len().to_string(),
        };
        out.push(Change {
            field: "edges".to_string(),
            before: Some(count(&before_edges, &after_edges)),
            after: Some(count(&after_edges, &before_edges)),
            ..Change::default()
        });
    }
    out
}

/// The connections without their ids, which every drawing makes up anew.
fn connections(edges: Value) -> Vec<Value> {
    let Value::Array(mut edges) = edges else {
        return Vec::new();
    };
    for edge in edges.iter_mut().filter_map(Value::as_object_mut) {
        edge.remove("id");
    }
    edges.sort_by_key(Value::to_string);
    edges
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

fn text(value: &Value) -> Option<String> {
    let whole = match value {
        value if is_empty(value) => return None,
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    Some(match whole.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &whole[..end]),
        None => whole,
    })
}

fn walk(part: &Part, field: &str, before: &Value, after: &Value, out: &mut Vec<Change>) {
    if before == after || (is_empty(before) && is_empty(after)) {
        return;
    }
    let (none, empty) = (Value::Null, Map::new());
    if let Some((old, new)) = both(before, after, Value::as_object) {
        let (old, new) = (old.unwrap_or(&empty), new.unwrap_or(&empty));
        for key in old
            .keys()
            .chain(new.keys().filter(|key| !old.contains_key(*key)))
        {
            let field = match (field, key.as_str()) {
                // What a block does is kept one level down; a reader sees the
                // block and its setting.
                ("", _) | ("config", _) => key.clone(),
                (field, key) => format!("{field}.{key}"),
            };
            let (old, new) = (old.get(key).unwrap_or(&none), new.get(key).unwrap_or(&none));
            walk(part, &field, old, new, out);
        }
        return;
    }
    if let Some((old, new)) = both(before, after, named) {
        let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
        let missing =
            |id: &str, side: &[(String, &Value)]| !side.iter().any(|(held, _)| held == id);
        for (id, item) in &old {
            match new.iter().find(|(held, _)| held == id) {
                Some((_, changed)) => walk(&part_of(changed), "", item, changed, out),
                None => out.push(whole(part_of(item), true)),
            }
        }
        for (_, item) in new.iter().filter(|(id, _)| missing(id, &old)) {
            out.push(whole(part_of(item), false));
        }
        return;
    }
    let (mut old, mut new) = (text(before), text(after));
    if old == new {
        // They differ after the cut; two equal texts would look like a mistake.
        (old, new) = (Some(String::new()), Some(String::new()));
    }
    out.push(Change {
        part: part.name.clone(),
        kind: part.kind.clone(),
        field: field.to_string(),
        before: old,
        after: new,
    });
}

/// Both sides in the same shape, where one of them may be missing.
fn both<'a, T>(
    before: &'a Value,
    after: &'a Value,
    shape: impl Fn(&'a Value) -> Option<T>,
) -> Option<(Option<T>, Option<T>)> {
    let (old, new) = (shape(before), shape(after));
    let fits = |side: &Option<T>, value: &Value| side.is_some() || value.is_null();
    ((old.is_some() || new.is_some()) && fits(&old, before) && fits(&new, after))
        .then_some((old, new))
}

/// The items of a list by the id each of them carries.
fn named(value: &Value) -> Option<Vec<(String, &Value)>> {
    let items = value.as_array()?;
    items
        .iter()
        .map(|item| {
            let id = ["id", "route_id", "name"]
                .iter()
                .find_map(|key| item.get(key));
            Some((id?.as_str()?.to_string(), item))
        })
        .collect()
}

fn part_of(item: &Value) -> Part {
    let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
    let name = ["label", "name", "topic"]
        .into_iter()
        .map(text)
        .find(|name| !name.is_empty());
    // A variable of a flow has a type as well, but it is no block and no id.
    let kind = item.get("id").map_or("", |_| text("type"));
    Part {
        name: name.unwrap_or_default().to_string(),
        kind: kind.to_string(),
    }
}

fn whole(part: Part, removed: bool) -> Change {
    let there = Some(String::new());
    Change {
        part: part.name,
        kind: part.kind,
        field: String::new(),
        before: there.clone().filter(|_| removed),
        after: there.filter(|_| !removed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn change(
        part: &str,
        kind: &str,
        field: &str,
        before: Option<&str>,
        after: Option<&str>,
    ) -> Change {
        Change {
            part: part.into(),
            kind: kind.into(),
            field: field.into(),
            before: before.map(Into::into),
            after: after.map(Into::into),
        }
    }

    #[test]
    fn a_changed_flow_names_its_blocks_and_settings_but_not_the_drawing() {
        let before = json!({
            "nodes": [
                { "id": "a", "type": "condition", "label": "Czy pilny?", "position": { "x": 0, "y": 0 },
                  "config": { "value": "nie", "mode": "all" } },
                { "id": "b", "type": "output", "position": { "x": 9, "y": 0 }, "config": {} },
            ],
            "edges": [{ "id": "e1", "from_node": "a", "to_node": "b" }],
        });
        let after = json!({
            "nodes": [
                { "id": "a", "type": "condition", "label": "Czy pilny?", "position": { "x": 500, "y": 3 },
                  "config": { "value": "tak", "mode": "all" } },
                { "id": "c", "type": "http_request", "label": "Powiadom lekarza", "config": { "url": "x" } },
            ],
            "edges": [{ "id": "other", "from_node": "a", "to_node": "b" }],
        });
        assert_eq!(
            flows(&before.to_string(), &after.to_string()),
            [
                change("Czy pilny?", "condition", "value", Some("nie"), Some("tak")),
                change("", "output", "", Some(""), None),
                change("Powiadom lekarza", "http_request", "", None, Some("")),
            ]
        );
        let moved = before.to_string().replace("\"x\":9", "\"x\":90");
        assert!(moved != before.to_string() && flows(&before.to_string(), &moved).is_empty());
    }

    #[test]
    fn settings_are_named_by_their_path_and_long_values_are_cut() {
        let before = json!({ "endpoint": { "hosts": "a:1" }, "description": "", "limits": null });
        let after = json!({
            "endpoint": { "hosts": "b:1", "note": "ż".repeat(300) },
            "limits": { "rate": 5 },
        });
        let found = values(&before, &after);
        let cut = format!("{}…", "ż".repeat(LONGEST));
        assert_eq!(
            found,
            [
                change("", "", "endpoint.hosts", Some("a:1"), Some("b:1")),
                change("", "", "endpoint.note", None, Some(&cut)),
                change("", "", "limits.rate", None, Some("5")),
            ]
        );
    }
}
