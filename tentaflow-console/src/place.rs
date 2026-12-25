// =============================================================================
// File: tentaflow-console/src/place.rs
// Purpose: What the program needs of the place it runs in: the clock, a line to
//          the server, what is kept between visits, files a person gives. A
//          browser is one such place (tentaflow-console-web), a test another.
// =============================================================================

use std::future::Future;
use std::pin::Pin;

use futures_channel::mpsc::UnboundedReceiver;

/// Something that comes after a while.
pub type Later<T> = Pin<Box<dyn Future<Output = T>>>;

/// What comes over a line.
#[derive(Debug)]
pub enum Heard {
    Frame(Vec<u8>),
    /// The other end closed it, and gave this number for the reason.
    Over(u16),
}

/// An open line to the server. Dropped, it is closed.
pub struct Line {
    pub send: Box<dyn Fn(Vec<u8>)>,
    pub hears: UnboundedReceiver<Heard>,
}

/// Something that happened to the place itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stir {
    /// Another window of the same person changed what is kept.
    Kept,
    /// The window is looked at again, or the network is back.
    Awake,
    /// The window goes away, and nothing is done after this.
    Leaves,
}

/// A picture a person gave, opened: its size and a small copy to show.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub width: u32,
    pub height: u32,
    /// An address the copy is shown from, with all of the copy in it.
    pub preview: String,
}

pub trait Place {
    /// Milliseconds since 1970.
    fn now(&self) -> f64;

    fn wait(&self, ms: u32) -> Later<()>;

    /// Does the work beside everything else, to its end.
    fn begin(&self, work: Later<()>);

    fn random(&self) -> u128;

    /// What is kept here under the name, between visits and for every window.
    fn kept(&self, name: &str) -> Option<String>;

    /// `false` when there is no room for it.
    fn keep(&self, name: &str, says: &str) -> bool;

    fn forget(&self, name: &str);

    /// A new line, in the name of whom the token was given to. `None` when it
    /// could not be opened; nobody can tell why.
    fn open(&self, token: Option<&str>) -> Later<Option<Line>>;

    /// Whether anything answers at the address of the server.
    fn reaches(&self) -> Later<bool>;

    fn stirs(&self) -> UnboundedReceiver<Stir>;

    /// A part of a file a person gave, by its ticket. `None` when it is gone.
    fn read(&self, ticket: u32, from: f64, to: f64) -> Later<Option<Vec<u8>>>;

    /// Opens a file as a picture; the copy is at most so long at its longer side.
    fn picture(&self, ticket: u32, longest: u32) -> Later<Option<Opened>>;

    /// A file for the person to keep.
    fn give(&self, name: &str, kind: &str, bytes: Vec<u8>);

    /// A window for a file that comes later. It has to be opened while the press
    /// that asked for it still counts.
    fn window(&self) -> Box<dyn FnOnce(Option<Vec<u8>>)>;

    fn sounds(&self, sound: Sound);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// Somebody was let in, or was not.
    In,
    Refused,
}

/// A name nobody else has: `3f1c…`, the way the server writes such names.
pub fn named(random: u128) -> String {
    let bits = (random & !(0xf << 76) & !(0x3 << 62)) | (0x4 << 76) | (0x2 << 62);
    let all = format!("{bits:032x}");
    format!("{}-{}-{}-{}-{}", &all[..8], &all[8..12], &all[12..16], &all[16..20], &all[20..])
}
