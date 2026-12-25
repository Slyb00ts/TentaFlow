// =============================================================================
// File: tentaflow-view/src/windows.rs
// Purpose: A window over the screen, a question, and what was chosen from a list,
//          beside it. On a phone they come from the bottom.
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
}

pub struct Window<M> {
    pub key: &'static str,
    pub title: Str,
    pub icon: Option<&'static str>,
    pub size: Size,
    pub body: Vec<Node<M>>,
    /// The way out, then what the window is for, all at the right.
    pub foot: Vec<Node<M>>,
    /// Stands alone at the left.
    pub apart: Option<Node<M>>,
    /// Something typed would be lost, so only Escape and the cross close it.
    pub keeps: bool,
    /// What Enter does.
    pub enter: Option<M>,
}

impl<M: Clone + 'static> Window<M> {
    pub fn new(key: &'static str, title: impl Into<Str>) -> Window<M> {
        Window { key, title: title.into(), icon: None, size: Size::Plain, body: Vec::new(), foot: Vec::new(), apart: None, keeps: false, enter: None }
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

    /// What takes the thing away, or leaves it for later: far from the main button.
    pub fn apart(mut self, node: impl Into<Option<Node<M>>>) -> Window<M> {
        self.apart = node.into();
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

    /// The window of a control inside another one.
    pub fn map<T: Clone + 'static>(self, wrap: impl Fn(M) -> T + Clone + 'static) -> Window<T> {
        let all = |own: Vec<Node<M>>| own.into_iter().map(|node| node.map(wrap.clone())).collect();
        Window { key: self.key, title: self.title, icon: self.icon, size: self.size, body: all(self.body), foot: all(self.foot), apart: self.apart.map(|node| node.map(wrap.clone())), keeps: self.keeps, enter: self.enter.map(&wrap) }
    }

    pub fn node(self, locale: &Locale, close: M) -> Node<M> {
        let class = match self.size {
            Size::Small => "tv-window is-small",
            Size::Plain => "tv-window",
            Size::Wide => "tv-window is-wide",
        };
        self.above(class, "tv-over", locale, close)
    }

    fn above(self, class: &'static str, over: &'static str, locale: &Locale, close: M) -> Node<M> {
        let (keeps, shut, enter) = (self.keeps, close.clone(), self.enter.clone());
        // The shade is a part of the window, so nothing under it can be pressed.
        let shade = Node::new(Kind::Overlay, over)
            .key(self.key)
            .leaves(160)
            .sends(On::Dismiss, close.clone())
            .on(On::Press, move |event| (event.own && !keeps).then(|| shut.clone()));
        shade.child(self.frame(class, locale, Some(close)).attr("role", "dialog").attr("aria-modal", "true").on(On::Key, move |event| if event.text == "Enter" && !event.shift { enter.clone() } else { None }))
    }

    fn frame(self, class: &'static str, locale: &Locale, close: Option<M>) -> Node<M> {
        boxed(class)
            .attr("aria-label", self.title.clone())
            .child(
                boxed("tv-window__head")
                    .maybe(self.icon.map(icon))
                    .child(text("tv-window__title", self.title))
                    .maybe(close.map(|close| Button::new(locale.t("close")).icon("x").bare().small().weight(Weight::Quiet).sends(close))),
            )
            .child(boxed("tv-window__body").all(self.body))
            .maybe((!self.foot.is_empty() || self.apart.is_some()).then(|| boxed("tv-window__foot").all(self.apart.into_iter().flat_map(|node| [node, boxed("tv-space")])).all(self.foot)))
    }
}

/// Under this width there is no room for two parts; the same as `tv-split`.
const TWO: f64 = 820.0;

/// A list, and beside it what was chosen from it. Until then `rest` stands there,
/// or there is nothing and the list has all the room. Without room for both, the
/// chosen one comes over the list from the edge; nothing else opens like that.
/// `wide` is what `sized` told last.
/// The second node goes after the page.
pub fn beside<M: Clone + 'static>(locale: &Locale, wide: f64, list: Node<M>, rest: Option<Node<M>>, chosen: Option<Window<M>>, sized: impl Fn(f64) -> M + 'static, close: M) -> (Node<M>, Option<Node<M>>) {
    let narrow = wide > 0.0 && wide <= TWO;
    let (shown, over) = match chosen {
        Some(chosen) if narrow => (rest, Some(chosen.above("tv-window is-side", "tv-over is-side", locale, close))),
        Some(chosen) => {
            let key = chosen.key;
            (Some(chosen.frame("tv-window is-beside", locale, Some(close)).key(key).attr("role", "complementary")), None)
        }
        None => (rest, None),
    };
    // The list stays the same node whatever is beside it, so it stays where it was scrolled.
    let place = boxed(if shown.is_some() { "tv-split-box" } else { "tv-split-box is-alone" }).child(boxed("tv-split").child(list).maybe(shown));
    (place.key("beside").on(On::Resize, move |event| Some(sized(event.width))), over)
}

/// Asks before something that cannot be taken back. `says` tells what will happen,
/// `does` is the verb on the button.
pub fn question<M: Clone + 'static>(locale: &Locale, title: impl Into<Str>, says: impl Into<Str>, does: impl Into<Str>, danger: bool, yes: M, no: M) -> Node<M> {
    Window::new("question", title)
        .child(text("tv-window__says", says))
        .foot([
            Button::new(locale.t("cancel")).weight(Weight::Quiet).sends(no.clone()),
            Button::new(does).weight(if danger { Weight::Final } else { Weight::Main }).sends(yes),
        ])
        .above("tv-window is-small", "tv-over is-question", locale, no)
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
