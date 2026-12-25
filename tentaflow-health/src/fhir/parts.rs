// ===== File: fhir/parts.rs - what a resource has, for somebody who chooses from a list =====

use serde::Serialize;

use super::definitions::{Definitions, Kind, Rule, Structure, TypeRef};

/// Below this a list only gets longer: `contact.address.period.start`.
const DEEPEST: usize = 4;
/// Every element has these, and nobody looks for them on a list.
const ALWAYS_THERE: [&str; 8] = [
    "id",
    "meta",
    "implicitRules",
    "language",
    "text",
    "contained",
    "extension",
    "modifierExtension",
];

/// One value a resource can hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    /// As [`super::Draft::put`] takes it: `valueQuantity.value`.
    pub place: String,
    /// The same as an expression that finds it: `value.value`.
    pub expression: String,
    /// The type: `string`, `code`, `Resource` for a whole one inside.
    pub kind: &'static str,
    /// The value itself may stand many times, not only something it is in.
    pub is_list: bool,
    /// Without it, and without what it is in, the resource is not right.
    pub is_required: bool,
}

/// The names of all the resources of R4, by the alphabet.
pub fn kinds() -> Vec<&'static str> {
    let all = Definitions::r4().all();
    let mut names: Vec<&str> = all
        .filter(|found| found.kind == Kind::Resource && !found.is_abstract)
        // A profile has the name of what it narrows.
        .filter(|found| found.url.ends_with(&format!("/{}", found.name)))
        .map(|found| &*found.name)
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The values a resource can hold, in the order of the standard. `None`: R4 has no
/// such resource.
pub fn parts(kind: &str) -> Option<Vec<Part>> {
    let kind = Definitions::r4().resource(kind)?;
    let mut found = Vec::new();
    let above = Above {
        place: String::new(),
        expression: String::new(),
        depth: 0,
        is_required: true,
    };
    add(&mut found, kind, &kind.root.children, &above);
    Some(found)
}

struct Above {
    place: String,
    expression: String,
    depth: usize,
    is_required: bool,
}

fn add(found: &mut Vec<Part>, home: &'static Structure, rules: &'static [Rule], above: &Above) {
    let is_a_datatype = home.kind != Kind::Resource;
    for rule in rules {
        let is_text_of_a_type = is_a_datatype && &*rule.name == "text";
        if ALWAYS_THERE.contains(&&*rule.name) && !is_text_of_a_type || rule.max == Some(0) {
            continue;
        }
        for of in &rule.types {
            one(found, home, rule, of, above);
        }
    }
}

fn one(
    found: &mut Vec<Part>,
    home: &'static Structure,
    rule: &'static Rule,
    of: &'static TypeRef,
    above: &Above,
) {
    let definitions = Definitions::r4();
    let joined = |to: &str, name: &str| match to {
        "" => name.to_string(),
        to => format!("{to}.{name}"),
    };
    let mut name = rule.name.to_string();
    if rule.is_choice {
        let mut letters = of.code.chars();
        name.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        name.extend(letters);
    }
    let here = Above {
        place: joined(&above.place, &name),
        expression: joined(&above.expression, &rule.name),
        depth: above.depth + 1,
        is_required: above.is_required && rule.min > 0,
    };
    // The types of FHIRPath stand for the ids of elements, which nobody fills by hand.
    let Some(kind) = definitions.of(&of.code) else {
        return;
    };
    if kind.kind == Kind::Complex && here.depth < DEEPEST {
        let (home, rules) = match &*kind.name {
            // Inside it are only the elements every one has.
            "Extension" => return,
            _ => definitions.inside(home, rule, &of.code),
        };
        // A part that repeats the one it is in has no end.
        if rule.same_as.is_none() {
            add(found, home, rules, &here);
        }
        return;
    }
    if kind.kind != Kind::Complex {
        found.push(Part {
            place: here.place,
            expression: here.expression,
            kind: &kind.name,
            is_list: rule.is_list,
            is_required: here.is_required,
        });
    }
}
