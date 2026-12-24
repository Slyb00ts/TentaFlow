// =============================================================================
// File: tentaflow-view/src/editor/view.rs
// Purpose: How code looks while it is written: the lines that are seen, their
//          numbers, the bar that finds, what stands under the text.
// =============================================================================

use super::*;
use crate::code::Look;
use crate::node::{boxed, icon, text, Kind, Node, On, Place};
use crate::parts::{self, Button, Field, Weight};

/// The width the probe measures, in letters.
const PROBE: usize = 40;
/// Letters that are hard to reach on the keyboard of a phone.
const HARD: [&str; 14] = ["{", "}", "(", ")", "[", "]", "\"", "'", "=", ";", ":", "/", "_", "|"];

fn class_of(tone: Tone) -> &'static str {
    match tone {
        Tone::Bad => "is-bad",
        Tone::Warn => "is-warn",
        _ => "is-info",
    }
}

impl Editor {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn top_of(&self, nth: usize) -> Place {
        Place::Var("--y", format!("{}px", self.rows[nth] as f64 * self.letter.1))
    }

    /// Letters of the line that look like something else than their colour says.
    fn over(&self, line: usize) -> Vec<(usize, usize, &'static str)> {
        let long = self.sheet.long(line);
        let mut all = Vec::new();
        let first = self.find.hits.partition_point(|hit| hit.line < line);
        let (from, to) = self.ends();
        all.extend(self.find.hits[first..].iter().take_while(|hit| hit.line == line).map(|hit| {
            let now = (from, to) == (Caret { line, at: hit.from }, Caret { line, at: hit.to });
            (hit.from, hit.to, if now { "is-hit is-now" } else { "is-hit" })
        }));
        // The same word somewhere else, while one is marked.
        if from.line == to.line && from.at < to.at && !self.find.open {
            let own = self.sheet.between(from, to);
            if own.chars().all(|letter| letter.is_alphanumeric() || letter == '_') {
                let says = self.sheet.line(line);
                all.extend(says.match_indices(&own).map(|(at, _)| text::letters(&says[..at])).filter(|at| (line, *at) != (from.line, from.at)).map(|at| (at, at + to.at - from.at, "is-same")));
            }
        }
        if let Some((a, b)) = self.pair {
            all.extend([a, b].into_iter().filter(|spot| spot.line == line).map(|spot| (spot.at, spot.at + 1, "is-pair")));
        }
        all.extend(self.problems.iter().filter(|own| own.line == line).map(|own| {
            let (a, b) = if own.from < own.to { (own.from, own.to.min(long)) } else { (self.sheet.margin(line).unwrap_or(0), long) };
            (a.min(long), b, class_of(own.tone))
        }));
        all.retain(|(from, to, _)| from < to);
        all
    }

    fn letters(&self, line: usize) -> Vec<Node<EditorMsg>> {
        let over = self.over(line);
        let mut nodes = Vec::new();
        let mut at = 0;
        for (look, part) in self.sheet.colours(&self.tongue, line) {
            let long = text::letters(part);
            let mut cuts: Vec<usize> = over.iter().flat_map(|(a, b, _)| [*a, *b]).filter(|cut| (at + 1..at + long).contains(cut)).collect();
            cuts.extend([at, at + long]);
            cuts.sort_unstable();
            cuts.dedup();
            for pair in cuts.windows(2) {
                let (from, to) = (pair[0], pair[1]);
                let mut class = look.class().to_owned();
                for (_, _, own) in over.iter().filter(|(a, b, _)| *a <= from && to <= *b) {
                    class.push_str(if class.is_empty() { "" } else { " " });
                    class.push_str(own);
                }
                let says = &part[text::bytes(part, from - at)..text::bytes(part, to - at)];
                if class.is_empty() && look == Look::Plain {
                    class = "is-rest".into();
                }
                nodes.push(text(class, says));
            }
            at += long;
        }
        nodes
    }

    fn line(&self, nth: usize) -> Node<EditorMsg> {
        let line = self.lines[nth];
        let own = self.sheet.line(line);
        let folded = self.folded.contains(&line);
        let here = line == self.to.line && !self.is_marked();
        let step = self.step();
        // An empty line shows the margin of what it stands in.
        let deep = self.sheet.depth(line, step).unwrap_or_else(|| (line + 1..self.sheet.len()).take(40).find_map(|next| self.sheet.depth(next, step)).unwrap_or(0));
        boxed(format!("tv-editor__line{}{}", if here { " is-here" } else { "" }, if folded { " is-folded" } else { "" }))
            .key(line as u64)
            .attr("line", line.to_string())
            .place(self.top_of(nth))
            .place(Place::Var("--deep", (deep / step + usize::from(deep % step > 0)).to_string()))
            .leaves(if self.settles { 120 } else { 0 })
            .all(self.letters(line))
            .maybe(own.is_empty().then(|| Node::new(Kind::Break, "")))
    }

    fn number(&self, nth: usize) -> Node<EditorMsg> {
        let line = self.lines[nth];
        let step = self.step();
        let folded = self.folded.contains(&line);
        let next = (line + 1..self.sheet.len()).take(200).find_map(|next| self.sheet.depth(next, step));
        let folds = self.sheet.depth(line, step).is_some_and(|own| next.is_some_and(|next| next > own));
        let worst = self.problems.iter().filter(|own| own.line == line).map(|own| own.tone).min_by_key(|tone| match tone {
            Tone::Bad => 0,
            Tone::Warn => 1,
            _ => 2,
        });
        let says: Vec<&str> = self.problems.iter().filter(|own| own.line == line).map(|own| &*own.says).collect();
        let fold = folds.then(|| {
            Node::new(Kind::Button, if folded { "tv-editor__fold is-shut" } else { "tv-editor__fold" })
                .attr("aria-expanded", if folded { "false" } else { "true" })
                .attr("aria-label", self.t(if folded { "code.unfold" } else { "code.fold" }))
                .attr("tabindex", "-1")
                .attr("keeps", "cursor")
                .child(icon("chevron-down"))
                .sends(On::Press, EditorMsg::Fold(line))
        });
        boxed(format!("tv-editor__nth{}{}{}", if line == self.to.line { " is-here" } else { "" }, if worst.is_some() { " " } else { "" }, worst.map_or("", class_of)))
            .key(line as u64)
            .place(self.top_of(nth))
            .leaves(if self.settles { 120 } else { 0 })
            .attr_if(!says.is_empty(), "title", says.join("\n"))
            .child(text("tv-editor__number", (line + 1).to_string()))
            .maybe(fold)
    }

    fn body(&self) -> Node<EditorMsg> {
        let drawn = self.drawn();
        let place = |at: Caret| format!("{}:{}", at.line, at.at);
        let slides = self.lets_out;
        let reads = self.reads;
        let writing = Node::new(Kind::Writing, "tv-editor__lines tv-code")
            .key("lines")
            .attr("contenteditable", "true")
            .attr("role", "textbox")
            .attr("aria-multiline", "true")
            .attr_if(reads, "aria-readonly", "true")
            .attr_if(reads, "inputmode", "none")
            .attr("aria-label", self.name.clone().unwrap_or_else(|| self.t("code.code").into()))
            .attr("spellcheck", "false")
            .attr("autocorrect", "off")
            .attr("autocapitalize", "off")
            .attr("marks", format!("{},{}", place(self.from), place(self.to)))
            .on(On::Write, |event| event.write.clone().map(|own| EditorMsg::Write { own, phase: event.phase, touch: event.touch }))
            .on(On::Key, move |event| {
                let name = event.text.to_lowercase();
                let own = EditorMsg::Key { name: name.clone(), shift: event.shift, command: event.command, alt: event.alt };
                if event.command {
                    return match (name.as_str(), event.shift) {
                        ("z", false) => Some(EditorMsg::Undo),
                        ("z", true) | ("y", _) => Some(EditorMsg::Redo),
                        ("f", false) => Some(EditorMsg::Find { replaces: event.alt }),
                        ("h", false) => Some(EditorMsg::Find { replaces: true }),
                        ("g", back) => Some(EditorMsg::FindNext { back }),
                        ("s", false) => Some(EditorMsg::Save),
                        ("k", true) | ("a" | "/" | "[" | "]", _) | ("arrowup" | "arrowdown" | "home" | "end" | "enter", _) => Some(own),
                        _ => None,
                    };
                }
                match name.as_str() {
                    "f3" => Some(EditorMsg::FindNext { back: event.shift }),
                    "tab" if slides || reads => None,
                    "tab" if event.alt => None,
                    "escape" if slides => None,
                    "arrowup" | "arrowdown" | "pageup" | "pagedown" | "home" | "end" | "tab" | "escape" => Some(own),
                    _ => None,
                }
            })
            .all(drawn.iter().map(|nth| self.line(*nth)));
        let numbers = boxed("tv-editor__numbers").attr("aria-hidden", "true").all(drawn.iter().map(|nth| self.number(*nth)));
        let columns = self.columns();
        let sheet = boxed("tv-editor__sheet")
            .place(Place::H(self.many_rows() as f64 * self.letter.1))
            .place(Place::Var("--gutter", format!("{}px", self.gutter())))
            .place(Place::Var("--wide", if columns == usize::MAX { (self.widest + 1).to_string() } else { columns.to_string() }))
            .place(Place::Var("--step", self.step().to_string()))
            .child(numbers)
            .child(writing);
        boxed("tv-editor__scroll")
            .key("scroll")
            .place(Place::Var("--gutter", format!("{}px", self.gutter())))
            .on(On::Scroll, |event| event.own.then_some(EditorMsg::Scrolled(event.y)))
            .on(On::Resize, |event| Some(EditorMsg::Sized(event.width, event.height)))
            .child(sheet)
            .child(text("tv-editor__probe", "0".repeat(PROBE)).attr("aria-hidden", "true").on(On::Resize, |event| Some(EditorMsg::Letter(event.width / PROBE as f64, event.height))))
    }

    // ---- the bar that finds -----------------------------------------------------------

    fn finder(&self) -> Node<EditorMsg> {
        let find = &self.find;
        let (from, to) = self.ends();
        let many = find.hits.len();
        let count = match find.at(from, to) {
            _ if find.says.is_empty() => String::new(),
            _ if find.bad => self.t("code.find.bad").into(),
            _ if many == 0 => self.t("code.find.none").into(),
            Some(nth) => self.locale.with("code.find.of", &[&(nth + 1).to_string(), &if many == find::MOST { format!("{many}+") } else { many.to_string() }]),
            None => self.locale.with("code.find.of", &["0", &many.to_string()]),
        };
        let how = |own: How, says: &'static str, key: &'static str, on: bool| {
            Node::new(Kind::Button, if on { "tv-editor__how is-on" } else { "tv-editor__how" })
                .attr("aria-pressed", if on { "true" } else { "false" })
                .attr("aria-label", self.t(key))
                .attr("title", self.t(key))
                .says(says)
                .sends(On::Press, EditorMsg::FindHow(own))
        };
        let mut asked = Field::new(self.t("code.find"), find.says.as_str()).hint(self.t("code.find")).icon("search").wrong(find.bad).node(Some("asked"), |says| EditorMsg::FindSays(says.to_owned()), None);
        asked = asked.child(text("tv-editor__count", count).attr("role", "status")).child(how(How::Exact, "Aa", "code.find.exact", find.exact)).child(how(How::Whole, "ab", "code.find.whole", find.whole)).child(how(How::Pattern, ".*", "code.find.pattern", find.pattern));
        let quiet = |glyph: &'static str, key: &'static str, off: bool, message: EditorMsg| Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet).off(off).sends(message);
        let first = boxed("tv-editor__row")
            .on(On::Key, |event| (event.text == "Enter").then_some(EditorMsg::FindNext { back: event.shift }))
            .child(asked)
            .child(quiet("arrow-up", "code.find.back", many == 0, EditorMsg::FindNext { back: true }))
            .child(quiet("arrow-down", "code.find.next", many == 0, EditorMsg::FindNext { back: false }))
            .maybe((!self.reads).then(|| {
                let on = find.replaces;
                Button::new(self.t("code.replace")).icon("replace").bare().small().weight(Weight::Quiet).on(on).sends(EditorMsg::Find { replaces: !on }).attr("aria-pressed", if on { "true" } else { "false" })
            }))
            .child(quiet("x", "code.find.shut", false, EditorMsg::FindShut));
        let second = boxed(if find.replaces { "tv-editor__more" } else { "tv-editor__more is-shut" }).attr_if(!find.replaces, "inert", "").child(
            boxed("tv-editor__clip").child(
                boxed("tv-editor__row")
                    .on(On::Key, |event| (event.text == "Enter").then_some(EditorMsg::FindPut { all: event.command }))
                    .child(Field::new(self.t("code.with"), find.with.as_str()).hint(self.t("code.with")).icon("replace").node(Some("with"), |says| EditorMsg::FindWith(says.to_owned()), None))
                    .child(Button::new(self.t("code.replace")).small().off(many == 0).sends(EditorMsg::FindPut { all: false }))
                    .child(Button::new(self.t("code.replace.all")).small().off(many == 0).sends(EditorMsg::FindPut { all: true })),
            ),
        );
        boxed(if find.open { "tv-editor__find" } else { "tv-editor__find is-shut" })
            .key("find")
            .attr("role", "search")
            .attr_if(!find.open, "inert", "")
            .on(On::Key, |event| (event.text == "Escape").then_some(EditorMsg::FindShut))
            .child(boxed("tv-editor__clip").child(first).child(second))
    }

    // ---- around ----------------------------------------------------------------------------

    fn head(&self, name: &Str) -> Node<EditorMsg> {
        let quiet = |glyph: &'static str, key: &'static str, on: bool, message: EditorMsg| Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet).on(on).sends(message).attr_if(on, "aria-pressed", "true");
        boxed("tv-editor__head")
            .child(icon("file-code"))
            .child(text("tv-editor__name", name.clone()).attr("title", name.clone()))
            .maybe(self.is_changed().then(|| boxed("tv-editor__changed").attr("role", "img").attr("aria-label", self.t("note.changed")).attr("title", self.t("note.changed"))))
            .maybe(self.reads.then(|| text("tv-editor__reads", self.t("code.reads"))))
            .child(boxed("tv-space"))
            .child(quiet("search", "code.find", self.find.open, if self.find.open { EditorMsg::FindShut } else { EditorMsg::Find { replaces: false } }))
            .child(quiet("wrap", "code.wrap", self.wraps, EditorMsg::Wrap))
            .child(quiet("more", "code.more", self.open == Some(Open::More), EditorMsg::More).key("more").attr("aria-haspopup", "menu"))
            .maybe((!self.reads).then(|| Button::new(self.t("save")).small().busy(self.kept == Kept::Saving).off(!self.is_changed()).sends(EditorMsg::Save)))
    }

    fn foot(&self) -> Node<EditorMsg> {
        let (from, to) = self.ends();
        let marked = if from.line == to.line { to.at - from.at } else { text::letters(&self.sheet.between(from, to)) };
        let place = self.locale.with("code.place", &[&(self.to.line + 1).to_string(), &(self.column(self.to) + 1).to_string()]);
        let here = self.problems.iter().find(|own| own.line == self.to.line);
        let (bad, all) = (self.problems.iter().filter(|own| own.tone == Tone::Bad).count(), self.problems.len());
        let problems = (all > 0).then(|| {
            let counts = [("code.errors", bad), ("code.remarks", all - bad)];
            let says = counts.iter().filter(|(_, many)| *many > 0).map(|(key, many)| self.locale.count(key, *many)).collect::<Vec<_>>().join(", ");
            Node::new(Kind::Button, if bad > 0 { "tv-editor__said is-bad" } else { "tv-editor__said is-warn" })
                .attr("title", self.t("code.problem.next"))
                .child(boxed("tv-dot"))
                .child(text("", says))
                .sends(On::Press, EditorMsg::NextProblem)
        });
        boxed("tv-editor__foot")
            .child(Node::new(Kind::Button, "tv-editor__said is-place").key("place").attr("title", self.t("code.line.go")).attr("aria-haspopup", "dialog").says(place).sends(On::Press, EditorMsg::AskLine))
            .maybe((marked > 0).then(|| text("tv-editor__marked", self.locale.with("code.marked", &[&self.locale.number(marked as f64, 0)]))))
            .maybe(problems)
            .child(text("tv-editor__problem", here.map_or("".into(), |own| own.says.clone())).attr("role", "status"))
            .child(parts::kept(&self.locale, &self.kept, EditorMsg::Save))
            .child(text("tv-editor__language", self.locale.with("code.step", &[&self.step().to_string()])))
            .child(text("tv-editor__language", language_name(&self.language)))
    }

    /// The row over the keyboard of a phone.
    fn keys(&self) -> Node<EditorMsg> {
        let key = |glyph: &'static str, name: &'static str, message: EditorMsg| Button::new(self.t(name)).icon(glyph).bare().small().weight(Weight::Quiet).sends(message).attr("tabindex", "-1");
        boxed("tv-editor__keys")
            .attr("role", "toolbar")
            .attr("aria-label", self.t("code.keys"))
            .attr("keeps", "cursor")
            .child(key("undo", "note.undo", EditorMsg::Undo))
            .child(key("redo", "note.redo", EditorMsg::Redo))
            .child(key("indent", "code.indent", EditorMsg::Indent(true)))
            .child(key("outdent", "code.outdent", EditorMsg::Indent(false)))
            .all(HARD.iter().map(|says| Node::new(Kind::Button, "tv-editor__key").attr("tabindex", "-1").says(*says).sends(On::Press, EditorMsg::Type(says))))
    }

    fn opened(&self) -> Option<Node<EditorMsg>> {
        let pop = |anchor: &'static str, class: &'static str| Node::new(Kind::Overlay, class).key("over").attr("anchor", anchor).leaves(120).sends(On::Dismiss, EditorMsg::Shut);
        match self.open.as_ref()? {
            Open::More => {
                let does = |glyph: &'static str, key: &'static str, hint: &'static str, message: EditorMsg| parts::item(Some(glyph), self.t(key), "").maybe((!hint.is_empty()).then(|| text("tv-key", hint).attr("aria-hidden", "true"))).sends(On::Press, message);
                Some(
                    pop("more", "tv-pop tv-pop--menu")
                        .attr("role", "menu")
                        .attr("side", "end")
                        .maybe((!self.reads).then(|| does("replace", "code.replace", "Ctrl+H", EditorMsg::Find { replaces: true })))
                        .child(does("target", "code.line.go", "", EditorMsg::AskLine))
                        .child(does("collapse", "code.fold.all", "", EditorMsg::FoldAll(true)))
                        .child(does("maximize", "code.unfold.all", "", EditorMsg::FoldAll(false)))
                        .child(does("copy", "code.copy", "", EditorMsg::CopyAll)),
                )
            }
            Open::Line(says) => {
                let wrong = !says.is_empty() && says.trim().parse::<usize>().ok().is_none_or(|line| line == 0 || line > self.sheet.len());
                let hint = format!("1 – {}", self.sheet.len());
                Some(
                    pop("place", "tv-pop tv-pop--field tv-editor__goes")
                        .attr("role", "dialog")
                        .attr("aria-label", self.t("code.line.go"))
                        .on(On::Key, |event| (event.text == "Enter").then_some(EditorMsg::LineDone))
                        .child(boxed("tv-pop__head").child(text("tv-pop__title", self.t("code.line.go"))))
                        .child(
                            boxed("tv-editor__row")
                                .child(Field::new(self.t("code.line"), says.as_str()).hint(hint).numeric(true).wrong(wrong).node(Some("asked-line"), |says| EditorMsg::LineSays(says.to_owned()), None))
                                .child(Button::new(self.t("code.line.go")).icon("arrow-right").bare().small().weight(Weight::Main).off(says.is_empty() || wrong).sends(EditorMsg::LineDone)),
                        ),
                )
            }
        }
    }

    pub(super) fn draw(&self) -> Node<EditorMsg> {
        let class = format!("tv-editor{}{}{}{}", if self.grows.is_some() { " is-growing" } else { "" }, if self.wraps { " is-wrapped" } else { "" }, if self.settles { " is-folding" } else { "" }, if self.reads { " is-read" } else { "" });
        let node = boxed(class).key("editor").attr("avoids", "keyboard");
        let node = match self.grows {
            Some((least, most)) => node.place(Place::Var("--rows", self.many_rows().clamp(least, most).to_string())),
            None => node,
        };
        node.maybe(self.name.as_ref().map(|name| self.head(name))).child(self.finder()).child(self.body()).child(self.keys()).maybe(self.grows.is_none().then(|| self.foot())).maybe(self.opened())
    }
}

/// The name people know it by.
fn language_name(language: &str) -> Str {
    let own = match language.to_lowercase().as_str() {
        "sql" => "SQL",
        "python" | "py" => "Python",
        "json" => "JSON",
        "yaml" | "yml" => "YAML",
        "toml" => "TOML",
        "javascript" | "js" => "JavaScript",
        "typescript" | "ts" => "TypeScript",
        "rust" | "rs" => "Rust",
        "csharp" | "cs" => "C#",
        "html" => "HTML",
        "xml" => "XML",
        "css" => "CSS",
        "shell" | "sh" | "bash" => "Shell",
        "markdown" | "md" => "Markdown",
        "gherkin" => "Gherkin",
        _ => return language.into(),
    };
    own.into()
}
