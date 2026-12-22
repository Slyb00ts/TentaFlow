// ============ File: hl7.rs - Inspect HL7 v2 fields without re-encoding delimiters or transport line endings. ============

use crate::bus::payload_format::{hl7v2::for_each_segment, FormatError, PayloadFormat};
use anyhow::{ensure, Result};
use tentaflow_privacy::{structured::Cell, Replacement, MASK};

pub(super) fn edit_hl7(
    raw: &str,
    mut edit: impl FnMut(&str, Cell, &str) -> Result<Vec<Replacement>>,
) -> Result<String> {
    ensure!(raw.len() <= 16 * 1024 * 1024, "record size limit");
    ensure!(raw.starts_with("MSH|^~\\&|"), "unsupported HL7 separators");
    ensure!(
        !raw.chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n')),
        "binary HL7"
    );
    let mut fields = Vec::new();
    let mut segments = 0;
    for_each_segment(raw.as_bytes(), |segment, values, first| {
        if (segment == "MSH" && segments > 0)
            || values.len() + first > 1000
            || segments == 100_000
            || fields.len() + values.len() > 100_000
        {
            return Err(FormatError("unsupported HL7 structure".into()));
        }
        segments += 1;
        for (i, &field) in values.iter().enumerate() {
            if field.is_empty() {
                continue;
            }
            let name = format!("{segment}-{}", first + i);
            PayloadFormat::Hl7V2.codec().validate_field_name(&name)?;
            fields.push((name, field));
        }
        Ok(())
    })
    .map_err(|_| anyhow::anyhow!("invalid HL7"))?;
    ensure!(!fields.is_empty(), "empty HL7");
    let mut output = String::with_capacity(raw.len());
    let mut copied = 0;
    for (name, field) in fields {
        let path = format!("/{name}");
        ensure!(edit(&path, Cell::Key, &name)?.is_empty(), "changed HL7 key");
        // Interpretation of an encoded or alternate-character-set public value
        // belongs to the source system. It cannot safely pass a UTF-8 inspection.
        for component in field.split(['^', '~', '&']) {
            let value = component.trim();
            if value.is_empty() {
                continue;
            }
            let changes = edit(&path, Cell::Text, value)?;
            if changes.is_empty() {
                ensure!(!value.contains('\\'), "encoded HL7 value");
                continue;
            }
            ensure!(
                changes.len() == 1
                    && changes[0].start == 0
                    && changes[0].end == value.len()
                    && changes[0].marker == MASK,
                "partial HL7 substitution"
            );
            // for_each_segment, split and trim all borrow the original allocation.
            let start = (value.as_ptr() as usize)
                .checked_sub(raw.as_ptr() as usize)
                .ok_or_else(|| anyhow::anyhow!("invalid HL7 range"))?;
            let end = start + value.len();
            ensure!(
                start >= copied && raw.get(start..end) == Some(value),
                "invalid HL7 range"
            );
            output.push_str(&raw[copied..start]);
            output.push_str(MASK);
            copied = end;
        }
    }
    output.push_str(&raw[copied..]);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protected_repetitions_do_not_collapse_hl7_boundaries() {
        let process = |message: &str| {
            edit_hl7(message, |path, kind, value| {
                if path == "/PID-5" && kind == Cell::Text {
                    Ok(vec![Replacement {
                        start: 0,
                        end: value.len(),
                        marker: MASK.into(),
                    }])
                } else {
                    Ok(vec![])
                }
            })
        };
        let source = "MSH|^~\\&|SRC|UNIT\r\nPID|1||||Sørensen^Åsa~Левченко^Ірина||\r";
        assert_eq!(
            process(source).unwrap(),
            "MSH|^~\\&|SRC|UNIT\r\nPID|1||||[ukryto]^[ukryto]~[ukryto]^[ukryto]||\r"
        );
        for bad in [
            "MSH|^~\\&|\\X616263\\\r",
            "MSH!^~\\&!SRC\r",
            "MSH|^~\\&|A\rMSH|^~\\&|B\r",
        ] {
            assert!(process(bad).is_err());
        }
    }
}
