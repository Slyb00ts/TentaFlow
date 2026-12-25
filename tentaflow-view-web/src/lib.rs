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
mod codes;
mod consoles;
mod maps;
mod outcomes;
mod paint;
mod quantum;
mod remote;
mod demo;
mod calls;
mod gallery;
mod host;
mod notes;
mod program;
mod screen;
mod settle;
mod shape;
mod shelf;
mod stage;
mod taken;
mod talks;
mod tip;
mod versions;
mod writing;

pub use host::{mount, Mounted};
pub use stage::stage;
pub use taken::taken_file;
