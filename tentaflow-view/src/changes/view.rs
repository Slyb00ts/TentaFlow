// =============================================================================
// File: tentaflow-view/src/changes/view.rs
// Purpose: How two versions look: rows of lines with their numbers, what is folded
//          between the changes, what can be done with each of them.
// =============================================================================

use super::delta::{Piece, Step};
use super::*;
use crate::data::Tone;
use crate::files;
use crate::node::{boxed, icon, text, Key, Kind, Node, On, Place};
use crate::parts::{self, Button, Weight};

/// Fewer lines than this are shown instead of a button that would show them.
const FEW: usize = 3;

type Own = Node<ChangesMsg>;

/// Which of the two texts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Old,
    New,
}

impl Changes {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn way_now(&self) -> Way {
        if self.way == Way::Beside && self.wide > 0.0 && self.wide < WIDE { Way::Under } else { self.way }
    }

    fn side(&self, side: Side, nth: usize, pieces: Option<&[Piece]>) -> Own {
        let (lines, begins, step) = match side {
            Side::Old => (&self.before, &self.begins[0], Step::Gone),
            Side::New => (&self.after, &self.begins[1], Step::Come),
        };
        let mut over = Vec::new();
        let mut at = 0;
        for (own, says) in pieces.unwrap_or_default().iter().filter(|(own, _)| *own == Step::Same || *own == step) {
            let long = code::letters(says);
            if *own == step {
                over.push((at, at + long, "is-changed"));
            }
            at += long;
        }
        let says = &lines[nth];
        let node = boxed("tv-delta__says tv-coded").all(code::lit(code::line(&self.tongue, begins[nth], says).0, &over));
        if says.is_empty() { node.child(Node::new(Kind::Break, "")) } else { node }
    }

    fn number(&self, class: &'static str, nth: Option<usize>) -> Own {
        text(class, nth.map_or(String::new(), |nth| (nth + 1).to_string())).attr("aria-hidden", "true")
    }

    fn one(&self, side: Side, nth: usize, pieces: Option<&[Piece]>) -> Own {
        let (class, old, new) = if side == Side::Old { ("tv-delta__row is-gone", Some(nth), None) } else { ("tv-delta__row is-come", None, Some(nth)) };
        boxed(class).key(format!("{}{nth}", if side == Side::Old { "o" } else { "n" })).child(self.number("tv-delta__nth is-old", old)).child(self.number("tv-delta__nth is-new", new)).child(self.side(side, nth, pieces))
    }

    /// A line that is the same in both; `shift` says how much further it is in the
    /// second one.
    fn same(&self, nth: usize, shift: isize) -> Own {
        let new = nth.saturating_add_signed(shift);
        if self.way_now() == Way::Beside {
            let half = |nth: usize| boxed("tv-delta__half").child(self.number("tv-delta__nth", Some(nth))).child(self.side(Side::Old, nth, None));
            // The number on the right is its own; the words are the same.
            let right = boxed("tv-delta__half").child(self.number("tv-delta__nth", Some(new))).child(self.side(Side::Old, nth, None));
            return boxed("tv-delta__two").key(format!("s{nth}")).child(half(nth)).child(right);
        }
        boxed("tv-delta__row").key(format!("s{nth}")).child(self.number("tv-delta__nth is-old", Some(nth))).child(self.number("tv-delta__nth is-new", Some(new))).child(self.side(Side::Old, nth, None))
    }

    /// One line with words crossed out and words added.
    fn within(&self, row: &Row, pieces: &[Piece]) -> Own {
        let says = boxed("tv-delta__says").all(pieces.iter().map(|(step, says)| {
            text(
                match step {
                    Step::Same => "",
                    Step::Gone => "is-cut",
                    Step::Come => "is-put",
                },
                says.clone(),
            )
        }));
        boxed("tv-delta__row is-both").key(format!("b{}", row.new.unwrap_or(0))).child(self.number("tv-delta__nth is-old", row.old)).child(self.number("tv-delta__nth is-new", row.new)).child(says)
    }

    fn group(&self, key: impl Into<Key>, shut: bool, rows: Vec<Own>) -> Option<Own> {
        (!rows.is_empty()).then(|| boxed(if shut { "tv-delta__fold is-shut" } else { "tv-delta__fold" }).key(key).attr_if(shut, "aria-hidden", "true").child(boxed("tv-delta__clip").all(rows)))
    }

    fn rows(&self, part: &Part) -> Vec<Own> {
        let rows = &part.rows[..part.drawn.min(part.rows.len())];
        let (gone, come) = (part.fate == Fate::Taken, part.fate == Fate::Left);
        // When one of them is chosen, the bar over it says which.
        let caption = |key: &'static str| (part.clash && matches!(part.fate, Fate::Waits | Fate::Both)).then(|| text("tv-delta__caption", self.t(key)));
        match self.way_now() {
            Way::Beside => {
                let half = |side: Side, row: &Row| {
                    let (nth, class) = if side == Side::Old { (row.old, "tv-delta__half is-gone") } else { (row.new, "tv-delta__half is-come") };
                    match nth {
                        Some(nth) => boxed(class).child(self.number("tv-delta__nth", Some(nth))).child(self.side(side, nth, row.pieces.as_deref())),
                        None => boxed("tv-delta__half is-none"),
                    }
                };
                rows.iter().enumerate().map(|(nth, row)| boxed("tv-delta__two").key(nth as u64).child(half(Side::Old, row)).child(half(Side::New, row))).collect()
            }
            Way::Within if !part.clash => {
                let mut all = Vec::new();
                for row in rows {
                    match (&row.pieces, row.old, row.new) {
                        (Some(pieces), ..) => all.push(self.within(row, pieces)),
                        (None, old, new) => {
                            all.extend(old.and_then(|nth| self.group(format!("gone{nth}"), gone, vec![self.one(Side::Old, nth, None)])));
                            all.extend(new.and_then(|nth| self.group(format!("come{nth}"), come, vec![self.one(Side::New, nth, None)])));
                        }
                    }
                }
                all
            }
            _ => {
                let own = |side: Side| {
                    let lines = rows.iter().filter_map(|row| Some((if side == Side::Old { row.old } else { row.new }?, row.pieces.as_deref()))).map(|(nth, pieces)| self.one(side, nth, pieces));
                    let caption = caption(if side == Side::Old { "delta.now" } else { "delta.then" });
                    caption.into_iter().chain(lines).collect::<Vec<_>>()
                };
                self.group("gone", gone, own(Side::Old)).into_iter().chain(self.group("come", come, own(Side::New))).collect()
            }
        }
    }

    fn does(&self, nth: usize, part: &Part) -> Own {
        let button = |key: &'static str, glyph: &'static str, weight: Weight, fate: Fate| Button::new(self.t(key)).icon(glyph).small().weight(weight).sends(ChangesMsg::Decide(nth, fate));
        let first = format!("does-{nth}");
        let does = match (part.fate, part.clash) {
            (Fate::Waits, false) => vec![button("delta.leave", "x", Weight::Quiet, Fate::Left), button("delta.take", "check", Weight::Plain, Fate::Taken).key(first)],
            (Fate::Waits, true) => vec![button("delta.keep", "arrow-up", Weight::Plain, Fate::Left).key(first), button("delta.new", "arrow-down", Weight::Plain, Fate::Taken), button("delta.both", "plus", Weight::Quiet, Fate::Both)],
            _ => vec![button("delta.undo", "undo", Weight::Quiet, Fate::Waits).key(first)],
        };
        let (tone, says) = match (part.fate, part.clash) {
            (Fate::Waits, true) => (Tone::Warn, self.t("delta.clash").to_owned()),
            (Fate::Waits, false) => (Tone::Plain, self.locale.with("delta.change", &[&(nth + 1).to_string(), &self.parts.len().to_string()])),
            (Fate::Taken, false) => (Tone::Good, self.t("delta.taken").to_owned()),
            (Fate::Left, false) => (Tone::Bad, self.t("delta.left").to_owned()),
            (Fate::Taken, true) => (Tone::Good, self.t("delta.then").to_owned()),
            (Fate::Left, true) => (Tone::Good, self.t("delta.now").to_owned()),
            (Fate::Both, _) => (Tone::Good, self.t("delta.both.done").to_owned()),
        };
        let state = if tone == Tone::Plain { text("tv-delta__which", says) } else { parts::state(tone, says.into()) };
        boxed("tv-delta__bar").child(state.key(part.fate.name())).child(boxed("tv-space")).all(does)
    }

    fn part(&self, nth: usize) -> Own {
        let part = &self.parts[nth];
        let left = part.rows.len().saturating_sub(part.drawn);
        let class = format!(
            "tv-delta__part{}{}{}",
            if part.clash { " is-clash" } else { "" },
            match part.fate {
                Fate::Waits => "",
                Fate::Taken => " is-taken",
                Fate::Left => " is-left",
                Fate::Both => " is-taken is-left",
            },
            if self.here == Some(nth) { " is-here" } else { "" }
        );
        boxed(class)
            .key(format!("part-{nth}"))
            .maybe(self.reviews.then(|| self.does(nth, part)))
            .all(self.rows(part))
            .maybe((left > 0).then(|| Node::new(Kind::Button, "tv-delta__gap").says(self.locale.with("delta.rows", &[&self.locale.number(left.min(LINES) as f64, 0)])).sends(On::Press, ChangesMsg::Lines(nth))))
    }

    /// Lines that are the same: those near the changes, and a button for the others.
    fn between(&self, nth: usize, shift: isize) -> Vec<Own> {
        let (gap, hidden) = (self.gap(nth), self.hidden(nth));
        let (above, under) = &self.open[nth];
        let near = |range: Range<usize>, key: String| (!range.is_empty()).then(|| boxed("tv-delta__near").key(key).all(range.map(|line| self.same(line, shift))));
        // What came with one press grows into its place as one piece.
        let opened = |range: Range<usize>, key: String| boxed("tv-delta__opened").key(key).child(boxed("tv-delta__clip").all(range.map(|line| self.same(line, shift))));
        let mut at = hidden.start - above.iter().sum::<usize>();
        let mut all: Vec<Own> = near(gap.start..at, format!("a{nth}")).into_iter().collect();
        for (press, many) in above.iter().enumerate() {
            all.push(opened(at..at + many, format!("oa{nth}-{press}")));
            at += many;
        }
        if hidden.len() < FEW {
            all.extend(near(hidden.clone(), format!("m{nth}")));
        } else {
            let many = hidden.len();
            let arrow = |end: End, glyph: &'static str, key: &'static str| {
                let label = self.locale.with(key, &[&MORE.min(many).to_string()]);
                Node::new(Kind::Button, "tv-delta__arrow").attr("aria-label", label.clone()).attr("title", label).child(icon(glyph)).sends(On::Press, ChangesMsg::Open(nth, end))
            };
            all.push(
                boxed("tv-delta__gap-box")
                    .key(format!("gap{nth}"))
                    .maybe((many > MORE && nth > 0).then(|| arrow(End::Above, "chevron-down", "delta.more.above")))
                    .child(Node::new(Kind::Button, "tv-delta__gap").attr("title", self.t("delta.more")).says(self.locale.count("delta.same", many)).sends(On::Press, ChangesMsg::Open(nth, End::All)))
                    .maybe((many > MORE && nth < self.parts.len()).then(|| arrow(End::Under, "chevron-up", "delta.more.under"))),
            );
        }
        let mut at = hidden.end;
        for (press, many) in under.iter().enumerate().rev() {
            all.push(opened(at..at + many, format!("ou{nth}-{press}")));
            at += many;
        }
        all.extend(near(at..gap.end, format!("z{nth}")));
        all
    }

    fn head(&self, name: &Str) -> Own {
        let (come, gone) = self.counts();
        let clashes = self.parts.iter().filter(|part| part.clash && part.fate == Fate::Waits).count();
        let kind = match () {
            _ if self.before.is_empty() && come > 0 => Some((Tone::Good, "delta.added")),
            _ if self.after.is_empty() && gone > 0 => Some((Tone::Bad, "delta.removed")),
            _ if self.was.is_some() => Some((Tone::Accent, "delta.renamed")),
            _ => None,
        };
        let quiet = |glyph: &'static str, key: &'static str, message: ChangesMsg| Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet).off(self.parts.is_empty()).sends(message);
        let ways = [(Way::Under, "delta.under"), (Way::Beside, "delta.beside"), (Way::Within, "delta.within")];
        let number = |class: &'static str, mark: &str, many: usize, key: &'static str| {
            let says = self.locale.number(many as f64, 0);
            (many > 0).then(|| text(class, format!("{mark}{says}")).attr("aria-label", self.locale.with(key, &[&says])))
        };
        let title = || [icon(files::glyph(name)), text("tv-delta__name", name.clone()).attr("title", name.clone())];
        let named = if self.folds {
            Node::new(Kind::Button, "tv-delta__title").attr("aria-expanded", if self.folded { "false" } else { "true" }).child(icon("chevron-down")).all(title()).sends(On::Press, ChangesMsg::Fold)
        } else {
            boxed("tv-delta__title").all(title())
        };
        boxed(if self.folded { "tv-delta__head is-folded" } else { "tv-delta__head" })
            .child(named)
            .maybe(self.was.clone().map(|was| text("tv-delta__was", self.locale.with("delta.was", &[&was]))))
            .maybe(kind.map(|(tone, key)| parts::tag(tone, self.t(key).into())))
            .child(boxed("tv-delta__counts").maybe(number("is-come", "+", come, "delta.count.come")).maybe(number("is-gone", "\u{2212}", gone, "delta.count.gone")))
            .maybe((clashes > 0).then(|| parts::state(Tone::Warn, self.locale.count("delta.clashes", clashes).into())))
            .child(boxed("tv-space"))
            .child(boxed("tv-delta__ways").child(parts::switcher(self.t("delta.way").into(), ways.map(|(way, key)| (None, self.t(key).into(), self.way == way, ChangesMsg::Way(way))))))
            .child(quiet("arrow-up", "delta.back", ChangesMsg::Next { back: true }))
            .child(quiet("arrow-down", "delta.next", ChangesMsg::Next { back: false }))
            .child(quiet("more", "code.more", ChangesMsg::More).key("more").attr("aria-haspopup", "menu"))
    }

    fn foot(&self) -> Own {
        let all = self.parts.len();
        let done = self.fates().filter(|fate| *fate != Fate::Waits).count();
        let says = self.locale.with("delta.done", &[&done.to_string(), &all.to_string()]);
        let waits = self.parts.iter().any(|part| part.fate == Fate::Waits && !part.clash);
        let rest = |key: &'static str, weight: Weight, fate: Fate| Button::new(self.t(key)).small().weight(weight).sends(ChangesMsg::Rest(fate)).leaves(120);
        boxed("tv-delta__foot")
            .child(parts::progress(done as f64 / all.max(1) as f64, if done == all { Tone::Good } else { Tone::Accent }, says.clone().into()))
            .child(text("tv-delta__done", says).attr("role", "status"))
            .child(parts::kept(&self.locale, if self.kept == Kept::Changed { &Kept::Quiet } else { &self.kept }, ChangesMsg::Save))
            .maybe(waits.then(|| rest("delta.leave.rest", Weight::Quiet, Fate::Left).key("leave")))
            .maybe(waits.then(|| rest("delta.take.rest", Weight::Plain, Fate::Taken).key("take")))
            .child(Button::new(self.t("save")).small().weight(Weight::Main).off(!self.is_done() || self.kept == Kept::Saved).busy(self.kept == Kept::Saving).sends(ChangesMsg::Save))
    }

    fn menu(&self) -> Own {
        let does = |glyph: Option<&'static str>, key: &'static str, message: ChangesMsg| parts::item(glyph, self.t(key), "").sends(On::Press, message);
        let ways = [(Way::Under, "delta.under"), (Way::Beside, "delta.beside"), (Way::Within, "delta.within")];
        Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
            .key("over")
            .attr("anchor", "more")
            .attr("side", "end")
            .attr("role", "menu")
            .leaves(120)
            .sends(On::Dismiss, ChangesMsg::Shut)
            .all(ways.into_iter().filter(|(way, _)| *way != Way::Beside || self.wide >= WIDE).map(|(way, key)| {
                let on = self.way_now() == way;
                parts::item(None, self.t(key), if on { "is-on" } else { "" }).maybe(on.then(|| icon("check"))).sends(On::Press, ChangesMsg::Way(way))
            }))
            .child(boxed("tv-pop__line"))
            .child(does(Some("copy"), if self.reviews { "delta.copy" } else { "delta.copy.new" }, ChangesMsg::CopyResult))
    }

    pub(super) fn draw(&self) -> Own {
        let mut inside: Vec<Own> = Vec::new();
        let mut shift = 0isize;
        if self.parts.is_empty() {
            inside.push(parts::nothing("check-circle", self.t("delta.none").into(), self.t("delta.none.says").into(), None));
        } else {
            let drawn = self.many.min(self.parts.len());
            for nth in 0..drawn {
                inside.extend(self.between(nth, shift));
                inside.push(self.part(nth));
                shift += self.parts[nth].change.new.len() as isize - self.parts[nth].change.old.len() as isize;
            }
            if drawn < self.parts.len() {
                inside.push(Node::new(Kind::Button, "tv-delta__gap").key("parts").says(self.locale.with("delta.parts", &[&(self.parts.len() - drawn).to_string()])).sends(On::Press, ChangesMsg::Parts));
            } else {
                inside.extend(self.between(drawn, shift));
            }
        }
        let way = match self.way_now() {
            Way::Under => "is-rows",
            Way::Beside => "is-halves",
            Way::Within => "is-one",
        };
        let digits = self.before.len().max(self.after.len()).to_string().len().max(2);
        let table = boxed("tv-delta__table")
            .place(Place::Var("--digits", digits.to_string()))
            .on(On::Resize, |event| Some(ChangesMsg::Sized(event.width)))
            .maybe((way == "is-halves" && !self.parts.is_empty()).then(|| boxed("tv-delta__sides").key("sides").child(text("", self.t("delta.before"))).child(text("", self.t("delta.after")))))
            .all(inside);
        let clashes = self.parts.iter().any(|part| part.clash);
        let body = boxed("tv-delta__body").key("body").child(boxed("tv-delta__in").maybe(clashes.then(|| parts::note(Tone::Warn, self.t("delta.clash.title").into(), self.t("delta.clash.says").into(), None))).child(table));
        boxed(format!("tv-delta {way}{}{}{}", if self.prose { " is-prose" } else { "" }, if self.folds { " is-many" } else { "" }, if self.folded { " is-folded" } else { "" }))
            .key("changes")
            .on(On::Key, |event| (event.text == "F7").then_some(ChangesMsg::Next { back: event.shift }))
            .maybe(self.name.as_ref().map(|name| self.head(name)))
            .child(body)
            .maybe((self.reviews && !self.parts.is_empty()).then(|| self.foot()))
            .maybe(self.more.then(|| self.menu()))
    }
}
