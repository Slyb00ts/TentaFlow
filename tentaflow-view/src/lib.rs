// =============================================================================
// File: tentaflow-view/src/lib.rs
// Purpose: The controls of TentaFlow. A control is state plus two functions:
//          `update` answers a message, `view` describes what is on the screen
//          as a tree of nodes. Nothing in this crate can reach a browser: the
//          tree is drawn by a `Surface` (HTML+CSS in tentaflow-view-web, plain
//          text in the tests, wgpu one day).
// =============================================================================

pub mod data;
pub mod grid;
pub mod icons;
pub mod live;
pub mod locale;
pub mod node;
#[cfg(test)]
mod paper;
pub mod parts;
pub mod run;

pub use live::{Live, Surface};
pub use locale::Locale;
pub use node::{Event, Key, Kind, Node, On, Phase, Place, Str};
pub use run::{Control, Cx, Effect};

/// Looks of everything in this crate, for a surface that understands CSS.
pub const STYLE: &str = concat!(include_str!("../style/tokens.css"), include_str!("../style/parts.css"), include_str!("../style/grid.css"));
