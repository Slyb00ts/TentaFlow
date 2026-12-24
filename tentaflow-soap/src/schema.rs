//! The types of the messages, read from every XSD of a description at once.
//!
//! Named types may refer to each other in circles, so a type is a number in one
//! list and a name is resolved once. What this model cannot say (`any`, mixed
//! text, types chosen by the message, two different fields of one name) becomes
//! `Type::Xml`: a place for ready-made XML. A description is never refused for
//! a construct it uses in one corner.
//!
//! `Types::outline` writes the model back as one self-contained XSD of the
//! simple kind the schema check of the program understands. The names in it have
//! no namespaces, like the document `value` writes for the check.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::rc::Rc;

use roxmltree::Node;

use crate::files::{DescriptionError, XSD};
use crate::read::MAX_NAMESPACE_BYTES;
use crate::work::Work;
use crate::xml::escape;

type Xml<'a> = Node<'a, 'a>;
/// A name in a schema: its namespace and its local part.
type Name<'a> = (Option<&'a str>, &'a str);
pub type TypeId = usize;

pub const UNBOUNDED: u32 = u32::MAX;
/// How long a chain of types built on each other may be: it is followed by a
/// function that calls itself.
const MAX_CHAIN: usize = 32;
/// Longest name of an element.
const MAX_NAME: usize = 256;
/// The schema check takes no larger schema.
const MAX_OUTLINE: usize = 256 << 10;
const MAX_DOC_CHARS: usize = 500;
/// The schema check counts repetitions one by one; more than this many are
/// checked as "any number".
const COUNTED: u32 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QName {
    pub ns: Option<String>,
    pub local: String,
}

impl QName {
    pub fn new(ns: &str, local: &str) -> Self {
        QName {
            ns: Some(ns.to_string()).filter(|ns| !ns.is_empty()),
            local: local.to_string(),
        }
    }

    /// A name from a description, or `None` when no element can be called that:
    /// it goes into the tags of a message as it is.
    pub(crate) fn declared(ns: &str, local: &str) -> Option<Self> {
        let fits = is_ncname(local) && local.len() <= MAX_NAME && ns.len() <= MAX_NAMESPACE_BYTES;
        fits.then(|| QName::new(ns, local))
    }
}

/// A name without a prefix, as the standard of XML namespaces has it.
fn is_ncname(name: &str) -> bool {
    let start = |c: char| {
        matches!(c, 'A'..='Z' | '_' | 'a'..='z' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}'
            | '\u{f8}'..='\u{2ff}' | '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}'
            | '\u{200c}'..='\u{200d}' | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}'
            | '\u{3001}'..='\u{d7ff}' | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}'
            | '\u{10000}'..='\u{effff}')
    };
    let inside = |c: char| {
        start(c)
            || matches!(c, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}'
                | '\u{203f}'..='\u{2040}')
    };
    name.starts_with(start) && name.chars().all(inside)
}

/// The kinds of plain values, as XSD names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Boolean,
    /// Whole numbers of every size.
    Integer,
    Decimal,
    Float,
    Date,
    DateTime,
    Time,
    Base64,
    /// The remaining built-in types, which are texts of some form.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Simple {
    pub kind: Kind,
    /// Name of the built-in type everything is based on.
    pub base: &'static str,
    /// The restrictions, base-most first.
    pub steps: Vec<Facets>,
    /// Values separated by spaces.
    pub list: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facets {
    /// `(name, value)` of every facet, in the order of the schema.
    pub list: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Simple(Simple),
    Complex(Complex),
    Xml,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Complex {
    pub attributes: Vec<Attribute>,
    pub content: Content,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Content {
    #[default]
    Empty,
    Text(Simple),
    Group(Group),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub name: QName,
    /// Its key in a value: its name, or `_name` when an element has that one.
    pub key: String,
    pub simple: Simple,
    pub required: bool,
    pub doc: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Sequence,
    Choice,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub order: Order,
    pub min: u32,
    pub max: u32,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Element(Element),
    Group(Group),
    /// Elements the schema does not name.
    Any,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub name: QName,
    pub ty: TypeId,
    pub min: u32,
    pub max: u32,
    pub nillable: bool,
    pub doc: String,
}

impl Element {
    pub(crate) fn once(name: QName, ty: TypeId) -> Element {
        Element {
            name,
            ty,
            min: 1,
            max: 1,
            nillable: false,
            doc: String::new(),
        }
    }
}

/// The built-in types a value may be based on, with the kind of each.
const BUILTIN: &[(&str, Kind)] = &[
    ("string", Kind::Text),
    ("normalizedString", Kind::Text),
    ("token", Kind::Text),
    ("boolean", Kind::Boolean),
    ("integer", Kind::Integer),
    ("long", Kind::Integer),
    ("int", Kind::Integer),
    ("short", Kind::Integer),
    ("byte", Kind::Integer),
    ("nonNegativeInteger", Kind::Integer),
    ("positiveInteger", Kind::Integer),
    ("nonPositiveInteger", Kind::Integer),
    ("negativeInteger", Kind::Integer),
    ("unsignedLong", Kind::Integer),
    ("unsignedInt", Kind::Integer),
    ("unsignedShort", Kind::Integer),
    ("unsignedByte", Kind::Integer),
    ("decimal", Kind::Decimal),
    ("double", Kind::Float),
    ("float", Kind::Float),
    ("date", Kind::Date),
    ("dateTime", Kind::DateTime),
    ("time", Kind::Time),
    ("base64Binary", Kind::Base64),
    ("hexBinary", Kind::Other),
    ("anyURI", Kind::Other),
    ("duration", Kind::Other),
    ("gYear", Kind::Other),
    ("gYearMonth", Kind::Other),
    ("gMonth", Kind::Other),
    ("gMonthDay", Kind::Other),
    ("gDay", Kind::Other),
    ("language", Kind::Other),
    ("Name", Kind::Other),
    ("NCName", Kind::Other),
    ("NMTOKEN", Kind::Other),
    ("ID", Kind::Other),
    ("IDREF", Kind::Other),
    ("QName", Kind::Other),
];

const FACETS: &[&str] = &[
    "length",
    "minLength",
    "maxLength",
    "pattern",
    "enumeration",
    "minInclusive",
    "maxInclusive",
    "minExclusive",
    "maxExclusive",
    "totalDigits",
    "fractionDigits",
];

impl Simple {
    pub fn builtin(name: &str) -> Option<Simple> {
        let (base, kind) = BUILTIN.iter().find(|(known, _)| *known == name)?;
        Some(Simple {
            kind: *kind,
            base,
            steps: Vec::new(),
            list: false,
        })
    }

    pub fn text() -> Simple {
        Simple::builtin("string").expect("a built-in type")
    }

    /// The values the innermost restriction allows, if it names them.
    pub fn choices(&self) -> Vec<&str> {
        let named = |step: &Facets| step.list.iter().any(|(name, _)| *name == "enumeration");
        let last = self.steps.iter().rev().find(|step| named(step));
        last.map_or(Vec::new(), |step| step.all("enumeration").collect())
    }

    /// The narrowest value of a facet that counts something.
    pub fn number(&self, facet: &str) -> Option<u32> {
        let last = self.steps.iter().rev();
        last.filter_map(|step| step.all(facet).next()?.parse().ok())
            .next()
    }
}

impl Facets {
    fn all<'f>(&'f self, facet: &'f str) -> impl Iterator<Item = &'f str> {
        let matching = self.list.iter().filter(move |(name, _)| *name == facet);
        matching.map(|(_, value)| value.as_str())
    }
}

// ----- the schemas as they stand in the files -----

/// One schema document under the namespace it is used for. A file without a
/// namespace of its own takes the one of the schema that includes it.
#[derive(Debug, Clone, Copy)]
struct Place<'a> {
    node: Xml<'a>,
    target: Option<&'a str>,
}

impl<'a> Place<'a> {
    fn at(self, node: Xml<'a>) -> Self {
        Place { node, ..self }
    }

    fn root(self) -> Xml<'a> {
        let is_schema = |node: &Xml<'a>| node.has_tag_name((XSD, "schema"));
        self.node.ancestors().find(is_schema).unwrap_or(self.node)
    }

    /// The name in an attribute such as `type="tns:Adres"`.
    fn name(self, attribute: &str) -> Option<Name<'a>> {
        self.qname(self.node.attribute(attribute)?)
    }

    fn qname(self, text: &'a str) -> Option<Name<'a>> {
        let (ns, local) = qname(self.node, text)?;
        // What an included file without a namespace says about itself.
        let own = ns.is_none() && self.root().attribute("targetNamespace").is_none();
        Some((if own { self.target } else { ns }, local))
    }

    fn children(self) -> impl Iterator<Item = Place<'a>> {
        let ours = |node: &Xml<'a>| node.tag_name().namespace() == Some(XSD);
        self.node
            .children()
            .filter(ours)
            .map(move |node| self.at(node))
    }

    fn child(self, name: &str) -> Option<Place<'a>> {
        self.children().find(|place| place.is(name))
    }

    fn is(self, name: &str) -> bool {
        self.node.tag_name().name() == name
    }

    fn flag(self, attribute: &str) -> bool {
        matches!(self.node.attribute(attribute), Some("true" | "1"))
    }
}

/// A prefixed name where `node` stands.
pub(crate) fn qname<'a>(node: Xml<'a>, text: &'a str) -> Option<Name<'a>> {
    let text = text.trim();
    match text.split_once(':') {
        Some(("xml", local)) => Some((Some(roxmltree::NS_XML_URI), local)),
        Some((prefix, local)) => Some((Some(node.lookup_namespace_uri(Some(prefix))?), local)),
        None => {
            let ns = node.lookup_namespace_uri(None).filter(|ns| !ns.is_empty());
            Some((ns, text))
        }
    }
}

/// What it costs to look a name up, next to the step itself.
pub(crate) fn weight(name: Name<'_>) -> usize {
    (name.0.map_or(0, str::len) + name.1.len()) / 64
}

/// The text of a description for a person: one line, not too long.
pub(crate) fn words(node: Xml<'_>) -> String {
    let texts = node.descendants().filter(|node| node.is_text());
    let text: String = texts
        .filter_map(|node| node.text())
        .collect::<Vec<_>>()
        .join(" ");
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_DOC_CHARS {
        return line;
    }
    line.chars()
        .take(MAX_DOC_CHARS - 3)
        .chain("...".chars())
        .collect()
}

/// Every named thing of every schema.
#[derive(Default)]
pub(crate) struct Index<'a> {
    elements: HashMap<Name<'a>, Place<'a>>,
    types: HashMap<Name<'a>, Place<'a>>,
    groups: HashMap<Name<'a>, Place<'a>>,
    attributes: HashMap<Name<'a>, Place<'a>>,
    attribute_groups: HashMap<Name<'a>, Place<'a>>,
    /// Changed by `redefine`: neither version alone is right.
    redefined: HashSet<Name<'a>>,
}

impl<'a> Index<'a> {
    pub(crate) fn add(&mut self, schema: Xml<'a>, target: Option<&'a str>) {
        let place = Place {
            node: schema,
            target,
        };
        for child in place.children() {
            if child.is("redefine") {
                let named = child
                    .children()
                    .filter_map(|change| change.node.attribute("name"));
                self.redefined.extend(named.map(|name| (target, name)));
                continue;
            }
            let Some(name) = child.node.attribute("name") else {
                continue;
            };
            let list = match child.node.tag_name().name() {
                "element" => &mut self.elements,
                "complexType" | "simpleType" => &mut self.types,
                "group" => &mut self.groups,
                "attribute" => &mut self.attributes,
                "attributeGroup" => &mut self.attribute_groups,
                _ => continue,
            };
            list.entry((target, name)).or_insert(child);
        }
    }
}

// ----- from the files to the model -----

/// The model cannot say what stands here.
struct Unsaid;

pub(crate) struct Builder<'a> {
    index: Index<'a>,
    /// Everything that is built counts here, however it is asked for.
    work: Rc<Work>,
    types: Vec<Type>,
    known: HashMap<Name<'a>, TypeId>,
    /// Types with a number whose content is still to be read.
    waiting: VecDeque<(TypeId, Place<'a>)>,
}

impl<'a> Builder<'a> {
    pub(crate) fn new(index: Index<'a>, work: Rc<Work>) -> Self {
        Builder {
            index,
            work,
            types: vec![Type::Xml],
            known: HashMap::new(),
            waiting: VecDeque::new(),
        }
    }

    pub(crate) fn finish(mut self) -> Result<Types, DescriptionError> {
        while let Some((id, place)) = self.waiting.pop_front() {
            if self.work.is_spent() {
                break;
            }
            self.types[id] = self.definition(place).unwrap_or(Type::Xml);
        }
        // What was built last may lack a part.
        if self.work.is_spent() {
            return Err(DescriptionError::TooLarge);
        }
        Ok(Types { list: self.types })
    }

    fn spend(&self, units: usize) -> Result<(), Unsaid> {
        self.work.spend(units).then_some(()).ok_or(Unsaid)
    }

    /// The name in an attribute of `place`, to be looked up.
    fn refers(&self, place: Place<'a>, attribute: &str) -> Result<Option<Name<'a>>, Unsaid> {
        let name = place.name(attribute);
        self.spend(name.map_or(0, weight))?;
        Ok(name)
    }

    /// Counts a look at everything that stands in `place`.
    fn enter(&self, place: Place<'a>) -> Result<(), Unsaid> {
        self.spend(1 + place.node.children().count())
    }

    /// The element a message part names.
    pub(crate) fn global_element(&mut self, name: Name<'a>) -> Option<Element> {
        let place = *self.index.elements.get(&name)?;
        self.declared(place, place).ok()
    }

    /// An element no schema declares, around the parameters of a call.
    pub(crate) fn wrapper(&mut self, name: QName, parameters: Vec<Element>) -> Element {
        let content = if parameters.is_empty() {
            Content::Empty
        } else {
            Content::Group(Group {
                order: Order::Sequence,
                min: 1,
                max: 1,
                items: parameters.into_iter().map(Item::Element).collect(),
            })
        };
        let ty = self.push(Type::Complex(Complex {
            attributes: Vec::new(),
            content,
        }));
        Element::once(name, ty)
    }

    pub(crate) fn named(&mut self, name: Name<'a>) -> TypeId {
        if let Some(id) = self.known.get(&name) {
            return *id;
        }
        let id = if name.0 == Some(XSD) {
            match Simple::builtin(name.1) {
                Some(simple) => self.push(Type::Simple(simple)),
                None => 0,
            }
        } else {
            match self.index.types.get(&name) {
                Some(place) if !self.index.redefined.contains(&name) => {
                    let place = *place;
                    self.later(place)
                }
                _ => 0,
            }
        };
        self.known.insert(name, id);
        id
    }

    fn push(&mut self, ty: Type) -> TypeId {
        self.types.push(ty);
        self.types.len() - 1
    }

    fn later(&mut self, place: Place<'a>) -> TypeId {
        let id = self.push(Type::Xml);
        self.waiting.push_back((id, place));
        id
    }

    fn definition(&mut self, place: Place<'a>) -> Result<Type, Unsaid> {
        if place.is("simpleType") {
            return self.simple(place, 0).map(Type::Simple);
        }
        // A type the message has to choose a kind of.
        if place.flag("abstract") {
            return Err(Unsaid);
        }
        let mut complex = self.complex(place, 0)?;
        if let Content::Group(group) = &complex.content {
            let mut names = HashSet::new();
            distinct(group, false, &mut names)?;
            for attribute in &mut complex.attributes {
                if names.contains(attribute.name.local.as_str()) {
                    attribute.key.insert(0, '_');
                }
            }
        }
        Ok(Type::Complex(complex))
    }

    // ----- plain values -----

    fn simple(&mut self, place: Place<'a>, chain: usize) -> Result<Simple, Unsaid> {
        if chain > MAX_CHAIN {
            return Err(Unsaid);
        }
        self.enter(place)?;
        if let Some(restriction) = place.child("restriction") {
            let mut simple = match (
                self.refers(restriction, "base")?,
                restriction.child("simpleType"),
            ) {
                (Some(base), _) => self.simple_named(base, chain)?,
                (None, Some(inline)) => self.simple(inline, chain + 1)?,
                (None, None) => return Err(Unsaid),
            };
            simple.steps.extend(self.facets(restriction)?);
            return Ok(simple);
        }
        if let Some(list) = place.child("list") {
            let mut item = match (self.refers(list, "itemType")?, list.child("simpleType")) {
                (Some(item), _) => self.simple_named(item, chain)?,
                (None, Some(inline)) => self.simple(inline, chain + 1)?,
                (None, None) => return Err(Unsaid),
            };
            item.list = true;
            return Ok(item);
        }
        // A union takes values of several types; as a text it takes them all.
        place.child("union").map(|_| Simple::text()).ok_or(Unsaid)
    }

    fn simple_named(&mut self, name: Name<'a>, chain: usize) -> Result<Simple, Unsaid> {
        if name.0 == Some(XSD) {
            return match name.1 {
                "anySimpleType" | "anyAtomicType" => Ok(Simple::text()),
                "IDREFS" | "NMTOKENS" => Ok(Simple {
                    list: true,
                    ..Simple::text()
                }),
                other => Simple::builtin(other).ok_or(Unsaid),
            };
        }
        let place = *self.index.types.get(&name).ok_or(Unsaid)?;
        if self.index.redefined.contains(&name) {
            return Err(Unsaid);
        }
        if place.is("simpleType") {
            return self.simple(place, chain + 1);
        }
        match self.complex(place, chain + 1)?.content {
            Content::Text(simple) => Ok(simple),
            _ => Err(Unsaid),
        }
    }

    // ----- elements with content -----

    fn complex(&mut self, place: Place<'a>, chain: usize) -> Result<Complex, Unsaid> {
        if chain > MAX_CHAIN || place.flag("mixed") {
            return Err(Unsaid);
        }
        self.enter(place)?;
        if let Some(content) = place.child("simpleContent") {
            let derived = content
                .child("extension")
                .or_else(|| content.child("restriction"));
            let derived = derived.ok_or(Unsaid)?;
            let base = self.refers(derived, "base")?.ok_or(Unsaid)?;
            let is_complex = |place: &Place<'a>| place.is("complexType");
            let (mut attributes, mut simple) =
                match self.index.types.get(&base).copied().filter(is_complex) {
                    Some(_) => {
                        let whole = self.base(derived, chain)?;
                        let Content::Text(simple) = whole.content else {
                            return Err(Unsaid);
                        };
                        (whole.attributes, simple)
                    }
                    None => (Vec::new(), self.simple_named(base, chain)?),
                };
            simple.steps.extend(self.facets(derived)?);
            let own = self.attributes(derived, chain)?;
            self.merge(&mut attributes, own)?;
            return Ok(Complex {
                attributes,
                content: Content::Text(simple),
            });
        }
        if let Some(content) = place.child("complexContent") {
            if content.flag("mixed") {
                return Err(Unsaid);
            }
            return match (content.child("extension"), content.child("restriction")) {
                (Some(extension), _) => self.extended(extension, chain),
                (None, Some(restriction)) => self.restricted(restriction, chain),
                (None, None) => Err(Unsaid),
            };
        }
        Ok(Complex {
            attributes: self.attributes(place, chain)?,
            content: self.content(place, chain)?,
        })
    }

    fn base(&mut self, derived: Place<'a>, chain: usize) -> Result<Complex, Unsaid> {
        let name = self.refers(derived, "base")?.ok_or(Unsaid)?;
        if name == (Some(XSD), "anyType") {
            return Ok(Complex::default());
        }
        let base = *self.index.types.get(&name).ok_or(Unsaid)?;
        if self.index.redefined.contains(&name) {
            return Err(Unsaid);
        }
        self.complex(base, chain + 1)
    }

    /// The content of the base, then what the type adds.
    fn extended(&mut self, extension: Place<'a>, chain: usize) -> Result<Complex, Unsaid> {
        let mut whole = self.base(extension, chain)?;
        let own = self.attributes(extension, chain)?;
        self.merge(&mut whole.attributes, own)?;
        whole.content = match (whole.content, self.content(extension, chain)?) {
            (content, Content::Empty) | (Content::Empty, content) => content,
            (Content::Group(base), Content::Group(added)) => Content::Group(Group {
                order: Order::Sequence,
                min: 1,
                max: 1,
                items: vec![Item::Group(base), Item::Group(added)],
            }),
            _ => return Err(Unsaid),
        };
        Ok(whole)
    }

    /// A restriction repeats the content it keeps; attributes stay unless
    /// named again.
    fn restricted(&mut self, restriction: Place<'a>, chain: usize) -> Result<Complex, Unsaid> {
        let mut whole = self.base(restriction, chain)?;
        let own = self.attributes(restriction, chain)?;
        self.merge(&mut whole.attributes, own)?;
        whole.content = self.content(restriction, chain)?;
        Ok(whole)
    }

    fn content(&mut self, place: Place<'a>, chain: usize) -> Result<Content, Unsaid> {
        self.enter(place)?;
        for child in place.children() {
            if let Some(group) = self.group(child, chain)? {
                return Ok(if group.items.is_empty() {
                    Content::Empty
                } else {
                    Content::Group(group)
                });
            }
        }
        Ok(Content::Empty)
    }

    fn group(&mut self, place: Place<'a>, chain: usize) -> Result<Option<Group>, Unsaid> {
        if chain > MAX_CHAIN {
            return Err(Unsaid);
        }
        self.enter(place)?;
        let (min, max) = occurs(place.node);
        let order = match place.node.tag_name().name() {
            "sequence" => Order::Sequence,
            "choice" => Order::Choice,
            "all" => Order::All,
            "group" => {
                let name = self.refers(place, "ref")?.ok_or(Unsaid)?;
                let named = *self.index.groups.get(&name).ok_or(Unsaid)?;
                self.enter(named)?;
                for child in named.children() {
                    if let Some(group) = self.group(child, chain + 1)? {
                        return Ok(Some(Group { min, max, ..group }));
                    }
                }
                return Err(Unsaid);
            }
            _ => return Ok(None),
        };
        let mut items = Vec::new();
        for child in place.children() {
            if occurs(child.node).1 == 0 {
                continue;
            }
            match child.node.tag_name().name() {
                "element" => items.push(self.element(child)?),
                "any" => items.push(Item::Any),
                _ => items.extend(self.group(child, chain + 1)?.map(Item::Group)),
            }
        }
        Ok(Some(Group {
            order,
            min,
            max,
            items,
        }))
    }

    fn element(&mut self, place: Place<'a>) -> Result<Item, Unsaid> {
        let Some(name) = self.refers(place, "ref")? else {
            return Ok(Item::Element(self.declared(place, place)?));
        };
        Ok(match self.index.elements.get(&name).copied() {
            // Another element of its family stands here instead.
            Some(global) if global.flag("abstract") => Item::Any,
            Some(global) => Item::Element(self.declared(global, place)?),
            None => {
                let (min, max) = occurs(place.node);
                Item::Element(Element {
                    name: self.name(name.0, name.1)?,
                    ty: 0,
                    min,
                    max,
                    nillable: false,
                    doc: self.doc(place)?,
                })
            }
        })
    }

    fn name(&self, ns: Option<&str>, local: &str) -> Result<QName, Unsaid> {
        self.spend(weight((ns, local)))?;
        QName::declared(ns.unwrap_or_default(), local).ok_or(Unsaid)
    }

    /// The name of an element or an attribute in a message: a global one always
    /// has the namespace of its schema, a local one when the schema says so.
    fn local_name(&self, place: Place<'a>, default: &str) -> Result<QName, Unsaid> {
        let global = place.node.parent() == Some(place.root());
        let form = place
            .node
            .attribute("form")
            .or_else(|| place.root().attribute(default));
        let ns = place.target.filter(|_| global || form == Some("qualified"));
        self.name(ns, place.node.attribute("name").unwrap_or_default())
    }

    fn doc(&self, place: Place<'a>) -> Result<String, Unsaid> {
        self.enter(place)?;
        let text = place
            .child("annotation")
            .and_then(|note| note.child("documentation"));
        text.map_or(Ok(String::new()), |text| {
            self.spend(1 + text.node.range().len() / 64)?;
            Ok(words(text.node))
        })
    }

    fn facets(&self, restriction: Place<'a>) -> Result<Option<Facets>, Unsaid> {
        self.enter(restriction)?;
        let mut list = Vec::new();
        for child in restriction.children() {
            let name = FACETS.iter().find(|name| child.is(name));
            if let (Some(name), Some(value)) = (name, child.node.attribute("value")) {
                self.spend(1 + value.len() / 64)?;
                list.push((*name, value.to_string()));
            }
        }
        Ok((!list.is_empty()).then_some(Facets { list }))
    }

    /// Adds attributes to those of the base; one named again replaces it.
    fn merge(&self, list: &mut Vec<Attribute>, more: Vec<Attribute>) -> Result<(), Unsaid> {
        for attribute in more {
            self.spend(1 + list.len() / 8)?;
            list.retain(|other| other.name != attribute.name);
            list.push(attribute);
        }
        Ok(())
    }

    /// An element from its declaration; `used` says how often it occurs.
    fn declared(&mut self, place: Place<'a>, used: Place<'a>) -> Result<Element, Unsaid> {
        let name = self.local_name(place, "elementFormDefault")?;
        let (min, max) = occurs(used.node);
        let ty = match self.refers(place, "type")? {
            Some(name) => self.named(name),
            None => match place
                .child("complexType")
                .or_else(|| place.child("simpleType"))
            {
                Some(inline) => self.later(inline),
                None => 0,
            },
        };
        let mut doc = self.doc(used)?;
        if doc.is_empty() && place.node != used.node {
            doc = self.doc(place)?;
        }
        Ok(Element {
            name,
            ty,
            min,
            max,
            nillable: place.flag("nillable"),
            doc,
        })
    }

    fn attributes(&mut self, place: Place<'a>, chain: usize) -> Result<Vec<Attribute>, Unsaid> {
        if chain > MAX_CHAIN {
            return Err(Unsaid);
        }
        self.enter(place)?;
        let mut list = Vec::new();
        for child in place.children() {
            if child.is("attributeGroup") {
                let name = self.refers(child, "ref")?.ok_or(Unsaid)?;
                let group = *self.index.attribute_groups.get(&name).ok_or(Unsaid)?;
                let own = self.attributes(group, chain + 1)?;
                self.merge(&mut list, own)?;
            }
            if !child.is("attribute") {
                continue;
            }
            let declared = match self.refers(child, "ref")? {
                // `xml:lang` and its like, which nobody declares.
                Some((Some(ns), local))
                    if !self.index.attributes.contains_key(&(Some(ns), local)) =>
                {
                    let attribute = Attribute {
                        name: self.name(Some(ns), local)?,
                        key: local.to_string(),
                        simple: Simple::text(),
                        required: child.node.attribute("use") == Some("required"),
                        doc: self.doc(child)?,
                    };
                    self.merge(&mut list, vec![attribute])?;
                    continue;
                }
                Some(name) => *self.index.attributes.get(&name).ok_or(Unsaid)?,
                None => child,
            };
            // The type of an attribute may be broken and have attributes too, so
            // it goes on with the same chain.
            let simple = match (self.refers(declared, "type")?, declared.child("simpleType")) {
                (Some(name), _) => self.simple_named(name, chain + 1),
                (None, Some(inline)) => self.simple(inline, chain + 1),
                (None, None) => Ok(Simple::text()),
            };
            let name = self.local_name(declared, "attributeFormDefault")?;
            let attribute = Attribute {
                key: name.local.clone(),
                name,
                simple: simple.unwrap_or_else(|_| Simple::text()),
                required: child.node.attribute("use") == Some("required"),
                doc: self.doc(child)?,
            };
            if child.node.attribute("use") == Some("prohibited") {
                list.retain(|other: &Attribute| other.name != attribute.name);
            } else {
                self.merge(&mut list, vec![attribute])?;
            }
        }
        Ok(list)
    }
}

fn occurs(node: Xml<'_>) -> (u32, u32) {
    let read = |name| node.attribute(name).map(str::trim);
    let min: u32 = read("minOccurs").and_then(|n| n.parse().ok()).unwrap_or(1);
    let max = match read("maxOccurs") {
        Some("unbounded") => UNBOUNDED,
        Some(number) => number.parse().unwrap_or(UNBOUNDED),
        None => 1,
    };
    (min.min(max), max)
}

/// Refuses content that named fields cannot say: one name for two fields, and
/// repeated rows of several elements, where a missing one would move the values
/// of one row to another.
fn distinct<'g>(group: &'g Group, many: bool, names: &mut HashSet<&'g str>) -> Result<(), Unsaid> {
    let many = many || group.max > 1;
    if many && group.order != Order::Choice && group.items.len() > 1 {
        return Err(Unsaid);
    }
    for item in &group.items {
        match item {
            Item::Element(element) if !names.insert(&element.name.local) => return Err(Unsaid),
            Item::Group(group) => distinct(group, many, names)?,
            Item::Element(_) | Item::Any => {}
        }
    }
    Ok(())
}

// ----- the model -----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Types {
    list: Vec<Type>,
}

impl Types {
    pub fn get(&self, id: TypeId) -> &Type {
        &self.list[id]
    }

    /// An XSD of `element` alone, or `None` when nothing about it can be
    /// checked. Places for ready-made XML are empty elements in it.
    pub fn outline(&self, element: &Element) -> Option<String> {
        if matches!(self.get(element.ty), Type::Xml) {
            return None;
        }
        let mut outline = Outline {
            out: String::from("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">"),
            waiting: Vec::new(),
            seen: HashSet::new(),
            simple: 0,
        };
        outline.need(element.ty);
        let _ = write!(
            outline.out,
            "<xs:element name=\"{}\" type=\"t{}\"/>",
            element.name.local, element.ty
        );
        while let Some(id) = outline.waiting.pop() {
            outline.write(id, self.get(id));
            if outline.out.len() > MAX_OUTLINE {
                return None;
            }
        }
        outline.out.push_str("</xs:schema>");
        Some(outline.out)
    }
}

/// Writes the XSD of [`Types::outline`]: every type under a name of its own.
struct Outline {
    out: String,
    waiting: Vec<TypeId>,
    seen: HashSet<TypeId>,
    /// Number of the last simple type that has no `TypeId`.
    simple: usize,
}

impl Outline {
    fn need(&mut self, id: TypeId) {
        if self.seen.insert(id) {
            self.waiting.push(id);
        }
    }

    fn write(&mut self, id: TypeId, ty: &Type) {
        match ty {
            Type::Xml => {
                let _ = write!(self.out, "<xs:complexType name=\"t{id}\"/>");
            }
            Type::Simple(simple) => self.simple(&format!("t{id}"), simple),
            Type::Complex(complex) => {
                let attributes = self.attributes(&complex.attributes);
                let mut body = String::new();
                if let Content::Text(simple) = &complex.content {
                    let base = self.unnamed(simple);
                    let _ = write!(
                        body,
                        "<xs:simpleContent><xs:extension base=\"{base}\">{attributes}\
                         </xs:extension></xs:simpleContent>"
                    );
                } else {
                    if let Content::Group(group) = &complex.content {
                        self.group(&mut body, group, true);
                    }
                    body.push_str(&attributes);
                }
                let _ = write!(
                    self.out,
                    "<xs:complexType name=\"t{id}\">{body}</xs:complexType>"
                );
            }
        }
    }

    /// Declares a simple type and gives the name it got.
    fn unnamed(&mut self, simple: &Simple) -> String {
        if simple.list || simple.steps.is_empty() {
            return base_of(simple);
        }
        self.simple += 1;
        let name = format!("s{}", self.simple);
        self.simple(&name, simple);
        name
    }

    /// Each restriction is a type of its own, based on the one before it.
    fn simple(&mut self, name: &str, simple: &Simple) {
        let mut base = base_of(simple);
        let steps = match simple.list {
            // Whether each value of a list is right is left to the service.
            true => &[][..],
            false => simple.steps.as_slice(),
        };
        let (last, before) = match steps {
            [before @ .., last] => (Some(last), before),
            [] => (None, &[][..]),
        };
        for step in before {
            self.simple += 1;
            let name = format!("s{}", self.simple);
            self.restriction(&name, &base, Some((step, simple.kind)));
            base = name;
        }
        self.restriction(name, &base, last.map(|step| (step, simple.kind)));
    }

    fn restriction(&mut self, name: &str, base: &str, step: Option<(&Facets, Kind)>) {
        let _ = write!(
            self.out,
            "<xs:simpleType name=\"{name}\"><xs:restriction base=\"{base}\">"
        );
        for (facet, value) in step.iter().flat_map(|(step, _)| &step.list) {
            if self.out.len() > MAX_OUTLINE {
                break;
            }
            let text = step.is_some_and(|(_, kind)| kind == Kind::Text);
            let facets: &[&str] = match *facet {
                "length" if text => &["minLength", "maxLength"],
                "minLength" | "maxLength" if text => &[facet],
                "enumeration" => &[facet],
                "pattern" if is_checkable(value) => &[facet],
                // The service checks the rest itself.
                _ => &[],
            };
            for facet in facets {
                let _ = write!(self.out, "<xs:{facet} value=\"{}\"/>", escape(value));
            }
        }
        self.out.push_str("</xs:restriction></xs:simpleType>");
    }

    fn attributes(&mut self, attributes: &[Attribute]) -> String {
        let mut written = HashSet::new();
        let mut out = String::new();
        for attribute in attributes {
            if !written.insert(&attribute.name.local) {
                continue;
            }
            let ty = self.unnamed(&attribute.simple);
            let need = if attribute.required {
                "required"
            } else {
                "optional"
            };
            let _ = write!(
                out,
                "<xs:attribute name=\"{}\" type=\"{ty}\" use=\"{need}\"/>",
                attribute.name.local
            );
        }
        out
    }

    fn group(&mut self, out: &mut String, group: &Group, top: bool) {
        // The check takes `all` only around a whole content. Inside another
        // group the same elements are checked in any order and number.
        let (order, min, max) = match group.order {
            Order::Sequence => ("sequence", group.min, group.max),
            // The open place is not in the checked document.
            Order::Choice if group.items.contains(&Item::Any) => ("choice", 0, group.max),
            Order::Choice => ("choice", group.min, group.max),
            Order::All if top => ("all", group.min, group.max),
            Order::All => ("choice", 0, UNBOUNDED),
        };
        let _ = write!(out, "<xs:{order}{}>", counted(min, max));
        for item in &group.items {
            // Too large to be used, so the rest does not matter.
            if out.len() > MAX_OUTLINE {
                break;
            }
            match item {
                Item::Element(element) => {
                    self.need(element.ty);
                    // An element that may be `nil` is left out of the checked
                    // document, so there it may be missing.
                    let min = if element.nillable { 0 } else { element.min };
                    let _ = write!(
                        out,
                        "<xs:element name=\"{}\" type=\"t{}\"{}/>",
                        element.name.local,
                        element.ty,
                        counted(min, element.max)
                    );
                }
                Item::Group(group) => self.group(out, group, false),
                Item::Any => {}
            }
        }
        let _ = write!(out, "</xs:{order}>");
    }
}

/// The built-in type the check takes the values for. It knows no durations,
/// parts of a date, names or addresses: those are plain text to it, and so is
/// a list.
fn base_of(simple: &Simple) -> String {
    let plain = simple.list || matches!(simple.kind, Kind::Text | Kind::Other);
    let base = match plain && simple.base != "hexBinary" {
        true => "string",
        false => simple.base,
    };
    format!("xs:{base}")
}

fn counted(min: u32, max: u32) -> String {
    let min = min.min(COUNTED);
    match max {
        1 if min == 1 => String::new(),
        max if max > COUNTED => format!(" minOccurs=\"{min}\" maxOccurs=\"unbounded\""),
        max => format!(" minOccurs=\"{min}\" maxOccurs=\"{max}\""),
    }
}

/// Whether the schema check knows every construct of a pattern: it refuses
/// name and block classes, `\w` and one class taken out of another.
fn is_checkable(pattern: &str) -> bool {
    let mut escaped = false;
    for c in pattern.chars() {
        if escaped && matches!(c, 'i' | 'I' | 'c' | 'C' | 'w' | 'W' | 'p' | 'P') {
            return false;
        }
        escaped = c == '\\' && !escaped;
    }
    !pattern.contains("-[") && pattern.len() <= 500
}
