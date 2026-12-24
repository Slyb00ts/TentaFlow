// ===== File: lib.rs - the standards hospitals talk in =====
//
// Everything here works on bytes and text already in memory: no network, no
// database, no log. An error names the place and the rule that was broken and never
// the value, because the value belongs to a patient.

pub mod hl7v2;
pub mod mllp;

/// The longest document read. Files travel inside messages, whole archives do not.
pub const LARGEST: usize = 32 * 1024 * 1024;
