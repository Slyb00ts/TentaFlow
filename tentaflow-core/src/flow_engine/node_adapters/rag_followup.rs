// ===== File: flow_engine/node_adapters/rag_followup.rs - routes a chat message that follows earlier turns =====
//
// A project chat searches its documents with the user's message. A follow-up
// ("Zrób to w tabeli.", "Skróć to do jednego zdania.", "A jak to wygląda w tym
// drugim?") makes no sense as a search on its own: it found unrelated passages
// and the answer was "Nie wiem". This block reads the whole conversation so far
// and asks one model call (an agent, `rag-dopytanie`) what the message needs:
//
//   * `continue` - it only works on what the conversation already holds. No
//     search runs; the answer's context becomes the earlier answers and the
//     fragments they cited (`conversation_messages.citations_json`), which
//     `rag_finalize` renders like any other fragments, so footnotes keep
//     working. A conversation whose answers cited nothing falls back to search.
//   * `search` - the search (embeddings, words, TentaGraf, reranker, research
//     agent) runs with a self-contained question the model completed from the
//     conversation; the answer still refers to the user's own message.
//
// A run with no conversation, or no earlier answer in it, or over several
// sources at once (an agent's knowledge question, already self-contained)
// makes no call and searches with the message, as before. An unreadable answer
// searches with the message too: the router may cost a turn its shortcut,
// never the turn itself.

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;

use crate::flow_engine::dispatchers::StoredMessage;
use crate::flow_engine::envelope::{
    ChatMessage, ChatRole, FinishReason, FlowEnvelope, FlowValue, NodeInput,
};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::conversation_history::conversation_of;
use crate::flow_engine::node_adapters::model_call::{self, ChatCall};
use crate::flow_engine::node_adapters::rag_multihop::{
    dedup_key, fit_newest_whole, META_ACCUMULATED, META_EARLIER_ANSWERS, META_SEARCH_QUERY,
};
use crate::flow_engine::node_adapters::{
    agent_model, block_agent, block_window_tokens, input_chars, setting_usize,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::tentagraf::openie::Example;

const NODE_TYPE: &str = "rag_followup";

/// Meta key: what the block decided, `continue` or `search`. The flow's
/// condition block branches on it.
pub const META_FOLLOWUP: &str = "rag_followup";
pub const FOLLOWUP_CONTINUE: &str = "continue";
pub const FOLLOWUP_SEARCH: &str = "search";

/// Answer limit of the decision: one short JSON object.
const DEFAULT_MAX_TOKENS: u32 = 512;

const DEFAULT_TIMEOUT_SECS: usize = 120;

/// Newest messages read besides the first one. A conversation longer than
/// this is summed up by its opening question and its latest turns.
const MAX_READ_MESSAGES: u32 = 400;

/// Characters kept around the conversation for the message itself and the
/// labels of the user turn.
const USER_TURN_FRAMING_CHARS: usize = 200;

pub const FOLLOWUP_SYSTEM_PROMPT: &str = "Jesteś pierwszym krokiem czatu z bazą dokumentów projektu. Dostajesz dotychczasową rozmowę użytkownika z asystentem i nową wiadomość użytkownika. Na wiadomość nie odpowiadasz - decydujesz, skąd ma się wziąć odpowiedź, i zapisujesz pytanie dla wyszukiwarki.\n\
\n\
\"continue\" wybierasz, gdy nowa wiadomość pracuje wyłącznie na tym, co rozmowa już zawiera: przeformatowanie albo skrócenie wcześniejszej odpowiedzi, tabela, lista, tłumaczenie, podsumowanie rozmowy, pytanie o to, skąd pochodzi informacja z odpowiedzi, poprawka albo doprecyzowanie wcześniejszej odpowiedzi bez nowych faktów.\n\
\"search\" wybierasz, gdy odpowiedź wymaga informacji z dokumentów, których rozmowa jeszcze nie przyniosła - także wtedy, gdy wiadomość nawiązuje do rozmowy (\"a w tym drugim?\", \"a jaki jest termin?\"). Gdy nie masz pewności, wybierasz \"search\".\n\
\n\
W polu query zapisujesz nową wiadomość jako samodzielne pytanie do wyszukiwarki dokumentów, w języku nowej wiadomości. Odwołania (\"ten\", \"tamten\", \"w tym drugim\", \"that one\", \"it\") zastępujesz tym, co oznaczają, gdy rozmowa to pokazuje: nazwą dokumentu, projektu, przepisu, okresem. Gdy wiadomość pyta o sprawę, której dokumenty z rozmowy nie dotyczą (np. o wersje API po rozmowie o regulaminie), a odwołanie nie mówi, który to dokument, zapisujesz samo pytanie, bez przypisywania go do dokumentu z rozmowy - wyszukiwarka znajdzie właściwy.\n\
\n\
Odpowiadasz samym obiektem JSON: {\"decision\": \"continue\" albo \"search\", \"query\": \"…\"}.\n\
\n\
Jedyny zakaz: nie dopisuj do pytania niczego, czego nie ma w rozmowie ani w nowej wiadomości.";

/// The factory text of [`FOLLOWUP_SYSTEM_PROMPT`] before it kept a reference
/// the conversation cannot resolve from being pinned to a document of the
/// conversation; a stored agent still holding it takes the current text.
pub const FOLLOWUP_SEEDED_PROMPT: &str = "Jesteś pierwszym krokiem czatu z bazą dokumentów projektu. Dostajesz dotychczasową rozmowę użytkownika z asystentem i nową wiadomość użytkownika. Nie odpowiadasz na nią - decydujesz tylko, skąd ma się wziąć odpowiedź.\n\
Wybierz \"continue\", gdy nowa wiadomość pracuje wyłącznie na tym, co rozmowa już zawiera: przeformatowanie albo skrócenie wcześniejszej odpowiedzi, tabela, lista, tłumaczenie, podsumowanie całej rozmowy, pytanie o to, skąd pochodzi informacja z odpowiedzi, poprawka albo doprecyzowanie wcześniejszej odpowiedzi bez nowych faktów.\n\
Wybierz \"search\", gdy odpowiedź wymaga informacji z dokumentów, których rozmowa jeszcze nie przyniosła - także wtedy, gdy wiadomość nawiązuje do rozmowy (\"a w tym drugim?\", \"a jaki jest termin?\"). W razie wątpliwości wybierz \"search\".\n\
W polu query zawsze zapisz nową wiadomość jako samodzielne pytanie do wyszukiwarki dokumentów: uzupełnij z rozmowy wszystko, do czego wiadomość tylko się odwołuje (temat, nazwę dokumentu, projektu, przepisu, okres), a zaimki i odwołania zastąp tym, co oznaczają. Pisz w języku nowej wiadomości i nie dodawaj faktów, których nie ma w rozmowie.\n\
Odpowiedz wyłącznie obiektem JSON, bez komentarza: {\"decision\": \"continue\" albo \"search\", \"query\": \"…\"}.";

/// The user turn of the decision: the conversation, then the new message.
pub fn user_turn(conversation: &str, message: &str) -> String {
    format!("Rozmowa do tej pory:\n{conversation}\n\nNowa wiadomość użytkownika:\n{message}")
}

/// The examples the factory agent replays before the live input: one message
/// that reworks an answer, one that needs a search and names its subject only
/// by reference.
pub fn factory_examples() -> Vec<Example> {
    vec![
        Example {
            user: user_turn(
                "Użytkownik: Jaka jest stawka podatku w drugim progu?\nAsystent: Stawka w drugim progu wynosi 32% nadwyżki ponad 120 000 zł [1].",
                "Zrób z tego tabelę.",
            ),
            assistant: r#"{"decision": "continue", "query": "Stawka podatku w drugim progu w formie tabeli"}"#.to_string(),
        },
        Example {
            user: user_turn(
                "Użytkownik: Czym różni się umowa najmu z 2022 r. od aneksu z 2023 r.?\nAsystent: Aneks z 2023 r. podnosi czynsz i przedłuża umowę do 2026 r. [1][2].",
                "A jaki jest termin wypowiedzenia w tym drugim?",
            ),
            assistant: r#"{"decision": "search", "query": "Termin wypowiedzenia w aneksie z 2023 r. do umowy najmu"}"#.to_string(),
        },
    ]
}

/// What the model decided.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Decision {
    /// Work on the conversation; `query` is the completed question, used when
    /// the conversation turns out to have no fragments to work on.
    Continue {
        query: Option<String>,
    },
    Search {
        query: Option<String>,
    },
}

/// Reads the model's answer: the first JSON object in it (a model may still
/// wrap it in a code fence), with `decision` and an optional `query`. `None`
/// for anything else.
pub(crate) fn parse_decision(answer: &str) -> Option<Decision> {
    let start = answer.find('{')?;
    let end = answer.rfind('}')?;
    if end < start {
        return None;
    }
    let value: Value = serde_json::from_str(&answer[start..=end]).ok()?;
    let query = value
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_string);
    match value
        .get("decision")?
        .as_str()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        FOLLOWUP_CONTINUE => Some(Decision::Continue { query }),
        FOLLOWUP_SEARCH => Some(Decision::Search { query }),
        _ => None,
    }
}

/// One user or assistant turn of the conversation before the new message.
#[derive(Debug, Clone)]
pub(crate) struct Turn {
    pub seq: i64,
    pub role: ChatRole,
    pub text: String,
    pub citations: Option<Value>,
}

/// The turns before `message`: user and assistant text only. The chat stores
/// the new message before the run starts, so a last user turn equal to it is
/// the message itself, not history.
pub(crate) fn earlier_turns(stored: Vec<StoredMessage>, message: &str) -> Vec<Turn> {
    let mut turns: Vec<Turn> = stored
        .into_iter()
        .filter(|m| matches!(m.message.role, ChatRole::User | ChatRole::Assistant))
        .filter_map(|m| {
            let text = m.message.text()?.trim().to_string();
            (!text.is_empty()).then_some(Turn {
                seq: m.seq,
                role: m.message.role,
                text,
                citations: m.citations,
            })
        })
        .collect();
    if turns
        .last()
        .is_some_and(|t| t.role == ChatRole::User && t.text == message.trim())
    {
        turns.pop();
    }
    turns
}

/// The conversation as the model reads it, within `budget` characters: the
/// newest turns whole, older ones cut to their heads, the opening question
/// always present. Where turns are missing, a line says so.
pub(crate) fn transcript(turns: &[Turn], budget: usize) -> String {
    const GAP: &str = "(… pominięto część rozmowy …)";
    let labeled: Vec<String> = turns
        .iter()
        .map(|t| {
            let who = if t.role == ChatRole::User {
                "Użytkownik"
            } else {
                "Asystent"
            };
            format!("{who}: {}", t.text)
        })
        .collect();
    let texts: Vec<&str> = labeled.iter().map(String::as_str).collect();
    let fitted = fit_newest_whole(&texts, budget, true);
    let mut lines: Vec<String> = Vec::new();
    let mut previous: Option<i64> = None;
    let mut skipped = false;
    for (turn, text) in turns.iter().zip(fitted) {
        let Some(text) = text else {
            skipped = true;
            continue;
        };
        // A long conversation is read as its first message and its newest
        // ones, so a jump in position right after the first line is turns
        // that were never read.
        if skipped || previous.is_some_and(|seq| turn.seq > seq + 1 && lines.len() == 1) {
            lines.push(GAP.to_string());
        }
        skipped = false;
        previous = Some(turn.seq);
        lines.push(text);
    }
    lines.join("\n")
}

/// What a `continue` answers from: every passage the earlier answers cited,
/// newest answer first and deduplicated (the answer's own order inside it),
/// and the answers themselves, oldest first, each with its footnote numbers
/// mapped to the passage they named. `None` when no answer cited anything.
pub(crate) fn continue_context(turns: &[Turn]) -> Option<(Vec<Value>, Vec<Value>)> {
    let mut passages: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut answers: Vec<Value> = Vec::new();
    for turn in turns.iter().rev().filter(|t| t.role == ChatRole::Assistant) {
        let mut cites = serde_json::Map::new();
        let cited = turn
            .citations
            .as_ref()
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for fragment in cited {
            let Some(mut passage) = fragment.as_object().cloned() else {
                continue;
            };
            let number = passage.remove("n").and_then(|n| n.as_u64());
            let passage = Value::Object(passage);
            if passage.get("text").and_then(|v| v.as_str()).is_none() {
                continue;
            }
            let key = dedup_key(&passage);
            if let Some(n) = number {
                cites.insert(n.to_string(), Value::String(key.clone()));
            }
            if seen.insert(key) {
                passages.push(passage);
            }
        }
        answers.push(serde_json::json!({ "text": turn.text, "cites": cites }));
    }
    if passages.is_empty() {
        return None;
    }
    answers.reverse();
    Some((passages, answers))
}

pub struct RagFollowupNodeAdapter;

impl RagFollowupNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagFollowupNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for RagFollowupNodeAdapter {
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
        out.meta
            .insert(META_FOLLOWUP.into(), Value::from(FOLLOWUP_SEARCH));

        // A question asked of several sources comes from an agent that wrote
        // it whole; there is no chat to complete it from.
        if ctx.knowledge_set.is_some() {
            return Ok(out);
        }
        let Some(session) = conversation_of(node, &out, ctx) else {
            return Ok(out);
        };
        let Some(message) = out
            .payload
            .as_text()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
        else {
            return Ok(out);
        };
        let stored = match ctx
            .history
            .conversation(&session, MAX_READ_MESSAGES, ctx)
            .await
        {
            Ok(stored) => stored,
            Err(e) => {
                tracing::warn!(node = %node.id, "conversation unreadable, searching with the message: {e:#}");
                return Ok(out);
            }
        };
        let turns = earlier_turns(stored, &message);
        if !turns.iter().any(|t| t.role == ChatRole::Assistant) {
            return Ok(out);
        }

        let decision = decide(node, &out, ctx, &turns, &message).await?;
        let Some(decision) = decision else {
            return Ok(out);
        };
        let search_query = match decision {
            Decision::Continue { query } => match continue_context(&turns) {
                Some((passages, answers)) => {
                    out.meta
                        .insert(META_FOLLOWUP.into(), Value::from(FOLLOWUP_CONTINUE));
                    out.meta
                        .insert(META_ACCUMULATED.into(), Value::Array(passages));
                    out.meta
                        .insert(META_EARLIER_ANSWERS.into(), Value::Array(answers));
                    return Ok(out);
                }
                // Nothing cited to work on: the documents have to answer.
                None => query,
            },
            Decision::Search { query } => query,
        };
        if let Some(query) = search_query.filter(|q| q != &message) {
            out.meta
                .insert(META_SEARCH_QUERY.into(), Value::String(query.clone()));
            out.payload = FlowValue::Text(query);
        }
        Ok(out)
    }
}

/// The model's decision, or `None` when it gave no readable one (logged).
/// Only a cancelled run fails here.
async fn decide(
    node: &FlowNode,
    envelope: &FlowEnvelope,
    ctx: &ExecutionContext,
    turns: &[Turn],
    message: &str,
) -> Result<Option<Decision>> {
    let agent = block_agent(node)?;
    let (system, examples) = match agent.as_ref().and_then(|a| a.prompt.clone()) {
        Some(prompt) => (
            prompt,
            agent
                .as_ref()
                .map(|a| a.examples.clone())
                .unwrap_or_default(),
        ),
        None => (FOLLOWUP_SYSTEM_PROMPT.to_string(), factory_examples()),
    };
    let model = agent_model(agent.as_ref(), ctx);
    let max_tokens = agent
        .as_ref()
        .and_then(|a| a.max_tokens)
        .unwrap_or(DEFAULT_MAX_TOKENS);
    let window = block_window_tokens(node, ctx, &model).await;
    let fixed_chars = system.chars().count()
        + examples
            .iter()
            .map(|e| e.user.chars().count() + e.assistant.chars().count())
            .sum::<usize>();
    let budget = input_chars(window, Some(max_tokens), fixed_chars)
        .saturating_sub(message.chars().count() + USER_TURN_FRAMING_CHARS);

    let mut messages = vec![ChatMessage::system(system)];
    for example in examples {
        messages.push(ChatMessage::user(example.user));
        messages.push(ChatMessage::assistant(example.assistant));
    }
    messages.push(ChatMessage::user(user_turn(
        &transcript(turns, budget),
        message,
    )));
    let call = ChatCall {
        model,
        // A classification: the same conversation gets the same decision.
        temperature: Some(agent.as_ref().and_then(|a| a.temperature).unwrap_or(0.0)),
        max_tokens: Some(max_tokens),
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
        format!("{}/decision", node.id),
        "decision",
        &call,
        messages,
    )
    .await;
    let response = match response {
        Ok(response) => response,
        Err(e) if ctx.cancel_token.is_cancelled() => return Err(e),
        Err(e) => {
            tracing::warn!(node = %node.id, "follow-up decision failed, searching with the message: {e:#}");
            return Ok(None);
        }
    };
    if response.finish_reason == FinishReason::Length {
        tracing::warn!(node = %node.id, "follow-up decision cut off, searching with the message");
        return Ok(None);
    }
    let decision = parse_decision(&response.content);
    if decision.is_none() {
        // Lengths only: the answer may quote the user's conversation.
        tracing::warn!(
            node = %node.id,
            chars = response.content.chars().count(),
            "follow-up decision unreadable, searching with the message"
        );
    }
    Ok(decision)
}
