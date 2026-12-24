// ===== File: fhir/draft.rs - a resource put together value by value =====
//
// `name[0].family` and a text, in any order. The definitions say what may stand where,
// so a mistake in a place comes out at once and a value of a wrong form on the check.

use serde_json::Value;

use super::from_json;
use super::json::{is_a_number, Json};
use super::node::{Builder, Fit, Node};
use super::problem::{Problem, Rule, Trail};
use super::{Definitions, Form, Reading};

/// Far above what a resource needs; keeps a mistake in a place from asking for a
/// million empty elements.
const HIGHEST: usize = 9_999;

pub struct Draft {
    root: Node,
    builder: Builder,
}

/// `name[1]`, counted from zero as FHIR does.
struct Step<'p> {
    name: &'p str,
    index: Option<usize>,
}

impl<'p> Step<'p> {
    fn read(text: &'p str) -> Option<Self> {
        let Some((name, rest)) = text.split_once('[') else {
            return Some(Self {
                name: text,
                index: None,
            });
        };
        let index = rest.strip_suffix(']')?.parse().ok();
        let index = index.filter(|index| *index <= HIGHEST);
        index.map(|index| Self {
            name,
            index: Some(index),
        })
    }
}

impl Draft {
    /// Nothing when R4 has no resource of the name.
    pub fn of(kind: &str) -> Option<Self> {
        Definitions::r4()
            .resource(kind)
            .map(|kind| Self::from(Node::resource(kind)))
    }

    /// Puts a value in, in place of what stood there. A list fills a repeated element
    /// from the first one on, an object a whole element; nothing and an empty text put
    /// nothing, because FHIR has no empty elements.
    pub fn put(&mut self, place: &str, value: &Value) -> Result<(), Problem> {
        let kind = self.root.kind();
        let trail = Trail::start(kind);
        let short = place.strip_prefix(kind).and_then(|p| p.strip_prefix('.'));
        let steps: Option<Vec<Step>> = short
            .unwrap_or(place)
            .split('.')
            .map(|part| Step::read(part.trim()))
            .collect();
        let steps = steps.ok_or_else(|| Problem::new(trail.to(place), Rule::Unknown))?;
        put(&mut self.builder, &mut self.root, &steps, value, &trail)
    }

    /// The resource, without the elements nobody put anything in.
    pub fn done(mut self) -> Reading {
        tidy(&mut self.root);
        Reading {
            root: self.root,
            form: Form::Json,
            problems: self.builder.problems,
            comments: 0,
        }
    }
}

impl From<Node> for Draft {
    fn from(root: Node) -> Self {
        Self {
            root,
            builder: Builder::new(),
        }
    }
}

fn put(
    builder: &mut Builder,
    above: &mut Node,
    steps: &[Step],
    value: &Value,
    trail: &Trail,
) -> Result<(), Problem> {
    let Some((step, rest)) = steps.split_first() else {
        return Ok(());
    };
    let place = trail.to(step.name);
    let (home, rules) = above.rules();
    let fit = builder
        .fit(home, rules, step.name)
        .ok_or_else(|| Problem::new(place, Rule::Unknown))?;
    let is_list = fit.rule.is_list;
    if step.index.is_some() && !is_list {
        return Err(Problem::new(place, Rule::Shape));
    }
    let index = step.index.unwrap_or(0);
    let here = place.nth(is_list.then_some(index));
    if !rest.is_empty() {
        return put(builder, slot(above, &fit, index), rest, value, &here);
    }
    match value {
        Value::Array(values) if is_list && step.index.is_none() => {
            for (index, value) in values.iter().enumerate().take(HIGHEST) {
                let here = place.nth(Some(index));
                put_one(builder, above, &fit, index, value, &here)?;
            }
            Ok(())
        }
        value => put_one(builder, above, &fit, index, value, &here),
    }
}

fn put_one(
    builder: &mut Builder,
    above: &mut Node,
    fit: &Fit,
    index: usize,
    value: &Value,
    place: &Trail,
) -> Result<(), Problem> {
    let empty = Node::new(above.rules().0, fit.rule, fit.kind);
    if value.is_null() || value.as_str().is_some_and(str::is_empty) {
        return Ok(());
    }
    let mut made = match value {
        // Resources travel through a flow as documents.
        Value::String(document) if empty.is_a_resource() => {
            let read = super::read(document.as_bytes()).map_err(|p| Problem::new(place, p.rule))?;
            builder.problems.extend(read.problems);
            Node {
                kind: read.root.kind,
                children: read.root.children,
                ..empty
            }
        }
        value => {
            let value = as_json(value, &empty);
            let home = empty.home;
            match from_json::one(builder, home, fit, value, place) {
                Some(made) => made,
                None => return Ok(()),
            }
        }
    };
    let slot = slot(above, fit, index);
    if made.is_primitive() && made.children.is_empty() {
        // An extension of the value may have come before the value.
        made.children = std::mem::take(&mut slot.children);
    }
    *slot = made;
    Ok(())
}

/// The element of a number, with empty ones before it when they are not there yet.
fn slot<'n>(above: &'n mut Node, fit: &Fit, index: usize) -> &'n mut Node {
    let (home, rules) = above.rules();
    let at_of = |node: &Node| rules.iter().position(|rule| std::ptr::eq(rule, node.rule));
    let is_it = |node: &Node| std::ptr::eq(node.rule, fit.rule) && node.kind().eq(&*fit.kind.name);
    let first = above.children.iter().position(is_it);
    let first = first.unwrap_or_else(|| {
        let after = |node: &Node| at_of(node).is_some_and(|at| at > fit.at);
        let end = above.children.len();
        above.children.iter().position(after).unwrap_or(end)
    });
    let count = above.children[first..]
        .iter()
        .take_while(|n| is_it(n))
        .count();
    let missing = (index + 1).saturating_sub(count);
    let empty = Node::new(home, fit.rule, fit.kind);
    above.children.splice(
        first + count..first + count,
        std::iter::repeat_n(empty, missing),
    );
    &mut above.children[first + index]
}

/// Values of a flow come from systems that keep everything as texts, or numbers where
/// FHIR has a text. The type of the element says which one it is.
fn as_json(value: &Value, node: &Node) -> Json {
    let text = match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        value => return from_value(value),
    };
    let is_text = !node.is_primitive() || !node.is_a_number() && node.kind() != "boolean";
    match text.as_str() {
        "true" if !is_text => Json::Bool(true),
        "false" if !is_text => Json::Bool(false),
        number if !is_text && is_a_number(number) => Json::Number(number.into()),
        _ if is_text && value.is_string() => from_value(value),
        text => Json::Text(text.into()),
    }
}

fn from_value(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(value) => Json::Bool(*value),
        Value::Number(number) => Json::Number(number.to_string().into()),
        Value::String(text) => Json::Text(text.as_str().into()),
        Value::Array(items) => Json::List(items.iter().map(from_value).collect()),
        Value::Object(entries) => {
            let one = |(name, value): (&String, &Value)| (name.as_str().into(), from_value(value));
            Json::Object(entries.iter().map(one).collect())
        }
    }
}

fn tidy(node: &mut Node) {
    node.children.iter_mut().for_each(tidy);
    node.children.retain(|child| !child.is_empty());
}
