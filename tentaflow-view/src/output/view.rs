// =============================================================================
// File: tentaflow-view/src/output/view.rs
// Purpose: How the log of a job looks: lines and their numbers, the names of the
//          steps, how it all stands.
// =============================================================================

use super::*;
use crate::node::{boxed, icon, text, Kind, Node, On, Place};
use crate::parts::{self, Button, Weight};

const PROBE: usize = 40;

fn class_of(tone: Tone) -> &'static str {
    if tone == Tone::Bad { "is-bad" } else { "is-warn" }
}

/// `13:58:07`.
fn clock(locale: &Locale, at: i64) -> String {
    format!("{}:{:02}", locale.day_and_clock(at).1, at.div_euclid(1000).rem_euclid(60))
}

impl Output {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    /// While it goes on seconds are enough.
    fn took(&self, runs: bool, ms: i64) -> String {
        if ms >= 1000 {
            self.locale.length((ms / 1000 * 1000) as f64)
        } else if runs {
            "0\u{a0}s".into()
        } else {
            self.locale.length(ms.max(0) as f64)
        }
    }

    fn over_line(&self, line: usize) -> Vec<(usize, usize, &'static str)> {
        let first = self.find.hits.partition_point(|hit| hit.line < line);
        let now = self.marked.map(|(from, to)| (from.min(to), from.max(to)));
        self.find.hits[first..].iter().take_while(|hit| hit.line == line).map(|hit| (hit.from, hit.to, if now == Some((Caret { line, at: hit.from }, Caret { line, at: hit.to })) { "is-hit is-now" } else { "is-hit" })).collect()
    }

    fn line(&self, at: usize, nth: usize) -> Node<OutputMsg> {
        let own = &self.lines[nth];
        let class = format!("tv-out__line{}{}{}", if nth >= self.fresh { " is-new" } else { "" }, if self.rows[nth].tone.is_some() { " " } else { "" }, self.rows[nth].tone.map_or("", class_of));
        boxed(class)
            .key((self.gone + nth) as u64)
            .attr("line", nth.to_string())
            .place(Place::Var("--y", format!("{}px", self.tops[at])))
            .leaves(if self.settles { 120 } else { 0 })
            .all(own.lit(&self.over_line(nth)))
            .maybe((own.long() == 0).then(|| Node::new(Kind::Break, "")))
    }

    fn number(&self, at: usize, nth: usize) -> Node<OutputMsg> {
        let row = &self.rows[nth];
        let says = if self.clock { clock(&self.locale, row.at) } else { (self.gone + nth + 1).to_string() };
        boxed(format!("tv-out__nth{}{}", if row.tone.is_some() { " " } else { "" }, row.tone.map_or("", class_of))).key((self.gone + nth) as u64).place(Place::Var("--y", format!("{}px", self.tops[at]))).leaves(if self.settles { 120 } else { 0 }).child(text("tv-out__number", says))
    }

    fn step_head(&self, nth: usize) -> Node<OutputMsg> {
        let step = &self.steps[nth];
        let begun = nth < self.begun && step.stand != Stand::Skipped;
        let sign = match &step.stand {
            Stand::Waits => boxed("tv-out__sign is-waiting"),
            Stand::Runs => boxed("tv-out__sign").child(parts::spinner()),
            Stand::Done => boxed("tv-out__sign").child(icon("check")),
            Stand::Skipped => boxed("tv-out__sign").child(icon("minus")),
            Stand::Stopped => boxed("tv-out__sign").child(icon("stop")),
            Stand::Failed(_) => boxed("tv-out__sign").child(icon("x")),
        };
        let word = match &step.stand {
            Stand::Waits => "out.step.waits",
            Stand::Runs => "out.step.runs",
            Stand::Done => "out.step.done",
            Stand::Skipped => "out.step.skipped",
            Stand::Stopped => "out.step.stopped",
            Stand::Failed(_) => "out.step.failed",
        };
        let till = if step.stand == Stand::Runs { self.now(None).max(step.began) } else { step.ended };
        let many = if begun { self.last_of(nth) - step.first } else { 0 };
        let node = if begun { Node::new(Kind::Button, if step.shut { "tv-out__step is-shut" } else { "tv-out__step" }).attr("aria-expanded", if step.shut { "false" } else { "true" }).sends(On::Press, OutputMsg::Fold(nth)) } else { boxed("tv-out__step is-ahead") };
        node.attr("data-tone", step.stand.tone().name())
            .child(if begun { icon("chevron-down") } else { boxed("tv-out__gap") })
            .child(sign.key(word).attr("role", "img").attr("aria-label", self.t(word)))
            .child(text("tv-out__name", step.name.clone()))
            .maybe((step.shut && many > 0).then(|| text("tv-out__many", self.locale.count("out.lines", many))))
            .maybe(begun.then(|| text("tv-out__took", self.took(step.stand == Stand::Runs, till - step.began))))
    }

    fn body(&self) -> Node<OutputMsg> {
        let place = |at: Caret| format!("{}:{}", at.line, at.at);
        let rest = Caret { line: self.first_shown(), at: 0 };
        let (from, to) = self.marked.unwrap_or((rest, rest));
        let drawn = self.drawn();
        let of = |want: fn(&Self, usize, usize) -> Node<OutputMsg>| {
            let lines: Vec<Node<OutputMsg>> = drawn.iter().filter_map(|at| if let Item::Line(nth) = self.items[*at] { Some(want(self, *at, nth)) } else { None }).collect();
            lines
        };
        let writing = Node::new(Kind::Writing, "tv-out__lines")
            .key("lines")
            .attr("contenteditable", "true")
            .attr("role", "textbox")
            .attr("aria-multiline", "true")
            .attr("aria-readonly", "true")
            .attr("inputmode", "none")
            .attr("aria-label", self.name.clone().unwrap_or_else(|| self.t("out.log").into()))
            .attr("spellcheck", "false")
            .attr("marks", format!("{},{}", place(from), place(to)))
            .on(On::Write, |event| event.write.clone().map(|own| OutputMsg::Write { own, phase: event.phase }))
            .on(On::Key, |event| {
                let name = event.text.to_lowercase();
                match (event.command, name.as_str()) {
                    (true, "f") => Some(OutputMsg::Find(FindMsg::Open { replaces: false })),
                    (true, "g") | (false, "f3") => Some(OutputMsg::Find(FindMsg::Next { back: event.shift })),
                    (true, "a") => Some(OutputMsg::MarkAll),
                    (true, "home" | "arrowup") | (false, "home") => Some(OutputMsg::Go(f64::NEG_INFINITY)),
                    (true, "end" | "arrowdown") | (false, "end") => Some(OutputMsg::End),
                    (false, "arrowup") if !event.shift => Some(OutputMsg::Go(-1.0)),
                    (false, "arrowdown") if !event.shift => Some(OutputMsg::Go(1.0)),
                    (false, "pageup") => Some(OutputMsg::Go(-0.9)),
                    (false, "pagedown" | " ") => Some(OutputMsg::Go(0.9)),
                    _ => None,
                }
            })
            .all(of(Output::line));
        let steps = drawn.iter().filter_map(|at| {
            let Item::Step(nth) = self.items[*at] else { return None };
            Some(self.step_head(nth).key(nth as u64).place(Place::Var("--y", format!("{}px", self.tops[*at]))))
        });
        let columns = self.columns();
        let sheet = boxed("tv-out__sheet")
            .place(Place::H(self.tops[self.items.len()]))
            .place(Place::Var("--gutter", format!("{}px", self.gutter())))
            .place(Place::Var("--wide", if columns == usize::MAX { self.widest.max(1).to_string() } else { columns.to_string() }))
            .child(boxed("tv-out__numbers").attr("aria-hidden", "true").all(of(Output::number)))
            .child(writing)
            .child(boxed("tv-out__steps").all(steps));
        boxed("tv-out__scroll")
            .key("scroll")
            .attr("follows", "end")
            .on(On::Scroll, |event| event.own.then_some(OutputMsg::Scrolled { top: event.y, under: event.dy }))
            .on(On::Resize, |event| Some(OutputMsg::Sized(event.width, event.height)))
            .child(boxed("tv-out__frame").child(sheet).child(text("tv-out__probe", "0".repeat(PROBE)).attr("aria-hidden", "true").on(On::Resize, |event| Some(OutputMsg::Letter(event.width / PROBE as f64, event.height)))))
    }

    fn head(&self, name: &Str) -> Node<OutputMsg> {
        let quiet = |glyph: &'static str, key: &'static str, on: bool, message: OutputMsg| Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet).on(on).sends(message).attr_if(on, "aria-pressed", "true");
        boxed("tv-out__head")
            .child(icon("list"))
            .child(text("tv-out__title", name.clone()).attr("title", name.clone()))
            .child(boxed("tv-space"))
            .child(quiet("search", "code.find", self.find.open, OutputMsg::Find(if self.find.open { FindMsg::Shut } else { FindMsg::Open { replaces: false } })))
            .child(quiet("wrap", "code.wrap", self.is_wrapped(), OutputMsg::Wrap))
            .child(quiet("more", "code.more", self.more, OutputMsg::More).key("more").attr("aria-haspopup", "menu"))
    }

    /// How far it is: steps that are over, of all of them.
    fn bar(&self) -> Node<OutputMsg> {
        let over = self.steps.iter().filter(|own| own.stand == Stand::Done).count();
        let known = self.planned || self.stand.is_over();
        let share = match self.stand {
            Stand::Waits => 0.0,
            Stand::Done => 1.0,
            _ if self.steps.is_empty() => 1.0,
            _ => (over as f64 + 0.5) / self.steps.len() as f64,
        };
        let runs = self.stand == Stand::Runs;
        boxed(if runs && !known { "tv-out__bar is-open" } else if self.stand == Stand::Done { "tv-out__bar is-full" } else { "tv-out__bar" }).attr("data-tone", self.stand.tone().name()).attr("aria-hidden", "true").child(boxed("tv-out__share").place(Place::Var("--share", format!("{:.2}%", share * 100.0))))
    }

    fn foot(&self) -> Node<OutputMsg> {
        let began = self.began.unwrap_or(0);
        let till = if self.stand == Stand::Runs { self.now(None).max(began) } else { self.ended };
        let took = self.took(self.stand == Stand::Runs, till - began);
        let says: String = match &self.stand {
            Stand::Waits => self.t("out.waits").into(),
            Stand::Runs => self.locale.with("out.runs", &[&took]),
            Stand::Done => self.locale.with("out.done", &[&took]),
            Stand::Skipped => self.t("out.step.skipped").into(),
            Stand::Stopped => self.locale.with("out.stopped", &[&took]),
            Stand::Failed(_) => self.locale.with("out.failed", &[&took]),
        };
        let why = if let Stand::Failed(why) = &self.stand { why.clone() } else { "".into() };
        let bad = self.problems.iter().filter(|own| self.rows[**own].tone == Some(Tone::Bad)).count();
        let problems = (!self.problems.is_empty()).then(|| {
            let counts = [("code.errors", bad), ("code.remarks", self.problems.len() - bad)];
            let says = counts.iter().filter(|(_, many)| *many > 0).map(|(key, many)| self.locale.count(key, *many)).collect::<Vec<_>>().join(", ");
            Node::new(Kind::Button, if bad > 0 { "tv-out__problems is-bad" } else { "tv-out__problems is-warn" }).attr("title", self.t("code.problem.next")).child(boxed("tv-dot")).child(text("", says)).sends(On::Press, OutputMsg::NextProblem)
        });
        boxed("tv-out__foot")
            .child(boxed("tv-out__state").attr("role", "status").child(parts::state(self.stand.tone(), says.into())))
            .child(text("tv-out__why", why.clone()).attr_if(!why.is_empty(), "title", why))
            .maybe(problems)
            .maybe((self.gone > 0).then(|| text("tv-out__gone", self.locale.with("out.gone", &[&self.locale.number(self.gone as f64, 0)]))))
            .child(text("tv-out__count", self.locale.count("out.lines", self.gone + self.lines.len())))
    }

    fn menu(&self) -> Option<Node<OutputMsg>> {
        let does = |glyph: &'static str, key: &'static str, message: OutputMsg| parts::item(Some(glyph), self.t(key), "").sends(On::Press, message);
        self.more.then(|| {
            Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
                .key("over")
                .attr("anchor", "more")
                .attr("side", "end")
                .attr("role", "menu")
                .leaves(120)
                .sends(On::Dismiss, OutputMsg::Shut)
                .child(does("clock", if self.clock { "out.numbers" } else { "out.times" }, OutputMsg::Clock))
                .all((self.begun > 0).then(|| [does("collapse", "code.fold.all", OutputMsg::FoldAll(true)), does("maximize", "code.unfold.all", OutputMsg::FoldAll(false))]).into_iter().flatten())
                .child(does("copy", "code.copy", OutputMsg::CopyAll))
                .child(does("download", "out.save", OutputMsg::Save))
        })
    }

    pub(super) fn draw(&self) -> Node<OutputMsg> {
        let end = if self.unseen > 0 { self.locale.with("out.new", &[&self.locale.number(self.unseen as f64, 0)]) } else { self.t("out.end").into() };
        let class = format!("tv-out tv-inks{}{}{}", if self.is_wrapped() { " is-wrapped" } else { "" }, if self.settles { " is-folding" } else { "" }, if self.is_narrow() && !self.clock { " is-bare-lines" } else { "" });
        let empty = self.lines.is_empty() && self.steps.is_empty();
        boxed(class)
            .key("output")
            .maybe(self.name.as_ref().map(|name| self.head(name)))
            .child(self.bar())
            .child(self.find.bar(&self.locale, self.ends_of(), false).map(OutputMsg::Find))
            .child(
                boxed("tv-out__body")
                    .child(self.body())
                    // Not in what scrolls: that slides while it grows.
                    .maybe(self.pinned().map(|nth| boxed("tv-out__pin").key("pin").place(Place::W(self.wide)).child(self.step_head(nth))))
                    .maybe(empty.then(|| text("tv-out__nothing", self.t("out.nothing")).leaves(160)))
                    .child(boxed(if self.away { "tv-out__end is-on" } else { "tv-out__end" }).attr_if(!self.away, "inert", "").child(Button::new(end).icon("arrow-down").small().sends(OutputMsg::End))),
            )
            .child(self.foot())
            .maybe(self.menu())
    }
}
