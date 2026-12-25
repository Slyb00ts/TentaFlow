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
mod entries;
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

/// Without it a failure is only "unreachable executed", and nobody knows where.
#[wasm_bindgen::prelude::wasm_bindgen(start)]
fn begin() {
    std::panic::set_hook(Box::new(|why| web_sys::console::error_1(&why.to_string().into())));
}

pub use host::{mount, Mounted};
pub use stage::stage;
pub use taken::taken_file;
