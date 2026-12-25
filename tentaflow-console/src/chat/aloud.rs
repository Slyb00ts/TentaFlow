// =============================================================================
// File: tentaflow-console/src/chat/aloud.rs
// Purpose: A conversation had by voice: what a person said goes to the same flow
//          as a written question, and the answer comes back as words and sound.
// =============================================================================

use std::rc::Rc;

use tentaflow_protocol::message_body::{ChatStreamChunk, ChatStreamEnd, FlowInputValue, FlowInvokeChunk, FlowInvokeRequest, MePreferencesGetRequest};
use tentaflow_view::call::Said;
use tentaflow_view::data::Tone;
use tentaflow_view::face::Portrait;
use tentaflow_view::{Cx, Nested, Say, Task};

use super::kept::{Kind, Mode, Question, WithoutTools, SPOKEN};
use super::tools::split;
use super::turn::{over, Came};
use super::{Chat, ChatMsg, Flow};
use crate::asks::Spoken;
use crate::link::Follow;
use crate::phone::{Phone, PhoneMsg, Voice};
use crate::place::Audio;

impl Chat {
    /// There is a phone as long as the conversation on the screen is had by voice;
    /// without one the microphone is off.
    pub(super) fn picks_up(&mut self, cx: &mut Cx<ChatMsg>) {
        self.phone = None;
        if self.conv().is_none_or(|own| own.mode != Mode::Audio) {
            return;
        }
        let place = self.server.place().clone();
        let mut phone = Phone::new(place.clone(), self.locale.clone(), self.t("chat.it"));
        phone.set(self.all_said());
        phone.becomes(self.portrait.clone());
        phone.away(self.away, &mut Cx::default());
        self.phone = Some(Nested::new("phone", phone));
        // Which face the person chose. Nobody has to know why the other is not there.
        let chosen = self.server.ask(MePreferencesGetRequest {});
        cx.run(|tell| async move {
            let Ok(own) = chosen.await else { return };
            let portrait = if own.assistant.as_deref() == Some("doris") { place.part("portrait.mesh").await.and_then(|own| Portrait::read(&own)) } else { None };
            tell.say(ChatMsg::Face(portrait));
        })
        .keep();
    }

    #[cfg(test)]
    pub fn portrait(&self) -> Option<&Rc<Portrait>> {
        self.portrait.as_ref()
    }

    pub(super) fn face(&mut self, portrait: Option<Rc<Portrait>>) {
        self.portrait = portrait;
        if let Some(phone) = &self.phone {
            phone.becomes(self.portrait.clone());
        }
    }

    fn all_said(&self) -> Vec<Said> {
        (0..self.conv().map_or(0, |own| own.messages.len())).filter_map(|at| self.said_at(at)).collect()
    }

    fn said_at(&self, at: usize) -> Option<Said> {
        let own = self.conv()?.messages.get(at)?;
        let (id, at, mine) = (own.id.to_string().into(), Some(own.answer.ts), own.is_mine());
        if mine {
            let waits = own.answer.text == SPOKEN;
            return Some(Said { id, mine, says: if waits { "".into() } else { own.answer.text.clone().into() }, at, waits, about: None });
        }
        let about = own.answer.without_tools.map(|which| match which {
            WithoutTools::First => (self.t("chat.tools.off").into(), self.t("chat.tools.off.about").into()),
            WithoutTools::Again => (self.t("chat.tools.off.short").into(), "".into()),
        });
        Some(Said { id, mine, says: split(own.shown(), own.streaming).rest.to_owned().into(), at, waits: own.streaming, about })
    }

    /// Everything that was said, or only the message with this number, as it is now.
    pub(super) fn tells_phone(&mut self, id: Option<u64>) -> bool {
        if self.phone.is_none() {
            return false;
        }
        let one = id.and_then(|id| self.said_at(self.conv()?.at(id)?));
        let all = if one.is_none() { self.all_said() } else { Vec::new() };
        if let Some(phone) = &mut self.phone {
            match one {
                Some(one) => phone.put(one),
                None => phone.set(all),
            }
        }
        true
    }

    /// Does something with the phone, and what it tells after that.
    pub(super) fn phones(&mut self, cx: &mut Cx<ChatMsg>, does: impl FnOnce(&mut Phone, &mut Cx<PhoneMsg>)) {
        let Some(phone) = &mut self.phone else { return };
        for (name, _) in phone.change(cx, ChatMsg::Phone, does) {
            match name {
                "say" => self.hears(cx),
                "stop" => {
                    self.queued = None;
                    self.cuts(cx);
                }
                "ready" => self.presents(cx),
                "end" => self.switches(Mode::Text, cx),
                _ => {}
            }
        }
    }

    /// The person said something, and it lies in the phone.
    pub(super) fn hears(&mut self, cx: &mut Cx<ChatMsg>) {
        if !matches!(self.flow, Flow::Is(_)) {
            cx.say(Say::bad(self.t("chat.off")));
            return self.phones(cx, Phone::hushes);
        }
        self.cuts(cx);
        if self.last_is_asked() {
            self.queued.clone_from(&self.here);
            return;
        }
        self.asks(Question { text: SPOKEN.into(), ..Question::default() }, cx);
    }

    /// Asks the flow aloud: with the speech that waits, or with words of the program.
    pub(super) fn asks_aloud(&mut self, number: u64, flow: String, conv: String, turn_id: String, text: String, cx: &mut Cx<ChatMsg>) -> Task {
        let phone = self.phone.as_mut().expect("the conversation is had by voice");
        let input = if text == SPOKEN { FlowInputValue::Audio { mime: "audio/wav".into(), sample_rate: Some(phone.rate), bytes: std::mem::take(&mut phone.sent) } } else { FlowInputValue::Text(text) };
        let audio = phone.audio();
        let ask = FlowInvokeRequest {
            flow_id: Some(flow),
            model: String::new(),
            service_type: "chat".into(),
            inputs: vec![input],
            // What is said is said in the language of the program.
            language: Some(self.locale.language.to_owned()),
            session_id: Some(conv),
            output_audio: true,
            stt_model: None,
            tts_model: None,
            graph_sha256: None,
            turn_id: Some(turn_id),
            stepwise: false,
        };
        let answer = self.server.follow(ask);
        cx.run(move |tell| listens(answer, audio, move |came| tell.say(ChatMsg::Came(number, came))))
    }

    /// What was said is understood now.
    pub(super) fn heard(&mut self, text: &str, cx: &mut Cx<ChatMsg>) {
        let (text, now) = (text.trim(), self.now());
        let Some(turn) = self.turn.as_mut().filter(|_| !text.is_empty()) else { return };
        let (Some(id), conv) = (turn.unheard.take(), turn.conv.clone()) else { return };
        if let Some(own) = self.kept.get_mut(&conv) {
            own.name_after(text);
            own.updated_at = now;
            if let Some(own) = own.message(id) {
                own.answer.text = text.to_owned();
            }
        }
        self.saves(cx);
        self.shows_one(id);
        self.lists();
    }

    /// Nobody understood what was said, so there is nothing to show of it and
    /// nothing to ask about. `false` when there is.
    pub(super) fn drops_unheard(&mut self, conv: &str, answer: u64, question: Option<u64>) -> bool {
        let (Some(question), Some(own)) = (question, self.kept.get_mut(conv)) else { return false };
        own.messages.retain(|own| own.id != answer && own.id != question);
        true
    }

    /// Trying again helps only when nobody says why it did not work.
    pub(super) fn says_unheard(&self, kind: Kind, reason: Option<&str>, cx: &mut Cx<ChatMsg>) {
        cx.say(match (reason, kind) {
            (Some(reason), _) => Say::bad(reason),
            (_, Kind::Empty) => Say::new(Tone::Info, self.t("phone.silent")),
            (_, Kind::Unavailable) => Say::bad(self.t("chat.off")),
            _ => Say::bad(self.t("phone.unheard")),
        });
    }
}

/// Tells every piece of an answer that is also spoken, and how it ended.
async fn listens(mut answer: Follow<Spoken>, audio: Option<Rc<dyn Audio>>, says: impl Fn(Came)) {
    loop {
        let piece = match answer.next().await {
            Some(Ok(Spoken::More(piece))) => piece,
            Some(Ok(Spoken::End(end))) => {
                return says(match end.error {
                    Some(why) => Came::Refused(why),
                    None => Came::End(ChatStreamEnd { prompt_tokens: 0, completion_tokens: 0, text: end.text, ttft_ms: 0, prefill_tps: 0.0, decode_tps: 0.0, total_ms: 0, documents: Vec::new(), stored: end.stored }),
                })
            }
            Some(Err(why)) => return says(over(why)),
            None => return says(Came::Broke),
        };
        match piece {
            FlowInvokeChunk::Text { delta, .. } => says(Came::Piece(ChatStreamChunk { delta, run_id: None })),
            FlowInvokeChunk::Run { run_id } => says(Came::Piece(ChatStreamChunk { delta: String::new(), run_id: Some(run_id) })),
            FlowInvokeChunk::Transcript { text } => says(Came::Heard(text)),
            FlowInvokeChunk::Audio { mime, sample_rate, bytes, text, .. } => {
                let text = text.map(Rc::from);
                let Some(audio) = audio.as_ref().filter(|_| !bytes.is_empty()) else { continue };
                // It is read here and not later, so the pieces stay one after another.
                let voice = if mime == "audio/pcm" { Voice::read(&bytes, sample_rate.unwrap_or(0), text) } else { audio.reads(bytes).await.map(|(samples, rate)| Voice { samples, rate, says: text }) };
                says(Came::Sound(voice));
            }
            _ => {}
        }
    }
}
