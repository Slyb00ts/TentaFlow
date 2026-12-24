// ===== File: fhir/raw.rs - the parts of the published definitions the program reads =====

use std::fmt;

use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;

use super::definitions::{Demand, TypeRef};

const FHIR_TYPE: &str = "http://hl7.org/fhir/StructureDefinition/structuredefinition-fhir-type";
const WIDEST: &str = "http://hl7.org/fhir/StructureDefinition/elementdefinition-maxValueSet";
const REGEX: &str = "http://hl7.org/fhir/StructureDefinition/regex";

/// The kind of the resource in a line. The files that travel in the program begin each
/// with it.
pub(super) fn kind_of(line: &str) -> &str {
    let after = line.strip_prefix("{\"resourceType\":\"");
    after.and_then(|rest| rest.split('"').next()).unwrap_or("")
}

/// `http://hl7.org/fhirpath/System.String` and `Patient` alike.
pub(super) fn last_part(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

#[derive(Deserialize)]
pub(super) struct RawStructure {
    pub url: Box<str>,
    #[serde(rename = "type")]
    pub kind_name: Box<str>,
    pub kind: Box<str>,
    #[serde(rename = "abstract", default)]
    pub is_abstract: bool,
    #[serde(rename = "baseDefinition")]
    pub base: Option<Box<str>>,
    #[serde(default)]
    pub context: Vec<RawPlace>,
    pub snapshot: RawSnapshot,
}

#[derive(Deserialize)]
pub(super) struct RawPlace {
    #[serde(rename = "type")]
    pub kind: Box<str>,
    pub expression: Box<str>,
}

#[derive(Deserialize)]
pub(super) struct RawSnapshot {
    pub element: Vec<RawElement>,
}

#[derive(Default)]
pub(super) struct RawElement {
    pub id: Box<str>,
    pub path: Box<str>,
    pub slice: Option<Box<str>>,
    pub slicing: Option<RawSlicing>,
    pub min: usize,
    pub max: Box<str>,
    pub base: Option<RawBase>,
    pub same_as: Option<Box<str>>,
    pub types: Vec<RawType>,
    pub max_length: Option<usize>,
    pub binding: Option<RawBinding>,
    pub constraint: Vec<RawConstraint>,
    pub representation: Vec<Box<str>>,
    pub is_modifier: bool,
    pub demand: Option<Demand>,
}

impl RawElement {
    /// The pattern the text of a primitive type follows.
    pub fn form(&self) -> Option<&str> {
        let extensions = self.types.iter().flat_map(|kind| &kind.extension);
        extensions
            .filter(|e| &*e.url == REGEX)
            .find_map(|e| e.text.as_deref())
    }
}

/// By hand, because a demanded value stands under a name that ends with its type.
impl<'de> Deserialize<'de> for RawElement {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Element;

        impl<'de> Visitor<'de> for Element {
            type Value = RawElement;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("the definition of an element")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<RawElement, M::Error> {
                let mut read = RawElement::default();
                while let Some(key) = map.next_key::<&'de str>()? {
                    match key {
                        "id" => read.id = map.next_value()?,
                        "path" => read.path = map.next_value()?,
                        "sliceName" => read.slice = map.next_value()?,
                        "slicing" => read.slicing = map.next_value()?,
                        "min" => read.min = map.next_value()?,
                        "max" => read.max = map.next_value()?,
                        "base" => read.base = map.next_value()?,
                        "contentReference" => read.same_as = map.next_value()?,
                        "type" => read.types = map.next_value()?,
                        "maxLength" => read.max_length = map.next_value()?,
                        "binding" => read.binding = map.next_value()?,
                        "constraint" => read.constraint = map.next_value()?,
                        "representation" => read.representation = map.next_value()?,
                        "isModifier" => read.is_modifier = map.next_value()?,
                        _ if key.starts_with("fixed") || key.starts_with("pattern") => {
                            let value: Value = map.next_value()?;
                            read.demand = Some(if value.to_string().contains("\"masked\"") {
                                Demand::LeftOut
                            } else if key.starts_with("fixed") {
                                Demand::Fixed(value)
                            } else {
                                Demand::Pattern(value)
                            });
                        }
                        _ if key.starts_with("_fixed") => {
                            map.next_value::<IgnoredAny>()?;
                            read.demand = Some(Demand::LeftOut);
                        }
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(read)
            }
        }

        from.deserialize_map(Element)
    }
}

#[derive(Deserialize)]
pub(super) struct RawBase {
    pub max: Box<str>,
}

#[derive(Deserialize)]
pub(super) struct RawSlicing {
    #[serde(default)]
    pub discriminator: Vec<RawDiscriminator>,
    #[serde(default)]
    pub ordered: bool,
    #[serde(default)]
    pub rules: Box<str>,
}

#[derive(Deserialize)]
pub(super) struct RawDiscriminator {
    #[serde(rename = "type")]
    pub kind: Box<str>,
    pub path: Box<str>,
}

#[derive(Deserialize)]
pub(super) struct RawType {
    code: Box<str>,
    #[serde(default)]
    profile: Vec<Box<str>>,
    #[serde(rename = "targetProfile", default)]
    targets: Vec<Box<str>>,
    #[serde(default)]
    extension: Vec<RawExtension>,
}

#[derive(Deserialize)]
struct RawExtension {
    url: Box<str>,
    #[serde(alias = "valueUrl", alias = "valueString", alias = "valueCanonical")]
    text: Option<Box<str>>,
}

impl From<RawType> for TypeRef {
    fn from(raw: RawType) -> Self {
        let named = raw.extension.iter().find(|e| &*e.url == FHIR_TYPE);
        let code = named.and_then(|e| e.text.clone()).unwrap_or(raw.code);
        Self {
            code: match &*code {
                "http://hl7.org/fhirpath/System.String" => "string".into(),
                _ => code,
            },
            profiles: raw.profile,
            targets: raw.targets,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct RawBinding {
    strength: Box<str>,
    #[serde(rename = "valueSet")]
    value_set: Option<Box<str>>,
    #[serde(default)]
    extension: Vec<RawExtension>,
}

impl RawBinding {
    /// The value set the code has to be from. A recommended set can come with a wider
    /// one that is required.
    pub fn required(self) -> Option<Box<str>> {
        if &*self.strength == "required" {
            return self.value_set;
        }
        self.extension
            .into_iter()
            .find(|e| &*e.url == WIDEST)
            .and_then(|e| e.text)
    }
}

#[derive(Deserialize)]
pub(super) struct RawConstraint {
    pub key: Box<str>,
    pub severity: Box<str>,
    pub human: Box<str>,
    pub expression: Option<Box<str>>,
}
