// =============================================================================
// File: bus/payload_format/hl7v2.rs - HL7 v2 (ER7) payload field format (F2)
// =============================================================================
// SUM/tentabus/POLITYKI-POL-FORMATY.md, phase F2. Decided with the owner via
// AskUserQuestion on 02.09.2026:
//   - granularity: field ADDRESS only ("PID-5"), not whole-segment - matches
//     JSON's/XML's top-level-only granularity, generalized to HL7's
//     positional model. There is no component/subcomponent addressing
//     ("PID-5.1") in v1, and no per-OCCURRENCE addressing: a message with
//     three OBX segments has exactly one field-address space (`OBX-1`,
//     `OBX-2`, ...) shared by all three occurrences - write validation
//     unions every occurrence's fields, and a `project` blanks a
//     disallowed address at EVERY occurrence uniformly.
//   - fail-closed empty projection: always keeps a minimal MSH header
//     (never the fully-empty byte string) - an HL7 message without MSH
//     isn't a message at all, so "hide everything" still needs to remain
//     a syntactically valid (if content-free) HL7 document, the same way
//     JSON's fail-closed fallback is `{}` (a valid, empty JSON value) and
//     not literally zero bytes.
//
// A repeated MSH (batch files, some gateways) is addressed exactly like the
// first one: its MSH-2 is structural, its first ordinary field is MSH-3.
//
// MSH-1 (the field separator character itself) and MSH-2 (the encoding
// characters `^~\&`) are NOT addressable/filterable fields - they define
// how the rest of the message is split at all, so blanking or hiding them
// would corrupt every other field's addressing. `validate_field_name`
// rejects "MSH-1"/"MSH-2" outright; `project` always copies them through
// untouched regardless of the policy's allow-list.
//
// A replaced field (mask/hash, F4 B7) is replaced as ONE text: the raw field
// as it stands on the wire, repetitions (`~`), components (`^`) and escape
// sequences included, goes through the replacer, and its result takes the
// field's place. Per-component masking was rejected: it would keep the
// component count and every short component's boundaries visible, and a
// per-component hash could not be matched against a hash of the whole field
// taken elsewhere. The replacement never carries a separator: any character
// of it that is the field separator or one of the encoding characters of this
// message (MSH-2) is swapped for a filler, so a mask cannot add a field,
// component or escape sequence. An empty field stays empty.
//
// Segment terminator: the spec mandates bare CR (0x0D), but real-world
// producers routinely use LF or CRLF - any of them ends a segment here, and
// `project` always normalizes its OUTPUT to bare CR between segments; it does
// not attempt to preserve the original terminator byte-for-byte.
//
// A message is written in the letters its MSH-18 names and stays so in the topic:
// `text` decodes it for whoever reads it and a projection is encoded back.
//
// A message is cut into segments and fields by `tentaflow_health::hl7v2`, the
// same code that reads, changes and checks messages in a flow.
// =============================================================================

use std::collections::BTreeSet;

use bytes::Bytes;
use tentaflow_health::hl7v2::{self, Letters, RawSegment, Rule, Separators};

use super::{FieldReplacer, FormatError, PayloadFieldFormat, ValueShape};

const SEGMENT_TERMINATOR: char = '\r';

/// Largest field number an address may name. Real segments stay far below
/// this (PID has 39 fields); the bound keeps every parsed number inside a
/// small integer so address handling can never overflow.
pub(crate) const MAX_FIELD_NUMBER: usize = 999;

const HEADER: &str = "MSH";

/// How many fields of a segment only say how the message is cut: in MSH the
/// first two, wherever the segment repeats.
fn structural(name: &str) -> usize {
    if name == HEADER {
        2
    } else {
        0
    }
}

/// The replacement with every separator character of the message swapped for
/// a filler that is not one, so it cannot be read as structure.
fn separator_safe(replacement: String, separators: &[char]) -> String {
    if !replacement.chars().any(|c| separators.contains(&c)) {
        return replacement;
    }
    // At most six separators exist (field separator + MSH-2), the list has seven.
    let filler = ['*', '#', '_', 'x', 'X', 'z', 'Z']
        .into_iter()
        .find(|c| !separators.contains(c))
        .unwrap_or('x');
    replacement
        .chars()
        .map(|c| if separators.contains(&c) { filler } else { c })
        .collect()
}

fn malformed(problem: hl7v2::Problem) -> FormatError {
    FormatError(format!("hl7: {problem}"))
}

fn decoded(payload: &[u8]) -> Result<(String, Letters), FormatError> {
    hl7v2::decode(payload, None).map_err(malformed)
}

pub(super) fn text(payload: &[u8]) -> Result<String, FormatError> {
    decoded(payload).map(|(text, _)| text)
}

/// A topic without a pattern takes anything, so what is no message goes as it is.
pub(super) fn bytes(text: String) -> Result<Bytes, FormatError> {
    match hl7v2::encode(&text) {
        Ok(bytes) => Ok(Bytes::from(bytes)),
        Err(problem) if problem.rule == Rule::NotAMessage => Ok(Bytes::from(text)),
        Err(problem) => Err(malformed(problem)),
    }
}

fn split(text: &str) -> Result<(Separators, Vec<RawSegment<'_>>), FormatError> {
    hl7v2::split(text).map_err(malformed)
}

/// Walks every segment of an ER7 message in order, handing the visitor the
/// segment id, its field values and the number of the FIRST field in that
/// slice (`fields[i]` is field `first_number + i`; MSH starts at 3 because
/// MSH-1/MSH-2 are structural). Shares the cutting with
/// `list_fields`/`project`, so profile validation and field policies can
/// never disagree about what a message contains.
pub(crate) fn for_each_segment<'a>(
    message: &'a str,
    mut visit: impl FnMut(&'a str, &[&'a str], usize) -> Result<(), FormatError>,
) -> Result<(), FormatError> {
    for segment in split(message)?.1 {
        let first = structural(segment.name);
        let fields = segment.fields.get(first..).unwrap_or(&[]);
        visit(segment.name, fields, first + 1)?;
    }
    Ok(())
}

pub struct Hl7V2Format;

impl PayloadFieldFormat for Hl7V2Format {
    fn list_fields(&self, payload: &[u8]) -> Result<BTreeSet<String>, FormatError> {
        let mut out = BTreeSet::new();
        for_each_segment(&text(payload)?, |name, fields, first| {
            out.extend((0..fields.len()).map(|at| format!("{name}-{}", first + at)));
            Ok(())
        })?;
        Ok(out)
    }

    fn project(
        &self,
        payload: &[u8],
        visible: &BTreeSet<String>,
        replacer: Option<&dyn FieldReplacer>,
    ) -> Result<Bytes, FormatError> {
        let (message, letters) = decoded(payload)?;
        let (signs, segments) = split(&message)?;
        let separators = signs.all();
        // A visible field's text as the projection shows it.
        let render = |addr: &str, value: &str| -> String {
            if !visible.contains(addr) {
                return String::new();
            }
            match replacer.and_then(|r| r.action(addr).map(|action| (r, action))) {
                Some((replacer, action)) if !value.is_empty() => separator_safe(
                    replacer.replace(action, value, ValueShape::Text),
                    &separators,
                ),
                _ => value.to_string(),
            }
        };

        let mut out = String::with_capacity(payload.len());
        for segment in &segments {
            let name = segment.name;
            out.push_str(name);
            // MSH-1 is the separator the loop writes in front of MSH-2.
            let fields = segment.fields.iter().enumerate();
            for (at, value) in fields.skip(usize::from(name == HEADER)) {
                out.push(signs.field);
                // Structural fields are never filtered (see module header).
                if at < structural(name) {
                    out.push_str(value);
                } else {
                    out.push_str(&render(&format!("{name}-{}", at + 1), value));
                }
            }
            out.push(SEGMENT_TERMINATOR);
        }
        Ok(Bytes::from(letters.write(&out).map_err(malformed)?))
    }

    fn empty_projection(&self) -> Bytes {
        // Minimal, syntactically valid MSH-only message with the
        // conventional default separators (`|`, `^~\&`) - the specific
        // separators of the ORIGINAL payload are unknowable here (this
        // method takes no payload), same limitation as XML's
        // `empty_projection` not knowing the original root tag name.
        Bytes::from_static(b"MSH|^~\\&\r")
    }

    fn validate_field_name(&self, name: &str) -> Result<(), FormatError> {
        if name == "MSH-1" || name == "MSH-2" {
            return Err(FormatError(format!(
                "hl7: '{name}' is the message's own field-separator/encoding-characters \
                 definition and can never be filtered"
            )));
        }
        let Some((seg_id, field_no)) = name.split_once('-') else {
            return Err(FormatError(format!(
                "hl7: '{name}' is not SEGMENT-N shaped (e.g. 'PID-5')"
            )));
        };
        if seg_id.chars().count() != 3
            || !seg_id
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return Err(FormatError(format!(
                "hl7: '{seg_id}' is not a valid 3-character segment id"
            )));
        }
        if field_no.is_empty()
            || !field_no.chars().all(|c| c.is_ascii_digit())
            || field_no.starts_with('0')
        {
            return Err(FormatError(format!(
                "hl7: '{field_no}' is not a valid positive field number"
            )));
        }
        if field_no.len() > 3 {
            return Err(FormatError(format!(
                "hl7: field number '{field_no}' exceeds the supported maximum of {MAX_FIELD_NUMBER}"
            )));
        }
        Ok(())
    }
}

pub(super) static HL7V2_FORMAT: Hl7V2Format = Hl7V2Format;

#[cfg(test)]
mod tests {
    use super::super::{PayloadFormat, TestReplacer};
    use super::*;

    fn split_segments(text: &str) -> Vec<&str> {
        text.split('\r').collect()
    }

    const SAMPLE: &str =
        "MSH|^~\\&|APP|FAC|RAPP|RFAC|20260902||ADT^A01|MSG1|P|2.5\rPID|1||MRN123||Doe^Jan||19800101|M\r";

    fn fields(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn project_always_preserves_msh_1_and_msh_2_regardless_of_policy() {
        let allowed: BTreeSet<String> = BTreeSet::new(); // nothing allowed
        let out = HL7V2_FORMAT
            .project(SAMPLE.as_bytes(), &allowed, None)
            .unwrap();
        let text = String::from_utf8(out.to_vec()).unwrap();
        let msh_line = split_segments(&text)[0];
        assert!(msh_line.starts_with("MSH|^~\\&|"));
        // Everything past MSH-2 is blanked, nothing is dropped.
        assert_eq!(
            msh_line.split('|').count(),
            split_segments(SAMPLE)[0].split('|').count()
        );
    }

    fn project_hl7(message: &str, shown: &[&str], replacer: &TestReplacer<'_>) -> String {
        let out = HL7V2_FORMAT
            .project(message.as_bytes(), &fields(shown), Some(replacer))
            .expect("project");
        String::from_utf8(out.to_vec()).unwrap()
    }

    #[test]
    fn a_replacement_never_carries_a_separator_of_the_message() {
        let leaky = TestReplacer {
            masked: &["PID-5"],
            hashed: &["PID-3"],
            output: &|_, _, _| "a^b~c\\d&e|f#g".to_string(),
        };
        let got = project_hl7(SAMPLE, &["PID-3", "PID-5"], &leaky);
        let pid = split_segments(&got)[1].to_string();
        // `|` `^` `~` `\` `&` swapped for `*`; `#` (not a separator here) stays.
        assert_eq!(pid, "PID|||a*b*c*d*e*f#g||a*b*c*d*e*f#g|||");
        assert_eq!(
            pid.split('|').count(),
            split_segments(SAMPLE)[1].split('|').count(),
            "no field was added"
        );

        // A message whose own separators include `*` gets another filler.
        let star = "MSH*^~\\&*A*B\rPID*1**x\r";
        let mask = TestReplacer {
            masked: &["PID-3"],
            hashed: &[],
            output: &|_, _, _| "***".to_string(),
        };
        let got = project_hl7(star, &["PID-3"], &mask);
        assert_eq!(split_segments(&got)[1], "PID***###");
    }

    #[test]
    fn a_message_stays_in_the_letters_it_names() {
        let message = "MSH|^~\\&|LAB||||||ADT^A01|1|P|2.5.1||||||8859/2\rPID|||7||Żak\r";
        let sent = PayloadFormat::Hl7V2.bytes(message.to_string()).unwrap();
        assert!(sent.len() < message.len(), "a letter is one byte");
        assert_eq!(PayloadFormat::Hl7V2.text(&sent).unwrap(), message);
        let shown = fields(&["MSH-18", "PID-5"]);
        let out = HL7V2_FORMAT.project(&sent, &shown, None).unwrap();
        let out = PayloadFormat::Hl7V2.text(&out).unwrap();
        assert_eq!(split_segments(&out)[1], "PID|||||Żak");
        // A letter the set does not have is not sent as another one.
        let refused = PayloadFormat::Hl7V2.bytes(message.replace("Żak", "Жак"));
        assert!(refused.unwrap_err().0.ends_with("MSH-18"));
        let other = PayloadFormat::Hl7V2.bytes("no message".to_string());
        assert_eq!(other.unwrap(), "no message");
    }
}
