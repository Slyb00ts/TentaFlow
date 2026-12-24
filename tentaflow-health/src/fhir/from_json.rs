// ===== File: fhir/from_json.rs - a resource from JSON and back =====

use super::definitions::{Definitions, Structure};
use super::json::{self, Json};
use super::node::{Builder, Fit, Node};
use super::problem::{Problem, Rule, Trail};

const KIND: &str = "resourceType";

pub(super) fn read(text: &str) -> Result<(Node, Vec<Problem>), Problem> {
    let Json::Object(entries) = json::read(text)? else {
        return Err(Problem::new("", Rule::NotAResource));
    };
    let kind = resource_kind(&entries).ok_or_else(|| Problem::new("", Rule::NotAResource))?;
    let mut builder = Builder::new();
    let mut node = Node::resource(kind);
    fill(&mut builder, &mut node, entries, &Trail::start(&kind.name));
    Ok((node, builder.problems))
}

fn resource_kind(entries: &[(Box<str>, Json)]) -> Option<&'static Structure> {
    entries.iter().find_map(|(name, value)| match value {
        Json::Text(kind) if &**name == KIND => Definitions::r4().resource(kind),
        _ => None,
    })
}

/// A value and, under the same name with a `_`, its id and extensions.
#[derive(Default)]
struct Pair {
    value: Option<Json>,
    more: Option<Json>,
}

fn fill(builder: &mut Builder, node: &mut Node, entries: Vec<(Box<str>, Json)>, trail: &Trail) {
    let (home, rules) = node.rules();
    let is_a_resource = node.is_a_resource();
    let mut found: Vec<(Box<str>, Fit, Pair)> = Vec::new();
    for (name, value) in entries {
        if is_a_resource && &*name == KIND {
            continue;
        }
        let plain = name.strip_prefix('_').unwrap_or(&name);
        let at = match found.iter().position(|(known, ..)| **known == *plain) {
            Some(at) => at,
            None => match builder.fit(home, rules, plain) {
                Some(fit) => {
                    found.push((plain.into(), fit, Pair::default()));
                    found.len() - 1
                }
                None => {
                    builder.wrong(&trail.to(&name), Rule::Unknown);
                    continue;
                }
            },
        };
        let pair = &mut found[at].2;
        let slot = if plain.len() < name.len() {
            &mut pair.more
        } else {
            &mut pair.value
        };
        if slot.replace(value).is_some() {
            builder.wrong(&trail.to(&name), Rule::Twice);
        }
    }
    found.sort_by_key(|(_, fit, _)| fit.at);
    for (name, fit, pair) in found {
        let place = trail.to(&name);
        if !fit.rule.is_list {
            if [&pair.value, &pair.more]
                .iter()
                .any(|part| matches!(part, Some(Json::List(_))))
            {
                builder.wrong(&place, Rule::Shape);
                continue;
            }
            element(builder, node, home, &fit, pair, &place);
            continue;
        }
        let mut items = |part: Option<Json>| match part {
            None => Some(Vec::new()),
            Some(Json::List(items)) if items.is_empty() => {
                builder.wrong(&place, Rule::Empty);
                None
            }
            Some(Json::List(items)) => Some(items),
            Some(_) => {
                builder.wrong(&place, Rule::Shape);
                None
            }
        };
        let (Some(values), Some(more)) = (items(pair.value), items(pair.more)) else {
            continue;
        };
        let count = values.len().max(more.len());
        let (mut values, mut more) = (values.into_iter(), more.into_iter());
        for index in 0..count {
            let there = |item: Option<Json>| item.filter(|item| *item != Json::Null);
            let pair = Pair {
                value: there(values.next()),
                more: there(more.next()),
            };
            element(builder, node, home, &fit, pair, &place.nth(Some(index)));
        }
    }
}

/// An element of its own, not yet a part of anything.
pub(super) fn one(
    builder: &mut Builder,
    home: &'static Structure,
    fit: &Fit,
    value: Json,
    place: &Trail,
) -> Option<Node> {
    let mut above = Node::new(home, fit.rule, fit.kind);
    let pair = Pair {
        value: Some(value),
        more: None,
    };
    element(builder, &mut above, home, fit, pair, place);
    above.children.pop()
}

fn element(
    builder: &mut Builder,
    above: &mut Node,
    home: &'static Structure,
    fit: &Fit,
    pair: Pair,
    place: &Trail,
) {
    let mut node = Node::new(home, fit.rule, fit.kind);
    if !node.is_primitive() {
        match (pair.value, pair.more) {
            (Some(Json::Object(entries)), None) => {
                if node.is_a_resource() {
                    let Some(kind) = resource_kind(&entries) else {
                        builder.wrong(place, Rule::NotAResource);
                        return;
                    };
                    node.kind = kind;
                }
                fill(builder, &mut node, entries, place);
            }
            (None | Some(Json::Null), None) => {}
            _ => {
                builder.wrong(place, Rule::Shape);
                return;
            }
        }
    } else {
        match pair.more {
            None => {}
            Some(Json::Object(entries)) => fill(builder, &mut node, entries, place),
            Some(_) => builder.wrong(place, Rule::Shape),
        }
        let is_number = node.is_a_number();
        match pair.value {
            None => {}
            Some(Json::Text(text)) if !is_number && node.kind() != "boolean" => {
                builder.give_value(&mut node, &text, place);
            }
            Some(Json::Number(number)) if is_number => {
                builder.give_value(&mut node, &number, place);
            }
            Some(Json::Bool(value)) if node.kind() == "boolean" => {
                node.value = Some(if value { "true" } else { "false" }.into());
            }
            Some(Json::Null | Json::List(_) | Json::Object(_)) => builder.wrong(place, Rule::Shape),
            Some(Json::Text(_) | Json::Number(_) | Json::Bool(_)) => {
                builder.wrong_about(place, Rule::Format, node.kind());
            }
        }
    }
    if node.is_empty() {
        builder.wrong(place, Rule::Empty);
    }
    above.children.push(node);
}

pub(super) fn write(node: &Node, out: &mut String) {
    let mut entry = Entry { is_first: true };
    out.push('{');
    if node.is_a_resource() {
        entry.begin(KIND, out);
        json::write_text(node.kind(), out);
    }
    let is_same = |a: &Node, b: &Node| {
        std::ptr::eq(a.rule, b.rule) && (!a.rule.is_choice || a.kind() == b.kind())
    };
    for same in node.children.chunk_by(is_same) {
        let first = &same[0];
        let name = first.written_name();
        if !first.is_primitive() {
            entry.begin(&name, out);
            list(first.rule.is_list, same, out, write);
            continue;
        }
        if same.iter().any(|one| one.value.is_some()) {
            entry.begin(&name, out);
            list(first.rule.is_list, same, out, write_value);
        }
        if same.iter().any(|one| !one.children.is_empty()) {
            entry.begin(&format!("_{name}"), out);
            list(first.rule.is_list, same, out, |one, out| {
                if one.children.is_empty() {
                    out.push_str("null");
                } else {
                    write(one, out);
                }
            });
        }
    }
    out.push('}');
}

struct Entry {
    is_first: bool,
}

impl Entry {
    fn begin(&mut self, name: &str, out: &mut String) {
        if !std::mem::take(&mut self.is_first) {
            out.push(',');
        }
        json::write_text(name, out);
        out.push(':');
    }
}

fn list(is_list: bool, nodes: &[Node], out: &mut String, one: impl Fn(&Node, &mut String)) {
    if !is_list {
        one(&nodes[0], out);
        return;
    }
    out.push('[');
    for (at, node) in nodes.iter().enumerate() {
        if at > 0 {
            out.push(',');
        }
        one(node, out);
    }
    out.push(']');
}

fn write_value(node: &Node, out: &mut String) {
    let Some(value) = node.value() else {
        out.push_str("null");
        return;
    };
    let is_plain = match node.kind() {
        "boolean" => matches!(value, "true" | "false"),
        _ => node.is_a_number() && json::is_a_number(value),
    };
    if is_plain {
        out.push_str(value);
    } else {
        json::write_text(value, out);
    }
}
