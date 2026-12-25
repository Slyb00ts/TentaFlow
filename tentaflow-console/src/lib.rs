// =============================================================================
// File: tentaflow-console/src/lib.rs
// Purpose: The screens of the program, made of the controls of tentaflow-view,
//          with what stands behind them: who is signed in, what is asked of the
//          server and what is kept. Nothing here can reach a browser; what a
//          screen needs of the place it runs in is in `Place`.
// Example: Program::new(server, "/tentaflow.png")
//              .screen("chat", |of| Chat::new(of.server, &of.me, of.locale))
// =============================================================================

pub mod around;
pub mod asks;
pub mod chat;
pub mod entry;
pub mod guest;
pub mod home;
pub mod idle;
pub mod link;
pub mod lost;
pub mod menu;
pub mod phone;
pub mod place;
#[cfg(any(test, feature = "play"))]
pub mod play;
pub mod program;
pub mod screen;
pub mod session;
#[cfg(test)]
mod tests_chat;
#[cfg(test)]
mod tests_entry;
#[cfg(test)]
mod tests_guest;
#[cfg(test)]
mod tests_home;
#[cfg(test)]
mod tests_link;
#[cfg(test)]
mod tests_phone;
#[cfg(test)]
mod tests_program;
pub mod words;

pub use link::{Ended, Follow, News, Refusal, Server, Why};
pub use place::Place;
pub use program::Program;
pub use screen::{Of, Screen};
