// =============================================================================
// File: tentaflow-view/src/people.rs
// Purpose: Choosing who: a person, a group or an agent. The same list hangs under
//          a field or stands on the screen; it says who is away and who already
//          has too much work before somebody gives them more.
// =============================================================================

use std::rc::Rc;

use crate::data::{Tone, Value};
use crate::locale::{plain, Locale};
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx, Effect};

/// More work than this part of a week leaves no room, more than all of it is too much.
const FULL: f64 = 0.9;
/// Heights of a row and of a name of a group, to bring the chosen one into sight.
const ROW: f64 = 40.0;
const HEAD: f64 = 30.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sort {
    #[default]
    Person,
    Group,
    Agent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Who {
    pub id: Str,
    pub name: Str,
    /// What they do, or where: `Radiologia`.
    pub about: Str,
    pub sort: Sort,
    /// Part of their week that is already taken; 1.3 is a third too much.
    pub load: Option<f64>,
    /// Away until this day, in milliseconds.
    pub away: Option<i64>,
}

impl Who {
    pub fn new(id: impl Into<Str>, name: impl Into<Str>, about: impl Into<Str>) -> Who {
        Who { id: id.into(), name: name.into(), about: about.into(), sort: Sort::Person, load: None, away: None }
    }

    pub fn sort(mut self, sort: Sort) -> Who {
        self.sort = sort;
        self
    }

    pub fn load(mut self, load: f64) -> Who {
        self.load = Some(load);
        self
    }

    pub fn away(mut self, until: i64) -> Who {
        self.away = Some(until);
        self
    }

    /// First letters of a person, a picture for anybody else.
    pub fn face<M: 'static>(&self) -> Node<M> {
        match self.sort {
            Sort::Person => parts::face(&self.name),
            Sort::Group => boxed("tv-face").attr("data-tone", "plain").attr("aria-hidden", "true").child(icon("users")),
            Sort::Agent => boxed("tv-face").attr("data-tone", "accent").attr("aria-hidden", "true").child(icon("bot")),
        }
    }
}

#[derive(Clone, Debug)]
pub enum PeopleMsg {
    Open,
    Close,
    Search(String),
    /// Chosen, or no longer chosen.
    Turn(Str),
    Step(i32),
    /// The one under the keyboard.
    Take,
    /// Who there is now; an answer to `search`.
    Found(Rc<[Who]>),
}

pub struct People {
    locale: Locale,
    label: Str,
    all: Rc<[Who]>,
    chosen: Vec<Who>,
    many: bool,
    /// Stands on the screen, does not hang under a field.
    flat: bool,
    open: bool,
    search: String,
    at: usize,
}

impl People {
    pub fn new(label: impl Into<Str>, all: Vec<Who>, locale: Locale) -> People {
        People { locale, label: label.into(), all: all.into(), chosen: Vec::new(), many: false, flat: false, open: false, search: String::new(), at: 0 }
    }

    pub fn many(mut self) -> People {
        self.many = true;
        self
    }

    pub fn flat(mut self) -> People {
        self.flat = true;
        self
    }

    pub fn with(mut self, ids: &[&str]) -> People {
        self.chosen = ids.iter().filter_map(|id| self.all.iter().find(|who| *who.id == **id).cloned()).collect();
        self
    }

    pub fn chosen(&self) -> &[Who] {
        &self.chosen
    }

    fn has(&self, id: &Str) -> bool {
        self.chosen.iter().any(|who| who.id == *id)
    }

    /// Who is on the list now, people before groups before agents.
    fn found(&self) -> Vec<&Who> {
        let word = plain(self.search.trim());
        let mut found: Vec<&Who> = self.all.iter().filter(|who| word.is_empty() || plain(&who.name).contains(&word) || plain(&who.about).contains(&word)).collect();
        found.sort_by_key(|who| who.sort);
        found
    }

    fn one(&self, who: &Who, at: usize) -> Node<PeopleMsg> {
        let on = self.has(&who.id);
        let class = match (on, at == self.at) {
            (true, true) => "tv-item tv-who is-on is-at",
            (true, false) => "tv-item tv-who is-on",
            (false, true) => "tv-item tv-who is-at",
            (false, false) => "tv-item tv-who",
        };
        let load = who.load.map(|load| {
            let tone = if load > 1.0 { Tone::Bad } else if load >= FULL { Tone::Warn } else { Tone::Plain };
            let says = format!("{}%", (load * 100.0).round());
            let node = parts::count(says.clone(), tone);
            node.attr("title", self.locale.with(if load > 1.0 { "people.over" } else { "people.load" }, &[&says]))
        });
        Node::new(Kind::Button, class)
            .key(who.id.clone())
            .attr("role", "option")
            .attr("tabindex", "-1")
            .attr("aria-selected", if on { "true" } else { "false" })
            .child(who.face())
            .child(
                boxed("tv-who__words")
                    .child(text("tv-who__name", who.name.clone()))
                    .maybe((!who.about.is_empty()).then(|| text("tv-who__about", who.about.clone())))
                    .maybe(who.away.map(|until| parts::tag(Tone::Warn, self.locale.with("people.away", &[&self.locale.short_day(self.locale.day_of(until))]).into()))),
            )
            .maybe(load)
            .child(boxed("tv-who__sign").maybe(on.then(|| icon("check"))))
            .sends(On::Press, PeopleMsg::Turn(who.id.clone()))
    }

    fn list(&self) -> Node<PeopleMsg> {
        let found = self.found();
        let mut list = boxed("tv-who__list").key("list").attr("role", "listbox").attr("aria-label", self.label.clone()).attr_if(self.many, "aria-multiselectable", "true");
        let mut last = None;
        for (at, who) in found.iter().enumerate() {
            if last != Some(who.sort) {
                last = Some(who.sort);
                let loads = who.sort == Sort::Person && found.iter().any(|who| who.load.is_some());
                let name = self.locale.t(match who.sort {
                    Sort::Person => "people.persons",
                    Sort::Group => "people.groups",
                    Sort::Agent => "people.agents",
                });
                list = list.child(boxed("tv-who__part").key(format!("part-{}", who.sort as u8)).child(text("", name)).maybe(loads.then(|| text("", self.locale.t("people.week")))));
            }
            list = list.child(self.one(who, at));
        }
        list.maybe(found.is_empty().then(|| text("tv-pop__none", self.locale.with("choose.none", &[self.search.trim()])).key("none")))
    }

    fn looks(&self) -> Node<PeopleMsg> {
        let clear = (!self.search.is_empty()).then(|| PeopleMsg::Search(String::new()));
        parts::Field::new(self.locale.t("people.search"), self.search.clone())
            .hint(self.locale.t("people.search"))
            .icon("search")
            .node(Some("search"), |text| PeopleMsg::Search(text.to_owned()), clear)
            .on(On::Key, |event| {
                Some(match event.text.as_str() {
                    "ArrowDown" => PeopleMsg::Step(1),
                    "ArrowUp" => PeopleMsg::Step(-1),
                    "Enter" => PeopleMsg::Take,
                    _ => return None,
                })
            })
    }

    fn chips(&self) -> impl Iterator<Item = Node<PeopleMsg>> + '_ {
        self.chosen.iter().map(|who| {
            boxed("tv-chip is-own is-who").key(format!("chip-{}", who.id)).child(who.face()).child(text("", who.name.clone())).child(
                Node::new(Kind::Button, "tv-chip__out").attr("aria-label", format!("{}: {}", self.locale.t("remove"), who.name)).child(icon("x")).sends(On::Press, PeopleMsg::Turn(who.id.clone())),
            )
        })
    }

    /// Where the row under the keyboard stands in the list.
    fn reach(&self) -> f64 {
        let found = self.found();
        let heads = found.iter().take(self.at + 1).map(|who| who.sort).collect::<std::collections::BTreeSet<_>>().len();
        self.at as f64 * ROW + heads as f64 * HEAD
    }

    fn turn(&mut self, id: &Str, cx: &mut Cx<PeopleMsg>) {
        if let Some(at) = self.chosen.iter().position(|who| who.id == *id) {
            self.chosen.remove(at);
        } else if let Some(who) = self.all.iter().find(|who| who.id == *id).cloned() {
            if !self.many {
                self.chosen.clear();
            }
            self.chosen.push(who);
            if !self.many {
                self.open = false;
            }
        }
        cx.emit("chosen", vec![("ids".into(), Value::Many(self.chosen.iter().map(|who| who.id.clone()).collect()))]);
    }
}

impl Control for People {
    type Msg = PeopleMsg;

    fn view(&self) -> Node<PeopleMsg> {
        if self.flat {
            return boxed("tv-people is-flat").child(self.looks()).child(self.list());
        }
        let groups = self.all.iter().any(|who| who.sort == Sort::Group);
        let hint = match self.chosen.is_empty() {
            true if groups => "people.choose_any",
            true => "people.choose",
            false => "people.add",
        };
        // One was chosen: the field is full, a press on it changes who.
        let full = !self.many && !self.chosen.is_empty();
        let opens = Node::new(Kind::Button, "tv-people__open")
            .attr("aria-haspopup", "listbox")
            .attr("aria-expanded", if self.open { "true" } else { "false" })
            .attr("aria-label", format!("{}: {}", self.label, self.locale.t(hint)))
            .child(text("", if full { "" } else { self.locale.t(hint) }))
            .child(icon("chevron-down"))
            .sends(On::Press, PeopleMsg::Open);
        boxed("tv-people").child(boxed(if self.open { "tv-field is-many tv-people__field is-open" } else { "tv-field is-many tv-people__field" }).key("field").all(self.chips()).child(opens)).maybe(self.open.then(|| {
            Node::new(Kind::Overlay, "tv-pop tv-pop--menu tv-people__pop")
                .key("pop")
                .leaves(120)
                .attr("anchor", "field")
                .attr("fit", "anchor")
                .attr("aria-label", self.label.clone())
                .sends(On::Dismiss, PeopleMsg::Close)
                .child(self.looks())
                .child(self.list())
                .maybe(self.many.then(|| boxed("tv-people__foot").child(text("tv-who__about", self.locale.count("people.chosen", self.chosen.len()))).child(Button::new(self.locale.t("ready")).small().weight(Weight::Main).sends(PeopleMsg::Close))))
        }))
    }

    fn update(&mut self, message: PeopleMsg, cx: &mut Cx<PeopleMsg>) {
        match message {
            PeopleMsg::Open => {
                self.open = !self.open;
                self.at = 0;
                self.search.clear();
            }
            PeopleMsg::Close => self.open = false,
            PeopleMsg::Search(text) => {
                self.search = text;
                self.at = 0;
                cx.emit("search", vec![("text".into(), Value::Text(self.search.trim().to_owned().into()))]);
            }
            PeopleMsg::Turn(id) => {
                if let Some(at) = self.found().iter().position(|who| who.id == id) {
                    self.at = at;
                }
                self.turn(&id, cx);
            }
            PeopleMsg::Step(by) => {
                let many = self.found().len();
                if many > 0 {
                    self.at = (self.at as i64 + i64::from(by)).rem_euclid(many as i64) as usize;
                    cx.effects.push(Effect::Scroll { key: "list".into(), x: None, y: Some((self.reach() - 3.0 * ROW).max(0.0)) });
                }
            }
            PeopleMsg::Take => {
                if let Some(id) = self.found().get(self.at).map(|who| who.id.clone()) {
                    self.turn(&id, cx);
                }
            }
            PeopleMsg::Found(all) => {
                self.all = all;
                self.at = 0;
            }
        }
    }
}
