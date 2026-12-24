// =============================================================================
// File: tentaflow-view/src/outcome/view.rs
// Purpose: How an outcome is drawn, in every shape it comes in.
// =============================================================================

use super::failure::{Failure, Frame};
use super::{Outcome, OutcomeMsg, Shown, BARS, CHANCES, CIRCUIT, COUNTS, FAILURE, ROWS, STATE};
use crate::code;
use crate::data::json::{quoted, Json};
use crate::ink::Line;
use crate::node::{boxed, icon, text, Kind, Node, On, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::prose::Prose;
use crate::quantum::{amplitudes, shares, ties, wheel, Shares};
use crate::Tone;

/// Children of one part of the data that are seen at once.
const KIDS: usize = 50;
/// Letters of one text in the data.
const LONG: usize = 400;

fn name_of(shape: &str) -> &'static str {
    match shape {
        CIRCUIT => "cell.circuit",
        STATE => "cell.state",
        COUNTS => "cell.counts",
        CHANCES => "cell.chances",
        FAILURE => "cell.failure",
        "image/png" | "image/jpeg" => "cell.picture",
        "text/html" => "cell.page",
        "text/markdown" => "cell.prose",
        "application/json" => "cell.data",
        _ => "cell.text",
    }
}

impl Outcome {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    pub(super) fn draw(&self) -> Node<OutcomeMsg> {
        let Some(shape) = self.shape() else {
            return boxed("tv-outcome").child(text("tv-outcome__none", self.t("cell.none")));
        };
        let choice = (self.all.len() > 1).then(|| parts::switcher(self.t("cell.shape").into(), self.all.iter().enumerate().map(|(nth, own)| (None, self.t(name_of(own.0)).into(), nth == self.at, OutcomeMsg::Show(nth)))));
        // A picture and a circuit are copied from their own place, not as words.
        let copies = !matches!(self.shown, Shown::Picture(_) | Shown::Circuit(_));
        let head = (choice.is_some() || copies).then(|| {
            boxed(if choice.is_some() { "tv-outcome__head" } else { "tv-outcome__head is-over" })
                .key("head")
                .maybe(choice)
                .child(boxed("tv-space"))
                .maybe(copies.then(|| Button::new(self.t("copy")).icon("copy").bare().small().weight(Weight::Quiet).sends(OutcomeMsg::Copy)))
        });
        let long = self.is_long();
        let cut = long && !self.whole;
        let mut class = String::from("tv-outcome__body");
        // Bars and rows are left out one by one; a text is cut where it stands.
        if long && matches!(self.shown, Shown::Prose(_) | Shown::Lines { .. }) {
            class.push_str(if cut { " is-cut" } else { " is-whole" });
        }
        let says = match &self.shown {
            _ if self.whole => self.t("cell.less").to_owned(),
            Shown::Shares { all, .. } => self.locale.with("cell.all.states", &[&self.locale.count("cell.states", all.len())]),
            Shown::State { parts, .. } => self.locale.with("cell.all.states", &[&self.locale.count("cell.states", parts.len())]),
            Shown::Lines { lines, left } => self.locale.with("cell.all.lines", &[&self.locale.count("cell.lines", lines.len() + left)]),
            _ => self.t("cell.all").to_owned(),
        };
        boxed("tv-outcome")
            .attr("role", "group")
            .attr("aria-label", self.label.clone())
            .maybe(head)
            .child(boxed(class).key(shape).child(self.inside()))
            .maybe(long.then(|| Node::new(Kind::Button, "tv-outcome__all").key("all").attr("aria-expanded", if cut { "false" } else { "true" }).child(icon("chevron-down")).child(text("", says)).sends(On::Press, OutcomeMsg::All)))
    }

    fn inside(&self) -> Node<OutcomeMsg> {
        let times = |times: Option<u64>| times.map(|own| text("tv-outcome__foot", self.locale.count("cell.shots", own as usize)));
        match &self.shown {
            Shown::Circuit(own) => own.view(OutcomeMsg::Wires),
            Shown::State { wires, parts, balls, ties: tied } => {
                let most = if self.whole { 256 } else { ROWS };
                let table = boxed("tv-outcome__numbers").child(amplitudes(&self.locale, *wires, &parts[..parts.len().min(most)])).child(wheel(&self.locale));
                boxed("tv-outcome__state")
                    .maybe(balls.as_ref().map(|own| own.view(OutcomeMsg::Balls)))
                    .maybe((!tied.is_empty()).then(|| ties(&self.locale, *wires, tied)))
                    .maybe((!parts.is_empty()).then_some(table))
            }
            Shown::Shares { all, times: many } => boxed("tv-outcome__shares").child(shares(&self.locale, self.t("cell.counts"), &Shares::of(all.clone(), if self.whole { 128 } else { BARS }))).maybe(times(*many)),
            Shown::Many(own, many) => boxed("tv-outcome__shares").child(boxed("tv-outcome__chart").child(own.view(OutcomeMsg::Chart))).maybe(times(*many)),
            Shown::Failure(own) => self.failure(own),
            Shown::Picture(own) => boxed("tv-outcome__picture").child(Node::new(Kind::Picture, "").attr("src", own.clone()).attr("alt", self.label.clone())),
            Shown::Prose(blocks) => Prose::new(&self.locale, OutcomeMsg::CopyOf).node(blocks, false),
            Shown::Data(own) => {
                let mut rows = Vec::new();
                self.data(&mut rows, "$".into(), None, own, 0);
                boxed("tv-tree").attr("role", "tree").attr("aria-label", self.label.clone()).all(rows)
            }
            Shown::Lines { lines, left } => {
                let most = if self.whole { lines.len() } else { lines.len().min(self.first() + 6) };
                ink(&lines[..most]).maybe((*left > 0 && self.whole).then(|| text("tv-outcome__foot", self.locale.with("cell.left", &[&self.locale.count("cell.lines", *left)]))))
            }
            Shown::Broken => {
                let says = self.all.get(self.at).map(|own| super::text_of(&own.1)).unwrap_or_default();
                let lines = super::lines_of(says.get(..says.floor_char_boundary(4000)).unwrap_or(&says));
                boxed("tv-outcome__broken").child(parts::note(Tone::Warn, self.t("cell.broken").into(), self.t("cell.broken.says").into(), None)).child(ink(&lines[..lines.len().min(40)]))
            }
        }
    }

    fn failure(&self, own: &Failure) -> Node<OutcomeMsg> {
        let place = |own: &Frame| {
            let cell = own.file.strip_prefix("In[").and_then(|own| own.strip_suffix(']')).or_else(|| own.file.strip_prefix("<cell ").and_then(|own| own.strip_suffix('>')));
            match cell {
                Some(cell) => self.locale.with("cell.cell", &[cell, &own.line]),
                None => self.locale.with("cell.place", &[&own.file, &own.line]),
            }
        };
        let fault = own.fault().map(|own| boxed("tv-fail__place").child(text("tv-fail__where", place(own))).maybe((!own.code.is_empty()).then(|| code::block("python", &own.code))));
        let way = if own.frames.len() > 1 {
            let last = own.fault().map(|own| own as *const Frame);
            boxed("tv-fail__way").attr("role", "list").all(own.frames.iter().map(|own| {
                let mut class = String::from("tv-fail__step");
                if !own.own {
                    class.push_str(" is-far");
                }
                if last == Some(own as *const Frame) {
                    class.push_str(" is-fault");
                }
                boxed(class)
                    .attr("role", "listitem")
                    .child(boxed("tv-fail__at").child(text("tv-fail__where", place(own))).maybe((!own.within.is_empty() && !own.within.starts_with('<')).then(|| text("tv-fail__within", own.within.clone()))))
                    .maybe((!own.code.is_empty()).then(|| boxed("tv-fail__code tv-coded").all(code::parts("python", &own.code).into_iter().map(|(look, piece)| text(look.class(), piece)))))
            }))
        } else {
            ink(&own.lines)
        };
        let title: Str = if own.name.is_empty() { self.t("cell.failed").into() } else { own.name.clone() };
        boxed("tv-fail")
            .child(boxed("tv-fail__head").attr("role", "alert").child(boxed("tv-fail__sign").attr("aria-hidden", "true").child(icon("alert"))).child(boxed("tv-words").child(text("tv-fail__name", title)).child(text("tv-fail__says", own.says.clone()))))
            .maybe(fault)
            .maybe((own.lines.len() > 2).then(|| parts::fold(self.t("cell.way").into(), if own.frames.len() > 1 { self.locale.count("cell.steps", own.frames.len()).into() } else { "".into() }, self.trace, OutcomeMsg::Trace, way)))
    }

    /// One part of the data and, when it is open, what is in it.
    fn data(&self, rows: &mut Vec<Node<OutcomeMsg>>, path: String, name: Option<&str>, own: &Json, deep: usize) {
        let kids: Vec<(Option<&str>, &Json)> = match own {
            Json::List(all) => all.iter().map(|own| (None, own)).collect(),
            Json::Named(all) => all.iter().map(|own| (Some(&*own.0), &own.1)).collect(),
            _ => Vec::new(),
        };
        let open = !kids.is_empty() && self.is_open(&path, deep, kids.len());
        let value = match own {
            Json::Nothing => text("is-remark", "null"),
            Json::Is(own) => text("is-word", if *own { "true" } else { "false" }),
            Json::Number(own) => text("is-number", own.clone()),
            Json::Text(own) => {
                let end = own.char_indices().nth(LONG).map_or(own.len(), |own| own.0);
                text("is-text", if end < own.len() { format!("{}…", quoted(&own[..end])) } else { quoted(own) })
            }
            Json::List(_) => text("tv-tree__many", format!("[{}]", kids.len())),
            Json::Named(_) => text("tv-tree__many", format!("{{{}}}", kids.len())),
        };
        let line = boxed("tv-tree__in tv-coded").maybe((!kids.is_empty()).then(|| boxed("tv-tree__turn").attr("aria-hidden", "true").child(icon("chevron-right")))).maybe(name.map(|own| text("tv-tree__name", own))).child(value);
        let mut row = Node::new(if kids.is_empty() { Kind::Box } else { Kind::Button }, if open { "tv-tree__row is-open" } else { "tv-tree__row" }).key(path.clone()).attr("role", "treeitem").attr("aria-level", (deep + 1).to_string()).place(Place::Var("--deep", deep.to_string())).leaves(180).child(line);
        if !kids.is_empty() {
            row = row.attr("aria-expanded", if open { "true" } else { "false" }).sends(On::Press, OutcomeMsg::Fold(path.as_str().into()));
        }
        rows.push(row);
        if !open {
            return;
        }
        let seen = self.more.get(&*path).copied().unwrap_or(1) * KIDS;
        for (nth, (name, own)) in kids.iter().enumerate().take(seen) {
            let number = nth.to_string();
            self.data(rows, format!("{path}/{number}"), Some(name.unwrap_or(&number)), own, deep + 1);
        }
        if kids.len() > seen {
            let says = self.locale.with("cell.more", &[&self.locale.number((kids.len() - seen) as f64, 0)]);
            rows.push(Node::new(Kind::Button, "tv-tree__row is-more").key(format!("{path}/more")).place(Place::Var("--deep", (deep + 1).to_string())).leaves(180).child(boxed("tv-tree__in").child(text("", says))).sends(On::Press, OutcomeMsg::More(path.as_str().into())));
        }
    }
}

fn ink(lines: &[Line]) -> Node<OutcomeMsg> {
    boxed("tv-outcome__lines tv-inks").attr("tabindex", "0").all(lines.iter().map(|own| boxed("tv-outcome__line").all(own.lit(&[]))))
}
