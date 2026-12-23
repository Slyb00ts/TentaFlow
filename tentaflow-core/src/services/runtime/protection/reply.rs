// ============ File: reply.rs - Check complete answers before disclosing them, including markers split across transport frames. ============

use super::super::executor::{ExecutorChunkStream, ExecutorError};
use super::{
    content::{arguments, questions, symbol, texts_in},
    deny, inspect, Access, Error, Inspection, Invocation, Result, Vault,
};
use crate::api::openai::types::{
    ChatCompletionChunk, ChatCompletionResponse, ContentPart, MessageContent,
};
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
            let result = self.authorize().and_then(|_| {
                inspect(
                    &self.db,
                    &self.trace,
                    Some(&self.operation),
                    "privacy.output",
                    &self.inputs,
                    |batch| {
                        batch.issued = self.vault.issued_markers();
                        batch.fragments = self.vault.fragments();
                        let vault = (!self.forced_form).then_some(&self.vault);
                        check(&mut value, batch, vault)
                    },
                )?;
                self.authorize()
            });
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

/// Checks a whole answer. `page` says that a picture was read (see `Invocation::page`). That holds
/// for the text of the page only: not for the reasoning about it, and not for a call of a tool.
fn message(
    result: &mut ChatCompletionResponse,
    batch: &mut Inspection,
    vault: Option<&Vault>,
    page: bool,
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
        let check = if page && said {
            Inspection::page
        } else {
            Inspection::answer
        };
        match &mut message.content {
            Some(MessageContent::Text(text)) => check(batch, text, visible)?,
            Some(MessageContent::Parts(parts)) => {
                // One of several parts does not show a structure that began in another.
                let visible = visible.filter(|_| parts.len() == 1);
                for part in parts {
                    match part {
                        ContentPart::Text { text } => check(batch, text, visible)?,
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

#[derive(Default)]
struct Answer {
    content: String,
    reasoning: String,
    tools: BTreeMap<u32, (String, String)>,
    hidden: bool,
}

fn frames(
    chunks: &mut Vec<ChatCompletionChunk>,
    batch: &mut Inspection,
    vault: Option<&Vault>,
) -> Result<()> {
    let mut replies = BTreeMap::<u32, Answer>::new();
    for frame in chunks.iter_mut() {
        frame.transcribed_text = None;
        frame.speaker_name = None;
        frame.speaker_id = None;
        frame.detected_intent = None;
        frame.detected_tools = None;
        for choice in &mut frame.choices {
            choice.logprobs = None;
            let response = replies.entry(choice.index).or_default();
            let delta = &mut choice.delta;
            response.hidden |= delta.role.as_ref().is_some_and(|s| s != "assistant");
            if let Some(text) = &mut delta.content {
                response.content.push_str(&std::mem::take(text));
            }
            if let Some(text) = &mut delta.reasoning_content {
                response.reasoning.push_str(&std::mem::take(text));
            }
            for call in delta.tool_calls.iter_mut().flatten() {
                if let Some(id) = &call.id {
                    if !id.is_empty() {
                        symbol(id)?;
                    }
                }
                if let Some(kind) = &call.tool_type {
                    symbol(kind)?;
                }
                let (name, args) = response.tools.entry(call.index).or_default();
                if let Some(function) = &mut call.function {
                    if let Some(part) = &function.name {
                        name.push_str(part);
                    }
                    if let Some(part) = &mut function.arguments {
                        args.push_str(&std::mem::take(part));
                    }
                }
            }
        }
    }
    for reply in replies.values_mut() {
        let visible = vault.filter(|_| !reply.hidden && reply.tools.is_empty());
        batch.answer(&mut reply.content, visible)?;
        batch.answer(&mut reply.reasoning, None)?;
        for (name, args) in reply.tools.values_mut() {
            symbol(name)?;
            handed_to_tool(batch, name, args, vault)?;
        }
    }
    // Preserve each choice's position relative to tool/finish and usage frames.
    for frame in chunks.iter_mut() {
        for choice in &mut frame.choices {
            let response = replies.get_mut(&choice.index).ok_or(Error::Unavailable)?;
            let delta = &mut choice.delta;
            if let Some(text) = &mut delta.content {
                *text = std::mem::take(&mut response.content);
            }
            if let Some(text) = &mut delta.reasoning_content {
                *text = std::mem::take(&mut response.reasoning);
            }
            for call in delta.tool_calls.iter_mut().flatten() {
                if let Some(args) = call.function.as_mut().and_then(|f| f.arguments.as_mut()) {
                    *args = std::mem::take(
                        &mut response
                            .tools
                            .get_mut(&call.index)
                            .ok_or(Error::Unavailable)?
                            .1,
                    );
                }
            }
        }
    }
    Ok(())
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
        active
            .review(body, |body, batch, vault| {
                let mut object: serde_json::Value = serde_json::from_str(body)?;
                if object.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
                    return Err(Error::Review("service_failed"));
                }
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
            (Some(invocation), Ok(value)) => {
                let page = invocation.page;
                invocation
                    .review(value, move |value, batch, vault| {
                        message(value, batch, vault, page)
                    })
                    .await
            }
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
        let guarded = async_stream::try_stream! {
            let mut chunks=Vec::new();
            let mut bytes=0_usize;
            let mut completed=false;
            while let Some(item)=input.next().await{
                let chunk=match item{
                    Ok(chunk)=>chunk,
                    Err(error)=>{
                        invocation.attempt.finish("failed").map_err(refusal)?;
                        Err(broken(&error))?;
                        return;
                    }
                };
                bytes=bytes.saturating_add(serde_json::to_vec(&chunk)?.len());
                if chunks.len()>=65_536 || bytes>32*1024*1024 {
                    invocation.attempt.finish("failed").map_err(refusal)?;
                    Err(refusal(Error::Review("text_size_limit")))?;
                    return;
                }
                completed|=chunk.choices.iter().any(|c|c.finish_reason.is_some());
                chunks.push(chunk);
            }
            if !completed {
                invocation.attempt.finish("unknown").map_err(refusal)?;
                Err(anyhow::anyhow!("incomplete model stream"))?;
                return;
            }
            for frame in invocation.review(chunks,frames).await.map_err(ExecutorError::into_anyhow)? {
                yield frame;
            }
        };
        Ok(Box::pin(guarded))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Binding, Order, Payload};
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
    async fn a_page_read_here_keeps_its_data_and_only_a_later_call_hides_it_from_the_model() {
        const PAGE: &str = "Nazywam się Søren Åström, adres soren@example.com.\n\n\
            Nazywam się Gamze Yıldız, adres gamze@example.com.\n";
        const DATA: [&str; 4] = [NAME, "soren@", "Gamze Yıldız", "gamze@"];
        let hidden = |text: &str| DATA.iter().all(|data| !text.contains(data));
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        // The answer, and what the check of it recorded about personal data.
        let read = |kind: Option<&'static str>, request: ChatCompletionRequest, message: Value| {
            let order = order(&db, kind, true);
            let operation = order.ctx.operation_id.clone();
            let (_, access) = tokio::task::block_in_place(|| order.open(request)).unwrap();
            let response = json!({
                "id": "a", "object": "chat.completion", "created": 1, "model": "reader",
                "choices": [{"index": 0, "message": message, "finish_reason": "stop"}]
            });
            let response = serde_json::from_value(response).unwrap();
            let db = &db;
            async move {
                let answer = access.chat(kind, Ok(response)).await?;
                let personal: String = db
                    .read()
                    .unwrap()
                    .query_row(
                        "SELECT a.personal FROM ml_job_attempts a
                         JOIN ml_job_operations o USING(org_id,task_id,operation_id)
                         WHERE o.parent_operation_id=?1 AND o.kind='privacy.output'
                           AND a.status='completed'",
                        [&operation],
                        |row| row.get(0),
                    )
                    .unwrap();
                let message = answer.choices.into_iter().next().unwrap().message;
                let text = match &message.content {
                    Some(MessageContent::Text(text)) => text.clone(),
                    _ => panic!("the answer stays text"),
                };
                Ok::<_, ExecutorError>((text, message, personal))
            }
        };
        let said = |extra: Value| {
            let mut message = json!({"role": "assistant", "content": PAGE});
            let fields = message.as_object_mut().unwrap();
            fields.extend(extra.as_object().unwrap().clone());
            message
        };

        let page = read(Some(READING), scanned(), said(json!({}))).await;
        let (page, _, personal) = page.unwrap();
        assert_eq!((page.as_str(), personal.as_str()), (PAGE, "yes"));

        // What the model says besides the page, and any call that is no reading of a picture.
        let thought = said(json!({"reasoning_content": PAGE}));
        let (_, message, _) = read(Some(READING), scanned(), thought).await.unwrap();
        assert!(hidden(&message.reasoning_content.unwrap()));
        let call = json!({"id": "c1", "type": "function", "function": {
            "name": "send", "arguments": json!({"to": "soren@example.com"}).to_string()
        }});
        let call = said(json!({"tool_calls": [call]}));
        let (text, message, _) = read(Some(READING), scanned(), call).await.unwrap();
        assert!(hidden(&text) && hidden(&message.tool_calls.unwrap()[0].function.arguments));
        for (kind, request) in [(None, scanned()), (Some(READING), request(json!({})))] {
            let (text, _, _) = read(kind, request, said(json!({}))).await.unwrap();
            assert!(hidden(&text), "{kind:?}");
        }
        let damaged = said(json!({"content": "Umowa TF_PERSON_NAME_0123456789abcdef01"}));
        assert!(matches!(
            read(Some(READING), scanned(), damaged).await,
            Err(ExecutorError::Protection("malformed_marker"))
        ));

        // The page as it is stored goes to a model behind markers, and comes back whole.
        let question = json!({"messages": [{"role": "user", "content": page}]});
        let order = order(&db, None, true);
        let (sent, access) = tokio::task::block_in_place(|| order.open(request(question))).unwrap();
        let Some(MessageContent::Text(sent)) = &sent.messages[0].content else {
            panic!("the question stays text");
        };
        assert!(hidden(sent) && tentaflow_privacy::markers(sent).count() == DATA.len());
        let response = json!({
            "id": "a", "object": "chat.completion", "created": 1, "model": "reader",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": sent}}]
        });
        let response = serde_json::from_value(response).unwrap();
        let answer = access.chat(None, Ok(response)).await.unwrap();
        assert!(matches!(
            &answer.choices[0].message.content,
            Some(MessageContent::Text(text)) if text == PAGE
        ));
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
        const HIDDEN: [&str; 6] = [
            "{\n\"osoby\": [\n{M}\n]\n}\n",
            "~~~\n{M}\n~~~\n",
            "\u{60}\u{60}\u{60}text\n{M}\n\u{60}\u{60}\u{60}\n",
            "[list\n{M}\ntutaj](https://example.invalid)\n",
            "<pre>\n{M}\n</pre>\n",
            "[adres](https://example.invalid/{M})\n",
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
