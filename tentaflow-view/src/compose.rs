// =============================================================================
// File: tentaflow-view/src/compose.rs
// Purpose: The place where a message is written: text, files, speaking, and one
//          button that sends or, while somebody answers, stops. The owner gets
//          `say` with the text and the numbers of the files, `stop`, `speak`,
//          `hush`, and for the files `file`, `file-stop`, `file-remove`. A
//          button of the owner under the field tells `lead`.
// =============================================================================

use std::rc::Rc;

use crate::data::{Taken, Value, Wants};
use crate::files::{taking, Files, FilesMsg};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts::{Button, Weight};
use crate::run::{Control, Cx, Nested};
use crate::voice::{Dictation, VoiceMsg};

/// Longest message when the owner says nothing else.
const LONGEST: usize = 4096;
/// The counter turns yellow in the last quarter.
const NEAR: f64 = 0.75;

#[derive(Clone, Debug)]
pub enum ComposeMsg {
    Type(String),
    Send,
    Stop,
    Files(FilesMsg),
    /// Begins to listen, or ends.
    Speak,
    Voice(VoiceMsg),
    /// A sentence that was spoken.
    Said(String),
    Lead,
}

/// A message that was begun and not sent: its words and its files.
#[derive(Default)]
pub struct Draft {
    pub text: String,
    files: Option<Files>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.as_ref().is_none_or(Files::is_empty)
    }

    /// Files of a message that is not on the screen now, for what happens to them
    /// meanwhile.
    pub fn files(&mut self) -> Option<&mut Files> {
        self.files.as_mut()
    }
}

pub struct Compose {
    locale: Locale,
    text: String,
    hint: Str,
    longest: usize,
    files: Option<Nested<Files>>,
    speaks: bool,
    voice: Option<Nested<Dictation>>,
    /// What was spoken, sentence by sentence, for taking it back.
    said: Vec<String>,
    /// Somebody writes the answer; the button stops it.
    pub answers: bool,
    /// Somebody waits for these words; it is not a new message.
    pub asked: bool,
    /// One line and one button, for short tries.
    line: bool,
    /// Files of the message sent last, for the one who shows it.
    pub sent: Vec<Rc<Taken>>,
    /// What is to be known before writing: how many files, how large.
    about: Option<(&'static str, Str)>,
    /// A button of the owner, at the beginning of the line under the field.
    lead: Option<(&'static str, Str)>,
}

impl Compose {
    pub fn new(locale: Locale) -> Compose {
        let hint = locale.t("compose.hint").into();
        Compose { locale, text: String::new(), hint, longest: LONGEST, files: None, speaks: false, voice: None, said: Vec::new(), answers: false, asked: false, line: false, sent: Vec::new(), about: None, lead: None }
    }

    pub fn hint(mut self, hint: &str) -> Compose {
        self.hint = hint.into();
        self
    }

    pub fn longest(mut self, letters: usize) -> Compose {
        self.longest = letters;
        self
    }

    /// Files can be added to a message.
    pub fn files(mut self, wants: Wants) -> Compose {
        self.files = Some(Nested::new("files", Files::new(wants.many(), self.locale.clone())));
        self
    }

    pub fn spoken(mut self) -> Compose {
        self.speaks = true;
        self
    }

    pub fn line(mut self) -> Compose {
        self.line = true;
        self
    }

    /// One line under the field.
    pub fn about(mut self, glyph: &'static str, says: &str) -> Compose {
        self.about = Some((glyph, says.into()));
        self
    }

    pub fn lead(mut self, glyph: &'static str, label: &str) -> Compose {
        self.lead = Some((glyph, label.into()));
        self
    }

    /// Puts another begun message here and gives away the one that was.
    pub fn swap(&mut self, draft: Draft) -> Draft {
        self.said.clear();
        let text = std::mem::replace(&mut self.text, draft.text);
        let files = self.files.as_mut().map(|own| {
            let empty = own.control.another();
            std::mem::replace(&mut own.control, draft.files.unwrap_or(empty))
        });
        Draft { text, files }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_hint(&mut self, hint: &str) {
        self.hint = hint.into();
    }

    pub fn with(mut self, text: &str) -> Compose {
        self.text = text.to_owned();
        self
    }

    /// Which files can be added, and whether some are held over it right now.
    pub fn wanted(&self) -> Option<(&Wants, bool)> {
        self.files.as_ref().map(|files| (files.control.wanted(), files.control.is_held()))
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    fn letters(&self) -> usize {
        self.text.trim().chars().count()
    }

    fn arrived(&self) -> bool {
        self.files.as_ref().is_some_and(|files| files.control.arrived().next().is_some())
    }

    /// Why it cannot go yet; `None` when it can.
    fn keeps(&self) -> Option<&'static str> {
        if self.files.as_ref().is_some_and(|files| !files.control.is_quiet()) {
            Some("compose.files")
        } else if self.letters() > self.longest {
            Some("compose.long")
        } else if self.is_empty() && !self.arrived() {
            Some("compose.empty")
        } else {
            None
        }
    }

    fn send(&mut self, cx: &mut Cx<ComposeMsg>) {
        if self.answers || self.keeps().is_some() {
            return;
        }
        let text = std::mem::take(&mut self.text).trim().to_owned();
        let files = self.files.as_mut().map(|files| files.control.give()).unwrap_or_default();
        self.said.clear();
        if self.voice.take().is_some() {
            cx.emit("hush", Vec::new());
        }
        let ids: Vec<Str> = files.iter().map(|(id, _)| id.to_string().into()).collect();
        self.sent = files.into_iter().map(|(_, file)| file).collect();
        cx.emit("say", vec![("text".into(), Value::Text(text.into())), ("files".into(), Value::Many(ids.into()))]);
        cx.focus("text");
    }

    fn files_told(&mut self, message: FilesMsg, cx: &mut Cx<ComposeMsg>) {
        let Some(files) = &mut self.files else { return };
        for (name, data) in files.update(message, cx, ComposeMsg::Files) {
            match name {
                "send" => cx.emit("file", data),
                "stop" => cx.emit("file-stop", data),
                "remove" => cx.emit("file-remove", data),
                _ => {}
            }
        }
    }

    fn voice_told(&mut self, message: VoiceMsg, cx: &mut Cx<ComposeMsg>) {
        let Some(voice) = &mut self.voice else { return };
        let told = voice.update(message, cx, ComposeMsg::Voice);
        for (name, _) in told {
            match name {
                "stop" | "close" => {
                    self.voice = None;
                    self.said.clear();
                    cx.emit("hush", Vec::new());
                    cx.focus("text");
                }
                "undo" => {
                    if let Some(last) = self.said.pop() {
                        if let Some(short) = self.text.strip_suffix(&last) {
                            self.text = short.to_owned();
                        }
                    }
                    self.can_undo(cx);
                }
                name => cx.emit(name, Vec::new()),
            }
        }
    }

    fn can_undo(&mut self, cx: &mut Cx<ComposeMsg>) {
        let can = !self.said.is_empty();
        if let Some(voice) = &mut self.voice {
            voice.update(VoiceMsg::CanUndo(can), cx, ComposeMsg::Voice);
        }
    }

    // ---- view -----------------------------------------------------------------

    fn area(&self) -> Node<ComposeMsg> {
        let area = Node::new(Kind::Area, "tv-write__area")
            .key("text")
            .attr("rows", "1")
            .attr("value", self.text.as_str())
            .attr("placeholder", self.hint.clone())
            .attr("aria-label", self.hint.clone())
            // Enter comes here instead of beginning a new line.
            .attr("enter", "sends")
            .on(On::Input, |event| Some(ComposeMsg::Type(event.text.clone())))
            .on(On::Key, |event| (event.text == "Enter" && !event.shift && !event.alt).then_some(ComposeMsg::Send));
        // The same words lie under the field and give it its height.
        boxed("tv-write__field").attr("data-grows", self.text.as_str()).child(area)
    }

    fn go(&self) -> Node<ComposeMsg> {
        let t = |key| self.locale.t(key);
        if self.answers {
            let button = Button::new(t("compose.stop")).icon("stop").bare().weight(Weight::Main).sends(ComposeMsg::Stop);
            return Compose::last(button).key("stop");
        }
        let keeps = self.keeps();
        let label = t(if self.asked { "compose.answer" } else { "compose.send" });
        let button = Button::new(label).weight(Weight::Main).off(keeps.is_some());
        let button = if self.line || self.asked { button } else { button.bare() };
        let button = if self.asked { button } else { button.icon("send") };
        let node = button.sends(ComposeMsg::Send).key("send");
        let node = if self.line { node } else { Compose::last(node) };
        match keeps.filter(|why| *why != "compose.empty") {
            Some(why) => node.attr("title", t(why)),
            None => node,
        }
    }

    /// The button at the end of the line has a size of its own.
    fn last(button: Node<ComposeMsg>) -> Node<ComposeMsg> {
        let class = format!("{} tv-write__go", button.class);
        button.with_class(class)
    }

    fn below(&self) -> Node<ComposeMsg> {
        let t = |key| self.locale.t(key);
        let letters = self.letters();
        let share = letters as f64 / self.longest as f64;
        let tone = if letters > self.longest { " is-over" } else if share >= NEAR { " is-near" } else { "" };
        let key = |name: &'static str| text("tv-key", name);
        let lead = self.lead.as_ref().map(|(glyph, label)| Node::new(Kind::Button, "tv-write__lead").child(icon(glyph)).child(text("", label.clone())).sends(On::Press, ComposeMsg::Lead));
        boxed("tv-write__below")
            .maybe(lead)
            .child(boxed("tv-write__key").child(key("Enter")).child(text("", format!(" {}", t("compose.key.send")))))
            .child(boxed("tv-write__key").child(key("Shift")).child(text("", "+")).child(key("Enter")).child(text("", format!(" {}", t("compose.key.line")))))
            .child(text(format!("tv-write__count{tone}"), self.locale.with("compose.count", &[&letters.to_string(), &self.longest.to_string()])))
    }
}

impl Control for Compose {
    type Msg = ComposeMsg;

    fn view(&self) -> Node<ComposeMsg> {
        if self.line {
            return boxed("tv-write-line").child(boxed("tv-field").child(self.area())).child(self.go());
        }
        let t = |key| self.locale.t(key);
        let attach = self.files.as_ref().map(|files| {
            let button = Node::new(Kind::Button, "tv-btn tv-btn--quiet is-bare").attr("aria-label", t("compose.file")).attr("title", t("compose.file")).child(icon("paperclip"));
            taking(button, files.control.wanted(), |held| ComposeMsg::Files(FilesMsg::Held(held)), |files| ComposeMsg::Files(FilesMsg::Take(files)))
        });
        let speak = self.speaks.then(|| Button::new(t(if self.voice.is_some() { "voice.stop" } else { "voice.start" })).icon("mic").bare().weight(Weight::Quiet).on(self.voice.is_some()).sends(ComposeMsg::Speak));
        let class = if self.asked { "tv-write is-asked" } else if self.wanted().is_some_and(|(_, held)| held) { "tv-write is-over" } else { "tv-write" };
        let all = match self.wanted() {
            Some((wants, _)) => taking(boxed("tv-write-all"), wants, |held| ComposeMsg::Files(FilesMsg::Held(held)), |files| ComposeMsg::Files(FilesMsg::Take(files))),
            None => boxed("tv-write-all"),
        };
        all.maybe(self.files.as_ref().and_then(|files| files.control.pieces()).map(|pieces| pieces.named("files").map(ComposeMsg::Files)))
            .child(
                boxed(class)
                    .maybe(self.voice.as_ref().map(|voice| voice.view(ComposeMsg::Voice)))
                    .child(boxed("tv-write__line").maybe(attach).child(self.area()).maybe(speak).child(self.go())),
            )
            .maybe(self.about.as_ref().map(|(glyph, says)| boxed("tv-write__about").child(icon(glyph)).child(text("", says.clone()))))
            .child(self.below())
    }

    fn update(&mut self, message: ComposeMsg, cx: &mut Cx<ComposeMsg>) {
        match message {
            ComposeMsg::Type(text) => {
                self.text = text;
                // What was spoken cannot be told from what was typed any more.
                if !self.said.is_empty() {
                    self.said.clear();
                    self.can_undo(cx);
                }
            }
            ComposeMsg::Send => self.send(cx),
            ComposeMsg::Stop => cx.emit("stop", Vec::new()),
            ComposeMsg::Lead => cx.emit("lead", Vec::new()),
            ComposeMsg::Files(message) => self.files_told(message, cx),
            ComposeMsg::Speak => {
                if self.voice.take().is_some() {
                    self.said.clear();
                    cx.emit("hush", Vec::new());
                } else {
                    self.voice = Some(Nested::new("voice", Dictation::new(self.locale.clone()).small()));
                    cx.emit("speak", Vec::new());
                }
                cx.focus("text");
            }
            ComposeMsg::Voice(message) => self.voice_told(message, cx),
            ComposeMsg::Said(says) => {
                let gap = if self.text.is_empty() || self.text.ends_with(char::is_whitespace) { "" } else { " " };
                let added = format!("{gap}{says}");
                self.text.push_str(&added);
                self.said.push(added);
                self.can_undo(cx);
            }
        }
    }
}
