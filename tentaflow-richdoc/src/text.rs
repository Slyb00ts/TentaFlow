// =============================================================================
// File: text.rs - plain text of a note for full-text search and word counts.
// Example: let t = plain_text(&parse("# A\n\nb #tag\n")); // "A\nb #tag"
// =============================================================================

use crate::model::{Block, Doc, Inline};

/// Visible text of the document, one line per text block; atoms read as
/// written (`#tag`, `@name`, a wiki-link's label or target).
pub fn plain_text(doc: &Doc) -> String {
    let mut lines: Vec<String> = Vec::new();
    blocks_text(&doc.blocks, &mut lines);
    lines.join("\n")
}

/// Words of the visible text (runs separated by whitespace).
pub fn word_count(doc: &Doc) -> usize {
    plain_text(doc).split_whitespace().count()
}

fn blocks_text(blocks: &[Block], out: &mut Vec<String>) {
    for b in blocks {
        match b {
            Block::Paragraph(c) | Block::Heading { content: c, .. } => out.push(inline_text(c)),
            Block::Blockquote(bs)
            | Block::Callout { blocks: bs, .. }
            | Block::FootnoteDefinition { blocks: bs, .. } => blocks_text(bs, out),
            Block::CodeBlock { text, .. } | Block::Raw(text) => out.push(text.clone()),
            Block::BulletList(items) | Block::OrderedList { items, .. } => {
                for i in items {
                    blocks_text(&i.blocks, out);
                }
            }
            Block::TaskList(items) => {
                for i in items {
                    blocks_text(&i.blocks, out);
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    out.push(
                        row.iter()
                            .map(|c| inline_text(c))
                            .collect::<Vec<_>>()
                            .join("\t"),
                    );
                }
            }
            Block::Image(img) => {
                if !img.alt.is_empty() {
                    out.push(img.alt.clone());
                }
            }
            Block::HorizontalRule => {}
        }
    }
}

fn inline_text(content: &[Inline]) -> String {
    let mut s = String::new();
    for i in content {
        match i {
            Inline::Text { text, .. } => s.push_str(text),
            Inline::HardBreak => s.push('\n'),
            Inline::WikiLink(w) | Inline::Embed(w) => {
                s.push_str(w.label.as_deref().unwrap_or(&w.target))
            }
            Inline::Tag(n) => {
                s.push('#');
                s.push_str(n);
            }
            Inline::Mention(n) => {
                s.push('@');
                s.push_str(n);
            }
            Inline::FootnoteRef(_) => {}
        }
    }
    s
}
