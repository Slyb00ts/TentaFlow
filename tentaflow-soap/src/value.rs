//! The content of a message as JSON, by the types of the description.
//!
//!   element                    a key with its local name
//!   repeated element           a list
//!   element around one list    the list itself (`ArrayOfString` and its like)
//!   attribute                  a key with its name, `_name` when an element has it
//!   text next to attributes    `value`
//!   empty on purpose (nil)     `null`
//!   ready-made XML             its text; what the schema does not name: `_xml`
//!
//! A number stays a text when JSON could not repeat it exactly. What a request
//! says is checked and nothing in it is dropped silently; an answer is read as
//! it came, with unknown elements under their names.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use base64::Engine as _;
use roxmltree::Node as Xml;
use serde_json::{Map, Number, Value};

use crate::read::{self, ReadError, MESSAGE};
use crate::schema::{
    Attribute, Complex, Content, Element, Group, Item, Kind, Order, Simple, Type, TypeId, Types,
};
use crate::work::Work;
use crate::xml::{self, escape, Node, XSI};

/// Key of the elements the schema leaves open.
const OPEN: &str = "_xml";
const MAX_DEPTH: usize = 90;
/// How far the list of fields for a person goes.
const FIELD_DEPTH: usize = 6;
const MAX_FIELDS: usize = 400;
/// A longer list of allowed values is nothing to choose from.
const MAX_CHOICES: usize = 200;
const MAX_CHOICE_BYTES: usize = 200;
/// Names an error lists when any of them would do.
const MAX_LISTED: usize = 20;
/// What the values of one answer may take together: XML inside a value repeats
/// the namespaces around it, so a small answer could become an enormous one.
const MAX_VALUE_BYTES: usize = 4 * MESSAGE.bytes;
/// What a value takes besides its text.
const ENTRY_BYTES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Reason {
    #[error("a value is required")]
    Missing,
    #[error("the message has no such field")]
    Unknown,
    #[error("this field does not go together with the others that are filled in")]
    NotTogether,
    #[error("only one value fits here, not a list")]
    OneValue,
    #[error("this field consists of named fields")]
    Fields,
    #[error("a plain value is needed here")]
    Plain,
    #[error("this is not a well-formed piece of XML")]
    Xml,
    #[error("the message is nested too deeply")]
    Deep,
}

/// Why a value cannot become the message; `field` is its dotted name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {reason}")]
pub struct ValueError {
    pub field: String,
    pub reason: Reason,
}

/// One value of a message, for a person who fills it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Dotted for a field inside another one.
    pub name: String,
    /// `string`, `boolean`, `integer`, `number`, `date`, `date-time`, `time`,
    /// `byte` (Base64), `object`, `array` or `xml`.
    pub kind: &'static str,
    pub required: bool,
    pub choices: Vec<String>,
    pub doc: String,
}

/// `element` as one field called `name`.
pub(crate) fn named_field(types: &Types, element: &Element, name: &str) -> Field {
    let mut fields = Vec::new();
    types.list_field(element, "", false, false, FIELD_DEPTH, &mut fields);
    Field {
        name: name.to_string(),
        ..fields.swap_remove(0)
    }
}

impl Types {
    /// The fields of a message, outermost first.
    pub fn fields(&self, element: &Element) -> Vec<Field> {
        let mut fields = Vec::new();
        match self.record(element.ty) {
            Some(complex) => self.list_fields(complex, "", true, 1, &mut fields),
            None => self.list_field(element, "", true, false, 1, &mut fields),
        }
        fields
    }

    /// A type with named fields.
    fn record(&self, id: TypeId) -> Option<&Complex> {
        match self.get(id) {
            Type::Complex(complex) if !matches!(complex.content, Content::Text(_)) => Some(complex),
            _ => None,
        }
    }

    /// The repeated element of a type that holds nothing else.
    fn list(&self, id: TypeId) -> Option<&Element> {
        let complex = self.record(id)?;
        let Content::Group(group) = &complex.content else {
            return None;
        };
        let (mut group, mut many) = (group, false);
        while complex.attributes.is_empty() {
            many |= group.max > 1;
            match group.items.as_slice() {
                [Item::Element(element)] if many || element.max > 1 => return Some(element),
                [Item::Group(inside)] => group = inside,
                _ => break,
            }
        }
        None
    }

    fn list_fields(
        &self,
        complex: &Complex,
        prefix: &str,
        required: bool,
        depth: usize,
        fields: &mut Vec<Field>,
    ) {
        for attribute in &complex.attributes {
            if fields.len() >= MAX_FIELDS {
                return;
            }
            fields.push(Field {
                name: format!("{prefix}{}", attribute.key),
                kind: kind(&attribute.simple),
                required: required && attribute.required,
                choices: choices(&attribute.simple),
                doc: attribute.doc.clone(),
            });
        }
        match &complex.content {
            Content::Empty => {}
            Content::Text(simple) => fields.push(Field {
                name: format!("{prefix}{}", text_key(complex)),
                kind: kind(simple),
                required,
                choices: choices(simple),
                doc: String::new(),
            }),
            Content::Group(group) => {
                self.group_fields(group, prefix, required, false, depth, fields)
            }
        }
    }

    fn group_fields(
        &self,
        group: &Group,
        prefix: &str,
        required: bool,
        many: bool,
        depth: usize,
        fields: &mut Vec<Field>,
    ) {
        let required = required && group.min > 0 && group.order != Order::Choice;
        let many = many || group.max > 1;
        for item in &group.items {
            if fields.len() >= MAX_FIELDS {
                return;
            }
            match item {
                Item::Element(element) => {
                    self.list_field(element, prefix, required, many, depth, fields)
                }
                Item::Group(group) => {
                    self.group_fields(group, prefix, required, many, depth, fields)
                }
                Item::Any => {
                    let name = format!("{prefix}{OPEN}");
                    if fields.iter().all(|field| field.name != name) {
                        fields.push(Field {
                            name,
                            kind: "xml",
                            required: false,
                            choices: Vec::new(),
                            doc: String::new(),
                        });
                    }
                }
            }
        }
    }

    fn list_field(
        &self,
        element: &Element,
        prefix: &str,
        required: bool,
        many: bool,
        depth: usize,
        fields: &mut Vec<Field>,
    ) {
        let name = format!("{prefix}{}", element.name.local);
        let required = required && element.min > 0 && !element.nillable;
        let many = many || element.max > 1 || self.list(element.ty).is_some();
        let (kind, choices) = match self.get(element.ty) {
            _ if many => ("array", Vec::new()),
            Type::Xml => ("xml", Vec::new()),
            Type::Simple(simple) => (kind(simple), choices(simple)),
            Type::Complex(_) => ("object", Vec::new()),
        };
        fields.push(Field {
            name: name.clone(),
            kind,
            required,
            choices,
            doc: element.doc.clone(),
        });
        if let (Type::Complex(complex), false) = (self.get(element.ty), many) {
            if depth < FIELD_DEPTH {
                self.list_fields(complex, &format!("{name}."), required, depth + 1, fields);
            }
        }
    }
}

fn kind(simple: &Simple) -> &'static str {
    match simple.kind {
        _ if simple.list => "string",
        Kind::Text | Kind::Other => "string",
        Kind::Boolean => "boolean",
        Kind::Integer => "integer",
        Kind::Decimal | Kind::Float => "number",
        Kind::Date => "date",
        Kind::DateTime => "date-time",
        Kind::Time => "time",
        Kind::Base64 => "byte",
    }
}

fn choices(simple: &Simple) -> Vec<String> {
    let choices = simple.choices();
    let long = |choice: &&str| choice.len() > MAX_CHOICE_BYTES;
    if choices.len() > MAX_CHOICES || choices.iter().any(long) {
        return Vec::new();
    }
    choices.into_iter().map(str::to_string).collect()
}

/// Every element of a content with whether it may occur more than once.
fn named(group: &Group) -> Vec<(&Element, bool)> {
    fn collect<'g>(group: &'g Group, many: bool, out: &mut Vec<(&'g Element, bool)>) {
        let many = many || group.max > 1;
        for item in &group.items {
            match item {
                Item::Element(element) => out.push((element, many || element.max > 1)),
                Item::Group(group) => collect(group, many, out),
                Item::Any => {}
            }
        }
    }
    let mut out = Vec::new();
    collect(group, false, &mut out);
    out
}

fn is_open(group: &Group) -> bool {
    group.items.iter().any(|item| match item {
        Item::Any => true,
        Item::Group(group) => is_open(group),
        Item::Element(_) => false,
    })
}

/// `value`, or another key when an attribute is called that.
fn text_key(complex: &Complex) -> &'static str {
    let free = |key: &&&str| {
        complex
            .attributes
            .iter()
            .all(|other| other.name.local != **key)
    };
    ["value", "text"]
        .iter()
        .find(free)
        .copied()
        .unwrap_or("_text")
}

// ----- JSON to XML -----

/// The element of a message with the fields of `value` in it.
pub(crate) fn write(
    types: &Types,
    element: &Element,
    value: &Value,
) -> Result<xml::Element, ValueError> {
    let writer = Writer { types };
    let empty = Value::Object(Map::new());
    let value = if value.is_null() { &empty } else { value };
    if types.record(element.ty).is_some() {
        return writer.element(element, value, "", 0);
    }
    // A message of one plain value: a key with the name of the element.
    let one = std::slice::from_ref(element);
    match write_each(types, one, value, "")?.pop() {
        Some(written) => Ok(written),
        None if element.nillable => Ok(xml::Element::new(element.name.clone()).nil()),
        None => Err(fail(&element.name.local, Reason::Missing)),
    }
}

/// The elements `value` has something for, each under its name.
pub(crate) fn write_each(
    types: &Types,
    elements: &[Element],
    value: &Value,
    path: &str,
) -> Result<Vec<xml::Element>, ValueError> {
    let writer = Writer { types };
    let empty = Map::new();
    let object = match value {
        Value::Null => &empty,
        Value::Object(object) => object,
        _ => return Err(fail(path, Reason::Fields)),
    };
    let known = |name: &str| elements.iter().any(|element| element.name.local == name);
    if let Some((name, _)) = object
        .iter()
        .find(|(name, value)| !value.is_null() && !known(name))
    {
        return Err(fail(&below(path, name), Reason::Unknown));
    }
    let mut written = Vec::new();
    for element in elements {
        let name = &element.name.local;
        let value = object
            .get(name)
            .filter(|value| !writer.is_blank(element.ty, value));
        if let Some(value) = value {
            written.push(writer.element(element, value, &below(path, name), 0)?);
        }
    }
    Ok(written)
}

/// For a message without content: nothing may be filled in.
pub(crate) fn nothing(value: &Value) -> Result<(), ValueError> {
    let object = value.as_object();
    match object.and_then(|object| object.iter().find(|(_, value)| !value.is_null())) {
        Some((name, _)) => Err(fail(name, Reason::Unknown)),
        None if object.is_some() || value.is_null() => Ok(()),
        None => Err(fail("", Reason::Fields)),
    }
}

fn fail(field: &str, reason: Reason) -> ValueError {
    ValueError {
        field: field.to_string(),
        reason,
    }
}

fn below(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}.{name}")
    }
}

/// The filled in fields of one element and which of them were written.
struct Given<'v> {
    object: &'v Map<String, Value>,
    path: &'v str,
    used: HashSet<String>,
}

impl<'v> Given<'v> {
    fn take(&mut self, key: &str) -> Option<&'v Value> {
        self.used.insert(key.to_string());
        self.object.get(key).filter(|value| !value.is_null())
    }
}

struct Writer<'t> {
    types: &'t Types,
}

impl Writer<'_> {
    fn element(
        &self,
        element: &Element,
        value: &Value,
        path: &str,
        depth: usize,
    ) -> Result<xml::Element, ValueError> {
        if depth > MAX_DEPTH {
            return Err(fail(path, Reason::Deep));
        }
        let mut out = xml::Element::new(element.name.clone());
        match self.types.get(element.ty) {
            Type::Xml => out.children.push(ready(value, path)?),
            Type::Simple(simple) => out = out.text(plain(simple, value, path)?),
            Type::Complex(complex) => {
                self.complex(&mut out, complex, element.ty, value, path, depth)?
            }
        }
        Ok(out)
    }

    fn complex(
        &self,
        out: &mut xml::Element,
        complex: &Complex,
        id: TypeId,
        value: &Value,
        path: &str,
        depth: usize,
    ) -> Result<(), ValueError> {
        if let (Some(item), Value::Array(_)) = (self.types.list(id), value) {
            return self.values(out, item, true, Some(value), true, path, depth);
        }
        let mut whole = Map::new();
        let object = match (value, &complex.content) {
            (Value::Object(object), _) => object,
            (value, Content::Text(_)) => {
                whole.insert(text_key(complex).to_string(), value.clone());
                &whole
            }
            _ => return Err(fail(path, Reason::Fields)),
        };
        let mut given = Given {
            object,
            path,
            used: HashSet::new(),
        };
        for attribute in &complex.attributes {
            let path = below(path, &attribute.key);
            let value = given
                .take(&attribute.key)
                .filter(|value| !is_blank(&attribute.simple, value));
            match value {
                Some(value) => out.attributes.push((
                    attribute.name.clone(),
                    plain(&attribute.simple, value, &path)?,
                )),
                None if attribute.required => return Err(fail(&path, Reason::Missing)),
                None => {}
            }
        }
        match &complex.content {
            Content::Empty => {}
            Content::Text(simple) => {
                let key = text_key(complex);
                let path = below(path, key);
                let value = given.take(key).unwrap_or(&Value::Null);
                let missing = value.is_null() && simple.kind != Kind::Text;
                if missing || is_blank(simple, value) && !value.is_null() {
                    return Err(fail(&path, Reason::Missing));
                }
                if !value.is_null() {
                    let text = plain(simple, value, &path)?;
                    out.children.push(Node::Text(text));
                }
            }
            Content::Group(group) => {
                self.group(out, group, &mut given, false, depth)?;
                if is_open(group) {
                    if let Some(value) = given.take(OPEN) {
                        out.children.push(ready(value, &below(path, OPEN))?);
                    }
                }
            }
        }
        let known = |key: &str| match &complex.content {
            Content::Group(group) => named(group)
                .iter()
                .any(|(other, _)| other.name.local == key),
            Content::Text(_) | Content::Empty => false,
        };
        for (key, value) in object {
            if !value.is_null() && !given.used.contains(key) {
                let reason = if known(key) {
                    Reason::NotTogether
                } else {
                    Reason::Unknown
                };
                return Err(fail(&below(path, key), reason));
            }
        }
        Ok(())
    }

    fn group(
        &self,
        out: &mut xml::Element,
        group: &Group,
        given: &mut Given<'_>,
        many: bool,
        depth: usize,
    ) -> Result<(), ValueError> {
        let many = many || group.max > 1;
        let filled = |item: &Item| self.is_filled(item, given.object);
        // One of the alternatives; a repeated choice takes all that are there.
        if group.order == Order::Choice && !many {
            let chosen = group.items.iter().find(|item| filled(item));
            return match chosen {
                Some(item) => self.item(out, item, given, false, true, depth),
                None if group.min == 0 || group.items.iter().any(may_be_empty) => Ok(()),
                None => {
                    let named = named(group);
                    let names = named.iter().map(|(e, _)| e.name.local.as_str());
                    let names: Vec<_> = names.take(MAX_LISTED).collect();
                    Err(fail(
                        &below(given.path, &names.join(" | ")),
                        Reason::Missing,
                    ))
                }
            };
        }
        let any = group.items.iter().any(filled);
        if group.min == 0 && !any {
            return Ok(());
        }
        let required = group.order != Order::Choice;
        for item in &group.items {
            self.item(out, item, given, many, required, depth)?;
        }
        Ok(())
    }

    fn item(
        &self,
        out: &mut xml::Element,
        item: &Item,
        given: &mut Given<'_>,
        many: bool,
        required: bool,
        depth: usize,
    ) -> Result<(), ValueError> {
        match item {
            Item::Element(element) => {
                let name = &element.name.local;
                let value = given.take(name);
                let path = below(given.path, name);
                let many = many || element.max > 1;
                self.values(out, element, many, value, required, &path, depth)
            }
            Item::Group(_) if !required && !self.is_filled(item, given.object) => Ok(()),
            Item::Group(group) => self.group(out, group, given, many, depth),
            Item::Any => Ok(()),
        }
    }

    /// Writes every value of one element.
    #[allow(clippy::too_many_arguments)]
    fn values(
        &self,
        out: &mut xml::Element,
        element: &Element,
        many: bool,
        value: Option<&Value>,
        required: bool,
        path: &str,
        depth: usize,
    ) -> Result<(), ValueError> {
        let one = value.map(std::slice::from_ref).unwrap_or_default();
        let list = match value {
            Some(Value::Array(list)) if many => list.as_slice(),
            Some(Value::Array(_))
                if self.types.list(element.ty).is_none() && !self.is_list(element.ty) =>
            {
                return Err(fail(path, Reason::OneValue));
            }
            _ => one,
        };
        let mut written = 0;
        for (index, value) in list.iter().enumerate() {
            let path = if many && list.len() > 1 {
                format!("{path}[{index}]")
            } else {
                path.to_string()
            };
            if !self.is_blank(element.ty, value) {
                let child = self.element(element, value, &path, depth + 1)?;
                out.children.push(Node::Element(child));
            } else if element.nillable && (many || element.min > 0) {
                let child = xml::Element::new(element.name.clone()).nil();
                out.children.push(Node::Element(child));
            } else if many {
                return Err(fail(&path, Reason::Missing));
            } else {
                continue;
            }
            written += 1;
        }
        if written == 0 && element.min > 0 && required {
            if !element.nillable {
                return Err(fail(path, Reason::Missing));
            }
            let child = xml::Element::new(element.name.clone()).nil();
            out.children.push(Node::Element(child));
        }
        Ok(())
    }

    fn is_list(&self, id: TypeId) -> bool {
        matches!(self.types.get(id), Type::Simple(simple) if simple.list)
    }

    fn is_blank(&self, id: TypeId, value: &Value) -> bool {
        match self.types.get(id) {
            Type::Simple(simple) => is_blank(simple, value),
            Type::Xml | Type::Complex(_) => value.is_null(),
        }
    }

    fn is_filled(&self, item: &Item, object: &Map<String, Value>) -> bool {
        match item {
            Item::Element(element) => {
                let value = object.get(&element.name.local);
                value.is_some_and(|value| !self.is_blank(element.ty, value))
            }
            Item::Group(group) => group.items.iter().any(|item| self.is_filled(item, object)),
            Item::Any => object.get(OPEN).is_some_and(|value| !value.is_null()),
        }
    }
}

fn may_be_empty(item: &Item) -> bool {
    match item {
        Item::Element(element) => element.min == 0,
        Item::Group(group) if group.min == 0 => true,
        Item::Group(group) if group.order == Order::Choice => group.items.iter().any(may_be_empty),
        Item::Group(group) => group.items.iter().all(may_be_empty),
        Item::Any => false,
    }
}

/// No value. An empty field of a form is one, unless the type takes any text.
fn is_blank(simple: &Simple, value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) if text.trim().is_empty() => {
            let choices = simple.choices();
            simple.kind != Kind::Text || !choices.is_empty() && !choices.contains(&text.as_str())
        }
        _ => false,
    }
}

fn plain(simple: &Simple, value: &Value, path: &str) -> Result<String, ValueError> {
    Ok(match value {
        Value::String(text) if simple.kind == Kind::Text => text.clone(),
        Value::String(text) => text.trim().to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => match number.as_f64() {
            // Whole numbers often come out of a calculation as `5.0`.
            Some(whole)
                if simple.kind == Kind::Integer
                    && number.is_f64()
                    && whole.fract() == 0.0
                    && whole.abs() < 9e15 =>
            {
                (whole as i64).to_string()
            }
            _ => number.to_string(),
        },
        Value::Array(list) if simple.list => {
            let one = Simple {
                list: false,
                ..simple.clone()
            };
            let texts: Result<Vec<_>, _> =
                list.iter().map(|value| plain(&one, value, path)).collect();
            texts?.join(" ")
        }
        Value::Null | Value::Array(_) | Value::Object(_) => return Err(fail(path, Reason::Plain)),
    })
}

/// XML somebody already has. Anything that does not look like XML is a text.
fn ready(value: &Value, path: &str) -> Result<Node, ValueError> {
    let text = plain(&Simple::text(), value, path)?;
    let trimmed = text.trim();
    if !(trimmed.starts_with('<') && trimmed.ends_with('>')) {
        return Ok(Node::Xml(escape(&text)));
    }
    // Inside an element there is no place for a declaration or a DTD.
    let content = match trimmed
        .strip_prefix("<?xml")
        .and_then(|rest| rest.split_once("?>"))
    {
        Some((_, content)) => content.trim(),
        None => trimmed,
    };
    read::parse(&format!("<x>{content}</x>"), &MESSAGE).map_err(|_| fail(path, Reason::Xml))?;
    Ok(Node::Xml(content.to_string()))
}

// ----- XML to JSON -----

/// Reads the values of one answer.
pub(crate) struct Reading<'t> {
    types: &'t Types,
    /// Bytes the values may still take.
    left: Work,
    shapes: RefCell<HashMap<TypeId, Rc<Shape<'t>>>>,
}

/// A type with fields, so prepared that an element costs what it holds and not
/// what its type could hold.
struct Shape<'t> {
    attributes: HashMap<(Option<&'t str>, &'t str), &'t Attribute>,
    /// The text next to the attributes, with its key.
    text: Option<(&'static str, &'t Simple)>,
    /// By name, with whether there may be more than one.
    elements: HashMap<&'t str, (&'t Element, bool)>,
    /// An empty list is a list too, so a flow can go through it.
    lists: Vec<&'t str>,
    open: bool,
}

impl<'t> Shape<'t> {
    fn of(complex: &'t Complex) -> Self {
        let named_so = |attribute: &'t Attribute| {
            let name = &attribute.name;
            ((name.ns.as_deref(), name.local.as_str()), attribute)
        };
        let mut shape = Shape {
            attributes: complex.attributes.iter().map(named_so).collect(),
            text: None,
            elements: HashMap::new(),
            lists: Vec::new(),
            open: false,
        };
        match &complex.content {
            Content::Empty => {}
            Content::Text(simple) => shape.text = Some((text_key(complex), simple)),
            Content::Group(group) => {
                let elements = named(group).into_iter();
                shape.elements = elements
                    .map(|(element, many)| (element.name.local.as_str(), (element, many)))
                    .collect();
                if group.order != Order::Choice {
                    let lists = group.items.iter().filter_map(|item| match item {
                        Item::Element(element) if group.max > 1 || element.max > 1 => {
                            Some(element.name.local.as_str())
                        }
                        _ => None,
                    });
                    shape.lists = lists.collect();
                }
                shape.open = is_open(group);
            }
        }
        shape
    }
}

impl<'t> Reading<'t> {
    pub fn new(types: &'t Types) -> Self {
        Reading {
            types,
            left: Work::new(MAX_VALUE_BYTES),
            shapes: RefCell::default(),
        }
    }

    /// The value of the element a message carries.
    pub fn message(&self, element: &Element, node: Xml<'_, '_>) -> Result<Value, ReadError> {
        match self.types.record(element.ty) {
            Some(complex) if !is_nil(node) => self.record(element.ty, complex, node),
            Some(_) => Ok(Value::Object(Map::new())),
            None => {
                let value = self.named(element, node)?;
                Ok(Value::Object(Map::from_iter([(
                    element.name.local.clone(),
                    value,
                )])))
            }
        }
    }

    /// The value of an element whose name is known from elsewhere.
    pub fn named(&self, element: &Element, node: Xml<'_, '_>) -> Result<Value, ReadError> {
        self.content(element.ty, node)
    }

    fn take(&self, bytes: usize) -> Result<(), ReadError> {
        self.left
            .spend(bytes)
            .then_some(())
            .ok_or(ReadError::TooLarge)
    }

    fn text(&self, node: Xml<'_, '_>) -> Result<String, ReadError> {
        let text = text(node);
        self.take(text.len())?;
        Ok(text)
    }

    fn content(&self, id: TypeId, node: Xml<'_, '_>) -> Result<Value, ReadError> {
        self.take(ENTRY_BYTES)?;
        if is_nil(node) {
            return Ok(Value::Null);
        }
        match self.types.get(id) {
            Type::Xml => self.unknown(node),
            Type::Simple(simple) => Ok(typed(simple, &self.text(node)?)),
            Type::Complex(complex) => {
                let Some(item) = self.types.list(id) else {
                    return self.record(id, complex, node);
                };
                let children = node.children().filter(Xml::is_element);
                children.map(|child| self.content(item.ty, child)).collect()
            }
        }
    }

    fn shape(&self, id: TypeId, complex: &'t Complex) -> Rc<Shape<'t>> {
        let mut shapes = self.shapes.borrow_mut();
        let shape = shapes
            .entry(id)
            .or_insert_with(|| Rc::new(Shape::of(complex)));
        shape.clone()
    }

    fn record(
        &self,
        id: TypeId,
        complex: &'t Complex,
        node: Xml<'_, '_>,
    ) -> Result<Value, ReadError> {
        let shape = self.shape(id, complex);
        let mut out = Map::new();
        for given in node.attributes() {
            if let Some(known) = shape.attributes.get(&(given.namespace(), given.name())) {
                self.take(ENTRY_BYTES + given.value().len())?;
                out.insert(known.key.clone(), typed(&known.simple, given.value()));
            }
        }
        if let Some((key, simple)) = shape.text {
            out.insert(key.to_string(), typed(simple, &self.text(node)?));
            return Ok(Value::Object(out));
        }
        self.take(shape.lists.len() * ENTRY_BYTES)?;
        let lists = shape.lists.iter();
        out.extend(lists.map(|name| (name.to_string(), Value::Array(Vec::new()))));
        let mut rest = String::new();
        for child in node.children().filter(Xml::is_element) {
            let name = child.tag_name().name();
            match shape.elements.get(name) {
                Some((element, many)) => add(&mut out, name, self.named(element, child)?, *many),
                None if shape.open => rest.push_str(&self.whole(child)?),
                // An answer may carry more than its description says.
                None => add(&mut out, name, self.unknown(child)?, false),
            }
        }
        if !rest.is_empty() {
            out.insert(OPEN.to_string(), Value::String(rest));
        }
        Ok(Value::Object(out))
    }

    /// What the description does not say anything about: a text, or the XML
    /// inside.
    pub fn unknown(&self, node: Xml<'_, '_>) -> Result<Value, ReadError> {
        self.take(ENTRY_BYTES)?;
        if is_nil(node) {
            return Ok(Value::Null);
        }
        if !node.children().any(|child| child.is_element()) {
            return Ok(Value::String(self.text(node)?));
        }
        let mut out = String::new();
        for child in node.children() {
            if child.is_element() {
                out.push_str(&self.whole(child)?);
            } else if let Some(text) = child.text().filter(|_| child.is_text()) {
                let text = escape(text);
                self.take(text.len())?;
                out.push_str(&text);
            }
        }
        Ok(Value::String(out.trim().to_string()))
    }

    /// An element as it stood in the message, with the namespaces it takes from
    /// the elements around it.
    fn whole(&self, node: Xml<'_, '_>) -> Result<String, ReadError> {
        let source = &node.document().input_text()[node.range()];
        self.take(source.len())?;
        let name_end = source
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(source.len());
        let (name, rest) = source.split_at(name_end);
        let own = own_prefixes(rest);
        let mut out = String::from(name);
        for namespace in node.namespaces() {
            let prefix = namespace.name();
            if prefix == Some("xml") || own.contains(&prefix) {
                continue;
            }
            let colon = if prefix.is_some() { ":" } else { "" };
            let prefix = prefix.unwrap_or("");
            let declared = format!(" xmlns{colon}{prefix}=\"{}\"", escape(namespace.uri()));
            self.take(declared.len())?;
            out.push_str(&declared);
        }
        Ok(out + rest)
    }
}

fn is_nil(node: Xml<'_, '_>) -> bool {
    matches!(
        node.attribute((XSI, "nil")).map(str::trim),
        Some("true" | "1")
    )
}

/// A second value under a name that should have one makes a list of them.
fn add(out: &mut Map<String, Value>, name: &str, value: Value, many: bool) {
    match out.get_mut(name) {
        None if many => {
            out.insert(name.to_string(), Value::Array(vec![value]));
        }
        None => {
            out.insert(name.to_string(), value);
        }
        Some(Value::Array(list)) => list.push(value),
        Some(first) => *first = Value::Array(vec![first.take(), value]),
    }
}

/// All the text of an element, also when it came in pieces.
pub(crate) fn text(node: Xml<'_, '_>) -> String {
    node.children()
        .filter(Xml::is_text)
        .filter_map(|text| text.text())
        .collect()
}

fn typed(simple: &Simple, text: &str) -> Value {
    if simple.kind == Kind::Text || simple.list {
        return Value::String(text.to_string());
    }
    let text = text.trim();
    let number = match simple.kind {
        Kind::Boolean => match text {
            "true" | "1" => return Value::Bool(true),
            "false" | "0" => return Value::Bool(false),
            _ => None,
        },
        Kind::Integer => whole_number(text),
        Kind::Decimal => decimal(text),
        Kind::Float => text.parse().ok().and_then(Number::from_f64),
        Kind::Base64 => return Value::String(text.split_whitespace().collect()),
        _ => None,
    };
    number.map_or_else(|| Value::String(text.to_string()), Value::Number)
}

fn whole_number(text: &str) -> Option<Number> {
    let number: i64 = text.parse().ok()?;
    (number.to_string() == text).then(|| number.into())
}

/// Fifteen digits are what a JSON number keeps in every program.
fn decimal(text: &str) -> Option<Number> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let whole = whole.strip_prefix('-').unwrap_or(whole);
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let plain = digits(whole) && digits(fraction) && whole.len() + fraction.len() <= 15;
    if !plain || whole.is_empty() || whole.len() > 1 && whole.starts_with('0') {
        return None;
    }
    if fraction.is_empty() {
        return whole_number(text);
    }
    Number::from_f64(text.parse().ok()?)
}

/// The prefixes a start tag declares itself; `tag` begins after its name.
fn own_prefixes(tag: &str) -> Vec<Option<&str>> {
    let mut own = Vec::new();
    let mut rest = tag.trim_start();
    while !rest.starts_with(['>', '/']) {
        let Some((name, after)) = rest.split_once('=') else {
            break;
        };
        match name.trim().split_once(':') {
            Some(("xmlns", prefix)) => own.push(Some(prefix)),
            None if name.trim() == "xmlns" => own.push(None),
            _ => {}
        }
        let after = after.trim_start();
        let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            break;
        };
        let Some((_, after)) = after[1..].split_once(quote) else {
            break;
        };
        rest = after.trim_start();
    }
    own
}

/// Bytes as a Base64 value of a message.
pub(crate) fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
