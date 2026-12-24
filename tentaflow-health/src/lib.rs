// ===== File: lib.rs - the standards hospitals talk in =====
//
// Everything here works on bytes and text already in memory: no network, no
// database, no log. An error names the place and the rule that was broken and never
// the value, because the value belongs to a patient.

pub mod fhir;
pub mod hl7v2;
pub mod mllp;
mod xml;

/// The longest document read. Files travel inside messages, whole archives do not.
pub const LARGEST: usize = 32 * 1024 * 1024;
/// How deep elements may stand in one another; the standards stay below thirty.
const DEEPEST: usize = 100;
/// How many elements a document may have, repeated ones included.
const MOST_ELEMENTS: usize = 1_000_000;
