// =============================================================================
// File: tentaflow-view/src/windows.rs
// Purpose: A window over the screen and a question. On a phone both come from the
//          bottom; the stylesheet does that, nothing here knows the width.
// =============================================================================

use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts::{Button, Weight};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Size {
    /// A question, or two fields.
    Small,
    #[default]
    Plain,
    /// A table or a picture inside.
    Wide,
    /// Stands at the right edge, as high as the screen; the screen stays in sight.
    Side,
}

pub struct Window<M> {
    pub key: &'static str,
    pub title: Str,
    pub icon: Option<&'static str>,
    pub size: Size,
    pub body: Vec<Node<M>>,
    /// From the left: ways out, then what the window is for.
    pub foot: Vec<Node<M>>,
    /// Something typed would be lost, so only Escape and the cross close it.
    pub keeps: bool,
    /// What Enter does.
    pub enter: Option<M>,
}

impl<M: Clone + 'static> Window<M> {
    pub fn new(key: &'static str, title: impl Into<Str>) -> Window<M> {
        Window { key, title: title.into(), icon: None, size: Size::Plain, body: Vec::new(), foot: Vec::new(), keeps: false, enter: None }
    }

    pub fn icon(mut self, icon: &'static str) -> Window<M> {
        self.icon = Some(icon);
        self
    }

    pub fn size(mut self, size: Size) -> Window<M> {
        self.size = size;
        self
    }

    pub fn child(mut self, child: Node<M>) -> Window<M> {
        self.body.push(child);
        self
    }

    pub fn maybe(mut self, child: Option<Node<M>>) -> Window<M> {
        self.body.extend(child);
        self
    }

    pub fn foot(mut self, foot: impl IntoIterator<Item = Node<M>>) -> Window<M> {
        self.foot = foot.into_iter().collect();
        self
    }

    pub fn keeps(mut self, keeps: bool) -> Window<M> {
        self.keeps = keeps;
        self
    }

    pub fn enter(mut self, message: M) -> Window<M> {
        self.enter = Some(message);
        self
    }

    pub fn node(self, locale: &Locale, close: M) -> Node<M> {
        let (class, over) = match self.size {
            Size::Small => ("tv-window is-small", "tv-over"),
            Size::Plain => ("tv-window", "tv-over"),
            Size::Wide => ("tv-window is-wide", "tv-over"),
            Size::Side => ("tv-window is-side", "tv-over is-side"),
        };
        let (keeps, shut, enter) = (self.keeps, close.clone(), self.enter);
        // The shade is a part of the window, so nothing under it can be pressed.
        let shade = Node::new(Kind::Overlay, over)
            .key(self.key)
            .leaves(160)
            .sends(On::Dismiss, close.clone())
            .on(On::Press, move |event| (event.own && !keeps).then(|| shut.clone()));
        let node = boxed(class)
            .attr("role", "dialog")
            .attr("aria-modal", "true")
            .attr("aria-label", self.title.clone())
            .on(On::Key, move |event| if event.text == "Enter" && !event.shift { enter.clone() } else { None })
            .child(
                boxed("tv-window__head")
                    .maybe(self.icon.map(icon))
                    .child(text("tv-window__title", self.title))
                    .child(Button::new(locale.t("close")).icon("x").bare().small().weight(Weight::Quiet).sends(close)),
            )
            .child(boxed("tv-window__body").all(self.body));
        shade.child(if self.foot.is_empty() { node } else { node.child(boxed("tv-window__foot").all(self.foot)) })
    }
}

/// Asks before something that cannot be taken back. `says` tells what will happen,
/// `does` is the verb on the button.
pub fn question<M: Clone + 'static>(locale: &Locale, title: impl Into<Str>, says: impl Into<Str>, does: impl Into<Str>, danger: bool, yes: M, no: M) -> Node<M> {
    Window::new("question", title)
        .size(Size::Small)
        .child(text("tv-window__says", says))
        .foot([
            Button::new(locale.t("cancel")).weight(Weight::Quiet).sends(no.clone()),
            Button::new(does).weight(if danger { Weight::Final } else { Weight::Main }).sends(yes),
        ])
        .node(locale, no)
}

/// A short list of things to do, under the button that has the key `anchor`.
/// The lines are `parts::item`.
pub fn menu<M: Clone + 'static>(anchor: &'static str, label: impl Into<Str>, close: M) -> Node<M> {
    Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
        .key(format!("menu {anchor}"))
        .leaves(120)
        .attr("anchor", anchor)
        .attr("side", "end")
        .attr("role", "menu")
        .attr("aria-label", label)
        .sends(On::Dismiss, close)
}
