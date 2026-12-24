// ===== File: fhir/definitions.rs - what resources and types are made of =====
//
// The official definitions travel inside the program as they are published (see
// data/NOTICE.md) and are read once, when somebody first needs them. No code is made
// from them, so they cost nothing to build and a new edition is a new file.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::sync::{Arc, OnceLock};

use regex::Regex;
use serde_json::Value;

use super::codes::{Codes, RawSystem, RawValueSet};
use super::fhirpath::{Expression, Unread};
use super::raw::{self, RawElement, RawStructure};

pub const FHIR: &str = "http://hl7.org/fhir/StructureDefinition/";
static R4: &[u8] = include_bytes!("../../data/fhir-r4.ndjson.zst");

pub struct Definitions {
    /// By their canonical address.
    structures: HashMap<Box<str>, Structure>,
    pub codes: Codes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primitive,
    Complex,
    Resource,
    /// A model of something that is not FHIR, such as a CDA document.
    Logical,
}

/// A resource, a type, or a profile that narrows one of them.
#[derive(Debug)]
pub struct Structure {
    pub url: Box<str>,
    /// `Patient`, `HumanName`, `string`; a profile has the name of what it narrows.
    pub name: Box<str>,
    pub kind: Kind,
    pub is_abstract: bool,
    pub base: Option<Box<str>>,
    /// How the text of a primitive type is written.
    pub form: Option<Regex>,
    /// Where an extension may stand; empty when it is not one.
    pub places: Vec<Place>,
    pub root: Rule,
}

#[derive(Debug)]
pub struct Place {
    pub is_an_element: bool,
    pub expression: Box<str>,
}

/// What the definition says about one element.
#[derive(Debug)]
pub struct Rule {
    /// `Patient.contact.name`.
    pub path: Box<str>,
    /// The last part of the path; of `value[x]` only `value`.
    pub name: Box<str>,
    /// Its name in a document has the type at the end, as in `valueQuantity`.
    pub is_choice: bool,
    pub min: usize,
    /// No limit when absent.
    pub max: Option<usize>,
    /// Whether the base type lets it stand many times: JSON writes a list then, even
    /// when a profile allows one.
    pub is_list: bool,
    pub types: Vec<TypeRef>,
    /// The element whose content it repeats, as `Questionnaire.item`.
    pub same_as: Option<Box<str>>,
    pub is_attribute: bool,
    pub is_modifier: bool,
    /// The value set its code has to be from.
    pub codes: Option<Box<str>>,
    pub constraints: Vec<Arc<Constraint>>,
    pub demand: Option<Demand>,
    pub max_length: Option<usize>,
    pub children: Vec<Rule>,
    pub slicing: Option<Slicing>,
    pub slice: Option<Box<str>>,
    pub slices: Vec<Rule>,
}

#[derive(Debug, Clone)]
pub struct TypeRef {
    pub code: Box<str>,
    pub profiles: Vec<Box<str>>,
    /// What a reference may lead to.
    pub targets: Vec<Box<str>>,
}

#[derive(Debug)]
pub struct Constraint {
    pub key: Box<str>,
    pub is_error: bool,
    pub human: Box<str>,
    pub expression: Result<Expression, Unread>,
}

/// A value the element must have.
#[derive(Debug)]
pub enum Demand {
    /// Exactly this.
    Fixed(Value),
    /// At least this.
    Pattern(Value),
    /// A code of a dictionary that is not a part of the program.
    LeftOut,
}

#[derive(Debug)]
pub struct Slicing {
    pub by: Vec<Discriminator>,
    pub is_closed: bool,
    pub is_ordered: bool,
}

#[derive(Debug)]
pub struct Discriminator {
    pub kind: Told,
    pub path: Box<str>,
}

/// What tells the slices apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    ByValue,
    ByExistence,
    ByType,
    ByProfile,
}

impl Definitions {
    /// FHIR R4, 4.0.1.
    pub fn r4() -> &'static Self {
        static READ: OnceLock<Definitions> = OnceLock::new();
        READ.get_or_init(|| Self::packed(R4))
    }

    /// The published definitions, one resource a line, as the program carries them.
    pub fn published_r4() -> &'static [u8] {
        R4
    }

    fn packed(packed: &[u8]) -> Self {
        // The data is a part of the program; the tests read all of it.
        Self::read(packed).expect("the packed definitions of the program read")
    }

    fn read(packed: &[u8]) -> Result<Self, Box<dyn std::error::Error>> {
        let mut lines = BufReader::new(zstd::Decoder::new(packed)?);
        let mut line = String::new();
        let mut structures = HashMap::new();
        let mut codes = Codes::default();
        let mut constraints = Constraints::default();
        while lines.read_line(&mut line)? > 0 {
            match raw::kind_of(&line) {
                "StructureDefinition" => {
                    let raw: RawStructure = serde_json::from_str(&line)?;
                    structures.insert(raw.url.clone(), Structure::from(raw, &mut constraints)?);
                }
                "ValueSet" => codes.add_set(serde_json::from_str::<RawValueSet>(&line)?),
                "CodeSystem" => codes.add_system(serde_json::from_str::<RawSystem>(&line)?),
                _ => {}
            }
            line.clear();
        }
        Ok(Self { structures, codes })
    }

    /// A definition by its address, with or without a version after `|`.
    pub fn at(&self, url: &str) -> Option<&Structure> {
        let url = url.split('|').next().unwrap_or(url);
        self.structures.get(url)
    }

    /// The definition of a type by its name in the standard, never a profile of it.
    pub fn of(&self, name: &str) -> Option<&Structure> {
        if name.contains(':') {
            return self.at(name);
        }
        self.at(&format!("{FHIR}{name}"))
    }

    pub fn all(&self) -> impl Iterator<Item = &Structure> {
        self.structures.values()
    }

    /// A resource somebody can write, not the abstract `DomainResource`.
    pub fn resource(&self, name: &str) -> Option<&Structure> {
        self.of(name)
            .filter(|found| found.kind == Kind::Resource && !found.is_abstract)
    }

    /// Whether a type is another one or is built on it.
    pub fn is_a(&self, name: &str, wanted: &str) -> bool {
        let mut at = self.of(name);
        while let Some(structure) = at {
            if &*structure.name == wanted {
                return true;
            }
            at = structure.base.as_deref().and_then(|base| self.at(base));
        }
        name == wanted
    }

    /// The element whose content another one repeats: a question inside a question.
    pub fn repeated<'a>(
        &'a self,
        home: &'a Structure,
        rule: &'a Rule,
    ) -> Option<(&'a Structure, &'a Rule)> {
        let path = rule.same_as.as_deref()?;
        let owner = self.of(&home.name).unwrap_or(home);
        [home, owner].into_iter().find_map(|home| {
            let found = home.find(path)?;
            (!found.children.is_empty()).then_some((home, found))
        })
    }

    /// The elements inside an element: given in place, taken from another element, or
    /// those of its type.
    pub fn inside<'a>(
        &'a self,
        home: &'a Structure,
        rule: &'a Rule,
        kind: &str,
    ) -> (&'a Structure, &'a [Rule]) {
        if !rule.children.is_empty() {
            return (home, &rule.children);
        }
        if let Some((home, found)) = self.repeated(home, rule) {
            return (home, &found.children);
        }
        match self.of(kind) {
            Some(structure) => (structure, &structure.root.children),
            None => (home, &[]),
        }
    }
}

/// The patterns of the standard know four kinds of white space. For the reader of
/// patterns here a space that keeps words together is one as well, and names have it.
pub(super) fn plain_spaces(pattern: &str) -> String {
    pattern
        .replace(r"\S", r"[^ \t\r\n]")
        .replace(r"\s", r"[ \t\r\n]")
}

/// The same few hundred rules stand on tens of thousands of elements.
#[derive(Default)]
struct Constraints(HashMap<(Box<str>, Box<str>), Arc<Constraint>>);

impl Constraints {
    fn shared(&mut self, raw: raw::RawConstraint) -> Arc<Constraint> {
        let expression = raw.expression.unwrap_or_default();
        let read = || {
            Arc::new(Constraint {
                key: raw.key.clone(),
                is_error: &*raw.severity == "error",
                human: raw.human,
                expression: Expression::read(&expression),
            })
        };
        let key = (raw.key.clone(), expression.clone());
        self.0.entry(key).or_insert_with(read).clone()
    }
}

impl Structure {
    fn from(raw: RawStructure, constraints: &mut Constraints) -> Result<Self, regex::Error> {
        let kind = match &*raw.kind {
            "primitive-type" => Kind::Primitive,
            "complex-type" => Kind::Complex,
            "resource" => Kind::Resource,
            _ => Kind::Logical,
        };
        let mut elements = raw.snapshot.element;
        let mut form = None;
        if kind == Kind::Primitive {
            let value = elements.iter().position(|e| e.id.ends_with(".value"));
            if let Some(at) = value {
                let written = elements.remove(at);
                let anchored = written
                    .form()
                    .map(|form| Regex::new(&format!("^(?:{})$", plain_spaces(form))));
                form = anchored.transpose()?;
            }
        }
        let mut elements = elements.into_iter().peekable();
        let first = elements.next().unwrap_or_default();
        let id = first.id.clone();
        let mut root = Rule::from(first, constraints);
        root.children = grow(&id, &mut elements, constraints);
        let place = |raw: raw::RawPlace| Place {
            is_an_element: &*raw.kind == "element",
            expression: raw.expression,
        };
        Ok(Self {
            name: raw::last_part(&raw.kind_name).into(),
            url: raw.url,
            kind,
            is_abstract: raw.is_abstract,
            base: raw.base,
            form,
            places: raw.context.into_iter().map(place).collect(),
            root,
        })
    }

    /// An element by its path, `Observation.component.code`.
    pub fn find(&self, path: &str) -> Option<&Rule> {
        let mut at = &self.root;
        for name in path.split('.').skip(1) {
            let name = name.strip_suffix("[x]").unwrap_or(name);
            at = at.children.iter().find(|rule| &*rule.name == name)?;
        }
        Some(at)
    }
}

/// The published list goes depth first, a slice right after the element it narrows.
fn grow(
    above: &str,
    rest: &mut std::iter::Peekable<std::vec::IntoIter<RawElement>>,
    constraints: &mut Constraints,
) -> Vec<Rule> {
    let mut rules: Vec<Rule> = Vec::new();
    let is_inside = |id: &str| id.strip_prefix(above).is_some_and(|id| id.starts_with('.'));
    while let Some(element) = rest.next_if(|element| is_inside(&element.id)) {
        let id = element.id.clone();
        let mut rule = Rule::from(element, constraints);
        rule.children = grow(&id, rest, constraints);
        match rules.last_mut() {
            Some(sliced) if rule.slice.is_some() && sliced.name == rule.name => {
                sliced.slices.push(rule);
            }
            _ => rules.push(rule),
        }
    }
    rules
}

impl Rule {
    fn from(raw: RawElement, constraints: &mut Constraints) -> Self {
        let last = raw.path.rsplit('.').next().unwrap_or_default();
        let name = last.strip_suffix("[x]");
        let base_max = raw.base.as_ref().map_or(&raw.max, |base| &base.max);
        Self {
            is_choice: name.is_some(),
            name: name.unwrap_or(last).into(),
            min: raw.min,
            max: raw.max.parse().ok(),
            is_list: !matches!(&**base_max, "1" | "0"),
            types: raw.types.into_iter().map(TypeRef::from).collect(),
            same_as: raw
                .same_as
                .map(|id| id.rsplit('#').next().unwrap_or(&id).into()),
            is_attribute: raw.representation.iter().any(|how| &**how == "xmlAttr"),
            is_modifier: raw.is_modifier,
            codes: raw.binding.and_then(raw::RawBinding::required),
            constraints: raw
                .constraint
                .into_iter()
                .map(|c| constraints.shared(c))
                .collect(),
            demand: raw.demand,
            max_length: raw.max_length,
            children: Vec::new(),
            slicing: raw.slicing.map(|slicing| Slicing {
                by: slicing
                    .discriminator
                    .into_iter()
                    .map(Discriminator::from)
                    .collect(),
                is_closed: &*slicing.rules == "closed",
                is_ordered: slicing.ordered,
            }),
            slice: raw.slice,
            slices: Vec::new(),
            path: raw.path,
        }
    }

    /// The type a name of this element carries: `Quantity` of `valueQuantity`.
    pub fn type_in(&self, name: &str) -> Option<&TypeRef> {
        if !self.is_choice {
            return self.types.first().filter(|_| name == &*self.name);
        }
        let end = name.strip_prefix(&*self.name)?;
        self.types.iter().find(|kind| {
            let mut letters = kind.code.chars();
            let first = letters.next().map(|first| first.to_ascii_uppercase());
            let mut written = end.chars();
            written.next() == first && first.is_some() && written.as_str() == letters.as_str()
        })
    }
}

impl From<raw::RawDiscriminator> for Discriminator {
    fn from(raw: raw::RawDiscriminator) -> Self {
        Self {
            kind: match &*raw.kind {
                "exists" => Told::ByExistence,
                "type" => Told::ByType,
                "profile" => Told::ByProfile,
                // R5 writes `position`; every other one compares values.
                _ => Told::ByValue,
            },
            path: raw.path,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// What the interpreter does not know would go through as "not checked" in every
    /// document, so a new edition of the standard has to turn this test red.
    #[test]
    fn every_rule_of_the_standard_can_be_counted() {
        let published = BufReader::new(zstd::Decoder::new(R4).unwrap());
        let mut expressions = HashSet::new();
        for line in published.lines() {
            let read: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let elements = read["snapshot"]["element"].as_array().cloned();
            for element in elements.into_iter().flatten() {
                for rule in element["constraint"].as_array().into_iter().flatten() {
                    let expression = rule["expression"].as_str();
                    expressions.insert(expression.expect("a rule has an expression").to_owned());
                }
            }
        }
        assert_eq!(expressions.len(), 201);
        for expression in expressions {
            assert!(Expression::read(&expression).is_ok(), "{expression}");
        }
        assert!(Definitions::r4().all().count() > 600);
    }
}
