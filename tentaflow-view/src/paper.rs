// =============================================================================
// File: tentaflow-view/src/paper.rs
// Purpose: A screen made of nothing but text, for the tests: it keeps the tree
//          the way a real surface would, so a mistake of `Live` shows up in it.
// =============================================================================

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Waker};

use crate::data::Value;
use crate::live::{Live, Surface};
use crate::node::{Event, Key, Kind, Node, On, Place, Str};
use crate::run::{Control, Cx, Effect};

#[derive(Default)]
pub struct Paper {
    nodes: HashMap<u32, Sheet>,
    root: Option<u32>,
    pub touched: usize,
}

struct Sheet {
    kind: Kind,
    class: String,
    text: String,
    attrs: BTreeMap<&'static str, String>,
    places: BTreeMap<&'static str, String>,
    children: Vec<u32>,
    parent: Option<u32>,
}

impl Paper {
    fn at(&mut self, id: u32) -> &mut Sheet {
        self.touched += 1;
        self.nodes.get_mut(&id).expect("a node that was created")
    }

    pub fn write(&self) -> String {
        let mut says = String::new();
        if let Some(root) = self.root {
            self.write_node(root, 0, &mut says);
        }
        says
    }

    fn write_node(&self, id: u32, deep: usize, says: &mut String) {
        let node = &self.nodes[&id];
        says.push_str(&format!("{}{:?} .{} {:?} {:?} {:?}\n", " ".repeat(deep), node.kind, node.class, node.text, node.attrs, node.places));
        for child in &node.children {
            self.write_node(*child, deep + 1, says);
        }
    }

    /// All that can be read in the node.
    pub fn words(&self, id: u32) -> String {
        let node = &self.nodes[&id];
        let inside = node.children.iter().map(|child| self.words(*child));
        std::iter::once(node.text.clone()).chain(inside).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ").replace('\u{a0}', " ")
    }

    /// Nodes with the class, from the top of the screen down.
    pub fn having(&self, class: &str) -> Vec<u32> {
        fn walk(paper: &Paper, id: u32, class: &str, found: &mut Vec<u32>) {
            if paper.has(id, class) {
                found.push(id);
            }
            for child in &paper.nodes[&id].children {
                walk(paper, *child, class, found);
            }
        }
        let mut found = Vec::new();
        if let Some(root) = self.root {
            walk(self, root, class, &mut found);
        }
        found
    }

    pub fn has(&self, id: u32, class: &str) -> bool {
        self.nodes[&id].class.split(' ').any(|own| own == class)
    }

    /// The node and everything in it.
    pub fn inside(&self, id: u32) -> Vec<u32> {
        let mut all = vec![id];
        let mut at = 0;
        while at < all.len() {
            all.extend(&self.nodes[&all[at]].children);
            at += 1;
        }
        all
    }

    pub fn attr(&self, id: u32, name: &str) -> &str {
        self.nodes[&id].attrs.get(name).map_or("", String::as_str)
    }

    pub fn has_attr(&self, id: u32, name: &str) -> bool {
        self.nodes[&id].attrs.contains_key(name)
    }

    pub fn words_of_place(&self, id: u32, slot: &str) -> &str {
        self.nodes[&id].places.get(slot).map_or("", String::as_str)
    }

    pub fn place(&self, id: u32, slot: &str) -> f64 {
        self.nodes[&id].places.get(slot).and_then(|place| place.parse().ok()).unwrap_or(0.0)
    }
}

impl Surface for Paper {
    fn create(&mut self, id: u32, kind: Kind) {
        let sheet = Sheet { kind, class: String::new(), text: String::new(), attrs: BTreeMap::new(), places: BTreeMap::new(), children: Vec::new(), parent: None };
        assert!(self.nodes.insert(id, sheet).is_none(), "the number {id} is in use");
        self.touched += 1;
    }
    fn text(&mut self, id: u32, text: &str) {
        self.at(id).text = text.to_owned();
    }
    fn class(&mut self, id: u32, class: &str) {
        self.at(id).class = class.to_owned();
    }
    fn attr(&mut self, id: u32, name: &'static str, value: Option<&str>) {
        match value {
            Some(value) => self.at(id).attrs.insert(name, value.to_owned()),
            None => self.at(id).attrs.remove(name),
        };
    }
    fn place(&mut self, id: u32, place: &Place) {
        let value = match place {
            Place::X(n) | Place::Y(n) | Place::W(n) | Place::H(n) | Place::Scale(n) => n.to_string(),
            Place::Var(_, value) => value.clone(),
            Place::Slide { by, .. } => by.to_string(),
            Place::Grow { from, to, .. } => format!("{from} {to}"),
            Place::Over(key) => format!("{key:?}"),
            Place::Shape { path, .. } => path.clone(),
            Place::Scene(own) => format!("{own:?}"),
        };
        self.at(id).places.insert(place.slot(), value);
    }
    fn unplace(&mut self, id: u32, slot: &'static str) {
        self.at(id).places.remove(slot);
    }
    fn listen(&mut self, _id: u32, _on: On) {}
    fn insert(&mut self, parent: Option<u32>, id: u32, before: Option<u32>) {
        let Some(parent) = parent else {
            self.root = Some(id);
            return;
        };
        if let Some(old) = self.at(id).parent.replace(parent) {
            self.at(old).children.retain(|child| *child != id);
        }
        let children = &mut self.at(parent).children;
        let at = before.map_or(children.len(), |before| children.iter().position(|child| *child == before).expect("a brother to stand before"));
        children.insert(at, id);
    }
    fn remove(&mut self, id: u32, _leave_ms: u16) {
        match self.at(id).parent {
            Some(parent) => self.at(parent).children.retain(|child| *child != id),
            None => self.root = None,
        }
    }
    fn free(&mut self, id: u32) {
        assert!(self.nodes.remove(&id).is_some(), "the number {id} is free already");
    }
}

thread_local! {
    static ANEW: Cell<bool> = const { Cell::new(false) };
}

/// Nothing is taken from what was seen before.
pub(crate) fn is_anew() -> bool {
    ANEW.get()
}

/// The screen as it is when all of it is made from nothing.
fn clean<M: 'static>(tree: impl FnOnce() -> Node<M>) -> Paper {
    let mut paper = Paper::default();
    ANEW.set(true);
    let tree = tree();
    ANEW.set(false);
    Live::default().show(tree, &mut paper);
    paper
}

/// A control with a person in front of it.
pub struct Desk<C: Control> {
    pub control: C,
    pub live: Live<C::Msg>,
    pub paper: Paper,
    /// What waits for its time.
    pub later: Vec<C::Msg>,
    pub told: Vec<&'static str>,
    /// The words and numbers that were told with it.
    pub given: Vec<(&'static str, String)>,
    pub copied: Vec<String>,
    /// Files that were given to keep: the name and the text.
    pub saved: Vec<(String, String)>,
    /// News nobody around gathered.
    pub news: Vec<Str>,
    pub forgotten: Vec<u32>,
    /// Where the keyboard was put last.
    pub keyboard: Option<Key>,
    /// Work that goes on, and what it said.
    works: Vec<Pin<Box<dyn Future<Output = ()>>>>,
    said: Rc<RefCell<VecDeque<C::Msg>>>,
}

impl<C: Control> Desk<C> {
    pub fn new(control: C) -> Desk<C> {
        let mut desk = Desk { control, live: Live::default(), paper: Paper::default(), later: Vec::new(), told: Vec::new(), given: Vec::new(), copied: Vec::new(), saved: Vec::new(), news: Vec::new(), forgotten: Vec::new(), keyboard: None, works: Vec::new(), said: Rc::default() };
        desk.draw();
        desk
    }

    /// Shows the control, and checks that what was changed step by step is the
    /// same as what is drawn from nothing.
    fn draw(&mut self) {
        self.live.show(self.control.view(), &mut self.paper);
        assert_eq!(self.paper.write(), clean(|| self.control.view()).write());
    }

    pub fn send(&mut self, message: C::Msg) {
        self.does(|control, cx| control.update(message, cx));
    }

    /// The owner says something to the control that is no message of its own.
    pub fn does(&mut self, does: impl FnOnce(&mut C, &mut Cx<C::Msg>)) {
        let mut cx = Cx::default();
        does(&mut self.control, &mut cx);
        if !cx.draw {
            assert_eq!(self.paper.write(), clean(|| self.control.view()).write(), "it changed and did not ask to be drawn");
        }
        self.draw();
        for effect in cx.effects {
            match effect {
                Effect::After { message, .. } => self.later.push(message),
                Effect::Emit { name, data } => {
                    let said = |value: &Value| match value {
                        Value::Text(own) => own.to_string(),
                        Value::Number(own) => own.to_string(),
                        Value::Many(all) => all.join(","),
                        _ => String::new(),
                    };
                    self.told.push(name);
                    self.given.push((name, data.iter().map(|(_, value)| said(value)).collect::<Vec<_>>().join("x")));
                }
                Effect::Copy(text) => self.copied.push(text),
                Effect::Save { name, text } => self.saved.push((name, text)),
                Effect::Clip { text, marks, .. } => self.copied.push(if marks.is_empty() { text } else { marks }),
                Effect::Focus { key, .. } => self.keyboard = Some(key),
                Effect::Say(say) => self.news.push(say.title),
                Effect::Forget(ticket) => self.forgotten.push(ticket),
                Effect::Work(work) => {
                    let said = self.said.clone();
                    self.works.push(Box::pin(work.begin(move |message| said.borrow_mut().push_back(message))));
                }
                Effect::Scroll { .. } | Effect::Reveal(_) | Effect::Begin { .. } | Effect::Choose(_) => {}
            }
        }
    }

    /// The owner does something with the control itself.
    pub fn change(&mut self, does: impl FnOnce(&mut C)) {
        does(&mut self.control);
        self.draw();
    }

    /// Lets the work go as far as it can now, and what it said come.
    pub fn settle(&mut self) {
        loop {
            let mut works = std::mem::take(&mut self.works);
            works.retain_mut(|work| work.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
            self.works.append(&mut works);
            let said: Vec<C::Msg> = self.said.borrow_mut().drain(..).collect();
            if said.is_empty() {
                return;
            }
            for message in said {
                self.send(message);
            }
        }
    }

    /// Pieces of work that are not over.
    pub fn works(&self) -> usize {
        self.works.len()
    }

    /// Lets the waiting messages come, as they would after a while.
    pub fn wait(&mut self) {
        for message in std::mem::take(&mut self.later) {
            self.send(message);
        }
    }

    pub fn event(&mut self, id: u32, on: On, event: Event) -> bool {
        match self.live.answer(id, on, event) {
            Some(message) => {
                self.send(message);
                true
            }
            None => false,
        }
    }

    pub fn press(&mut self, id: u32) {
        assert!(self.event(id, On::Press, Event::default()), "nobody answers a press on {}", self.paper.words(id));
    }

    pub fn type_in(&mut self, id: u32, text: &str) {
        assert!(self.event(id, On::Input, Event { text: text.to_owned(), ..Event::default() }));
    }

    pub fn key(&mut self, name: &str) -> bool {
        self.on_rows(Event { text: name.to_owned(), ..Event::default() })
    }

    /// The key held with Ctrl, or Command on a Mac.
    pub fn command(&mut self, name: &str) -> bool {
        self.on_rows(Event { text: name.to_owned(), command: true, ..Event::default() })
    }

    fn on_rows(&mut self, event: Event) -> bool {
        let rows = self.live.find(&Key::from("rows")).expect("the rows");
        self.event(rows, On::Key, event)
    }

    pub fn words(&self, class: &str) -> Vec<String> {
        self.paper.having(class).into_iter().map(|id| self.paper.words(id)).collect()
    }

    /// The first node with the class that says `words`.
    pub fn says(&self, class: &str, words: &str) -> u32 {
        let all = self.paper.having(class);
        *all.iter().find(|id| self.paper.words(**id).contains(words)).unwrap_or_else(|| panic!("no .{class} says {words}: {:?}", self.words(class)))
    }
}

/// Draws trees one after another; the one on the paper is always the last.
pub fn redraws<M: 'static>(trees: impl IntoIterator<Item = impl Fn() -> Node<M>>) -> usize {
    let (mut live, mut paper) = (Live::default(), Paper::default());
    for tree in trees {
        live.show(tree(), &mut paper);
        let clean = clean(tree);
        assert_eq!(paper.write(), clean.write());
        assert_eq!(paper.nodes.len(), clean.nodes.len(), "something was left behind");
    }
    paper.touched
}
