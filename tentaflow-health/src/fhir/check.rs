// ===== File: fhir/check.rs - whether a resource is what the standard says =====
//
// First every element against the definition of its resource and type. Then, on top of
// it, against the profiles: those the types name, those of known extensions, those the
// resource says it follows, and the one of vital signs its code calls for. A profile only
// narrows, so its walk goes no deeper than what it says itself.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use super::codes::{Codes, Dictionaries, Known};
use super::definitions::{Constraint, Definitions, Kind, Rule as Defined, Structure};
use super::demand::{is_in_slice, meets};
use super::fhirpath::{steps_for, Budget, Scope};
use super::node::Node;
use super::problem::{Problem, Rule, Trail};
use super::references::{self, Reach, Target};

/// The system of an identifier that is an address of its own, RFC 3986.
const IETF_URI: &str = "urn:ietf:rfc:3986";

const LOINC: &str = "http://loinc.org";
const SNOMED_CT: &str = "http://snomed.info/sct";

/// The profiles of vital signs, by the codes of an observation that call for them. R4 says
/// an observation with such a code follows its profile even when it does not name it. The
/// codes and their order are those of `validator_cli` 7.0.10: the first group with a code
/// of the observation gives its one profile, LOINC before SNOMED CT.
const VITAL_SIGNS: &[(&str, &str, &[&str])] = &[
    (LOINC, "vitalspanel", &["85353-1"]),
    (
        LOINC,
        "resprate",
        &[
            "9279-1", "76170-0", "76172-6", "76171-8", "19840-8", "33438-3", "76270-8", "11291-2",
        ],
    ),
    (
        LOINC,
        "heartrate",
        &[
            "60978-4", "73795-7", "73799-9", "76476-1", "76477-9", "8867-4", "8889-8", "8890-6",
            "8891-4", "8892-2", "8893-0", "40443-4", "55425-3", "68999-2", "11328-2", "69000-8",
            "8886-4",
        ],
    ),
    (
        LOINC,
        "oxygensat",
        &[
            "2708-6", "19224-5", "20564-1", "2709-4", "2710-2", "2713-6", "51733-4", "59408-5",
            "59417-6", "89276-0", "97549-0",
        ],
    ),
    (
        LOINC,
        "bodytemp",
        &[
            "8310-5", "60834-9", "60835-6", "60836-4", "60838-0", "60955-2", "61009-7", "75539-7",
            "75987-8", "76010-8", "76011-6", "76278-1", "8309-7", "8328-7", "8329-5", "8330-3",
            "8331-1", "8332-9", "8333-7", "8334-5", "91371-5", "98657-0", "98663-8",
        ],
    ),
    (
        LOINC,
        "bodyheight",
        &["8302-2", "3137-7", "3138-5", "8306-3", "8308-9"],
    ),
    (LOINC, "headcircum", &["9843-4", "8287-5"]),
    (
        LOINC,
        "bodyweight",
        &[
            "29463-7", "3141-9", "3142-7", "75292-3", "79348-9", "8350-1", "8351-9",
        ],
    ),
    (LOINC, "bmi", &["39156-5", "89270-3"]),
    (
        LOINC,
        "bp",
        &[
            "85354-9", "35094-2", "8459-0", "76534-7", "55284-4", "8480-6",
        ],
    ),
    (SNOMED_CT, "vitalspanel", &["46680005"]),
    (
        SNOMED_CT,
        "resprate",
        &["86290005", "271625008", "271306003"],
    ),
    (
        SNOMED_CT,
        "heartrate",
        &[
            "271306003",
            "249043002",
            "444981005",
            "399017001",
            "251670001",
            "429525003",
            "429614003",
        ],
    ),
    (SNOMED_CT, "oxygensat", &["442476006", "431314004"]),
    (
        SNOMED_CT,
        "bodytemp",
        &[
            "386725007",
            "276885007",
            "300076005",
            "1222808002",
            "364246006",
            "307047009",
            "708499008",
            "431598003",
            "698831002",
            "698832009",
            "415882003",
            "415974002",
            "415929009",
            "415945006",
        ],
    ),
    (
        SNOMED_CT,
        "bodyheight",
        &[
            "1153637007",
            "1162419008",
            "50373000",
            "1162418000",
            "1230278008",
            "1162392001",
            "1162417005",
        ],
    ),
    (
        SNOMED_CT,
        "headcircum",
        &["363812007", "169876006", "1269262007", "363811000"],
    ),
    (
        SNOMED_CT,
        "bodyweight",
        &[
            "735395000",
            "425024002",
            "424927000",
            "784399000",
            "1162416001",
            "1162415002",
        ],
    ),
    (SNOMED_CT, "bmi", &["60621009"]),
    (
        SNOMED_CT,
        "bp",
        &[
            "251076008",
            "163033001",
            "163035008",
            "386534000",
            "386536003",
            "271649006",
            "271650006",
            "407556006",
            "407554009",
            "716579001",
            "399304008",
        ],
    ),
];

/// Everything wrong with a resource, and everything nobody could check. `loaded` are the
/// dictionaries somebody read from files. Nothing when the time ran out first: what was
/// found until then says nothing about the rest.
pub(super) fn check(root: &Node, loaded: &Codes, until: Option<Instant>) -> Option<Vec<Problem>> {
    check_within(&Budget::new(steps_for(root), until), root, loaded)
}

fn check_within(budget: &Budget, root: &Node, loaded: &Codes) -> Option<Vec<Problem>> {
    let mut check = Check {
        definitions: Definitions::r4(),
        dictionaries: Dictionaries {
            loaded,
            standard: &Definitions::r4().codes,
        },
        document: root,
        budget,
        problems: Vec::new(),
        said: HashSet::new(),
    };
    let around = Around {
        above: None,
        resource: root,
        root,
    };
    check.element(root, &Trail::start(root.kind()), around);
    (!budget.was_late()).then_some(check.problems)
}

/// The profile of vital signs the code of an observation calls for.
fn vital_signs(observation: &Node) -> Option<String> {
    let codings: Vec<&Node> = observation
        .child("code")
        .into_iter()
        .flat_map(|code| code.all("coding"))
        .collect();
    let (_, name, _) = VITAL_SIGNS.iter().find(|(system, _, codes)| {
        codings.iter().any(|coding| {
            coding.text("system") == Some(system)
                && coding
                    .text("code")
                    .is_some_and(|code| codes.contains(&code))
        })
    })?;
    Some(format!("http://hl7.org/fhir/StructureDefinition/{name}"))
}

struct Check<'a> {
    definitions: &'static Definitions,
    dictionaries: Dictionaries<'a>,
    document: &'a Node,
    budget: &'a Budget,
    problems: Vec<Problem>,
    /// Two profiles can ask for the same thing; it is said once.
    said: HashSet<Problem>,
}

/// Where an element stands.
#[derive(Clone, Copy)]
struct Around<'a> {
    above: Option<&'a Node>,
    resource: &'a Node,
    root: &'a Node,
}

impl<'a> Check<'a> {
    fn wrong(&mut self, place: &Trail, rule: Rule, about: &str) {
        let problem = Problem::about(place, rule, about);
        if self.said.insert(problem.clone()) {
            self.problems.push(problem);
        }
    }

    fn element(&mut self, node: &'a Node, place: &Trail, around: Around<'a>) {
        if self.budget.is_late() {
            return;
        }
        let around = match node.is_a_resource() {
            true => {
                let is_contained = node.name() == "contained";
                Around {
                    resource: node,
                    root: if is_contained { around.root } else { node },
                    ..around
                }
            }
            false => around,
        };
        for constraint in constraints_of(node) {
            self.constraint(node, constraint, place, around);
        }
        self.value(node, node.rule, place, around);
        let (_, rules) = node.rules();
        for rule in rules {
            let count = node
                .children
                .iter()
                .filter(|c| std::ptr::eq(c.rule, rule))
                .count();
            self.count(rule, count, place);
        }
        self.each_child(node, place, |check, child, place| {
            let around = Around {
                above: Some(node),
                ..around
            };
            check.element(child, place, around);
        });
        if matches!(node.kind(), "Coding" | "Identifier" | "Quantity") {
            let system = node.text("system");
            if system.is_some_and(|system| !references::is_absolute(system)) {
                self.wrong(&place.to("system"), Rule::RelativeSystem, "");
            }
            // This system says that the value is itself an address.
            let is_an_address = node.kind() == "Identifier" && system == Some(IETF_URI);
            if is_an_address
                && node
                    .text("value")
                    .is_some_and(|v| !references::is_absolute(v))
            {
                self.wrong(&place.to("value"), Rule::Format, IETF_URI);
            }
        }
        match node.kind() {
            "Coding" | "Quantity" => self.coding(node, place),
            "Reference" => self.reference(node, place, around),
            "Extension" => self.extension(node, place, around),
            _ => {}
        }
        let kind = node
            .rule
            .types
            .iter()
            .find(|kind| &*kind.code == node.kind());
        for profile in kind.into_iter().flat_map(|kind| &kind.profiles) {
            if let Some(profile) = self.definitions.at(profile) {
                self.narrow(node, profile, &profile.root, place, around);
            }
        }
        if node.kind() == "Bundle" {
            self.addresses(node, place);
        }
        if node.is_a_resource() {
            let mut contained = HashSet::new();
            for (at, inside) in node.all("contained").enumerate() {
                if inside.text("id").is_some_and(|id| !contained.insert(id)) {
                    let place = place.to("contained").nth(Some(at));
                    self.wrong(&place.to("id"), Rule::SameId, "");
                }
            }
            let declared: Vec<&str> = node
                .child("meta")
                .into_iter()
                .flat_map(|meta| meta.all("profile"))
                .map(|profile| profile.value().unwrap_or_default())
                .collect();
            for &url in &declared {
                match self.definitions.at(url) {
                    Some(profile) if self.definitions.is_a(node.kind(), &profile.name) => {
                        self.narrow(node, profile, &profile.root, place, around);
                    }
                    Some(_) => self.wrong(&place.to("meta").to("profile"), Rule::Value, ""),
                    None => {
                        let place = place.to("meta");
                        self.wrong(&place.to("profile"), Rule::ProfileNotChecked, address(url));
                    }
                }
            }
            let called_for = (node.kind() == "Observation")
                .then(|| vital_signs(node))
                .flatten()
                .filter(|url| !declared.contains(&url.as_str()));
            if let Some(profile) = called_for.and_then(|url| self.definitions.at(&url)) {
                self.narrow(node, profile, &profile.root, place, around);
            }
        }
    }

    fn each_child(
        &mut self,
        node: &'a Node,
        place: &Trail,
        mut visit: impl FnMut(&mut Self, &'a Node, &Trail),
    ) {
        let mut index = 0;
        let mut before: Option<&Node> = None;
        for child in &node.children {
            let is_next = before.is_some_and(|before| std::ptr::eq(before.rule, child.rule));
            index = if is_next { index + 1 } else { 0 };
            let name = child.written_name();
            let place = place.to(&name).nth(child.rule.is_list.then_some(index));
            visit(self, child, &place);
            before = Some(child);
        }
    }

    fn count(&mut self, rule: &Defined, count: usize, place: &Trail) {
        let place = place.to(&rule.name);
        let about = rule.slice.as_deref().unwrap_or_default();
        if count < rule.min {
            self.wrong(&place, Rule::Missing, about);
        }
        if rule.max.is_some_and(|max| count > max) {
            self.wrong(&place, Rule::TooMany, about);
        }
    }

    fn constraint(&mut self, node: &Node, constraint: &Constraint, place: &Trail, around: Around) {
        let about = || format!("{}: {}", constraint.key, constraint.human);
        let Ok(expression) = &constraint.expression else {
            self.wrong(place, Rule::ConstraintNotChecked, &about());
            return;
        };
        let scope = Scope {
            resource: around.resource,
            root: around.root,
            document: self.document,
            budget: self.budget,
        };
        match expression.holds(node, &scope) {
            Ok(true) => {}
            Ok(false) if constraint.is_error => self.wrong(place, Rule::Constraint, &about()),
            Ok(false) => self.wrong(place, Rule::Advice, &about()),
            Err(_) => self.wrong(place, Rule::ConstraintNotChecked, &about()),
        }
    }

    /// What a definition says about the element itself, not about what is inside.
    fn value(&mut self, node: &Node, rule: &'static Defined, place: &Trail, around: Around) {
        let is_allowed = |code: &str| self.definitions.is_a(node.kind(), code);
        if !rule.types.is_empty() && !rule.types.iter().any(|kind| is_allowed(&kind.code)) {
            self.wrong(place, Rule::Type, node.kind());
        }
        if let Some(demand) = &rule.demand {
            match meets(node, demand) {
                Known::Yes => {}
                Known::No => self.wrong(place, Rule::Value, ""),
                Known::NotHere => self.wrong(place, Rule::ValueNotChecked, ""),
            }
        }
        if let (Some(most), Some(text)) = (rule.max_length, node.value()) {
            if text.chars().count() > most {
                self.wrong(place, Rule::TooLong, &most.to_string());
            }
        }
        if let Some(set) = &rule.codes {
            match self.in_set(node, set) {
                Known::Yes => {}
                Known::No => self.wrong(place, Rule::Code, set),
                Known::NotHere => self.wrong(place, Rule::CodeNotChecked, set),
            }
        }
        if node.kind() == "Reference" {
            self.target(node, rule, place, around);
        }
    }

    fn in_set(&self, node: &Node, set: &str) -> Known {
        let of = |system: Option<&str>, code: Option<&str>| match code {
            Some(code) => self.dictionaries.in_set(set, system, code),
            // An element without a code but with an extension says why it has none.
            None => Known::from_missing(node),
        };
        match node.kind() {
            "CodeableConcept" => {
                let codings = || {
                    node.all("coding")
                        .filter(|coding| coding.child("code").is_some())
                };
                let answers = codings().map(|c| of(c.text("system"), c.text("code")));
                let best = answers.reduce(|best, one| match (best, one) {
                    (Known::Yes, _) | (_, Known::Yes) => Known::Yes,
                    (Known::NotHere, _) | (_, Known::NotHere) => Known::NotHere,
                    _ => Known::No,
                });
                best.unwrap_or_else(|| Known::from_missing(node))
            }
            "Coding" | "Quantity" => of(node.text("system"), node.text("code")),
            _ => of(None, node.value()),
        }
    }

    /// A code that says which dictionary it is from has to be there.
    fn coding(&mut self, node: &Node, place: &Trail) {
        if let (Some(system), Some(code)) = (node.text("system"), node.text("code")) {
            let is_ours =
                system.contains("://hl7.org/") || system.contains("://terminology.hl7.org/");
            if self.dictionaries.in_system(system, code) == Known::No {
                self.wrong(
                    &place.to("code"),
                    Rule::Code,
                    if is_ours { system } else { "" },
                );
            }
        }
    }

    fn reference(&mut self, node: &Node, place: &Trail, around: Around) {
        let Some(reference) = node.text("reference") else {
            return;
        };
        let place = place.to("reference");
        if !references::is_well_formed(reference) {
            self.wrong(&place, Rule::ReferenceForm, "");
        }
        let is_only_here = reference.starts_with("urn:uuid:") || reference.starts_with("urn:oid:");
        if is_only_here && self.document.kind() == "Bundle" {
            let reach = Reach {
                root: around.root,
                document: self.document,
            };
            if reach.find(reference).is_none() {
                self.wrong(&place, Rule::ReferenceMissing, "");
            }
        }
    }

    /// The address of an entry and the id of the resource in it say the same. Only what a
    /// server is asked to do, and its answer, may come without an address: the server
    /// gives the resource one.
    fn addresses(&mut self, bundle: &Node, place: &Trail) {
        let is_a_request = matches!(
            bundle.text("type"),
            Some("transaction" | "batch" | "transaction-response" | "batch-response")
        );
        for (at, entry) in bundle.all("entry").enumerate() {
            let place = place.to("entry").nth(Some(at));
            let (address, Some(resource)) = (entry.text("fullUrl"), entry.child("resource")) else {
                continue;
            };
            let Some(address) = address else {
                if !is_a_request {
                    self.wrong(&place.to("fullUrl"), Rule::Missing, "");
                }
                continue;
            };
            let Some(target) = Target::of(address).filter(|_| !address.starts_with("urn:")) else {
                continue;
            };
            let is_same = target.kind == resource.kind()
                && resource.text("id").is_none_or(|id| id == target.id);
            if !is_same {
                self.wrong(&place.to("fullUrl"), Rule::Address, "");
            }
        }
    }

    fn target(&mut self, node: &Node, rule: &'static Defined, place: &Trail, around: Around) {
        let targets = rule.types.iter().flat_map(|kind| &kind.targets);
        let targets: Vec<&Structure> = targets.filter_map(|url| self.definitions.at(url)).collect();
        if targets.is_empty() {
            return;
        }
        let reference = node.text("reference").unwrap_or_default();
        let reach = Reach {
            root: around.root,
            document: self.document,
        };
        let there = reach.find(reference).map(Node::kind);
        let named = Target::of(reference).map(|target| target.kind);
        // Only a resource that is here shows what it is; a name says what somebody meant.
        let rule = if there.is_some() {
            Rule::ReferenceTarget
        } else {
            Rule::ReferenceName
        };
        for kind in there.or(named).into_iter().chain(node.text("type")) {
            let is_known = self.definitions.resource(kind).is_some();
            let is_one = |target: &&Structure| self.definitions.is_a(kind, &target.name);
            if is_known && !targets.iter().any(is_one) {
                let mut names: Vec<&str> = targets.iter().map(|target| &*target.name).collect();
                names.dedup();
                self.wrong(place, rule, &names.join(", "));
            }
        }
    }

    fn extension(&mut self, node: &'a Node, place: &Trail, around: Around<'a>) {
        let url = node.text("url").unwrap_or_default();
        let above = around.above.filter(|_| url.contains(':'));
        let Some(above) = above else {
            // Inside another extension the names are its own; the outer one checks them.
            return;
        };
        let Some(known) = self
            .definitions
            .at(url)
            .filter(|known| &*known.name == "Extension")
        else {
            self.wrong(place, Rule::ExtensionNotChecked, address(url));
            return;
        };
        let may_stand = known.places.iter().any(|at| {
            !at.is_an_element
                || matches!(&*at.expression, "Element" | "Resource")
                || *at.expression == *above.rule.path
                || above.rule.same_as.as_deref() == Some(&*at.expression)
                || self.definitions.is_a(above.kind(), &at.expression)
        });
        if !may_stand && !known.places.is_empty() {
            self.wrong(place, Rule::ExtensionPlace, "");
        }
        self.narrow(node, known, &known.root, place, around);
    }

    /// What a profile asks for beyond the definition it narrows.
    fn narrow(
        &mut self,
        node: &'a Node,
        home: &'static Structure,
        rule: &'static Defined,
        place: &Trail,
        around: Around<'a>,
    ) {
        if self.budget.is_late() {
            return;
        }
        for constraint in &rule.constraints {
            if !constraints_of(node).any(|known| Arc::ptr_eq(known, constraint)) {
                self.constraint(node, constraint, place, around);
            }
        }
        self.value(node, rule, place, around);
        for inside in &rule.children {
            let children = || {
                node.children
                    .iter()
                    .filter(|child| child.name() == &*inside.name)
            };
            self.count(inside, children().count(), place);
            self.slices(node, home, inside, place);
        }
        let inner = Around {
            above: Some(node),
            ..around
        };
        self.each_child(node, place, |check, child, place| {
            let Some(inside) = rule.children.iter().find(|r| &*r.name == child.name()) else {
                return;
            };
            check.narrow(child, home, inside, place, inner);
            let Some(slicing) = &inside.slicing else {
                return;
            };
            let slice = inside.slices.iter().find_map(|slice| {
                match is_in_slice(child, home, slice, &slicing.by) {
                    Known::No => None,
                    is_in => Some((slice, is_in)),
                }
            });
            match slice {
                Some((slice, Known::Yes)) => {
                    check.narrow(child, home, slice, place, inner);
                    let profiles = slice.types.iter().flat_map(|kind| &kind.profiles);
                    for profile in profiles.filter_map(|url| check.definitions.at(url)) {
                        check.narrow(child, profile, &profile.root, place, inner);
                    }
                }
                Some(_) => {}
                None if slicing.is_closed => check.wrong(place, Rule::OutsideSlices, ""),
                None => {}
            }
        });
    }

    fn slices(
        &mut self,
        node: &Node,
        home: &'static Structure,
        rule: &'static Defined,
        place: &Trail,
    ) {
        let Some(slicing) = &rule.slicing else {
            return;
        };
        for slice in &rule.slices {
            let (mut sure, mut perhaps) = (0, 0);
            for child in node
                .children
                .iter()
                .filter(|child| child.name() == &*rule.name)
            {
                match is_in_slice(child, home, slice, &slicing.by) {
                    Known::Yes => sure += 1,
                    Known::NotHere => perhaps += 1,
                    Known::No => {}
                }
            }
            let could_be =
                |count: usize| count >= slice.min && slice.max.is_none_or(|max| count <= max);
            if !could_be(sure) && (sure..=sure + perhaps).any(could_be) {
                let about = slice.slice.as_deref().unwrap_or_default();
                self.wrong(&place.to(&rule.name), Rule::ValueNotChecked, about);
            } else {
                self.count(slice, sure, place);
            }
        }
    }
}

/// The rules of the standard for an element: its own, those of the element it repeats
/// and those of its type, each once.
fn constraints_of(node: &Node) -> impl Iterator<Item = &'static Arc<Constraint>> {
    let repeated = Definitions::r4().repeated(node.home, node.rule);
    let own = &node.rule.constraints;
    let more = repeated.map_or(&[][..], |(_, rule)| &rule.constraints);
    let of_type = &node.kind.root.constraints;
    let is_new = |list: &'static [Arc<Constraint>], one: &Arc<Constraint>| {
        !list.iter().any(|known| Arc::ptr_eq(known, one))
    };
    own.iter()
        .chain(more.iter().filter(move |one| is_new(own, one)))
        .chain(
            of_type
                .iter()
                .filter(move |one| is_new(own, one) && is_new(more, one)),
        )
}

impl Known {
    fn from_missing(node: &Node) -> Self {
        if node.child("extension").is_some() || node.kind.kind == Kind::Primitive {
            Self::Yes
        } else {
            Self::No
        }
    }
}

/// An address out of the document, shown only when it is plainly an address.
fn address(url: &str) -> &str {
    let is_plain = |c: char| c.is_ascii_graphic();
    let is_one =
        url.starts_with("http://") || url.starts_with("https://") || url.starts_with("urn:");
    if is_one && url.len() <= 200 && url.chars().all(is_plain) && !url.contains(['?', '#', '@']) {
        url
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_that_takes_too_long_is_not_checked_and_not_kept() {
        let patient = r##"{"resourceType":"Patient","contact":[{"gender":"female"}]}"##;
        let root = crate::fhir::read(patient.as_bytes()).unwrap().root;
        let rules = |steps| -> Vec<Rule> {
            let found = check_within(&Budget::new(steps, None), &root, &Codes::default());
            found
                .unwrap()
                .into_iter()
                .map(|problem| problem.rule)
                .collect()
        };
        assert!(rules(steps_for(&root)).contains(&Rule::Constraint));
        assert!(!rules(steps_for(&root)).contains(&Rule::ConstraintNotChecked));
        assert!(!rules(5).contains(&Rule::Constraint));
        assert!(rules(5).contains(&Rule::ConstraintNotChecked));
    }
}
