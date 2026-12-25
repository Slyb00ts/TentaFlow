// =============================================================================
// File: tentaflow-view/src/threads.rs
// Purpose: The list of conversations: a new one, looking through them, one after
//          another by days, with a new name for each and a way to take it away.
//          Where there is no room beside the screen it comes from the left edge.
//          The owner gives the list with `set` and gets `new`, `open`, `rename`
//          and `remove` with the `id`.
// =============================================================================

use std::collections::HashSet;

use crate::data::Value;
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts::{self, Button, Field, Weight};
use crate::run::{Control, Cx, Nested};
use crate::windows::{question, Size, Window};

/// Narrower than this there is no room for the list beside the screen.
const BESIDE: f64 = 1000.0;
/// Longest name of a conversation.
const NAME: usize = 120;

/// One conversation of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    pub id: Str,
    pub title: Str,
    /// When something was said in it last.
    pub at: i64,
    /// A sign of a special kind of it.
    pub glyph: Option<&'static str>,
    /// What it is, before the time: `Rozmowa głosowa · 7:02`.
    pub kind: Str,
    /// What waits in it, after the time: `niewysłana wiadomość`.
    pub note: Str,
    /// Somebody talks in it right now.
    pub live: bool,
    /// Nothing was said in it yet.
    pub empty: bool,
    /// What was said in it, to be looked through.
    pub words: Str,
}

impl Thread {
    pub fn new(id: &str, title: &str, at: i64) -> Thread {
        let none: Str = "".into();
        Thread { id: id.into(), title: title.into(), at, glyph: None, kind: none.clone(), note: none.clone(), live: false, empty: false, words: none }
    }
}

#[derive(Clone, Debug)]
pub enum ThreadsMsg {
    Sized(f64),
    /// The list over the screen, where it does not stand beside it.
    Show(bool),
    New,
    Find(String),
    Open(Str),
    /// The menu of a conversation.
    More(Option<Str>),
    Rename,
    Name(String),
    Named,
    Remove,
    Removed,
    Leave,
}

enum Asks {
    Name { id: Str, name: String },
    Remove { id: Str, title: Str },
}

pub struct Threads {
    locale: Locale,
    all: Vec<Thread>,
    here: Option<Str>,
    find: String,
    /// Conversations in which nothing says what is looked for.
    hidden: HashSet<Str>,
    foot: Str,
    more: Option<Str>,
    asks: Option<Asks>,
    width: f64,
    shown: bool,
}

impl Threads {
    pub fn new(locale: Locale) -> Threads {
        Threads { locale, all: Vec::new(), here: None, find: String::new(), hidden: HashSet::new(), foot: "".into(), more: None, asks: None, width: 1280.0, shown: false }
    }

    pub fn speaks(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// The conversations, in any order, and the one that is on the screen.
    pub fn set(&mut self, all: Vec<Thread>, here: Option<&str>) {
        self.all = all;
        self.all.sort_by_key(|thread| std::cmp::Reverse(thread.at));
        self.here = here.map(Str::from);
        self.look();
    }

    fn look(&mut self) {
        let find = crate::locale::plain(self.find.trim());
        let says = |thread: &Thread| [&thread.title, &thread.words].iter().any(|own| crate::locale::plain(own).contains(&find));
        self.hidden = if find.is_empty() { HashSet::new() } else { self.all.iter().filter(|thread| !says(thread)).map(|thread| thread.id.clone()).collect() };
    }

    /// One line under the list: how many there are, where they are kept.
    pub fn foot(&mut self, says: &str) {
        self.foot = says.into();
    }

    pub fn is_beside(&self) -> bool {
        self.width >= BESIDE
    }

    /// Whether the list lies over the screen now.
    pub fn is_shown(&self) -> bool {
        self.shown && !self.is_beside()
    }

    fn thread(&self, id: &str) -> Option<&Thread> {
        self.all.iter().find(|thread| *thread.id == *id)
    }

    // ---- view -----------------------------------------------------------------

    /// The name of the days a conversation is from, and the time that is said there.
    fn day(&self, thread: &Thread) -> (&'static str, String) {
        let l = &self.locale;
        let ago = l.day_of(l.present().unwrap_or(thread.at)) - l.day_of(thread.at);
        let when = match ago {
            i64::MIN..=1 => l.day_and_clock(thread.at).1,
            2..=7 => l.weekday_name(l.day_of(thread.at)).to_owned(),
            _ => l.date_in_digits(l.day_of(thread.at)),
        };
        let day = match ago {
            _ if thread.empty => "threads.now",
            i64::MIN..=0 => "threads.today",
            1 => "threads.yesterday",
            2..=7 => "threads.week",
            _ => "threads.earlier",
        };
        (day, when)
    }

    fn one(&self, thread: &Thread, when: String) -> Node<ThreadsMsg> {
        let l = &self.locale;
        let on = self.here.as_ref() == Some(&thread.id);
        // The words that are not sent stand right in front of the person there.
        let note = if on { "" } else { &*thread.note };
        let says: Vec<&str> = match thread.empty {
            true if note.is_empty() => vec![l.t("threads.empty")],
            true => vec![note],
            false => [&*thread.kind, &*when, note].into_iter().filter(|part| !part.is_empty()).collect(),
        };
        let glyph = thread.glyph.or(thread.empty.then_some("message"));
        let more = self.more.as_ref() == Some(&thread.id);
        boxed(if on { "tv-thread is-on" } else { "tv-thread" })
            .key(thread.id.clone())
            .attr("role", "listitem")
            .child(
                Node::new(Kind::Button, "tv-thread__open")
                    .attr_if(on, "aria-current", "true")
                    .child(
                        boxed("tv-thread__title")
                            .maybe(glyph.map(icon))
                            .child(text("tv-thread__name", thread.title.clone()))
                            .maybe(thread.live.then(|| boxed("tv-thread__live").attr("aria-hidden", "true"))),
                    )
                    .child(text("tv-thread__says", says.join(" · ")))
                    .sends(On::Press, ThreadsMsg::Open(thread.id.clone())),
            )
            .child(
                Button::new(l.t("threads.more"))
                    .icon("more-v")
                    .bare()
                    .small()
                    .weight(Weight::Quiet)
                    .on(more)
                    .sends(ThreadsMsg::More((!more).then(|| thread.id.clone())))
                    .key(format!("more {}", thread.id))
                    .attr("aria-haspopup", "menu"),
            )
    }

    fn list(&self) -> Node<ThreadsMsg> {
        let list = boxed("tv-threads__list").attr("role", "list");
        let mut group = "";
        let mut nodes = Vec::new();
        // What is empty stands first, whenever it was begun.
        let (none, some): (Vec<&Thread>, Vec<&Thread>) = self.all.iter().partition(|thread| thread.empty);
        for thread in none.into_iter().chain(some) {
            if self.hidden.contains(&thread.id) {
                continue;
            }
            let (day, when) = self.day(thread);
            if day != group {
                group = day;
                nodes.push(text("tv-threads__day", self.locale.t(day)).key(day));
            }
            nodes.push(self.one(thread, when));
        }
        if nodes.is_empty() {
            nodes.push(text("tv-threads__none", self.locale.t("threads.none")).attr("role", "status"));
        }
        list.all(nodes)
    }

    fn side(&self) -> Node<ThreadsMsg> {
        let t = |key| self.locale.t(key);
        let hidden = !self.is_beside() && !self.shown;
        boxed("tv-threads__side")
            .attr("role", "complementary")
            .attr("aria-label", t("threads"))
            .attr_if(hidden, "inert", "")
            .child(
                boxed("tv-threads__top")
                    .child(Button::new(t("threads.new")).icon("plus").weight(Weight::Main).sends(ThreadsMsg::New).key("new"))
                    .child(Field::new(t("threads.find"), self.find.as_str()).hint(t("threads.find")).icon("search").node(Some("find"), |text| ThreadsMsg::Find(text.to_owned()), Some(ThreadsMsg::Find(String::new())))),
            )
            .child(self.list())
            .maybe((!self.foot.is_empty()).then(|| text("tv-threads__foot", self.foot.clone())))
    }

    fn over(&self) -> Option<Node<ThreadsMsg>> {
        let t = |key| self.locale.t(key);
        if let Some(id) = &self.more {
            let act = |glyph, key: &'static str, class, message| parts::item(Some(glyph), t(key), class).sends(On::Press, message);
            return Some(
                Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
                    .key("menu")
                    .leaves(120)
                    .attr("anchor", format!("more {id}"))
                    .attr("role", "menu")
                    .attr("aria-label", t("threads.more"))
                    .sends(On::Dismiss, ThreadsMsg::More(None))
                    .child(act("edit", "threads.rename", "", ThreadsMsg::Rename))
                    .child(act("trash", "threads.remove", "is-danger", ThreadsMsg::Remove)),
            );
        }
        Some(match self.asks.as_ref()? {
            Asks::Name { name, .. } => Window::new("name", t("threads.rename.title"))
                .size(Size::Small)
                .child(
                    boxed("tv-form-row")
                        .child(boxed("tv-label").child(text("", t("threads.rename.label"))))
                        .child(Field::new(t("threads.rename.label"), name.as_str()).node(Some("name"), |text| ThreadsMsg::Name(text.to_owned()), None)),
                )
                .enter(ThreadsMsg::Named)
                .foot([
                    Button::new(t("cancel")).weight(Weight::Quiet).sends(ThreadsMsg::Leave),
                    Button::new(t("threads.rename.save")).weight(Weight::Main).off(name.trim().is_empty()).sends(ThreadsMsg::Named),
                ])
                .node(&self.locale, ThreadsMsg::Leave),
            Asks::Remove { title, .. } => question(&self.locale, t("threads.remove.title"), self.locale.with("threads.remove.says", &[title]), t("threads.remove.yes"), true, ThreadsMsg::Removed, ThreadsMsg::Leave),
        })
    }

    fn shell(&self) -> Node<ThreadsMsg> {
        let shown = self.is_shown();
        let class = match (self.is_beside(), shown) {
            (true, _) => "tv-threads",
            (_, true) => "tv-threads is-over is-shown",
            _ => "tv-threads is-over",
        };
        boxed(class)
            .on(On::Resize, |event| Some(ThreadsMsg::Sized(event.width)))
            .on(On::Key, move |event| (event.text == "Escape" && shown).then_some(ThreadsMsg::Show(false)))
            .child(self.side())
            .child(boxed("tv-threads__shade").attr("aria-hidden", "true").attr_if(shown, "aria-keyshortcuts", "Escape").sends(On::Press, ThreadsMsg::Show(false)))
            .maybe(self.over())
    }
}

impl Nested<Threads> {
    /// The list with a screen beside it.
    pub fn beside<M: 'static>(&self, wrap: impl Fn(ThreadsMsg) -> M + 'static, screen: Node<M>) -> Node<M> {
        self.shell(Threads::shell, wrap).child(screen)
    }
}

impl Control for Threads {
    type Msg = ThreadsMsg;

    /// Without a screen of its own the owner fills the slot `screen`.
    fn view(&self) -> Node<ThreadsMsg> {
        self.shell().child(Node::new(Kind::Host, "tv-screen").key("screen").attr("slot", "screen"))
    }

    fn update(&mut self, message: ThreadsMsg, cx: &mut Cx<ThreadsMsg>) {
        let named = |id: &Str| ("id".into(), Value::Text(id.clone()));
        match message {
            ThreadsMsg::Sized(width) => {
                let was = self.is_beside();
                self.width = width;
                cx.draw = was != self.is_beside();
                self.shown &= !cx.draw;
            }
            ThreadsMsg::Show(shown) => {
                self.shown = shown;
                if self.is_shown() {
                    cx.focus("find");
                }
            }
            ThreadsMsg::New => {
                self.shown = false;
                cx.emit("new", Vec::new());
            }
            ThreadsMsg::Find(text) => {
                self.find = text;
                self.look();
            }
            ThreadsMsg::Open(id) => {
                self.shown = false;
                if self.here.as_ref() != Some(&id) {
                    cx.emit("open", vec![named(&id)]);
                }
            }
            ThreadsMsg::More(id) => self.more = id,
            ThreadsMsg::Rename => {
                let Some(thread) = self.more.take().and_then(|id| self.thread(&id)) else { return };
                self.asks = Some(Asks::Name { id: thread.id.clone(), name: thread.title.to_string() });
                cx.effects.push(crate::Effect::Focus { key: "name".into(), select: true });
            }
            ThreadsMsg::Name(text) => {
                if let Some(Asks::Name { name, .. }) = &mut self.asks {
                    *name = text.chars().take(NAME).collect();
                }
            }
            ThreadsMsg::Named => {
                if matches!(&self.asks, Some(Asks::Name { name, .. }) if !name.trim().is_empty()) {
                    if let Some(Asks::Name { id, name }) = self.asks.take() {
                        cx.emit("rename", vec![named(&id), ("title".into(), Value::Text(name.trim().into()))]);
                    }
                }
            }
            ThreadsMsg::Remove => {
                let Some(thread) = self.more.take().and_then(|id| self.thread(&id)) else { return };
                self.asks = Some(Asks::Remove { id: thread.id.clone(), title: thread.title.clone() });
            }
            ThreadsMsg::Removed => {
                if let Some(Asks::Remove { id, .. }) = self.asks.take() {
                    cx.emit("remove", vec![named(&id)]);
                }
            }
            ThreadsMsg::Leave => self.asks = None,
        }
    }
}
