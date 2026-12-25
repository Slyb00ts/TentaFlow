// =============================================================================
// File: tentaflow-view-web/src/lib.rs
// Purpose: The browser side of tentaflow-view: puts a control into an element of
//          the page, draws its tree as HTML and brings the events back.
// =============================================================================

mod carry;
mod host;
mod paint;
mod screen;
mod settle;
mod shape;
mod stage;
mod taken;
mod tip;
mod writing;

#[cfg(feature = "gallery")]
mod agenda;
#[cfg(feature = "gallery")]
mod boards;
#[cfg(feature = "gallery")]
mod calls;
#[cfg(feature = "gallery")]
mod cards;
#[cfg(feature = "gallery")]
mod charts;
#[cfg(feature = "gallery")]
mod codes;
#[cfg(feature = "gallery")]
mod consoles;
#[cfg(feature = "gallery")]
mod demo;
#[cfg(feature = "gallery")]
mod drafts;
#[cfg(feature = "gallery")]
mod entries;
#[cfg(feature = "gallery")]
mod gallery;
#[cfg(feature = "gallery")]
mod maps;
#[cfg(feature = "gallery")]
mod notes;
#[cfg(feature = "gallery")]
mod outcomes;
#[cfg(feature = "gallery")]
mod program;
#[cfg(feature = "gallery")]
mod quantum;
#[cfg(feature = "gallery")]
mod remote;
#[cfg(feature = "gallery")]
mod shelf;
#[cfg(feature = "gallery")]
mod talks;
#[cfg(feature = "gallery")]
mod versions;

/// Without it a failure is only "unreachable executed", and nobody knows where.
#[wasm_bindgen::prelude::wasm_bindgen(start)]
fn begin() {
    std::panic::set_hook(Box::new(|why| web_sys::console::error_1(&why.to_string().into())));
}

pub use host::{mount, Mounted};
pub use stage::{locale, stage};
pub use taken::taken_file;
