// ===== File: flow_engine/node_adapters/rag_subqueries.rs - splits a search question into sub-queries a search loop runs one at a time =====
//
// A question with two parts ("is a forest subject to the forest tax, and is a
// gift from a father exempt?") searched as one text lost a part: the reranker
// scores every fragment against the WHOLE question, so the fragments of one
// part outscored the one fragment that answers the other and the cut removed
// it, while the best score still looked sure enough to skip the research
// agent. This block is the entry of the search loop region: in its first
// round one model call (an agent, `rag-rozbicie`) turns the question into at
// most four self-contained sub-queries, the question itself always first; in
// every round it hands the next sub-query to the search members of the region
// (embeddings, vector, reranker, `rag_accumulate`), so each part is searched
// and reranked against its own wording. `rag_accumulate` merges the rounds
// with a per-sub-query quota and keeps the weakest round's top score.
//
// A simple question, an unreadable answer or a failed call gives the question
// alone: one round, exactly the search the flow ran before this block. Only a
// cancelled run fails here.

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;

use crate::flow_engine::cache::LOOP_SHOULD_EXIT_META;
use crate::flow_engine::envelope::{ChatMessage, FinishReason, FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::model_call::{self, ChatCall};
use crate::flow_engine::node_adapters::reranker::{
    META_GRAPH_RESERVED, META_GRAPH_RESERVED_REF_IDS, META_TOP_SCORE,
};
use crate::flow_engine::node_adapters::vector::TENTAGRAF_SKIPPED_FLOW_WITHOUT;
use crate::flow_engine::node_adapters::{agent_model, block_agent, setting_usize};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::tentagraf::openie::Example;

pub const NODE_TYPE: &str = "rag_subqueries";

/// Meta key: the sub-queries of this search, the question first.
pub const META_SUBQUERIES: &str = "rag_subqueries";

/// Meta key: the 0-based index of the sub-query the current round searches.
pub const META_SUBQUERY_INDEX: &str = "rag_subquery_index";

/// Meta key: the best rerank score of each round, by sub-query (`null` for a
/// round whose reranker reported none), written by `rag_accumulate`.
pub const META_SUBQUERY_TOP_SCORES: &str = "rag_subquery_top_scores";

/// Key of a passage found by one sub-query of a search with several; the
/// context blocks give every sub-query its own share of the passages.
pub(crate) const PASSAGE_SUBQUERY: &str = "rag_subquery";

/// Most sub-queries one question becomes, the question included.
pub const MAX_SUBQUERIES: usize = 4;

/// Answer limit of the call: a reasoning model thinks before its short list.
pub const DEFAULT_MAX_TOKENS: u32 = 16_000;

const DEFAULT_TIMEOUT_SECS: usize = 600;

/// What one round of the search writes into meta. A round starts without the
/// previous round's values, so a step that writes a key only sometimes never
/// shows a value another sub-query produced.
const ROUND_META: [&str; 7] = [
    META_TOP_SCORE,
    META_GRAPH_RESERVED,
    META_GRAPH_RESERVED_REF_IDS,
    "tentagraf_candidates",
    "tentagraf_facts",
    "tentagraf_passages",
    "tentagraf_passages_missing",
];

pub const SUBQUERIES_SYSTEM_PROMPT: &str = "Jesteś pierwszym krokiem wyszukiwania w bazie dokumentów. Dostajesz pytanie użytkownika. Na pytanie nie odpowiadasz - układasz zapytania, którymi wyszukiwarka znajdzie fragmenty potrzebne do odpowiedzi.\n\
\n\
Pierwszym zapytaniem jest zawsze pytanie użytkownika, przepisane bez zmian.\n\
Gdy pytanie dotyczy jednej sprawy, lista ma ten jeden element. Jedną sprawą jest też rzecz nazwana kilkoma słowami (tytuł aktu, nazwa usługi, „data wejścia w życie lub obowiązywania”) oraz prośba o formę odpowiedzi: podanie nazwy pliku, projektu, źródła, cytatu czy fragmentu tekstu to część odpowiedzi, a nie osobna sprawa do wyszukania.\n\
Gdy pytanie łączy kilka osobnych spraw (kilka pytań w jednym, porównanie dwóch rzeczy, kilka różnych informacji naraz), dopisujesz po jednym zapytaniu na każdą sprawę. Każde zapytanie jest zrozumiałe samo: powtarzasz w nim podmiot, nazwę dokumentu, przepisu albo okres, których ta sprawa dotyczy w pytaniu - np. „Jaki jest budżet modernizacji spółki Cicha Osada?”, a nie „Jaki jest budżet modernizacji?”.\n\
Lista ma najwyżej 4 zapytania, w języku pytania.\n\
\n\
Odpowiadasz samą tablicą JSON napisów: [\"...\", \"...\"].\n\
\n\
Jedyny zakaz: nie dopisuj spraw ani faktów, o które pytanie nie pyta.";

/// The factory text of [`SUBQUERIES_SYSTEM_PROMPT`] before a request for the
/// answer's form stopped counting as a matter of its own; a stored agent still
/// holding it takes the current text.
pub const SUBQUERIES_SEEDED_PROMPT: &str = "Jesteś pierwszym krokiem wyszukiwania w bazie dokumentów. Dostajesz pytanie użytkownika. Nie odpowiadasz na nie - układasz zapytania, którymi wyszukiwarka znajdzie fragmenty potrzebne do odpowiedzi.\n\
Pierwszym zapytaniem jest zawsze pytanie użytkownika, przepisane bez zmian.\n\
Gdy pytanie dotyczy jednej sprawy, na tym koniec: lista ma jeden element.\n\
Gdy pytanie łączy kilka osobnych spraw (kilka pytań w jednym, porównanie dwóch rzeczy, kilka różnych informacji naraz), dopisz po jednym zapytaniu na każdą sprawę. Każde zapytanie musi być zrozumiałe bez reszty pytania: powtórz w nim podmiot, nazwę dokumentu, przepisu albo okres, których ta sprawa dotyczy. Nie dodawaj spraw ani faktów, o które pytanie nie pyta.\n\
Lista ma najwyżej 4 zapytania. Pisz w języku pytania.\n\
Odpowiedz wyłącznie tablicą JSON napisów, bez komentarza: [\"...\", \"...\"].";

/// The user turn of the call.
pub fn user_turn(question: &str) -> String {
    format!("Pytanie użytkownika:\n{question}")
}

/// The examples the factory agent replays before the live question: one
/// question about a single matter, one that joins two.
pub fn factory_examples() -> Vec<Example> {
    let single = "Jaka jest stawka podatku w drugim progu skali?";
    let joined = "Jaki jest termin wypowiedzenia umowy najmu i kto płaci za drobne naprawy w lokalu?";
    vec![
        Example {
            user: user_turn(single),
            assistant: serde_json::json!([single]).to_string(),
        },
        Example {
            user: user_turn(joined),
            assistant: serde_json::json!([
                joined,
                "Jaki jest termin wypowiedzenia umowy najmu?",
                "Kto płaci za drobne naprawy w lokalu objętym umową najmu?"
            ])
            .to_string(),
        },
    ]
}

/// Reads the model's answer: the first JSON value in it that is a list of
/// strings, or an object with a single key holding one (a model may still
/// wrap the list or put it in a code fence). A value followed by a separator
/// or a closing bracket is a part of a larger one and is not read on its own.
/// `None` = unreadable.
pub(crate) fn parse_subqueries(answer: &str) -> Option<Vec<String>> {
    for (start, _) in answer.match_indices(['[', '{']) {
        let mut values = serde_json::Deserializer::from_str(&answer[start..]).into_iter::<Value>();
        let Some(Ok(value)) = values.next() else {
            continue;
        };
        let rest = answer[start + values.byte_offset()..].trim_start();
        if matches!(rest.chars().next(), Some(',' | ']' | '}' | ':')) {
            continue;
        }
        let items = match value {
            Value::Array(items) => items,
            Value::Object(map) if map.len() == 1 => match map.into_iter().next() {
                Some((_, Value::Array(items))) => items,
                _ => continue,
            },
            _ => continue,
        };
        let queries: Vec<String> = items
            .iter()
            .filter_map(|item| item.as_str())
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_string)
            .collect();
        if !queries.is_empty() {
            return Some(queries);
        }
    }
    None
}

/// Two queries that differ only in spacing or letter case search alike.
fn same_query(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    norm(a) == norm(b)
}

/// The sub-queries a search runs: the question first, whatever the model
/// did with it, then the model's other queries without repeats, at most
/// [`MAX_SUBQUERIES`] in all.
pub(crate) fn plan(question: &str, parsed: Option<Vec<String>>) -> Vec<String> {
    let mut queries = vec![question.trim().to_string()];
    for query in parsed.into_iter().flatten() {
        if queries.len() >= MAX_SUBQUERIES {
            break;
        }
        if !queries.iter().any(|known| same_query(known, &query)) {
            queries.push(query);
        }
    }
    queries
}

/// The sub-queries of `question`. Falls back to the question alone on any
/// failure but a stopped run.
async fn decompose(
    node: &FlowNode,
    envelope: &FlowEnvelope,
    ctx: &ExecutionContext,
    question: &str,
) -> Result<Vec<String>> {
    let agent = block_agent(node)?;
    let (system, examples) = match agent.as_ref().and_then(|a| a.prompt.clone()) {
        Some(prompt) => (
            prompt,
            agent
                .as_ref()
                .map(|a| a.examples.clone())
                .unwrap_or_default(),
        ),
        None => (SUBQUERIES_SYSTEM_PROMPT.to_string(), factory_examples()),
    };
    let mut messages = vec![ChatMessage::system(system)];
    for example in examples {
        messages.push(ChatMessage::user(example.user));
        messages.push(ChatMessage::assistant(example.assistant));
    }
    messages.push(ChatMessage::user(user_turn(question)));
    let call = ChatCall {
        model: agent_model(agent.as_ref(), ctx),
        // The same question gets the same sub-queries.
        temperature: Some(agent.as_ref().and_then(|a| a.temperature).unwrap_or(0.0)),
        max_tokens: Some(
            agent
                .as_ref()
                .and_then(|a| a.max_tokens)
                .unwrap_or(DEFAULT_MAX_TOKENS),
        ),
        reasoning_effort: agent.as_ref().and_then(|a| a.reasoning_effort.clone()),
        timeout: std::time::Duration::from_secs(setting_usize(
            node,
            "timeout_secs",
            DEFAULT_TIMEOUT_SECS,
            5,
            1800,
        ) as u64),
    };
    let response = model_call::chat(
        node,
        envelope,
        ctx,
        format!("{}/decompose", node.id),
        "decompose",
        &call,
        messages,
    )
    .await;
    let response = match response {
        Ok(response) => response,
        Err(e) if model_call::run_stopped(ctx) => return Err(e),
        Err(e) => {
            tracing::warn!(node = %node.id, "question split failed, searching with the question: {e:#}");
            return Ok(plan(question, None));
        }
    };
    if response.finish_reason == FinishReason::Length {
        tracing::warn!(node = %node.id, "question split cut off, searching with the question");
        return Ok(plan(question, None));
    }
    let parsed = parse_subqueries(&response.content);
    if parsed.is_none() {
        // Lengths only: the answer restates the user's question.
        tracing::warn!(
            node = %node.id,
            chars = response.content.chars().count(),
            "question split unreadable, searching with the question"
        );
    }
    Ok(plan(question, parsed))
}

pub struct RagSubqueriesNodeAdapter;

impl RagSubqueriesNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagSubqueriesNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for RagSubqueriesNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Text)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("{NODE_TYPE}: no input edge"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();

        // The first round splits the question; every later one takes the next
        // sub-query of the list the first round stored.
        let stored: Option<Vec<String>> = out
            .meta
            .get(META_SUBQUERIES)
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|q| q.as_str().map(str::to_string))
                    .collect()
            });
        let (queries, index) = match stored {
            Some(queries) => {
                let previous = out
                    .meta
                    .get(META_SUBQUERY_INDEX)
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| anyhow!("{NODE_TYPE}: sub-queries without a round index"))?;
                (queries, previous as usize + 1)
            }
            None => {
                let question = out
                    .payload
                    .as_text()
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        anyhow!("{NODE_TYPE}: the payload carries no question text")
                    })?;
                let queries = decompose(node, &out, ctx, &question).await?;
                out.meta
                    .insert(META_SUBQUERIES.into(), serde_json::json!(queries));
                (queries, 0)
            }
        };
        let query = queries.get(index).cloned().ok_or_else(|| {
            anyhow!(
                "{NODE_TYPE}: round {} has no sub-query ({} in all)",
                index + 1,
                queries.len()
            )
        })?;

        for key in ROUND_META {
            out.meta.remove(key);
        }
        // A flow-level note (no block of the flow searches the TentaGraf) is
        // not a round's value.
        if out.meta.get("tentagraf_skipped").and_then(|v| v.as_str())
            != Some(TENTAGRAF_SKIPPED_FLOW_WITHOUT)
        {
            out.meta.remove("tentagraf_skipped");
        }
        out.meta
            .insert(META_SUBQUERY_INDEX.into(), Value::from(index as u64));
        out.meta.insert(
            LOOP_SHOULD_EXIT_META.into(),
            Value::Bool(index + 1 >= queries.len()),
        );
        out.payload = FlowValue::Text(query);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatchers::llm::{LlmDispatcher, LlmRequest, LlmResponse};
    use crate::flow_engine::envelope::LlmStreamChunk;
    use crate::flow_engine::node_adapter::test_support::{stub_ctx, WindowLlm};
    use futures::stream::BoxStream;
    use serde_json::json;
    use std::sync::Arc;

    const QUESTION: &str =
        "Czy las podlega podatkowi leśnemu i czy darowizna od ojca jest zwolniona z podatku?";

    fn node() -> FlowNode {
        FlowNode {
            id: "subqueries".into(),
            node_type: NODE_TYPE.into(),
            config: json!({}),
            position: None,
            label: None,
            region: Some("search".into()),
        }
    }

    fn input(env: FlowEnvelope) -> NodeInput {
        NodeInput {
            from_node_id: "__loop_region_seed__".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    fn question_env() -> FlowEnvelope {
        FlowEnvelope::with_payload(FlowValue::Text(QUESTION.into()))
    }

    struct FailingLlm;

    #[async_trait]
    impl LlmDispatcher for FailingLlm {
        async fn execute_chat(&self, _req: LlmRequest) -> Result<LlmResponse> {
            anyhow::bail!("backend down")
        }
        async fn stream_chat(
            &self,
            _req: LlmRequest,
        ) -> Result<BoxStream<'static, Result<LlmStreamChunk>>> {
            unreachable!("the block streams nothing")
        }
    }

    async fn first_round(ctx: &ExecutionContext) -> FlowEnvelope {
        RagSubqueriesNodeAdapter::new()
            .execute(&node(), &[input(question_env())], ctx)
            .await
            .expect("the split never fails a turn")
    }

    fn queries_of(out: &FlowEnvelope) -> Vec<String> {
        serde_json::from_value(out.meta[META_SUBQUERIES].clone()).unwrap()
    }

    #[test]
    fn the_answer_is_read_from_a_list_or_a_one_key_wrapper() {
        assert_eq!(
            parse_subqueries("```json\n[\"a\", \" b \", \"\", 3]\n```"),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(
            parse_subqueries("Zapytania: {\"queries\": [\"a\", \"b\"]}"),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(parse_subqueries("[F1] then [\"a\"]"), Some(vec!["a".to_string()]));
        assert_eq!(parse_subqueries("{\"a\": [\"x\"], \"b\": [\"y\"]}"), None);
        assert_eq!(parse_subqueries("[]"), None);
        assert_eq!(parse_subqueries("Nie umiem."), None);
    }

    #[test]
    fn the_plan_keeps_the_question_first_drops_repeats_and_caps_the_list() {
        let parsed = vec![
            "Czy las podlega podatkowi leśnemu?".to_string(),
            format!("  {}  ", QUESTION.to_uppercase()),
            "Czy darowizna od ojca jest zwolniona z podatku?".to_string(),
            "c".to_string(),
            "d".to_string(),
        ];
        assert_eq!(
            plan(QUESTION, Some(parsed)),
            vec![
                QUESTION.to_string(),
                "Czy las podlega podatkowi leśnemu?".to_string(),
                "Czy darowizna od ojca jest zwolniona z podatku?".to_string(),
                "c".to_string(),
            ]
        );
        assert_eq!(plan(QUESTION, None), vec![QUESTION.to_string()]);
    }

    #[test]
    fn the_factory_examples_read_back_as_their_own_plan() {
        for example in factory_examples() {
            let question = example.user.strip_prefix("Pytanie użytkownika:\n").unwrap();
            let parsed = parse_subqueries(&example.assistant).expect("example parses");
            assert_eq!(plan(question, Some(parsed.clone())), parsed);
        }
    }

    /// An unreadable answer, a failed call and a cut-off answer all search
    /// with the question alone, in one round.
    #[tokio::test]
    async fn every_failure_falls_back_to_the_question_alone() {
        let mut ctx = stub_ctx();
        ctx.llm = WindowLlm::new(None, "Pytanie ma dwie części.");
        let out = first_round(&ctx).await;
        assert_eq!(queries_of(&out), vec![QUESTION.to_string()]);
        assert_eq!(out.payload.as_text(), Some(QUESTION));
        assert_eq!(out.meta[LOOP_SHOULD_EXIT_META], true, "one round only");

        ctx.llm = Arc::new(FailingLlm);
        let out = first_round(&ctx).await;
        assert_eq!(queries_of(&out), vec![QUESTION.to_string()]);

        // A cancelled run is the one failure that stops the turn.
        ctx.cancel_token.cancel();
        let stopped = RagSubqueriesNodeAdapter::new()
            .execute(&node(), &[input(question_env())], &ctx)
            .await;
        assert!(stopped.is_err(), "a cancelled run must cancel");
    }

    /// Each round hands the next sub-query to the search, clears what the
    /// previous round's search wrote and asks the loop to stop after the last.
    #[tokio::test]
    async fn rounds_walk_the_sub_queries_and_stop_after_the_last() {
        let mut ctx = stub_ctx();
        let llm = WindowLlm::new(
            None,
            r#"["Czy las podlega podatkowi leśnemu?", "Czy darowizna od ojca jest zwolniona z podatku?"]"#,
        );
        ctx.llm = llm.clone();
        let mut env = first_round(&ctx).await;
        assert_eq!(queries_of(&env).len(), 3);
        assert_eq!(env.payload.as_text(), Some(QUESTION));
        assert_eq!(env.meta[META_SUBQUERY_INDEX], 0);
        assert_eq!(env.meta[LOOP_SHOULD_EXIT_META], false);

        let mut seen = vec![env.payload.as_text().unwrap().to_string()];
        for round in 1..3u64 {
            // What the previous round's search left behind.
            env.meta.insert(META_TOP_SCORE.into(), json!(7.5));
            env.meta.insert("tentagraf_skipped".into(), json!("incomplete"));
            env.payload = FlowValue::Text("context of the previous round".into());
            env = RagSubqueriesNodeAdapter::new()
                .execute(&node(), &[input(env)], &ctx)
                .await
                .unwrap();
            assert_eq!(env.meta[META_SUBQUERY_INDEX], round);
            assert!(env.meta.get(META_TOP_SCORE).is_none());
            assert!(env.meta.get("tentagraf_skipped").is_none());
            assert_eq!(env.meta[LOOP_SHOULD_EXIT_META], round == 2);
            seen.push(env.payload.as_text().unwrap().to_string());
        }
        assert_eq!(seen, queries_of(&env));
        assert_eq!(llm.calls(), 1, "only the first round calls the model");
        assert_eq!(
            llm.requests.lock().unwrap()[0].max_tokens,
            Some(DEFAULT_MAX_TOKENS)
        );
    }

    /// The flow-level TentaGraf note survives the rounds.
    #[tokio::test]
    async fn the_flow_level_tentagraf_note_is_kept() {
        let mut ctx = stub_ctx();
        ctx.llm = WindowLlm::new(None, "[]");
        let mut env = question_env();
        env.meta.insert(
            "tentagraf_skipped".into(),
            json!(TENTAGRAF_SKIPPED_FLOW_WITHOUT),
        );
        let out = RagSubqueriesNodeAdapter::new()
            .execute(&node(), &[input(env)], &ctx)
            .await
            .unwrap();
        assert_eq!(out.meta["tentagraf_skipped"], TENTAGRAF_SKIPPED_FLOW_WITHOUT);
    }
}
