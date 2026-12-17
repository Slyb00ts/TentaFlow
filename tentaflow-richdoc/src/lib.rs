// =============================================================================
// File: lib.rs - tentaflow-richdoc: the one converter of note content between
//       the markdown dialect, the strict document model and the Yjs document
//       the editor shares (y-prosemirror layout). Pure Rust without I/O or
//       threads, so it also builds for WASM.
// Example: let md = serialize(&parse("* a\n")); // "- a\n"
// =============================================================================

mod diff;
mod markdown;
pub mod model;
mod schema;
mod text;
mod ydoc;

pub use diff::{apply_markdown, body_index, delete_range, restore_from, set_title, MarkdownEdit};
pub use markdown::{parse, parse_with_lines, serialize};
pub use model::Doc;
pub use schema::{
    schema_js, schema_spec, AttrDefault, AttrSpec, MarkSpec, NodeKind, NodeSpec, SchemaSpec,
    SCHEMA_VERSION,
};
pub use text::{plain_text, word_count};
pub use ydoc::{
    check_schema, fields_digest, from_ydoc, init_client_id, initial_row_id, initial_update,
    new_ydoc, schema_version, to_ydoc, InitialUpdate, Order, BODY, META, TITLE,
};

/// Errors of reading a Yjs document into the model.
#[derive(Debug, thiserror::Error)]
pub enum RichdocError {
    #[error("unknown node type `{0}` in the document")]
    UnknownNode(String),
    #[error("unknown mark `{0}` in the document")]
    UnknownMark(String),
    #[error("node `{0}` where the schema does not allow it")]
    Misplaced(String),
    #[error("embedded value inside document text")]
    Embedded,
}
