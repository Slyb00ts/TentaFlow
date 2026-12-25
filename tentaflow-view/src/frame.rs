// =============================================================================
// File: tentaflow-view/src/frame.rs
// Purpose: What is around every screen: the menu on the left with all places of
//          the program and the person who is signed in; on a phone a bar, and the
//          same menu coming from the left edge.
// =============================================================================

use crate::data::{Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx, Nested};

/// Narrower than this the menu goes behind a button.
const PHONE: f64 = 768.0;
/// How far a finger goes to pull the menu in or to push it away.
const SWIPE: f64 = 60.0;

/// What a place is for; it gives the colour of its picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Family {
    #[default]
    Work,
    Thinking,
    Data,
    Flows,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Work => "work",
            Family::Thinking => "thinking",
            Family::Data => "data",
            Family::Flows => "flows",
        }
    }
}

/// A place in the program: a screen or an application.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: Str,
    pub label: Str,
    pub about: Str,
    pub icon: &'static str,
    pub family: Family,
    /// How much waits there for the person.
    pub count: u32,
    /// Why it cannot be opened now.
    pub off: Option<Str>,
}

impl Entry {
    pub fn new(id: &str, label: &str, icon: &'static str) -> Entry {
        Entry { id: id.into(), label: label.into(), about: "".into(), icon, family: Family::Work, count: 0, off: None }
    }

    pub fn about(mut self, about: &str) -> Entry {
        self.about = about.into();
        self
    }

    pub fn family(mut self, family: Family) -> Entry {
        self.family = family;
        self
    }

    pub fn count(mut self, count: u32) -> Entry {
        self.count = count;
        self
    }

    pub fn off(mut self, why: &str) -> Entry {
        self.off = Some(why.into());
        self
    }
}

#[derive(Clone, Debug)]
pub struct Part {
    pub label: Str,
    /// With a picture the part is a line like its entries, and in a small menu it
    /// is only that picture: a press on it shows what is inside.
    pub icon: Option<&'static str>,
    pub entries: Vec<Entry>,
    /// Only its name is shown, with the number of what waits inside.
    pub closed: bool,
}

impl Part {
    pub fn new(label: &str, entries: Vec<Entry>) -> Part {
        Part { label: label.into(), icon: None, entries, closed: false }
    }

    pub fn icon(mut self, icon: &'static str) -> Part {
        self.icon = Some(icon);
        self
    }

    pub fn closed(mut self) -> Part {
        self.closed = true;
        self
    }
}

/// Numbers over this are not counted, only said to be many.
pub(crate) fn count_says(count: u32) -> String {
    up_to(count, 99)
}

pub(crate) fn up_to(count: u32, most: u32) -> String {
    if count > most { format!("{most}+") } else { count.to_string() }
}

#[derive(Clone, Debug)]
pub enum FrameMsg {
    Sized(f64),
    Go(Str),
    Fold(usize),
    /// The menu on a phone.
    Drawer(bool),
    /// Only the pictures of the menu stay.
    Small(bool),
    Account(bool),
    Languages(bool),
    Language(Str),
    Act(Str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    Account,
    Languages,
    /// What is inside a part, next to its picture in a small menu.
    Part(usize),
}

pub struct Frame {
    locale: Locale,
    /// Address of the picture of the program.
    logo: Str,
    parts: Vec<Part>,
    here: Str,
    who: Str,
    role: Str,
    /// Which installation it is, when it matters: `Produkcja`.
    mark: Option<(Str, Tone)>,
    languages: Vec<(Str, Str)>,
    language: Str,
    /// What the menu of the account has over the language and the way out.
    acts: Vec<Entry>,
    width: f64,
    drawer: bool,
    small: bool,
    open: Option<Open>,
}

impl Frame {
    pub fn new(logo: &str, parts: Vec<Part>, who: &str, role: &str, locale: Locale) -> Frame {
        let acts = vec![Entry::new("profile", locale.t("account.profile"), "user"), Entry::new("settings", locale.t("account.settings"), "settings")];
        Frame {
            acts,
            locale,
            logo: logo.into(),
            parts,
            here: "".into(),
            who: who.into(),
            role: role.into(),
            mark: None,
            languages: Vec::new(),
            language: "".into(),
            width: 1280.0,
            drawer: false,
            small: false,
            open: None,
        }
    }

    pub fn mark(mut self, says: &str, tone: Tone) -> Frame {
        self.mark = Some((says.into(), tone));
        self
    }

    /// Codes and names of the languages, and the one that is on.
    pub fn languages(mut self, all: &[(&str, &str)], now: &str) -> Frame {
        self.languages = all.iter().map(|(code, name)| ((*code).into(), (*name).into())).collect();
        self.language = now.into();
        self
    }

    pub fn small(mut self, small: bool) -> Frame {
        self.small = small;
        self
    }

    /// Places of the account, instead of the profile and the settings. A press on
    /// one is told as `act`.
    pub fn acts(mut self, acts: Vec<Entry>) -> Frame {
        self.acts = acts;
        self
    }

    /// Other places: somebody got a right, or an application was added.
    pub fn fills(&mut self, parts: Vec<Part>) {
        self.parts = parts;
    }

    /// Another language. What the owner named is named again, see `is` and `fills`.
    pub fn speaks(&mut self, locale: Locale) {
        self.language = locale.language.into();
        self.locale = locale;
    }

    /// Who is signed in, and the places of their account.
    pub fn is(&mut self, who: &str, role: &str, acts: Vec<Entry>) {
        (self.who, self.role, self.acts) = (who.into(), role.into(), acts);
    }

    /// Only the pictures of the menu stay, or all of it is shown again.
    pub fn shrinks(&mut self, small: bool) {
        (self.small, self.open) = (small, None);
    }

    /// Which installation it is, found out later.
    pub fn marks(&mut self, mark: Option<(Str, Tone)>) {
        self.mark = mark;
    }

    pub fn is_phone(&self) -> bool {
        self.width < PHONE
    }

    pub fn here(&self) -> &str {
        &self.here
    }

    /// The part with the place is opened, so the person sees where they are.
    pub fn go(&mut self, id: &str) {
        self.here = id.into();
        if let Some(part) = self.parts.iter_mut().find(|part| part.entries.iter().any(|entry| *entry.id == *id)) {
            part.closed = false;
        }
    }

    pub fn count(&mut self, id: &str, count: u32) {
        for entry in self.parts.iter_mut().flat_map(|part| &mut part.entries).filter(|entry| *entry.id == *id) {
            entry.count = count;
        }
    }

    /// All of it but the screen, which the owner puts in.
    pub fn shell(&self) -> Node<FrameMsg> {
        let phone = self.is_phone();
        let class = match (phone, self.small) {
            (true, _) => "tv-program is-phone",
            (_, true) => "tv-program is-small",
            _ => "tv-program",
        };
        let frame = boxed(class).on(On::Resize, |event| Some(FrameMsg::Sized(event.width)));
        if !phone {
            return frame.child(self.side(self.small));
        }
        let menu = Button::new(self.locale.t("menu.open")).icon("list").bare().weight(Weight::Quiet).sends(FrameMsg::Drawer(true));
        frame
            .child(
                boxed("tv-topbar")
                    .child(menu)
                    .child(self.name())
                    .child(boxed("tv-space"))
                    .maybe(self.mark_sign())
                    .child(self.person(true)),
            )
            .maybe(self.drawer.then(|| {
                Node::new(Kind::Overlay, "tv-drawer")
                    .key("drawer")
                    .leaves(220)
                    .attr("role", "dialog")
                    .attr("aria-modal", "true")
                    .attr("aria-label", self.locale.t("menu"))
                    .sends(On::Dismiss, FrameMsg::Drawer(false))
                    .on(On::Press, |event| event.own.then_some(FrameMsg::Drawer(false)))
                    .child(self.side(false).attr("pans", "").on(On::Drag, |event| (event.touch && event.dx < -SWIPE).then_some(FrameMsg::Drawer(false))))
            }))
            .maybe((!self.drawer).then(|| boxed("tv-edge").on(On::Drag, |event| (event.touch && event.dx > SWIPE).then_some(FrameMsg::Drawer(true)))))
            .maybe((!self.drawer).then(|| self.popup()).flatten())
    }

    fn name(&self) -> Node<FrameMsg> {
        boxed("tv-brand").child(Node::new(Kind::Picture, "tv-brand__logo").attr("src", self.logo.clone()).attr("alt", "")).child(text("tv-brand__name", "TentaFlow"))
    }

    fn mark_sign(&self) -> Option<Node<FrameMsg>> {
        self.mark.clone().map(|(says, tone)| text("tv-brand__mark", says).attr("data-tone", tone.name()))
    }

    fn side(&self, small: bool) -> Node<FrameMsg> {
        let t = |key| self.locale.t(key);
        let phone = self.is_phone();
        let account = matches!(self.open, Some(Open::Account | Open::Languages));
        let fold = Button::new(t(if small { "menu.wide" } else { "menu.small" })).icon(if small { "chevron-right" } else { "chevron-left" }).bare().small().weight(Weight::Quiet);
        Node::new(Kind::Box, "tv-side")
            .attr("role", "navigation")
            .attr("aria-label", t("menu"))
            .child(boxed("tv-side__head").child(self.name()).maybe(self.mark_sign()).maybe((!phone).then(|| fold.sends(FrameMsg::Small(!small)))))
            .child(boxed("tv-side__list").all(self.parts.iter().enumerate().map(|(at, part)| self.part(at, part, small))))
            .child(
                boxed("tv-side__foot")
                    .child(self.person(small))
                    .child(boxed("tv-words").attr_if(small, "inert", "").child(text("tv-name", self.who.clone())).child(text("tv-note", self.role.clone())))
                    .maybe((!small).then(|| Button::new(t("account")).icon("more").bare().small().weight(Weight::Quiet).on(account).sends(FrameMsg::Account(!account)))),
            )
            .maybe(if phone && !self.drawer { None } else { self.popup() })
    }

    /// The same nodes stand here whether the menu is wide, small or closed: only
    /// their size changes, so nothing jumps or blinks when it does.
    fn part(&self, at: usize, part: &Part, small: bool) -> Node<FrameMsg> {
        // With neither a name nor a picture there is nothing to open a part by.
        let closed = if small { part.icon.is_some() } else { part.closed };
        let waits: u32 = part.entries.iter().map(|entry| entry.count).sum();
        let mut class = String::from("tv-side__part");
        let within = closed && part.entries.iter().any(|entry| entry.id == self.here);
        for (on, name) in [(part.icon.is_some(), " is-line"), (closed, " is-closed"), (within, " is-on")] {
            class.push_str(if on { name } else { "" });
        }
        let named = small && part.icon.is_some();
        let head = Node::new(Kind::Button, class)
            .key(format!("part:{at}").as_str())
            .attr("aria-expanded", if closed && self.open != Some(Open::Part(at)) { "false" } else { "true" })
            .attr_if(small && !named, "inert", "")
            .attr_if(named, "title", part.label.clone())
            .maybe(part.icon.map(icon))
            .child(text("tv-side__label", part.label.clone()))
            .maybe((closed && waits > 0).then(|| text("tv-count", count_says(waits))))
            .child(boxed("tv-side__turn").child(icon("chevron-down")))
            .sends(On::Press, FrameMsg::Fold(at));
        let entries = part.entries.iter().map(|entry| {
            let on = entry.id == self.here;
            let node = Node::new(Kind::Button, if on { "tv-side__one is-on" } else { "tv-side__one" })
                .key(format!("side:{}", entry.id).as_str())
                .attr("data-to", entry.id.clone())
                .attr_if(on, "aria-current", "page")
                .attr_if(small && entry.off.is_none(), "title", entry.label.clone())
                .attr_if(small, "aria-label", entry.label.clone())
                .child(icon(entry.icon))
                .child(text("tv-side__label", entry.label.clone()))
                .maybe((entry.count > 0).then(|| text("tv-count", count_says(entry.count))));
            match &entry.off {
                Some(why) => node.attr("disabled", "").attr("title", format!("{}: {why}", entry.label)),
                None => node.sends(On::Press, FrameMsg::Go(entry.id.clone())),
            }
        });
        let list = boxed(if closed { "tv-side__fold is-closed" } else { "tv-side__fold" }).attr_if(closed, "inert", "").child(boxed("tv-side__in").all(entries));
        boxed("tv-side__group").key(at as u64).child(head).child(list)
    }

    /// The first letters of the person; where nothing else opens the menu of the
    /// account, a press on them does.
    fn person(&self, opens: bool) -> Node<FrameMsg> {
        let face = parts::face(&self.who);
        if opens {
            Node::new(Kind::Button, "tv-side__who").key("account").attr("aria-label", format!("{}: {}", self.locale.t("account"), self.who)).child(face).sends(On::Press, FrameMsg::Account(self.open.is_none()))
        } else {
            boxed("tv-side__who").key("account").child(face)
        }
    }

    fn popup(&self) -> Option<Node<FrameMsg>> {
        let open = self.open?;
        let t = |key| self.locale.t(key);
        let pop = |anchor: String, label: Str| {
            let key = format!("{anchor}-menu");
            Node::new(Kind::Overlay, "tv-pop tv-pop--menu").key(key.as_str()).leaves(120).attr("anchor", anchor).attr("role", "menu").attr("aria-label", label).sends(On::Dismiss, FrameMsg::Account(false))
        };
        if let Open::Part(at) = open {
            let part = self.parts.get(at)?;
            let entries = part.entries.iter().map(|entry| {
                let node = parts::item(Some(entry.icon), entry.label.clone(), if entry.id == self.here { "is-on" } else { "" }).attr("data-to", entry.id.clone()).maybe((entry.count > 0).then(|| text("tv-count", count_says(entry.count))));
                match &entry.off {
                    Some(why) => node.attr("disabled", "").attr("title", why.clone()),
                    None => node.sends(On::Press, FrameMsg::Go(entry.id.clone())),
                }
            });
            return Some(pop(format!("part:{at}"), part.label.clone()).attr("side", "beside").child(boxed("tv-pop__head").child(text("tv-pop__title", part.label.clone()))).all(entries));
        }
        let pop = pop("account".into(), t("account").into());
        Some(match open {
            Open::Part(_) => return None,
            Open::Account => {
                let now = self.languages.iter().find(|(code, _)| *code == self.language).map(|(_, name)| name.clone());
                pop.all(self.acts.iter().map(|own| parts::item(Some(own.icon), own.label.clone(), "").sends(On::Press, FrameMsg::Act(own.id.clone()))))
                    .maybe(now.map(|name| parts::item(Some("globe"), t("account.language"), "").child(text("tv-item__says", name)).child(icon("chevron-right")).sends(On::Press, FrameMsg::Languages(true))))
                    .child(boxed("tv-pop__line"))
                    .child(parts::item(Some("logout"), t("account.leave"), "").sends(On::Press, FrameMsg::Act("leave".into())))
            }
            Open::Languages => pop.child(
                boxed("tv-pop__head")
                    .child(Button::new(t("back")).icon("chevron-left").bare().small().weight(Weight::Quiet).sends(FrameMsg::Languages(false)))
                    .child(text("tv-pop__title", t("account.language"))),
            ).all(self.languages.iter().map(|(code, name)| {
                let on = *code == self.language;
                parts::item(None, name.clone(), if on { "is-on" } else { "" }).maybe(on.then(|| icon("check"))).sends(On::Press, FrameMsg::Language(code.clone()))
            })),
        })
    }
}

impl Nested<Frame> {
    /// The frame with a screen inside.
    pub fn around<M: 'static>(&self, wrap: impl Fn(FrameMsg) -> M + 'static, screen: Node<M>) -> Node<M> {
        self.shell(Frame::shell, wrap).child(screen)
    }
}

impl Control for Frame {
    type Msg = FrameMsg;

    /// Without a screen of its own the owner fills the slot `screen`.
    fn view(&self) -> Node<FrameMsg> {
        self.shell().child(Node::new(Kind::Host, "tv-screen").key("screen").attr("slot", "screen"))
    }

    fn update(&mut self, message: FrameMsg, cx: &mut Cx<FrameMsg>) {
        let say = |name: &str, value: Value| vec![(Str::from(name), value)];
        match message {
            FrameMsg::Sized(width) => {
                let was = self.is_phone();
                self.width = width;
                cx.draw = was != self.is_phone();
                if cx.draw {
                    (self.drawer, self.open) = (false, None);
                }
            }
            FrameMsg::Go(id) => {
                self.go(&id);
                (self.drawer, self.open) = (false, None);
                cx.emit("go", say("id", Value::Text(id)));
            }
            FrameMsg::Fold(at) if self.small && !self.is_phone() => self.open = (self.open != Some(Open::Part(at))).then_some(Open::Part(at)),
            FrameMsg::Fold(at) => {
                if let Some(part) = self.parts.get_mut(at) {
                    part.closed = !part.closed;
                    cx.emit("fold", vec![("part".into(), Value::Text(part.label.clone())), ("at".into(), Value::Number(at as f64)), ("closed".into(), Value::Bool(part.closed))]);
                }
            }
            FrameMsg::Drawer(open) => (self.drawer, self.open) = (open, None),
            FrameMsg::Small(small) => {
                self.shrinks(small);
                cx.emit("small", say("on", Value::Bool(small)));
            }
            FrameMsg::Account(open) => self.open = open.then_some(Open::Account),
            FrameMsg::Languages(open) => self.open = Some(if open { Open::Languages } else { Open::Account }),
            FrameMsg::Language(code) => {
                self.open = None;
                self.language = code.clone();
                cx.emit("language", say("code", Value::Text(code)));
            }
            FrameMsg::Act(id) => {
                (self.open, self.drawer) = (None, false);
                cx.emit("act", say("id", Value::Text(id)));
            }
        }
    }
}
