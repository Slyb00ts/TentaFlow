// =============================================================================
// File: tentaflow-view/src/parts.rs
// Purpose: The small controls every bigger one is built from: buttons, fields,
//          marks, menu rows. A function here is the only place that knows how
//          such a thing is made.
// =============================================================================

use std::borrow::Cow;

use crate::data::Tone;
use crate::node::{boxed, icon, text, Kind, Node, On, Str};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    /// One of a screen: what a person came here for.
    Main,
    Plain,
    /// Without a frame until the pointer is on it.
    Quiet,
    Danger,
}

pub struct Button {
    pub label: Str,
    pub icon: Option<&'static str>,
    pub weight: Weight,
    /// The label is only read out.
    pub bare: bool,
    pub on: bool,
    pub off: bool,
    pub small: bool,
}

impl Button {
    pub fn new(label: impl Into<Str>) -> Button {
        Button { label: label.into(), icon: None, weight: Weight::Plain, bare: false, on: false, off: false, small: false }
    }

    pub fn icon(mut self, icon: &'static str) -> Button {
        self.icon = Some(icon);
        self
    }

    pub fn weight(mut self, weight: Weight) -> Button {
        self.weight = weight;
        self
    }

    pub fn bare(mut self) -> Button {
        self.bare = true;
        self
    }

    pub fn small(mut self) -> Button {
        self.small = true;
        self
    }

    /// Pressed in, for a button that turns something on.
    pub fn on(mut self, on: bool) -> Button {
        self.on = on;
        self
    }

    pub fn off(mut self, off: bool) -> Button {
        self.off = off;
        self
    }

    pub fn sends<M: Clone + 'static>(self, message: M) -> Node<M> {
        self.node(move || message.clone())
    }

    pub fn node<M: 'static>(self, message: impl Fn() -> M + 'static) -> Node<M> {
        let class = format!(
            "tv-btn tv-btn--{}{}{}{}",
            match self.weight {
                Weight::Main => "main",
                Weight::Plain => "plain",
                Weight::Quiet => "quiet",
                Weight::Danger => "danger",
            },
            if self.bare { " is-bare" } else { "" },
            if self.small { " is-small" } else { "" },
            if self.on { " is-on" } else { "" },
        );
        let node = Node::new(Kind::Button, class)
            .maybe(self.icon.map(icon))
            .attr_if(self.bare, "aria-label", self.label.clone())
            .attr_if(self.bare, "title", self.label.clone())
            .attr_if(self.off, "disabled", "");
        let node = if self.bare { node } else { node.child(text("tv-btn__label", self.label)) };
        if self.off {
            node
        } else {
            node.on(On::Press, move |_| Some(message()))
        }
    }
}

/// The box of a choice. `half`: some of what it stands for is chosen.
pub fn check<M: 'static>(on: bool, half: bool, label: impl Into<Str>) -> Node<M> {
    boxed(if half { "tv-check is-half" } else if on { "tv-check is-on" } else { "tv-check" })
        .attr("role", "checkbox")
        .attr("aria-checked", if half { "mixed" } else if on { "true" } else { "false" })
        .attr("aria-label", label)
        .child(icon(if half { "minus" } else { "check" }))
}

pub fn switch<M: 'static>(on: bool, label: impl Into<Str>) -> Node<M> {
    boxed(if on { "tv-switch is-on" } else { "tv-switch" })
        .attr("role", "switch")
        .attr("aria-checked", if on { "true" } else { "false" })
        .attr("aria-label", label)
        .child(boxed("tv-switch__knob"))
}

/// State of a thing: a dot and quiet words.
pub fn state<M: 'static>(tone: Tone, says: Str) -> Node<M> {
    boxed("tv-state").attr("data-tone", tone.name()).child(boxed("tv-dot")).child(text("", says))
}

/// Kind of a thing: a square of its colour.
pub fn mark<M: 'static>(tone: Tone, says: Str) -> Node<M> {
    boxed("tv-mark").attr("data-tone", tone.name()).child(boxed("tv-square")).child(text("", says))
}

pub fn tag<M: 'static>(tone: Tone, says: Str) -> Node<M> {
    text("tv-tag", says).attr("data-tone", tone.name())
}

/// First letters on a colour that belongs to the name.
pub fn face<M: 'static>(name: &str) -> Node<M> {
    let mut letters: Vec<char> = name
        .split_whitespace()
        .filter(|word| word.chars().next().is_some_and(char::is_uppercase))
        .filter_map(|word| word.chars().next())
        .collect();
    if letters.len() > 2 {
        letters = vec![letters[0], letters[letters.len() - 1]];
    }
    let hue = name.bytes().fold(7u32, |sum, byte| sum.wrapping_mul(31).wrapping_add(u32::from(byte))) % 5 + 1;
    text("tv-face", letters.into_iter().collect::<String>()).attr("data-tone", format!("data-{hue}")).attr("aria-hidden", "true")
}

/// The picture of a thing on a tile of its colour.
pub fn tile<M: 'static>(name: &'static str, tone: Tone, class: &'static str) -> Node<M> {
    boxed(Cow::from(format!("tv-tile {class}"))).attr("data-tone", tone.name()).attr("aria-hidden", "true").child(icon(name))
}

/// One line of a menu.
pub fn item<M: 'static>(glyph: Option<&'static str>, label: impl Into<Str>, class: &'static str) -> Node<M> {
    Node::new(Kind::Button, Cow::from(format!("tv-item {class}")))
        .attr("role", "menuitem")
        .maybe(glyph.map(icon))
        .child(text("tv-item__label", label))
}

pub fn spinner<M: 'static>() -> Node<M> {
    boxed("tv-spin").attr("aria-hidden", "true")
}

pub struct Field {
    pub value: Str,
    pub hint: Str,
    pub label: Str,
    pub icon: Option<&'static str>,
    pub wrong: bool,
    pub numeric: bool,
}

impl Field {
    pub fn new(label: impl Into<Str>, value: impl Into<Str>) -> Field {
        Field { value: value.into(), hint: "".into(), label: label.into(), icon: None, wrong: false, numeric: false }
    }

    pub fn hint(mut self, hint: impl Into<Str>) -> Field {
        self.hint = hint.into();
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Field {
        self.icon = Some(icon);
        self
    }

    pub fn numeric(mut self, numeric: bool) -> Field {
        self.numeric = numeric;
        self
    }

    pub fn wrong(mut self, wrong: bool) -> Field {
        self.wrong = wrong;
        self
    }

    /// The frame around the field; `key` names the field itself for the keyboard.
    pub fn node<M: 'static>(self, key: Option<&str>, typed: impl Fn(&str) -> M + 'static, clear: Option<M>) -> Node<M>
    where
        M: Clone,
    {
        let filled = !self.value.is_empty();
        let mut input = Node::new(Kind::Field, "tv-field__input")
            .attr("value", self.value)
            .attr("placeholder", self.hint)
            .attr("aria-label", self.label)
            .attr_if(self.numeric, "inputmode", "decimal")
            .attr_if(self.wrong, "aria-invalid", "true")
            .on(On::Input, move |event| Some(typed(&event.text)));
        if let Some(key) = key {
            input = input.key(key);
        }
        boxed(if self.wrong { "tv-field is-wrong" } else { "tv-field" })
            .maybe(self.icon.map(icon))
            .child(input)
            .maybe(clear.filter(|_| filled).map(|message| Node::new(Kind::Button, "tv-field__clear").attr("aria-label", "×").child(icon("x")).sends(On::Press, message)))
    }
}
