// =============================================================================
// File: tentaflow-view/src/apps.rs
// Purpose: The first screen: a greeting and everything the person can open. With
//          a mouse a tile says what the place is for; under a finger there are
//          four pictures in a row, as on the phone itself.
// =============================================================================

use crate::data::Value;
use crate::frame::{count_says, Entry, Part};
use crate::locale::{plain, Locale};
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts;
use crate::run::{Control, Cx};

#[derive(Clone, Debug)]
pub enum AppsMsg {
    Search(String),
    /// The first that was found.
    First,
    Go(Str),
}

pub struct Apps {
    locale: Locale,
    logo: Str,
    /// What the person is greeted by.
    name: Str,
    parts: Vec<Part>,
    words: String,
}

impl Apps {
    pub fn new(logo: &str, name: &str, parts: Vec<Part>, locale: Locale) -> Apps {
        Apps { locale, logo: logo.into(), name: name.into(), parts, words: String::new() }
    }

    /// The applications are known, or are others now.
    pub fn fills(&mut self, parts: Vec<Part>) {
        self.parts = parts;
    }

    pub fn is_filled(&self) -> bool {
        !self.parts.is_empty()
    }

    /// Another language; the applications are named again with `fills`.
    pub fn speaks(&mut self, locale: Locale) {
        self.locale = locale;
    }

    fn found<'a>(&'a self, part: &'a Part) -> impl Iterator<Item = &'a Entry> {
        let words = plain(self.words.trim());
        part.entries.iter().filter(move |entry| words.is_empty() || plain(&entry.label).contains(&words) || plain(&entry.about).contains(&words))
    }

    fn tile(&self, entry: &Entry) -> Node<AppsMsg> {
        let node = Node::new(Kind::Button, "tv-app")
            .key(&*entry.id)
            .child(boxed("tv-app__picture").attr("data-family", entry.family.name()).child(icon(entry.icon)))
            .child(boxed("tv-app__words").child(text("tv-app__name", entry.label.clone())).child(text("tv-app__about", entry.off.clone().unwrap_or_else(|| entry.about.clone()))))
            .maybe((entry.count > 0).then(|| text("tv-count is-full", count_says(entry.count))));
        if entry.off.is_some() { node.attr("disabled", "") } else { node.sends(On::Press, AppsMsg::Go(entry.id.clone())) }
    }
}

impl Control for Apps {
    type Msg = AppsMsg;

    fn view(&self) -> Node<AppsMsg> {
        let t = |key| self.locale.t(key);
        let parts: Vec<Node<AppsMsg>> = self
            .parts
            .iter()
            .filter(|part| self.found(part).next().is_some())
            .map(|part| boxed("tv-apps__part").key(&*part.label).child(text("tv-apps__title", part.label.clone())).child(boxed("tv-apps__grid").all(self.found(part).map(|entry| self.tile(entry)))))
            .collect();
        let nothing = (parts.is_empty() && !self.words.trim().is_empty()).then(|| parts::nothing("search", self.locale.with("choose.none", &[self.words.trim()]).into(), "".into(), None));
        boxed("tv-apps")
            .child(
                boxed("tv-apps__hello")
                    .child(Node::new(Kind::Picture, "tv-apps__logo").attr("src", self.logo.clone()).attr("alt", ""))
                    .child(boxed("tv-apps__words").child(text("tv-apps__name", self.locale.with("apps.hello", &[&self.name]))).child(text("tv-apps__what", t("apps.what"))))
                    .child(
                        parts::Field::new(t("apps.search"), self.words.clone())
                            .hint(t("apps.search"))
                            .icon("search")
                            .shortcut("/")
                            .node(Some("apps-search"), |text| AppsMsg::Search(text.to_owned()), Some(AppsMsg::Search(String::new())))
                            .on(On::Key, |event| (event.text == "Enter").then_some(AppsMsg::First)),
                    ),
            )
            .all(parts)
            .maybe(nothing)
    }

    fn update(&mut self, message: AppsMsg, cx: &mut Cx<AppsMsg>) {
        match message {
            AppsMsg::Search(words) => self.words = words,
            AppsMsg::First => {
                let first = self.parts.iter().flat_map(|part| self.found(part)).find(|entry| entry.off.is_none()).map(|entry| entry.id.clone());
                if let Some(id) = first.filter(|_| !self.words.trim().is_empty()) {
                    self.update(AppsMsg::Go(id), cx);
                }
            }
            AppsMsg::Go(id) => {
                self.words.clear();
                cx.emit("go", vec![("id".into(), Value::Text(id))]);
            }
        }
    }
}
