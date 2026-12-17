// =============================================================================
// File: markdown/mod.rs - markdown dialect of notes (plan 7.3): CommonMark +
//       GFM tables, task lists, strikethrough, footnotes and alerts, plus the
//       dialect's own inline syntax. `parse` never fails; `serialize` writes
//       the canonical form.
// Example: assert_eq!(serialize(&parse("# A\n")), "# A\n");
// =============================================================================

mod inline;
mod parse;
mod serialize;
pub(crate) mod syntax;

pub use parse::{parse, parse_with_lines};
pub use serialize::serialize;

/// A construct the model cannot hold; the enclosing top-level block is kept
/// as a raw block instead.
#[derive(Debug)]
pub(crate) struct Unrepresentable;
