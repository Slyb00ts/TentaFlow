// ===== File: hl7v2/definitions.rs - what each version of HL7 v2 is made of =====

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

pub const VERSIONS: [&str; 3] = ["2.5.1", "2.6", "2.7"];

static PACKED: &[u8] = include_bytes!("../../data/hl7v2.json.zst");

/// Events whose messages are built like those of another event (table 0354). An older
/// system names only the event, and a structure of a version comes before one it left.
const BUILT_ALIKE: [(&str, &str); 38] = [
    ("ADT_A01", "A04 A08 A13"),
    ("ADT_A05", "A14 A28 A31"),
    ("ADT_A06", "A07"),
    ("ADT_A09", "A10 A11"),
    ("ADT_A21", "A22 A23 A25 A26 A27 A29 A32 A33"),
    ("ADT_A30", "A34 A35 A36 A46 A47 A48 A49"),
    ("ADT_A39", "A40 A41 A42"),
    ("ADT_A43", "A44 A49"),
    ("ADT_A44", "A47"),
    ("ADT_A50", "A51"),
    ("ADT_A52", "A53"),
    ("ADT_A54", "A55"),
    ("ADT_A61", "A62"),
    ("CRM_C01", "C02 C03 C04 C05 C06 C07 C08"),
    ("CSU_C09", "C10 C11 C12"),
    ("MDM_T01", "T03 T05 T07 T09 T11"),
    ("MDM_T02", "T04 T06 T08 T10"),
    ("ORU_R30", "R31 R32"),
    ("PEX_P07", "P08"),
    ("PGL_PC6", "PC7 PC8"),
    ("PMU_B01", "B02"),
    ("PMU_B04", "B05 B06"),
    ("PPG_PCG", "PCH PCJ"),
    ("PPP_PCB", "PCC PCD"),
    ("PPR_PC1", "PC2 PC3"),
    ("QBP_Q21", "Q22 Q23 Q24 Q25 Q32"),
    ("QRY_PC4", "PC9 PCE PCK"),
    ("RDE_O11", "O25"),
    ("REF_I12", "I13 I14 I15"),
    ("RQA_I08", "I09 I10 I11"),
    ("RQC_I05", "I06"),
    ("RQI_I01", "I02 I03"),
    ("RRE_O12", "O26"),
    ("RSP_K21", "K22"),
    ("RSP_K23", "K24"),
    ("SRM_S01", "S02 S03 S04 S05 S06 S07 S08 S09 S10 S11"),
    ("SRR_S01", "S02 S03 S04 S05 S06 S07 S08 S09 S10 S11"),
    ("SLR_S28", "S29"),
];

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

    /// Whether the first field of a segment is its number among those of the same name.
    pub fn is_numbered(&self, segment: &str) -> bool {
        let first = self.segments.get(segment).and_then(|fields| fields.first());
        first.is_some_and(|field| field.kind == "SI")
    }

    /// The name of the structure a message of this code and event has.
    pub fn structure(&self, code: &str, event: &str) -> Option<&str> {
        let own = [format!("{code}_{event}"), code.to_string()];
        let mut own = own
            .iter()
            .filter_map(|name| self.messages.get_key_value(name));
        let shared = || {
            let mut alike = BUILT_ALIKE.iter().filter(|(structure, events)| {
                structure.split('_').next() == Some(code) && events.split(' ').any(|e| e == event)
            });
            alike.find_map(|(structure, _)| self.messages.get_key_value(*structure))
        };
        own.next().or_else(shared).map(|(name, _)| name.as_str())
    }
}
