// A question keeps one answer, the one the server has; what is not sent waits
// where it was written; nobody sees what belongs to somebody else.

use std::rc::Rc;

use serde::Serialize;
use serde_json::{json, Value};
use tentaflow_protocol::image_apps::{NoReader, PictureModel};
use tentaflow_protocol::message_body::*;
use tentaflow_view::compose::ComposeMsg;
use tentaflow_view::data::Taken;
use tentaflow_view::files::FilesMsg;
use tentaflow_view::node::Key;
use tentaflow_view::paper::Desk;
use tentaflow_view::talk::TalkMsg;
use tentaflow_view::{Control, Cx, Locale, Node};

use crate::chat::kept::{key_of, Check, Kind, Message};
use crate::chat::{Chat, ChatMsg};
use crate::link::Server;
use crate::place::{Opened, Place, Stir};
use crate::play::{Asked, Back, Stage};
use crate::screen::Screen;
use crate::words::WORDS;

/// A screen, with the program around it.
struct Seat<S>(S);

enum SeatMsg<M> {
    Begin,
    Away,
    Back,
    Leaves,
    Own(M),
}

impl<S: Screen> Control for Seat<S> {
    type Msg = SeatMsg<S::Msg>;

    fn view(&self) -> Node<Self::Msg> {
        self.0.view().map(SeatMsg::Own)
    }

    fn update(&mut self, message: Self::Msg, cx: &mut Cx<Self::Msg>) {
        cx.inside(SeatMsg::Own, |cx| match message {
            SeatMsg::Begin => self.0.begin(cx),
            SeatMsg::Away => self.0.away(cx),
            SeatMsg::Back => self.0.back(cx),
            SeatMsg::Leaves => self.0.leaves(cx),
            SeatMsg::Own(message) => self.0.update(message, cx),
        });
    }
}

const TURNS: [&str; 1] = ["ChatTurnsRequestBody"];
const ASKS: [&str; 1] = ["ChatStreamRequestBody"];
const SPEAKS: [&str; 1] = ["FlowInvokeRequestBody"];
const CHOSEN: [&str; 1] = ["MePreferencesGetRequestBody"];
const PARTS: [&str; 2] = ["DocumentsBody", "UploadChunkRequest"];
const DROPS: [&str; 2] = ["DocumentsBody", "UploadDiscardRequest"];
const READERS: [&str; 2] = ["ImageAppsBody", "ModelsRequest"];
const EVENTS: [&str; 2] = ["AgentsBody", "RunEventsSubscribeRequest"];

/// What the server knows of an execution, by its name.
type Knows = Box<dyn Fn(&str) -> ChatTurnStatus>;

struct Room {
    stage: Rc<Stage>,
    desk: Desk<Seat<Chat>>,
    me: AuthMeResponse,
    /// Questions that came to the server.
    sent: Vec<(ChatStreamRequest, Back)>,
    /// And those that were spoken.
    spoken: Vec<(FlowInvokeRequest, Back)>,
    /// The assistant the person chose.
    assistant: Option<String>,
    /// What it was asked about executions, and what it says of them; while it
    /// says nothing, the questions wait here.
    checks: Vec<ChatTurnsRequest>,
    knows: Option<Knows>,
    waits: Vec<Asked>,
    readers: Readers,
    parts: Vec<(String, Vec<u8>)>,
    dropped: Vec<String>,
    events: Vec<Back>,
    /// Parts of a picture are not answered.
    holds: bool,
    next: u32,
}

#[derive(Clone, Serialize)]
struct Readers {
    reads: bool,
    models: Vec<PictureModel>,
    refusal: Option<NoReader>,
}

#[derive(serde::Deserialize)]
struct Part {
    upload_id: String,
    #[serde(with = "serde_bytes")]
    bytes: Vec<u8>,
}

#[derive(Serialize)]
struct FlowList {
    flows: Vec<Value>,
}

fn who(byte: u8, rights: &[&str]) -> AuthMeResponse {
    AuthMeResponse { user_id: [byte; 16], username: "anna".into(), role: "user".into(), must_change_password: false, org_id: Some("org".into()), org_permissions: rights.iter().map(|own| (*own).to_owned()).collect(), ready_role: None }
}

fn stands(turn: &str, text: &str) -> Option<Knows> {
    let answer = ChatTurnAnswer { turn_id: turn.into(), run_id: None, stored: true, text: Some(text.into()), documents: Vec::new() };
    Some(Box::new(move |asked| ChatTurnStatus { turn_id: asked.into(), state: ChatTurnState::Answered, answer: Some(answer.clone()) }))
}

fn state(state: ChatTurnState) -> Option<Knows> {
    Some(Box::new(move |asked| ChatTurnStatus { turn_id: asked.into(), state, answer: None }))
}

/// One conversation with a question and this answer.
fn conv(answer: Value) -> Value {
    let mut own = json!({ "id": 2, "role": "assistant", "ts": 2 });
    own.as_object_mut().expect("an object").extend(answer.as_object().expect("an object").clone());
    json!([{ "id": "conv", "title": "conv", "updatedAt": 1, "mode": "text", "messages": [
        { "id": 1, "role": "user", "text": "whose address", "ts": 1, "attachments": [{ "name": "letter.txt", "content": "a letter", "size": 8, "exact": true }] },
        own,
    ] }])
}

fn good() -> Value {
    json!({ "text": "good answer", "turnId": "turn-1", "runId": "run-1" })
}

fn chunk(delta: &str) -> ChatStreamChunk {
    ChatStreamChunk { delta: delta.into(), run_id: None }
}

fn ending(stored: bool) -> ChatStreamEnd {
    ChatStreamEnd { prompt_tokens: 0, completion_tokens: 0, text: None, ttft_ms: 0, prefill_tps: 0.0, decode_tps: 0.0, total_ms: 0, documents: Vec::new(), stored }
}

impl Room {
    fn new(me: AuthMeResponse, kept: &Value) -> Room {
        let stage = Stage::new();
        stage.keep(&key_of(&me), &kept.to_string());
        Room::on(stage, me, stands("turn-1", "good answer"))
    }

    fn on(stage: Rc<Stage>, me: AuthMeResponse, knows: Option<Knows>) -> Room {
        let locale = Locale::new("pl").knows(&WORDS);
        let desk = Desk::new(Seat(Chat::new(Server::new(stage.clone()), &me, locale)));
        let readers = Readers { reads: true, models: Vec::new(), refusal: None };
        let mut room = Room { stage, desk, me, sent: Vec::new(), spoken: Vec::new(), assistant: None, checks: Vec::new(), knows, waits: Vec::new(), readers, parts: Vec::new(), dropped: Vec::new(), events: Vec::new(), holds: false, next: 0 };
        room.stage.run();
        room.desk.send(SeatMsg::Begin);
        room.goes();
        room
    }

    /// The same person comes back later.
    fn again(self, knows: Option<Knows>) -> Room {
        let Room { stage, me, desk, .. } = self;
        drop(desk);
        stage.run();
        stage.asked.borrow_mut().clear();
        Room::on(stage, me, knows)
    }

    /// Lets everything happen that can without the clock.
    fn goes(&mut self) {
        for _ in 0..6 {
            self.stage.run();
            self.desk.settle();
            let asked = std::mem::take(&mut *self.stage.asked.borrow_mut());
            for one in asked {
                self.serves(one);
            }
        }
    }

    fn serves(&mut self, one: Asked) {
        if let Some(own) = one.reads::<ChatStreamRequest>(&ASKS) {
            self.sent.push((own, one.back));
        } else if let Some(own) = one.reads::<FlowInvokeRequest>(&SPEAKS) {
            self.spoken.push((own, one.back));
        } else if one.is(&CHOSEN) {
            one.back.answers(&["MePreferencesGetResponseBody"], &MePreferencesGetResponse { email: None, language: Some("pl".into()), assistant: self.assistant.clone() });
        } else if let Some(own) = one.reads::<ChatTurnsRequest>(&TURNS) {
            match &self.knows {
                Some(knows) => {
                    let mut turns: Vec<ChatTurnStatus> = own.turn_ids.iter().map(|id| knows(id)).collect();
                    // The texts come only when they are asked for.
                    turns.iter_mut().filter(|_| !own.texts).filter_map(|own| own.answer.as_mut()).for_each(|answer| answer.text = None);
                    one.back.answers(&["ChatTurnsResponseBody"], &ChatTurnsResponse { turns });
                }
                None => self.waits.push(one),
            }
            self.checks.push(own);
        } else if one.is(&["FlowListRequest"]) {
            let flow = json!({ "id": "flow", "name": "Flow", "description": null, "created_at_epoch": 0, "updated_at_epoch": 0, "enabled": true, "is_default": true });
            one.back.answers(&["FlowListResponse"], &FlowList { flows: vec![flow] });
        } else if one.is(&READERS) {
            one.back.answers(&["ImageAppsBody", "ModelsResponse"], &self.readers);
        } else if let Some(own) = one.reads::<Part>(&PARTS) {
            self.parts.push((own.upload_id, own.bytes));
            if !self.holds {
                one.back.answers(&["DocumentsBody", "UploadChunkResponse"], &json!({}));
            }
        } else if let Some(own) = one.reads::<Value>(&DROPS) {
            self.dropped.push(own["upload_id"].as_str().unwrap_or("").into());
        } else if one.is(&EVENTS) {
            self.events.push(one.back);
        }
    }

    // ---- what the server says ------------------------------------------------------

    fn chunk(&mut self, piece: ChatStreamChunk) {
        self.sent.last().expect("a question").1.piece(&["ChatStreamChunkBody"], &piece);
        self.goes();
    }

    fn ends(&mut self, stored: bool) {
        self.sent.last().expect("a question").1.ends(&["ChatStreamEndBody"], &ending(stored));
        self.goes();
    }

    fn refuses(&mut self, says: &str) {
        self.sent.last().expect("a question").1.refuses(ProtocolErrorCode::Internal, says);
        self.goes();
    }

    /// The server finds out at last.
    fn tells(&mut self, knows: Option<Knows>) {
        self.knows = knows;
        for one in std::mem::take(&mut self.waits) {
            self.serves(one);
        }
        self.goes();
    }

    fn event(&mut self, event: AgentRunEvent) {
        self.events.last().expect("somebody listens").piece(&["AgentsBody", "RunEvent"], &event);
        self.goes();
    }

    /// A piece of an answer that is spoken.
    fn aloud(&mut self, piece: FlowInvokeChunk) {
        self.spoken.last().expect("a question").1.piece(&["FlowInvokeChunkBody"], &piece);
        self.goes();
    }

    fn done(&mut self, end: FlowInvokeEnd) {
        self.spoken.last().expect("a question").1.ends(&["FlowInvokeEndBody"], &end);
        self.goes();
    }

    /// The line broke, and the program knows.
    fn breaks(&mut self) {
        self.stage.opens.set(false);
        let back = self.spoken.last().map(|own| &own.1).or(self.sent.last().map(|own| &own.1));
        back.expect("a line").breaks(1006);
        self.goes();
        self.desk.send(SeatMsg::Away);
        self.goes();
    }

    fn returns(&mut self) {
        self.stage.opens.set(true);
        self.stage.pass(3_000.0);
        self.desk.send(SeatMsg::Back);
        self.goes();
    }

    // ---- what a person does --------------------------------------------------------

    fn button(&self, label: &str) -> Option<u32> {
        let paper = &self.desk.paper;
        ["tv-btn", "tv-switcher__one", "tv-item", "tv-start", "tv-filed", "tv-call__button"].iter().flat_map(|class| paper.having(class)).find(|id| paper.attr(*id, "aria-label") == label || paper.words(*id) == label)
    }

    fn press(&mut self, label: &str) {
        let id = self.button(label).unwrap_or_else(|| panic!("nothing to press says {label}: {:?}", self.desk.words("tv-btn")));
        self.desk.press(id);
        self.goes();
    }

    fn write(&mut self, text: &str) {
        let field = self.desk.paper.having("tv-write__area")[0];
        self.desk.type_in(field, text);
    }

    fn sends(&mut self) {
        self.desk.send(SeatMsg::Own(ChatMsg::Talk(TalkMsg::Compose(ComposeMsg::Send))));
        self.goes();
    }

    fn asks(&mut self, text: &str) {
        self.write(text);
        self.sends();
    }

    fn picks(&mut self, files: &[(&str, &str, Vec<u8>)]) -> Vec<u32> {
        let mut tickets = Vec::new();
        let taken = files.iter().map(|(name, kind, bytes)| {
            self.next += 1;
            tickets.push(self.next);
            self.stage.files.borrow_mut().insert(self.next, bytes.clone());
            if bytes.starts_with(b"\x89PNG") {
                self.stage.pictures.borrow_mut().insert(self.next, Opened { width: 40, height: 30, preview: format!("data:small-{name}") });
            }
            Taken { ticket: self.next, name: (*name).into(), path: "".into(), size: bytes.len() as f64, kind: (*kind).into(), picture: None, is_folder: false }
        });
        let taken = taken.collect();
        self.desk.send(SeatMsg::Own(ChatMsg::Talk(TalkMsg::Compose(ComposeMsg::Files(FilesMsg::Take(taken))))));
        self.goes();
        tickets
    }

    fn text(&mut self, name: &str) -> u32 {
        self.picks(&[(name, "text/plain", format!("text of {name}").into_bytes())])[0]
    }

    fn opens(&mut self, title: &str) {
        let id = self.desk.says("tv-thread__open", title);
        self.desk.press(id);
        self.goes();
    }

    fn hears(&mut self, loud: f32, ms: f64) {
        let Room { stage, desk, .. } = self;
        stage.hears(loud, ms, || desk.settle());
        self.goes();
    }

    /// Goes over to the voice, and turns the microphone on.
    fn calls(&mut self) {
        self.press("Audio");
        self.press("Włącz mikrofon, aby zacząć rozmowę");
        self.hears(0.0, 400.0);
    }

    fn speaks(&mut self) {
        self.hears(0.2, 1_000.0);
        self.hears(0.0, 900.0);
    }

    // ---- what is there ---------------------------------------------------------------

    /// What stands beside the face.
    fn call(&self) -> Vec<String> {
        self.desk.words("tv-call__one")
    }

    /// The names of the messages the server was asked about, after this many.
    fn stops(&self) -> usize {
        self.checks.iter().filter(|own| own.stop).count()
    }

    fn stored(&self) -> Vec<Value> {
        let all: Value = serde_json::from_str(&self.stage.kept(&key_of(&self.me)).expect("something kept")).expect("a list");
        all.as_array().expect("a list").iter().find(|own| own["id"] == "conv" || own["title"] != "conv").expect("a conversation")["messages"].as_array().expect("messages").clone()
    }

    fn last(&self) -> Message {
        serde_json::from_value(self.stored().pop().expect("a message")).expect("a message this program wrote")
    }

    fn screen(&self) -> String {
        self.desk.words("tv-chat__all").join(" ") + &self.desk.words("tv-talk__all").join(" ")
    }

    fn remarks(&self) -> Vec<String> {
        self.desk.words("tv-notice")
    }

    /// The words that wait to be sent, and the names of the files.
    fn unsent(&self) -> Vec<String> {
        let area = self.desk.paper.having("tv-write__area")[0];
        let files = self.desk.paper.having("tv-piece").into_iter().filter(|id| !self.desk.paper.has(*id, "is-gone")).flat_map(|id| self.desk.paper.inside(id)).filter(|id| self.desk.paper.has(*id, "tv-filed"));
        let names = files.map(|id| self.desk.paper.attr(id, "title").split(" · ").next().unwrap_or("").to_owned());
        std::iter::once(self.desk.paper.attr(area, "value").to_owned()).chain(names).collect()
    }
}

const AGAIN: &str = "Wygeneruj ponownie";
const STOP: &str = "Zatrzymaj generowanie";

#[test]
fn a_repeat_names_the_execution_it_repeats_and_its_answer_takes_the_place_of_the_old_one() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.press(AGAIN);
    let sent = room.sent[0].0.clone();
    let turn = sent.turn_id.clone().expect("a name");
    assert_eq!(turn.len(), 36);
    assert_eq!((sent.repeat_of.as_deref(), sent.messages[0].content.as_str(), sent.session_id.as_deref(), sent.flow_id.as_deref()), (Some("turn-1"), "whose address", Some("conv"), Some("flow")));
    assert_eq!(sent.attachments, [ChatAttachment { name: "letter.txt".into(), content: b"a letter".to_vec() }]);
    assert!(room.screen().contains("good answer"), "it stays in sight until the new one has a word");
    room.chunk(ChatStreamChunk { delta: String::new(), run_id: Some("run-2".into()) });
    room.chunk(chunk("fresh answer"));
    assert!(!room.screen().contains("good answer"));
    room.ends(true);
    let kept = room.last();
    assert_eq!((kept.answer.text.as_str(), kept.answer.turn_id.as_deref(), kept.answer.run_id.as_deref(), room.stored().len()), ("fresh answer", Some(turn.as_str()), Some("run-2"), 2));
    assert!(!format!("{:?}", room.stored()).contains("good answer"));
    room.press(AGAIN);
    assert_eq!(room.sent[1].0.repeat_of.as_deref(), Some(turn.as_str()));
}

#[test]
fn a_repeat_without_a_whole_answer_leaves_the_one_the_server_has() {
    let endings: [(&str, fn(&mut Room)); 5] = [
        ("fault", |room| room.refuses("backend is gone")),
        ("spoken fault", |room| room.chunk(chunk("[stream error] backend is gone"))),
        ("empty", |room| room.ends(false)),
        ("broken", |room| {
            room.breaks();
            room.returns();
        }),
        ("stopped", |room| room.press(STOP)),
    ];
    for (name, finish) in endings {
        let mut room = Room::new(who(1, &[]), &conv(good()));
        room.press(AGAIN);
        room.chunk(ChatStreamChunk { delta: String::new(), run_id: Some("run-2".into()) });
        if name != "empty" {
            room.chunk(chunk("half of an"));
        }
        finish(&mut room);
        assert_eq!(room.last().answer.text, "good answer", "{name}");
        assert!(!room.screen().contains("half of an"), "{name}");
        assert_eq!(room.remarks().len(), 1, "{name}: {:?}", room.remarks());
        room.press(AGAIN);
        assert_eq!(room.sent.last().map(|own| own.0.repeat_of.as_deref()), Some(Some("turn-1")), "{name}");
    }
    // The window was closed in the middle of it.
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.press(AGAIN);
    room.chunk(chunk("half of an"));
    room.stage.stir(Stir::Leaves);
    room.goes();
    assert!(room.last().streaming, "kept as it was, without waiting for the time to keep");
    let mut room = room.again(stands("turn-1", "good answer"));
    assert_eq!(room.last().answer.text, "good answer");
    assert!(!room.screen().contains("half of an"));
    room.press(AGAIN);
    assert_eq!(room.sent[0].0.repeat_of.as_deref(), Some("turn-1"));
}

#[test]
fn an_answer_stored_before_the_stop_or_the_lost_line_is_shown_whole() {
    for lost in [false, true] {
        let mut room = Room::new(who(1, &[]), &conv(json!({ "text": "", "failed": { "kind": "interrupted" } })));
        room.asks("and the date?");
        let turn = room.sent[0].0.turn_id.clone().expect("a name");
        room.knows = stands(&turn, "the whole answer");
        room.chunk(chunk("the wh"));
        room.checks.clear();
        if lost {
            room.breaks();
            assert!(room.checks.is_empty());
            assert!(room.screen().contains("Sprawdzam, czy odpowiedź została zapisana…"));
            room.returns();
        } else {
            room.press(STOP);
        }
        assert_eq!(room.checks[0], ChatTurnsRequest { session_id: "conv".into(), turn_ids: vec![turn.clone()], stop: true, texts: true });
        let last = room.last();
        assert_eq!((last.answer.text.as_str(), last.answer.turn_id, last.answer.failed, last.answer.stopped, last.answer.unsaved), ("the whole answer", Some(turn), None, false, false), "{lost}");
        assert!(room.button(AGAIN).is_some());
    }
}

#[test]
fn what_is_offered_fits_what_the_server_knows_of_the_question() {
    // It knows the question and has no answer to it.
    let cut = |text: &str| conv(json!({ "text": text, "turnId": "turn-1", "failed": { "kind": "interrupted" }, "check": "asking" }));
    let stage = |kept: &Value, knows| {
        let (stage, me) = (Stage::new(), who(1, &[]));
        stage.keep(&key_of(&me), &kept.to_string());
        Room::on(stage, me, knows)
    };
    let mut room = stage(&cut("first half"), state(ChatTurnState::Unanswered));
    assert!(room.last().answer.unsaved);
    room.press("Wznów generowanie");
    assert_eq!(room.sent[0].0.repeat_of.as_deref(), Some("turn-1"));
    let turn = room.sent[0].0.turn_id.clone();
    room.chunk(chunk("newer half"));
    room.press(STOP);
    let last = room.last();
    assert_eq!((last.answer.text.as_str(), &last.answer.turn_id, last.answer.unsaved), ("newer half", &turn, true));
    room.press(AGAIN);
    assert_eq!(room.sent[1].0.repeat_of, turn);

    // The question never got there, so it is still asked for the first time.
    let mut room = stage(&cut(""), state(ChatTurnState::Unknown));
    room.press("Wyślij ponownie");
    assert_eq!((room.sent[0].0.turn_id.as_deref(), room.sent[0].0.repeat_of.as_deref(), room.stored().len()), (Some("turn-1"), None, 2));

    // It will not execute the question again.
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.press(AGAIN);
    room.knows = state(ChatTurnState::Unknown);
    room.refuses("chat repeat refused (unavailable)");
    assert_eq!(room.last().answer.text, "good answer");
    room.press("Zadaj jako nowe pytanie");
    assert_eq!((room.sent[1].0.repeat_of.as_deref(), room.sent[1].0.messages[0].content.as_str(), room.stored().len()), (None, "whose address", 4));
    assert_eq!(room.sent[1].0.attachments, room.sent[0].0.attachments);

    // An answer from before executions had names is not taken for one of them.
    let mut room = Room::new(who(1, &[]), &conv(json!({ "text": "good answer" })));
    assert!(room.button(AGAIN).is_none());
    room.press("Zadaj jako nowe pytanie");
    assert_eq!((room.sent[0].0.repeat_of.as_deref(), room.stored().len()), (None, 4));
}

#[test]
fn an_answer_the_conversation_does_not_hold_says_so_and_one_that_cannot_be_checked_is_not_guessed_at() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.press(AGAIN);
    let turn = room.sent[0].0.turn_id.clone().expect("a name");
    room.knows = None;
    room.chunk(chunk("fresh answer"));
    room.ends(false);
    room.stage.pass(11_000.0);
    room.goes();
    assert_eq!(room.last().check, Some(Check::Failed));
    assert!(room.button(AGAIN).is_none());
    // A flow that stores no conversation.
    let answer = ChatTurnAnswer { turn_id: turn.clone(), run_id: None, stored: false, text: None, documents: Vec::new() };
    room.waits.clear();
    room.knows = Some(Box::new(move |asked| ChatTurnStatus { turn_id: asked.into(), state: ChatTurnState::Answered, answer: Some(answer.clone()) }));
    room.press("Sprawdź ponownie");
    let last = room.last();
    assert_eq!((last.answer.text.as_str(), last.answer.turn_id, last.answer.unsaved, last.previous), ("fresh answer", Some(turn), true, None));
    assert!(room.remarks()[0].contains("Poza pamięcią rozmowy"));
    assert!(room.button(AGAIN).is_some());
}

#[test]
fn an_answer_from_a_document_that_may_not_be_read_leaves_the_screen_and_the_memory_until_it_may() {
    let withheld = || -> Option<Knows> {
        let answer = ChatTurnAnswer { turn_id: "turn-1".into(), run_id: Some("run-1".into()), stored: true, text: None, documents: Vec::new() };
        Some(Box::new(move |asked| ChatTurnStatus { turn_id: asked.into(), state: ChatTurnState::Withheld, answer: Some(answer.clone()) }))
    };
    let (stage, me) = (Stage::new(), who(1, &[]));
    stage.keep(&key_of(&me), &conv(good()).to_string());
    let mut room = Room::on(stage, me, withheld());
    assert!(room.last().answer.withheld);
    assert!(!format!("{:?}", room.stored()).contains("good answer"));
    assert!(!room.screen().contains("good answer") && room.remarks()[0].contains("Odpowiedź jest ukryta"));
    // A repeat that fails does not bring it back either.
    room.press(AGAIN);
    room.refuses("backend is gone");
    let last = room.last();
    assert_eq!((last.answer.text.as_str(), last.answer.withheld, last.answer.turn_id.as_deref()), ("", true, Some("turn-1")));
    let room = room.again(stands("turn-1", "good answer"));
    assert_eq!((room.last().answer.text.as_str(), room.last().answer.withheld), ("good answer", false));
}

#[test]
fn a_question_sent_right_after_a_stop_waits_for_the_word_on_the_answer_before_it() {
    let cut = || {
        let mut room = Room::new(who(1, &[]), &conv(good()));
        room.press(AGAIN);
        room.chunk(chunk("half"));
        room.knows = None;
        room.press(STOP);
        assert!(room.checks.last().is_some_and(|own| own.stop));
        room
    };
    let mut room = cut();
    room.asks("and the date?");
    room.asks("and the hour?");
    assert_eq!(room.sent.len(), 1);
    let turn = room.sent[0].0.turn_id.clone().expect("a name");
    room.tells(stands(&turn, "the whole answer"));
    assert_eq!(room.sent.len(), 2);
    assert_eq!((room.sent[1].0.messages[0].content.as_str(), room.sent[1].0.repeat_of.as_deref()), ("and the hour?", None));
    let texts: Vec<Value> = room.stored().into_iter().map(|own| own["text"].clone()).collect();
    assert_eq!(texts, ["whose address", "the whole answer", "and the hour?", ""]);
    // The person has gone to another conversation: nothing is sent there, and
    // nothing is lost.
    let mut room = cut();
    room.asks("and the date?");
    room.press("Nowa rozmowa");
    room.tells(stands("turn-1", "good answer"));
    assert_eq!(room.sent.len(), 1);
    assert_eq!(room.unsent(), [""]);
    room.opens("conv");
    assert_eq!(room.unsent(), ["and the date?"]);
}

#[test]
fn tool_calls_written_as_text_stand_apart_from_the_answer_and_never_pass_for_one() {
    let call = r#"<tool_call> {"agent_name": "general", "task": {"description": "<img src=x>"}}</tool_call>"#;
    let mut room = Room::new(who(1, &["events.read"]), &conv(good()));
    room.asks("and the date?");
    room.chunk(chunk(&format!("{call}\n{call}")));
    let head = |room: &Room| room.desk.words("tv-aside__head").pop().unwrap_or_default();
    assert_eq!(head(&room), "Zapis narzędzi w treści odpowiedzi · 1", "the line that is still written is not taken for a whole one");
    room.chunk(chunk("\nIt is the 5th."));
    assert_eq!(head(&room), "Zapis narzędzi w treści odpowiedzi · 2");
    room.chunk(chunk(" Of May."));
    room.ends(true);
    assert!(room.screen().contains("It is the 5th. Of May.") && room.remarks().is_empty());
    let copy = room.desk.paper.having("tv-btn").into_iter().rfind(|id| room.desk.paper.attr(*id, "aria-label") == "Kopiuj").expect("a button that copies");
    room.desk.press(copy);
    assert_eq!(room.desk.copied, [format!("{call}\n{call}\nIt is the 5th. Of May.")]);
    // The same from what is kept, where the person may look at Events or not.
    for (rights, about) in [(&["events.read"][..], "widać w Zdarzeniach."), (&[], "nie potwierdza, że cokolwiek uruchomiono.")] {
        let room = Room::new(who(1, rights), &conv(json!({ "text": format!("{call}\ngood answer"), "turnId": "turn-1", "runId": "run-1" })));
        assert!(room.desk.words("tv-aside__about")[0].ends_with(about));
        assert!(room.desk.paper.having("is-open").is_empty());
        assert_eq!(room.button("Pokaż w Zdarzeniach").is_some(), !rights.is_empty());
    }
    // With nothing under it the calls are in sight, and said to be no answer.
    let mut room = Room::new(who(1, &[]), &conv(json!({ "text": call, "turnId": "turn-1" })));
    assert_eq!(room.desk.words("tv-aside__text"), [call]);
    assert!(room.remarks()[0].starts_with("Brak właściwej odpowiedzi"));
    room.asks(&format!("{call}\nwhat is this?"));
    assert_eq!(room.desk.words("tv-aside__text").len(), 1, "what a person wrote is theirs");
}

#[test]
fn text_and_files_wait_in_the_conversation_they_were_meant_for() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.press("Nowa rozmowa");
    room.write("secret plan");
    room.text("a.txt");
    room.next += 1;
    let late = room.next + 1;
    room.stage.slow.borrow_mut().insert(late);
    assert_eq!(room.picks(&[("late.txt", "text/plain", b"late".to_vec())]), [late]);
    room.sends();
    assert!(room.sent.is_empty() && room.desk.news.last().is_some_and(|says| says.contains("jeszcze odczytywane")));
    room.opens("conv");
    assert_eq!(room.unsent(), [""]);
    assert!(room.desk.words("tv-thread__says").iter().any(|says| says == "niewysłana wiadomość"));
    room.stage.slow.borrow_mut().clear();
    room.goes();
    assert_eq!(room.unsent(), [""]);
    room.press("Nowa rozmowa");
    assert_eq!(room.unsent(), [""]);
    let waits = room.desk.says("tv-thread__says", "niewysłana wiadomość");
    let row = room.desk.paper.having("tv-thread__open").into_iter().find(|id| room.desk.paper.inside(*id).contains(&waits)).expect("its row");
    room.desk.press(row);
    room.goes();
    assert_eq!(room.unsent(), ["secret plan", "a.txt", "late.txt"]);
    assert!(!room.stage.kept(&key_of(&room.me)).expect("a list").contains("secret plan"));
    room.sends();
    assert_eq!(room.unsent(), [""]);
    let sent = &room.sent[0].0;
    assert_eq!(sent.attachments.iter().map(|file| (file.name.as_str(), file.content.len())).collect::<Vec<_>>(), [("a.txt", 13), ("late.txt", 4)]);
    assert_ne!(sent.session_id.as_deref(), Some("conv"));
}

#[test]
fn what_cannot_go_with_a_question_is_told_and_left_out() {
    let mut room = Room::new(who(1, &[]), &json!([]));
    for (name, bytes, says) in [
        ("a.txt", b"\xbf\xf3\xb3w".to_vec(), "Plik „a.txt” nie jest zapisany w kodowaniu UTF-8"),
        ("b.txt", b"\xff\xfea\0".to_vec(), "nie jest zapisany w kodowaniu UTF-8"),
        ("c.zip", b"PK\x03\x04\x14\0".to_vec(), "Plik „c.zip” nie jest plikiem tekstowym"),
        ("d.pdf", b"%PDF-1.7".to_vec(), "nie jest plikiem tekstowym"),
        ("e.txt", b"\xef\xbb\xbf ".to_vec(), "Plik „e.txt” jest pusty."),
        ("f.txt", vec![b'x'; 256 * 1024 + 1], "Plik „f.txt” jest większy niż 256 KB."),
    ] {
        room.picks(&[(name, "text/plain", bytes)]);
        assert!(room.desk.news.last().is_some_and(|own| own.contains(says)), "{name}: {:?}", room.desk.news);
        assert_eq!(room.unsent(), [""], "{name}");
    }
    // Two quick choices are counted together.
    let six: Vec<(String, Vec<u8>)> = (1..=6).map(|nth| (nth.to_string(), b"x".to_vec())).collect();
    let files: Vec<(&str, &str, Vec<u8>)> = six.iter().map(|(name, bytes)| (name.as_str(), "", bytes.clone())).collect();
    room.picks(&files[..3]);
    room.picks(&files[3..]);
    assert_eq!(room.unsent(), ["", "1", "2", "3", "4", "5"]);
    assert_eq!(room.desk.news.last().map(|own| &**own), Some("Można załączyć najwyżej 5\u{a0}plików."));
    room.press("Usuń załącznik „2”");
    assert_eq!(room.unsent(), ["", "1", "3", "4", "5"]);
}

fn png(bytes: usize) -> Vec<u8> {
    let mut all = b"\x89PNG\r\n\x1a\n".to_vec();
    all.resize(bytes, 7);
    all
}

fn model(id: &str) -> PictureModel {
    PictureModel { id: id.into() }
}

#[test]
fn the_whole_picture_goes_with_its_question_and_to_a_model_that_reads_it() {
    let mut room = Room::new(who(1, &[]), &json!([]));
    room.readers = Readers { reads: false, models: vec![model("widzi"), model("widzi-lepiej")], refusal: None };
    let picture = png(600 * 1024);
    room.picks(&[("paczka.png", "image/png", picture.clone()), ("opis.txt", "text/plain", b"opis".to_vec())]);
    assert!(room.desk.words("tv-beside-row")[0].contains("Model rozmowy nie czyta zdjęć. Na to pytanie odpowie widzi"));
    let pick = room.desk.live.find(&Key::from("talk/write/model")).expect("the choice");
    room.desk.press(pick);
    room.press("widzi-lepiej");
    room.asks("Czy paczka jest uszkodzona?");
    let sent = &room.sent[0].0;
    assert_eq!((sent.model_id.as_str(), sent.picture.as_ref()), ("widzi-lepiej", Some(&room.parts[0].0)));
    assert_eq!(sent.attachments.len(), 1);
    assert_eq!(room.parts.iter().flat_map(|(_, bytes)| bytes.clone()).collect::<Vec<_>>(), picture, "the file itself, not its small copy");
    assert!(room.dropped.is_empty());
    assert!(room.desk.words("tv-beside-row").is_empty());
    assert!(room.stage.kept(&key_of(&room.me)).expect("a list").contains("data:small-paczka.png"));
}

#[test]
fn a_later_question_does_not_pretend_that_the_model_still_sees_the_picture() {
    let mut room = Room::new(who(1, &[]), &json!([]));
    room.picks(&[("paczka.png", "image/png", png(64))]);
    room.asks("Co jest na zdjęciu?");
    assert!(room.desk.words("tv-said__under").is_empty(), "the answer is still written");
    room.chunk(chunk("Paczka."));
    room.ends(true);
    assert_eq!(room.desk.words("tv-said__under"), ["Model nie widzi już tego zdjęcia. Dołącz ponownie"]);
    room.asks("A co jest na etykiecie?");
    assert_eq!((room.sent[1].0.picture.as_ref(), room.sent[1].0.model_id.as_str()), (None, ""));
    room.chunk(chunk("Nie widzę już zdjęcia."));
    room.ends(true);
    room.press("Dołącz ponownie");
    assert_eq!((room.desk.words("tv-beside-row").len(), room.sent.len()), (1, 2), "it is brought back, and nothing is sent by itself");
    room.asks("A co jest na etykiecie?");
    assert_eq!(room.sent[2].0.picture.as_ref(), Some(&room.parts[1].0));
    assert_ne!(room.parts[1].0, room.parts[0].0);
}

#[test]
fn an_answer_about_a_picture_is_written_again_only_while_the_very_file_is_here() {
    let mut room = Room::new(who(1, &[]), &json!([]));
    room.picks(&[("paczka.png", "image/png", png(64))]);
    room.asks("Co jest na zdjęciu?");
    room.chunk(chunk("Paczka."));
    room.ends(true);
    room.press(AGAIN);
    assert_eq!(room.sent[1].0.repeat_of, room.sent[0].0.turn_id);
    assert_eq!((room.sent[1].0.picture.as_ref(), &room.parts[0].1), (Some(&room.parts[1].0), &room.parts[1].1));
    room.chunk(chunk("Uszkodzona paczka."));
    room.ends(true);
    let turn = room.last().answer.turn_id.expect("a name");
    let room = room.again(stands(&turn, "Uszkodzona paczka."));
    assert_eq!(room.desk.paper.having("tv-said__picture").len(), 1);
    assert!(room.button("Dołącz ponownie").is_none());
    assert_eq!(room.desk.words("tv-said__under"), ["Model nie widzi już tego zdjęcia. Żeby o nie zapytać, dołącz plik jeszcze raz."]);
}

#[test]
fn when_no_model_may_read_the_picture_the_person_learns_it_before_anything_is_sent() {
    let mut room = Room::new(who(1, &[]), &json!([]));
    room.readers = Readers { reads: false, models: Vec::new(), refusal: Some(NoReader::Policy) };
    room.picks(&[("paczka.png", "image/png", png(64))]);
    assert!(room.desk.words("tv-beside-row")[0].contains("Zasady ochrony danych nie pozwalają wysyłać zdjęć"));
    room.asks("Co jest na zdjęciu?");
    assert_eq!((room.sent.len(), room.parts.len()), (0, 0));
    room.press("Usuń załącznik „paczka.png”");
    assert!(room.desk.words("tv-beside-row").is_empty());
    room.asks("Cześć");
    assert_eq!(room.sent.len(), 1);
    // Another picture that is none does not cost the one that was chosen.
    let mut room = Room::new(who(1, &[]), &json!([]));
    room.picks(&[("pierwsze.png", "image/png", png(64)), ("drugie.png", "image/png", png(64))]);
    assert!(room.desk.news[0].contains("można dołączyć jedno zdjęcie"));
    room.picks(&[("podstawione.png", "image/png", b"<html>".to_vec())]);
    assert!(room.desk.news[1].contains("nie da się otworzyć jako zdjęcia"));
    assert_eq!(room.desk.paper.having("tv-pictured").into_iter().map(|id| room.desk.paper.attr(id, "title").to_owned()).collect::<Vec<_>>(), ["pierwsze.png"]);
}

#[test]
fn a_question_stopped_while_its_picture_goes_leaves_nothing_at_the_server_and_can_be_sent_again() {
    let mut room = Room::new(who(1, &[]), &json!([]));
    room.holds = true;
    room.picks(&[("paczka.png", "image/png", png(600 * 1024))]);
    room.asks("Co jest na zdjęciu?");
    assert_eq!(room.desk.words("tv-said__doing"), ["Wysyłam zdjęcie, 0%"]);
    room.knows = state(ChatTurnState::Unknown);
    room.press(STOP);
    assert_eq!((room.parts.len(), &room.dropped, room.sent.len()), (1, &vec![room.parts[0].0.clone()], 0));
    room.holds = false;
    room.press("Wyślij ponownie");
    assert_eq!(room.sent[0].0.picture.as_ref(), Some(&room.parts[1].0));
    room.knows = state(ChatTurnState::Unknown);
    room.refuses("chat picture refused (model)");
    assert!(room.remarks()[0].contains("nie może teraz przeczytać zdjęcia. Nic do niego nie wysłano"));
    assert!(room.button("Wyślij ponownie").is_none() && room.button("Dołącz ponownie").is_some());
}

#[test]
fn an_answer_without_tools_says_so_once_and_then_briefly() {
    let without = || AgentRunEvent { scope: "run-9".into(), kind: "tools_unavailable".into(), ..AgentRunEvent::default() };
    let mut room = Room::new(who(1, &[]), &json!([]));
    for (question, answer) in [("Co widać?", "Czerwony samochód."), ("A w tle?", "Budynek.")] {
        room.asks(question);
        room.chunk(chunk(answer));
        room.event(without());
        room.ends(true);
    }
    assert_eq!(room.remarks().len(), 1);
    assert!(room.remarks()[0].starts_with("Ten model odpowiada bez narzędzi"));
    assert_eq!(room.desk.words("tv-said__tags"), ["bez narzędzi"]);
    // The note belongs to its answer: it goes when the question is asked again.
    room.press(AGAIN);
    room.chunk(chunk("Biały"));
    assert!(room.desk.words("tv-said__tags").is_empty());
}

fn happened(kind: &str, run: &str) -> AgentRunEvent {
    AgentRunEvent { scope: "main".into(), kind: kind.into(), run_id: run.into(), ..AgentRunEvent::default() }
}

#[test]
fn work_given_away_is_told_once_the_last_agent_is_done() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.asks("find it");
    room.chunk(chunk("I will hand this to others."));
    room.event(AgentRunEvent { agent: "szukacz".into(), ..happened("child_spawned", "child") });
    room.chunk(chunk("It is on its way."));
    assert!(!room.screen().contains("hand this to others"), "the plan gives way to what was begun");
    room.ends(true);
    assert_eq!(room.desk.words("tv-runs__who"), ["szukacz"]);
    room.event(AgentRunEvent { status: "completed".into(), ..happened("child_finished", "child") });
    assert_eq!(room.desk.news.last().map(|own| &**own), Some("szukacz ukończył - zobacz wynik"));
    assert!(room.desk.words("tv-runs__who").is_empty());
    assert!(room.sent[1].0.messages[0].content.starts_with("Zadania zlecone w tle zostały zakończone."));
    assert!(!room.screen().contains("Zadania zlecone"), "nobody wrote that");
    room.chunk(chunk("Found."));
    room.ends(true);
    assert_eq!(room.stored().len(), 5);
    assert_eq!(room.sent.len(), 2, "it is told once");
}

#[test]
fn an_agent_gets_its_answer_from_the_place_where_messages_are_written() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.asks("do it");
    room.event(AgentRunEvent { interaction_id: "q1".into(), question: "Która wersja?".into(), choices: vec!["A".into(), "B".into()], ..happened("user_question", "run") });
    assert_eq!(room.desk.keyboard, Some(Key::from("talk/write/text")));
    room.asks("C, jeśli jest");
    let asked = room.stage.asked.borrow();
    assert!(asked.is_empty(), "everything was answered");
    drop(asked);
    assert_eq!(room.sent.len(), 1, "it is no new question");
    room.event(AgentRunEvent { interaction_id: "p1".into(), tool_name: "core.exec".into(), addon_id: "narzedzia".into(), ..happened("permission_request", "run") });
    assert!(room.desk.words("tv-asks__what")[0].contains("„Uruchomienie polecenia”"), "{:?}", room.desk.words("tv-asks__what"));
    room.press("Zezwól raz");
    assert!(room.desk.words("tv-asks").is_empty());
}

#[test]
fn conversations_are_begun_renamed_found_and_removed() {
    let mut room = Room::new(who(1, &[]), &json!([]));
    assert!(room.desk.words("tv-talk__hello")[0].contains("W czym mogę pomóc?"));
    room.asks("  Jak  podzielić pamięć GPU między dwa różne zadania naraz?");
    assert_eq!(room.desk.words("tv-thread__name"), ["Jak podzielić pamięć GPU między dwa różn…"]);
    room.chunk(chunk("Tak."));
    room.ends(true);
    room.press("Nowa rozmowa");
    assert_eq!(room.desk.words("tv-thread__name").len(), 2);
    room.press("Nowa rozmowa");
    assert_eq!(room.desk.words("tv-thread__name").len(), 2, "an empty one is a new one already");
    room.opens("Jak podzielić");
    assert_eq!(room.desk.words("tv-thread__name").len(), 1, "nobody comes back to an empty one");
    assert_eq!(room.desk.words("tv-threads__foot"), ["1 rozmowa · zapis lokalny"]);
    room.press("Opcje rozmowy");
    room.press("Usuń rozmowę");
    let sure = room.desk.paper.having("tv-btn").into_iter().rfind(|id| room.desk.paper.words(*id) == "Usuń rozmowę").expect("the answer yes");
    room.desk.press(sure);
    room.goes();
    assert_eq!(room.desk.news.last().map(|own| &**own), Some("Rozmowa usunięta"));
    assert!(room.desk.words("tv-thread__name").is_empty());
    assert_eq!(room.stage.kept(&key_of(&room.me)).as_deref(), Some("[]"));
}

#[test]
fn the_speed_is_that_of_this_conversation_and_an_answer_cut_off_says_nothing_of_it() {
    let mut room = Room::new(who(1, &[]), &json!([]));
    let numbers = |room: &Room| room.desk.words("tv-pace__number");
    assert_eq!(numbers(&room), ["-", "-"]);
    room.asks("ile?");
    room.stage.pass(400.0);
    room.goes();
    for _ in 0..5 {
        room.chunk(chunk("a "));
        room.stage.pass(200.0);
    }
    room.desk.wait();
    assert_eq!(numbers(&room), ["5,0", "400"]);
    room.sent[0].1.ends(&["ChatStreamEndBody"], &ChatStreamEnd { decode_tps: 42.25, ttft_ms: 120, completion_tokens: 5, ..ending(true) });
    room.goes();
    assert_eq!(numbers(&room), ["5,0", "120"], "it was measured already, and the first word is as the server saw it");
    assert_eq!(room.last().answer.perf.map(|own| (own.decode_tps, own.ttft_ms)), Some((42.25, 120.0)));
    assert_eq!(room.desk.words("tv-pace__under"), ["śr.  5,0  · n= 1"]);
    room.asks("a teraz?");
    room.chunk(chunk("b"));
    room.stage.pass(1_000.0);
    room.chunk(chunk("b"));
    room.desk.wait();
    assert_eq!(room.desk.words("tv-pace__under").len(), 1);
    room.knows = state(ChatTurnState::Unanswered);
    room.refuses("backend is gone");
    assert_eq!(room.desk.words("tv-pace__under"), ["śr.  5,0  · n= 1"]);
    assert_eq!(room.last().answer.failed.map(|own| own.kind), Some(Kind::Fault));
    let room = room.again(None);
    assert_eq!(numbers(&room), ["42,2", "120"], "the answers that are kept tell it as soon as the conversation is there");
}

#[test]
fn what_was_sent_can_be_read_and_taken_back_and_what_was_made_can_be_kept() {
    let made = json!({ "id": "doc", "fileName": "raport.pdf", "format": "pdf", "title": "Raport", "sizeBytes": 6.0, "purposeName": "" });
    let mut answer = good();
    answer["documents"] = json!([made]);
    let mut room = Room::new(who(1, &[]), &conv(answer));
    let name = room.desk.paper.having("tv-filed")[0];
    room.desk.press(name);
    assert!(room.desk.words("tv-reading")[0].contains("a letter"));
    let save = room.desk.paper.having("tv-btn").into_iter().rfind(|id| room.desk.paper.words(*id) == "Pobierz").expect("a button in the window");
    room.desk.press(save);
    assert_eq!(room.stage.given.borrow().as_slice(), [("letter.txt".to_owned(), b"a letter".to_vec())]);
    room.press("Zamknij");
    assert!(room.desk.words("tv-reading").is_empty());
    #[derive(Serialize)]
    struct Piece {
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
        total_size: u64,
        mime: String,
    }
    const READS: [&str; 2] = ["DocumentsBody", "GeneratedReadRequest"];
    for (label, to) in [("Pobierz", "raport.pdf"), ("Otwórz", "window")] {
        let id = room.button(label).expect("a button");
        room.desk.press(id);
        for part in [b"%PDF", b"-1".as_slice()] {
            room.stage.run();
            room.desk.settle();
            room.stage.asked(&READS).back.answers(&["DocumentsBody", "GeneratedReadResponse"], &Piece { bytes: part.to_vec(), total_size: 6, mime: "application/pdf".into() });
        }
        room.goes();
        assert_eq!(room.stage.given.borrow().last(), Some(&(to.to_owned(), b"%PDF-1".to_vec())));
    }
}

#[test]
fn the_end_of_a_session_keeps_what_came_and_forgets_what_was_not_sent() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.press(AGAIN);
    room.chunk(chunk("half"));
    room.write("secret plan");
    let ticket = room.text("a.txt");
    room.desk.send(SeatMsg::Leaves);
    assert!(room.last().streaming);
    assert!(room.desk.forgotten.contains(&ticket));
    // Somebody else at the same window sees nothing of it.
    let stage = room.stage.clone();
    let other = Room::on(stage, who(2, &[]), None);
    assert!(other.desk.words("tv-thread__name").is_empty());
    assert_eq!(other.unsent(), [""]);
}

// ---- by voice --------------------------------------------------------------------

fn said(text: &str) -> FlowInvokeChunk {
    FlowInvokeChunk::Transcript { text: text.into() }
}

fn words(delta: &str) -> FlowInvokeChunk {
    FlowInvokeChunk::Text { choice_index: 0, delta: delta.into() }
}

/// So many seconds of an answer that is heard.
fn sound(long: usize, text: Option<&str>) -> FlowInvokeChunk {
    FlowInvokeChunk::Audio { choice_index: 0, mime: "audio/pcm".into(), sample_rate: Some(8_000), bytes: [0, 32].repeat(8_000 * long), text: text.map(str::to_owned) }
}

fn finish(text: Option<&str>, error: Option<&str>) -> FlowInvokeEnd {
    FlowInvokeEnd { finish_reason: "stop".into(), error: error.map(str::to_owned), text: text.map(str::to_owned), stored: error.is_none() && text.is_some() }
}

#[test]
fn what_is_said_becomes_the_question_and_its_answer_is_heard_and_kept() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.calls();
    assert!(room.call().iter().any(|own| own.contains("good answer")), "{:?}", room.call());
    room.speaks();
    let (ask, _) = room.spoken.last().expect("the speech went to the server");
    assert_eq!((ask.flow_id.as_deref(), ask.session_id.as_deref(), ask.language.as_deref(), ask.output_audio), (Some("flow"), Some("conv"), Some("pl"), true));
    let [FlowInputValue::Audio { mime, sample_rate, bytes }] = &ask.inputs[..] else { panic!("no speech: {:?}", ask.inputs) };
    assert_eq!((mime.as_str(), *sample_rate, &bytes[..4]), ("audio/wav", Some(16_000), &b"RIFF"[..]));
    assert!(room.call()[2].contains("Rozpoznaję") && room.call()[3].contains("Przygotowuję odpowiedź"), "{:?}", room.call());

    room.aloud(said(" Ile badań zrobiono? "));
    room.aloud(words("Zrobiono "));
    assert!(room.call()[2].contains("Ile badań zrobiono?") && room.call()[3].contains("Zrobiono"));
    room.aloud(sound(1, Some("Zrobiono 1284 badania.")));
    room.done(finish(Some("Zrobiono 1284 badania."), None));
    assert_eq!(room.stage.audio().expect("it goes on").plays.borrow().len(), 1);
    room.hears(0.0, 200.0);
    assert_eq!(room.desk.words("is-heard").len(), 1);
    let kept = room.stored();
    assert_eq!((&kept[2]["text"], &kept[2]["via"], &kept[3]["text"], &kept[3]["via"]), (&json!("Ile badań zrobiono?"), &json!("voice"), &json!("Zrobiono 1284 badania."), &json!("voice")));
    assert_eq!(room.checks.iter().filter(|own| own.stop).count(), 0, "the server said it is kept");

    // The next one goes the same way, once the answer was heard.
    room.hears(0.0, 1_500.0);
    room.speaks();
    assert_eq!(room.spoken.len(), 2);
}

#[test]
fn speech_nobody_understood_leaves_nothing_behind() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.calls();
    for (end, says) in [(finish(None, None), "Nie rozpoznano wypowiedzi"), (finish(None, Some("no speech model")), "Nie udało się rozpoznać wypowiedzi. Spróbuj ponownie.")] {
        room.speaks();
        assert_eq!(room.call().len(), 4);
        room.done(end);
        assert_eq!((room.call().len(), room.stored().len()), (2, 2));
        assert_eq!(room.desk.news.last().map(|own| &**own), Some(says));
        assert_eq!(room.stops(), 0, "there is nothing to ask about");
        room.hears(0.0, 300.0);
    }
    room.speaks();
    assert_eq!(room.spoken.len(), 3, "it listens again");
}

#[test]
fn an_answer_kept_without_the_words_of_its_question_stays() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.calls();
    room.speaks();
    room.done(finish(Some("Słyszę."), None));
    assert_eq!(room.stored().len(), 4);
}

#[test]
fn who_speaks_over_an_answer_stops_it_and_asks_once_it_is_known_what_became_of_it() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.calls();
    room.speaks();
    room.aloud(said("Opowiedz o tym"));
    room.aloud(words("To długa historia. "));
    room.aloud(sound(9, Some("To długa historia.")));
    room.hears(0.0, 400.0);
    room.knows = None;
    room.hears(0.9, 500.0);
    assert_eq!(room.stops(), 1, "nobody writes the rest of it");
    room.hears(0.9, 500.0);
    room.hears(0.0, 900.0);
    assert_eq!(room.spoken.len(), 1, "the server may still write the answer before it");
    room.tells(state(ChatTurnState::Unanswered));
    assert_eq!(room.spoken.len(), 2);
    let [FlowInputValue::Audio { bytes, .. }] = &room.spoken[1].0.inputs[..] else { panic!("no speech") };
    assert!(bytes.len() > 44 + 2 * 16_000, "all of it is there");
    assert_eq!(room.stored()[3]["text"], "To długa historia. ");
}

#[test]
fn a_lost_line_ends_the_answer_without_a_word_and_the_microphone_waits_for_it() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.calls();
    room.speaks();
    let news = room.desk.news.len();
    room.breaks();
    assert_eq!((room.call().len(), room.desk.news.len()), (2, news));
    room.speaks();
    assert_eq!(room.spoken.len(), 1, "nobody is there to hear it");
    room.returns();
    room.speaks();
    assert_eq!(room.spoken.len(), 2);
}

#[test]
fn the_microphone_is_free_as_soon_as_the_conversation_is_written_again() {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.calls();
    assert!(room.desk.control.0.holds() && room.stage.audio().is_some());
    room.press("Zakończ rozmowę głosową");
    assert!(!room.desk.control.0.holds() && room.stage.audio().is_none());
    assert!(room.screen().contains("good answer"));

    room.calls();
    room.press("Nowa rozmowa");
    assert!(room.stage.audio().is_none(), "another conversation is another one");
    assert_eq!(room.stored()[1]["text"], "good answer");
}

/// A conversation by voice in which an agent was sent to look for something.
fn sent_an_agent() -> Room {
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.calls();
    room.speaks();
    room.aloud(said("Znajdź to"));
    room.event(AgentRunEvent { agent: "szukacz".into(), ..happened("child_spawned", "child") });
    room.done(finish(Some("Szukam."), None));
    room.hears(0.0, 200.0);
    room
}

fn comes_back(room: &mut Room) {
    room.event(AgentRunEvent { status: "completed".into(), ..happened("child_finished", "child") });
}

#[test]
fn what_agents_did_is_told_aloud_when_nobody_speaks() {
    let mut room = sent_an_agent();
    comes_back(&mut room);
    let [FlowInputValue::Text(text)] = &room.spoken[1].0.inputs[..] else { panic!("nothing was asked: {:?}", room.spoken.len()) };
    assert!(text.starts_with("Zadania zlecone w tle zostały zakończone."));
    room.aloud(words("Znalazłem."));
    assert_eq!(room.call().len(), 5, "nobody said that question");
    room.done(finish(Some("Znalazłem."), None));
    room.hears(0.0, 200.0);
    room.speaks();
    assert_eq!(room.spoken.len(), 3);

    let mut room = sent_an_agent();
    room.hears(0.2, 400.0);
    comes_back(&mut room);
    assert_eq!(room.spoken.len(), 1, "somebody speaks now");
    room.hears(0.2, 200.0);
    room.hears(0.0, 900.0);
    assert!(matches!(room.spoken[1].0.inputs[..], [FlowInputValue::Audio { .. }]));
    room.aloud(said("I powiedz mi"));
    room.done(finish(Some("Już."), None));
    room.hears(0.0, 600.0);
    assert_eq!(room.spoken.len(), 2, "that answer has read what the agent brought");
}

#[test]
fn the_face_is_the_one_the_person_chose() {
    let portrait = include_bytes!("../../tentaflow-view/data/portrait.mesh");
    let mut room = Room::new(who(1, &[]), &conv(good()));
    room.stage.parts.borrow_mut().insert("portrait.mesh".into(), portrait.to_vec());
    room.press("Audio");
    assert!(room.desk.control.0.portrait().is_none());
    room.press("Zakończ rozmowę głosową");
    room.assistant = Some("doris".into());
    room.press("Audio");
    assert!(room.desk.control.0.portrait().is_some());
}
