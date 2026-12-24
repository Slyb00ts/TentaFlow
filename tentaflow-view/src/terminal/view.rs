// =============================================================================
// File: tentaflow-view/src/terminal/view.rs
// Purpose: How the screen of a shell looks: its lines, the cursor, what happened to
//          the shell, and the keys a phone does not have.
// =============================================================================

use super::keys::Held;
use super::*;
use crate::data::Tone;
use crate::node::{boxed, icon, text, Kind, Node, On, Place};
use crate::parts::{self, Button, Weight};

const PROBE: usize = 40;
/// Name of the key, and what stands on it.
const TAPS: [(&str, &str); 6] = [("Escape", "Esc"), ("Tab", "Tab"), ("ArrowLeft", "arrow-left"), ("ArrowDown", "arrow-down"), ("ArrowUp", "arrow-up"), ("ArrowRight", "arrow-right")];
const SIGNS: [&str; 7] = ["/", "-", "|", "~", ".", "_", "*"];

impl Terminal {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn row(&self, nth: usize) -> Node<TerminalMsg> {
        let line = self.line(nth).expect("a line that is drawn");
        let here = self.caret();
        // The cursor may stand behind the last letter.
        let gap = if nth == here.line { here.at.saturating_sub(line.long()) } else { 0 };
        boxed("tv-term__line")
            .key(nth as u64)
            .attr("line", nth.to_string())
            .place(Place::Var("--y", format!("{}px", self.y(nth))))
            .all(line.lit(&[]))
            .maybe((gap > 0).then(|| text("", " ".repeat(gap))))
            .maybe((gap == 0 && line.long() == 0).then(|| Node::new(Kind::Break, "")))
    }

    fn body(&self) -> Node<TerminalMsg> {
        let place = |at: Caret| format!("{}:{}", at.line, at.at);
        let (from, to) = self.marked.unwrap_or((self.caret(), self.caret()));
        let marked = self.marked.is_some();
        let takes = self.takes();
        let lines = Node::new(Kind::Writing, "tv-term__lines")
            .key("lines")
            .attr("contenteditable", "true")
            .attr("role", "textbox")
            .attr("aria-multiline", "true")
            .attr("aria-label", self.name.clone())
            .attr_if(!takes, "aria-readonly", "true")
            .attr_if(!takes, "inputmode", "none")
            .attr("spellcheck", "false")
            .attr("autocorrect", "off")
            .attr("autocapitalize", "off")
            .attr("marks", format!("{},{}", place(from), place(to)))
            .on(On::Write, |event| event.write.clone().map(|own| TerminalMsg::Write { own, phase: event.phase }))
            .on(On::Key, move |event| {
                let held = Held { shift: event.shift, control: event.control, alt: event.alt };
                let name = event.text.to_lowercase();
                // Command is of the Mac; what it does belongs to the browser.
                if event.command && !event.control {
                    return (name == "a").then_some(TerminalMsg::MarkAll);
                }
                match name.as_str() {
                    "escape" if event.shift => return Some(TerminalMsg::Leave),
                    "c" if event.control && marked && !event.shift => return None,
                    "c" if event.control && event.shift => return Some(TerminalMsg::CopyMarked),
                    "v" if event.control && !event.alt => return None,
                    "insert" if event.shift => return None,
                    _ => {}
                }
                if !takes {
                    return None;
                }
                let name = event.text.clone();
                keys::code(&name, held, false).is_some().then_some(TerminalMsg::Key { name, held })
            })
            .all(self.drawn().into_iter().map(|nth| self.row(nth)));
        let cursor = self.cursor.filter(|_| takes || self.reads && self.shell == Shell::Runs).map(|(row, column)| {
            boxed(if self.beat { "tv-term__cursor is-beat" } else { "tv-term__cursor" })
                .key("cursor")
                .attr("aria-hidden", "true")
                .place(Place::Var("--y", format!("{}px", self.y(self.past.len() + row))))
                .place(Place::Var("--column", column.to_string()))
        });
        let sheet = boxed("tv-term__sheet")
            .place(Place::H(self.lies().1))
            .place(Place::Var("--columns", self.columns.to_string()))
            .child(lines)
            .maybe(cursor)
            .child(text("tv-term__probe", "0".repeat(PROBE)).attr("aria-hidden", "true").on(On::Resize, |event| Some(TerminalMsg::Letter(event.width / PROBE as f64, event.height))));
        boxed("tv-term__scroll")
            .key("scroll")
            .attr("follows", "end")
            .on(On::Scroll, |event| event.own.then_some(TerminalMsg::Scrolled { top: event.y, under: event.dy }))
            .on(On::Resize, |event| Some(TerminalMsg::Sized(event.width, event.height)))
            .child(boxed("tv-term__frame").child(sheet))
    }

    fn head(&self) -> Node<TerminalMsg> {
        let quiet = |glyph: &'static str, key: &'static str| Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet);
        boxed("tv-term__head")
            .child(icon("terminal"))
            .child(text("tv-term__name", self.name.clone()).attr("title", self.name.clone()))
            .maybe(self.says.as_ref().map(|says| text("tv-term__says", says.clone()).attr("title", says.clone())))
            .maybe(self.reads.then(|| text("tv-term__says", self.t("code.reads"))))
            .child(boxed("tv-space"))
            .maybe((!self.reads).then(|| Button::new(self.t("term.stop")).icon("stop").small().weight(Weight::Quiet).off(!self.takes()).sends(TerminalMsg::Stop).attr("title", "Ctrl+C")))
            .child(quiet("more", "code.more").on(self.more).sends(TerminalMsg::More).key("more").attr("aria-haspopup", "menu"))
    }

    /// What happened to the shell, when it is not simply there.
    fn news(&self) -> Option<Node<TerminalMsg>> {
        let (tone, says, does) = match &self.shell {
            Shell::Runs => return None,
            Shell::Opens => (Tone::Accent, self.t("term.opens").into(), None),
            Shell::Lost => (Tone::Warn, self.t("term.lost").into(), None),
            Shell::Ended(0) => (Tone::Plain, self.t("term.ended").into(), Some("term.again")),
            Shell::Ended(code) => (Tone::Warn, self.locale.with("term.ended.code", &[&code.to_string()]).into(), Some("term.again")),
            Shell::Failed(why) => (Tone::Bad, why.clone(), Some("term.again")),
        };
        let waits = matches!(self.shell, Shell::Opens | Shell::Lost);
        Some(
            boxed("tv-term__news")
                .key(tone.name())
                .attr("role", "status")
                .leaves(160)
                .child(if waits { parts::spinner() } else { boxed("tv-dot").attr("data-tone", tone.name()) })
                .child(text("tv-term__what", says))
                .maybe(does.filter(|_| !self.reads).map(|key| Button::new(self.t(key)).small().sends(TerminalMsg::Again))),
        )
    }

    fn question(&self) -> Option<Node<TerminalMsg>> {
        let says = self.asks.as_ref()?;
        let many = says.trim_end().lines().count();
        Some(
            boxed("tv-term__news is-question")
                .key("question")
                .attr("role", "alertdialog")
                .attr("aria-label", self.t("term.paste"))
                .leaves(160)
                .on(On::Key, |event| (event.text == "Escape").then_some(TerminalMsg::Paste(false)))
                .child(boxed("tv-dot").attr("data-tone", Tone::Warn.name()))
                .child(text("tv-term__what", self.locale.with("term.paste.many", &[&self.locale.count("out.lines", many)])))
                .child(Button::new(self.t("cancel")).small().weight(Weight::Quiet).sends(TerminalMsg::Paste(false)))
                .child(Button::new(self.t("term.paste")).small().weight(Weight::Main).sends(TerminalMsg::Paste(true)).key("paste")),
        )
    }

    /// The row over the keyboard of a phone.
    fn taps(&self) -> Node<TerminalMsg> {
        let key = |class: &'static str, name: &'static str| Node::new(Kind::Button, class).attr("tabindex", "-1").sends(On::Press, TerminalMsg::Tap(name));
        boxed("tv-term__keys")
            .attr("role", "toolbar")
            .attr("aria-label", self.t("term.keys"))
            .attr("keeps", "cursor")
            .child(Node::new(Kind::Button, if self.holds { "tv-term__key is-on" } else { "tv-term__key" }).attr("tabindex", "-1").attr("aria-pressed", if self.holds { "true" } else { "false" }).says("Ctrl").sends(On::Press, TerminalMsg::Hold))
            .child(key("tv-term__key", "^C").says("^C"))
            .all(TAPS.iter().map(|(name, says)| if says.starts_with("arrow") { key("tv-term__key", name).attr("aria-label", *name).child(icon(says)) } else { key("tv-term__key", name).says(*says) }))
            .all(SIGNS.iter().map(|says| key("tv-term__key", says).says(*says)))
    }

    fn menu(&self) -> Option<Node<TerminalMsg>> {
        let does = |glyph: &'static str, key: &'static str, hint: &'static str, message: TerminalMsg| parts::item(Some(glyph), self.t(key), "").maybe((!hint.is_empty()).then(|| text("tv-key", hint).attr("aria-hidden", "true"))).sends(On::Press, message);
        self.more.then(|| {
            Node::new(Kind::Overlay, "tv-pop tv-pop--menu")
                .key("over")
                .attr("anchor", "more")
                .attr("side", "end")
                .attr("role", "menu")
                .leaves(120)
                .sends(On::Dismiss, TerminalMsg::Shut)
                .child(does("copy", "code.copy", "", TerminalMsg::CopyAll))
                .maybe(self.takes().then(|| does("delete", "term.clear", "Ctrl+L", TerminalMsg::Clear)))
                .child(does("zoom-in", "term.bigger", "", TerminalMsg::Bigger(true)))
                .child(does("zoom-out", "term.smaller", "", TerminalMsg::Bigger(false)))
                .maybe(self.takes().then(|| does("logout", "term.leave", "Shift+Esc", TerminalMsg::Leave)))
        })
    }

    pub(super) fn draw(&self) -> Node<TerminalMsg> {
        let end = Button::new(self.t("out.end")).icon("arrow-down").small().sends(TerminalMsg::End);
        let node = boxed(if self.takes() || self.shell == Shell::Runs { "tv-term tv-inks" } else { "tv-term tv-inks is-still" }).key("terminal").attr("avoids", "keyboard");
        let node = match self.size {
            Some(size) => node.place(Place::Var("--tv-term-size", format!("{size}px"))),
            None => node,
        };
        node.child(self.head())
            .child(boxed("tv-term__body").child(self.body()).child(boxed(if self.away { "tv-term__end is-on" } else { "tv-term__end" }).attr_if(!self.away, "inert", "").child(end)))
            .maybe(self.question())
            .maybe(self.news())
            .maybe(self.takes().then(|| self.taps()))
            .maybe(self.menu())
    }
}
