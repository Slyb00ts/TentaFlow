// =============================================================================
// File: tentaflow-view/src/node.rs
// Purpose: The tree a control returns from `view`: what the thing is (`Kind`),
//          how it looks (a class of the one stylesheet), where it stands
//          (`Place`) and which messages it answers with (`On`).
// =============================================================================

use std::any::TypeId;
use std::borrow::Cow;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use crate::data::Taken;
use crate::scene::Shown;
use crate::writer::Block;

/// Text shared by the data, the control and the tree without being copied.
pub type Str = Rc<str>;

/// What keeps a node the same node between two views of its parent.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Name(Str),
    At(u64),
}

impl From<&str> for Key {
    fn from(name: &str) -> Self {
        Key::Name(name.into())
    }
}
impl From<Str> for Key {
    fn from(name: Str) -> Self {
        Key::Name(name)
    }
}
impl From<String> for Key {
    fn from(name: String) -> Self {
        Key::Name(name.into())
    }
}
impl From<u64> for Key {
    fn from(at: u64) -> Self {
        Key::At(at)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A container; everything that is not one of the others. With the attribute
    /// `follows` = `end` its end stays in sight while it grows, unless the person
    /// went up; it then has one child, a frame, with the thing that grows in it.
    /// With the attribute `settles` any node is seen to go to its new place when
    /// the tree changes, also when it is another node with the same name there.
    Box,
    /// A run of text inside a line.
    Text,
    Button,
    /// A field of one line.
    Field,
    /// A field of many lines.
    Area,
    /// A picture of the icon set, by name.
    Icon(&'static str),
    /// A picture from an address (attribute `src`).
    Picture,
    /// Words that open an address (attribute `href`) beside the program.
    Link,
    /// A field for shapes, as large as the stylesheet makes it; one unit is one
    /// pixel, unless the attribute `viewBox` says otherwise.
    Drawing,
    /// One shape of a drawing (`Place::Shape`).
    Path,
    /// A place where something moves all the time (`Place::Scene`).
    Scene,
    /// Lies above everything, next to the node its `anchor` attribute names.
    /// On a phone it is a sheet that comes from the bottom.
    Overlay,
    /// Lies above everything, overlays too, and takes nothing from them: neither
    /// the keyboard nor a press beside it.
    Float,
    /// Filled by the owner of the control (attribute `slot` says with what).
    Host,
    /// A text a person writes in, made of any nodes. The nodes with the attribute
    /// `line` are its lines, counted from the top; nothing in them changes by
    /// itself, everything a hand does is told (`On::Write`). The attribute `marks`
    /// says where the cursor is: `line:letter,line:letter`, the second one moves.
    Writing,
    /// The end of a line inside of a written one.
    Break,
    /// Fields that are sent together (`On::Send`): with Enter in one of them, or
    /// with the button that has the attribute `type` = `submit`. The keeper of
    /// passwords of a browser knows a sign-in by it.
    Form,
}

/// Geometry worked out by the control; the look stays in the stylesheet.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    X(f64),
    Y(f64),
    W(f64),
    H(f64),
    /// Drawn that many times larger, around the point it lies at.
    Scale(f64),
    /// A named value the stylesheet reads, e.g. the template of the columns.
    Var(&'static str, String),
    /// It is seen to come from `by` pixels lower to where it stands. A new `nth`
    /// begins a new way; the ways that are not over yet add up, so what turns
    /// back halfway does not jump.
    Slide { by: f64, nth: u32 },
    /// Its height is seen to change from one to the other.
    Grow { from: f64, to: f64, nth: u32 },
    /// Lies exactly on another child of its parent, and is seen to go to the
    /// next one when the key changes: the line under a tab.
    Over(Key),
    /// The outline of a `Path`, written as in SVG. When it changes and is to be
    /// `seen`, the old one goes to the new one, if both have the same points.
    Shape { path: String, seen: bool },
    /// What is painted in a `Scene`, anew for every frame.
    Scene(Shown),
}

impl Place {
    /// Two places of one slot replace each other.
    pub fn slot(&self) -> &'static str {
        match self {
            Place::X(_) => "x",
            Place::Y(_) => "y",
            Place::W(_) => "w",
            Place::H(_) => "h",
            Place::Scale(_) => "scale",
            Place::Var(name, _) => name,
            Place::Slide { .. } => "slide",
            Place::Grow { .. } => "grow",
            Place::Over(_) => "over",
            Place::Shape { .. } => "shape",
            Place::Scene(_) => "scene",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum On {
    Press,
    Double,
    /// The other button, or a long touch.
    Menu,
    Key,
    Input,
    Focus,
    Blur,
    /// Press, move, let go; the surface keeps the pointer for the node. With the
    /// attribute `lifts` the node is carried away from its place: a finger has to
    /// rest on it first, so it can still scroll what is under it, the nodes it is
    /// carried over are told (`Over`), and what scrolls goes on by itself when it
    /// is held at the edge.
    Drag,
    /// Something is carried over the node (`Move`), and no longer over any node
    /// that listens for this (`Cancel`). `nth` says between which of its children.
    /// Nobody is told when it is let go: whoever carries it knows.
    Over,
    Scroll,
    /// The node got a size, at first and after every change of it.
    Resize,
    /// A press outside an overlay, or Escape in it.
    Dismiss,
    /// The pointer came over the node (`Start`) or left it (`Cancel`).
    Hover,
    /// The key named in the attribute `aria-keyshortcuts` of the node went down
    /// (`Start`) and up (`End`), wherever the keyboard is, unless something is
    /// written there. Where a node listens for a press such a key presses it, and
    /// a field gets the keyboard.
    Held,
    /// The pointer moves over the node, or a finger lies on it (`Move`), and goes
    /// away from it (`Cancel`).
    Move,
    /// What the node shows is to be larger or smaller (`grow` times, around
    /// `in_x, in_y`) and to go by `dx, dy`: two fingers do both, a wheel goes
    /// both ways, and with Ctrl or Command it grows. With the attribute `wheel`
    /// of `page` a wheel alone is left to the page around.
    Zoom,
    /// The node takes files. A press on it opens the window of the system to
    /// choose them; what was chosen or dropped comes in `files` (`End`). Files
    /// held over it are told too (`Start`, `Cancel`). What may be chosen stands
    /// in the attributes `accept`, `many` and `folder`.
    Files,
    /// Something is written, or the cursor went somewhere else (`write`).
    Write,
    /// What stands in a `Form` is ready.
    Send,
}

/// A place between two letters of a `Writing`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Caret {
    pub line: usize,
    /// Letters before it.
    pub at: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Does {
    /// The cursor is at `to`; what is between it and `from` is marked. `Move`
    /// while the pointer still marks.
    #[default]
    Go,
    /// `text` comes in the place of what is between.
    Type,
    /// The line says `text` now, and the cursor is at `to`.
    Line,
    /// A new line, or one inside of the same.
    Break,
    Newline,
    Erase,
    /// Nothing is marked, and there is no letter on that side.
    Back,
    Ahead,
    /// `text` is the look: `bold`, `italic`, `underline`, `strike`.
    Look,
    /// `text` as it is, `blocks` when it came with a structure.
    Paste,
    Copy,
    Cut,
    Undo,
    Redo,
}

#[derive(Clone, Debug, Default)]
pub struct Written {
    pub does: Does,
    pub from: Caret,
    pub to: Caret,
    pub text: String,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Start,
    Move,
    End,
    /// The pointer was taken away; what was dragged goes back.
    Cancel,
}

/// One event, whatever it came from. A field that means nothing for the event is
/// zero or empty.
#[derive(Clone, Debug, Default)]
pub struct Event {
    /// The text of a field, or the name of a pressed key.
    pub text: String,
    pub shift: bool,
    /// Ctrl, or Command on a Mac.
    pub command: bool,
    /// Ctrl itself, on a Mac too.
    pub control: bool,
    pub alt: bool,
    pub touch: bool,
    /// It happened to the node that listens, not to something inside it.
    pub own: bool,
    pub phase: Phase,
    /// Pointer on the screen; for `Scroll` how far the node is scrolled, and in
    /// `dy` how much of it is still below.
    pub x: f64,
    pub y: f64,
    /// Pointer from the left and the top edge of the node.
    pub in_x: f64,
    pub in_y: f64,
    /// Way of the pointer since the press.
    pub dx: f64,
    pub dy: f64,
    /// For `Zoom`: 1 when nothing changes.
    pub grow: f64,
    /// Size of the node.
    pub width: f64,
    pub height: f64,
    /// For `Over`: how many of the children the pointer has passed, without the
    /// ones hidden from a reader (`aria-hidden`).
    pub nth: usize,
    pub files: Vec<Taken>,
    pub write: Option<Written>,
}

/// Attributes that name another node, or this one for another.
const NAMES: [&str; 6] = ["anchor", "id", "settles", "aria-activedescendant", "aria-controls", "aria-labelledby"];

pub type Handler<M> = Rc<dyn Fn(&Event) -> Option<M>>;

/// Children that do not have to be looked at again: with the same mark they are
/// the ones that are on the screen, and nobody makes them.
pub(crate) struct Still<M> {
    /// Where they are kept, and what happened to them on the way: names put before
    /// theirs, messages wrapped.
    pub(crate) mark: (usize, u64),
    make: Rc<dyn Fn() -> Vec<Node<M>>>,
}

fn told_by(what: impl Hash) -> u64 {
    let mut own = DefaultHasher::new();
    what.hash(&mut own);
    own.finish()
}

impl<M> Clone for Still<M> {
    fn clone(&self) -> Self {
        Still { mark: self.mark, make: self.make.clone() }
    }
}

impl<M: 'static> Still<M> {
    pub(crate) fn children(&self) -> Vec<Node<M>> {
        (self.make)()
    }

    fn then<T>(self, what: impl Hash, does: impl Fn(Node<M>) -> Node<T> + 'static) -> Still<T> {
        Still { mark: (self.mark.0, told_by((self.mark.1, what))), make: Rc::new(move || (self.make)().into_iter().map(&does).collect()) }
    }
}

/// The last look of something. It is given again until somebody touches the thing
/// or wants to see it `with` something else.
pub struct Look<M, W = ()>(RefCell<Option<(W, Node<M>)>>);

impl<M: 'static, W: PartialEq> Look<M, W> {
    pub fn of(&self, with: W, view: impl FnOnce() -> Node<M>) -> Node<M> {
        #[cfg(any(test, feature = "paper"))]
        if crate::paper::is_anew() {
            return view();
        }
        if let Some((_, node)) = self.0.borrow().as_ref().filter(|(own, _)| *own == with) {
            return node.clone();
        }
        let node = view();
        *self.0.borrow_mut() = Some((with, node.clone()));
        node
    }

    pub fn touch(&mut self) {
        *self.0.get_mut() = None;
    }
}

impl<M, W> Default for Look<M, W> {
    fn default() -> Self {
        Look(RefCell::new(None))
    }
}

/// A copy is another thing, and nobody looked at it yet.
impl<M, W> Clone for Look<M, W> {
    fn clone(&self) -> Self {
        Look::default()
    }
}

impl<M, W> std::fmt::Debug for Look<M, W> {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        to.write_str("Look")
    }
}

pub struct Node<M> {
    pub kind: Kind,
    pub key: Option<Key>,
    pub class: Cow<'static, str>,
    pub text: Option<Str>,
    pub attrs: Vec<(&'static str, Str)>,
    pub places: Vec<Place>,
    pub on: Vec<(On, Handler<M>)>,
    pub children: Vec<Node<M>>,
    /// They stand here instead of `children`, never beside them.
    pub(crate) still: Option<Still<M>>,
    /// How long the node stays to fade away after it left the tree.
    pub leave_ms: u16,
}

impl<M> Clone for Node<M> {
    fn clone(&self) -> Self {
        Node {
            kind: self.kind,
            key: self.key.clone(),
            class: self.class.clone(),
            text: self.text.clone(),
            attrs: self.attrs.clone(),
            places: self.places.clone(),
            on: self.on.clone(),
            children: self.children.clone(),
            still: self.still.clone(),
            leave_ms: self.leave_ms,
        }
    }
}

impl<M: 'static> Node<M> {
    pub fn new(kind: Kind, class: impl Into<Cow<'static, str>>) -> Self {
        Node {
            kind,
            key: None,
            class: class.into(),
            text: None,
            attrs: Vec::new(),
            places: Vec::new(),
            on: Vec::new(),
            children: Vec::new(),
            still: None,
            leave_ms: 0,
        }
    }

    /// For something that is seen again without being touched: what is inside is
    /// made and compared with the screen only once, see [`Look`].
    pub fn still(mut self) -> Self {
        if !self.children.is_empty() {
            let own = Rc::new(std::mem::take(&mut self.children));
            self.still = Some(Still { mark: (Rc::as_ptr(&own) as usize, 0), make: Rc::new(move || own.to_vec()) });
        }
        self
    }

    /// The same for each child on its own, where more will be put beside them.
    pub fn each_still(mut self) -> Self {
        self.children = self.children.into_iter().map(Node::still).collect();
        self
    }

    /// The children themselves, also of what is `still`.
    pub fn whole(mut self) -> Self {
        if let Some(still) = self.still.take() {
            self.children = still.children();
        }
        self
    }

    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    pub fn says(mut self, text: impl Into<Str>) -> Self {
        self.text = Some(text.into());
        self
    }

    pub fn with_class(mut self, class: impl Into<Cow<'static, str>>) -> Self {
        self.class = class.into();
        self
    }

    /// The last word of one name counts.
    pub fn attr(mut self, name: &'static str, value: impl Into<Str>) -> Self {
        self.attrs.retain(|(own, _)| *own != name);
        self.attrs.push((name, value.into()));
        self
    }

    /// An attribute that is there only when `when` holds.
    pub fn attr_if(self, when: bool, name: &'static str, value: impl Into<Str>) -> Self {
        if when {
            self.attr(name, value)
        } else {
            self
        }
    }

    pub fn place(mut self, place: Place) -> Self {
        self.places.push(place);
        self
    }

    /// `None` from the handler lets the event go on to the parent.
    pub fn on(mut self, on: On, handler: impl Fn(&Event) -> Option<M> + 'static) -> Self {
        self.on.push((on, Rc::new(handler)));
        self
    }

    /// The common case: always the same message.
    pub fn sends(self, on: On, message: M) -> Self
    where
        M: Clone,
    {
        self.on(on, move |_| Some(message.clone()))
    }

    pub fn child(self, child: Node<M>) -> Self {
        self.all([child])
    }

    pub fn maybe(self, child: Option<Node<M>>) -> Self {
        match child {
            Some(child) => self.child(child),
            None => self,
        }
    }

    pub fn all(mut self, children: impl IntoIterator<Item = Node<M>>) -> Self {
        self = self.whole();
        self.children.extend(children);
        self
    }

    pub fn leaves(mut self, ms: u16) -> Self {
        self.leave_ms = ms;
        self
    }

    /// Puts `name` before everything in the tree that is looked for by name, so
    /// two controls of one kind can live in one tree.
    pub fn named(self, name: &str) -> Self {
        self.name_all(&name.into())
    }

    fn name_all(mut self, name: &Rc<str>) -> Self {
        if let Some(Key::Name(own)) = &self.key {
            self.key = Some(Key::Name(format!("{name}/{own}").into()));
        }
        for (attr, value) in &mut self.attrs {
            if NAMES.contains(attr) && !value.is_empty() {
                *value = format!("{name}/{value}").into();
            }
        }
        for place in &mut self.places {
            if let Place::Over(Key::Name(own)) = place {
                *own = format!("{name}/{own}").into();
            }
        }
        self.children = self.children.into_iter().map(|child| child.name_all(name)).collect();
        self.still = self.still.map(|still| {
            let own = name.clone();
            still.then(name, move |child| child.name_all(&own))
        });
        self
    }

    /// Puts a control into another one: its messages are wrapped on the way out.
    pub fn map<T: 'static, W: Fn(M) -> T + 'static>(self, wrap: W) -> Node<T> {
        // What a wrap holds may be something else the next time, and then the same
        // children say something else. One that holds nothing is told by its type.
        let same = (size_of::<W>() == 0).then(|| told_by(TypeId::of::<W>()));
        self.map_with(&(Rc::new(wrap) as Rc<dyn Fn(M) -> T>), same)
    }

    /// The same for a wrap that holds `what` and nothing else: what is `still` stays
    /// so as long as that is the same.
    pub fn map_for<T: 'static, W: Fn(M) -> T + 'static>(self, what: impl Hash, wrap: W) -> Node<T> {
        self.map_with(&(Rc::new(wrap) as Rc<dyn Fn(M) -> T>), Some(told_by((TypeId::of::<W>(), what))))
    }

    fn map_with<T: 'static>(mut self, wrap: &Rc<dyn Fn(M) -> T>, same: Option<u64>) -> Node<T> {
        if same.is_none() {
            self = self.whole();
        }
        Node {
            kind: self.kind,
            key: self.key,
            class: self.class,
            text: self.text,
            attrs: self.attrs,
            places: self.places,
            on: self
                .on
                .into_iter()
                .map(|(on, handler)| {
                    let wrap = wrap.clone();
                    let wrapped: Handler<T> = Rc::new(move |event| handler(event).map(|m| wrap(m)));
                    (on, wrapped)
                })
                .collect(),
            children: self.children.into_iter().map(|child| child.map_with(wrap, same)).collect(),
            still: self.still.map(|still| {
                let wrap = wrap.clone();
                still.then(same, move |child| child.map_with(&wrap, same))
            }),
            leave_ms: self.leave_ms,
        }
    }
}

pub fn boxed<M: 'static>(class: impl Into<Cow<'static, str>>) -> Node<M> {
    Node::new(Kind::Box, class)
}

pub fn text<M: 'static>(class: impl Into<Cow<'static, str>>, says: impl Into<Str>) -> Node<M> {
    Node::new(Kind::Text, class).says(says)
}

pub fn icon<M: 'static>(name: &'static str) -> Node<M> {
    Node::new(Kind::Icon(name), "tv-icon")
}
