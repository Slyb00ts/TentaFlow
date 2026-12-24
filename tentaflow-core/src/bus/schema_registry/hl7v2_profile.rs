// =============================================================================
// File: bus/schema_registry/hl7v2_profile.rs - HL7 v2 message profile (F4 B5)
// =============================================================================
// SUM/tentabus/PLAN-F4-REST.md §B.5. HL7 v2 has no machine-readable schema
// language in common use, so a profile here is a small JSON document:
//
//   { "description": "ADT admit", "required_segments": ["MSH", "PID"],
//     "required_fields": ["PID-3", "MSH-9"] }
//
// Semantics (the single source of truth for `validate`, `derive_subschema`
// and `check_compatibility`):
//   - A message is parsed with the same ER7 parser the field policies use
//     (`payload_format::hl7v2::for_each_segment`); a message that does not
//     parse is a violation.
//   - A required segment must occur at least once.
//   - A required field `SEG-N` must be NON-EMPTY (contain a character other
//     than whitespace, and not be the HL7 explicit null `""`, which means
//     "delete the value") in EVERY occurrence of segment `SEG`. Naming a field
//     therefore also requires its segment: the profile is normalized at
//     compile time so `required_segments` always contains the segment of
//     every required field. Component-level structure (`^`, `&`) is not
//     inspected: `^^` counts as non-empty.
//   - Field addresses go through `validate_field_name`, so `MSH-1`/`MSH-2`
//     (separator and encoding characters) are refused exactly as they are in
//     field policies. Unknown keys, duplicates and oversized lists are
//     rejected, never ignored.
//
// Violation messages carry segment/field addresses and the occurrence
// number only, never field values (they reach audit rows and DLQ headers).
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::bus::payload_format::{hl7v2, FormatError, PayloadFormat};

use super::{
    Compatibility, CompiledSchema, SchemaError, SchemaKindOps, Screened, ValidationBudget,
    MAX_SCHEMA_TEXT_BYTES,
};

const MAX_LIST_ENTRIES: usize = 512;
const MAX_DESCRIPTION_CHARS: usize = 1000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfile {
    description: Option<String>,
    #[serde(default)]
    required_segments: Vec<String>,
    #[serde(default)]
    required_fields: Vec<String>,
}

/// A required field address already split into its segment and number, so
/// nothing after `parse_profile` has to re-parse untrusted text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FieldRef {
    segment: String,
    number: usize,
}

/// Normalized profile: `segments` already includes the segment of every
/// required field, so two profiles are compared and derived on sets alone.
/// `fields` maps the canonical address to its parsed parts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Profile {
    description: Option<String>,
    segments: BTreeSet<String>,
    fields: BTreeMap<String, FieldRef>,
}

#[derive(Debug)]
pub struct Compiled {
    segments: Vec<String>,
    /// Segment id -> required field numbers in that segment.
    fields_by_segment: BTreeMap<String, Vec<usize>>,
}

fn invalid(msg: impl Into<String>) -> SchemaError {
    SchemaError::Invalid(msg.into())
}

fn check_unique_and_sized(list: &[String], what: &str) -> Result<(), SchemaError> {
    if list.len() > MAX_LIST_ENTRIES {
        return Err(invalid(format!(
            "{what} lists {} entries, exceeding the {MAX_LIST_ENTRIES}-entry limit",
            list.len()
        )));
    }
    let mut seen = BTreeSet::new();
    for item in list {
        if !seen.insert(item.as_str()) {
            return Err(invalid(format!("{what} lists '{item}' more than once")));
        }
    }
    Ok(())
}

fn parse_profile(schema_text: &str) -> Result<Profile, SchemaError> {
    if schema_text.len() > MAX_SCHEMA_TEXT_BYTES {
        return Err(invalid(format!(
            "profile text is {} bytes, exceeding the {MAX_SCHEMA_TEXT_BYTES}-byte limit",
            schema_text.len()
        )));
    }
    // serde reads a struct from a JSON array positionally, so `["PID-3"]`
    // would become a profile that requires nothing; only an object is one.
    if !schema_text.trim_start().starts_with('{') {
        return Err(invalid(
            "not a valid HL7 v2 profile: the profile must be a JSON object",
        ));
    }
    let raw: RawProfile = serde_json::from_str(schema_text)
        .map_err(|e| invalid(format!("not a valid HL7 v2 profile: {e}")))?;
    if let Some(d) = &raw.description {
        if d.chars().count() > MAX_DESCRIPTION_CHARS {
            return Err(invalid(format!(
                "description exceeds {MAX_DESCRIPTION_CHARS} characters"
            )));
        }
    }
    check_unique_and_sized(&raw.required_segments, "required_segments")?;
    check_unique_and_sized(&raw.required_fields, "required_fields")?;

    let codec = PayloadFormat::Hl7V2.codec();
    let mut segments = BTreeSet::new();
    for seg in &raw.required_segments {
        // A segment id is valid exactly when it forms a valid field address
        // (field 3: MSH-1 and MSH-2 are refused, but MSH itself is a segment).
        codec
            .validate_field_name(&format!("{seg}-3"))
            .map_err(|_| invalid(format!("'{seg}' is not a valid 3-character segment id")))?;
        segments.insert(seg.clone());
    }
    let mut fields = BTreeMap::new();
    for field in &raw.required_fields {
        codec
            .validate_field_name(field)
            .map_err(|e| invalid(e.to_string()))?;
        let field_ref = field
            .split_once('-')
            .and_then(|(seg, n)| {
                Some(FieldRef {
                    segment: seg.to_string(),
                    number: n.parse().ok()?,
                })
            })
            .ok_or_else(|| invalid(format!("'{field}' is not a valid field address")))?;
        segments.insert(field_ref.segment.clone());
        fields.insert(field.clone(), field_ref);
    }
    Ok(Profile {
        description: raw.description,
        segments,
        fields,
    })
}

fn render(profile: &Profile) -> String {
    let mut map = Map::new();
    if let Some(d) = &profile.description {
        map.insert("description".to_string(), Value::String(d.clone()));
    }
    map.insert(
        "required_segments".to_string(),
        Value::Array(
            profile
                .segments
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    map.insert(
        "required_fields".to_string(),
        Value::Array(profile.fields.keys().cloned().map(Value::String).collect()),
    );
    Value::Object(map).to_string()
}

/// Documents valid under `data` must stay valid under `reader`: the reader
/// may not require anything the data side does not already guarantee.
fn check_reader_requires_no_more(
    reader: &Profile,
    data: &Profile,
    direction: &str,
) -> Result<(), SchemaError> {
    let join = |items: Vec<&String>| {
        items
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let extra_segments = join(reader.segments.difference(&data.segments).collect());
    let extra_fields = join(
        reader
            .fields
            .keys()
            .filter(|f| !data.fields.contains_key(*f))
            .collect(),
    );
    if extra_segments.is_empty() && extra_fields.is_empty() {
        return Ok(());
    }
    let mut parts = Vec::new();
    if !extra_segments.is_empty() {
        parts.push(format!("segments [{extra_segments}] are not guaranteed"));
    }
    if !extra_fields.is_empty() {
        parts.push(format!("fields [{extra_fields}] are not guaranteed"));
    }
    Err(SchemaError::Incompatible(format!(
        "{direction}: {}",
        parts.join("; ")
    )))
}

/// HL7 v2 sends `""` to mean "delete the value", so it carries no data.
fn is_populated(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && value != "\"\""
}

pub struct Hl7v2ProfileOps;

impl SchemaKindOps for Hl7v2ProfileOps {
    fn compile_screened(&self, schema_text: Screened<'_>) -> Result<CompiledSchema, SchemaError> {
        let schema_text = schema_text.as_str();
        let profile = parse_profile(schema_text)?;
        let mut fields_by_segment: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for field in profile.fields.values() {
            fields_by_segment
                .entry(field.segment.clone())
                .or_default()
                .push(field.number);
        }
        Ok(CompiledSchema::Hl7v2Profile(Compiled {
            segments: profile.segments.into_iter().collect(),
            fields_by_segment,
        }))
    }

    fn validate_metered(
        &self,
        compiled: &CompiledSchema,
        payload: &[u8],
        _budget: &mut ValidationBudget,
    ) -> Result<(), SchemaError> {
        let CompiledSchema::Hl7v2Profile(c) = compiled else {
            return Err(invalid(
                "validate called with a non-hl7v2_profile compiled schema",
            ));
        };
        let message = PayloadFormat::Hl7V2.text(payload);
        let message = message.map_err(|e| SchemaError::Violation(e.to_string()))?;
        let mut seen = vec![false; c.segments.len()];
        let mut occurrences: BTreeMap<&str, usize> = BTreeMap::new();
        hl7v2::for_each_segment(&message, |id, fields, first| {
            if let Ok(idx) = c.segments.binary_search_by(|s| s.as_str().cmp(id)) {
                seen[idx] = true;
            }
            let Some(required) = c.fields_by_segment.get(id) else {
                return Ok(());
            };
            let occurrence = occurrences.entry(id).or_insert(0);
            *occurrence += 1;
            for &number in required {
                let present = number
                    .checked_sub(first)
                    .and_then(|i| fields.get(i))
                    .is_some_and(|v| is_populated(v));
                if !present {
                    return Err(FormatError(format!(
                        "{id}-{number} is required but empty or missing (segment occurrence {})",
                        *occurrence
                    )));
                }
            }
            Ok(())
        })
        .map_err(|e| SchemaError::Violation(e.to_string()))?;

        if let Some(idx) = seen.iter().position(|s| !s) {
            return Err(SchemaError::Violation(format!(
                "required segment '{}' is missing",
                c.segments[idx]
            )));
        }
        Ok(())
    }

    fn derive_screened(
        &self,
        schema_text: Screened<'_>,
        allowed: &BTreeSet<String>,
    ) -> Result<String, SchemaError> {
        let schema_text = schema_text.as_str();
        let mut profile = parse_profile(schema_text)?;
        // A projected message keeps every segment and blanks the fields a
        // policy hides, so only field requirements can stop holding.
        profile.fields.retain(|f, _| allowed.contains(f));
        Ok(render(&profile))
    }

    fn compare_screened(
        &self,
        old_schema_text: &str,
        new_schema_text: Screened<'_>,
        mode: Compatibility,
    ) -> Result<(), SchemaError> {
        let new_schema_text = new_schema_text.as_str();
        if mode == Compatibility::None {
            return Ok(());
        }
        let old = parse_profile(old_schema_text)?;
        let new = parse_profile(new_schema_text)?;
        // Backward: documents valid under the old profile must satisfy the
        // new one, so the new profile may require nothing extra. Forward is
        // the mirror image; full is both, i.e. equal requirement sets.
        if matches!(mode, Compatibility::Backward | Compatibility::Full) {
            check_reader_requires_no_more(
                &new,
                &old,
                "backward (the new profile requires more than the old one guarantees)",
            )?;
        }
        if matches!(mode, Compatibility::Forward | Compatibility::Full) {
            check_reader_requires_no_more(
                &old,
                &new,
                "forward (the old profile requires more than the new one guarantees)",
            )?;
        }
        Ok(())
    }
}

pub(super) static HL7V2_PROFILE_OPS: Hl7v2ProfileOps = Hl7v2ProfileOps;

#[cfg(test)]
mod tests {
    use super::*;

    const ADT: &str = "MSH|^~\\&|APP|FAC|RAPP|RFAC|20260902||ADT^A01|MSG1|P|2.5\rPID|1||MRN123||Doe^Jan||19800101|M\r";
    const PROFILE: &str = r#"{"description":"ADT admit","required_segments":["PID"],"required_fields":["PID-3","MSH-9"]}"#;

    fn compile(text: &str) -> CompiledSchema {
        HL7V2_PROFILE_OPS.compile(text).unwrap()
    }

    #[test]
    fn golden_fixtures_validate_as_declared() {
        let profile =
            crate::bus::schema_registry::fixtures::read("hl7v2_profile", "adt-a01.profile.json");
        let compiled = compile(&profile);
        for case in crate::bus::schema_registry::fixtures::cases("hl7v2_profile", "hl7") {
            let got = HL7V2_PROFILE_OPS.validate(&compiled, &case.payload);
            match &case.expect {
                None => assert!(got.is_ok(), "{}: {got:?}", case.name),
                Some(expect) => assert!(
                    matches!(&got, Err(SchemaError::Violation(m)) if m.contains(expect.as_str())),
                    "{}: expected a violation containing {expect:?}, got {got:?}",
                    case.name
                ),
            }
        }
    }

    #[test]
    fn compile_bounds_the_field_number_instead_of_panicking() {
        for address in [
            "PID-99999999999999999999",
            "PID-1000",
            "PID-18446744073709551616",
        ] {
            let text = format!(r#"{{"required_fields":["{address}"]}}"#);
            let err = HL7V2_PROFILE_OPS.compile(&text).unwrap_err();
            assert!(
                matches!(&err, SchemaError::Invalid(m) if m.contains("maximum")),
                "{address}: {err:?}"
            );
        }
        assert!(HL7V2_PROFILE_OPS
            .compile(r#"{"required_fields":["PID-999"]}"#)
            .is_ok());
    }

    #[test]
    fn violation_messages_never_echo_field_values() {
        let c = compile(PROFILE);
        let msg = ADT.replace("MRN123", " ").replace("Doe^Jan", "SECRETNAME");
        let err = HL7V2_PROFILE_OPS.validate(&c, msg.as_bytes()).unwrap_err();
        assert!(!err.to_string().contains("SECRETNAME"));
    }
}
