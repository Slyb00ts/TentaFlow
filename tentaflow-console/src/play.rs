// =============================================================================
// File: tentaflow-console/src/play.rs
// Purpose: A server that is only played: it hears what the program asks, reads it
//          the way a server would, and says what it is told to. The tests hold
//          it in their hands; a page of the catalogue lets it act by itself.
// =============================================================================

use std::rc::Rc;

use futures_channel::mpsc;
use serde::de::DeserializeOwned;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use tentaflow_protocol::cbor;
use tentaflow_protocol::envelope::{message_kind, Envelope, EnvelopeFlags, SCHEMA_VERSION};
use tentaflow_protocol::message_body::{ProtocolError, ProtocolErrorCode};

use crate::asks::Said;
use crate::place::{Heard, Line};

/// Something said under a path of names, as `MessageBody` has them.
struct Says<'a, T>(&'a [&'a str], &'a T);

impl<T: Serialize> Serialize for Says<'_, T> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let (name, rest) = self.0.split_first().expect("it has a name");
        let mut map = to.serialize_map(Some(1))?;
        if rest.is_empty() {
            map.serialize_entry(name, self.1)?;
        } else {
            map.serialize_entry(name, &Says(rest, self.1))?;
        }
        map.end()
    }
}

/// The way back to whoever asked.
#[derive(Clone)]
pub struct Back {
    to: mpsc::UnboundedSender<Heard>,
    number: u64,
}

impl Back {
    fn frame(&self, path: &[&str], says: &impl Serialize, flags: EnvelopeFlags) {
        let body = cbor::encode(&Says(path, says)).expect("it can be written");
        let mut frame = Envelope::new_direct(self.number, 1, message_kind::META_HEARTBEAT, body);
        frame.flags = flags;
        let _ = self.to.unbounded_send(Heard::Frame(cbor::encode(&frame).expect("a frame can be written")));
    }

    pub fn answers(&self, path: &[&str], says: &impl Serialize) {
        self.frame(path, says, EnvelopeFlags::empty());
    }

    pub fn piece(&self, path: &[&str], says: &impl Serialize) {
        self.frame(path, says, EnvelopeFlags::IS_STREAM_CHUNK);
    }

    /// The server offers to go on with it on another line first, as it always does.
    pub fn ends(&self, path: &[&str], says: &impl Serialize) {
        self.frame(&["SubscribeResumeOffer", "resume_token"], &serde_bytes::Bytes::new(b"token"), EnvelopeFlags::empty());
        self.frame(path, says, EnvelopeFlags::IS_STREAM_END);
    }

    pub fn refuses(&self, code: ProtocolErrorCode, says: &str) {
        self.frame(&["Error"], &ProtocolError::new(code, says), EnvelopeFlags::IS_ERROR);
    }

    /// The whole line is closed.
    pub fn breaks(&self, why: u16) {
        self.closes(why, "");
    }

    pub fn closes(&self, why: u16, says: &str) {
        let _ = self.to.unbounded_send(Heard::Over(why, says.to_owned()));
    }

    /// Something nobody asked for.
    pub fn tells(&self, path: &[&str], says: &impl Serialize) {
        Back { to: self.to.clone(), number: 0 }.answers(path, says);
    }
}

/// Something the program asked.
#[derive(Clone)]
pub struct Asked {
    pub said: Said,
    pub back: Back,
    /// In whose name.
    pub token: Option<String>,
}

impl Asked {
    /// The question, when it goes under this path.
    pub fn reads<T: DeserializeOwned>(&self, path: &[&str]) -> Option<T> {
        self.said.clone().read(path)
    }

    pub fn is(&self, path: &[&str]) -> bool {
        path.iter().try_fold(self.said.clone(), |said, name| said.under(name)).is_some()
    }

    /// The number the question and its answers go under.
    pub fn number(&self) -> u64 {
        self.back.number
    }
}

/// A line to a played server. It greets by itself and answers beats; everything
/// else is given to `hears`.
pub fn line(token: Option<&str>, hears: Rc<dyn Fn(Asked)>) -> Line {
    let (to, from) = mpsc::unbounded();
    let token = token.map(str::to_owned);
    let last = std::cell::Cell::new(0);
    let send = move |frame: Vec<u8>| {
        let envelope: Envelope = cbor::decode(&frame).expect("a frame of the program");
        assert!(envelope.sequence > last.replace(envelope.sequence), "the server takes a frame out of its turn for one sent twice");
        let said = Said(cbor::decode(&envelope.body).expect("a question of the program"));
        let asked = Asked { back: Back { to: to.clone(), number: envelope.correlation_id }, said, token: token.clone() };
        if asked.is(&["MetaSchemaVersionCheck"]) {
            #[derive(Serialize)]
            struct Ack {
                server_version: u16,
                accepted: bool,
                asset_build_hash: String,
            }
            asked.back.answers(&["MetaSchemaVersionAck"], &Ack { server_version: SCHEMA_VERSION, accepted: true, asset_build_hash: String::new() });
        } else if !asked.is(&["MetaHeartbeat"]) {
            hears(asked);
        }
    };
    Line { send: Box::new(send), hears: from }
}

pub use stage::{Played, Stage};

mod stage {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::future::poll_fn;
    use std::rc::{Rc, Weak};
    use std::task::{Context, Poll, Waker};

    use futures_channel::mpsc;

    use super::{line, Asked};
    use crate::place::{Audio, Deaf, Later, Line, Opened, Place, Sound, Stir};

    /// Samples in a second of the played microphone, and in one piece of its sound.
    const RATE: f64 = 48_000.0;
    const PIECE: usize = 960;

    /// A loudspeaker and a microphone nobody hears.
    pub struct Played {
        now: Rc<Cell<f64>>,
        begins: f64,
        ear: RefCell<Option<mpsc::UnboundedSender<Vec<f32>>>>,
        /// Why nobody hears anything.
        deaf: Option<Deaf>,
        pub hears: Cell<bool>,
        pub loud: Cell<bool>,
        /// What is to be heard: from when, and until when, in seconds.
        pub plays: RefCell<Vec<(f64, f64)>>,
    }

    impl Audio for Played {
        fn now(&self) -> f64 {
            (self.now.get() - self.begins) / 1000.0
        }

        fn rate(&self) -> f64 {
            RATE
        }

        fn microphone(&self) -> Later<Result<mpsc::UnboundedReceiver<Vec<f32>>, Deaf>> {
            let (to, from) = mpsc::unbounded();
            *self.ear.borrow_mut() = Some(to);
            let deaf = self.deaf;
            Box::pin(async move { deaf.map_or(Ok(from), Err) })
        }

        fn hears(&self, on: bool) {
            self.hears.set(on);
        }

        fn plays(&self, samples: &[f32], rate: u32, at: f64) {
            self.plays.borrow_mut().push((at, at + samples.len() as f64 / f64::from(rate)));
        }

        fn hush(&self) {
            let now = self.now();
            self.plays.borrow_mut().iter_mut().for_each(|(_, until)| *until = until.min(now));
        }

        fn loud(&self, on: bool) {
            self.loud.set(on);
        }

        fn reads(&self, _file: Vec<u8>) -> Later<Option<(Vec<f32>, u32)>> {
            Box::pin(async { None })
        }
    }

    /// A place without a browser: its clock goes when it is told to, and what is
    /// asked lies here until somebody answers it.
    pub struct Stage {
        own: Weak<Stage>,
        now: Rc<Cell<f64>>,
        random: Cell<u128>,
        pub kept: RefCell<BTreeMap<String, String>>,
        /// Letters there is room for.
        pub room: Cell<usize>,
        works: RefCell<Vec<Later<()>>>,
        begun: RefCell<Vec<Later<()>>>,
        /// Whether a line can be opened, and whether the server answers otherwise.
        pub opens: Cell<bool>,
        pub reaches: Cell<bool>,
        pub online: Cell<bool>,
        pub touched: Cell<f64>,
        /// The addresses gone to, and the last of them is where the person is.
        pub addresses: RefCell<Vec<String>>,
        pub out: RefCell<Vec<String>>,
        /// There is no other program that has the screens this one does not.
        pub alone: Cell<bool>,
        pub reloads: Cell<usize>,
        pub lines: Cell<usize>,
        pub asked: Rc<RefCell<Vec<Asked>>>,
        stirs: RefCell<Vec<mpsc::UnboundedSender<Stir>>>,
        pub files: RefCell<HashMap<u32, Vec<u8>>>,
        /// Files whose bytes do not come yet.
        pub slow: Rc<RefCell<HashSet<u32>>>,
        pub pictures: RefCell<HashMap<u32, Opened>>,
        pub given: RefCell<Vec<(String, Vec<u8>)>>,
        pub sounds: RefCell<Vec<Sound>>,
        audio: RefCell<Weak<Played>>,
        /// Why there is no microphone.
        pub deaf: Cell<Option<Deaf>>,
        pub parts: RefCell<HashMap<String, Vec<u8>>>,
    }

    impl Stage {
        pub fn new() -> Rc<Stage> {
            Rc::new_cyclic(|own| Stage {
                own: own.clone(),
                // 25 December 2026, 09:00.
                now: Rc::new(Cell::new(1_798_189_200_000.0)),
                random: Cell::new(1),
                kept: RefCell::default(),
                room: Cell::new(usize::MAX),
                works: RefCell::default(),
                begun: RefCell::default(),
                opens: Cell::new(true),
                reaches: Cell::new(true),
                online: Cell::new(true),
                touched: Cell::new(1_798_189_200_000.0),
                addresses: RefCell::default(),
                out: RefCell::default(),
                alone: Cell::default(),
                reloads: Cell::new(0),
                lines: Cell::new(0),
                asked: Rc::default(),
                stirs: RefCell::default(),
                files: RefCell::default(),
                slow: Rc::default(),
                pictures: RefCell::default(),
                given: RefCell::default(),
                sounds: RefCell::default(),
                audio: RefCell::default(),
                deaf: Cell::default(),
                parts: RefCell::default(),
            })
        }

        /// The conversation by voice that goes on; `None` when the microphone and
        /// the loudspeaker are free.
        pub fn audio(&self) -> Option<Rc<Played>> {
            self.audio.borrow().upgrade()
        }

        /// The microphone hears this for so long, and `each` is done after every
        /// piece of it. While it is off it hears silence.
        pub fn hears(&self, loud: f32, ms: f64, mut each: impl FnMut()) {
            let long = PIECE as f64 * 1000.0 / RATE;
            for _ in 0..(ms / long).ceil() as usize {
                self.now.set(self.now.get() + long);
                if let Some(audio) = self.audio() {
                    let loud = if audio.hears.get() { loud } else { 0.0 };
                    // As loud as it is said, whichever part of it is looked at.
                    let piece = (0..PIECE).map(|nth| if nth % 40 < 20 { loud } else { -loud }).collect();
                    if let Some(ear) = &*audio.ear.borrow() {
                        let _ = ear.unbounded_send(piece);
                    }
                }
                self.run();
                each();
            }
        }

        /// Lets everything go as far as it can without the clock.
        pub fn run(&self) {
            for _ in 0..12 {
                let mut works = std::mem::take(&mut *self.works.borrow_mut());
                works.append(&mut self.begun.borrow_mut());
                works.retain_mut(|work| work.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
                self.works.borrow_mut().append(&mut works);
            }
        }

        /// Time goes on, in steps short enough that nothing is passed over.
        pub fn pass(&self, ms: f64) {
            let until = self.now.get() + ms;
            while self.now.get() < until {
                self.now.set((self.now.get() + 200.0).min(until));
                self.run();
            }
        }

        pub fn stir(&self, stir: Stir) {
            for to in self.stirs.borrow().iter() {
                let _ = to.unbounded_send(stir);
            }
            self.run();
        }

        /// Takes the oldest question under this path that nobody answered.
        pub fn asked(&self, path: &[&str]) -> Asked {
            self.run();
            let mut asked = self.asked.borrow_mut();
            let at = asked.iter().position(|one| one.is(path)).unwrap_or_else(|| panic!("nobody asked {path:?}: {:?}", asked.iter().map(|one| &one.said).collect::<Vec<_>>()));
            asked.remove(at)
        }

        pub fn is_asked(&self, path: &[&str]) -> bool {
            self.run();
            self.asked.borrow().iter().any(|one| one.is(path))
        }
    }

    impl Place for Stage {
        fn now(&self) -> f64 {
            self.now.get()
        }

        fn wait(&self, ms: u32) -> Later<()> {
            let (now, until) = (self.now.clone(), self.now.get() + f64::from(ms));
            Box::pin(poll_fn(move |_| if now.get() >= until { Poll::Ready(()) } else { Poll::Pending }))
        }

        fn begin(&self, work: Later<()>) {
            self.begun.borrow_mut().push(work);
        }

        fn random(&self) -> u128 {
            self.random.set(self.random.get() + 1);
            self.random.get()
        }

        fn kept(&self, name: &str) -> Option<String> {
            self.kept.borrow().get(name).cloned()
        }

        fn keep(&self, name: &str, says: &str) -> bool {
            let fits = says.len() <= self.room.get();
            if fits {
                self.kept.borrow_mut().insert(name.to_owned(), says.to_owned());
            }
            fits
        }

        fn forget(&self, name: &str) {
            self.kept.borrow_mut().remove(name);
        }

        fn open(&self, token: Option<&str>) -> Later<Option<Line>> {
            let asked = self.asked.clone();
            self.lines.set(self.lines.get() + 1);
            let line = self.opens.get().then(|| line(token, Rc::new(move |one| asked.borrow_mut().push(one))));
            Box::pin(async move { line })
        }

        fn reaches(&self) -> Later<bool> {
            let reaches = self.reaches.get();
            Box::pin(async move { reaches })
        }

        fn online(&self) -> bool {
            self.online.get()
        }

        fn host(&self) -> String {
            "tentaflow.szpital.pl:8443".into()
        }

        fn language(&self) -> String {
            "pl".into()
        }

        fn touched(&self) -> f64 {
            self.touched.get()
        }

        fn address(&self) -> String {
            self.addresses.borrow().last().cloned().unwrap_or_default()
        }

        fn go(&self, address: &str) {
            self.addresses.borrow_mut().push(address.to_owned());
        }

        fn go_out(&self, address: &str) -> bool {
            self.out.borrow_mut().push(address.to_owned());
            !self.alone.get()
        }

        fn reload(&self) {
            self.reloads.set(self.reloads.get() + 1);
        }

        fn stirs(&self) -> mpsc::UnboundedReceiver<Stir> {
            let (to, from) = mpsc::unbounded();
            self.stirs.borrow_mut().push(to);
            from
        }

        fn read(&self, ticket: u32, from: f64, to: f64) -> Later<Option<Vec<u8>>> {
            let bytes = self.files.borrow().get(&ticket).map(|all| all[(from as usize).min(all.len())..(to as usize).min(all.len())].to_vec());
            let slow = self.slow.clone();
            Box::pin(poll_fn(move |_| if slow.borrow().contains(&ticket) { Poll::Pending } else { Poll::Ready(bytes.clone()) }))
        }

        fn picture(&self, ticket: u32, _longest: u32) -> Later<Option<Opened>> {
            let opened = self.pictures.borrow().get(&ticket).cloned();
            Box::pin(async move { opened })
        }

        fn give(&self, name: &str, _kind: &str, bytes: Vec<u8>) {
            self.given.borrow_mut().push((name.to_owned(), bytes));
        }

        fn window(&self) -> Box<dyn FnOnce(Option<Vec<u8>>)> {
            let own = self.own.upgrade().expect("somebody holds the stage");
            Box::new(move |bytes| {
                if let Some(bytes) = bytes {
                    own.given.borrow_mut().push(("window".into(), bytes));
                }
            })
        }

        fn sounds(&self, sound: Sound) {
            self.sounds.borrow_mut().push(sound);
        }

        fn audio(&self) -> Rc<dyn Audio> {
            let audio = Rc::new(Played { now: self.now.clone(), begins: self.now.get(), ear: RefCell::default(), deaf: self.deaf.get(), hears: Cell::new(true), loud: Cell::new(true), plays: RefCell::default() });
            *self.audio.borrow_mut() = Rc::downgrade(&audio);
            audio
        }

        fn part(&self, name: &str) -> Later<Option<Vec<u8>>> {
            let part = self.parts.borrow().get(name).cloned();
            Box::pin(async move { part })
        }
    }
}
