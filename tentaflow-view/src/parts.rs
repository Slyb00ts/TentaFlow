// =============================================================================
// File: tentaflow-view/src/parts.rs
// Purpose: The small controls every bigger one is built from: buttons, fields,
//          marks, menu rows. A function here is the only place that knows how
//          such a thing is made.
// =============================================================================

use std::borrow::Cow;
use std::rc::Rc;

use crate::data::{Right, Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Event, Kind, Node, On, Phase, Place, Str};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    /// One of a screen: what a person came here for.
    Main,
    Plain,
    /// Without a frame until the pointer is on it.
    Quiet,
    Danger,
    /// The last word in a question about something that cannot be taken back.
    Final,
}

pub struct Button {
    pub label: Str,
    pub icon: Option<&'static str>,
    pub weight: Weight,
    /// The label is only read out.
    pub bare: bool,
    /// The label is only read out where there is little room, on a phone.
    pub brief: bool,
    pub on: bool,
    pub off: bool,
    pub small: bool,
    /// A picture after the words: an arrow to the next step, a menu.
    pub after: Option<&'static str>,
    /// Works on it; it cannot be pressed again.
    pub busy: bool,
}

impl Button {
    pub fn new(label: impl Into<Str>) -> Button {
        Button { label: label.into(), icon: None, weight: Weight::Plain, bare: false, brief: false, on: false, off: false, small: false, after: None, busy: false }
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

    pub fn brief(mut self) -> Button {
        self.brief = true;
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

    pub fn after(mut self, icon: &'static str) -> Button {
        self.after = Some(icon);
        self
    }

    pub fn busy(mut self, busy: bool) -> Button {
        self.busy = busy;
        self
    }

    pub fn off(mut self, off: bool) -> Button {
        self.off = off;
        self
    }

    pub fn sends<M: Clone + 'static>(self, message: M) -> Node<M> {
        self.node(move || message.clone())
    }

    /// Sends the `Form` it stands in; the form knows with what.
    pub fn submits<M: 'static>(self) -> Node<M> {
        self.bones().attr("type", "submit")
    }

    pub fn node<M: 'static>(self, message: impl Fn() -> M + 'static) -> Node<M> {
        let works = !self.off && !self.busy;
        let node = self.bones();
        if works { node.on(On::Press, move |_| Some(message())) } else { node }
    }

    fn bones<M: 'static>(self) -> Node<M> {
        let class = format!(
            "tv-btn tv-btn--{}{}{}{}{}",
            match self.weight {
                Weight::Main => "main",
                Weight::Plain => "plain",
                Weight::Quiet => "quiet",
                Weight::Danger => "danger",
                Weight::Final => "final",
            },
            if self.bare { " is-bare" } else { "" },
            if self.brief { " is-brief" } else { "" },
            if self.small { " is-small" } else { "" },
            if self.on { " is-on" } else { "" },
        );
        let node = Node::new(Kind::Button, class)
            .maybe(if self.busy { Some(spinner()) } else { self.icon.map(icon) })
            .attr_if(self.busy, "aria-busy", "true")
            .attr_if(self.bare || self.brief, "aria-label", self.label.clone())
            .attr_if(self.bare, "title", self.label.clone())
            .attr_if(self.off, "disabled", "");
        let node = if self.bare { node } else { node.child(text("tv-btn__label", self.label)) };
        node.maybe(self.after.map(icon))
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

/// A switch that is pressed by itself: at the end of a line, in the head of a part.
pub fn toggle<M: Clone + 'static>(on: bool, label: impl Into<Str>, message: M) -> Node<M> {
    Node::new(Kind::Button, "tv-toggle").child(switch(on, label)).sends(On::Press, message)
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

/// A tag with its own picture, and one that can be taken off when `out` says how.
pub fn label<M: Clone + 'static>(glyph: Option<&'static str>, tone: Tone, says: Str, out: Option<(Str, M)>) -> Node<M> {
    boxed("tv-tag").attr("data-tone", tone.name()).maybe(glyph.map(icon)).child(text("", says)).maybe(out.map(|(label, message)| Node::new(Kind::Button, "tv-tag__out").attr("aria-label", label).child(icon("x")).sends(On::Press, message)))
}

/// How many, or how much, on a pill of its tone.
pub fn count<M: 'static>(says: impl Into<Str>, tone: Tone) -> Node<M> {
    text("tv-count", says).attr("data-tone", tone.name())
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
    // The name of an account, `admin`, has no capitals.
    if letters.is_empty() {
        letters = name.chars().filter(|letter| letter.is_alphanumeric()).take(2).flat_map(char::to_uppercase).collect();
    }
    let hue = name.bytes().fold(7u32, |sum, byte| sum.wrapping_mul(31).wrapping_add(u32::from(byte))) % 5 + 1;
    text("tv-face", letters.into_iter().collect::<String>()).attr("data-tone", format!("data-{hue}")).attr("aria-hidden", "true")
}

/// The same in another size; 22 pixels is the one in a line of words.
pub fn sized<M: 'static>(face: Node<M>, size: u16) -> Node<M> {
    face.place(Place::Var("--size", format!("{size}px")))
}

/// The beginning of something long, which moves in its own place.
pub fn peek<M: 'static>(inside: Node<M>) -> Node<M> {
    boxed("tv-peek").child(inside)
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

/// Something is being written: three dots that wait.
pub fn typing<M: 'static>() -> Node<M> {
    boxed("tv-typing").attr("aria-hidden", "true").all((0..3).map(|_| boxed("")))
}

pub fn spinner<M: 'static>() -> Node<M> {
    boxed("tv-spin").attr("aria-hidden", "true")
}

/// Something to know about the screen: a picture of its tone, a sentence, and
/// maybe what can be done about it.
pub fn note<M: 'static>(tone: Tone, title: Str, says: Str, does: Option<Node<M>>) -> Node<M> {
    noted(None, tone, title, says, does)
}

/// The same with a picture of its own.
pub fn noted<M: 'static>(glyph: Option<&'static str>, tone: Tone, title: Str, says: Str, does: Option<Node<M>>) -> Node<M> {
    let glyph = glyph.unwrap_or(match tone {
        Tone::Good => "check-circle",
        Tone::Warn => "warning",
        Tone::Bad => "alert",
        _ => "info",
    });
    boxed("tv-notice")
        .attr("data-tone", tone.name())
        .attr("role", if tone == Tone::Bad { "alert" } else { "status" })
        .child(icon(glyph))
        .child(boxed("tv-words").child(text("tv-notice__title", title)).maybe((!says.is_empty()).then(|| text("tv-notice__says", says))))
        .maybe(does)
}

/// Something about the whole program, over everything else, while the work goes
/// on: the server cannot be reached. What can be done about it, and a number that
/// changes, are put in after it.
pub fn banner<M: 'static>(glyph: &'static str, tone: Tone, title: impl Into<Str>, says: impl Into<Str>) -> Node<M> {
    boxed("tv-banner")
        .key("banner")
        .leaves(220)
        .attr("data-tone", tone.name())
        .attr("role", "status")
        .child(icon(glyph))
        .child(boxed("tv-banner__words").child(text("tv-banner__title", title)).child(text("tv-banner__says", says)))
}

/// What a thing is: names on the left, values on the right.
pub fn facts<M: 'static>(rows: impl IntoIterator<Item = (Str, Node<M>)>) -> Node<M> {
    boxed("tv-about").all(rows.into_iter().map(|(name, value)| boxed("tv-about__one").child(text("tv-about__name", name)).child(boxed("tv-about__value").child(value))))
}

/// Which of a few things there is most of: the name, how many, and a bar under them.
pub fn bars<M: 'static>(rows: impl IntoIterator<Item = (Str, Str, f64)>) -> Node<M> {
    boxed("tv-bars").attr("role", "list").all(rows.into_iter().map(|(name, says, share)| {
        boxed("tv-bars__one")
            .attr("role", "listitem")
            .child(text("tv-bars__name", name))
            .child(text("tv-bars__says", says))
            .child(boxed("tv-bars__way").attr("aria-hidden", "true").child(boxed("tv-bars__fill").place(Place::Var("--share", format!("{:.1}%", share.clamp(0.0, 1.0) * 100.0)))))
    }))
}

/// The sign of a right: a tick or a cross, or R, W and D. A right that is not set
/// here has a dashed frame.
pub fn right<M: 'static>(kind: Right, value: &Value, says: Str) -> Node<M> {
    let own = value.from().is_none() && *value != Value::Missing;
    let right = value.text();
    let node = match (kind, right) {
        (_, None) => boxed("tv-right is-none").child(icon("minus")),
        (_, Some("none" | "deny")) => boxed("tv-right is-no").child(icon("x")),
        (Right::Has, _) => boxed("tv-right is-yes").child(icon("check")),
        (Right::Level, Some(level)) => {
            let many = match level {
                "read" => 1,
                "write" => 2,
                _ => 3,
            };
            boxed("tv-right is-level").all(["R", "W", "D"].into_iter().enumerate().map(|(at, letter)| text(if at >= many { "" } else if at == 2 { "is-on is-most" } else { "is-on" }, letter)))
        }
    };
    let node = node.attr("data-kind", if kind == Right::Has { "has" } else { "level" }).attr_if(!own, "data-from", "above");
    if says.is_empty() { node } else { node.attr("title", says) }
}

/// Whether what is written is safe.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    /// Nothing was changed yet.
    Quiet,
    Changed,
    Saving,
    Saved,
    Failed(Str),
}

/// The same in a word, with a way to try again.
pub fn kept<M: Clone + 'static>(locale: &Locale, kept: &Kept, again: M) -> Node<M> {
    let (tone, says) = match kept {
        Kept::Quiet => (Tone::Plain, ""),
        Kept::Changed => (Tone::Plain, "note.changed"),
        Kept::Saving => (Tone::Accent, "note.saving"),
        Kept::Saved => (Tone::Good, "note.saved"),
        Kept::Failed(_) => (Tone::Bad, "note.failed"),
    };
    let failed = match kept {
        Kept::Failed(why) => vec![text("tv-kept__why", why.clone()).attr("title", why.clone()), Button::new(locale.t("note.again")).small().weight(Weight::Quiet).sends(again)],
        _ => Vec::new(),
    };
    boxed("tv-kept").attr("role", "status").maybe((!says.is_empty()).then(|| state(tone, locale.t(says).into()).key(tone.name()))).all(failed)
}

/// Switches between a few views of one thing. Each says its name or shows its picture.
pub fn switcher<M: Clone + 'static>(label: Str, items: impl IntoIterator<Item = (Option<&'static str>, Str, bool, M)>) -> Node<M> {
    let mut chosen = None;
    let all: Vec<Node<M>> = items
        .into_iter()
        .zip(0u64..)
        .map(|((glyph, says, on, message), at)| {
            if on {
                chosen = Some(at);
            }
            let node = Node::new(Kind::Button, if on { "tv-switcher__one is-on" } else { "tv-switcher__one" }).key(at).attr("aria-pressed", if on { "true" } else { "false" }).maybe(glyph.map(icon));
            (if says.is_empty() { node } else { node.child(text("", says)) }).sends(On::Press, message)
        })
        .collect();
    boxed("tv-switcher").attr("role", "group").attr("aria-label", label).all(all).maybe(chosen.map(|at| boxed("tv-switcher__pill").place(Place::Over(at.into())).attr("aria-hidden", "true")))
}

/// A part of a screen that is folded away until somebody needs it. `says` tells
/// what is in it without opening: `3 zmienione`.
pub fn fold<M: Clone + 'static>(title: Str, says: Str, open: bool, turn: M, inside: Node<M>) -> Node<M> {
    boxed(if open { "tv-fold is-open" } else { "tv-fold" })
        .child(
            Node::new(Kind::Button, "tv-fold__head")
                .attr("aria-expanded", if open { "true" } else { "false" })
                .child(icon("chevron-right"))
                .child(text("tv-fold__title", title))
                .maybe((!says.is_empty()).then(|| text("tv-fold__says", says)))
                .sends(On::Press, turn),
        )
        .child(boxed("tv-fold__body").child(boxed("tv-fold__in").child(inside)))
}

/// A line between two ways to do the same, with a word on it.
pub fn or<M: 'static>(says: Str) -> Node<M> {
    boxed("tv-or").attr("role", "separator").child(text("", says))
}

/// How much of something is done, 0 to 1.
pub fn progress<M: 'static>(share: f64, tone: Tone, label: Str) -> Node<M> {
    boxed("tv-progress")
        .attr("role", "progressbar")
        .attr("aria-label", label)
        .attr("aria-valuenow", format!("{:.0}", share.clamp(0.0, 1.0) * 100.0))
        .attr("data-tone", tone.name())
        .child(boxed("tv-progress__fill").place(Place::Var("--share", format!("{:.2}%", share.clamp(0.0, 1.0) * 100.0))))
}

/// A value between two others, by hand, with the arrows, Home and End.
pub fn slider<M: 'static>(label: Str, says: String, value: f64, (least, most): (f64, f64), step: f64, to: impl Fn(f64) -> M + 'static) -> Node<M> {
    let share = ((value - least) / (most - least).max(1e-9)).clamp(0.0, 1.0);
    let to = Rc::new(to);
    let near = move |value: f64| (((value - least) / step).round() * step + least).clamp(least, most);
    let at = {
        let to = to.clone();
        move |event: &Event| {
            // The knob does not leave the line at either end.
            let part = ((event.in_x - 8.0) / (event.width - 16.0).max(1.0)).clamp(0.0, 1.0);
            let next = near(least + part * (most - least));
            ((next - value).abs() > step * 1e-3).then(|| to(next))
        }
    };
    let (pressed, dragged) = (at.clone(), at);
    boxed("tv-slider")
        .attr("role", "slider")
        .attr("tabindex", "0")
        .attr("aria-label", label)
        .attr("aria-valuemin", least.to_string())
        .attr("aria-valuemax", most.to_string())
        .attr("aria-valuenow", format!("{value:.3}"))
        .attr("aria-valuetext", says)
        .place(Place::Var("--share", format!("{share:.4}")))
        .on(On::Press, pressed)
        .on(On::Drag, move |event| if event.phase == Phase::Cancel { None } else { dragged(event) })
        .on(On::Key, move |event| {
            let next = match event.text.as_str() {
                "ArrowLeft" | "ArrowDown" => near(value - step),
                "ArrowRight" | "ArrowUp" => near(value + step),
                "PageDown" => near(value - step * 4.0),
                "PageUp" => near(value + step * 4.0),
                "Home" => least,
                "End" => most,
                _ => return None,
            };
            Some(to(next))
        })
        .child(boxed("tv-slider__line").child(boxed("tv-slider__fill")))
        .child(boxed("tv-slider__knob"))
}

/// A place where nothing is yet, and what to do about it.
pub fn nothing<M: 'static>(glyph: &'static str, title: Str, says: Str, does: Option<Node<M>>) -> Node<M> {
    boxed("tv-nothing")
        .attr("role", "status")
        .child(boxed("tv-nothing__mark").child(icon(glyph)))
        .child(text("tv-nothing__title", title))
        .maybe((!says.is_empty()).then(|| text("tv-nothing__says", says)))
        .maybe(does)
}

/// Things under each other.
pub fn stack<M: 'static>(children: impl IntoIterator<Item = Node<M>>) -> Node<M> {
    boxed("tv-stack").all(children)
}

/// Small things in a line; what does not fit goes under it.
pub fn line<M: 'static>(children: impl IntoIterator<Item = Node<M>>) -> Node<M> {
    boxed("tv-line").all(children)
}

/// As many next to each other as fit when each has at least `least` pixels.
pub fn beside<M: 'static>(least: u32, children: impl IntoIterator<Item = Node<M>>) -> Node<M> {
    boxed("tv-beside").place(Place::Var("--least", format!("{least}px"))).all(children)
}

/// Two parts beside each other, the first one wider unless they are `even`; where
/// there is no room, one under the other.
pub fn split<M: 'static>(even: bool, first: Node<M>, second: Node<M>) -> Node<M> {
    boxed("tv-split-box").child(boxed(if even { "tv-split is-even" } else { "tv-split" }).child(first).child(second))
}

/// A framed part of a screen with its name.
pub fn card<M: 'static>(title: Str, does: Option<Node<M>>) -> Node<M> {
    boxed("tv-card-frame").child(boxed("tv-card-frame__head").child(text("tv-card-frame__title", title)).maybe(does))
}

/// A part of a window with its name. `says` is a sentence under it, or nothing.
pub fn part<M: 'static>(title: impl Into<Str>, says: impl Into<Str>, inside: Node<M>) -> Node<M> {
    let says = says.into();
    boxed("tv-part").child(boxed("tv-part__head").child(text("tv-part__title", title)).maybe((!says.is_empty()).then(|| text("tv-hint", says)))).child(inside)
}

/// A control of its own inside a form, with the name the fields have.
pub fn labelled<M: 'static>(label: impl Into<Str>, says: impl Into<Str>, control: Node<M>) -> Node<M> {
    let says = says.into();
    boxed("tv-form-row is-wide").child(boxed("tv-label").child(text("", label))).child(control).maybe((!says.is_empty()).then(|| text("tv-hint", says)))
}

/// Who or what a screen is about: a picture, a name and a line under it.
pub fn hero<M: 'static>(picture: Node<M>, name: impl Into<Str>, says: impl Into<Str>, state: Option<Node<M>>) -> Node<M> {
    boxed("tv-hero").child(picture).child(boxed("tv-words").child(text("tv-hero__name", name)).child(text("tv-hero__says", says))).maybe(state)
}

/// One of a few, chosen by its picture. The buttons under it do not choose it.
pub fn pick<M: Clone + 'static>(on: bool, picture: Node<M>, name: impl Into<Str>, says: impl Into<Str>, message: M, does: impl IntoIterator<Item = Node<M>>) -> Node<M> {
    let name = name.into();
    boxed(if on { "tv-persona is-on" } else { "tv-persona" })
        .child(picture)
        .child(
            Node::new(Kind::Button, "tv-persona__name")
                .attr("role", "radio")
                .attr("aria-checked", if on { "true" } else { "false" })
                .child(text("", name))
                .sends(On::Press, message),
        )
        .child(text("tv-persona__says", says))
        .child(boxed("tv-persona__does").all(does))
        .child(boxed("tv-persona__sign").attr("aria-hidden", "true").maybe(on.then(|| icon("check"))))
}

/// One of a few ways to begin: the whole card goes there.
pub fn way<M: Clone + 'static>(picture: Node<M>, name: impl Into<Str>, says: impl Into<Str>, message: M) -> Node<M> {
    boxed("tv-persona").child(picture).child(Node::new(Kind::Button, "tv-persona__name").says(name).sends(On::Press, message)).child(text("tv-persona__says", says))
}

/// The same frame without a name, for what says itself what it is.
pub fn framed<M: 'static>(children: impl IntoIterator<Item = Node<M>>) -> Node<M> {
    boxed("tv-card-frame").all(children)
}

/// The name of a part with its picture before it.
pub fn named_card<M: 'static>(glyph: &'static str, title: Str, does: Option<Node<M>>) -> Node<M> {
    boxed("tv-card-frame").child(boxed("tv-card-frame__head").child(icon(glyph)).child(text("tv-card-frame__title", title)).maybe(does))
}

pub struct Field {
    pub value: Str,
    pub hint: Str,
    pub label: Str,
    pub icon: Option<&'static str>,
    pub wrong: bool,
    pub numeric: bool,
    /// The key that brings the keyboard here from anywhere on the screen.
    pub shortcut: Option<&'static str>,
}

impl Field {
    pub fn new(label: impl Into<Str>, value: impl Into<Str>) -> Field {
        Field { value: value.into(), hint: "".into(), label: label.into(), icon: None, wrong: false, numeric: false, shortcut: None }
    }

    pub fn hint(mut self, hint: impl Into<Str>) -> Field {
        self.hint = hint.into();
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Field {
        self.icon = Some(icon);
        self
    }

    pub fn shortcut(mut self, key: &'static str) -> Field {
        self.shortcut = Some(key);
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
        if let Some(key) = self.shortcut {
            input = input.attr("aria-keyshortcuts", key);
        }
        boxed(if self.wrong { "tv-field is-wrong" } else { "tv-field" })
            .maybe(self.icon.map(icon))
            .child(input)
            .maybe(self.shortcut.filter(|_| !filled).map(|key| text("tv-key", key).attr("aria-hidden", "true")))
            .maybe(clear.filter(|_| filled).map(|message| Node::new(Kind::Button, "tv-field__clear").attr("aria-label", "×").child(icon("x")).sends(On::Press, message)))
    }
}
