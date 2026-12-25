// =============================================================================
// File: tentaflow-console/src/place.rs
// Purpose: What the program needs of the place it runs in: the clock, a line to
//          the server, what is kept between visits, files a person gives. A
//          browser is one such place (tentaflow-console-web), a test another.
// =============================================================================

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use futures_channel::mpsc::UnboundedReceiver;

/// Something that comes after a while.
pub type Later<T> = Pin<Box<dyn Future<Output = T>>>;

/// What comes over a line.
#[derive(Debug)]
pub enum Heard {
    Frame(Vec<u8>),
    /// The other end closed it, and gave this number and these words for the reason.
    Over(u16, String),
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
    /// The address changed: somebody went back, or wrote another one.
    Moved,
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

    /// `false` when the computer knows that it has no network at all.
    fn online(&self) -> bool;

    /// What the server is called at its address: `tentaflow.szpital.pl:8443`.
    fn host(&self) -> String;

    /// The first language of the person, as the place knows it: `pl`.
    fn language(&self) -> String;

    /// When somebody last touched a key, the pointer or the screen here.
    fn touched(&self) -> f64;

    /// Where in the program the person is: `chat`, `tentaquant?instance=lab`.
    /// Empty when the address says nothing.
    fn address(&self) -> String;

    /// Another address, from which one can come back to this one.
    fn go(&self, address: &str);

    /// A screen this program does not have; the one before it may. `false` when
    /// there is no other program here.
    fn go_out(&self, address: &str) -> bool;

    /// Loads the program again, with everything of it from the server.
    fn reload(&self);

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

    /// The microphone and the loudspeaker for one conversation; dropped, both are
    /// free again. It has to be asked for while a press still counts.
    fn audio(&self) -> Rc<dyn Audio>;

    /// A file that belongs to the program: `portrait.mesh`.
    fn part(&self, name: &str) -> Later<Option<Vec<u8>>>;
}

pub trait Audio {
    /// Seconds, for as long as the sound goes: what is to be heard is given its
    /// time by this clock.
    fn now(&self) -> f64;

    /// Samples of one voice in a second, for the microphone.
    fn rate(&self) -> f64;

    /// Asks the person for the microphone. The pieces of what it hears come one
    /// after another, about fifty in a second, also while it is turned off: they
    /// are silence then.
    fn microphone(&self) -> Later<Result<UnboundedReceiver<Vec<f32>>, Deaf>>;

    fn hears(&self, on: bool);

    /// Gives the loudspeaker what it is to play at that time.
    fn plays(&self, samples: &[f32], rate: u32, at: f64);

    /// Nothing of what it was given is heard any more.
    fn hush(&self);

    fn loud(&self, on: bool);

    /// Reads a file with sound, `audio/wav` or another one: samples and their rate.
    fn reads(&self, file: Vec<u8>) -> Later<Option<(Vec<f32>, u32)>>;
}

/// Why there is no microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deaf {
    /// The person said no.
    Refused,
    Missing,
    /// Another program has it.
    Taken,
    /// A place gives it only to pages that came in a safe way.
    Unsafe,
    /// The place has no way to it.
    Unknown,
    /// What brings its sound here cannot run, or was not loaded.
    Unable,
    Unloaded,
    Broken,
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
