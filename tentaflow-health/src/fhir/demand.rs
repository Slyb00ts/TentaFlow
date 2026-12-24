// ===== File: fhir/demand.rs - the values and the slices a profile asks for =====

use serde_json::Value;

use super::codes::Known;
use super::definitions::{Definitions, Demand, Discriminator, Rule, Structure, Told};
use super::node::Node;
use super::primitive::compare_numbers;

/// Whether an element has the value a profile asks for.
pub(super) fn meets(node: &Node, demand: &Demand) -> Known {
    let is_met = match demand {
        Demand::LeftOut => return Known::NotHere,
        Demand::Fixed(value) => is_like(node, value, true),
        Demand::Pattern(value) => is_like(node, value, false),
    };
    if is_met {
        Known::Yes
    } else {
        Known::No
    }
}

/// `exact` asks for the same value, otherwise the element may have more than is asked.
fn is_like(node: &Node, wanted: &Value, exact: bool) -> bool {
    match wanted {
        Value::String(text) => node.value() == Some(text),
        Value::Bool(value) => node.value() == Some(if *value { "true" } else { "false" }),
        Value::Number(number) => node.value().is_some_and(|value| {
            compare_numbers(value, &number.to_string()) == Some(std::cmp::Ordering::Equal)
        }),
        Value::Object(parts) => {
            let has = |(name, wanted): (&String, &Value)| {
                let there: Vec<&Node> = node
                    .children
                    .iter()
                    .filter(|c| c.written_name() == *name)
                    .collect();
                match wanted {
                    Value::Array(wanted) if exact => {
                        wanted.len() == there.len()
                            && wanted
                                .iter()
                                .zip(&there)
                                .all(|(one, node)| is_like(node, one, true))
                    }
                    Value::Array(wanted) => wanted
                        .iter()
                        .all(|one| there.iter().any(|node| is_like(node, one, false))),
                    one => there.len() == 1 && is_like(there[0], one, exact),
                }
            };
            let has_more = || {
                node.children
                    .iter()
                    .any(|c| !parts.contains_key(&c.written_name()))
            };
            parts.iter().all(has) && !(exact && has_more())
        }
        Value::Null | Value::Array(_) => false,
    }
}

/// Whether an element belongs to a slice.
pub(super) fn is_in_slice(
    node: &Node,
    home: &'static Structure,
    slice: &'static Rule,
    by: &[Discriminator],
) -> Known {
    let mut answer = Known::Yes;
    for discriminator in by {
        match tells(node, home, slice, discriminator) {
            Known::Yes => {}
            Known::No => return Known::No,
            Known::NotHere => answer = Known::NotHere,
        }
    }
    answer
}

fn tells(node: &Node, home: &'static Structure, slice: &'static Rule, by: &Discriminator) -> Known {
    let path: Vec<&str> = by.path.split('.').filter(|part| *part != "$this").collect();
    // Following references would take another document.
    if path.iter().any(|part| part.contains('(')) {
        return Known::NotHere;
    }
    let of = |is_it| if is_it { Known::Yes } else { Known::No };
    match by.kind {
        Told::ByType => {
            let there = nodes_at(node, &path);
            let Some(rule) = rule_at(home, slice, &path) else {
                return Known::NotHere;
            };
            of(there
                .iter()
                .any(|node| rule.types.iter().any(|kind| &*kind.code == node.kind())))
        }
        Told::ByExistence => {
            let Some(rule) = rule_at(home, slice, &path) else {
                return Known::NotHere;
            };
            let is_there = !nodes_at(node, &path).is_empty();
            of(if rule.max == Some(0) {
                !is_there
            } else {
                is_there || rule.min == 0
            })
        }
        Told::ByProfile => Known::NotHere,
        Told::ByValue => {
            // The value may be asked for at the end of the path or anywhere on the way.
            for end in (0..=path.len()).rev() {
                let Some(rule) = rule_at(home, slice, &path[..end]) else {
                    continue;
                };
                let there = nodes_at(node, &path[..end]);
                if let Some(demand) = &rule.demand {
                    return best(there.iter().map(|node| meets(node, demand)));
                }
            }
            Known::NotHere
        }
    }
}

fn best(answers: impl Iterator<Item = Known>) -> Known {
    answers.fold(Known::No, |best, one| match (best, one) {
        (Known::Yes, _) | (_, Known::Yes) => Known::Yes,
        (Known::NotHere, _) | (_, Known::NotHere) => Known::NotHere,
        _ => Known::No,
    })
}

fn nodes_at<'a>(node: &'a Node, path: &[&str]) -> Vec<&'a Node> {
    let mut found = vec![node];
    for name in path {
        found = found
            .into_iter()
            .flat_map(|node| node.children.iter().filter(|child| child.name() == *name))
            .collect();
    }
    found
}

/// The rule of a slice at a path inside it: given in place, by the profile its type
/// names, or by the type.
fn rule_at(home: &'static Structure, slice: &'static Rule, path: &[&str]) -> Option<&'static Rule> {
    let definitions = Definitions::r4();
    let (mut home, mut at) = (home, slice);
    for name in path {
        let (next, rules) = narrowed(home, at).unwrap_or_else(|| {
            definitions.inside(home, at, at.types.first().map_or("", |t| &t.code))
        });
        home = next;
        at = rules.iter().find(|rule| &*rule.name == *name)?;
    }
    Some(at)
}

/// What a profile says about the inside of an element, when it says anything.
fn narrowed(
    home: &'static Structure,
    rule: &'static Rule,
) -> Option<(&'static Structure, &'static [Rule])> {
    if !rule.children.is_empty() {
        return Some((home, &rule.children));
    }
    let profile = rule.types.first()?.profiles.first()?;
    let profile = Definitions::r4().at(profile)?;
    Some((profile, &profile.root.children))
}
