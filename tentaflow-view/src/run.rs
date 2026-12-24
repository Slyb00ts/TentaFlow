// =============================================================================
// File: tentaflow-view/src/run.rs
// Purpose: What a control is, and what it may ask of the place it lives in.
// =============================================================================

use crate::data::Value;
use crate::node::{Key, Node, Str};
use crate::toasts::Say;

pub trait Control {
    type Msg: 'static;

    fn view(&self) -> Node<Self::Msg>;
    fn update(&mut self, message: Self::Msg, cx: &mut Cx<Self::Msg>);
}

pub enum Effect<M> {
    /// Puts the keyboard into the node with this key; `select` marks its text.
    Focus { key: Key, select: bool },
    /// Moves what the node shows. `None` leaves that direction alone.
    Scroll { key: Key, x: Option<f64>, y: Option<f64> },
    /// Brings the node into sight, if some of it is not.
    Reveal(Key),
    /// What scrolls begins with this one now.
    Begin { list: Key, with: Key },
    /// Tells the owner of the control that something happened.
    Emit { name: &'static str, data: Vec<(Str, Value)> },
    /// The message comes back after this time.
    After { ms: u32, message: M },
    Copy(String),
    /// What was marked, for the clipboard: as it is, for other programs, and with
    /// all of its structure for this one.
    Clip { text: String, html: String, marks: String },
    /// Short news for the person, wherever the place around shows it.
    Say(Say<M>),
    /// Nobody will ask for the file with this ticket again.
    Forget(u32),
    /// Opens the window for files of the node with this key (`On::Files`).
    Choose(Key),
}

/// A control that lives inside another one, under a name of its own.
#[derive(Clone)]
pub struct Nested<C> {
    pub control: C,
    pub(crate) name: &'static str,
}

/// What a control told its owner: the name and the data.
pub type Told = (&'static str, Vec<(Str, Value)>);

impl<C: Control> Nested<C> {
    pub fn new(name: &'static str, control: C) -> Nested<C> {
        Nested { control, name }
    }

    pub fn view<M: 'static>(&self, wrap: impl Fn(C::Msg) -> M + 'static) -> Node<M> {
        self.control.view().named(self.name).map(wrap)
    }

    /// What the control tells comes back here: its owner is the control around it.
    pub fn update<M>(&mut self, message: C::Msg, cx: &mut Cx<M>, wrap: impl Fn(C::Msg) -> M) -> Vec<Told> {
        let mut told = Vec::new();
        let before = cx.effects.len();
        cx.inside(wrap, |cx| self.control.update(message, cx));
        for effect in cx.effects.split_off(before) {
            let named = |key| match key {
                Key::Name(own) => Key::Name(format!("{}/{own}", self.name).into()),
                at => at,
            };
            cx.effects.push(match effect {
                Effect::Focus { key, select } => Effect::Focus { key: named(key), select },
                Effect::Scroll { key, x, y } => Effect::Scroll { key: named(key), x, y },
                Effect::Reveal(key) => Effect::Reveal(named(key)),
                Effect::Choose(key) => Effect::Choose(named(key)),
                Effect::Begin { list, with } => Effect::Begin { list: named(list), with: named(with) },
                Effect::Emit { name, data } => {
                    told.push((name, data));
                    continue;
                }
                other => other,
            });
        }
        told
    }
}

/// Collects what an `update` asks for; the surface carries it out after drawing.
pub struct Cx<M> {
    pub effects: Vec<Effect<M>>,
    /// Set to false by an update that changed nothing a person can see.
    pub draw: bool,
}

impl<M> Default for Cx<M> {
    fn default() -> Self {
        Cx {
            effects: Vec::new(),
            draw: true,
        }
    }
}

impl<M> Cx<M> {
    pub fn focus(&mut self, key: impl Into<Key>) {
        self.effects.push(Effect::Focus {
            key: key.into(),
            select: false,
        });
    }

    /// Runs an update of a control that lives inside this one; what it asks for
    /// is asked for here, its messages wrapped.
    pub fn inside<I>(&mut self, wrap: impl Fn(I) -> M, update: impl FnOnce(&mut Cx<I>)) {
        let mut inner = Cx::default();
        update(&mut inner);
        self.effects.extend(inner.effects.into_iter().map(|effect| match effect {
            Effect::Focus { key, select } => Effect::Focus { key, select },
            Effect::Scroll { key, x, y } => Effect::Scroll { key, x, y },
            Effect::Reveal(key) => Effect::Reveal(key),
            Effect::Choose(key) => Effect::Choose(key),
            Effect::Begin { list, with } => Effect::Begin { list, with },
            Effect::Emit { name, data } => Effect::Emit { name, data },
            Effect::After { ms, message } => Effect::After { ms, message: wrap(message) },
            Effect::Copy(text) => Effect::Copy(text),
            Effect::Clip { text, html, marks } => Effect::Clip { text, html, marks },
            Effect::Say(say) => Effect::Say(say.map(&wrap)),
            Effect::Forget(ticket) => Effect::Forget(ticket),
        }));
        self.draw = inner.draw;
    }

    pub fn emit(&mut self, name: &'static str, data: Vec<(Str, Value)>) {
        self.effects.push(Effect::Emit { name, data });
    }

    pub fn say(&mut self, say: Say<M>) {
        self.effects.push(Effect::Say(say));
    }

    pub fn after(&mut self, ms: u32, message: M) {
        self.effects.push(Effect::After { ms, message });
    }
}
