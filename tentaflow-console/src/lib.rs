// =============================================================================
// File: tentaflow-console/src/lib.rs
// Purpose: The screens of the program, made of the controls of tentaflow-view,
//          with what stands behind them: who is signed in, what is asked of the
//          server and what is kept. Nothing here can reach a browser; what a
//          screen needs of the place it runs in is in `Place`.
// =============================================================================

pub mod asks;
pub mod chat;
pub mod entry;
pub mod link;
pub mod place;
#[cfg(any(test, feature = "play"))]
pub mod play;
pub mod screen;
pub mod session;
#[cfg(test)]
mod tests_chat;
#[cfg(test)]
mod tests_entry;
#[cfg(test)]
mod tests_link;
pub mod words;

pub use link::{Ended, Follow, News, Refusal, Server, Why};
pub use place::Place;
pub use screen::Screen;
