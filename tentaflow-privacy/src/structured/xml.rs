// ============ File: xml.rs - Redact schema-approved XML values without serializing the document again. ============

use super::{Cell, Replacement};
use crate::MASK;
use anyhow::{bail, ensure, Result};
use roxmltree::{Document, NodeType, ParsingOptions};
use std::ops::Range;

// Only closed profiles call this code. A public value must be unchanged and a
// private one must be replaced as a whole, including any encoded characters.
pub fn edit_xml(
    raw: &str,
    mut edit: impl FnMut(&str, Cell, &str) -> Result<Vec<Replacement>>,
) -> Result<String> {
    ensure!(raw.len() <= 16 * 1024 * 1024, "record size limit");
    let doc = Document::parse_with_options(
        raw,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100_000,
            entity_resolver: None,
        },
    )?;
    let mut output = String::with_capacity(raw.len());
    let mut copied = 0;
    let mut write = |path: &str, cell: Cell, value: &str, range: Range<usize>| -> Result<()> {
        let changes = edit(path, cell, value)?;
        if changes.is_empty() {
            return Ok(());
        }
        ensure!(
            cell == Cell::Text
                && changes.len() == 1
                && changes[0].start == 0
                && changes[0].end == value.len()
                && changes[0].marker == MASK,
            "incomplete XML protection"
        );
        ensure!(
            copied <= range.start && raw.get(range.clone()).is_some(),
            "invalid XML bounds"
        );
        let lexeme = &raw[range.clone()];
        let body = lexeme
            .strip_prefix("<![CDATA[")
            .and_then(|v| v.strip_suffix("]]>"));
        let (start, end) = if let Some(content) = body {
            ensure!(!content.contains("]]>"), "fragmented XML text");
            (range.start + 9, range.end - 3)
        } else {
            ensure!(!lexeme.contains('<'), "fragmented XML text");
            (range.start, range.end)
        };
        let source = &raw[start..end];
        let leading = source.len() - source.trim_start().len();
        let trailing = source.trim_end().len();
        ensure!(leading <= trailing, "invalid XML bounds");
        output.push_str(&raw[copied..start + leading]);
        output.push_str(MASK);
        copied = start + trailing;
        Ok(())
    };
    for node in doc.descendants() {
        match node.node_type() {
            NodeType::Root | NodeType::Text => continue,
            NodeType::Comment | NodeType::PI => bail!("unclassified XML metadata"),
            NodeType::Element => {}
        }
        let mut path = String::new();
        let parents = node
            .ancestors()
            .filter(|n| n.is_element())
            .take(65)
            .collect::<Vec<_>>();
        ensure!(parents.len() <= 64, "XML depth limit");
        for ancestor in parents.iter().rev() {
            path.push('/');
            path.push_str(ancestor.tag_name().name());
            ensure!(path.len() <= 1024, "XML path limit");
        }
        // A namespace alias must not let an unapproved field borrow another field's name.
        ensure!(
            node.namespaces()
                .all(|n| n.name().is_none() && n.uri() == "http://hl7.org/fhir"),
            "unapproved XML namespace"
        );
        write(&path, Cell::Key, node.tag_name().name(), 0..0)?;
        for attr in node.attributes() {
            ensure!(attr.namespace().is_none(), "unapproved XML attribute");
            let field = format!("{path}/@{}", attr.name());
            write(&field, Cell::Key, attr.name(), 0..0)?;
            if !attr.value().trim().is_empty() {
                write(&field, Cell::Text, attr.value().trim(), attr.range_value())?;
            }
        }
        let mut complex = false;
        let mut body = None;
        for child in node.children() {
            if child.is_element() {
                complex = true;
            } else if child.is_text() && child.text().is_some_and(|s| !s.trim().is_empty()) {
                ensure!(body.is_none(), "fragmented XML text");
                body = Some(child);
            }
        }
        if let Some(body) = body {
            ensure!(!complex, "mixed XML content");
            // A parser can coalesce adjacent text and CDATA into a single
            // node whose reported range covers only the first fragment.
            ensure!(
                raw.get(body.range().end..node.range().end)
                    .is_some_and(|tail| tail.starts_with("</")),
                "fragmented XML text"
            );
            write(
                &path,
                Cell::Text,
                body.text().unwrap_or_default().trim(),
                body.range(),
            )?;
        }
    }
    output.push_str(&raw[copied..]);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_xml_ranges_cover_entities_attributes_and_character_data() {
        let process = |raw: &str| {
            edit_xml(raw, |path, cell, value| {
                if cell == Cell::Text && matches!(path, "/person/name" | "/person/@id") {
                    return Ok(vec![Replacement {
                        start: 0,
                        end: value.len(),
                        marker: MASK.into(),
                    }]);
                }
                Ok(vec![])
            })
        };
        let input = "<person id='A&amp;B'>\r\n <name>  Léa &amp; Jan </name><name><![CDATA[Joséphine]]></name><unit>A&#38;B</unit>\r\n</person>";
        assert_eq!(process(input).unwrap(),"<person id='[ukryto]'>\r\n <name>  [ukryto] </name><name><![CDATA[[ukryto]]]></name><unit>A&#38;B</unit>\r\n</person>");
        for raw in [
            "<x><!-- hidden --></x>",
            "<!DOCTYPE d [<!ENTITY x 'a'>]><d>&x;</d>",
            "<x>text<y/>other</x>",
            "<person><name>A<![CDATA[B]]></name></person>",
            "<person><name><![CDATA[A]]>B</name></person>",
            "<x xmlns:p='urn:data'><p:name/></x>",
        ] {
            assert!(process(raw).is_err());
        }
    }
}
