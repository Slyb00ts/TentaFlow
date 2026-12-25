// =============================================================================
// File: tentaflow-console/src/chat/shows.rs
// Purpose: How a message of a conversation looks: what there is to say about it
//          besides its words, and what a person can do about it now.
// =============================================================================

use tentaflow_view::data::Taken;
use tentaflow_view::talk::{Act, Aside, Paper, Remark, Speech};
use tentaflow_view::{Locale, Tone};

use super::kept::{Check, Conversation, Kind, Message, WithoutTools};
use super::tools::split;

/// What a person can do about an answer. The names are those of `act` the
/// conversation tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    Repeat,
    Resume,
    /// The question never got to the server; it goes as it was.
    Resend,
    /// It cannot be executed again, so it is asked as a new one.
    Anew,
    Check,
}

impl Does {
    pub const ALL: [Does; 5] = [Does::Repeat, Does::Resume, Does::Resend, Does::Anew, Does::Check];

    pub fn name(self) -> &'static str {
        match self {
            Does::Repeat => "repeat",
            Does::Resume => "resume",
            Does::Resend => "resend",
            Does::Anew => "anew",
            Does::Check => "check",
        }
    }

    fn act(self, locale: &Locale) -> Act {
        let (glyph, says) = match self {
            Does::Repeat => ("refresh", "chat.repeat"),
            Does::Resume => ("play", "chat.resume"),
            Does::Resend => ("send", "chat.resend"),
            Does::Anew => ("send", "chat.anew"),
            Does::Check => ("refresh", "chat.check"),
        };
        Act::new(self.name(), glyph, locale.t(says))
    }
}

/// Other things that can be pressed beside a message.
pub const RUN: &str = "run";
pub const PICTURE: &str = "picture";
pub const SAVE: &str = "save ";
pub const OPEN: &str = "open ";

/// Sentences one after another; the empty ones are left out.
fn sentences(all: &[&str]) -> String {
    all.iter().filter(|one| !one.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

pub struct Shows<'a> {
    pub locale: &'a Locale,
    /// The person may look at what was recorded of an execution.
    pub runs: bool,
    /// Whether the very file of a picture is still here.
    pub has: &'a dyn Fn(&str) -> bool,
}

impl Shows<'_> {
    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    /// Only the last question can be executed again, and only one the server
    /// knows by its name. One that never got there is sent as it was. For any
    /// other the way to an answer is a new question.
    pub fn does(&self, conv: &Conversation, at: usize) -> Option<Does> {
        let own = conv.messages.get(at).filter(|own| !own.is_mine())?;
        if let Some(check) = own.check {
            return (check == Check::Failed).then_some(Does::Check);
        }
        let answer = &own.answer;
        if own.streaming || at + 1 != conv.messages.len() || answer.failed.as_ref().is_some_and(|failed| failed.last) {
            return None;
        }
        // The conversation keeps a small copy of a picture, and that is not what
        // the question was about.
        let question = conv.question(at)?;
        if question.picture.is_some_and(|picture| !(self.has)(&picture.id)) {
            return None;
        }
        Some(match () {
            () if answer.unsent => Does::Resend,
            () if answer.turn_id.is_none() || answer.past => Does::Anew,
            () if answer.failed.is_some() => Does::Resume,
            () => Does::Repeat,
        })
    }

    pub fn speech(&self, conv: &Conversation, at: usize) -> Speech {
        let own = &conv.messages[at];
        if own.is_mine() { self.mine(conv, at, own) } else { self.theirs(conv, at, own) }
    }

    fn mine(&self, conv: &Conversation, at: usize, own: &Message) -> Speech {
        let mut speech = Speech::mine(own.id, self.t("chat.you"), own.answer.ts, &own.answer.text);
        if let Some(picture) = &own.picture {
            let seen = (!picture.preview.is_empty()).then(|| picture.preview.as_str().into());
            speech = speech.file(Taken { ticket: 0, name: picture.name.as_str().into(), path: "".into(), size: 0.0, kind: "image/*".into(), picture: seen, is_folder: false });
            // A model gets a picture with its own question only, so a later one
            // does not reach back to it.
            let used = conv.messages.get(at + 1).is_some_and(|answer| !answer.streaming && answer.check.is_none() && self.does(conv, at + 1) != Some(Does::Resend));
            if used {
                speech = match (self.has)(&picture.id) {
                    true => speech.under(self.t("chat.picture.used"), vec![Act::new(PICTURE, "image", self.t("chat.picture.again"))]),
                    false => speech.under(self.t("chat.picture.used.pick"), Vec::new()),
                };
            }
        }
        own.attachments.iter().fold(speech, |speech, file| speech.file(Taken { ticket: 0, name: file.name.as_str().into(), path: "".into(), size: file.size, kind: "text/plain".into(), picture: None, is_folder: false }))
    }

    fn theirs(&self, conv: &Conversation, at: usize, own: &Message) -> Speech {
        let answer = &own.answer;
        let written = split(own.shown(), own.streaming);
        // Its whole text is tools written down.
        let only_tools = written.calls > 0 && written.rest.trim().is_empty();
        let mut speech = Speech::theirs(own.id, self.t("chat.it"), answer.ts, written.rest).whole(own.shown());
        if written.calls > 0 {
            speech = speech.aside(Aside {
                id: "tools".into(),
                title: self.locale.with("chat.tools.text", &[&written.calls.to_string()]).into(),
                about: sentences(&[self.t("chat.tools.about"), if self.runs { self.t("chat.tools.events") } else { "" }]).into(),
                text: written.notation.trim().into(),
                open: only_tools && !own.streaming,
            });
        }
        speech = match answer.without_tools {
            Some(WithoutTools::First) => speech.hint(Remark::new(Tone::Info, self.t("chat.tools.off"), self.t("chat.tools.off.about"))),
            Some(WithoutTools::Again) => speech.tag(self.t("chat.tools.off.short")),
            None => speech,
        };
        if own.streaming {
            return speech.writes(&own.status);
        }
        speech = self.papers(own, speech);
        // Until the server said what became of an answer, there is nothing else
        // to say or to do about it.
        if own.check == Some(Check::Asking) {
            return speech.asks(self.t("chat.check.asking"));
        }
        let does = self.does(conv, at);
        let state = self.state(own, does, only_tools);
        let is_plain = state.is_none();
        if let Some(state) = state {
            speech = speech.remark(match does {
                Some(does) => state.act(does.act(self.locale)),
                None => state,
            });
        }
        if own.repeat.is_some() && own.check.is_none() {
            speech = speech.remark(self.repeated(own));
        } else if is_plain && answer.unsaved {
            speech = speech.remark(Remark::new(Tone::Info, self.t("chat.outside.title"), self.t("chat.outside")));
        }
        if own.check.is_none() && answer.failed.is_none() {
            speech = self.speed(own, speech);
        }
        if self.runs && answer.run_id.is_some() {
            speech = speech.lead(Act::new(RUN, "clock-glance", self.t("chat.run")));
        }
        // What the notice offers already is not repeated here.
        match does {
            _ if !is_plain => speech,
            Some(Does::Repeat) => speech.act(Does::Repeat.act(self.locale).bare()),
            Some(Does::Anew) => speech.act(Does::Anew.act(self.locale).why(self.t("chat.anew.about"))),
            _ if at + 1 == conv.messages.len() => speech.act(Does::Repeat.act(self.locale).bare().off().why(self.t("chat.repeat.unavailable"))),
            _ => speech,
        }
    }

    fn papers(&self, own: &Message, speech: Speech) -> Speech {
        own.answer.documents.iter().enumerate().fold(speech, |speech, (nth, made)| {
            let mut acts = vec![Act::new(&format!("{SAVE}{nth}"), "download", self.t("chat.made.save")).main()];
            if made.format == "pdf" {
                acts.push(Act::new(&format!("{OPEN}{nth}"), "eye", self.t("chat.made.open")));
            }
            let about = [self.locale.bytes(made.size_bytes), made.purpose_name.clone()].into_iter().filter(|one| !one.is_empty()).collect::<Vec<_>>().join(" · ");
            speech.paper(Paper { kind: made.format.as_str().into(), name: made.file_name.as_str().into(), about: about.into(), acts })
        })
    }

    fn speed(&self, own: &Message, mut speech: Speech) -> Speech {
        let perf = own.answer.perf.unwrap_or_default();
        if perf.decode_tps > 0.0 {
            speech = speech.chip(Some("zap"), Tone::Accent, &format!("{} {}", rate(self.locale, perf.decode_tps), self.t("chat.pace.unit")));
        }
        if perf.ttft_ms > 0.0 {
            speech = speech.fact(&format!("{} {} ms", self.t("chat.first"), perf.ttft_ms.round()));
        }
        if perf.completion_tokens > 0.0 {
            speech = speech.fact(&format!("{} {}", perf.completion_tokens.round(), self.t("chat.tokens")));
        }
        if own.answer.late { speech.fact(self.t("chat.stored")) } else { speech }
    }

    /// What there is to say about an answer that is not simply there.
    fn state(&self, own: &Message, does: Option<Does>, only_tools: bool) -> Option<Remark> {
        let t = |key| self.t(key);
        let answer = &own.answer;
        match own.check {
            Some(Check::Running) => return Some(Remark::new(Tone::Info, t("chat.check.running"), t("chat.check.running.about"))),
            Some(Check::Failed) => return Some(Remark::new(Tone::Warn, t("chat.check.failed"), t("chat.check.failed.about"))),
            _ => {}
        }
        let after = sentences(&[if answer.unsaved { t("chat.outside") } else { "" }, if does == Some(Does::Anew) { t("chat.anew.about") } else { "" }]);
        let reason = answer.failed.as_ref().and_then(|failed| failed.reason.as_deref()).unwrap_or("");
        if answer.withheld {
            return Some(Remark::new(Tone::Warn, t("chat.withheld"), &sentences(&[t("chat.withheld.about"), &after])).glyph("lock"));
        }
        if answer.unsent {
            let tone = if answer.failed.is_some() { Tone::Bad } else { Tone::Info };
            return Some(Remark::new(tone, t("chat.unsent"), &sentences(&[reason, &after])));
        }
        if let Some(failed) = &answer.failed {
            let letters = answer.text.chars().count();
            let some = letters > 0;
            let why = match failed.kind {
                _ if !reason.is_empty() => reason,
                Kind::Unavailable => t("chat.off"),
                // It speaks of going on, which only some of these answers can do.
                Kind::Interrupted if some && does == Some(Does::Resume) => t("chat.interrupted"),
                Kind::Interrupted if !some => t("chat.interrupted.empty"),
                Kind::Empty if !some => t("chat.empty"),
                _ if some => t("chat.generic"),
                _ => t("chat.generic.empty"),
            };
            let title = if some { self.locale.with("chat.failed.after", &[&self.locale.count("chat.failed.after.n", letters)]) } else { t("chat.failed").into() };
            return Some(Remark::new(Tone::Bad, &title, &sentences(&[why, &after])));
        }
        if answer.stopped {
            return Some(Remark::new(Tone::Info, t("chat.stopped"), &after));
        }
        (only_tools && answer.documents.is_empty()).then(|| Remark::new(Tone::Warn, t("chat.tools.only"), &sentences(&[t("chat.tools.only.about"), &after])))
    }

    /// Why the answer above is not the new one that was asked for.
    fn repeated(&self, own: &Message) -> Remark {
        let repeat = own.repeat.as_ref().expect("it was asked again");
        let why = match (&repeat.reason, repeat.kind) {
            (Some(reason), _) => reason.as_str(),
            (_, Kind::Stopped) => self.t("chat.repeat.stopped"),
            (_, Kind::Interrupted) => self.t("chat.repeat.interrupted"),
            (_, Kind::Unavailable) => self.t("chat.off"),
            _ => self.t("chat.repeat.failed"),
        };
        let says = sentences(&[why, if own.answer.unsaved { self.t("chat.outside") } else { "" }]);
        let remark = Remark::new(if repeat.kind == Kind::Stopped { Tone::Info } else { Tone::Warn }, self.t(if repeat.other { "chat.repeat.other" } else { "chat.repeat.kept" }), &says);
        match repeat.run_id {
            Some(_) if self.runs => remark.act(Act::new(&format!("{RUN} again"), "clock-glance", self.t("chat.run"))),
            _ => remark,
        }
    }
}

/// One decimal, also when it is a zero: the number does not change its width.
pub fn rate(locale: &Locale, rate: f64) -> String {
    locale.number(rate, 1)
}
