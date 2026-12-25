// ============ File: pii_filter.rs - Hide personal data in what passes through this block, in a streamed answer a few words behind the model. ============

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::stream::{BoxStream, StreamExt};
use futures::FutureExt;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use tentaflow_privacy::{Replacement, MASK};
use tracing::warn;

use crate::compliance::governance::attachments::Attachments;
use crate::compliance::governance::jobs::Trace;
use crate::compliance::governance::{discovery, Error, Result as PrivacyResult};
use crate::compliance::privacy::aside::Aside;
use crate::compliance::privacy::inspection::{inspect, replaced, Inspection};
use crate::compliance::privacy::installed_detector;
use crate::db::DbPool;
use crate::error::CoreError;
use crate::flow_engine::dispatcher::CallProvenance;
use crate::flow_engine::dispatchers::PiiRule;
use crate::flow_engine::envelope::{
    ChatMessageContent, ChatRole, EnvelopeDelta, EnvelopeDeltaKind, FlowEnvelope, FlowValue,
    LlmStreamChunk, MessagePart, NodeInput,
};
use crate::flow_engine::node_adapter::{
    ExecutionContext, NodeAdapter, PortSpec, StreamingNodeAdapter,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::text_rules::{self, CompiledRule, MatchMode};

pub struct PiiFilterNodeAdapter;

/// So many bytes of an answer stay behind until more of it is there. Data of up to this length
/// is seen whole before any of it goes out, however the model cut it: a name, an address, an
/// account number with its spaces. It is a third of a second of a model that writes 50 tokens
/// a second.
const HELD: usize = 64;
/// And so many more have to come before the text is read again.
const STEP: usize = 24;
/// The words before are read again with the new ones, because they say what those are.
const CONTEXT: usize = 256;

/// What the block hides: whatever the patterns of the administrator match, and what the local
/// detector recognizes, if it is installed on this node.
struct Filter {
    rules: Vec<CompiledRule>,
    applied: HashSet<String>,
}

impl Filter {
    /// One pattern that does not compile is skipped, the others still hide.
    fn new(rules: Vec<PiiRule>) -> Self {
        let compile = |rule: PiiRule| {
            let mode = MatchMode::Regex;
            CompiledRule::compile(rule.id, &rule.pattern, &rule.replacement, mode, false)
                .map_err(|error| warn!(rule = %rule.name, %error, "a PII pattern is skipped"))
                .ok()
        };
        Self {
            rules: rules.into_iter().filter_map(compile).collect(),
            applied: HashSet::new(),
        }
    }

    /// Everything to hide in `text`, in order and apart.
    fn find(
        &mut self,
        text: &str,
        detector: Option<&mut Inspection>,
    ) -> PrivacyResult<Vec<Replacement>> {
        let mut found = Vec::new();
        let mut start = 0;
        for segment in text_rules::rewrite(&self.rules, text) {
            let end = start + segment.original.as_ref().unwrap_or(&segment.text).len();
            if let Some(rule) = segment.rule_id {
                self.applied.insert(rule);
                let marker = segment.text;
                found.push(Replacement { start, end, marker });
            }
            start = end;
        }
        let Some(detector) = detector else {
            return Ok(found);
        };
        for window in discovery::windows(text) {
            let from = window.as_ptr() as usize - text.as_ptr() as usize;
            let scan = detector.scan(window)?;
            found.extend(scan.ranges().iter().map(|span| Replacement {
                start: from + span.start,
                end: from + span.end,
                marker: MASK.to_owned(),
            }));
        }
        // A pattern says what to put there, so it goes before the detector in the same place.
        found.sort_by_key(|item| (item.start, Reverse(item.end)));
        found.dedup_by(|next, last| {
            let same = next.start < last.end;
            if same && next.end > last.end {
                last.end = next.end;
                last.marker = MASK.to_owned();
            }
            same
        });
        Ok(found)
    }

    fn hide(
        &mut self,
        text: &mut String,
        files: &mut Attachments,
        detector: &mut Option<&mut Inspection>,
    ) -> PrivacyResult<()> {
        let mut failed = None;
        // An attached file stays known as that file when its wording changes.
        *text = files.rewrite(text, |piece| {
            match self.find(piece, detector.as_deref_mut()) {
                Ok(found) => replaced(piece, found).text,
                Err(error) => {
                    failed = Some(error);
                    String::new()
                }
            }
        });
        failed.map_or(Ok(()), Err)
    }

    /// Hides data in the text of `envelope` and in the conversation that a model behind this
    /// block will read. The instructions are the author's own.
    fn envelope(
        &mut self,
        mut envelope: FlowEnvelope,
        files: &mut Attachments,
        mut detector: Option<&mut Inspection>,
    ) -> PrivacyResult<FlowEnvelope> {
        let FlowValue::Text(text) = &mut envelope.payload else {
            return Ok(envelope);
        };
        self.hide(text, files, &mut detector)?;
        let messages = &mut envelope.context.messages;
        let asked = messages.iter().rposition(|m| m.role == ChatRole::User);
        for (at, message) in messages.iter_mut().enumerate() {
            if message.role == ChatRole::System {
                continue;
            }
            let mut current = (Some(at) == asked).then(|| text.clone());
            let mut settle = |said: &mut String| match current.take() {
                // The text of this block may have been changed since the question was asked.
                Some(text) => {
                    *said = text;
                    Ok(())
                }
                None => self.hide(said, files, &mut detector),
            };
            match &mut message.content {
                ChatMessageContent::Text(said) => settle(said)?,
                ChatMessageContent::Parts(parts) => {
                    for part in parts {
                        if let MessagePart::Text { text } = part {
                            settle(text)?;
                        }
                    }
                }
            }
        }
        envelope
            .meta
            .insert("pii_rules_applied".into(), self.applied.len().into());
        Ok(envelope)
    }
}

/// Runs `work` with the local detector, as one entry of the evidence of this run.
fn detecting<T>(
    (db, node): &(DbPool, String),
    caller: CallProvenance,
    work: impl FnOnce(&mut Inspection) -> PrivacyResult<T>,
) -> PrivacyResult<T> {
    let line = caller.lineage.ok_or(Error::Denied)?;
    let org = caller.org_id.as_deref();
    let trace = Trace::resolve(db, node, org, &caller.actor, caller.origin, &line)?;
    let inputs = line.resolve_inputs(db, &trace)?;
    inspect(db, &trace, None, "anonymize", &inputs, work).map(|(value, _)| value)
}

/// The evidence store of this run, if the detector is installed here.
async fn detector(ctx: &ExecutionContext) -> Option<(DbPool, String)> {
    let installed = tokio::task::spawn_blocking(|| installed_detector().is_some());
    installed.await.ok()?.then(|| ctx.evidence.clone())?
}

fn refused(error: Error) -> anyhow::Error {
    let reason = match error {
        Error::Review(code) => code,
        _ => "classifier_unavailable",
    };
    anyhow::Error::new(CoreError::DataProtection { reason })
}

#[async_trait]
impl NodeAdapter for PiiFilterNodeAdapter {
    fn node_type(&self) -> &str {
        "pii_filter"
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Text)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("full", FlowDataType::Text),
            PortSpec::new("stream", FlowDataType::Text),
        ]
    }

    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("pii_filter node requires exactly 1 input edge"))?;
        let envelope = (*input.envelope).clone();
        let mut filter = Filter::new(ctx.pii_rules.active_rules().await?);
        let evidence = detector(ctx).await;
        let caller = ctx.provenance();
        let mut files = ctx.settle.lineage.lock().files.clone();
        let (hidden, files) = tokio::task::spawn_blocking(move || {
            let hidden = match &evidence {
                Some(evidence) => detecting(evidence, caller, |batch| {
                    filter.envelope(envelope, &mut files, Some(batch))
                }),
                None => filter.envelope(envelope, &mut files, None),
            };
            hidden.map(|hidden| (hidden, files))
        })
        .await?
        .map_err(refused)?;
        ctx.settle.lineage.lock().files.extend(&files);
        Ok(hidden)
    }
}

/// What came so far of one text, and how much of it has gone out.
#[derive(Default)]
struct Passing {
    text: String,
    gone: usize,
}

impl Passing {
    /// What may go out now with its data hidden, or with the end of the text all that is left.
    async fn release(&mut self, last: bool, hidden: &mut Hidden) -> Result<String> {
        let waiting = self.text.len() - self.gone;
        if waiting == 0 || (!last && waiting < HELD + STEP) {
            return Ok(String::new());
        }
        let found = hidden.find(&self.text).await?;
        let mut end = self.text.len();
        if !last {
            end = self.text.floor_char_boundary(end - HELD);
            // Whole words go out, except where one is longer than all that could.
            if let Some(space) = self.text[self.gone..end].rfind(char::is_whitespace) {
                end = self.gone + space;
            }
            // Data goes out with its last word, which may still be missing.
            if let Some(data) = found.iter().find(|item| item.start < end && item.end > end) {
                end = data.start;
            }
        }
        if end <= self.gone {
            return Ok(String::new());
        }
        // The first word of something may have gone out before anybody could tell what it is.
        let part = found
            .into_iter()
            .filter(|item| item.end > self.gone && item.start < end)
            .map(|item| Replacement {
                start: item.start.max(self.gone) - self.gone,
                end: item.end - self.gone,
                marker: item.marker,
            })
            .collect();
        let out = replaced(&self.text[self.gone..end], part).text;
        let read = self.text.floor_char_boundary(end.saturating_sub(CONTEXT));
        self.text.drain(..read);
        self.gone = end - read;
        Ok(out)
    }
}

/// Where the parts of an answer are read.
enum Hidden {
    /// Patterns take no time worth leaving the stream for.
    Patterns(Filter),
    Detected(Aside<String, Vec<Replacement>>),
}

impl Hidden {
    async fn open(ctx: &ExecutionContext) -> Result<Self> {
        let mut filter = Filter::new(ctx.pii_rules.active_rules().await?);
        let Some(evidence) = detector(ctx).await else {
            return Ok(Self::Patterns(filter));
        };
        let caller = ctx.provenance();
        let check = Aside::start(move |parts| {
            detecting(&evidence, caller, |batch| {
                parts.each(|text: String| filter.find(&text, Some(batch)))
            })
        });
        check.map(Self::Detected).map_err(refused)
    }

    async fn find(&mut self, text: &str) -> Result<Vec<Replacement>> {
        match self {
            Self::Patterns(filter) => filter.find(text, None),
            Self::Detected(check) => check.read(text.to_owned()).await,
        }
        .map_err(refused)
    }

    /// Waits until what was found is in the evidence, so nobody has the answer before it is.
    async fn end(self) -> Result<()> {
        match self {
            Self::Patterns(_) => Ok(()),
            Self::Detected(check) => check.end().await.map_err(refused),
        }
    }
}

/// The thinking of a model carries the same data as its answer.
#[derive(Default)]
struct Reply {
    content: Passing,
    reasoning: Passing,
}

#[async_trait]
impl StreamingNodeAdapter for PiiFilterNodeAdapter {
    fn stream_input_kind(&self) -> EnvelopeDeltaKind {
        EnvelopeDeltaKind::Llm
    }
    fn stream_output_kind(&self) -> EnvelopeDeltaKind {
        EnvelopeDeltaKind::Llm
    }

    async fn process_stream(
        &self,
        _node: &FlowNode,
        upstream: BoxStream<'static, Result<EnvelopeDelta>>,
        _seed_envelope: Arc<FlowEnvelope>,
        ctx: &ExecutionContext,
    ) -> Result<BoxStream<'static, Result<EnvelopeDelta>>> {
        let mut hidden = Hidden::open(ctx).await?;
        let mut upstream = upstream.fuse();
        let stream = async_stream::try_stream! {
            let mut replies = BTreeMap::<u32, Reply>::new();
            let mut stopped = None;
            let mut next = upstream.next().await;
            while let Some(delta) = next.take() {
                let mut chunk = match delta {
                    Ok(EnvelopeDelta::Llm(chunk)) => chunk,
                    Ok(other) => {
                        yield other;
                        next = upstream.next().await;
                        continue;
                    }
                    Err(error) => {
                        stopped = Some(error);
                        break;
                    }
                };
                let reply = replies.entry(chunk.choice_index).or_default();
                let thought = chunk.reasoning_delta.take().unwrap_or_default();
                // The thinking is over once the answer goes on without it.
                let answering = thought.is_empty() && !chunk.text_delta.is_empty();
                reply.content.text.push_str(&std::mem::take(&mut chunk.text_delta));
                reply.reasoning.text.push_str(&thought);
                // With one of these the text before it is complete.
                let last = chunk.finish_reason.is_some()
                    || chunk.flush_speech
                    || chunk.error.is_some()
                    || !chunk.tool_calls.is_empty();
                let more = last
                    || chunk.usage.is_some()
                    || chunk.perf.is_some()
                    || chunk.tools_unavailable;
                if !more {
                    // What came while the last words were being read is read together.
                    next = upstream.next().now_or_never().flatten();
                    if next.is_some() {
                        continue;
                    }
                }
                let reasoning = reply.reasoning.release(last || answering, &mut hidden).await?;
                chunk.reasoning_delta = Some(reasoning).filter(|text| !text.is_empty());
                chunk.text_delta = reply.content.release(last, &mut hidden).await?;
                if more || !chunk.text_delta.is_empty() || chunk.reasoning_delta.is_some() {
                    yield EnvelopeDelta::Llm(chunk);
                }
                next = upstream.next().await;
            }
            for (choice_index, mut reply) in replies {
                let reasoning = reply.reasoning.release(true, &mut hidden).await?;
                let text_delta = reply.content.release(true, &mut hidden).await?;
                if !text_delta.is_empty() || !reasoning.is_empty() {
                    yield EnvelopeDelta::Llm(LlmStreamChunk {
                        choice_index,
                        text_delta,
                        reasoning_delta: Some(reasoning).filter(|text| !text.is_empty()),
                        ..Default::default()
                    });
                }
            }
            hidden.end().await?;
            if let Some(error) = stopped {
                Err(error)?;
            }
        };
        Ok(stream.boxed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatchers::pii_rules::PiiRulesStore;
    use crate::flow_engine::envelope::{ChatMessage, FinishReason, TokenUsage, ToolCallDelta};
    use crate::flow_engine::node_adapter::test_support::stub_ctx;

    /// The patterns the program comes with for an address, an account and a Polish person number.
    const RULES: [(&str, &str); 3] = [
        (r"[\w.+-]+@[\w-]+\.[\w.]+\w", "[EMAIL]"),
        (r"\b[A-Z]{2}\d{2}(?: ?\d{4}){5,6}\b", "[KONTO]"),
        (r"\b\d{11}\b", "[PESEL]"),
    ];
    const ANSWER: &str = "Pacjent zgłosił się wczoraj. Kontakt: anna.maria.nowak-przykładowa@\
        szpital.example.org, PESEL 85010112345. Zwrot kosztów na konto \
        PL61 1090 1014 0000 0712 1981 2874, najlepiej do końca miesiąca.\n\n- wizyta: 3.05.2027\n\
        - lekarz prosi o wyniki badań, także te z poprzedniego roku";

    struct Rules(Vec<PiiRule>);
    #[async_trait]
    impl PiiRulesStore for Rules {
        async fn active_rules(&self) -> Result<Vec<PiiRule>> {
            Ok(self.0.clone())
        }
    }

    fn ctx(rules: &[(&str, &str)]) -> ExecutionContext {
        let mut ctx = stub_ctx();
        let rules = rules.iter().map(|(pattern, replacement)| PiiRule {
            id: (*replacement).into(),
            name: (*replacement).into(),
            category: "contact".into(),
            pattern: (*pattern).into(),
            replacement: (*replacement).into(),
        });
        ctx.pii_rules = Arc::new(Rules(rules.collect()));
        ctx
    }

    fn node() -> FlowNode {
        serde_json::from_value(serde_json::json!({"id": "p", "type": "pii_filter", "config": {}}))
            .unwrap()
    }

    async fn filtered(ctx: &ExecutionContext, envelope: FlowEnvelope) -> FlowEnvelope {
        let input = NodeInput {
            from_node_id: "src".into(),
            from_port: "full".into(),
            envelope: Arc::new(envelope),
        };
        let filter = PiiFilterNodeAdapter;
        filter.execute(&node(), &[input], ctx).await.unwrap()
    }

    async fn stream(
        ctx: &ExecutionContext,
        upstream: BoxStream<'static, Result<EnvelopeDelta>>,
    ) -> BoxStream<'static, Result<LlmStreamChunk>> {
        PiiFilterNodeAdapter
            .process_stream(&node(), upstream, Arc::new(FlowEnvelope::empty()), ctx)
            .await
            .unwrap()
            .map(|delta| match delta? {
                EnvelopeDelta::Llm(chunk) => Ok(chunk),
                other => panic!("expected Llm, got {other:?}"),
            })
            .boxed()
    }

    fn said(text: &str) -> LlmStreamChunk {
        LlmStreamChunk {
            text_delta: text.into(),
            ..Default::default()
        }
    }

    /// `text` as a model writes it, `size` letters at a time.
    fn pieces(text: &str, size: usize) -> Vec<LlmStreamChunk> {
        let letters: Vec<char> = text.chars().collect();
        letters
            .chunks(size)
            .map(|part| said(&part.iter().collect::<String>()))
            .collect()
    }

    fn all(chunks: Vec<LlmStreamChunk>) -> BoxStream<'static, Result<EnvelopeDelta>> {
        futures::stream::iter(
            chunks
                .into_iter()
                .map(|chunk| Ok(EnvelopeDelta::Llm(chunk))),
        )
        .boxed()
    }

    async fn collected(ctx: &ExecutionContext, chunks: Vec<LlmStreamChunk>) -> Vec<LlmStreamChunk> {
        let stream = stream(ctx, all(chunks)).await;
        stream.map(|chunk| chunk.unwrap()).collect().await
    }

    fn text(chunks: &[LlmStreamChunk]) -> String {
        chunks.iter().map(|chunk| &*chunk.text_delta).collect()
    }

    #[tokio::test]
    async fn the_text_and_the_conversation_go_on_without_what_the_patterns_match() {
        let ctx = ctx(&RULES);
        let mut envelope = FlowEnvelope::with_payload(FlowValue::Text("adres foo@bar.com".into()));
        envelope.context.messages = vec![
            ChatMessage::system("Pisz na pomoc@szpital.example."),
            ChatMessage::user("Mój PESEL to 85010112345."),
            ChatMessage::assistant("Dziękuję, zapisuję 85010112345."),
            ChatMessage::user("a teraz foo@bar.com"),
        ];
        let out = filtered(&ctx, envelope).await;
        assert_eq!(out.payload.as_text(), Some("adres [EMAIL]"));
        assert_eq!(out.meta["pii_rules_applied"], 2);
        let messages = &out.context.messages;
        let said: Vec<_> = messages.iter().filter_map(ChatMessage::text).collect();
        assert_eq!(
            said,
            [
                "Pisz na pomoc@szpital.example.",
                "Mój PESEL to [PESEL].",
                "Dziękuję, zapisuję [PESEL].",
                "adres [EMAIL]",
            ]
        );
        let record = FlowValue::Json(serde_json::json!({"mail": "foo@bar.com"}));
        let out = filtered(&ctx, FlowEnvelope::with_payload(record.clone())).await;
        assert_eq!(out.payload, record, "only a text is read");
    }

    /// The block let an address out when it was cut at a full stop or at the 64th letter.
    #[tokio::test]
    async fn data_is_hidden_wherever_the_model_cut_it() {
        let ctx = ctx(&RULES);
        let whole = filtered(
            &ctx,
            FlowEnvelope::with_payload(FlowValue::Text(ANSWER.into())),
        )
        .await;
        let whole = whole.payload.as_text().unwrap();
        for hidden in ["[EMAIL]", "[PESEL]", "[KONTO]"] {
            assert!(whole.contains(hidden), "{whole}");
        }
        for size in (1..=40).chain([ANSWER.len()]) {
            let mut chunks = pieces(ANSWER, size);
            let out = collected(&ctx, chunks.clone()).await;
            assert_eq!(text(&out), whole, "{size}");
            chunks.last_mut().unwrap().finish_reason = Some(FinishReason::Stop);
            let out = collected(&ctx, chunks).await;
            assert_eq!(text(&out), whole, "{size}");
            assert_eq!(out.last().unwrap().finish_reason, Some(FinishReason::Stop));
        }
    }

    #[tokio::test]
    async fn words_go_out_while_the_model_still_writes() {
        let ctx = ctx(&RULES);
        let (model, upstream) = futures::channel::mpsc::unbounded();
        let mut out = stream(&ctx, upstream.boxed()).await;
        let mut filter = Filter::new(ctx.pii_rules.active_rules().await.unwrap());
        let mut read = String::new();
        let mut sent = String::new();
        for chunk in pieces(ANSWER, 5) {
            sent.push_str(&chunk.text_delta);
            model.unbounded_send(Ok(EnvelopeDelta::Llm(chunk))).unwrap();
            while let Some(chunk) = out.next().now_or_never().flatten() {
                read.push_str(&chunk.unwrap().text_delta);
            }
            let due = replaced(&sent, filter.find(&sent, None).unwrap()).text;
            let behind = due.len().saturating_sub(read.len());
            assert!(behind <= 2 * HELD + STEP, "{behind} behind: {read}");
        }
        assert!(read.contains("[EMAIL], PESEL [PESEL]"), "{read}");
    }

    #[tokio::test]
    async fn everything_beside_the_text_goes_through_in_its_place() {
        let ctx = ctx(&RULES);
        let usage = TokenUsage {
            total_tokens: 7,
            ..Default::default()
        };
        let call = ToolCallDelta {
            index: 0,
            function_name: Some("contacts.find".into()),
            ..Default::default()
        };
        let out = collected(
            &ctx,
            vec![
                LlmStreamChunk {
                    tools_unavailable: true,
                    ..Default::default()
                },
                LlmStreamChunk {
                    reasoning_delta: Some("PESEL 850101".into()),
                    ..Default::default()
                },
                LlmStreamChunk {
                    reasoning_delta: Some("12345, więc rok 1985".into()),
                    ..Default::default()
                },
                said("Sprawdzam foo@"),
                LlmStreamChunk {
                    text_delta: "bar.com".into(),
                    tool_calls: vec![call],
                    ..Default::default()
                },
                LlmStreamChunk {
                    finish_reason: Some(FinishReason::ToolCalls),
                    ..Default::default()
                },
                LlmStreamChunk {
                    usage: Some(usage),
                    ..Default::default()
                },
            ],
        )
        .await;
        assert!(out[0].tools_unavailable);
        let thought = out.iter().position(|chunk| chunk.reasoning_delta.is_some());
        let called = out.iter().position(|chunk| !chunk.tool_calls.is_empty());
        assert!(thought <= called);
        assert_eq!(
            out[thought.unwrap()].reasoning_delta.as_deref(),
            Some("PESEL [PESEL], więc rok 1985")
        );
        assert_eq!(out[called.unwrap()].text_delta, "Sprawdzam [EMAIL]");
        let [.., finish, last] = &out[..] else {
            panic!("the end and the usage");
        };
        assert_eq!(finish.finish_reason, Some(FinishReason::ToolCalls));
        assert_eq!(last.usage, Some(usage));
    }

    #[tokio::test]
    async fn a_broken_answer_shows_what_came_and_then_the_error() {
        let ctx = ctx(&RULES);
        let upstream = futures::stream::iter([
            Ok(EnvelopeDelta::Llm(said("Adres to foo@bar.com"))),
            Err(anyhow!("the model went away")),
        ]);
        let out: Vec<_> = stream(&ctx, upstream.boxed()).await.collect().await;
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].as_ref().unwrap().text_delta, "Adres to [EMAIL]");
        assert!(out[1].is_err());
    }

    /// A name is no pattern, and the first half of one says nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the pinned local classifier and ONNX Runtime"]
    async fn the_detector_hides_people_in_a_stream_as_one_entry_of_the_evidence() {
        const LETTER: &str = "Wypis dla pacjenta przygotował lekarz dyżurny. Pacjent nazywa się \
            Søren Åström i mieszka przy ulicy Kwiatowej 5 w Poznaniu. Prosi o kontakt pod adresem \
            soren@example.com albo telefonicznie. Leczenie przebiegło bez powikłań, rana goi się \
            dobrze, a szwy zostaną zdjęte za dziesięć dni w poradni chirurgicznej.";
        const DATA: [&str; 4] = ["Søren", "Åström", "Kwiatowej 5", "soren@"];
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let mut ctx = ctx(&[]);
        ctx.evidence = Some((db.clone(), "node".into()));
        for size in [1, 4, 9, 33] {
            let out = text(&collected(&ctx, pieces(LETTER, size)).await);
            assert!(DATA.iter().all(|data| !out.contains(data)), "{size}: {out}");
            assert!(out.starts_with("Wypis dla pacjenta przygotował lekarz dyżurny."));
            assert!(
                out.ends_with("za dziesięć dni w poradni chirurgicznej."),
                "{out}"
            );
        }
        let checks = || -> (i64, i64) {
            db.read()
                .unwrap()
                .query_row(
                    "SELECT count(*),sum(status='completed' AND personal='yes') FROM ml_job_attempts",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap()
        };
        assert_eq!(checks(), (4, 4));
        let whole = FlowEnvelope::with_payload(FlowValue::Text(LETTER.into()));
        let whole = filtered(&ctx, whole).await;
        assert!(DATA
            .iter()
            .all(|data| !whole.payload.as_text().unwrap().contains(data)));
        assert_eq!(checks(), (5, 5));
    }
}
