// =============================================================================
// File: tentaflow-console/src/guest.rs
// Purpose: The door and single screens as guests in the program written in
//          JavaScript, which has the menu and all the other screens until they
//          are here too. That program says when a screen is looked at and in what
//          language; the lost line, the idle person and the end of a session are
//          its own to show.
// =============================================================================

use std::rc::Rc;

use tentaflow_protocol::message_body::AuthMeResponse;
use tentaflow_view::data::Value;
use tentaflow_view::node::boxed;
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::{Control, Cx, Given, Locale, Nested, Node, Task};

use crate::asks::Me;
use crate::entry::{Entry, EntryMsg};
use crate::link::{News, Refusal, Server};
use crate::program::LANGUAGE;
use crate::screen::{Of, Screen};
use crate::words::WORDS;

const AGAIN_MS: u32 = 2_000;

/// The way in alone, over the page of the other program. It tells `in` when
/// somebody is let in, then `gone` when nothing of it is seen any more, and
/// `language` with its `code`.
pub struct Door {
    server: Server,
    locale: Locale,
    entry: Entry,
    toasts: Toasts<DoorMsg>,
}

#[derive(Clone)]
pub enum DoorMsg {
    Entry(EntryMsg),
    Toasts(ToastsMsg),
}

impl Door {
    pub fn new(server: Server, logo: &str, locale: Locale) -> Door {
        let locale = locale.knows(&WORDS);
        Door { entry: Entry::new(server.clone(), logo, locale.clone()), toasts: Toasts::new(locale.clone()), server, locale }
    }

    /// Said once, when it is on the page.
    pub fn begin(&mut self, cx: &mut Cx<DoorMsg>) {
        self.entry(cx, Entry::begin);
    }

    fn entry(&mut self, cx: &mut Cx<DoorMsg>, does: impl FnOnce(&mut Entry, &mut Cx<EntryMsg>)) {
        let was_away = self.entry.is_away();
        cx.inside(DoorMsg::Entry, |cx| does(&mut self.entry, cx));
        for (name, data) in cx.told() {
            if name == "language" {
                self.server.place().keep(LANGUAGE, data.text("code"));
                self.locale = self.locale.speaks(data.text("code")).knows(&WORDS);
                self.entry.speaks(self.locale.clone());
                self.toasts.speaks(self.locale.clone());
                cx.draw = true;
            }
            cx.emit(name, data);
        }
        if self.entry.is_away() && !was_away {
            cx.emit("gone", Vec::new());
        }
    }
}

impl Control for Door {
    type Msg = DoorMsg;

    fn view(&self) -> Node<DoorMsg> {
        let entry = self.entry.before(DoorMsg::Entry, boxed("tv-house__beyond"));
        boxed("tv-house").attr("lang", self.locale.language).child(boxed("tv-house__room").child(entry)).child(self.toasts.view(DoorMsg::Toasts))
    }

    fn update(&mut self, message: DoorMsg, cx: &mut Cx<DoorMsg>) {
        match message {
            DoorMsg::Entry(message) => self.entry(cx, |entry, cx| entry.update(message, cx)),
            DoorMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, DoorMsg::Toasts) {
                    self.update(message, cx);
                    cx.draw = true;
                }
            }
        }
        self.toasts.gather(cx, DoorMsg::Toasts);
    }
}

#[derive(Clone)]
pub enum RoomMsg<M> {
    Screen(M),
    Toasts(ToastsMsg),
    News(News),
    Me(Result<AuthMeResponse, Refusal>),
    Again,
}

/// One screen and what it says in the corner. It tells `there` when the screen is
/// on the page, `holds` with `on`, see `Screen::holds`, and all the screen tells.
pub struct Room<S: Screen>
where
    S::Msg: Clone,
{
    server: Server,
    locale: Locale,
    makes: fn(Of) -> S,
    screen: Option<Nested<S>>,
    toasts: Toasts<RoomMsg<S::Msg>>,
    is_seen: bool,
    /// What was told last of `Screen::holds`.
    holds: bool,
    /// The line is gone, or it is not known yet whether the person still may.
    away: bool,
    asks: Option<Task>,
    listens: Option<Task>,
}

impl<S: Screen> Room<S>
where
    S::Msg: Clone,
{
    pub fn new(server: Server, locale: Locale, makes: fn(Of) -> S) -> Room<S> {
        let locale = locale.knows(&WORDS);
        Room { toasts: Toasts::new(locale.clone()), server, locale, makes, screen: None, is_seen: true, holds: false, away: false, asks: None, listens: None }
    }

    /// Said once, when it is on the page.
    pub fn begin(&mut self, cx: &mut Cx<RoomMsg<S::Msg>>) {
        let mut news = self.server.news();
        self.listens = Some(cx.run(|tell| async move {
            while let Ok(news) = news.recv().await {
                tell.say(RoomMsg::News(news));
            }
        }));
        self.asks(cx);
    }

    /// The person goes to another screen, or comes back. What the screen does
    /// goes on meanwhile.
    pub fn seen(&mut self, is_seen: bool, cx: &mut Cx<RoomMsg<S::Msg>>) {
        self.is_seen = is_seen;
        self.does(cx, |screen, cx| screen.seen(is_seen, cx));
        cx.draw = true;
    }

    pub fn speaks(&mut self, code: &str, cx: &mut Cx<RoomMsg<S::Msg>>) {
        self.locale = self.locale.speaks(code).knows(&WORDS);
        self.toasts.speaks(self.locale.clone());
        let locale = self.locale.clone();
        self.does(cx, |screen, cx| screen.speaks(locale, cx));
        cx.draw = true;
    }

    pub fn screen(&self) -> Option<&S> {
        self.screen.as_deref()
    }

    fn asks(&mut self, cx: &mut Cx<RoomMsg<S::Msg>>) {
        let me = self.server.ask(Me);
        self.asks = Some(cx.ask(async move { RoomMsg::Me(me.await) }));
    }

    /// Tells the screen something of its own, once it is there.
    pub fn does(&mut self, cx: &mut Cx<RoomMsg<S::Msg>>, does: impl FnOnce(&mut S, &mut Cx<S::Msg>)) {
        let Some(screen) = &mut self.screen else { return };
        for (name, data) in screen.change(cx, RoomMsg::Screen, does) {
            cx.emit(name, data);
        }
    }

    fn is(&mut self, me: Rc<AuthMeResponse>, cx: &mut Cx<RoomMsg<S::Msg>>) {
        let was_away = std::mem::replace(&mut self.away, false);
        if self.screen.is_some() {
            return self.does(cx, |screen, cx| {
                screen.is(&me, cx);
                if was_away {
                    cx.draw = true;
                    screen.back(cx);
                }
            });
        }
        let of = Of { server: self.server.clone(), me, locale: self.locale.clone(), address: self.server.place().address().into() };
        self.screen = Some(Nested::new("screen", (self.makes)(of)));
        self.does(cx, S::begin);
        cx.emit("there", Vec::new());
        if !self.is_seen {
            self.does(cx, |screen, cx| screen.seen(false, cx));
        }
        cx.draw = true;
    }
}

impl<S: Screen> Control for Room<S>
where
    S::Msg: Clone,
{
    type Msg = RoomMsg<S::Msg>;

    fn view(&self) -> Node<Self::Msg> {
        let screen = self.screen.as_ref().filter(|_| self.is_seen).map(|screen| screen.view(RoomMsg::Screen));
        boxed("tv-house").attr("lang", self.locale.language).child(boxed("tv-house__room").maybe(screen)).child(self.toasts.view(RoomMsg::Toasts))
    }

    fn update(&mut self, message: Self::Msg, cx: &mut Cx<Self::Msg>) {
        match message {
            RoomMsg::Screen(message) => self.does(cx, |screen, cx| screen.update(message, cx)),
            RoomMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, RoomMsg::Toasts) {
                    self.update(message, cx);
                    cx.draw = true;
                }
            }
            RoomMsg::News(news) => {
                cx.draw = false;
                match news {
                    News::Away { .. } if !std::mem::replace(&mut self.away, true) => self.does(cx, S::away),
                    News::Here if self.away => self.asks(cx),
                    _ => {}
                }
            }
            // Nobody answered. A person who may not be here any more is told so by
            // the program around it.
            RoomMsg::Me(Err(_)) => {
                cx.draw = false;
                cx.after(AGAIN_MS, RoomMsg::Again);
            }
            RoomMsg::Again => {
                cx.draw = false;
                if (self.away || self.screen.is_none()) && self.server.has_session() {
                    self.asks(cx);
                }
            }
            RoomMsg::Me(Ok(me)) => self.is(Rc::new(me), cx),
        }
        let holds = !self.away && self.screen.as_ref().is_some_and(|screen| screen.holds());
        if std::mem::replace(&mut self.holds, holds) != holds {
            cx.emit("holds", vec![("on".into(), Value::Bool(holds))]);
        }
        self.toasts.gather(cx, RoomMsg::Toasts);
    }
}
