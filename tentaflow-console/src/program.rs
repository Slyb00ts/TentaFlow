// =============================================================================
// File: tentaflow-console/src/program.rs
// Purpose: The whole program: the door, the menu, and the screens. Whoever builds
//          it only names its screens; who is signed in, what the menu shows,
//          what happens when the server cannot be reached or nobody is at the
//          computer, and the news in the corner are the same for all of them.
// Example: let mut program = Program::new(server, "/tentaflow.png", locale)
//              .screen("chat", |of| Chat::new(of.server, &of.me, of.locale));
//          program.begin(cx);
// =============================================================================

use std::any::Any;
use std::rc::Rc;

use tentaflow_protocol::environment::{EnvironmentGetKindRequest, NodeEnvironment};
use tentaflow_protocol::message_body::AuthMeResponse;
use tentaflow_view::data::Tone;
use tentaflow_view::frame::{Frame, FrameMsg};
use tentaflow_view::locale::LANGUAGES;
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::{Control, Cx, Given, Locale, Nested, Node, Say, Str, Task, Told};

use crate::asks::{Addons, AppList, Apps, Clusters, Leaves, Nodes, Question, Services, Tasks, Users};
use crate::entry::{Entry, EntryMsg};
use crate::idle::{Idle, IdleMsg};
use crate::link::{News, Server};
use crate::lost::{Lost, LostMsg};
use crate::menu::{Menu, CLOSED};
use crate::place::{Place, Stir};
use crate::screen::{Of, Screen};
use crate::words::WORDS;

/// The same names under which the program kept them before.
pub const LANGUAGE: &str = "tentaflow_lang";
const SMALL: &str = "tentaflow_sidebar_collapsed";
const COUNT_MS: u32 = 30_000;
/// A server that does not answer keeps nobody signed in here.
const LEAVE_MS: u32 = 2_000;

/// A message of a screen. The program carries it and does not look inside.
type Own = Rc<dyn Any>;

fn own<M: 'static>(message: M) -> Own {
    Rc::new(message)
}

/// What a screen is told; see `Screen`.
#[derive(Clone)]
enum Happens {
    Begin,
    Speaks(Locale),
    Away,
    Back,
    Seen(bool),
    Is(Rc<AuthMeResponse>),
    Leaves,
}

/// A screen of any kind.
trait Held {
    fn view(&self) -> Node<Own>;
    fn update(&mut self, message: Own, cx: &mut Cx<Own>) -> Vec<Told>;
    fn happens(&mut self, what: Happens, cx: &mut Cx<Own>) -> Vec<Told>;
    fn holds(&self) -> bool;
}

impl<S: Screen> Held for Nested<S>
where
    S::Msg: Clone,
{
    fn view(&self) -> Node<Own> {
        Nested::view(self, own)
    }

    fn update(&mut self, message: Own, cx: &mut Cx<Own>) -> Vec<Told> {
        let Ok(message) = message.downcast::<S::Msg>() else {
            cx.draw = false;
            return Vec::new();
        };
        Nested::update(self, Rc::unwrap_or_clone(message), cx, own)
    }

    fn happens(&mut self, what: Happens, cx: &mut Cx<Own>) -> Vec<Told> {
        self.change(cx, own, |screen, cx| match what {
            Happens::Begin => screen.begin(cx),
            Happens::Speaks(locale) => screen.speaks(locale, cx),
            Happens::Away => screen.away(cx),
            Happens::Back => screen.back(cx),
            Happens::Seen(seen) => screen.seen(seen, cx),
            Happens::Is(me) => screen.is(&me, cx),
            Happens::Leaves => screen.leaves(cx),
        })
    }

    fn holds(&self) -> bool {
        self.control.holds()
    }
}

/// How a screen is made, by the name in its address.
struct Maker {
    id: &'static str,
    makes: Box<dyn Fn(Of) -> Box<dyn Held>>,
}

/// A screen somebody was on since they signed in.
struct Opened {
    address: Str,
    screen: Box<dyn Held>,
}

/// What the program is while somebody is signed in.
struct Inside {
    me: Rc<AuthMeResponse>,
    menu: Menu,
    frame: Nested<Frame>,
    idle: Nested<Idle>,
    kind: Option<NodeEnvironment>,
    here: Str,
    open: Vec<Opened>,
    /// The line is gone, or it is not known yet whether the person still may.
    away: bool,
}

#[derive(Clone)]
pub enum ProgramMsg {
    Entry(EntryMsg),
    Lost(LostMsg),
    Frame(FrameMsg),
    Idle(IdleMsg),
    /// A message of the screen at this address.
    Screen(Str, Own),
    Toasts(ToastsMsg),
    News(News),
    Stir(Stir),
    /// These belong to one stay of a person: the number tells which.
    Apps(u32, Option<AppList>),
    Kind(u32, Option<NodeEnvironment>),
    Counted(u32, &'static str, u32),
    Count(u32),
    /// The server knows that the person signs out.
    Left,
    Reload,
}

pub struct Program {
    server: Server,
    logo: Str,
    locale: Locale,
    makers: Vec<Maker>,
    entry: Entry,
    lost: Nested<Lost>,
    toasts: Toasts<ProgramMsg>,
    inside: Option<Inside>,
    stay: u32,
    /// The server is newer than this program.
    outdated: bool,
    leaves: Option<Task>,
    listens: Vec<Task>,
}

/// The language kept here, or that of the person as the place knows it.
pub fn language(place: &dyn Place) -> String {
    let known = |code: &String| LANGUAGES.iter().any(|(own, ..)| own == code);
    let browser = || place.language().chars().take(2).collect::<String>().to_lowercase();
    place.kept(LANGUAGE).filter(known).unwrap_or_else(browser)
}

impl Program {
    /// `locale` brings the clock; the words of the program are added here.
    pub fn new(server: Server, logo: &str, locale: Locale) -> Program {
        let locale = locale.speaks(&language(&**server.place())).knows(&WORDS);
        Program {
            entry: Entry::new(server.clone(), logo, locale.clone()),
            lost: Nested::new("lost", Lost::new(server.clone(), locale.clone())),
            toasts: Toasts::new(locale.clone()),
            logo: logo.into(),
            locale,
            server,
            makers: Vec::new(),
            inside: None,
            stay: 0,
            outdated: false,
            leaves: None,
            listens: Vec::new(),
        }
    }

    /// A screen the program has. `id` is its name in the menu and in the address;
    /// it is made when somebody goes there for the first time, once for every
    /// address, and lives as long as the person is signed in.
    pub fn screen<S>(mut self, id: &'static str, makes: impl Fn(Of) -> S + 'static) -> Program
    where
        S: Screen + 'static,
        S::Msg: Clone,
    {
        self.makers.push(Maker { id, makes: Box::new(move |of| Box::new(Nested::new(id, makes(of)))) });
        self
    }

    /// Said once, when the program is on the page.
    pub fn begin(&mut self, cx: &mut Cx<ProgramMsg>) {
        let (mut news, mut stirs) = (self.server.news(), self.server.place().stirs());
        self.listens = vec![
            cx.run(|tell| async move {
                while let Ok(news) = news.recv().await {
                    tell.say(ProgramMsg::News(news));
                }
            }),
            cx.run(|tell| async move {
                while let Ok(stir) = stirs.recv().await {
                    tell.say(ProgramMsg::Stir(stir));
                }
            }),
        ];
        self.entry(cx, Entry::begin);
    }

    fn entry(&mut self, cx: &mut Cx<ProgramMsg>, does: impl FnOnce(&mut Entry, &mut Cx<EntryMsg>)) {
        cx.inside(ProgramMsg::Entry, |cx| does(&mut self.entry, cx));
        for (name, data) in cx.told() {
            match name {
                "in" => self.comes_in(cx),
                "back" => self.is_back(cx),
                "out" => self.goes_out(cx),
                "language" => self.speaks(data.text("code"), cx),
                _ => {}
            }
        }
    }

    fn comes_in(&mut self, cx: &mut Cx<ProgramMsg>) {
        self.goes_out(cx);
        let Some(me) = self.entry.me().cloned() else { return };
        let place = self.server.place().clone();
        let locale = &self.locale;
        let menu = Menu::new(me.clone(), place.kept(CLOSED).as_deref());
        let languages: Vec<(&str, &str)> = LANGUAGES.iter().map(|(code, _, name)| (*code, *name)).collect();
        let frame = Frame::new(&self.logo, menu.parts(locale), &me.username, &menu.role(locale), locale.clone())
            .languages(&languages, locale.language)
            .acts(Menu::account(locale))
            .small(place.kept(SMALL).as_deref() == Some("1"));
        self.stay += 1;
        let mut inside = Inside { idle: Nested::new("idle", Idle::new(self.server.clone(), locale.clone())), frame: Nested::new("frame", frame), menu, me, kind: None, here: "".into(), open: Vec::new(), away: !self.server.is_here() };
        inside.idle.change(cx, ProgramMsg::Idle, |idle, cx| idle.begin(cx));
        self.inside = Some(inside);
        self.lost.change(cx, ProgramMsg::Lost, |lost, cx| lost.learns(cx));
        self.asks(cx);
        cx.after(COUNT_MS, ProgramMsg::Count(self.stay));
        let address = place.address();
        let begins = if address.is_empty() { self.first() } else { address };
        self.goes(&begins, cx);
        cx.draw = true;
    }

    /// Where a person begins whose address says nothing: the first screen that is
    /// here and in their menu, or what the program before this one begins with.
    fn first(&self) -> String {
        let Some(inside) = &self.inside else { return String::new() };
        self.makers.iter().map(|own| own.id).find(|id| inside.menu.has(id)).unwrap_or(inside.menu.first()).to_owned()
    }

    /// It is known again that the person is signed in, and what they may.
    fn is_back(&mut self, cx: &mut Cx<ProgramMsg>) {
        let (Some(inside), Some(me)) = (&mut self.inside, self.entry.me().cloned()) else { return };
        let was_away = std::mem::replace(&mut inside.away, false);
        inside.me = me.clone();
        inside.menu.is(me.clone());
        inside.frame.control.fills(inside.menu.parts(&self.locale));
        self.all(Happens::Is(me), cx);
        if was_away {
            self.all(Happens::Back, cx);
            self.asks(cx);
        }
        cx.draw = true;
    }

    fn goes_out(&mut self, cx: &mut Cx<ProgramMsg>) {
        self.all(Happens::Leaves, cx);
        (self.inside, self.leaves) = (None, None);
        self.toasts.clear();
        cx.draw = true;
    }

    /// Tells every screen; what a screen tells back at such a moment is only where
    /// to go.
    fn all(&mut self, what: Happens, cx: &mut Cx<ProgramMsg>) {
        let Some(inside) = &mut self.inside else { return };
        let mut told = Vec::new();
        for Opened { address, screen } in &mut inside.open {
            let address = address.clone();
            cx.inside(move |own| ProgramMsg::Screen(address.clone(), own), |cx| told.extend(screen.happens(what.clone(), cx)));
        }
        self.told(told, cx);
    }

    fn tells(&mut self, address: &str, what: Happens, cx: &mut Cx<ProgramMsg>) {
        self.with(address, cx, |screen, cx| screen.happens(what, cx));
    }

    fn with(&mut self, address: &str, cx: &mut Cx<ProgramMsg>, does: impl FnOnce(&mut dyn Held, &mut Cx<Own>) -> Vec<Told>) {
        let Some(own) = self.inside.as_mut().and_then(|inside| inside.open.iter_mut().find(|own| *own.address == *address)) else {
            cx.draw = false;
            return;
        };
        let (name, mut told) = (own.address.clone(), Vec::new());
        cx.inside(move |message| ProgramMsg::Screen(name.clone(), message), |cx| told = does(&mut *own.screen, cx));
        self.told(told, cx);
    }

    fn told(&mut self, told: Vec<Told>, cx: &mut Cx<ProgramMsg>) {
        for (name, data) in told {
            match name {
                "go" => self.goes(data.text("address"), cx),
                _ => debug_assert!(false, "a screen told {name}, and nobody listens"),
            }
        }
    }

    /// Shows the screen at the address. One that this program does not have is
    /// opened by the one before it.
    fn goes(&mut self, address: &str, cx: &mut Cx<ProgramMsg>) {
        let Some(inside) = &mut self.inside else { return };
        if *inside.here == *address {
            inside.frame.control.go(&lights(&inside.menu, address, &self.locale));
            cx.draw = true;
            return;
        }
        let id = address.split('?').next().unwrap_or_default();
        let Some(maker) = self.makers.iter().find(|own| own.id == id) else {
            // The menu went ahead; the person is still where they were.
            let (nowhere, here) = (inside.here.is_empty(), lights(&inside.menu, &inside.here, &self.locale));
            inside.frame.control.go(&here);
            cx.draw = true;
            if !self.server.place().go_out(address) {
                cx.say(Say::new(Tone::Info, self.locale.t("program.none")));
                let begins = self.first();
                if nowhere && begins != address {
                    self.goes(&begins, cx);
                }
            }
            return;
        };
        let was = std::mem::replace(&mut inside.here, address.into());
        inside.frame.control.go(&lights(&inside.menu, address, &self.locale));
        let is_new = !inside.open.iter().any(|own| *own.address == *address);
        if is_new {
            let screen = (maker.makes)(Of { server: self.server.clone(), me: inside.me.clone(), locale: self.locale.clone(), address: address.into() });
            inside.open.push(Opened { address: address.into(), screen });
        }
        if self.server.place().address() != address {
            self.server.place().go(address);
        }
        self.tells(&was, Happens::Seen(false), cx);
        self.tells(address, if is_new { Happens::Begin } else { Happens::Seen(true) }, cx);
        cx.draw = true;
    }

    fn speaks(&mut self, code: &str, cx: &mut Cx<ProgramMsg>) {
        self.server.place().keep(LANGUAGE, code);
        self.locale = self.locale.speaks(code).knows(&WORDS);
        let locale = &self.locale;
        self.entry.speaks(locale.clone());
        self.lost.control.speaks(locale.clone());
        self.toasts.speaks(locale.clone());
        if let Some(inside) = &mut self.inside {
            inside.idle.control.speaks(locale.clone());
            inside.frame.control.speaks(locale.clone(), &inside.menu.role(locale), Menu::account(locale));
            inside.frame.control.fills(inside.menu.parts(locale));
            inside.marks(locale);
        }
        self.all(Happens::Speaks(self.locale.clone()), cx);
        cx.draw = true;
    }

    /// What the menu shows and only the server knows.
    fn asks(&mut self, cx: &mut Cx<ProgramMsg>) {
        let stay = self.stay;
        let apps = self.server.ask(Apps);
        cx.ask(async move { ProgramMsg::Apps(stay, apps.await.ok()) }).keep();
        let kind = self.server.ask(EnvironmentGetKindRequest {});
        cx.ask(async move { ProgramMsg::Kind(stay, kind.await.ok().map(|own| own.kind)) }).keep();
        self.counts(cx);
    }

    /// Only what is in the menu of this person is counted: a question about
    /// something they have no right to is written down as a refusal.
    fn counts(&mut self, cx: &mut Cx<ProgramMsg>) {
        let Some(inside) = &self.inside else { return };
        if inside.away {
            return;
        }
        let stay = self.stay;
        let has = |id: &str| inside.menu.has(id);
        if has("my-work") {
            let tasks = self.server.ask(Tasks::mine());
            cx.run(move |tell| async move {
                if let Ok(tasks) = tasks.await {
                    tell.say(ProgramMsg::Counted(stay, "my-work", tasks.total));
                }
            })
            .keep();
        }
        if has("services") {
            many(&self.server, stay, "services", Services::all(), cx);
        }
        if has("mesh") {
            many(&self.server, stay, "mesh", Nodes, cx);
        }
        if has("clusters") {
            many(&self.server, stay, "clusters", Clusters, cx);
        }
        if has("addons") {
            many(&self.server, stay, "addons", Addons, cx);
        }
        if has("users") {
            many(&self.server, stay, "users", Users, cx);
        }
    }

    fn signs_out(&mut self, cx: &mut Cx<ProgramMsg>) {
        // The server writes it down that the person signed out.
        let said = self.server.ask_for(Leaves, LEAVE_MS);
        self.leaves = Some(cx.ask(async move {
            let _ = said.await;
            ProgramMsg::Left
        }));
    }

    fn news(&mut self, news: News, cx: &mut Cx<ProgramMsg>) {
        self.lost.change(cx, ProgramMsg::Lost, |lost, cx| lost.news(news, cx));
        match news {
            News::Away { .. } => {
                let was = self.inside.as_mut().map(|inside| std::mem::replace(&mut inside.away, true));
                if was == Some(false) {
                    self.all(Happens::Away, cx);
                }
            }
            News::Outdated => {
                self.outdated = true;
                cx.draw = true;
            }
            News::Here | News::Ended(_) => {}
        }
    }

    fn frame(&mut self, message: FrameMsg, cx: &mut Cx<ProgramMsg>) {
        let Some(inside) = &mut self.inside else { return };
        for (name, data) in inside.frame.update(message, cx, ProgramMsg::Frame) {
            let place = self.server.place();
            match name {
                "go" => self.goes(data.text("id"), cx),
                "small" => {
                    place.keep(SMALL, if data.is("on") { "1" } else { "0" });
                }
                "fold" => {
                    if let Some(inside) = &mut self.inside {
                        place.keep(CLOSED, &inside.menu.folds(data.number("at") as usize, data.is("closed")));
                    }
                }
                "language" => self.speaks(data.text("code"), cx),
                "act" if data.text("id") == "leave" => self.signs_out(cx),
                "act" => self.goes(data.text("id"), cx),
                _ => {}
            }
        }
    }

    fn idle(&mut self, message: IdleMsg, cx: &mut Cx<ProgramMsg>) {
        let Some(inside) = &mut self.inside else { return };
        let told = inside.idle.update(message, cx, ProgramMsg::Idle);
        let minutes = inside.idle.control.minutes();
        self.entry.idle(minutes);
        for (_, data) in told {
            match data.is("chosen") {
                true => self.signs_out(cx),
                false => self.entry(cx, Entry::leaves_idle),
            }
        }
    }

    fn menu(&mut self, stay: u32, does: impl FnOnce(&mut Inside), cx: &mut Cx<ProgramMsg>) {
        let Some(inside) = self.inside.as_mut().filter(|_| stay == self.stay) else {
            cx.draw = false;
            return;
        };
        does(inside);
        inside.frame.control.fills(inside.menu.parts(&self.locale));
        inside.marks(&self.locale);
    }

    fn outdated(&self) -> Node<ProgramMsg> {
        let t = |key| self.locale.t(key);
        Window::new("outdated", t("new.title"))
            .icon("download")
            .size(Size::Small)
            .keeps(true)
            .child(text("tv-window__says", t("new.about")))
            .enter(ProgramMsg::Reload)
            .foot([Button::new(t("new.reload")).icon("refresh").weight(Weight::Main).sends(ProgramMsg::Reload)])
            .node(&self.locale, ProgramMsg::Reload)
    }
}

/// How many there are of something; the menu shows it.
fn many<Q: Question<Answer = crate::asks::Many>>(server: &Server, stay: u32, id: &'static str, question: Q, cx: &mut Cx<ProgramMsg>) {
    let many = server.ask(question);
    cx.run(move |tell| async move {
        if let Ok(many) = many.await {
            tell.say(ProgramMsg::Counted(stay, id, many.0));
        }
    })
    .keep();
}

/// Which place of the menu the address belongs to: an application is there under
/// all of its address, a screen under its name alone.
fn lights(menu: &Menu, address: &str, locale: &Locale) -> String {
    let id = address.split('?').next().unwrap_or_default();
    let is_whole = menu.parts(locale).iter().any(|part| part.entries.iter().any(|entry| *entry.id == *address));
    if is_whole { address } else { id }.to_owned()
}

impl Inside {
    fn marks(&mut self, locale: &Locale) {
        let mark = self.kind.map(|kind| match kind {
            NodeEnvironment::Prod => (locale.t("env.prod").into(), Tone::Bad),
            NodeEnvironment::Test => (locale.t("env.test").into(), Tone::Warn),
            NodeEnvironment::Dev => (locale.t("env.dev").into(), Tone::Plain),
        });
        self.frame.control.marks(mark);
    }

    fn view(&self, locale: &Locale) -> Node<ProgramMsg> {
        let screen = match self.open.iter().find(|own| own.address == self.here) {
            Some(own) => {
                let address = own.address.clone();
                own.screen.view().map(move |message| ProgramMsg::Screen(address.clone(), message))
            }
            None => parts::nothing("workflow", locale.t("program.none").into(), "".into(), None),
        };
        self.frame.around(ProgramMsg::Frame, boxed("tv-screen").key(&*self.here).child(screen))
    }
}

impl Control for Program {
    type Msg = ProgramMsg;

    fn view(&self) -> Node<ProgramMsg> {
        let program = match &self.inside {
            Some(inside) => inside.view(&self.locale),
            None => boxed("tv-program"),
        };
        boxed("tv-house")
            .attr("lang", self.locale.language)
            .maybe(self.lost.control.is_lost().then(|| self.lost.view(ProgramMsg::Lost)))
            .child(boxed("tv-house__room").key("room").child(self.entry.before(ProgramMsg::Entry, program)))
            .maybe(self.inside.as_ref().filter(|inside| inside.idle.control.warns()).map(|inside| inside.idle.view(ProgramMsg::Idle)))
            .maybe(self.outdated.then(|| self.outdated()))
            .child(self.toasts.view(ProgramMsg::Toasts))
    }

    fn update(&mut self, message: ProgramMsg, cx: &mut Cx<ProgramMsg>) {
        match message {
            ProgramMsg::Entry(message) => self.entry(cx, |entry, cx| entry.update(message, cx)),
            ProgramMsg::Lost(message) => drop(self.lost.update(message, cx, ProgramMsg::Lost)),
            ProgramMsg::Frame(message) => self.frame(message, cx),
            ProgramMsg::Idle(message) => self.idle(message, cx),
            ProgramMsg::Screen(address, message) => self.with(&address, cx, |screen, cx| screen.update(message, cx)),
            ProgramMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, ProgramMsg::Toasts) {
                    self.update(message, cx);
                    cx.draw = true;
                }
            }
            ProgramMsg::News(news) => self.news(news, cx),
            ProgramMsg::Stir(stir) => {
                cx.draw = false;
                let address = self.server.place().address();
                if stir == Stir::Moved && !address.is_empty() {
                    self.goes(&address, cx);
                }
            }
            ProgramMsg::Apps(stay, apps) => match apps {
                Some(own) => self.menu(stay, |inside| inside.menu.apps(own.apps), cx),
                None => cx.draw = false,
            },
            ProgramMsg::Kind(stay, kind) => self.menu(stay, |inside| inside.kind = kind.or(inside.kind), cx),
            ProgramMsg::Counted(stay, id, many) => self.menu(stay, |inside| inside.menu.count(id, many), cx),
            ProgramMsg::Count(stay) => {
                cx.draw = false;
                if stay == self.stay && self.inside.is_some() {
                    self.counts(cx);
                    cx.after(COUNT_MS, ProgramMsg::Count(stay));
                }
            }
            ProgramMsg::Left => {
                self.entry(cx, Entry::leave);
                // The next one may be somebody else, whom the address of the last
                // screen does not concern.
                self.server.place().go("");
            }
            ProgramMsg::Reload => {
                cx.draw = false;
                self.server.place().reload();
            }
        }
        if let Some(inside) = &mut self.inside {
            let holds = !inside.away && inside.open.iter().any(|own| own.screen.holds());
            inside.idle.control.holds(holds);
        }
        self.toasts.gather(cx, ProgramMsg::Toasts);
    }
}
