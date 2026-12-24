// ===== File: hl7v2/definitions.rs - what each version of HL7 v2 is made of =====

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

pub const VERSIONS: [&str; 3] = ["2.5.1", "2.6", "2.7"];

static PACKED: &[u8] = include_bytes!("../../data/hl7v2.json.zst");

/// One version of the standard.
#[derive(Debug, Deserialize)]
pub struct Definitions {
    pub segments: HashMap<String, Vec<ValueKind>>,
    /// The types made of parts. A type that is not here is a plain text.
    pub types: HashMap<String, Vec<ValueKind>>,
    pub messages: HashMap<String, Vec<Element>>,
    pub tables: HashMap<String, Vec<String>>,
}

/// A field of a segment or a part of a type.
#[derive(Debug, Deserialize)]
pub struct ValueKind {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub min: usize,
    /// No limit when absent, withdrawn from the version when zero.
    pub max: Option<usize>,
    pub table: Option<String>,
}

/// A segment of a message, or a group of them.
#[derive(Debug, Deserialize)]
pub struct Element {
    pub name: String,
    #[serde(default)]
    pub min: usize,
    pub max: Option<usize>,
    /// The elements of a group, in their order.
    #[serde(default)]
    pub group: Vec<Element>,
    /// The elements of a group that has only one of them at a time.
    #[serde(default)]
    pub one_of: Vec<Element>,
}

impl Element {
    pub fn is_a_segment(&self) -> bool {
        self.group.is_empty() && self.one_of.is_empty()
    }
}

impl Definitions {
    /// The version as MSH-12 names it.
    pub fn of(version: &str) -> Option<&'static Self> {
        static ALL: OnceLock<HashMap<String, Definitions>> = OnceLock::new();
        let all = ALL.get_or_init(|| {
            let read = zstd::stream::decode_all(PACKED).map(|json| serde_json::from_slice(&json));
            match read {
                Ok(Ok(all)) => all,
                // The data is a part of the program; the tests read all of it.
                broken => unreachable!("the packed definitions do not read: {broken:?}"),
            }
        });
        all.get(version)
    }
}
