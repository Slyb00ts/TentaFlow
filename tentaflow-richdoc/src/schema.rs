// =============================================================================
// File: schema.rs - the one definition of the editor schema: node types,
//       marks, attributes and defaults. The Yjs layout (ydoc.rs) reads it and
//       the browser's ProseMirror schema is built from `schema_js()`
//       (`www/js/generated/richdoc-schema.js`), so the two cannot drift: an
//       element y-prosemirror does not know is deleted from the shared doc.
// Example: let js = schema_js(); assert!(js.contains("\"paragraph\""));
// =============================================================================

use crate::model::{CalloutKind, Color, Size};

/// Version of the schema, stored as `meta.schema` in every document.
pub const SCHEMA_VERSION: u32 = 1;

/// Default value of an attribute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AttrDefault {
    /// No default: the attribute must be given.
    Required,
    Null,
    Int(i64),
    Bool(bool),
    Str(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub struct AttrSpec {
    pub name: &'static str,
    pub default: AttrDefault,
}

/// How the children of a node are stored in the Yjs document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    /// Children are block elements.
    Container,
    /// Children are `XmlText` runs and inline atoms.
    Textblock,
    /// Block without content.
    Leaf,
    /// Inline element without content.
    Atom,
}

#[derive(Debug, Clone, Copy)]
pub struct NodeSpec {
    pub name: &'static str,
    pub kind: NodeKind,
    /// ProseMirror content expression; empty for leaves and atoms.
    pub content: &'static str,
    /// ProseMirror group; empty when none.
    pub group: &'static str,
    pub attrs: &'static [AttrSpec],
    /// Allowed marks (`""` = none); `None` = all.
    pub marks: Option<&'static str>,
    pub code: bool,
    pub defining: bool,
    pub isolating: bool,
    /// Role for prosemirror-tables.
    pub table_role: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
pub struct MarkSpec {
    pub name: &'static str,
    pub attrs: &'static [AttrSpec],
    pub inclusive: bool,
}

/// The whole schema.
#[derive(Debug, Clone, Copy)]
pub struct SchemaSpec {
    pub version: u32,
    pub nodes: &'static [NodeSpec],
    pub marks: &'static [MarkSpec],
}

pub(crate) mod names {
    pub const DOC: &str = "doc";
    pub const PARAGRAPH: &str = "paragraph";
    pub const HEADING: &str = "heading";
    pub const BLOCKQUOTE: &str = "blockquote";
    pub const CALLOUT: &str = "callout";
    pub const CODE_BLOCK: &str = "code_block";
    pub const HORIZONTAL_RULE: &str = "horizontal_rule";
    pub const BULLET_LIST: &str = "bullet_list";
    pub const ORDERED_LIST: &str = "ordered_list";
    pub const LIST_ITEM: &str = "list_item";
    pub const TASK_LIST: &str = "task_list";
    pub const TASK_ITEM: &str = "task_item";
    pub const TABLE: &str = "table";
    pub const TABLE_ROW: &str = "table_row";
    pub const TABLE_CELL: &str = "table_cell";
    pub const TABLE_HEADER: &str = "table_header";
    pub const IMAGE: &str = "image";
    pub const FOOTNOTE_DEFINITION: &str = "footnote_definition";
    pub const RAW_BLOCK: &str = "raw_block";
    pub const TEXT: &str = "text";
    pub const HARD_BREAK: &str = "hard_break";
    pub const WIKI_LINK: &str = "wiki_link";
    pub const EMBED: &str = "embed";
    pub const TAG: &str = "tag";
    pub const MENTION: &str = "mention";
    pub const FOOTNOTE_REF: &str = "footnote_ref";

    pub const STRONG: &str = "strong";
    pub const EM: &str = "em";
    pub const UNDERLINE: &str = "underline";
    pub const STRIKE: &str = "strike";
    pub const HIGHLIGHT: &str = "highlight";
    pub const CODE: &str = "code";
    pub const LINK: &str = "link";
    pub const SIZE: &str = "size";
    pub const COLOR: &str = "color";
}

use names::*;

const fn attr(name: &'static str, default: AttrDefault) -> AttrSpec {
    AttrSpec { name, default }
}

const fn node(
    name: &'static str,
    kind: NodeKind,
    content: &'static str,
    group: &'static str,
) -> NodeSpec {
    NodeSpec {
        name,
        kind,
        content,
        group,
        attrs: &[],
        marks: None,
        code: false,
        defining: false,
        isolating: false,
        table_role: None,
    }
}

const CELL_ATTRS: &[AttrSpec] = &[
    attr("align", AttrDefault::Null),
    attr("colspan", AttrDefault::Int(1)),
    attr("colwidth", AttrDefault::Null),
    attr("rowspan", AttrDefault::Int(1)),
];

const WIKI_ATTRS: &[AttrSpec] = &[
    attr("anchor", AttrDefault::Null),
    attr("label", AttrDefault::Null),
    attr("target", AttrDefault::Required),
];

/// Nodes in ProseMirror order: the first node of the `block` group is the
/// default block, so `paragraph` comes first.
const NODES: &[NodeSpec] = &[
    node(DOC, NodeKind::Container, "block+", ""),
    node(PARAGRAPH, NodeKind::Textblock, "inline*", "block"),
    NodeSpec {
        attrs: &[attr("level", AttrDefault::Int(1))],
        defining: true,
        ..node(HEADING, NodeKind::Textblock, "inline*", "block")
    },
    NodeSpec {
        defining: true,
        ..node(BLOCKQUOTE, NodeKind::Container, "block+", "block")
    },
    NodeSpec {
        attrs: &[attr("kind", AttrDefault::Str("note"))],
        defining: true,
        ..node(CALLOUT, NodeKind::Container, "block+", "block")
    },
    NodeSpec {
        attrs: &[attr("language", AttrDefault::Str(""))],
        marks: Some(""),
        code: true,
        defining: true,
        ..node(CODE_BLOCK, NodeKind::Textblock, "text*", "block")
    },
    node(HORIZONTAL_RULE, NodeKind::Leaf, "", "block"),
    node(BULLET_LIST, NodeKind::Container, "list_item+", "block"),
    NodeSpec {
        attrs: &[attr("order", AttrDefault::Int(1))],
        ..node(ORDERED_LIST, NodeKind::Container, "list_item+", "block")
    },
    NodeSpec {
        defining: true,
        ..node(LIST_ITEM, NodeKind::Container, "paragraph block*", "")
    },
    node(TASK_LIST, NodeKind::Container, "task_item+", "block"),
    NodeSpec {
        attrs: &[attr("checked", AttrDefault::Bool(false))],
        defining: true,
        ..node(TASK_ITEM, NodeKind::Container, "paragraph block*", "")
    },
    NodeSpec {
        isolating: true,
        table_role: Some("table"),
        ..node(TABLE, NodeKind::Container, "table_row+", "block")
    },
    NodeSpec {
        table_role: Some("row"),
        ..node(
            TABLE_ROW,
            NodeKind::Container,
            "(table_cell | table_header)*",
            "",
        )
    },
    NodeSpec {
        attrs: CELL_ATTRS,
        isolating: true,
        table_role: Some("cell"),
        ..node(TABLE_CELL, NodeKind::Container, "paragraph", "")
    },
    NodeSpec {
        attrs: CELL_ATTRS,
        isolating: true,
        table_role: Some("header_cell"),
        ..node(TABLE_HEADER, NodeKind::Container, "paragraph", "")
    },
    NodeSpec {
        attrs: &[
            attr("alt", AttrDefault::Str("")),
            attr("src", AttrDefault::Required),
            attr("title", AttrDefault::Null),
            attr("width", AttrDefault::Null),
        ],
        ..node(IMAGE, NodeKind::Leaf, "", "block")
    },
    NodeSpec {
        attrs: &[attr("label", AttrDefault::Required)],
        ..node(FOOTNOTE_DEFINITION, NodeKind::Container, "block+", "block")
    },
    NodeSpec {
        marks: Some(""),
        code: true,
        ..node(RAW_BLOCK, NodeKind::Textblock, "text*", "block")
    },
    node(TEXT, NodeKind::Atom, "", "inline"),
    node(HARD_BREAK, NodeKind::Atom, "", "inline"),
    NodeSpec {
        attrs: WIKI_ATTRS,
        ..node(WIKI_LINK, NodeKind::Atom, "", "inline")
    },
    NodeSpec {
        attrs: WIKI_ATTRS,
        ..node(EMBED, NodeKind::Atom, "", "inline")
    },
    NodeSpec {
        attrs: &[attr("name", AttrDefault::Required)],
        ..node(TAG, NodeKind::Atom, "", "inline")
    },
    NodeSpec {
        attrs: &[attr("name", AttrDefault::Required)],
        ..node(MENTION, NodeKind::Atom, "", "inline")
    },
    NodeSpec {
        attrs: &[attr("label", AttrDefault::Required)],
        ..node(FOOTNOTE_REF, NodeKind::Atom, "", "inline")
    },
];

const fn mark(name: &'static str, attrs: &'static [AttrSpec], inclusive: bool) -> MarkSpec {
    MarkSpec {
        name,
        attrs,
        inclusive,
    }
}

const MARKS: &[MarkSpec] = &[
    mark(
        LINK,
        &[
            attr("href", AttrDefault::Required),
            attr("title", AttrDefault::Null),
        ],
        false,
    ),
    mark(UNDERLINE, &[], true),
    mark(SIZE, &[attr("value", AttrDefault::Required)], true),
    mark(COLOR, &[attr("value", AttrDefault::Required)], true),
    mark(STRONG, &[], true),
    mark(EM, &[], true),
    mark(STRIKE, &[], true),
    mark(HIGHLIGHT, &[], true),
    mark(CODE, &[], true),
];

/// The editor schema.
pub fn schema_spec() -> SchemaSpec {
    SchemaSpec {
        version: SCHEMA_VERSION,
        nodes: NODES,
        marks: MARKS,
    }
}

pub(crate) fn node_spec(name: &str) -> Option<&'static NodeSpec> {
    NODES
        .iter()
        .find(|n| n.name == name && n.name != DOC && n.name != TEXT)
}

/// The content expression of `name`, the document root included.
pub(crate) fn content_of(name: &str) -> Option<&'static str> {
    NODES.iter().find(|n| n.name == name).map(|n| n.content)
}

/// Whether element children with these tags fit a content expression of
/// this schema: terms of a name, a group or `(a | b)`, each with an optional
/// `+`, `*` or `?`. Greedy matching suffices, since no term of an
/// expression here can take what a later one needs.
pub(crate) fn content_fits(content: &str, tags: &[&str]) -> bool {
    let fits = |alternatives: &[&str], tag: &str| {
        let group = node_spec(tag).map_or("", |s| s.group);
        alternatives.iter().any(|a| *a == tag || *a == group)
    };
    let mut at = 0;
    let mut rest = content.trim();
    while !rest.is_empty() {
        let (term, tail) = match rest.strip_prefix('(') {
            Some(inner) => match inner.split_once(')') {
                Some((alternatives, tail)) => (alternatives, tail),
                None => return false,
            },
            None => rest.split_at(
                rest.find(|c: char| c.is_whitespace() || "+*?".contains(c))
                    .unwrap_or(rest.len()),
            ),
        };
        let alternatives: Vec<&str> = term.split('|').map(str::trim).collect();
        let (min, many, tail) = match tail.chars().next() {
            Some('+') => (1, true, &tail[1..]),
            Some('*') => (0, true, &tail[1..]),
            Some('?') => (0, false, &tail[1..]),
            _ => (1, false, tail),
        };
        let mut taken = 0;
        while at < tags.len() && (many || taken == 0) && fits(&alternatives, tags[at]) {
            at += 1;
            taken += 1;
        }
        if taken < min {
            return false;
        }
        rest = tail.trim_start();
    }
    at == tags.len()
}

pub(crate) fn mark_name(name: &str) -> Option<&'static str> {
    MARKS.iter().find(|m| m.name == name).map(|m| m.name)
}

// -----------------------------------------------------------------------------
// Browser module
// -----------------------------------------------------------------------------

fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn json_attrs(out: &mut String, attrs: &[AttrSpec]) {
    out.push('{');
    for (i, a) in attrs.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        json_str(out, a.name);
        out.push_str(": ");
        match a.default {
            AttrDefault::Required => out.push_str("{}"),
            AttrDefault::Null => out.push_str("{ \"default\": null }"),
            AttrDefault::Int(n) => out.push_str(&format!("{{ \"default\": {n} }}")),
            AttrDefault::Bool(b) => out.push_str(&format!("{{ \"default\": {b} }}")),
            AttrDefault::Str(s) => {
                out.push_str("{ \"default\": ");
                json_str(out, s);
                out.push_str(" }");
            }
        }
    }
    out.push('}');
}

fn json_list(out: &mut String, values: impl Iterator<Item = &'static str>) {
    out.push('[');
    for (i, v) in values.enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        json_str(out, v);
    }
    out.push(']');
}

/// ES module with the schema for the browser editor. Deterministic bytes:
/// the build writes it only when they change.
pub fn schema_js() -> String {
    let mut out = String::new();
    out.push_str(
        "// Generated by tentaflow-richdoc (src/schema.rs) during the tentaflow-core build. Do not edit.\n\
         // Node and mark specs without DOM mapping; the editor adds toDOM/parseDOM.\n",
    );
    out.push_str(&format!(
        "export const RICHDOC_SCHEMA_VERSION = {SCHEMA_VERSION};\n"
    ));
    out.push_str("export const RICHDOC_NODES = [\n");
    for n in NODES {
        out.push_str("  { \"name\": ");
        json_str(&mut out, n.name);
        let field = |out: &mut String, key: &str, value: &str| {
            if !value.is_empty() {
                out.push_str(", ");
                json_str(out, key);
                out.push_str(": ");
                json_str(out, value);
            }
        };
        field(&mut out, "content", n.content);
        field(&mut out, "group", n.group);
        if n.kind == NodeKind::Atom && n.name != TEXT {
            out.push_str(", \"inline\": true, \"atom\": true");
        }
        if n.kind == NodeKind::Leaf {
            out.push_str(", \"atom\": true");
        }
        if let Some(marks) = n.marks {
            out.push_str(", \"marks\": ");
            json_str(&mut out, marks);
        }
        if n.code {
            out.push_str(", \"code\": true");
        }
        if n.defining {
            out.push_str(", \"defining\": true");
        }
        if n.isolating {
            out.push_str(", \"isolating\": true");
        }
        if let Some(role) = n.table_role {
            out.push_str(", \"tableRole\": ");
            json_str(&mut out, role);
        }
        if !n.attrs.is_empty() {
            out.push_str(", \"attrs\": ");
            json_attrs(&mut out, n.attrs);
        }
        out.push_str(" },\n");
    }
    out.push_str("];\nexport const RICHDOC_MARKS = [\n");
    for m in MARKS {
        out.push_str("  { \"name\": ");
        json_str(&mut out, m.name);
        if !m.inclusive {
            out.push_str(", \"inclusive\": false");
        }
        if !m.attrs.is_empty() {
            out.push_str(", \"attrs\": ");
            json_attrs(&mut out, m.attrs);
        }
        out.push_str(" },\n");
    }
    out.push_str("];\nexport const RICHDOC_SIZES = ");
    json_list(&mut out, Size::ALL.into_iter().map(Size::as_str));
    out.push_str(";\nexport const RICHDOC_COLORS = ");
    json_list(&mut out, Color::ALL.into_iter().map(Color::as_str));
    out.push_str(";\nexport const RICHDOC_CALLOUT_KINDS = ");
    json_list(
        &mut out,
        CalloutKind::ALL.into_iter().map(CalloutKind::as_str),
    );
    out.push_str(";\n");
    out
}
