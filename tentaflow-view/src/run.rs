// =============================================================================
// File: tentaflow-view/src/run.rs
// Purpose: What a control is, and what it may ask of the place it lives in.
// =============================================================================

use crate::data::Value;
use crate::node::{Key, Node, Str};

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
    /// Tells the owner of the control that something happened.
    Emit { name: &'static str, data: Vec<(Str, Value)> },
    /// The message comes back after this time.
    After { ms: u32, message: M },
    Copy(String),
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

    pub fn emit(&mut self, name: &'static str, data: Vec<(Str, Value)>) {
        self.effects.push(Effect::Emit { name, data });
    }

    pub fn after(&mut self, ms: u32, message: M) {
        self.effects.push(Effect::After { ms, message });
    }
}
