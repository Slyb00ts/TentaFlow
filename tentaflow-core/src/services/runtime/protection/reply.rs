// ============ File: reply.rs - Check answers before disclosing them, a streamed one paragraph by paragraph, including markers split across transport frames. ============

use super::super::executor::{ExecutorChunkStream, ExecutorError};
use super::{
    content::{arguments, questions, symbol, texts_in},
    deny, inspect, Access, Attempt, Error, Inspection, Invocation, Result, Vault,
};
use crate::api::openai::types::{
    ChatCompletionChunk, ChatCompletionResponse, ContentPart, FunctionCallDelta, MessageContent,
    ToolCallDelta,
};
use crate::compliance::privacy::aside::{Aside, Parts};
use crate::flow_engine::dispatchers_impl::protection_reason;
use crate::services::document::{whole_page, READING};
use futures::StreamExt;
use std::collections::BTreeMap;
use tentaflow_privacy::Mode;

type Dispatch<T> = std::result::Result<T, ExecutorError>;

/// A refusal met while a stream is being read, in the type the edges of a stream look for.
fn refusal(error: Error) -> anyhow::Error {
    deny(error).into_anyhow()
}

/// How a stream that broke off is reported. Another node may have refused the call, and then
/// its code stays. Any other message could quote what the model was given.
fn broken(error: &anyhow::Error) -> anyhow::Error {
    match protection_reason(error) {
        Some(reason) => ExecutorError::Protection(reason).into_anyhow(),
        None => anyhow::anyhow!("model stream failed"),
    }
}

impl Invocation {
    async fn review<T: Send + 'static>(
        self,
        mut value: T,
        check: impl FnOnce(&mut T, &mut Inspection, Option<&Vault>) -> Result<()> + Send + 'static,
    ) -> Dispatch<T> {
        tokio::task::spawn_blocking(move || {
            let mut result = self.authorize();
            if self.examined {
                result = result.and_then(|_| {
                    self.inspected(|batch, vault| check(&mut value, batch, vault))?;
                    self.authorize()
                });
            }
            self.attempt
                .finish(if result.is_ok() {
                    "completed"
                } else {
                    "failed"
                })
                .map_err(deny)?;
            result.map_err(deny)?;
            Ok(value)
        })
        .await
        .map_err(|_| ExecutorError::Protection("answer_unavailable"))?
    }

    fn inspected(
        &self,
        check: impl FnOnce(&mut Inspection, Option<&Vault>) -> Result<()>,
    ) -> Result<()> {
        inspect(
            &self.db,
            &self.trace,
            Some(&self.operation),
            "privacy.output",
            &self.inputs,
            |batch| {
                batch.issued = self.vault.issued_markers();
                batch.fragments = self.vault.fragments();
                check(batch, (!self.forced_form).then_some(&self.vault))
            },
        )
        .map(drop)
    }

    /// Checks an answer while it is being written. A stream that broke off is a part too, with
    /// the word its evidence ends with.
    fn read_along(self, parts: &mut Parts<Said, ChatCompletionChunk>) -> Result<()> {
        let mut replies = BTreeMap::<u32, Answer>::new();
        let mut broken = None;
        // What is handed out cannot be taken back, so whoever leaves after it has had the answer.
        let mut ended = false;
        let result = self.inspected(|batch, vault| {
            parts.each(|said| match said {
                Ok(mut frame) => {
                    if frames(&mut replies, &mut frame, batch, vault)? {
                        self.authorize()?;
                    }
                    ended |= finishes(&frame);
                    Ok(frame)
                }
                Err(status) => {
                    broken = Some(status);
                    Err(Error::Unavailable)
                }
            })
        });
        match (broken, &result) {
            (Some(status), _) => self.attempt.finish(status)?,
            (None, Err(_)) => self.attempt.finish("failed")?,
            (None, Ok(())) if ended => self.attempt.finish("completed")?,
            // Dropped before its end, by whoever was reading it.
            (None, Ok(())) => {}
        }
        result
    }
}

/// A frame of a stream, or the word that its evidence ends with when it broke off.
type Said = std::result::Result<ChatCompletionChunk, &'static str>;

/// What an answer passes on its way out.
enum Along {
    /// Only its end is taken down.
    Open(Attempt),
    Examined(Aside<Said, ChatCompletionChunk>),
}

impl Along {
    async fn read(&mut self, frame: ChatCompletionChunk) -> Result<ChatCompletionChunk> {
        match self {
            Self::Open(attempt) => {
                if finishes(&frame) {
                    attempt.done();
                }
                Ok(frame)
            }
            Self::Examined(check) => check.read(Ok(frame)).await,
        }
    }

    async fn end(self, status: &'static str) -> Result<()> {
        match self {
            Self::Open(attempt) => tokio::task::spawn_blocking(move || attempt.finish(status))
                .await
                .map_err(|_| Error::Unavailable)?,
            Self::Examined(mut check) => {
                if status != "completed" {
                    // It ends with this word, and has nothing to say to it.
                    let _ = check.read(Err(status)).await;
                }
                check.end().await
            }
        }
    }
}

fn finishes(frame: &ChatCompletionChunk) -> bool {
    frame
        .choices
        .iter()
        .any(|choice| choice.finish_reason.is_some())
}

/// Checks what the model hands to a tool. A tool never receives the data behind a marker, so a
/// call that names one in any form could only act on a meaningless word. Only the question put to
/// a search in the person's own sources may hold one: Core makes that search itself, and reads
/// there what the marker stands for.
fn handed_to_tool(
    batch: &mut Inspection,
    tool: &str,
    args: &mut String,
    vault: Option<&Vault>,
) -> Result<()> {
    let refusal = || Error::Review("unexpected_marker");
    if !texts_in(args).iter().any(|text| batch.names_marker(text)) {
        return arguments(batch, args, Mode::Anonymize, None);
    }
    let vault = vault.ok_or_else(refusal)?;
    let mut call: serde_json::Value = serde_json::from_str(args).map_err(|_| refusal())?;
    let asked: Vec<_> = questions(tool, &mut call)
        .into_iter()
        .map(std::mem::take)
        .collect();
    // What is left names sources, limits and filters, and a marker has no meaning there.
    let mut rest = call.to_string();
    if texts_in(&rest).iter().any(|text| batch.names_marker(text)) {
        return Err(refusal());
    }
    arguments(batch, &mut rest, Mode::Anonymize, None)?;
    call = serde_json::from_str(&rest)?;
    for (place, mut question) in questions(tool, &mut call).into_iter().zip(asked) {
        batch.question(&mut question, vault)?;
        *place = question;
    }
    *args = call.to_string();
    Ok(())
}

/// Checks a whole answer.
fn message(
    result: &mut ChatCompletionResponse,
    batch: &mut Inspection,
    vault: Option<&Vault>,
) -> Result<()> {
    result.transcribed_text = None;
    result.speaker_name = None;
    result.speaker_id = None;
    result.detected_tools = None;
    result.detected_intent = None;
    for choice in &mut result.choices {
        choice.logprobs = None;
        let message = &mut choice.message;
        message.name = None;
        if let Some(reasoning) = &mut message.reasoning_content {
            batch.answer(reasoning, None)?;
        }
        if let Some(audio) = &mut message.audio {
            if let Some(text) = &mut audio.transcript {
                batch.answer(text, None)?;
            }
        }
        let said = message.role == "assistant" && message.tool_calls.is_none();
        let visible = vault.filter(|_| said);
        match &mut message.content {
            Some(MessageContent::Text(text)) => batch.answer(text, visible)?,
            Some(MessageContent::Parts(parts)) => {
                // One of several parts does not show a structure that began in another.
                let visible = visible.filter(|_| parts.len() == 1);
                for part in parts {
                    match part {
                        ContentPart::Text { text } => batch.answer(text, visible)?,
                        _ => return Err(Error::Review("unsupported_answer")),
                    }
                }
            }
            None => {}
        }
        for call in message.tool_calls.iter_mut().flatten() {
            symbol(&call.id)?;
            symbol(&call.function.name)?;
            symbol(&call.tool_type)?;
            let function = &mut call.function;
            handed_to_tool(batch, &function.name, &mut function.arguments, vault)?;
        }
    }
    Ok(())
}

/// A text that comes in pieces and leaves in whole paragraphs.
#[derive(Default)]
struct Paragraphs {
    waiting: String,
    /// What has left, as it was checked.
    so_far: String,
}

impl Paragraphs {
    /// The paragraphs that are complete, or with the end of the answer all that is left.
    fn release(
        &mut self,
        last: bool,
        batch: &mut Inspection,
        vault: Option<&Vault>,
    ) -> Result<Option<String>> {
        let whole = |end: &str| self.waiting.rfind(end).map_or(0, |at| at + end.len());
        let ready = match last {
            true => self.waiting.len(),
            false => whole("\n\n").max(whole("\n\r\n")),
        };
        if self.waiting.len() > 32 * 1024 * 1024 {
            return Err(Error::Review("text_size_limit"));
        }
        if ready == 0 {
            return Ok(None);
        }
        let rest = self.waiting.split_off(ready);
        let mut text = std::mem::replace(&mut self.waiting, rest);
        batch.goes_on(&mut self.so_far, &mut text, vault)?;
        Ok(Some(text))
    }
}

/// What came so far of one answer.
#[derive(Default)]
struct Answer {
    content: Paragraphs,
    reasoning: Paragraphs,
    tools: BTreeMap<u32, (String, String)>,
    hidden: bool,
}

/// Leaves in `frame` what may be shown now, and says whether that is any text. A call of a tool
/// is judged as a whole, so what it is given goes out with the end of the answer.
fn frames(
    replies: &mut BTreeMap<u32, Answer>,
    frame: &mut ChatCompletionChunk,
    batch: &mut Inspection,
    vault: Option<&Vault>,
) -> Result<bool> {
    let mut told = false;
    frame.transcribed_text = None;
    frame.speaker_name = None;
    frame.speaker_id = None;
    frame.detected_intent = None;
    frame.detected_tools = None;
    for choice in &mut frame.choices {
        choice.logprobs = None;
        let last = choice.finish_reason.is_some();
        let reply = replies.entry(choice.index).or_default();
        let delta = &mut choice.delta;
        reply.hidden |= delta.role.as_ref().is_some_and(|s| s != "assistant");
        let content = delta.content.take().unwrap_or_default();
        let reasoning = delta.reasoning_content.take().unwrap_or_default();
        reply.content.waiting.push_str(&content);
        reply.reasoning.waiting.push_str(&reasoning);
        for call in delta.tool_calls.iter_mut().flatten() {
            if let Some(id) = call.id.as_ref().filter(|id| !id.is_empty()) {
                symbol(id)?;
            }
            if let Some(kind) = &call.tool_type {
                symbol(kind)?;
            }
            let (name, args) = reply.tools.entry(call.index).or_default();
            if let Some(function) = &mut call.function {
                if let Some(part) = function.name.as_ref().filter(|part| !part.is_empty()) {
                    symbol(part)?;
                    name.push_str(part);
                }
                args.push_str(&function.arguments.take().unwrap_or_default());
            }
        }
        // The thinking is over once the answer begins.
        let thought = last || !content.is_empty();
        let visible = vault.filter(|_| !reply.hidden && reply.tools.is_empty());
        delta.reasoning_content = reply.reasoning.release(thought, batch, None)?;
        delta.content = reply.content.release(last, batch, visible)?;
        told |= delta.content.is_some() || delta.reasoning_content.is_some();
        if !last {
            continue;
        }
        for (index, (name, mut args)) in std::mem::take(&mut reply.tools) {
            handed_to_tool(batch, &name, &mut args, vault)?;
            told = true;
            delta
                .tool_calls
                .get_or_insert_default()
                .push(ToolCallDelta {
                    index,
                    id: None,
                    tool_type: None,
                    function: Some(FunctionCallDelta {
                        name: None,
                        arguments: Some(args),
                    }),
                });
        }
    }
    Ok(told)
}

impl Access {
    pub(crate) async fn service(self, response: Option<String>) -> Dispatch<String> {
        let Some(active) = self.0 else {
            return Err(ExecutorError::Protection("unbound_service"));
        };
        let Some(body) = response else {
            active.attempt.finish("failed").map_err(deny)?;
            return Err(ExecutorError::Protection("service_failed"));
        };
        let done = serde_json::from_str::<serde_json::Value>(&body)
            .is_ok_and(|object| object["status"].as_str() == Some("ok"));
        if !done {
            active.attempt.finish("failed").map_err(deny)?;
            return Err(ExecutorError::Protection("service_failed"));
        }
        active
            .review(body, |body, batch, vault| {
                let mut object: serde_json::Value = serde_json::from_str(body)?;
                if let Some(text) = object.get_mut("text") {
                    let mut value = text
                        .as_str()
                        .ok_or(Error::Review("invalid_response"))?
                        .to_owned();
                    batch.answer(&mut value, vault)?;
                    *text = serde_json::Value::String(value);
                    *body = serde_json::to_string(&object)?;
                }
                Ok(())
            })
            .await
    }

    pub(in crate::services::runtime) fn pcm(
        self,
        stream: Dispatch<futures::stream::BoxStream<'static, anyhow::Result<Vec<u8>>>>,
    ) -> Dispatch<futures::stream::BoxStream<'static, anyhow::Result<Vec<u8>>>> {
        let mut input = match stream {
            Ok(value) => value,
            Err(error) => return self.finish(Err(error)),
        };
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(item)=input.next().await {
                match item{
                    Ok(bytes)=>yield bytes,
                    Err(_)=>{
                        self.finish::<()>(Err(ExecutorError::Internal("speech stream failed".into())))
                            .map_err(ExecutorError::into_anyhow)?;
                        return;
                    }
                }
            }
            self.finish(Ok(())).map_err(ExecutorError::into_anyhow)?;
        }))
    }

    /// Closes the evidence of a chat call. `task_kind` tells a page from a conversation: a
    /// conversation may end at the token limit, but a page that did is not read, and once its
    /// evidence says "completed" no later check can take that back.
    pub(in crate::services::runtime) async fn chat(
        self,
        task_kind: Option<&'static str>,
        result: Dispatch<ChatCompletionResponse>,
    ) -> Dispatch<ChatCompletionResponse> {
        let result = match task_kind {
            Some(READING) => result.and_then(whole_page),
            _ => result,
        };
        match (self.0, result) {
            (Some(invocation), Ok(value)) => invocation.review(value, message).await,
            (access, other) => Self(access).finish(other),
        }
    }

    pub(in crate::services::runtime) fn stream(
        self,
        stream: Dispatch<ExecutorChunkStream>,
    ) -> Dispatch<ExecutorChunkStream> {
        let (invocation, mut input) = match (self.0, stream) {
            (Some(invocation), Ok(value)) => (invocation, value),
            (access, other) => return Self(access).finish(other),
        };
        let mut along = match invocation.examined {
            true => {
                Along::Examined(Aside::start(|parts| invocation.read_along(parts)).map_err(deny)?)
            }
            false => Along::Open(invocation.attempt),
        };
        let guarded = async_stream::try_stream! {
            let mut ended = false;
            let mut stopped = None;
            while let Some(item) = input.next().await {
                match item {
                    Ok(frame) => {
                        ended |= finishes(&frame);
                        yield along.read(frame).await.map_err(refusal)?;
                    }
                    Err(error) => {
                        stopped = Some(broken(&error));
                        break;
                    }
                }
            }
            let status = match &stopped {
                Some(_) => "failed",
                None if ended => "completed",
                None => "unknown",
            };
            along.end(status).await.map_err(refusal)?;
            if !ended {
                stopped.get_or_insert_with(|| anyhow::anyhow!("incomplete model stream"));
            }
            if let Some(error) = stopped {
                Err(error)?;
            }
        };
        Ok(Box::pin(guarded))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{policy, Binding, Order, Payload};
    use super::*;
    use crate::api::openai::types::ChatCompletionRequest;
    use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
    use crate::inference::artifact::Version;
    use crate::services::runtime::context::ExecutionContext;
    use serde_json::{json, Value};

    const NAME: &str = "Søren Åström";

    fn request(extra: Value) -> ChatCompletionRequest {
        let mut request = json!({
            "model": "reader",
            "messages": [{"role": "user", "content": format!("Nazywam się {NAME}. Napisz list.")}]
        });
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(request).unwrap()
    }

    #[test]
    fn an_answer_in_a_demanded_form_is_known_from_the_request() {
        for extra in [
            json!({"response_format": {"type": "json_object"}}),
            json!({"response_format": {"type": "json_schema", "json_schema": {"name": "a"}}}),
            json!({"guided_choice": ["a", "b"]}),
            json!({"structured_outputs": {"regex": "a+"}}),
            json!({"grammar": "root ::= \"a\""}),
        ] {
            assert!(request(extra.clone()).forces_form(), "{extra}");
        }
        for extra in [
            json!({}),
            json!({"response_format": {"type": "text"}}),
            json!({"guided_json": null, "top_k": 20}),
        ] {
            assert!(!request(extra.clone()).forces_form(), "{extra}");
        }
    }

    /// Sends the request through the real check and answers it with `reply`, where `{M}` is the
    /// marker the model was given and `{B}` that marker without its brackets, cut into frames of
    /// `size` characters.
    async fn streamed(db: &crate::db::DbPool, extra: Value, reply: &str, size: usize) -> String {
        let (access, reply) = asked(db, extra, reply);
        let letters: Vec<char> = reply.chars().collect();
        let frames: Vec<anyhow::Result<ChatCompletionChunk>> = letters
            .chunks(size)
            .map(|part| json!({"index": 0, "delta": {"content": part.iter().collect::<String>()}}))
            .chain([json!({"index": 0, "delta": {}, "finish_reason": "stop"})])
            .map(|choice| Ok(serde_json::from_value(json!({"choices": [choice]})).unwrap()))
            .collect();
        let stream: ExecutorChunkStream = Box::pin(futures::stream::iter(frames));
        let mut answer = String::new();
        let mut checked = access.stream(Ok(stream)).unwrap();
        while let Some(frame) = checked.next().await {
            for choice in frame.unwrap().choices {
                answer.push_str(&choice.delta.content.unwrap_or_default());
            }
        }
        answer
    }

    async fn whole(db: &crate::db::DbPool, extra: Value, parts: &[&str]) -> String {
        let (access, reply) = asked(db, extra, &parts.join("|"));
        let parts: Vec<_> = reply
            .split('|')
            .map(|text| json!({"type": "text", "text": text}))
            .collect();
        let response = json!({
            "id": "a", "object": "chat.completion", "created": 1, "model": "reader",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": parts}}]
        });
        let response = access
            .chat(None, Ok(serde_json::from_value(response).unwrap()))
            .await
            .unwrap();
        let Some(MessageContent::Parts(parts)) = &response.choices[0].message.content else {
            panic!("the answer keeps its parts");
        };
        parts
            .iter()
            .map(|part| match part {
                ContentPart::Text { text } => text.as_str(),
                _ => panic!("text only"),
            })
            .collect()
    }

    /// A call of the model "reader" on this node, or on another one.
    fn order(db: &crate::db::DbPool, task_kind: Option<&'static str>, local: bool) -> Order {
        let mut ctx = ExecutionContext::new(None, FlowOrigin::System, FlowActor::system());
        ctx.task_kind = task_kind;
        Order {
            db: db.clone(),
            ctx,
            destination: Binding {
                service: "embedded/reader".into(),
                remote_service: None,
                model: "reader".into(),
                node: "node-test".into(),
                local,
                managed: true,
                loaded: Some(Version {
                    value: "v1".into(),
                    source: "sha256",
                }),
            },
            node: "node-test".into(),
        }
    }

    fn asked(db: &crate::db::DbPool, extra: Value, reply: &str) -> (Access, String) {
        policy::choose(db, "strict");
        let order = order(db, None, true);
        let (sent, access) = tokio::task::block_in_place(|| order.open(request(extra)))
            .expect("the request may go out");
        let Some(MessageContent::Text(text)) = &sent.messages[0].content else {
            panic!("the question stays text");
        };
        assert!(!text.contains("Åström"));
        let marker = tentaflow_privacy::markers(text).next().expect("a marker");
        let bare = marker.trim_matches(['[', ']']);
        (access, reply.replace("{M}", marker).replace("{B}", bare))
    }

    /// A page cut at the token limit used to be recorded as read and stored as the whole page.
    #[tokio::test]
    async fn a_page_the_model_did_not_finish_is_an_error_and_its_evidence_says_failed() {
        const PAGE: &str = "| Pozycja | Kwota |";
        let answer = |content: Value, finish: Value| -> ChatCompletionResponse {
            let message = json!({"role": "assistant", "content": content});
            serde_json::from_value(json!({
                "id": "a", "object": "chat.completion", "created": 1, "model": "reader",
                "choices": [{"index": 0, "message": message, "finish_reason": finish}]
            }))
            .unwrap()
        };
        for blank_or_not in ["", PAGE] {
            assert!(whole_page(answer(json!(blank_or_not), json!("stop"))).is_ok());
        }
        let cut = || answer(json!(PAGE), json!("length"));
        let mut silent = cut();
        silent.choices.clear();

        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let version = Version {
            value: "v1".into(),
            source: "sha256",
        };
        for (answer, reason) in [
            (cut(), "token limit"),
            (answer(json!(PAGE), json!("content_filter")), "filter"),
            (answer(json!(PAGE), json!("tool_calls")), "finished"),
            (answer(json!(PAGE), json!(null)), "finished"),
            (answer(json!(null), json!("stop")), "no answer"),
            (silent, "no answer"),
        ] {
            let ctx = ExecutionContext::new(None, FlowOrigin::System, FlowActor::system());
            let access =
                super::super::native_media(&db, "node", &ctx, READING, "reader", &version, None)
                    .unwrap();
            let error = access.chat(Some(READING), Ok(answer)).await.unwrap_err();
            // An ordinary failure, so the next candidate of the alias still gets the page.
            assert!(matches!(error, ExecutorError::Internal(_)), "{error}");
            let error = error.to_string();
            assert!(
                error.contains(reason) && !error.contains("Kwota"),
                "{error}"
            );
            let status: String = db
                .read()
                .unwrap()
                .query_row(
                    "SELECT status FROM ml_job_attempts WHERE operation_id=?1",
                    [&ctx.operation_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(status, "failed", "{reason}");
        }
        // A flow as the reader has no evidence of its own here, and a conversation may be cut.
        assert!(Access(None).chat(Some(READING), Ok(cut())).await.is_err());
        assert!(Access(None).chat(None, Ok(cut())).await.is_ok());
    }

    /// A question with the picture of a page.
    fn scanned() -> ChatCompletionRequest {
        request(json!({"messages": [{"role": "user", "content": [
            {"type": "text", "text": "Zwróć treść tej strony."},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}}
        ]}]}))
    }

    #[tokio::test]
    async fn a_page_to_read_is_never_sent_to_a_model_of_another_node() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let order = order(&db, Some(READING), false);
        let operation = order.ctx.operation_id.clone();
        assert!(matches!(
            order.open(scanned()),
            Err(Error::Review("unapproved_binary"))
        ));
        let status: String = db
            .read()
            .unwrap()
            .query_row(
                "SELECT status FROM ml_job_attempts WHERE operation_id=?1",
                [&operation],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "rejected");
    }

    /// The index kept `[ukryto]` in place of the names and addresses of a scan that a model of
    /// this node had read, and so did the preview of the file and every answer from it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn a_page_read_here_keeps_its_data_and_a_call_elsewhere_hides_it_from_the_model() {
        const PAGE: &str = "Nazywam się Søren Åström, adres soren@example.com.\n\n\
            Nazywam się Gamze Yıldız, adres gamze@example.com.\n";
        const DATA: [&str; 4] = [NAME, "soren@", "Gamze Yıldız", "gamze@"];
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        policy::choose(&db, "protected");
        let answered = |content: &str| {
            Ok(serde_json::from_value(json!({
                "id": "a", "object": "chat.completion", "created": 1, "model": "reader",
                "choices": [{"index": 0, "finish_reason": "stop",
                    "message": {"role": "assistant", "content": content}}]
            }))
            .unwrap())
        };
        let text = |answer: ChatCompletionResponse| match answer
            .choices
            .into_iter()
            .next()
            .unwrap()
            .message
            .content
        {
            Some(MessageContent::Text(text)) => text,
            _ => panic!("the answer stays text"),
        };

        let (_, access) = order(&db, Some(READING), true).open(scanned()).unwrap();
        let page = text(access.chat(Some(READING), answered(PAGE)).await.unwrap());
        assert_eq!(page, PAGE);

        // The page as it is stored goes to a model behind markers, and comes back whole.
        let question = request(json!({"messages": [{"role": "user", "content": page}]}));
        let there = order(&db, None, false);
        let (sent, access) = tokio::task::block_in_place(|| there.open(question)).unwrap();
        let Some(MessageContent::Text(sent)) = &sent.messages[0].content else {
            panic!("the question stays text");
        };
        assert!(DATA.iter().all(|data| !sent.contains(data)));
        assert_eq!(tentaflow_privacy::markers(sent).count(), DATA.len());
        let answer = access.chat(None, answered(sent)).await.unwrap();
        assert_eq!(text(answer), PAGE);
    }

    #[tokio::test]
    async fn a_stream_another_node_broke_off_keeps_the_code_of_its_refusal_and_no_text() {
        use super::super::forward;
        use crate::error::CoreError;
        use tentaflow_protocol::{ErrorInfo, ErrorType, ModelStreamChunk, StreamChunkType};

        const TEXT: &str = "Jan Przykładowy";
        let ended = |error: ErrorInfo| async move {
            let frame = forward::frame(ModelStreamChunk {
                request_id: "r".into(),
                chunk: StreamChunkType::Error(error),
            });
            let stream = crate::routing::stream_helpers::quic_stream_to_openai_chunks(
                futures::stream::iter([frame]),
                "reader".into(),
            );
            let mut items: Vec<_> = stream.collect().await;
            broken(&items.pop().unwrap().unwrap_err())
        };
        let refusal = CoreError::DataProtection {
            reason: "malformed_marker",
        };
        let error = ended(forward::failure(TEXT, &refusal.into())).await;
        assert_eq!(protection_reason(&error), Some("malformed_marker"));
        for error_type in [ErrorType::ContentFiltered, ErrorType::InternalError] {
            let error = ended(ErrorInfo {
                error_type,
                message: TEXT.into(),
                details: Some(TEXT.into()),
            });
            assert!(!format!("{:?}", error.await).contains(TEXT));
        }
    }

    fn piece(delta: Value, finish: Value) -> ChatCompletionChunk {
        let choice = json!({"index": 0, "delta": delta, "finish_reason": finish});
        serde_json::from_value(json!({"choices": [choice]})).unwrap()
    }

    /// An answer that a test writes frame by frame, and what comes out of it.
    fn live(
        access: Access,
    ) -> (
        futures::channel::mpsc::UnboundedSender<anyhow::Result<ChatCompletionChunk>>,
        ExecutorChunkStream,
    ) {
        let (model, frames) = futures::channel::mpsc::unbounded();
        (model, access.stream(Ok(Box::pin(frames))).unwrap())
    }

    /// The whole answer waited for a check that nobody had asked for, and the person looked at an
    /// empty message until the model was done.
    #[tokio::test]
    async fn an_answer_nobody_asked_to_check_goes_out_as_it_is_written() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let ask = || {
            let order = order(&db, None, true);
            let operation = order.ctx.operation_id.clone();
            let (sent, access) = order.open(request(json!({}))).unwrap();
            assert!(sent.texts().join("").contains(NAME), "nothing is hidden");
            (operation, access)
        };
        let ended = |operation: &str| -> (String, String) {
            db.read()
                .unwrap()
                .query_row(
                    "SELECT status,personal FROM ml_job_attempts WHERE operation_id=?1",
                    [operation],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap()
        };
        let word = |text: &str| Ok(piece(json!({"content": text}), json!(null)));
        let stop = || Ok(piece(json!({}), json!("stop")));

        let (operation, access) = ask();
        let (model, mut answer) = live(access);
        for text in ["Dzień ", "dobry, ", NAME] {
            model.unbounded_send(word(text)).unwrap();
            let frame = answer.next().await.unwrap().unwrap();
            assert_eq!(frame.choices[0].delta.content.as_deref(), Some(text));
        }
        assert_eq!(ended(&operation).0, "prepared");
        model.unbounded_send(stop()).unwrap();
        drop(model);
        assert!(answer.next().await.unwrap().is_ok());
        assert!(answer.next().await.is_none());
        assert_eq!(ended(&operation), ("completed".into(), "unknown".into()));

        // Whoever was given the last word may leave, and whoever leaves before it gave up.
        for (frames, status) in [
            (vec![word("Tak"), stop()], "completed"),
            (vec![word("Tak")], "cancelled"),
        ] {
            let (operation, access) = ask();
            let (model, mut answer) = live(access);
            for frame in frames {
                model.unbounded_send(frame).unwrap();
                answer.next().await.unwrap().unwrap();
            }
            drop(answer);
            assert_eq!(ended(&operation).0, status);
        }
        for (last, status) in [
            (Err(anyhow::anyhow!("reset by {NAME}")), "failed"),
            (word("i tyle"), "unknown"),
        ] {
            let (operation, access) = ask();
            let (model, answer) = live(access);
            model.unbounded_send(word("Tak")).unwrap();
            model.unbounded_send(last).unwrap();
            drop(model);
            let mut frames: Vec<_> = answer.collect().await;
            let error = frames.pop().unwrap().unwrap_err();
            assert!(!format!("{error:?}").contains(NAME));
            assert!(frames.iter().all(|frame| frame.is_ok()) && !frames.is_empty());
            assert_eq!(ended(&operation).0, status);
        }
        let checks: i64 = db
            .read()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM ml_job_operations WHERE kind LIKE 'privacy.%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(checks, 0);
    }

    #[test]
    fn a_policy_that_promises_a_check_sends_nothing_unchecked() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        for (mode, local, examined) in [
            ("local", true, false),
            ("protected", true, false),
            ("protected", false, true),
            ("strict", true, true),
        ] {
            policy::choose(&db, mode);
            let outcome = order(&db, None, local).open(request(json!({})));
            let hidden = match &outcome {
                Ok((sent, access)) => {
                    assert_eq!(access.0.as_ref().unwrap().examined, examined);
                    !sent.texts().join("").contains(NAME)
                }
                Err(Error::Review("classifier_unavailable")) => true,
                Err(error) => panic!("{mode}: {error}"),
            };
            assert_eq!(hidden, examined, "{mode}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn a_checked_answer_goes_out_paragraph_by_paragraph() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (access, reply) = asked(&db, json!({}), "Dzień dobry {M},\n\numowa jest gotowa");
        let (model, mut answer) = live(access);
        let mut read = String::new();
        let letters: Vec<char> = reply.chars().collect();
        for part in letters.chunks(3) {
            let part: String = part.iter().collect();
            model
                .unbounded_send(Ok(piece(json!({"content": part}), json!(null))))
                .unwrap();
            let frame = answer.next().await.unwrap().unwrap();
            read.push_str(frame.choices[0].delta.content.as_deref().unwrap_or(""));
        }
        assert_eq!(read, format!("Dzień dobry {NAME},\n\n"));

        // A call of a tool is judged as a whole, and goes out in the frame that ends the answer.
        let call = |arguments: &str| {
            json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function",
                "function": {"name": "contacts.find", "arguments": arguments}}]})
        };
        for part in ["{\"who\":\"gam", "ze@example.com\"}"] {
            model
                .unbounded_send(Ok(piece(call(part), json!(null))))
                .unwrap();
            let frame = answer.next().await.unwrap().unwrap();
            let calls = frame.choices[0].delta.tool_calls.as_ref().unwrap();
            assert_eq!(calls[0].function.as_ref().unwrap().arguments, None);
        }
        model
            .unbounded_send(Ok(piece(json!({}), json!("tool_calls"))))
            .unwrap();
        let last = answer.next().await.unwrap().unwrap();
        let delta = &last.choices[0].delta;
        assert_eq!(delta.content.as_deref(), Some("umowa jest gotowa"));
        let arguments = delta.tool_calls.as_ref().unwrap()[0]
            .function
            .as_ref()
            .unwrap();
        assert_eq!(
            arguments.arguments.as_deref(),
            Some(r#"{"who":"[ukryto]"}"#)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn an_answer_cut_inside_a_marker_gives_only_the_code_of_the_refusal() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (access, marker) = asked(&db, json!({}), "{M}");
        let cut = format!("Dzień dobry {}", &marker[..marker.len() - 6]);
        let choice = json!({"index": 0, "delta": {"content": cut}, "finish_reason": "length"});
        let frame: anyhow::Result<ChatCompletionChunk> =
            Ok(serde_json::from_value(json!({"choices": [choice]})).unwrap());
        let stream: ExecutorChunkStream = Box::pin(futures::stream::iter([frame]));
        let mut items: Vec<_> = access.stream(Ok(stream)).unwrap().collect().await;
        assert_eq!(items.len(), 1);
        let error = items.pop().unwrap().unwrap_err();
        assert!(matches!(
            error.downcast_ref::<crate::error::CoreError>(),
            Some(crate::error::CoreError::DataProtection {
                reason: "malformed_marker"
            })
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn data_returns_to_a_letter_and_never_to_a_structure_cut_into_frames() {
        const LETTER: &str = "Dzień dobry {M},\n\numowa z dnia 20/11/2026 jest gotowa.\n";
        const CLOSED: &str = "Dzień dobry {M},\n\n~~~\nkod\n~~~\n\nDziękuję, {M}.\n";
        const HIDDEN: [&str; 9] = [
            "{\n\"osoby\": [\n{M}\n]\n}\n",
            "~~~\n{M}\n~~~\n",
            "\u{60}\u{60}\u{60}text\n{M}\n\u{60}\u{60}\u{60}\n",
            "[list\n{M}\ntutaj](https://example.invalid)\n",
            "<pre>\n{M}\n</pre>\n",
            "[adres](https://example.invalid/{M})\n",
            "~~~\nkod\n\n{M}\n\nkod\n~~~\n",
            "<pre>\n\n{M}\n\n</pre>\n",
            "{\n\n\"osoby\": [\n\n{M}\n\n]\n}\n",
        ];
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let ends = ["\n", "\r\n", "\r"].map(|end| ["{M}", "{B}"].map(|form| (end, form)));
        for (end, form) in ends.concat() {
            for size in [1, 7] {
                // A lone CR beside a slash is no line of a letter.
                let letters: &[&str] = if end == "\r" {
                    &[CLOSED]
                } else {
                    &[LETTER, CLOSED]
                };
                for letter in letters {
                    let letter = letter.replace('\n', end).replace("{M}", form);
                    assert_eq!(
                        streamed(&db, json!({}), &letter, size).await,
                        letter.replace(form, NAME)
                    );
                }
                for reply in HIDDEN {
                    let reply = reply.replace('\n', end).replace("{M}", form);
                    let answer = streamed(&db, json!({}), &reply, size).await;
                    assert!(!answer.contains("Åström"), "{answer:?}");
                }
            }
        }
        let form = json!({"response_format": {"type": "json_object"}});
        for extra in [form.clone(), json!({"guided_regex": ".*"})] {
            let answer = streamed(&db, extra, LETTER, 7).await;
            assert_eq!(answer, LETTER.replace("{M}", tentaflow_privacy::MASK));
        }
        assert!(whole(&db, json!({}), &[LETTER]).await.contains(NAME));
        assert!(!whole(&db, form, &[LETTER]).await.contains(NAME));
        let split = whole(&db, json!({}), &["~~~\n", "{M}\n~~~"]).await;
        assert!(!split.contains(NAME), "{split:?}");
    }

    /// Bielik 1.5B left out the brackets of a marker, and the user read the marker itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn a_marker_without_its_brackets_gives_data_back_only_in_the_visible_answer() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let replied = |message: Value| {
            let (access, message) = asked(&db, json!({}), &message.to_string());
            let message: Value = serde_json::from_str(&message).unwrap();
            let response = json!({
                "id": "a", "object": "chat.completion", "created": 1, "model": "reader",
                "choices": [{"index": 0, "message": message}]
            });
            access.chat(None, Ok(serde_json::from_value(response).unwrap()))
        };
        let said = "Dzień dobry {B}.";
        let answer = replied(json!({
            "role": "assistant", "content": said, "reasoning_content": said
        }))
        .await
        .unwrap();
        let message = &answer.choices[0].message;
        let Some(MessageContent::Text(text)) = &message.content else {
            panic!("the answer stays text");
        };
        assert_eq!(*text, said.replace("{B}", NAME));
        assert_eq!(
            message.reasoning_content,
            Some(said.replace("{B}", tentaflow_privacy::MASK))
        );

        // Bielik 4.5B wrote one pair of brackets in place of two.
        let paired = "Dzień dobry [{B}].";
        let answer = replied(json!({"role": "assistant", "content": paired}));
        assert!(matches!(
            &answer.await.unwrap().choices[0].message.content,
            Some(MessageContent::Text(text)) if *text == said.replace("{B}", NAME)
        ));

        let call = |tool: &str, arguments: Value| {
            let function = json!({"name": tool, "arguments": arguments.to_string()});
            let call = json!({"id": "c1", "type": "function", "function": function});
            json!({"role": "assistant", "content": null, "tool_calls": [call]})
        };
        for (message, code) in [
            (call("send", json!({"to": "{B}"})), "unexpected_marker"),
            (call("send", json!({"to": "[{B}]"})), "unexpected_marker"),
            (
                call("core.knowledge_search", json!({"query": paired})),
                "malformed_marker",
            ),
            (
                json!({"role": "assistant", "content": said, "reasoning_content": paired}),
                "malformed_marker",
            ),
            (
                json!({"role": "assistant", "content": "Dzień dobry {B}0."}),
                "malformed_marker",
            ),
        ] {
            assert!(matches!(
                replied(message).await,
                Err(ExecutorError::Protection(reason)) if reason == code
            ));
        }
    }
}
