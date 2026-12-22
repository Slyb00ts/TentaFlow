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
        task_kind: None,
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
