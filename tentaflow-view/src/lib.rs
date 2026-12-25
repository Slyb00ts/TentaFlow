// =============================================================================
// File: tentaflow-view/src/lib.rs
// Purpose: The controls of TentaFlow. A control is state plus two functions:
//          `update` answers a message, `view` describes what is on the screen
//          as a tree of nodes. Nothing in this crate can reach a browser: the
//          tree is drawn by a `Surface` (HTML+CSS in tentaflow-view-web, plain
//          text in the tests, wgpu one day).
// =============================================================================

pub mod agents;
pub mod apps;
pub mod board;
pub mod busy;
pub mod calendar;
pub mod call;
pub mod cards;
pub mod changes;
pub mod chart;
pub mod code;
pub mod compose;
pub mod data;
pub mod days;
pub mod editor;
pub mod face;
pub mod files;
pub mod find;
pub mod form;
pub mod frame;
pub mod gauges;
pub mod grid;
pub mod head;
pub mod icons;
pub mod ink;
pub mod live;
pub mod locale;
pub mod login;
pub mod node;
pub mod org;
pub mod outcome;
pub mod output;
#[cfg(any(test, feature = "paper"))]
pub mod paper;
pub mod parts;
pub mod people;
pub mod plane;
pub mod prose;
pub mod qr;
pub mod quantum;
pub mod relations;
pub mod run;
pub mod scene;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_board;
#[cfg(test)]
mod tests_calendar;
#[cfg(test)]
mod tests_call;
#[cfg(test)]
mod tests_cards;
#[cfg(test)]
mod tests_changes;
#[cfg(test)]
mod tests_chart;
#[cfg(test)]
mod tests_console;
#[cfg(test)]
mod tests_editor;
#[cfg(test)]
mod tests_login;
#[cfg(test)]
mod tests_maps;
#[cfg(test)]
mod tests_outcome;
#[cfg(test)]
mod tests_quantum;
#[cfg(test)]
mod tests_settings;
#[cfg(test)]
mod tests_talk;
#[cfg(test)]
mod tests_work;
#[cfg(test)]
mod tests_writer;
pub mod settings;
pub mod talk;
pub mod terminal;
pub mod things;
pub mod threads;
pub mod toasts;
pub mod voice;
pub mod windows;
pub mod wizard;
pub mod writer;

pub use data::Tone;
pub use live::{Live, Surface};
pub use locale::Locale;
pub use node::{Caret, Does, Event, Key, Kind, Node, On, Phase, Place, Str, Written};
pub use run::{Control, Cx, Effect, Given, Nested, Task, Tell, Told, Work};
pub use toasts::Say;

/// Looks of everything in this crate, for a surface that understands CSS.
pub const STYLE: &str = concat!(include_str!("../style/tokens.css"), include_str!("../style/parts.css"), include_str!("../style/grid.css"), include_str!("../style/frame.css"), include_str!("../style/work.css"), include_str!("../style/talk.css"), include_str!("../style/chart.css"), include_str!("../style/cards.css"), include_str!("../style/board.css"), include_str!("../style/calendar.css"), include_str!("../style/writer.css"), include_str!("../style/find.css"), include_str!("../style/editor.css"), include_str!("../style/changes.css"), include_str!("../style/console.css"), include_str!("../style/plane.css"), include_str!("../style/quantum.css"), include_str!("../style/outcome.css"), include_str!("../style/call.css"), include_str!("../style/threads.css"), include_str!("../style/login.css"), include_str!("../style/settings.css"));

/// The example in the description of the design is built, so it stays true.
#[cfg(doctest)]
#[doc = include_str!("../../mockups_unified/README.md")]
struct Described;
