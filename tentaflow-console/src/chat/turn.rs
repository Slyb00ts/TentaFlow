// =============================================================================
// File: tentaflow-console/src/chat/turn.rs
// Purpose: A question and its answer: sent, written while it comes, stopped,
//          asked again, and, when its end was not seen here, looked for at the
//          server. Which answer stands in a conversation only the server knows.
// =============================================================================

use tentaflow_protocol::message_body::{ChatAttachment, ChatMessage, ChatStreamChunk, ChatStreamEnd, ChatStreamRequest, ChatTurnState, ChatTurnStatus, ChatTurnsRequest};
use tentaflow_view::compose::ComposeMsg;
use tentaflow_view::data::Tone;
use tentaflow_view::talk::TalkMsg;
use tentaflow_view::{Cx, Say, Task};

use super::files::PART;
use super::kept::{made, Check, Failed, Kind, Message, Perf, Question, Via, SPOKEN};
use super::pace::{Meter, Pace};
use super::shows::{Does, Shows};
use super::stops::{is_fault, stop};
use super::{Chat, ChatMsg, Flow};
use crate::asks::{DropUpload, Piece, Upload};
use crate::link::{Follow, Refusal, Server, Why};
use crate::phone::{Phone, Voice};
use crate::place::named;

/// How often the speed is measured while an answer comes.
const SAMPLE_MS: u32 = 1_000;
/// So long the server may think about what became of an answer.
const CHECK_MS: u32 = 10_000;
/// An answer written in another window is asked about again after this time.
const RECHECK_MS: u32 = 3_000;
/// The server tells of so many answers at once.
const MANY: usize = 200;

/// The answer that is being written.
pub struct Turn {
    pub number: u64,
    pub conv: String,
    pub msg: u64,
    meter: Meter,
    /// Numbers it gave to the speed of the conversation, to be taken back.
    pushed: usize,
    /// Nothing of the answer is there yet.
    fresh: bool,
    /// What stands there was a plan, and what comes next takes its place.
    pub delegated: bool,
    /// The names of the files that went with the question.
    names: Vec<String>,
    /// It is spoken too, and all of its text comes with its end.
    aloud: bool,
    /// The question that was said aloud, until somebody understood it.
    pub unheard: Option<u64>,
    _work: Task,
}

/// What comes to an answer.
#[derive(Clone, Debug)]
pub enum Came {
    /// So much of the picture is at the server, in percent.
    Sending(u32),
    /// All of it, and the question went after it.
    Sent,
    /// The picture could not be read any more.
    Unread,
    Piece(ChatStreamChunk),
    End(ChatStreamEnd),
    No(Refusal),
    /// The flow stopped, and says why.
    Refused(String),
    /// The line broke.
    Broke,
    /// What was said aloud, in words.
    Heard(String),
    /// A piece of the answer to be heard; `None` when it could not be read.
    Sound(Option<Voice>),
}

/// A picture on its way to the server, which forgets what it got when the
/// question does not go after all.
struct Sending {
    server: Server,
    id: String,
    is_there: bool,
}

impl Drop for Sending {
    fn drop(&mut self) {
        if !self.is_there {
            drop(self.server.ask(DropUpload { upload_id: self.id.clone() }));
        }
    }
}

/// Why a stream has no more to say.
pub(super) fn over(why: Refusal) -> Came {
    match why.why {
        Why::Away | Why::Broke | Why::Ended => Came::Broke,
        _ => Came::No(why),
    }
}

impl Chat {
    pub(super) fn message(&mut self, id: u64) -> Option<&mut Message> {
        self.kept.all.iter_mut().find_map(|own| own.message(id))
    }

    /// What became of the last answer is not known yet: a question sent now could
    /// be read before that answer is stored.
    pub(super) fn last_is_asked(&self) -> bool {
        self.conv().and_then(|own| own.messages.last()).is_some_and(|last| self.checks.contains_key(&last.id))
    }

    // ---- a new question -------------------------------------------------------------

    /// Somebody wants to send what is written.
    pub(super) fn sends(&mut self, cx: &mut Cx<ChatMsg>) {
        let compose = &self.talk.compose;
        // An answer to an agent goes on its way whatever else is done. Without
        // words there is nothing to send, and the place to write says so.
        if !compose.asked && !compose.is_empty() {
            if self.turn.is_some() || self.away {
                return;
            }
            if matches!(self.flow, Flow::Nobody) {
                return cx.say(Say::bad(self.t("chat.off")));
            }
            // Sent now, the message would go without them.
            if compose.waits_for_files() {
                return cx.say(Say::new(Tone::Info, self.t("chat.file.reading")));
            }
            if let Some(why) = self.picture_keeps() {
                return cx.say(why);
            }
            if matches!(self.flow, Flow::Unknown) || self.last_is_asked() {
                self.queued = Some(self.conversation(cx));
                return;
            }
        }
        self.talk_told(TalkMsg::Compose(ComposeMsg::Send), cx);
    }

    /// The message left the place where it was written.
    pub(super) fn says(&mut self, text: &str, cx: &mut Cx<ChatMsg>) {
        let conv = self.conversation(cx);
        let tickets: Vec<u32> = std::mem::take(&mut self.talk.compose.sent).iter().map(|file| file.ticket).collect();
        let mut unsent = self.unsent.remove(&conv).unwrap_or_default();
        let question = Question { text: text.to_owned(), attachments: unsent.attached(tickets.iter().copied()), picture: unsent.picture.as_ref().map(|own| own.sent()), own: false };
        cx.effects.extend(tickets.into_iter().map(tentaflow_view::Effect::Forget));
        self.shows_picture();
        if let Some(own) = self.kept.get_mut(&conv).filter(|own| own.messages.is_empty()) {
            own.name_after(text);
        }
        self.asks(question, cx);
    }

    fn numbered(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    /// Adds the question with a place for its answer to the conversation, and
    /// sends it. One the program asks by itself is not shown.
    pub(super) fn asks(&mut self, question: Question, cx: &mut Cx<ChatMsg>) {
        let Some(conv) = self.here.clone() else { return };
        let now = self.now();
        let via = if self.phone.is_some() { Via::Voice } else { Via::Text };
        let mut said = Vec::new();
        if !question.own {
            let mut mine = Message::mine(self.numbered(), &question.text, now);
            (mine.attachments, mine.picture, mine.answer.via) = (question.attachments.clone(), question.picture.clone(), via);
            said.push(mine);
        }
        let mut answer = Message::answer(self.numbered(), named(self.server.place().random()), now);
        (answer.asked, answer.answer.via) = (question.own.then(|| question.text.clone()), via);
        let id = answer.id;
        said.push(answer);
        if let Some(own) = self.kept.get_mut(&conv) {
            own.messages.extend(said);
            own.updated_at = now;
        }
        self.runs(id, question, None, cx);
    }

    /// Sends the question of the answer with this number. `again` names the
    /// execution whose answer is written once more.
    fn runs(&mut self, id: u64, question: Question, again: Option<String>, cx: &mut Cx<ChatMsg>) {
        let (Flow::Is(flow), Some(conv)) = (&self.flow, self.here.clone()) else { return };
        let flow = flow.clone();
        let thinks = self.t("agents.thinks").to_owned();
        let Some(own) = self.message(id) else { return };
        (own.streaming, own.status) = (true, thinks);
        let turn_id = own.answer.turn_id.clone().unwrap_or_default();
        self.sent.insert(turn_id.clone());
        // Whatever agents brought so far is read by this answer.
        self.behind.is_read();
        self.number += 1;
        let number = self.number;
        let names = question.attachments.iter().map(|file| file.name.clone()).collect();
        let aloud = self.phone.is_some();
        let unheard = (aloud && question.text == SPOKEN).then_some(id - 1);
        let work = if aloud { self.asks_aloud(number, flow, conv.clone(), turn_id, question.text, cx) } else { self.asks_written(number, flow, conv.clone(), turn_id, question, again, cx) };
        self.turn = Some(Turn { number, conv, msg: id, meter: Meter::new(self.server.place().now()), pushed: 0, fresh: true, delegated: false, names, aloud, unheard, _work: work });
        cx.after(SAMPLE_MS, ChatMsg::Sample(number));
        self.saves(cx);
        self.shows();
        self.lists();
        self.talk.change(cx, ChatMsg::Talk, |talk, cx| talk.to_end(cx));
    }

    #[expect(clippy::too_many_arguments, reason = "each of them is a part of the one question")]
    fn asks_written(&mut self, number: u64, flow: String, conv: String, turn_id: String, question: Question, again: Option<String>, cx: &mut Cx<ChatMsg>) -> Task {
        let ask = ChatStreamRequest {
            // The models come from the flow; one is named only when they do not
            // read the picture.
            model_id: question.picture.as_ref().map_or_else(String::new, |own| own.model.clone()),
            messages: vec![ChatMessage { role: "user".into(), content: question.text, reasoning_content: None }],
            temperature: None,
            max_tokens: None,
            flow_id: Some(flow),
            session_id: Some(conv),
            attachments: question.attachments.into_iter().map(|file| ChatAttachment { name: file.name, content: file.content.into_bytes() }).collect(),
            picture: None,
            turn_id: Some(turn_id),
            repeat_of: again,
        };
        let original = question.picture.and_then(|own| self.originals.get(&own.id).copied());
        match original {
            Some((ticket, size)) => self.sends_picture(number, ticket, size, ask, cx),
            None => {
                // Asked here and not later: a stop must not come before it.
                let answer = self.server.follow(ask);
                cx.run(move |tell| listens(answer, move |came| tell.say(ChatMsg::Came(number, came))))
            }
        }
    }

    /// Brings the picture to the server first, and sends the question after it.
    fn sends_picture(&mut self, number: u64, ticket: u32, size: f64, mut ask: ChatStreamRequest, cx: &mut Cx<ChatMsg>) -> Task {
        let server = self.server.clone();
        let place = server.place().clone();
        let id = named(place.random());
        cx.run(move |tell| async move {
            let says = move |came| tell.say(ChatMsg::Came(number, came));
            let mut sending = Sending { server: server.clone(), id: id.clone(), is_there: false };
            let parts = (size / PART).ceil().max(1.0) as u32;
            for seq in 0..parts {
                says(Came::Sending(seq * 100 / parts));
                let from = f64::from(seq) * PART;
                let Some(bytes) = place.read(ticket, from, (from + PART).min(size)).await else { return says(Came::Unread) };
                if let Err(why) = server.ask(Upload { upload_id: id.clone(), seq, total_chunks: parts, bytes }).await {
                    return says(over(why));
                }
            }
            sending.is_there = true;
            ask.picture = Some(id);
            let answer = server.follow(ask);
            says(Came::Sent);
            listens(answer, says).await;
        })
    }

    // ---- while it is written ----------------------------------------------------------

    pub(super) fn comes(&mut self, number: u64, came: Came, cx: &mut Cx<ChatMsg>) {
        let Some(turn) = self.turn.as_ref().filter(|own| own.number == number) else {
            cx.draw = false;
            return;
        };
        let id = turn.msg;
        match came {
            Came::Sending(percent) => {
                let says = self.locale.with("chat.picture.sending", &[&percent.to_string()]);
                self.status(id, says);
            }
            Came::Sent => {
                let now = self.server.place().now();
                if let Some(turn) = &mut self.turn {
                    turn.meter.restart(now);
                }
                self.status(id, self.t("agents.thinks").to_owned());
            }
            Came::Unread => {
                let failed = Failed { kind: Kind::Fault, reason: Some(self.t("picture.read").into()), last: true };
                self.fails(failed, cx);
            }
            Came::Piece(piece) => self.piece(piece, cx),
            Came::End(end) => self.ends(end, cx),
            Came::No(why) => self.refuses(&why.says, cx),
            Came::Refused(why) => self.refuses(&why, cx),
            Came::Heard(text) => self.heard(&text, cx),
            Came::Sound(voice) => {
                cx.draw = false;
                self.phones(cx, |phone, cx| phone.plays(voice, cx));
            }
            Came::Broke => self.fails(Failed::new(Kind::Interrupted), cx),
        }
    }

    fn status(&mut self, id: u64, says: String) {
        if let Some(own) = self.message(id) {
            own.status = says;
        }
        self.shows_one(id);
    }

    fn piece(&mut self, piece: ChatStreamChunk, cx: &mut Cx<ChatMsg>) {
        let now = self.server.place().now();
        let Some(turn) = &mut self.turn else { return };
        let (id, conv) = (turn.msg, turn.conv.clone());
        // It is named before the first word, so an answer that fails leads to what
        // was recorded of it too.
        if let Some(run) = piece.run_id {
            if let Some(own) = self.kept.get_mut(&conv).and_then(|own| own.message(id)) {
                own.answer.run_id = Some(run);
            }
            self.saves_soon(cx);
        }
        if piece.delta.is_empty() {
            cx.draw = false;
            return;
        }
        // Its words name what is inside the server; they are no part of an answer.
        if is_fault(&piece.delta) {
            return self.refuses(piece.delta.trim(), cx);
        }
        let Some(turn) = &mut self.turn else { return };
        if turn.meter.comes(now) {
            let first = turn.meter.first_ms();
            self.pace(&conv).first(first.unwrap_or(0.0));
        }
        let Some(turn) = &mut self.turn else { return };
        let begins = std::mem::take(&mut turn.fresh) | std::mem::take(&mut turn.delegated);
        if let Some(own) = self.kept.get_mut(&conv) {
            own.updated_at = now as i64;
            if let Some(own) = own.message(id) {
                if begins {
                    own.answer.text.clear();
                }
                own.answer.text.push_str(&piece.delta);
            }
        }
        self.saves_soon(cx);
        self.shows_one(id);
    }

    /// How fast answers come in this conversation, with those from before.
    pub(super) fn pace(&mut self, conv: &str) -> &mut Pace {
        let kept = &self.kept;
        self.paces.entry(conv.to_owned()).or_insert_with(|| Pace::of(kept.get(conv).iter().flat_map(|own| &own.messages).filter_map(|own| own.answer.perf.as_ref())))
    }

    pub(super) fn samples(&mut self, number: u64, cx: &mut Cx<ChatMsg>) {
        cx.draw = false;
        let now = self.server.place().now();
        let Some(turn) = self.turn.as_mut().filter(|own| own.number == number) else { return };
        cx.after(SAMPLE_MS, ChatMsg::Sample(number));
        let Some(rate) = turn.meter.sample(now) else { return };
        let conv = turn.conv.clone();
        if self.pace(&conv).push(rate) {
            cx.draw = true;
            if let Some(turn) = &mut self.turn {
                turn.pushed += 1;
            }
        }
    }

    // ---- its end ----------------------------------------------------------------------

    fn ends(&mut self, end: ChatStreamEnd, cx: &mut Cx<ChatMsg>) {
        let Some(turn) = &mut self.turn else { return };
        let (id, mut fresh, aloud) = (turn.msg, turn.fresh, turn.aloud);
        let Some(own) = self.kept.get_mut(&turn.conv).and_then(|own| own.message(id)) else { return };
        // The whole text, for when its pieces were lost on the way. Those of a spoken
        // answer end when its sound does not yet.
        if let Some(text) = end.text.as_ref().filter(|text| (fresh || aloud) && !text.is_empty()) {
            own.answer.text.clone_from(text);
            fresh = false;
        }
        own.answer.documents = made(end.documents.clone());
        // A small model may end right after it made a file: that is the answer then.
        if fresh && own.answer.documents.is_empty() {
            return self.fails(Failed::new(Kind::Empty), cx);
        }
        self.measures(Some(&end));
        self.settles(end.stored, cx);
        self.phones(cx, |phone, _| phone.finishes());
    }

    /// Keeps how fast it came. The numbers of the server win: nothing on the way
    /// here is in them.
    fn measures(&mut self, end: Option<&ChatStreamEnd>) {
        let Some(turn) = &self.turn else { return };
        let (id, conv, meter) = (turn.msg, turn.conv.clone(), turn.meter.clone());
        let theirs = |own: f64| (own > 0.0).then_some(own);
        let rate = end.and_then(|own| theirs(f64::from(own.decode_tps))).or(meter.overall()).unwrap_or(0.0);
        let first = end.and_then(|own| theirs(f64::from(own.ttft_ms))).or(meter.first_ms()).unwrap_or(0.0);
        let pace = self.pace(&conv);
        if !meter.sampled {
            pace.push(rate);
        }
        pace.first(first);
        let number = |of: fn(&ChatStreamEnd) -> u32| end.map_or(0.0, |own| f64::from(of(own)));
        let perf = Perf { decode_tps: rate, ttft_ms: first, completion_tokens: number(|own| own.completion_tokens), prompt_tokens: number(|own| own.prompt_tokens), total_ms: number(|own| own.total_ms) };
        if let Some(own) = self.message(id) {
            own.answer.perf = Some(perf);
        }
    }

    /// The server said no, and `says` is why, in its own words.
    fn refuses(&mut self, says: &str, cx: &mut Cx<ChatMsg>) {
        let Some(turn) = &self.turn else { return };
        let (id, stop) = (turn.msg, stop(&self.locale, says, &turn.names));
        if stop.past {
            if let Some(previous) = self.message(id).and_then(|own| own.previous.as_mut()) {
                previous.past = true;
            }
        }
        self.fails(Failed { kind: stop.kind, reason: stop.reason, last: stop.last }, cx);
    }

    fn fails(&mut self, failed: Failed, cx: &mut Cx<ChatMsg>) {
        let Some(turn) = &mut self.turn else { return };
        // An answer without an end says nothing about how fast answers come.
        let (id, conv, pushed) = (turn.msg, turn.conv.clone(), std::mem::take(&mut turn.pushed));
        self.pace(&conv).forget(pushed);
        let (kind, reason) = (failed.kind, failed.reason.clone());
        if let Some(own) = self.message(id) {
            own.answer.failed = Some(failed);
        }
        if self.settles(false, cx) && kind != Kind::Interrupted {
            self.says_unheard(kind, reason.as_deref(), cx);
        }
        self.phones(cx, Phone::hushes);
    }

    /// Nobody wants the rest of it. What came stays, unless all of it was stored
    /// before that.
    pub(super) fn cuts(&mut self, cx: &mut Cx<ChatMsg>) {
        let Some(id) = self.turn.as_ref().map(|own| own.msg) else { return };
        if let Some(own) = self.message(id) {
            own.answer.stopped = true;
        }
        self.measures(None);
        self.settles(false, cx);
    }

    /// Nothing more comes. The answer is what stands here only when the server
    /// said it is in the conversation; about any other it is asked. `true` when it
    /// is gone, because nobody understood the question.
    fn settles(&mut self, stored: bool, cx: &mut Cx<ChatMsg>) -> bool {
        let Some(turn) = self.turn.take() else { return false };
        let (id, conv, unheard, now) = (turn.msg, turn.conv.clone(), turn.unheard, self.now());
        // The stream is closed before anything is asked about it.
        drop(turn);
        if let Some(own) = self.kept.get_mut(&conv) {
            own.updated_at = now;
            if let Some(own) = own.message(id) {
                own.streaming = false;
                own.status.clear();
                if stored {
                    own.stands();
                }
            }
        }
        let is_gone = !stored && self.drops_unheard(&conv, id, unheard);
        if !stored && !is_gone {
            self.checks_one(&conv, id, cx);
        }
        self.saves(cx);
        self.shows();
        self.lists();
        self.presents(cx);
        is_gone
    }

    // ---- what became of an answer -------------------------------------------------------

    /// Asks what became of an answer whose end was not seen here.
    fn checks_one(&mut self, conv: &str, id: u64, cx: &mut Cx<ChatMsg>) {
        let away = self.away;
        let Some(own) = self.kept.get_mut(conv).and_then(|own| own.message(id)) else { return };
        // One written in another window is, until it is known otherwise.
        if own.check != Some(Check::Running) {
            own.check = Some(Check::Asking);
        }
        let Some(turn_id) = own.answer.turn_id.clone() else { return };
        // The line that comes back asks.
        if away {
            return;
        }
        self.number += 1;
        let number = self.number;
        self.checks.insert(id, number);
        let answer = self.server.ask_for(ChatTurnsRequest { session_id: conv.to_owned(), stop: self.sent.contains(&turn_id), turn_ids: vec![turn_id], texts: true }, CHECK_MS);
        let conv = conv.to_owned();
        cx.ask(async move { ChatMsg::Checked { conv, id, number, turns: answer.await.map(|own| own.turns) } }).keep();
    }

    pub(super) fn checked(&mut self, conv: &str, id: u64, number: u64, turns: Result<Vec<ChatTurnStatus>, Refusal>, cx: &mut Cx<ChatMsg>) {
        // Asked again meanwhile; the newest question counts.
        if self.checks.get(&id) != Some(&number) {
            cx.draw = false;
            return;
        }
        self.checks.remove(&id);
        let Some(own) = self.kept.get_mut(conv).and_then(|own| own.message(id)) else { return };
        match turns {
            Ok(turns) => match turns.into_iter().next() {
                Some(status) => own.apply(status),
                None => own.check = Some(Check::Failed),
            },
            Err(why) if matches!(why.why, Why::Away | Why::Broke | Why::Ended) => {}
            Err(_) => own.check = Some(Check::Failed),
        }
        self.changed(conv, cx);
    }

    /// Asks about every answer of the conversation on the screen. One may have
    /// been replaced in another window, or made from a document the person may
    /// not read any more.
    pub(super) fn reviews(&mut self, cx: &mut Cx<ChatMsg>) {
        let Some(own) = self.conv().filter(|_| !self.away) else { return };
        let conv = own.id.clone();
        let known = || own.messages.iter().filter(|own| own.answer.turn_id.is_some() && !own.streaming);
        let open: Vec<u64> = known().filter(|own| own.check.is_some()).map(|own| own.id).collect();
        let settled: Vec<String> = known().filter(|own| own.check.is_none()).filter_map(|own| own.answer.turn_id.clone()).collect();
        for id in open {
            self.checks_one(&conv, id, cx);
        }
        for part in settled.chunks(MANY) {
            let answer = self.server.ask_for(ChatTurnsRequest { session_id: conv.clone(), turn_ids: part.to_vec(), stop: false, texts: false }, CHECK_MS);
            let conv = conv.clone();
            // Whoever gets no answer here asks at the next occasion.
            cx.run(|tell| async move {
                if let Ok(own) = answer.await {
                    tell.say(ChatMsg::Reviewed { conv, turns: own.turns });
                }
            })
            .keep();
        }
    }

    pub(super) fn reviewed(&mut self, conv: &str, turns: Vec<ChatTurnStatus>, cx: &mut Cx<ChatMsg>) {
        let Some(own) = self.kept.get_mut(conv) else { return };
        let (mut asks, mut changed) = (Vec::new(), false);
        for status in turns {
            // The question may have been asked again meanwhile.
            let Some(own) = own.messages.iter_mut().find(|own| own.answer.turn_id.as_ref() == Some(&status.turn_id) && !own.streaming && own.check.is_none()) else { continue };
            let answer = &own.answer;
            let stands = status.answer.as_ref();
            let misses = answer.withheld || answer.failed.is_some() || answer.stopped || stands.is_none_or(|stands| stands.turn_id != status.turn_id);
            if status.state == ChatTurnState::Answered && stands.is_some_and(|stands| stands.stored) && misses {
                asks.push(own.id);
            } else {
                let before = own.clone();
                own.apply(status);
                changed |= *own != before;
            }
        }
        changed |= !asks.is_empty();
        for id in asks {
            self.checks_one(conv, id, cx);
        }
        cx.draw = changed;
        if changed {
            self.changed(conv, cx);
        }
    }

    /// Something else is known of the answers of a conversation.
    fn changed(&mut self, conv: &str, cx: &mut Cx<ChatMsg>) {
        self.saves(cx);
        if !self.is_here(conv) {
            return;
        }
        self.shows();
        self.lists();
        self.goes_on(cx);
        if self.conv().is_some_and(|own| own.messages.iter().any(|own| own.check == Some(Check::Running))) {
            self.recheck += 1;
            cx.after(RECHECK_MS, ChatMsg::Recheck(self.recheck));
        }
    }

    pub(super) fn rechecks(&mut self, number: u64, cx: &mut Cx<ChatMsg>) {
        cx.draw = false;
        let Some(own) = self.conv().filter(|_| number == self.recheck) else { return };
        let conv = own.id.clone();
        let elsewhere: Vec<u64> = own.messages.iter().filter(|own| own.check == Some(Check::Running)).map(|own| own.id).collect();
        for id in elsewhere {
            self.checks_one(&conv, id, cx);
        }
    }

    // ---- once more --------------------------------------------------------------------

    /// Does what is offered beside an answer. The new answer takes the place of
    /// the one there, so no question ever has two.
    pub(super) fn does(&mut self, id: u64, does: Does, cx: &mut Cx<ChatMsg>) {
        let Some(own) = self.conv() else { return };
        let Some(at) = own.at(id) else { return };
        let has = |id: &str| self.originals.contains_key(id);
        // What was offered may not be possible any more.
        if (Shows { locale: &self.locale, runs: self.runs, has: &has }).does(own, at) != Some(does) {
            return;
        }
        let (conv, question) = (own.id.clone(), own.question(at));
        if does == Does::Check {
            self.checks_one(&conv, id, cx);
            return self.shows();
        }
        let Some(question) = question.filter(|_| self.turn.is_none() && !self.away) else { return };
        match &self.flow {
            Flow::Unknown => return,
            Flow::Nobody => return cx.say(Say::bad(self.t("chat.off"))),
            Flow::Is(_) => {}
        }
        if does == Does::Anew {
            return self.asks(question, cx);
        }
        let (now, another) = (self.now(), named(self.server.place().random()));
        let Some(own) = self.message(id) else { return };
        let before = own.answer.turn_id.clone();
        own.begin_repeat(now);
        // The server never had the question, so this is still its first execution.
        let is_first = does == Does::Resend;
        if is_first {
            own.previous = None;
        }
        own.answer.turn_id = if is_first { before.clone() } else { Some(another) };
        self.runs(id, question, before.filter(|_| !is_first), cx);
    }

    /// Once the last agent is done and no answer is written, the model tells what
    /// came back.
    pub(super) fn presents(&mut self, cx: &mut Cx<ChatMsg>) {
        let is_known = self.conv().is_some_and(|own| !matches!(own.messages.last().and_then(|own| own.check), Some(Check::Asking | Check::Running)));
        if self.behind.is_ready() && self.turn.is_none() && !self.away && is_known && matches!(self.flow, Flow::Is(_)) {
            if self.phone.is_some() {
                let mut is_free = false;
                self.phones(cx, |phone, cx| is_free = phone.thinks(cx));
                if !is_free {
                    return;
                }
            }
            self.asks(Question { text: self.t("chat.background").into(), own: true, ..Question::default() }, cx);
        }
    }
}

/// Tells every piece of an answer, and how it ended.
async fn listens(mut answer: Follow<Piece>, says: impl Fn(Came)) {
    loop {
        match answer.next().await {
            Some(Ok(Piece::More(piece))) => says(Came::Piece(piece)),
            Some(Ok(Piece::End(end))) => return says(Came::End(end)),
            Some(Err(why)) => return says(over(why)),
            None => return says(Came::Broke),
        }
    }
}
