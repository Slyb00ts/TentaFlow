// =============================================================================
// File: tentaflow-console/src/around.rs
// Purpose: What is around every screen, with all that only the server knows of
//          it: the applications of the person, which installation this is, and
//          how much waits. The program puts its screens inside; to a program
//          written in JavaScript it is a screen itself, with a place for the
//          page of that one.
// =============================================================================

use std::collections::HashMap;
use std::rc::Rc;

use tentaflow_protocol::environment::{EnvironmentGetKindRequest, NodeEnvironment};
use tentaflow_protocol::message_body::AuthMeResponse;
use tentaflow_view::data::{Tone, Value};
use tentaflow_view::frame::{Frame, FrameMsg};
use tentaflow_view::locale::LANGUAGES;
use tentaflow_view::{Control, Cx, Given, Locale, Nested, Node, Task};

use crate::asks::{AppList, Apps, Pairings, Question, Tasks};
use crate::link::Server;
use crate::menu::{Found, Menu, CLOSED};
use crate::screen::Screen;

/// Under this name it is kept whether only the pictures of the menu are shown.
pub const SMALL: &str = "tentaflow_sidebar_collapsed";
const COUNT_MS: u32 = 30_000;

/// Questions of one control, by their names: a newer one takes the place of the
/// one before it, and with the control all of them are gone.
#[derive(Default)]
pub struct Asked(HashMap<&'static str, Task>);

impl Asked {
    /// `says` is given `None` when no answer came.
    pub fn ask<Q: Question, M: 'static>(&mut self, name: &'static str, server: &Server, question: Q, cx: &mut Cx<M>, says: impl FnOnce(Option<Q::Answer>) -> Option<M> + 'static) {
        let answer = server.ask(question);
        let task = cx.run(|tell| async move {
            if let Some(message) = says(answer.await.ok()) {
                tell.say(message);
            }
        });
        self.0.insert(name, task);
    }
}

#[derive(Clone)]
pub enum AroundMsg {
    Frame(FrameMsg),
    Apps(AppList),
    Kind(NodeEnvironment),
    Counted(&'static str, u32),
    Count,
}

/// It tells `go` with an `address`, `language` with its `code`, `small` with `on`,
/// and `leave`.
pub struct Around {
    server: Server,
    locale: Locale,
    me: Rc<AuthMeResponse>,
    pub menu: Menu,
    pub frame: Nested<Frame>,
    kind: Option<NodeEnvironment>,
    away: bool,
    asked: Asked,
    counts: Option<Task>,
}

impl Around {
    pub fn new(server: Server, logo: &str, me: Rc<AuthMeResponse>, locale: Locale) -> Around {
        let place = server.place();
        let menu = Menu::new(me.clone(), place.kept(CLOSED).as_deref());
        let languages: Vec<(&str, &str)> = LANGUAGES.iter().map(|(code, _, name)| (*code, *name)).collect();
        let frame = Frame::new(logo, Vec::new(), "", "", locale.clone()).languages(&languages, locale.language).small(place.kept(SMALL).as_deref() == Some("1"));
        let mut around = Around { away: !server.is_here(), frame: Nested::new("frame", frame), menu, me, kind: None, asked: Asked::default(), counts: None, server, locale };
        around.names();
        around
    }

    /// Where the person is now.
    pub fn at(&mut self, address: &str) {
        let own = self.menu.goes(address);
        self.frame.go(&own);
        self.fills();
    }

    /// Every place that can be opened now.
    pub fn found(&self) -> Vec<Found> {
        self.menu.found(&self.locale)
    }

    /// Says everything again that stands in words, or depends on the person.
    fn names(&mut self) {
        let who = if self.me.display_name.trim().is_empty() { &self.me.username } else { &self.me.display_name };
        let (role, acts) = (self.menu.role(&self.locale), Menu::account(&self.locale));
        self.frame.is(who, &role, acts);
        self.marks();
        self.fills();
    }

    fn fills(&mut self) {
        let parts = self.menu.parts(&self.locale);
        self.frame.fills(parts);
    }

    fn marks(&mut self) {
        let t = |key| self.locale.t(key).into();
        let mark = self.kind.map(|kind| match kind {
            NodeEnvironment::Prod => (t("env.prod"), Tone::Bad),
            NodeEnvironment::Test => (t("env.test"), Tone::Warn),
            NodeEnvironment::Dev => (t("env.dev"), Tone::Plain),
        });
        self.frame.marks(mark);
    }

    /// What the menu shows and only the server knows.
    pub fn asks(&mut self, cx: &mut Cx<AroundMsg>) {
        cx.draw = false;
        self.asked.ask("apps", &self.server, Apps, cx, |own| own.map(AroundMsg::Apps));
        self.asked.ask("kind", &self.server, EnvironmentGetKindRequest {}, cx, |own| Some(AroundMsg::Kind(own?.kind)));
        self.count(cx);
    }

    /// Only what waits for this person, and only where they may look: a question
    /// about something they have no right to is written down as a refusal.
    fn count(&mut self, cx: &mut Cx<AroundMsg>) {
        if self.away {
            return;
        }
        if self.menu.has("my-work") {
            self.asked.ask("my-work", &self.server, Tasks::mine(), cx, |own| Some(AroundMsg::Counted("my-work", own?.total)));
        }
        if self.menu.has("mesh") {
            self.asked.ask("mesh", &self.server, Pairings, cx, |own| Some(AroundMsg::Counted("mesh", own?.0)));
        }
    }

    fn frame(&mut self, message: FrameMsg, cx: &mut Cx<AroundMsg>) {
        for (name, data) in self.frame.update(message, cx, AroundMsg::Frame) {
            match name {
                "fold" => {
                    let closed = self.menu.folds(data.number("at") as usize, data.is("closed"));
                    self.server.place().keep(CLOSED, &closed);
                }
                "act" if data.text("id") == "leave" => cx.emit("leave", Vec::new()),
                "go" | "act" => cx.emit("go", vec![("address".into(), Value::Text(data.text("id").into()))]),
                _ => cx.emit(name, data),
            }
        }
    }
}

impl Control for Around {
    type Msg = AroundMsg;

    fn view(&self) -> Node<AroundMsg> {
        self.frame.view(AroundMsg::Frame)
    }

    fn update(&mut self, message: AroundMsg, cx: &mut Cx<AroundMsg>) {
        match message {
            AroundMsg::Frame(message) => self.frame(message, cx),
            AroundMsg::Apps(own) => {
                self.menu.apps(own.apps);
                self.fills();
            }
            AroundMsg::Kind(kind) => {
                self.kind = Some(kind);
                self.marks();
            }
            AroundMsg::Counted(id, many) => {
                cx.draw = self.menu.count(id, many);
                if cx.draw {
                    self.fills();
                }
            }
            AroundMsg::Count => {
                cx.draw = false;
                self.count(cx);
            }
        }
    }
}

impl Screen for Around {
    fn begin(&mut self, cx: &mut Cx<AroundMsg>) {
        self.asks(cx);
        let place = self.server.place().clone();
        self.counts = Some(cx.run(|tell| async move {
            loop {
                place.wait(COUNT_MS).await;
                tell.say(AroundMsg::Count);
            }
        }));
        cx.draw = true;
    }

    fn speaks(&mut self, locale: Locale, _: &mut Cx<AroundMsg>) {
        self.locale = locale.clone();
        self.frame.speaks(locale);
        self.names();
    }

    fn away(&mut self, cx: &mut Cx<AroundMsg>) {
        self.away = true;
        cx.draw = false;
    }

    fn back(&mut self, cx: &mut Cx<AroundMsg>) {
        self.away = false;
        self.asks(cx);
    }

    fn is(&mut self, me: &Rc<AuthMeResponse>, _: &mut Cx<AroundMsg>) {
        self.me = me.clone();
        self.menu.is(me.clone());
        self.names();
    }
}
