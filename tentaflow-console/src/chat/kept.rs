// =============================================================================
// File: tentaflow-console/src/chat/kept.rs
// Purpose: The conversations of one person in one organization, as they are kept
//          in the place the program runs in, and what an answer in them is. The
//          form is the one of the chat in `www/js/lib/chat-history.js`, so both
//          read what the other has written.
// =============================================================================

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tentaflow_protocol::documents::GeneratedDocument;
use tentaflow_protocol::message_body::{AuthMeResponse, ChatTurnAnswer, ChatTurnState, ChatTurnStatus};

use crate::place::Place;

const OWNED: &str = "tentaflow_chat_conversations";
/// Older programs kept one list for everybody at this browser. It names no
/// owner, so it is not shown to anybody, and it is not taken away here either.
const SHARED: &str = "tentaflow_chat_conversations_v1";
/// Stands for words that were spoken until they are known.
pub const SPOKEN: &str = "🎤";

/// Under this name the conversations of the person are kept.
pub fn key_of(me: &AuthMeResponse) -> String {
    let hex: String = me.user_id.iter().map(|byte| format!("{byte:02x}")).collect();
    let org = me.org_id.as_deref().unwrap_or("");
    format!("{OWNED}:{org}:{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn is_not(yes: &bool) -> bool {
    !yes
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Text,
    Audio,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    /// Empty until the first question names it, or a person does.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub renamed: bool,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub mode: Mode,
    /// What another version of the program keeps here stays as it is.
    #[serde(flatten)]
    more: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    #[default]
    Text,
    Voice,
}

/// What is known of an answer whose end was not seen here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Check {
    /// The server is asked right now.
    Asking,
    /// It is still being written, in another window.
    Running,
    /// Nobody could say.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// One of the numbers of this window; no two messages share it.
    pub id: u64,
    pub role: Role,
    #[serde(flatten)]
    pub answer: Answer,
    #[serde(default, skip_serializing_if = "is_not")]
    pub streaming: bool,
    /// What is done for the answer right now.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<Check>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attached>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
    /// What the program asked by itself; no message shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// What stood here before the question was asked again, until the new answer
    /// is confirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<Answer>>,
    /// Why no new answer came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Repeat>,
    #[serde(flatten)]
    more: Map<String, Value>,
}

/// What an answer is, besides its place in the conversation. All of it goes when
/// the question is asked again, and all of it comes back when that brings nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Answer {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub documents: Vec<Made>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub perf: Option<Perf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The execution the answer came from, named here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub ts: i64,
    pub via: Via,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failed>,
    #[serde(skip_serializing_if = "is_not")]
    pub stopped: bool,
    /// It was stored before it was stopped.
    #[serde(skip_serializing_if = "is_not")]
    pub late: bool,
    /// The model will not see the question with this answer.
    #[serde(skip_serializing_if = "is_not")]
    pub unsaved: bool,
    /// The question never got to the server.
    #[serde(skip_serializing_if = "is_not")]
    pub unsent: bool,
    /// It was made from a document this person may not read any more.
    #[serde(skip_serializing_if = "is_not")]
    pub withheld: bool,
    /// The question cannot be executed again.
    #[serde(skip_serializing_if = "is_not")]
    pub past: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub without_tools: Option<WithoutTools>,
}

impl Answer {
    fn is_whole(&self) -> bool {
        self.failed.is_none() && !self.stopped && !self.withheld
    }
}

/// All of it has to be said once; a row of such answers repeats only a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WithoutTools {
    First,
    Again,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The line broke in the middle.
    Interrupted,
    Fault,
    /// There is nobody to answer.
    Unavailable,
    /// It ended without a word.
    Empty,
    /// Only of a question asked again: a person stopped it.
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub kind: Kind,
    /// In the words of the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Asked again, it would fail the same way.
    #[serde(default, rename = "final", skip_serializing_if = "is_not")]
    pub last: bool,
}

impl Failed {
    pub fn new(kind: Kind) -> Failed {
        Failed { kind, reason: None, last: false }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repeat {
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Another window has a newer answer, and that one is shown.
    #[serde(default, skip_serializing_if = "is_not")]
    pub other: bool,
}

/// How fast an answer came.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Perf {
    pub decode_tps: f64,
    pub ttft_ms: f64,
    pub completion_tokens: f64,
    pub prompt_tokens: f64,
    pub total_ms: f64,
}

/// A file an answer made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Made {
    pub id: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub size_bytes: f64,
    #[serde(default)]
    pub purpose_name: String,
}

pub fn made(documents: Vec<GeneratedDocument>) -> Vec<Made> {
    documents
        .into_iter()
        .map(|own| Made { id: own.id, file_name: own.file_name, format: own.format, title: own.title, size_bytes: own.size_bytes as f64, purpose_name: own.purpose_name.unwrap_or_default() })
        .collect()
}

/// A file sent with a question; it is a text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attached {
    pub name: String,
    #[serde(default)]
    pub size: f64,
    #[serde(default)]
    pub content: String,
    /// The text is all the bytes there were.
    #[serde(default, skip_serializing_if = "is_not")]
    pub exact: bool,
}

impl Attached {
    /// The very file that was sent; `None` when only its text is here. Older
    /// programs read a file loosely: the mark of the encoding was left out, and
    /// what was not UTF-8 became `\u{fffd}`.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        let whole = self.content.len() as f64 == self.size && (self.exact || !self.content.contains('\u{fffd}'));
        whole.then(|| self.content.clone().into_bytes())
    }
}

/// A picture sent with a question. Of the file only a small copy is kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preview: String,
    /// Who answers, when the model of the conversation cannot read it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}

impl Message {
    pub fn mine(id: u64, text: &str, at: i64) -> Message {
        Message { id, role: Role::User, answer: Answer { text: text.to_owned(), ts: at, ..Answer::default() }, streaming: false, status: String::new(), check: None, attachments: Vec::new(), picture: None, asked: None, previous: None, repeat: None, more: Map::new() }
    }

    /// An answer that is about to be written. The execution has a name before
    /// anything is sent, so what became of it can be asked even when not a word
    /// came back.
    pub fn answer(id: u64, turn: String, at: i64) -> Message {
        let mut own = Message { role: Role::Assistant, streaming: true, ..Message::mine(id, "", at) };
        own.answer.turn_id = Some(turn);
        own
    }

    pub fn is_mine(&self) -> bool {
        self.role == Role::User
    }

    /// What is on the screen. While a question is asked again its answer stays in
    /// sight until the new one has a first word.
    pub fn shown(&self) -> &str {
        match &self.previous {
            Some(previous) if self.answer.text.is_empty() => &previous.text,
            _ => &self.answer.text,
        }
    }

    /// Empties an answer to be written again; what it was stays beside it until
    /// the new one is confirmed.
    pub fn begin_repeat(&mut self, at: i64) {
        self.previous = Some(Box::new(std::mem::replace(&mut self.answer, Answer { ts: at, ..Answer::default() })));
        self.repeat = None;
    }

    /// Why no new answer came.
    fn outcome(&self) -> Repeat {
        let kind = match &self.answer.failed {
            Some(failed) => failed.kind,
            None if self.answer.stopped => Kind::Stopped,
            None => Kind::Fault,
        };
        Repeat { kind, reason: self.answer.failed.as_ref().and_then(|failed| failed.reason.clone()), run_id: self.answer.run_id.clone(), other: false }
    }

    /// Puts the earlier answer back.
    fn take_back(&mut self) {
        let Some(previous) = self.previous.take() else { return };
        let repeat = self.outcome();
        let failed = std::mem::replace(&mut self.answer, *previous).failed;
        if self.answer.is_whole() {
            self.repeat = Some(repeat);
        } else if failed.is_some() {
            self.answer.failed = failed;
        }
    }

    /// Nobody knows of an execution that answered the question, so what the reader
    /// saw decides: a whole answer gives way only to a whole one, a piece of one
    /// to a newer piece.
    fn end_repeat(&mut self) {
        let Some(previous) = &self.previous else { return };
        if self.answer.is_whole() || (!previous.is_whole() && (!self.answer.text.is_empty() || previous.text.is_empty())) {
            self.previous = None;
        } else {
            self.take_back();
        }
    }

    /// The stream of the answer is over, and the server said it is in the
    /// conversation.
    pub fn stands(&mut self) {
        let turn = self.answer.turn_id.clone().unwrap_or_default();
        self.apply(ChatTurnStatus { turn_id: turn.clone(), state: ChatTurnState::Answered, answer: Some(ChatTurnAnswer { turn_id: turn, run_id: None, stored: true, text: None, documents: Vec::new() }) });
    }

    /// Brings the answer to what the server knows of its execution. A stream shows
    /// only how far an answer got here; which one stands, and whether the model
    /// will see it, is decided there.
    pub fn apply(&mut self, status: ChatTurnStatus) {
        let ended = self.check.take().is_some();
        let answer = match status.state {
            ChatTurnState::Running => {
                self.check = Some(Check::Running);
                return;
            }
            ChatTurnState::Unknown => {
                // Executions are remembered for some time only, so a settled
                // answer that is missing there says nothing. One that has just
                // ended never reached the server.
                if ended && self.previous.is_some() {
                    self.take_back();
                } else if ended {
                    (self.answer.unsent, self.answer.unsaved) = (true, true);
                }
                return;
            }
            ChatTurnState::Answered if status.answer.as_ref().is_some_and(|answer| answer.stored) => status.answer,
            ChatTurnState::Withheld => status.answer,
            ChatTurnState::Unanswered | ChatTurnState::Answered => {
                self.end_repeat();
                self.answer.unsaved = true;
                return;
            }
        };
        // From here on one answer stands, or its text has to go: whatever else is
        // here gives way to it.
        let standing = answer.as_ref().map(|answer| answer.turn_id.clone()).or(self.answer.turn_id.clone());
        if self.previous.as_ref().is_some_and(|previous| previous.turn_id == standing) {
            let repeat = self.outcome();
            self.take_back();
            self.repeat = Some(repeat);
        } else if standing != self.answer.turn_id {
            // Another window asked the same question again.
            self.repeat = self.previous.is_some().then(|| Repeat { other: true, ..self.outcome() });
            let own = &mut self.answer;
            (own.turn_id, own.run_id, own.perf, own.late, own.without_tools) = (standing, None, None, false, None);
        } else if self.answer.stopped {
            self.answer.late = true;
        }
        self.previous = None;
        let withheld = status.state == ChatTurnState::Withheld;
        let own = &mut self.answer;
        (own.failed, own.stopped, own.unsent, own.withheld, own.unsaved) = (None, false, false, withheld, withheld);
        let Some(answer) = answer else {
            (own.text, own.documents, own.perf, own.late) = (String::new(), Vec::new(), None, false);
            return;
        };
        own.run_id = answer.run_id.or(own.run_id.take());
        if withheld {
            (own.text, own.documents, own.perf, own.late) = (String::new(), Vec::new(), None, false);
        } else if let Some(text) = answer.text {
            (own.text, own.documents) = (text, made(answer.documents));
        }
    }
}

impl Conversation {
    pub fn new(id: String, at: i64) -> Conversation {
        Conversation { id, title: String::new(), renamed: false, created_at: at, updated_at: at, messages: Vec::new(), mode: Mode::Text, more: Map::new() }
    }

    pub fn is_spoken(&self) -> bool {
        self.mode == Mode::Audio || self.messages.iter().any(|message| message.answer.via == Via::Voice)
    }

    /// The first question names it, when nobody else did.
    pub fn name_after(&mut self, question: &str) {
        if self.renamed || !self.title.is_empty() {
            return;
        }
        let line = question.split_whitespace().collect::<Vec<_>>().join(" ");
        let more = line.chars().count() > 40;
        self.title = line.chars().take(40).collect();
        if more {
            self.title.push('…');
        }
    }

    pub fn at(&self, id: u64) -> Option<usize> {
        self.messages.iter().position(|message| message.id == id)
    }

    pub fn message(&mut self, id: u64) -> Option<&mut Message> {
        self.messages.iter_mut().find(|message| message.id == id)
    }

    /// What the answer answers: the message before it, or what the program asked
    /// by itself. `None` when nobody knows what was said.
    pub fn question(&self, answer: usize) -> Option<Question> {
        let own = self.messages.get(answer)?;
        if let Some(asked) = &own.asked {
            return Some(Question { text: asked.clone(), attachments: Vec::new(), picture: None, own: true });
        }
        let before = self.messages.get(answer.checked_sub(1)?)?;
        (before.is_mine() && before.answer.text != SPOKEN).then(|| Question { text: before.answer.text.clone(), attachments: before.attachments.clone(), picture: before.picture.clone(), own: false })
    }
}

/// What is asked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Question {
    pub text: String,
    pub attachments: Vec<Attached>,
    pub picture: Option<Picture>,
    /// The program asks it by itself, and it is not shown.
    pub own: bool,
}

/// The list of conversations, and what of it nobody here can read.
#[derive(Default)]
pub struct Kept {
    key: String,
    pub all: Vec<Conversation>,
    /// They are of a newer program, or broken; they stay where they are.
    strange: Vec<Value>,
}

impl Kept {
    pub fn load(place: &dyn Place, key: String) -> Kept {
        let list: Vec<Value> = place.kept(&key).and_then(|says| serde_json::from_str(&says).ok()).unwrap_or_default();
        let mut kept = Kept { key, ..Kept::default() };
        for one in list {
            match serde_json::from_value::<Conversation>(one.clone()) {
                Ok(own) => kept.all.push(own),
                Err(_) => kept.strange.push(one),
            }
        }
        for own in &mut kept.all {
            // An empty conversation of an older program has the words "new
            // conversation" for its name, in the language of that day.
            if !own.renamed && own.messages.is_empty() {
                own.title.clear();
            }
            for message in own.messages.iter_mut().filter(|message| message.streaming) {
                // A window that was closed in the middle of an answer kept it like
                // this. The stream is gone, but the answer may have been stored,
                // or be written in another window: the server is asked.
                message.streaming = false;
                message.status.clear();
                message.answer.failed = Some(Failed::new(Kind::Interrupted));
                message.check = message.answer.turn_id.as_ref().map(|_| Check::Asking);
            }
        }
        kept.sort();
        kept
    }

    pub fn sort(&mut self) {
        self.all.sort_by_key(|own| std::cmp::Reverse(own.updated_at));
    }

    /// The first number no message has.
    pub fn next(&self) -> u64 {
        self.all.iter().flat_map(|own| &own.messages).map(|message| message.id).max().unwrap_or(0) + 1
    }

    fn write(&self, place: &dyn Place, all: &[&Conversation]) -> bool {
        #[derive(Serialize)]
        #[serde(untagged)]
        enum One<'a> {
            Own(&'a Conversation),
            Strange(&'a Value),
        }
        let list: Vec<One> = all.iter().map(|own| One::Own(own)).chain(self.strange.iter().map(One::Strange)).collect();
        serde_json::to_string(&list).is_ok_and(|says| place.keep(&self.key, &says))
    }

    /// Keeps the list. When there is no room, the small copies of pictures go
    /// first, all but those of the newest conversation, and only then the older
    /// half. Gives the names of the conversations that are gone.
    pub fn save(&mut self, place: &dyn Place) -> Vec<String> {
        if self.write(place, &self.all.iter().collect::<Vec<_>>()) {
            return Vec::new();
        }
        let newest = self.all.iter().max_by_key(|own| own.updated_at).map(|own| own.id.clone());
        for own in self.all.iter_mut().filter(|own| Some(&own.id) != newest.as_ref()) {
            for picture in own.messages.iter_mut().filter_map(|message| message.picture.as_mut()) {
                picture.preview.clear();
            }
        }
        if self.write(place, &self.all.iter().collect::<Vec<_>>()) {
            return Vec::new();
        }
        let mut recent: Vec<&Conversation> = self.all.iter().collect();
        recent.sort_by_key(|own| std::cmp::Reverse(own.updated_at));
        recent.truncate(self.all.len().div_ceil(2));
        if !self.write(place, &recent) {
            return Vec::new();
        }
        let stay: Vec<String> = recent.iter().map(|own| own.id.clone()).collect();
        let gone = self.all.iter().map(|own| own.id.clone()).filter(|id| !stay.contains(id)).collect();
        self.all.retain(|own| stay.contains(&own.id));
        gone
    }

    pub fn get(&self, id: &str) -> Option<&Conversation> {
        self.all.iter().find(|own| own.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Conversation> {
        self.all.iter_mut().find(|own| own.id == id)
    }

    /// Whether conversations from before accounts were told apart are still here.
    pub fn has_older(place: &dyn Place) -> bool {
        let list: Vec<Value> = place.kept(SHARED).and_then(|says| serde_json::from_str(&says).ok()).unwrap_or_default();
        list.iter().any(|one| one.get("messages").and_then(Value::as_array).is_some_and(|messages| !messages.is_empty()))
    }
}
