// =============================================================================
// File: tentaflow-view-web/src/lib.rs
// Purpose: The browser side of tentaflow-view: puts a control into an element of
//          the page, draws its tree as HTML and brings the events back.
// =============================================================================

mod agenda;
mod boards;
mod cards;
mod carry;
mod charts;
mod demo;
mod gallery;
mod host;
mod program;
mod screen;
mod settle;
mod shape;
mod shelf;
mod stage;
mod taken;
mod talks;
mod tip;

pub use host::{mount, Mounted};
pub use stage::stage;
pub use taken::taken_file;
