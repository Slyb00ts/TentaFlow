// =============================================================================
// File: tentaflow-view/src/head.rs
// Purpose: The top of a screen: the way that led here, what the screen is, what
//          can be done on it, and its tabs. On a phone the way becomes one step
//          back; the stylesheet does that.
// =============================================================================

use crate::frame::{up_to, Family};
use crate::node::{boxed, icon, text, Key, Kind, Node, On, Place, Str};

/// A screen that scrolls as a whole: its head and what is under it, no wider than
/// can be read. The distances between the parts are given here.
pub fn page<M: 'static>(head: Head<M>, parts: impl IntoIterator<Item = Node<M>>) -> Node<M> {
    let class = match (head.wide, head.tall) {
        (_, true) => "tv-leaf__in is-wide is-tall",
        (true, _) => "tv-leaf__in is-wide",
        _ => "tv-leaf__in",
    };
    boxed(if head.tall { "tv-leaf is-tall" } else { "tv-leaf" }).child(boxed(class).child(head.node()).all(parts))
}

/// One tab. `id` is what the owner gets back.
#[derive(Clone, Debug)]
pub struct Tab {
    pub id: Str,
    pub label: Str,
    pub icon: Option<&'static str>,
    pub count: Option<u32>,
    /// Why it cannot be opened now.
    pub off: Option<Str>,
}

impl Tab {
    pub fn new(id: &str, label: impl Into<Str>) -> Tab {
        Tab { id: id.into(), label: label.into(), icon: None, count: None, off: None }
    }

    pub fn icon(mut self, icon: &'static str) -> Tab {
        self.icon = Some(icon);
        self
    }

    pub fn count(mut self, count: u32) -> Tab {
        self.count = Some(count);
        self
    }

    pub fn off(mut self, why: impl Into<Str>) -> Tab {
        self.off = Some(why.into());
        self
    }
}

/// Parts of one thing, one of them in sight. Arrows go from one to the next.
pub fn tabs<M: 'static>(label: impl Into<Str>, all: &[Tab], now: &str, go: impl Fn(Str) -> M + Clone + 'static) -> Node<M> {
    let line = all.iter().any(|tab| &*tab.id == now).then(|| boxed("tv-tabs__line").place(Place::Over(Key::from(now))).attr("aria-hidden", "true"));
    boxed("tv-tabs")
        .attr("role", "tablist")
        .attr("aria-label", label)
        .all(all.iter().map(|tab| {
            let on = &*tab.id == now;
            let node = Node::new(Kind::Button, if on { "tv-tab is-on" } else { "tv-tab" })
                .key(tab.id.clone())
                .attr("role", "tab")
                .attr("within", "44")
                .attr("aria-selected", if on { "true" } else { "false" })
                .attr("tabindex", if on { "0" } else { "-1" })
                .attr_if(tab.off.is_some(), "disabled", "")
                .maybe(tab.icon.map(icon))
                .child(text("tv-tab__label", tab.label.clone()))
                .maybe(tab.count.map(|count| text("tv-tab__count", up_to(count, 999))));
            match &tab.off {
                Some(why) => node.attr("title", why.clone()),
                None => {
                    let (go, id) = (go.clone(), tab.id.clone());
                    node.on(On::Press, move |_| Some(go(id.clone())))
                }
            }
        }))
        .maybe(line)
}

/// The names of the places above this one; the last is where the person is.
pub fn trail<M: Clone + 'static>(label: impl Into<Str>, above: &[(Str, M)], here: Str) -> Node<M> {
    let last = above.len().saturating_sub(1);
    boxed("tv-trail")
        .attr("role", "navigation")
        .attr("aria-label", label)
        .all(above.iter().enumerate().map(|(at, (name, message))| {
            Node::new(Kind::Button, if at == last { "tv-trail__one is-last" } else { "tv-trail__one" }).child(text("", name.clone())).child(icon("chevron-right")).sends(On::Press, message.clone())
        }))
        .child(text("tv-trail__here", here).attr("aria-current", "page"))
}

pub struct Head<M> {
    pub title: Str,
    pub about: Str,
    pub icon: Option<(&'static str, Family)>,
    /// How the thing is doing: a state or a tag beside the name.
    pub state: Option<Node<M>>,
    pub trail: Option<Node<M>>,
    /// From the left: the least important first, what the screen is for last.
    pub does: Vec<Node<M>>,
    pub tabs: Option<Node<M>>,
    pub wide: bool,
    pub tall: bool,
}

impl<M: 'static> Head<M> {
    pub fn new(title: impl Into<Str>) -> Head<M> {
        Head { title: title.into(), about: "".into(), icon: None, state: None, trail: None, does: Vec::new(), tabs: None, wide: false, tall: false }
    }

    pub fn about(mut self, about: impl Into<Str>) -> Head<M> {
        self.about = about.into();
        self
    }

    pub fn icon(mut self, icon: &'static str, family: Family) -> Head<M> {
        self.icon = Some((icon, family));
        self
    }

    pub fn state(mut self, state: Node<M>) -> Head<M> {
        self.state = Some(state);
        self
    }

    pub fn trail(mut self, trail: Node<M>) -> Head<M> {
        self.trail = Some(trail);
        self
    }

    pub fn does(mut self, does: impl IntoIterator<Item = Node<M>>) -> Head<M> {
        self.does = does.into_iter().collect();
        self
    }

    pub fn tabs(mut self, tabs: Node<M>) -> Head<M> {
        self.tabs = Some(tabs);
        self
    }

    /// The page is made of wide tables and charts, not of sentences.
    pub fn wide(mut self) -> Head<M> {
        self.wide = true;
        self
    }

    /// The last part takes all the height there is: a chart, a calendar.
    pub fn tall(mut self) -> Head<M> {
        self.tall = true;
        self
    }

    pub fn node(self) -> Node<M> {
        let picture = self.icon.map(|(glyph, family)| boxed("tv-top__picture").attr("data-family", family.name()).attr("aria-hidden", "true").child(icon(glyph)));
        let words = boxed("tv-top__words")
            .child(boxed("tv-top__title").child(text("tv-top__name", self.title).attr("role", "heading").attr("aria-level", "1")).maybe(self.state))
            .maybe((!self.about.is_empty()).then(|| text("tv-top__about", self.about)));
        boxed(if self.tabs.is_some() { "tv-top has-tabs" } else { "tv-top" })
            .maybe(self.trail)
            .child(boxed("tv-top__line").maybe(picture).child(words).maybe((!self.does.is_empty()).then(|| boxed("tv-top__does").all(self.does))))
            .maybe(self.tabs)
    }
}
