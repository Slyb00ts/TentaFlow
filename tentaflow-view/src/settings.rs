// =============================================================================
// File: tentaflow-view/src/settings.rs
// Purpose: A screen of settings: all its sections beside each other in one list
//          that says how each of them is now, looking for a setting by its name,
//          and one bar for everything that was changed and not saved yet. On a
//          phone the list is first, and a section comes over it.
// =============================================================================

use crate::data::Tone;
use crate::head::Head;
use crate::locale::{plain, Locale};
use crate::node::{boxed, icon, text, Key, Kind, Node, On, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx, Effect, Nested};

/// So many found settings are shown; more means that the word was too short.
const FOUND: usize = 12;

#[derive(Clone, Debug)]
pub struct Section {
    pub id: Str,
    pub name: Str,
    pub icon: &'static str,
    /// Under the name when it is open: whom it concerns.
    pub about: Str,
    /// How it is now, in a few words.
    pub says: Str,
    pub tone: Tone,
    /// Something in it was changed and not saved.
    pub changed: bool,
    /// The page inside the section that is open now; from it one goes `up`.
    pub deeper: Option<Str>,
    /// What can be set in it: the key of the node, and the name people look for.
    pub holds: Vec<(Str, Str)>,
}

impl Section {
    pub fn new(id: &str, name: impl Into<Str>, icon: &'static str) -> Section {
        Section { id: id.into(), name: name.into(), icon, about: "".into(), says: "".into(), tone: Tone::Plain, changed: false, deeper: None, holds: Vec::new() }
    }

    pub fn about(mut self, about: impl Into<Str>) -> Section {
        self.about = about.into();
        self
    }

    pub fn holds(mut self, holds: impl IntoIterator<Item = (Str, Str)>) -> Section {
        self.holds.extend(holds);
        self
    }
}

#[derive(Clone, Debug)]
pub enum SectionsMsg {
    Go(Str),
    /// To one setting of a section.
    To { section: Str, key: Str },
    /// To the list, where there is no room for both.
    Back,
    /// From a page inside the section to the section.
    Up,
    Search(String),
}

/// Tells its owner `go` with the `id` of the section that was opened, and `up`
/// when a person leaves the page inside of the present one.
pub struct Sections {
    locale: Locale,
    groups: Vec<(Str, Vec<Section>)>,
    /// Nothing was opened by hand yet: beside the list stands the first one.
    here: Option<Str>,
    search: String,
}

impl Sections {
    pub fn new(groups: Vec<(Str, Vec<Section>)>, locale: Locale) -> Sections {
        Sections { locale, groups, here: None, search: String::new() }
    }

    pub fn at(mut self, id: &str) -> Sections {
        self.open(id);
        self
    }

    fn all(&self) -> impl Iterator<Item = &Section> {
        self.groups.iter().flat_map(|(_, all)| all)
    }

    pub fn section(&mut self, id: &str) -> Option<&mut Section> {
        self.groups.iter_mut().flat_map(|(_, all)| all).find(|section| &*section.id == id)
    }

    /// The one that is open, or stands beside the list.
    pub fn here(&self) -> Option<&Section> {
        self.here.as_ref().and_then(|here| self.all().find(|section| section.id == *here)).or_else(|| self.all().next())
    }

    /// The one a person opened; the list alone is `None`.
    pub fn chosen(&self) -> Option<&Str> {
        self.here.as_ref()
    }

    pub fn open(&mut self, id: &str) {
        let found = self.all().find(|section| &*section.id == id).map(|section| section.id.clone());
        self.here = found;
    }

    fn found(&self) -> Vec<(&Section, Option<&(Str, Str)>)> {
        let word = plain(self.search.trim());
        let has = |says: &str| plain(says).contains(&word);
        self.all()
            .flat_map(|section| has(&section.name).then_some((section, None)).into_iter().chain(section.holds.iter().filter(|(_, name)| has(name)).map(move |held| (section, Some(held)))))
            .take(FOUND)
            .collect()
    }

    fn one(&self, section: &Section) -> Node<SectionsMsg> {
        let on = self.here().is_some_and(|here| here.id == section.id);
        let changed = self.locale.t("set.changed.here");
        Node::new(Kind::Button, if on { "tv-set__one is-on" } else { "tv-set__one" })
            .key(section.id.clone())
            .attr_if(on, "aria-current", "true")
            .child(icon(section.icon))
            .child(boxed("tv-words").child(text("tv-set__name", section.name.clone())).maybe((!section.says.is_empty()).then(|| text("tv-set__says", section.says.clone()).attr("data-tone", section.tone.name()))))
            .maybe(section.changed.then(|| boxed("tv-set__dot").attr("role", "img").attr("title", changed).attr("aria-label", changed)))
            .child(icon("chevron-right"))
            .sends(On::Press, SectionsMsg::Go(section.id.clone()))
    }

    fn hit(&self, section: &Section, held: Option<&(Str, Str)>) -> Node<SectionsMsg> {
        let (key, name, says, message) = match held {
            Some((key, name)) => (key.clone(), name, section.name.clone(), SectionsMsg::To { section: section.id.clone(), key: key.clone() }),
            None => (section.id.clone(), &section.name, section.says.clone(), SectionsMsg::Go(section.id.clone())),
        };
        Node::new(Kind::Button, "tv-set__one")
            .key(format!("hit {key}"))
            .child(icon(section.icon))
            .child(boxed("tv-words").child(text("tv-set__name", name.clone())).child(text("tv-set__says", says)))
            .child(icon("chevron-right"))
            .sends(On::Press, message)
    }

    /// The list; the open section stands beside it.
    fn side(&self) -> Node<SectionsMsg> {
        let (label, looks) = (self.locale.t("set.sections"), !self.search.trim().is_empty());
        let found = if looks { self.found() } else { Vec::new() };
        let first = found.first().map(|(section, held)| match held {
            Some((key, _)) => SectionsMsg::To { section: section.id.clone(), key: key.clone() },
            None => SectionsMsg::Go(section.id.clone()),
        });
        let search = parts::Field::new(self.locale.t("set.search"), self.search.clone())
            .hint(self.locale.t("set.search"))
            .icon("search")
            .node(Some("search"), |typed| SectionsMsg::Search(typed.to_owned()), Some(SectionsMsg::Search(String::new())))
            .on(On::Key, move |event| match event.text.as_str() {
                "Enter" => first.clone(),
                "Escape" if looks => Some(SectionsMsg::Search(String::new())),
                _ => None,
            });
        let list = boxed("tv-set__list").key(if looks { "found" } else { "all" });
        let list = if !looks {
            list.all(self.groups.iter().map(|(name, all)| boxed("tv-set__group").attr("role", "group").attr("aria-label", name.clone()).child(text("tv-set__part", name.clone())).all(all.iter().map(|section| self.one(section)))))
        } else if found.is_empty() {
            list.child(text("tv-set__none", self.locale.with("choose.none", &[self.search.trim()])))
        } else {
            list.all(found.into_iter().map(|(section, held)| self.hit(section, held)))
        };
        boxed(if self.here.is_some() { "tv-set is-chosen" } else { "tv-set" }).child(boxed("tv-set__side").attr("role", "navigation").attr("aria-label", label).child(search).child(list))
    }
}

impl Nested<Sections> {
    /// The whole screen: `parts` belong to the section that is open, `bar` is
    /// `saves` and stays in sight wherever the section was scrolled.
    pub fn page<M: Clone + 'static>(&self, wrap: impl Fn(SectionsMsg) -> M + Clone + 'static, head: Head<M>, parts: impl IntoIterator<Item = Node<M>>, bar: Option<Node<M>>) -> Node<M> {
        let here = self.here();
        let (id, name, about) = match here {
            Some(Section { id, name, deeper: Some(page), .. }) => (format!("{id} {page}").into(), page.clone(), name.clone()),
            Some(here) => (here.id.clone(), here.name.clone(), here.about.clone()),
            None => (Str::from(""), Str::from(""), Str::from("")),
        };
        let deeper = here.is_some_and(|here| here.deeper.is_some());
        let (back, up) = if deeper { (about.clone(), SectionsMsg::Up) } else { (self.locale.t("set.sections").into(), SectionsMsg::Back) };
        let title = boxed(if deeper { "tv-set__head is-deeper" } else { "tv-set__head" })
            .child(Button::new(back).icon("chevron-left").bare().small().weight(Weight::Quiet).sends(wrap(up)))
            .child(boxed("tv-words").child(text("tv-set__title", name.clone()).attr("role", "heading").attr("aria-level", "2")).maybe((!about.is_empty()).then(|| text("tv-hint", about))));
        let body = boxed("tv-set__body").attr("role", "region").attr("aria-label", name).child(boxed("tv-set__in").key(id).child(title).all(parts)).maybe(bar);
        boxed("tv-leaf").child(boxed("tv-leaf__in is-set").child(boxed("tv-set-box").child(head.node()).child(self.shell(Sections::side, wrap).child(body))))
    }
}

impl Control for Sections {
    type Msg = SectionsMsg;

    fn view(&self) -> Node<SectionsMsg> {
        self.side()
    }

    fn update(&mut self, message: SectionsMsg, cx: &mut Cx<SectionsMsg>) {
        match message {
            SectionsMsg::Go(id) => {
                self.open(&id);
                self.search.clear();
                cx.emit("go", vec![("id".into(), crate::data::Value::Text(id))]);
            }
            SectionsMsg::To { section, key } => {
                self.open(&section);
                self.search.clear();
                cx.emit("go", vec![("id".into(), crate::data::Value::Text(section)), ("key".into(), crate::data::Value::Text(key))]);
            }
            SectionsMsg::Back => self.here = None,
            SectionsMsg::Up => cx.emit("up", vec![("id".into(), crate::data::Value::Text(self.here().map(|here| here.id.clone()).unwrap_or_default()))]),
            SectionsMsg::Search(typed) => self.search = typed,
        }
    }
}

/// Brings one setting into sight, once its section stands on the screen.
pub fn reveal<M>(cx: &mut Cx<M>, key: impl Into<Key>) {
    cx.effects.push(Effect::Reveal(key.into()));
}

/// Settings of a card that are not fields: the name, what it is about, and what
/// can be done.
pub fn line<M: 'static>(name: impl Into<Str>, says: impl Into<Str>, control: Node<M>) -> Node<M> {
    let says = says.into();
    boxed("tv-form-row").child(boxed("tv-label").child(text("", name))).maybe((!says.is_empty()).then(|| text("tv-hint", says))).child(control)
}

pub fn lines<M: 'static>(all: impl IntoIterator<Item = Node<M>>) -> Node<M> {
    boxed("tv-form is-lines").all(all)
}

/// Everything that was changed and not saved, in one bar for all sections.
/// `names` are the changed settings; `note` says what saving will do besides.
pub fn saves<M: Clone + 'static>(locale: &Locale, names: &[Str], note: Option<Str>, busy: bool, drop: M, save: M) -> Option<Node<M>> {
    if names.is_empty() {
        return None;
    }
    let (count, names) = (locale.count("set.changed", names.len()), names.join(", "));
    let (title, says): (Str, Str) = match note {
        Some(note) => (format!("{count}: {names}").into(), note),
        None => (count.into(), names.into()),
    };
    Some(
        boxed("tv-saves")
            .key("saves")
            .leaves(160)
            .attr("role", "status")
            .child(boxed("tv-saves__mark").child(icon("edit")))
            .child(boxed("tv-words").child(text("tv-saves__title", title.clone()).attr("title", title)).child(text("tv-saves__says", says.clone()).attr("title", says)))
            .child(Button::new(locale.t("set.drop")).weight(Weight::Quiet).off(busy).sends(drop))
            .child(Button::new(locale.t("save")).weight(Weight::Main).busy(busy).sends(save)),
    )
}
