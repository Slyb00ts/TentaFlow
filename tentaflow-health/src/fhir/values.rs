// ===== File: fhir/values.rs - values of a resource for a program that goes on with them =====

use serde_json::{Number, Value};

use super::fhirpath::{Expression, Item, NoAnswer};
use super::node::Node;
use super::{from_json, Reading};

impl Reading {
    /// Everything an expression finds in the document.
    ///
    /// A resource is a document of its own, so it can go to whatever takes documents; an
    /// element made of others is an object. A number loses the zeros at its end: who needs
    /// them reads the document, or `toString()` of the value.
    pub fn values(&self, expression: &Expression) -> Result<Vec<Value>, NoAnswer> {
        let found = expression.select(&self.root, &self.root)?;
        Ok(found.iter().map(value).collect())
    }
}

fn value(item: &Item) -> Value {
    match item {
        Item::Node(node) if !node.is_primitive() => whole(node),
        // Only an extension says why the value is missing.
        Item::Node(node) if node.value().is_none() => Value::Null,
        item => plain(item),
    }
}

fn whole(node: &Node) -> Value {
    if node.is_a_resource() {
        return node.to_json().into();
    }
    let mut text = String::new();
    from_json::write(node, &mut text);
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

fn plain(item: &Item) -> Value {
    let text = item.text().unwrap_or_default();
    let is_a_number = match item {
        Item::Node(node) => node.is_a_number(),
        Item::Integer(_) | Item::Decimal(_) => true,
        _ => false,
    };
    let is_a_bool = match item {
        Item::Node(node) => node.kind() == "boolean",
        Item::Bool(_) => true,
        _ => false,
    };
    if is_a_number {
        if let Ok(number) = serde_json::from_str::<Number>(&text) {
            return number.into();
        }
    }
    match &*text {
        "true" if is_a_bool => true.into(),
        "false" if is_a_bool => false.into(),
        text => text.into(),
    }
}
