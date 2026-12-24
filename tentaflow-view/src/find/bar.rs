// =============================================================================
// File: tentaflow-view/src/find/bar.rs
// Purpose: How the bar that finds looks: one row for the question, one for what
//          comes in the place.
// =============================================================================

use super::{Find, FindMsg, How, MOST};
use crate::locale::Locale;
use crate::node::{boxed, text, Caret, Kind, Node, On};
use crate::parts::{Button, Field, Weight};

impl Find {
    /// `replaces` when what is found may be changed. Its names are `asked` and `with`.
    pub fn bar(&self, locale: &Locale, (from, to): (Caret, Caret), replaces: bool) -> Node<FindMsg> {
        let find = self;
        let t = |key: &'static str| locale.t(key);
        let many = find.hits.len();
        let count = match find.at(from, to) {
            _ if find.says.is_empty() => String::new(),
            _ if find.bad => t("code.find.bad").into(),
            _ if many == 0 => t("code.find.none").into(),
            Some(nth) => locale.with("code.find.of", &[&(nth + 1).to_string(), &if many == MOST { format!("{many}+") } else { many.to_string() }]),
            None => locale.with("code.find.of", &["0", &many.to_string()]),
        };
        let how = |own: How, says: &'static str, key: &'static str, on: bool| {
            Node::new(Kind::Button, if on { "tv-find__how is-on" } else { "tv-find__how" })
                .attr("aria-pressed", if on { "true" } else { "false" })
                .attr("aria-label", t(key))
                .attr("title", t(key))
                .says(says)
                .sends(On::Press, FindMsg::How(own))
        };
        let mut asked = Field::new(t("code.find"), find.says.as_str()).hint(t("code.find")).icon("search").wrong(find.bad).node(Some("asked"), |says| FindMsg::Says(says.to_owned()), None);
        asked = asked.child(text("tv-find__count", count).attr("role", "status")).child(how(How::Exact, "Aa", "code.find.exact", find.exact)).child(how(How::Whole, "ab", "code.find.whole", find.whole)).child(how(How::Pattern, ".*", "code.find.pattern", find.pattern));
        let quiet = |glyph: &'static str, key: &'static str, off: bool, message: FindMsg| Button::new(t(key)).icon(glyph).bare().small().weight(Weight::Quiet).off(off).sends(message);
        let first = boxed("tv-find__row")
            .on(On::Key, |event| (event.text == "Enter").then_some(FindMsg::Next { back: event.shift }))
            .child(asked)
            .child(quiet("arrow-up", "code.find.back", many == 0, FindMsg::Next { back: true }))
            .child(quiet("arrow-down", "code.find.next", many == 0, FindMsg::Next { back: false }))
            .maybe(replaces.then(|| {
                let on = find.replaces;
                Button::new(t("code.replace")).icon("replace").bare().small().weight(Weight::Quiet).on(on).sends(FindMsg::Open { replaces: !on }).attr("aria-pressed", if on { "true" } else { "false" })
            }))
            .child(quiet("x", "code.find.shut", false, FindMsg::Shut));
        let second = boxed(if find.replaces { "tv-find__more" } else { "tv-find__more is-shut" }).attr_if(!find.replaces, "inert", "").child(
            boxed("tv-find__clip").child(
                boxed("tv-find__row")
                    .on(On::Key, |event| (event.text == "Enter").then_some(FindMsg::Put { all: event.command }))
                    .child(Field::new(t("code.with"), find.with.as_str()).hint(t("code.with")).icon("replace").node(Some("with"), |says| FindMsg::With(says.to_owned()), None))
                    .child(Button::new(t("code.replace")).small().off(many == 0).sends(FindMsg::Put { all: false }))
                    .child(Button::new(t("code.replace.all")).small().off(many == 0).sends(FindMsg::Put { all: true })),
            ),
        );
        boxed(if find.open { "tv-find" } else { "tv-find is-shut" })
            .key("find")
            .attr("role", "search")
            .attr_if(!find.open, "inert", "")
            .on(On::Key, |event| (event.text == "Escape").then_some(FindMsg::Shut))
            .child(boxed("tv-find__clip").child(first).child(second))
    }
}
