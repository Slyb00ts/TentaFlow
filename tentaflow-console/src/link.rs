// =============================================================================
// File: tentaflow-console/src/link.rs
// Purpose: The talk with the server. One line serves the whole window: questions
//          and answers go over it at the same time, each with its number. When
//          the line breaks it is opened again by itself, and whoever waited is
//          told so.
// Example: let me = server.ask(Me).await?;
//          let mut answer = server.follow(question);
//          while let Some(piece) = answer.next().await { … }
// =============================================================================

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::future::{poll_fn, Future};
use std::marker::PhantomData;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::Poll;

use futures_channel::{mpsc, oneshot};
use futures_core::Stream;
use tentaflow_protocol::cbor;
use tentaflow_protocol::envelope::{message_kind, Envelope, EnvelopeFlags, SCHEMA_VERSION};
use tentaflow_protocol::message_body::{ErrorReason, ProtocolError, ProtocolErrorCode};

use crate::asks::{Beats, Greeted, Greets, Hush, Question, Reads, Said, Written};
use crate::place::{Heard, Later, Line, Place, Stir};
use crate::session::{is_over, Session};

/// So long an answer is waited for.
const WAITS_MS: u32 = 30_000;
const GREETING_MS: u32 = 5_000;
/// The line is tried so often, and is dead when nothing came for longer than
/// two such tries and a bit.
const BEAT_MS: u32 = 15_000;
const SILENCE_MS: f64 = BEAT_MS as f64 * 2.0 + 5_000.0;
/// The time to the next try grows from the first of these to the second.
const AGAIN_MS: (f64, f64) = (1_000.0, 30_000.0);
/// The server closed the line because the session is over; these words come with
/// it when the reason is that nobody was there.
const SESSION_OVER: u16 = 4011;
const NOBODY_THERE: &str = "session_idle";
/// A place does not say why a line did not open. After so many times, with a
/// server that answers otherwise, it is the token.
const TRIES_WITH_TOKEN: u32 = 3;

/// Why there is no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The server says no, and this is what kind of no it is.
    Says(ProtocolErrorCode),
    /// There is no line to the server now.
    Away,
    /// The line broke while the answer was on its way.
    Broke,
    /// Nothing came in time.
    Late,
    /// The session of this window ended.
    Ended,
    /// Something came that is no answer to this.
    Strange,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub why: Why,
    /// What the server said, in English, for whoever looks into it.
    pub says: String,
    /// The same as a code a screen has its own words for.
    pub reason: Option<ErrorReason>,
}

impl Refusal {
    pub fn new(why: Why, says: impl Into<String>) -> Refusal {
        Refusal { why, says: says.into(), reason: None }
    }

    pub fn is(&self, code: ProtocolErrorCode) -> bool {
        self.why == Why::Says(code)
    }

    pub fn reason(&self) -> &str {
        self.reason.as_ref().map_or("", |reason| reason.code.as_str())
    }
}

impl From<ProtocolError> for Refusal {
    fn from(error: ProtocolError) -> Refusal {
        Refusal { why: Why::Says(error.code), says: error.message, reason: error.reason }
    }
}

/// How the line is, for whoever wants to know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    Here,
    /// It broke, or could not be opened; the next try comes after this time.
    Away { again_ms: u32, tries: u32 },
    Ended(Ended),
    /// The server is newer than this program: it has to be loaded again.
    Outdated,
}

/// How a session ended that nobody ended here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// Its time is over, or the server ended it.
    Over,
    /// The server ended it, because for too long nobody did anything.
    Idle,
    /// Another window signed out, or signed somebody else in; this one is in
    /// that session now.
    Elsewhere,
}

enum Order {
    /// Begin from the start: the session changed, or somebody does not want to wait.
    Again,
    /// See whether the line still lives.
    Look,
}

enum Reply {
    Piece(Said),
    /// The last piece.
    End(Said),
    No(Refusal),
}

/// The server, as the screens see it. Everybody holds the same one.
#[derive(Clone)]
pub struct Server(Rc<Link>);

struct Link {
    place: Rc<dyn Place>,
    session: RefCell<Session>,
    state: RefCell<State>,
    orders: mpsc::UnboundedSender<Order>,
}

struct State {
    line: Option<Line>,
    /// Between two tries; what is asked now has nowhere to go.
    away: bool,
    next: u64,
    sequence: u64,
    /// Questions with one answer.
    waiting: HashMap<u64, oneshot::Sender<Result<Said, Refusal>>>,
    /// Questions whose answers come in pieces.
    streams: HashMap<u64, mpsc::UnboundedSender<Reply>>,
    /// Asked while the line was opening.
    held: VecDeque<(u64, Vec<u8>)>,
    news: Vec<mpsc::UnboundedSender<News>>,
    /// Who wants to hear what nobody asked for.
    unasked: Vec<mpsc::UnboundedSender<Said>>,
    last: Option<News>,
}

impl State {
    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn tell(&mut self, news: News) {
        self.last = Some(news);
        self.news.retain(|to| to.unbounded_send(news).is_ok());
    }

    /// Nobody gets an answer any more.
    fn refuse_all(&mut self, why: Refusal) {
        for (_, to) in self.waiting.drain() {
            let _ = to.send(Err(why.clone()));
        }
        for (_, to) in self.streams.drain() {
            let _ = to.unbounded_send(Reply::No(why.clone()));
        }
        self.held.clear();
    }
}

impl Server {
    /// Begins at once: the line is open before anybody signs in.
    pub fn new(place: Rc<dyn Place>) -> Server {
        let (orders, comes) = mpsc::unbounded();
        // Numbers of two windows, or of two visits, are not mixed up in a log.
        let next = (place.random() as u64 & 0xffff) << 32;
        let state = State { line: None, away: false, next, sequence: 0, waiting: HashMap::new(), streams: HashMap::new(), held: VecDeque::new(), news: Vec::new(), unasked: Vec::new(), last: None };
        let link = Rc::new(Link { session: RefCell::new(Session::new(place.clone())), place: place.clone(), state: RefCell::new(state), orders });
        place.begin(Box::pin(lives(Rc::downgrade(&link), comes)));
        place.begin(Box::pin(stirs(Rc::downgrade(&link), place.stirs())));
        Server(link)
    }

    pub fn place(&self) -> &Rc<dyn Place> {
        &self.0.place
    }

    pub fn is_here(&self) -> bool {
        self.0.state.borrow().line.is_some()
    }

    /// Somebody is signed in, as far as this window knows.
    pub fn has_session(&self) -> bool {
        self.0.session.borrow().token().is_some()
    }

    /// How the line is from now on, and first how it is now.
    pub fn news(&self) -> mpsc::UnboundedReceiver<News> {
        let (to, from) = mpsc::unbounded();
        let mut state = self.0.state.borrow_mut();
        if let Some(last) = state.last {
            let _ = to.unbounded_send(last);
        }
        state.news.push(to);
        from
    }

    /// What the server says by itself: that a right was given or taken away,
    /// that a task came.
    pub fn unasked(&self) -> mpsc::UnboundedReceiver<Said> {
        let (to, from) = mpsc::unbounded();
        self.0.state.borrow_mut().unasked.push(to);
        from
    }

    /// Everything is asked in this name from now on.
    pub fn begin_session(&self, token: &str) {
        self.0.session.borrow_mut().begin(token);
        self.0.renew();
    }

    pub fn end_session(&self) {
        self.0.session.borrow_mut().end();
        self.0.renew();
    }

    /// Does not wait for the next try.
    pub fn try_now(&self) {
        let _ = self.0.orders.unbounded_send(Order::Again);
    }

    /// Asks now; the answer comes when it comes. What waits for it does not have
    /// to be kept: the question was sent anyway.
    pub fn ask<Q: Question>(&self, question: Q) -> impl Future<Output = Result<Q::Answer, Refusal>> + 'static {
        self.ask_for(question, WAITS_MS)
    }

    /// The same with another time to wait.
    pub fn ask_for<Q: Question>(&self, question: Q, ms: u32) -> impl Future<Output = Result<Q::Answer, Refusal>> + 'static {
        let sent = self.0.may_ask().map(|()| {
            let (to, from) = oneshot::channel();
            let number = self.0.state.borrow_mut().number();
            self.0.state.borrow_mut().waiting.insert(number, to);
            self.0.send(number, written(&question));
            (number, from)
        });
        let link = self.0.clone();
        async move {
            let (number, mut from) = sent?;
            let mut late = link.place.wait(ms);
            let came = poll_fn(|cx| match Pin::new(&mut from).poll(cx) {
                Poll::Ready(came) => Poll::Ready(came.unwrap_or_else(|_| Err(Refusal::new(Why::Ended, "")))),
                Poll::Pending => late.as_mut().poll(cx).map(|()| Err(Refusal::new(Why::Late, ""))),
            })
            .await;
            if matches!(&came, Err(why) if why.why == Why::Late) {
                let mut state = link.state.borrow_mut();
                state.waiting.remove(&number);
                // Nobody waits for it any more, so it does not go out later either.
                state.held.retain(|(own, _)| *own != number);
            }
            read(came?)
        }
    }

    /// Asks for an answer that comes in pieces. When what is given back is dropped
    /// before the end, the server is told that nobody listens.
    pub fn follow<Q: Question>(&self, question: Q) -> Follow<Q::Answer> {
        let (to, from) = mpsc::unbounded();
        let mut number = None;
        match self.0.may_ask() {
            Err(why) => drop(to.unbounded_send(Reply::No(why))),
            Ok(()) => {
                let own = self.0.state.borrow_mut().number();
                self.0.state.borrow_mut().streams.insert(own, to);
                self.0.send(own, written(&question));
                number = Some(own);
            }
        }
        Follow { link: Rc::downgrade(&self.0), number, from, answer: PhantomData }
    }
}

fn written<Q: Question>(question: &Q) -> Vec<u8> {
    cbor::encode(&Written(question)).expect("a question can always be written")
}

fn read<A: Reads>(said: Said) -> Result<A, Refusal> {
    if said.is("Error") {
        return Err(refusal(said));
    }
    A::reads(said).ok_or_else(|| Refusal::new(Why::Strange, "an answer to something else"))
}

fn refusal(said: Said) -> Refusal {
    said.read::<ProtocolError>(&["Error"]).map_or_else(|| Refusal::new(Why::Strange, "a refusal nobody can read"), Refusal::from)
}

/// An answer that comes in pieces.
pub struct Follow<A> {
    link: Weak<Link>,
    /// The number of the question, until the answer is over.
    number: Option<u64>,
    from: mpsc::UnboundedReceiver<Reply>,
    answer: PhantomData<fn() -> A>,
}

impl<A: Reads> Follow<A> {
    /// The next piece; `None` after the last one or after a refusal.
    pub async fn next(&mut self) -> Option<Result<A, Refusal>> {
        let reply = poll_fn(|cx| Pin::new(&mut self.from).poll_next(cx)).await?;
        Some(match reply {
            Reply::Piece(said) => read(said),
            Reply::End(said) => {
                self.number = None;
                read(said)
            }
            Reply::No(why) => {
                self.number = None;
                Err(why)
            }
        })
    }
}

impl<A> Drop for Follow<A> {
    fn drop(&mut self) {
        let (Some(number), Some(link)) = (self.number, self.link.upgrade()) else { return };
        if link.state.borrow_mut().streams.remove(&number).is_none() {
            return;
        }
        let mut state = link.state.borrow_mut();
        if state.held.iter().any(|(own, _)| *own == number) {
            state.held.retain(|(own, _)| *own != number);
            return;
        }
        drop(state);
        // The server knows the answer by the number of its question.
        link.send(number, written(&Hush { stream_id: String::new() }));
    }
}

impl Link {
    fn may_ask(&self) -> Result<(), Refusal> {
        if !self.session.borrow_mut().follows() {
            self.over(Ended::Elsewhere);
            return Err(Refusal::new(Why::Ended, ""));
        }
        if self.state.borrow().away {
            return Err(Refusal::new(Why::Away, ""));
        }
        Ok(())
    }

    /// Goes out now, or as soon as the line is open.
    fn send(&self, number: u64, body: Vec<u8>) {
        let mut state = self.state.borrow_mut();
        if state.line.is_none() {
            state.held.push_back((number, body));
            return;
        }
        state.sequence += 1;
        let frame = framed(number, state.sequence, body);
        if let Some(line) = &state.line {
            (line.send)(frame);
        }
    }

    /// Another session: nothing that was asked in the last one is answered.
    fn renew(&self) {
        let mut state = self.state.borrow_mut();
        state.line = None;
        state.away = false;
        state.refuse_all(Refusal::new(Why::Ended, ""));
        drop(state);
        let _ = self.orders.unbounded_send(Order::Again);
    }

    /// The session ended without anybody here ending it.
    fn over(&self, how: Ended) {
        match how {
            Ended::Over | Ended::Idle => self.session.borrow_mut().end(),
            Ended::Elsewhere => self.session.borrow_mut().moves(),
        }
        self.renew();
        self.state.borrow_mut().tell(News::Ended(how));
    }

    fn heard(&self, frame: &[u8]) {
        let Ok(envelope) = cbor::decode::<Envelope>(frame) else { return };
        let Ok(said) = cbor::decode::<ciborium::Value>(&envelope.body).map(Said) else { return };
        let is = |flag| envelope.flags.contains(flag);
        let number = envelope.correlation_id;
        let mut state = self.state.borrow_mut();
        if is(EnvelopeFlags::IS_ERROR) {
            let why = refusal(said);
            if let Some(to) = state.streams.remove(&number) {
                let _ = to.unbounded_send(Reply::No(why));
            } else if let Some(to) = state.waiting.remove(&number) {
                let _ = to.send(Err(why));
            }
        } else if is(EnvelopeFlags::IS_STREAM_END) {
            if let Some(to) = state.streams.remove(&number) {
                let _ = to.unbounded_send(Reply::End(said));
            }
        } else if let Some(to) = state.streams.get(&number) {
            // Before the end the server also offers to go on with it on another line.
            // Whoever needs an answer here asks what became of it instead.
            if is(EnvelopeFlags::IS_STREAM_CHUNK) {
                let _ = to.unbounded_send(Reply::Piece(said));
            }
        } else if let Some(to) = state.waiting.remove(&number) {
            let _ = to.send(Ok(said));
        } else if !is(EnvelopeFlags::IS_STREAM_CHUNK) {
            // An answer that came too late is told too; nobody takes it for news,
            // because news has names of its own, or says how things are now.
            state.unasked.retain(|to| to.unbounded_send(said.clone()).is_ok());
        }
    }
}

fn framed(number: u64, sequence: u64, body: Vec<u8>) -> Vec<u8> {
    cbor::encode(&Envelope::new_direct(number, sequence, message_kind::META_HEARTBEAT, body)).expect("a frame can always be written")
}

type Orders = mpsc::UnboundedReceiver<Order>;

/// What came first: the thing itself, or somebody who wants to begin again.
enum First<T> {
    Came(T),
    Again,
    /// The last `Server` is gone.
    Gone,
}

/// Whether somebody wants to begin again. There is no line to look at.
fn wants_again<T>(orders: &mut Orders, cx: &mut std::task::Context<'_>) -> Option<First<T>> {
    loop {
        return match Pin::new(&mut *orders).poll_next(cx) {
            Poll::Ready(Some(Order::Again)) => Some(First::Again),
            Poll::Ready(Some(Order::Look)) => continue,
            Poll::Ready(None) => Some(First::Gone),
            Poll::Pending => None,
        };
    }
}

async fn first<T>(mut what: Later<T>, orders: &mut Orders) -> First<T> {
    poll_fn(|cx| {
        if let Some(again) = wants_again(orders, cx) {
            return Poll::Ready(again);
        }
        what.as_mut().poll(cx).map(First::Came)
    })
    .await
}

/// How a line that was open ended.
enum Broke {
    Closed(u16, String),
    /// Somebody wants a new one.
    Again,
    Outdated,
    Gone,
}

/// Keeps a line open as long as somebody holds the server.
async fn lives(link: Weak<Link>, mut orders: Orders) {
    let mut tries = 0;
    loop {
        let Some(own) = link.upgrade() else { return };
        let place = own.place.clone();
        let token = own.session.borrow().token().map(str::to_owned);
        if token.as_deref().is_some_and(|token| is_over(token, place.now())) {
            own.over(Ended::Over);
            tries = 0;
            drop(own);
            continue;
        }
        drop(own);
        // Orders given until now ask for what is about to be done.
        while let Ok(_) = orders.try_recv() {}
        let line = match first(place.open(token.as_deref()), &mut orders).await {
            First::Came(line) => line,
            First::Again => continue,
            First::Gone => return,
        };
        let opened = line.is_some();
        let broke = match line {
            Some(line) => talks(&link, &place, line, &mut orders, &mut tries).await,
            None => Broke::Closed(0, String::new()),
        };
        let Some(own) = link.upgrade() else { return };
        match broke {
            Broke::Gone => return,
            Broke::Again => {
                tries = 0;
                continue;
            }
            Broke::Outdated => {
                own.state.borrow_mut().tell(News::Outdated);
            }
            Broke::Closed(SESSION_OVER, says) => {
                own.over(if says == NOBODY_THERE { Ended::Idle } else { Ended::Over });
                tries = 0;
                continue;
            }
            Broke::Closed(..) => {}
        }
        if !opened && token.is_some() && tries >= TRIES_WITH_TOKEN && place.reaches().await {
            own.over(Ended::Over);
            tries = 0;
            continue;
        }
        let grows = (AGAIN_MS.0 * f64::from(1u32 << tries.min(10))).min(AGAIN_MS.1);
        // Windows of a server that began again do not come all at once.
        let spread = 0.8 + (place.random() as u32 % 1000) as f64 / 1000.0 * 0.4;
        let again_ms = (grows * spread) as u32;
        tries += 1;
        {
            let mut state = own.state.borrow_mut();
            state.away = true;
            state.refuse_all(Refusal::new(Why::Broke, ""));
            state.tell(News::Away { again_ms, tries });
        }
        drop(own);
        match first(place.wait(again_ms), &mut orders).await {
            First::Came(()) => {}
            First::Again => tries = 0,
            First::Gone => return,
        }
        if let Some(own) = link.upgrade() {
            own.state.borrow_mut().away = false;
        }
    }
}

/// Greets the server and listens until the line is over.
async fn talks(link: &Weak<Link>, place: &Rc<dyn Place>, mut line: Line, orders: &mut Orders, tries: &mut u32) -> Broke {
    let greeting = {
        let Some(own) = link.upgrade() else { return Broke::Gone };
        let mut state = own.state.borrow_mut();
        state.sequence += 1;
        let number = state.number();
        (line.send)(framed(number, state.sequence, written(&Greets { client_version: SCHEMA_VERSION })));
        number
    };
    let mut late = place.wait(GREETING_MS);
    loop {
        let next = poll_fn(|cx| {
            if let Some(again) = wants_again(orders, cx) {
                return Poll::Ready(again);
            }
            if let Poll::Ready(heard) = Pin::new(&mut line.hears).poll_next(cx) {
                return Poll::Ready(First::Came(heard));
            }
            late.as_mut().poll(cx).map(|()| First::Came(None))
        })
        .await;
        let frame = match next {
            First::Gone => return Broke::Gone,
            First::Again => return Broke::Again,
            First::Came(Some(Heard::Frame(frame))) => frame,
            First::Came(Some(Heard::Over(why, says))) => return Broke::Closed(why, says),
            First::Came(None) => return Broke::Closed(0, String::new()),
        };
        let Some(envelope) = cbor::decode::<Envelope>(&frame).ok().filter(|envelope| envelope.correlation_id == greeting) else { continue };
        let greeted = cbor::decode::<ciborium::Value>(&envelope.body).ok().and_then(|body| Greeted::reads(Said(body)));
        if greeted.is_some_and(|greeted| greeted.accepted) {
            break;
        }
        return Broke::Outdated;
    }
    // Only a greeted server is a server: one that opens lines and breaks them is
    // not asked every second.
    *tries = 0;
    let (_, nothing) = mpsc::unbounded();
    let mut hears = std::mem::replace(&mut line.hears, nothing);
    {
        let Some(own) = link.upgrade() else { return Broke::Gone };
        let held = std::mem::take(&mut own.state.borrow_mut().held);
        own.state.borrow_mut().line = Some(line);
        for (number, body) in held {
            own.send(number, body);
        }
        own.state.borrow_mut().tell(News::Here);
    }
    let ends = |how| {
        if let Some(own) = link.upgrade() {
            own.state.borrow_mut().line = None;
        }
        how
    };
    let mut heard_at = place.now();
    let mut beat = place.wait(BEAT_MS);
    loop {
        enum Next {
            Order(Option<Order>),
            Heard(Option<Heard>),
            Beat,
        }
        let next = poll_fn(|cx| {
            if let Poll::Ready(order) = Pin::new(&mut *orders).poll_next(cx) {
                return Poll::Ready(Next::Order(order));
            }
            if let Poll::Ready(heard) = Pin::new(&mut hears).poll_next(cx) {
                return Poll::Ready(Next::Heard(heard));
            }
            beat.as_mut().poll(cx).map(|()| Next::Beat)
        })
        .await;
        let is_silent = place.now() - heard_at > SILENCE_MS;
        match next {
            Next::Order(None) => return Broke::Gone,
            Next::Order(Some(Order::Again)) => return ends(Broke::Again),
            // A line that died while the computer slept never says so.
            Next::Order(Some(Order::Look)) | Next::Beat if is_silent => return ends(Broke::Closed(0, String::new())),
            Next::Order(Some(Order::Look)) => {}
            Next::Heard(Some(Heard::Frame(frame))) => {
                heard_at = place.now();
                let Some(own) = link.upgrade() else { return Broke::Gone };
                own.heard(&frame);
            }
            Next::Heard(Some(Heard::Over(why, says))) => return ends(Broke::Closed(why, says)),
            Next::Heard(None) => return ends(Broke::Closed(0, String::new())),
            Next::Beat => {
                beat = place.wait(BEAT_MS);
                let Some(own) = link.upgrade() else { return Broke::Gone };
                let number = own.state.borrow_mut().number();
                own.send(number, written(&Beats { sent_at_epoch: (place.now() / 1000.0) as u64 }));
            }
        }
    }
}

/// What happens around the window.
async fn stirs(link: Weak<Link>, mut comes: mpsc::UnboundedReceiver<Stir>) {
    while let Some(stir) = poll_fn(|cx| Pin::new(&mut comes).poll_next(cx)).await {
        let Some(own) = link.upgrade() else { return };
        // Whichever it was, another window may have signed out meanwhile.
        if stir != Stir::Leaves && !own.session.borrow_mut().follows() {
            own.over(Ended::Elsewhere);
            continue;
        }
        if stir == Stir::Awake {
            let away = own.state.borrow().away;
            let _ = own.orders.unbounded_send(if away { Order::Again } else { Order::Look });
        }
    }
}
