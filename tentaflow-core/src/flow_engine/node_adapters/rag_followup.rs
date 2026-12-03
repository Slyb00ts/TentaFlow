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
        let stored = match ctx.history.conversation(&session, MAX_READ_MESSAGES).await {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatchers::ConversationHistoryStore;
    use crate::flow_engine::node_adapter::test_support::{stub_ctx, WindowLlm};
    use crate::flow_engine::node_adapters::rag_multihop::{
        RagFinalizeNodeAdapter, META_ORIGINAL_QUESTION,
    };
    use serde_json::json;
    use std::sync::Arc;

    struct FakeConversation(Vec<StoredMessage>);

    #[async_trait]
    impl ConversationHistoryStore for FakeConversation {
        async fn recent(&self, _: &str, _: u32) -> Result<Vec<ChatMessage>> {
            panic!("the router reads the whole conversation");
        }
        async fn count(&self, _: &str) -> Result<u64> {
            panic!("the router reads the whole conversation");
        }
        async fn conversation(&self, _: &str, _: u32) -> Result<Vec<StoredMessage>> {
            Ok(self.0.clone())
        }
        async fn append(&self, _: &str, _: ChatMessage) -> Result<()> {
            panic!("the router writes nothing");
        }
        async fn append_batch(&self, _: &str, _: &[ChatMessage]) -> Result<()> {
            panic!("the router writes nothing");
        }
    }

    fn stored(seq: i64, message: ChatMessage, citations: Option<Value>) -> StoredMessage {
        StoredMessage {
            seq,
            message,
            citations,
        }
    }

    fn passage(doc: &str, chunk: i64, text: &str, n: u64) -> Value {
        json!({"doc_id": doc, "chunk_index": chunk, "text": text,
               "path": format!("{doc}.pdf"), "score": 0.5, "n": n})
    }

    /// Two answered questions, each citing its own fragment and one shared,
    /// then the new message the chat stored before the run.
    fn two_turns(message: &str) -> Vec<StoredMessage> {
        vec![
            stored(
                1,
                ChatMessage::user("Jaka jest stawka w pierwszym progu?"),
                None,
            ),
            stored(
                2,
                ChatMessage::assistant("Stawka wynosi 12% [1], kwota wolna 30 000 zł [2]."),
                Some(json!([
                    passage("ustawa", 3, "stawka 12%", 1),
                    passage("ustawa", 4, "kwota wolna 30 000 zł", 2)
                ])),
            ),
            stored(3, ChatMessage::user("A w drugim progu?"), None),
            stored(
                4,
                ChatMessage::assistant("W drugim progu 32% [1], ponad 120 000 zł [2]."),
                Some(json!([
                    passage("ustawa", 5, "32% nadwyżki ponad 120 000 zł", 1),
                    passage("ustawa", 4, "kwota wolna 30 000 zł", 2)
                ])),
            ),
            stored(5, ChatMessage::user(message), None),
        ]
    }

    fn node(config: Value) -> FlowNode {
        FlowNode {
            id: "followup".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input(message: &str) -> NodeInput {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text(message.into());
        env.meta
            .insert(META_ORIGINAL_QUESTION.into(), Value::String(message.into()));
        NodeInput {
            from_node_id: "seed".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    fn ctx_with(history: Vec<StoredMessage>, llm: Arc<WindowLlm>) -> ExecutionContext {
        let mut ctx = stub_ctx();
        ctx.session_id = Some("chat-1".into());
        ctx.history = Arc::new(FakeConversation(history));
        ctx.llm = llm;
        ctx
    }

    async fn route(message: &str, ctx: &ExecutionContext) -> FlowEnvelope {
        RagFollowupNodeAdapter::new()
            .execute(&node(json!({})), &[input(message)], ctx)
            .await
            .expect("the router never fails a turn")
    }

    #[test]
    fn a_decision_is_read_from_the_first_json_object_of_the_answer() {
        assert_eq!(
            parse_decision(r#"{"decision": "continue", "query": "Stawki w tabeli"}"#),
            Some(Decision::Continue {
                query: Some("Stawki w tabeli".into())
            })
        );
        assert_eq!(
            parse_decision(
                "```json\n{\"decision\": \"SEARCH\", \"query\": \" Termin w aneksie \"}\n```"
            ),
            Some(Decision::Search {
                query: Some("Termin w aneksie".into())
            })
        );
        assert_eq!(
            parse_decision(r#"{"decision": "search", "query": ""}"#),
            Some(Decision::Search { query: None })
        );
        assert_eq!(parse_decision(r#"{"decision": "answer"}"#), None);
        assert_eq!(parse_decision("continue"), None);
        assert_eq!(parse_decision("{\"decision\": \"continue\""), None);
    }

    #[tokio::test]
    async fn a_run_without_earlier_turns_searches_with_the_message_and_calls_no_model() {
        let llm = WindowLlm::new(Some(32_768), "{}");
        let mut ctx = ctx_with(two_turns("Jaka jest stawka?"), llm.clone());
        ctx.session_id = None;
        let out = route("Jaka jest stawka?", &ctx).await;
        assert_eq!(out.meta[META_FOLLOWUP], json!(FOLLOWUP_SEARCH));
        assert_eq!(out.payload.as_text(), Some("Jaka jest stawka?"));
        assert!(!out.meta.contains_key(META_SEARCH_QUERY));
        assert_eq!(llm.calls(), 0);

        // The first message of a chat is stored before the run: no earlier
        // answer, no call.
        let ctx = ctx_with(
            vec![stored(1, ChatMessage::user("Jaka jest stawka?"), None)],
            llm.clone(),
        );
        let out = route("Jaka jest stawka?", &ctx).await;
        assert_eq!(out.meta[META_FOLLOWUP], json!(FOLLOWUP_SEARCH));
        assert_eq!(llm.calls(), 0);

        // A question asked of several sources at once (an agent's) is
        // self-contained.
        let mut ctx = ctx_with(two_turns("A w tym drugim?"), llm.clone());
        let scopes = ["p1", "p2"]
            .iter()
            .map(|id| {
                crate::services::knowledge::KnowledgeScope::for_test(
                    id,
                    "org",
                    std::path::Path::new("/tmp/set"),
                    crate::services::knowledge::KnowledgeAccess::Read,
                    None,
                )
            })
            .collect();
        ctx.knowledge_set = Some(Arc::new(
            crate::services::knowledge::KnowledgeSet::from_scopes(scopes).expect("set"),
        ));
        let out = route("A w tym drugim?", &ctx).await;
        assert_eq!(out.meta[META_FOLLOWUP], json!(FOLLOWUP_SEARCH));
        assert_eq!(llm.calls(), 0);
    }

    #[tokio::test]
    async fn a_follow_up_on_the_conversation_answers_from_the_fragments_of_every_earlier_answer() {
        let llm = WindowLlm::new(
            Some(32_768),
            r#"{"decision": "continue", "query": "Stawki w tabeli"}"#,
        );
        let ctx = ctx_with(two_turns("Zrób z tego tabelę."), llm.clone());
        let out = route("Zrób z tego tabelę.", &ctx).await;
        assert_eq!(llm.calls(), 1);
        assert_eq!(out.meta[META_FOLLOWUP], json!(FOLLOWUP_CONTINUE));
        // The question stays the user's own words; nothing is searched.
        assert_eq!(out.payload.as_text(), Some("Zrób z tego tabelę."));
        assert!(!out.meta.contains_key(META_SEARCH_QUERY));

        // Fragments of BOTH answers, newest answer first, the shared one once.
        let passages = out.meta[META_ACCUMULATED].as_array().unwrap();
        let texts: Vec<&str> = passages
            .iter()
            .map(|p| p["text"].as_str().unwrap())
            .collect();
        assert_eq!(
            texts,
            [
                "32% nadwyżki ponad 120 000 zł",
                "kwota wolna 30 000 zł",
                "stawka 12%"
            ]
        );
        assert!(passages.iter().all(|p| p.get("n").is_none()));
        let answers = out.meta[META_EARLIER_ANSWERS].as_array().unwrap();
        assert_eq!(answers.len(), 2);
        assert!(answers[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("Stawka wynosi 12%"));

        // `rag_finalize` renders it: the earlier answers with their footnotes
        // pointing at this context's fragments, every fragment a source.
        let fin = FlowNode {
            id: "finalize".into(),
            node_type: "rag_finalize".into(),
            config: json!({}),
            position: None,
            label: None,
            region: None,
        };
        let finalized = RagFinalizeNodeAdapter::new()
            .execute(
                &fin,
                &[NodeInput {
                    from_node_id: "followup_gate".into(),
                    from_port: "true".into(),
                    envelope: Arc::new(out),
                }],
                &ctx,
            )
            .await
            .unwrap();
        let context = finalized.payload.as_text().unwrap();
        assert!(
            context.contains("Wcześniejsze odpowiedzi w tej rozmowie"),
            "{context}"
        );
        assert!(
            context.ends_with("\n\nPytanie: Zrób z tego tabelę.\n"),
            "{context}"
        );
        assert!(
            context.contains("Stawka wynosi 12% [F3], kwota wolna 30 000 zł [F2]."),
            "{context}"
        );
        assert!(
            context.contains("W drugim progu 32% [F1], ponad 120 000 zł [F2]."),
            "{context}"
        );
        assert!(
            context.contains("=== Fragment [F1] - plik: ustawa.pdf ===\n32% nadwyżki"),
            "{context}"
        );
        assert_eq!(finalized.meta["rag_citations"].as_array().unwrap().len(), 3);

        // The reworked answer keeps its footnotes to the fragments it was given.
        let settled = crate::project_studio::citations::finish_answer(
            "| Próg | Stawka |\n| pierwszy | 12% [F3] |\n| drugi | 32% ponad 120 000 zł [F1] |",
            &finalized.meta,
        );
        assert_eq!(settled.citations.unwrap().as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_follow_up_needing_documents_searches_with_the_completed_question() {
        let llm = WindowLlm::new(
            Some(32_768),
            r#"{"decision": "search", "query": "Stawka podatku w drugim progu skali"}"#,
        );
        let ctx = ctx_with(two_turns("A jak to wygląda w tym drugim?"), llm.clone());
        let out = route("A jak to wygląda w tym drugim?", &ctx).await;
        assert_eq!(out.meta[META_FOLLOWUP], json!(FOLLOWUP_SEARCH));
        // Embeddings, words, TentaGraf and the reranker read the payload.
        assert_eq!(
            out.payload.as_text(),
            Some("Stawka podatku w drugim progu skali")
        );
        assert_eq!(
            out.meta[META_SEARCH_QUERY],
            json!("Stawka podatku w drugim progu skali")
        );
        // The answer and its citations still refer to the user's message.
        assert_eq!(
            out.meta[META_ORIGINAL_QUESTION],
            json!("A jak to wygląda w tym drugim?")
        );
        assert!(!out.meta.contains_key(META_ACCUMULATED));

        // The model read the whole conversation, the new message apart.
        let requests = llm.requests.lock().unwrap();
        let user = requests[0].messages.last().unwrap().text_or_default();
        assert!(
            user.contains("Użytkownik: Jaka jest stawka w pierwszym progu?"),
            "{user}"
        );
        assert!(user.contains("Asystent: W drugim progu 32%"), "{user}");
        assert!(
            user.ends_with("Nowa wiadomość użytkownika:\nA jak to wygląda w tym drugim?"),
            "{user}"
        );
        assert_eq!(user.matches("w tym drugim?").count(), 1, "{user}");
        // The system prompt and the two factory examples come first.
        assert_eq!(requests[0].messages.len(), 6);
        assert_eq!(requests[0].temperature, Some(0.0));
    }

    #[tokio::test]
    async fn continue_without_cited_fragments_searches_and_an_unreadable_answer_keeps_the_message()
    {
        let history = vec![
            stored(1, ChatMessage::user("Cześć"), None),
            stored(2, ChatMessage::assistant("Nie wiem."), None),
            stored(3, ChatMessage::user("Skróć to."), None),
        ];
        let llm = WindowLlm::new(
            Some(32_768),
            r#"{"decision": "continue", "query": "Stawka w drugim progu"}"#,
        );
        let out = route("Skróć to.", &ctx_with(history.clone(), llm)).await;
        assert_eq!(out.meta[META_FOLLOWUP], json!(FOLLOWUP_SEARCH));
        assert_eq!(out.payload.as_text(), Some("Stawka w drugim progu"));

        let llm = WindowLlm::new(Some(32_768), "Myślę, że chodzi o tabelę.");
        let out = route("Skróć to.", &ctx_with(history, llm.clone())).await;
        assert_eq!(llm.calls(), 1);
        assert_eq!(out.meta[META_FOLLOWUP], json!(FOLLOWUP_SEARCH));
        assert_eq!(out.payload.as_text(), Some("Skróć to."));
        assert!(!out.meta.contains_key(META_SEARCH_QUERY));
    }

    /// A long conversation: 40 answered turns after an opening question.
    fn long_conversation() -> Vec<StoredMessage> {
        let mut history = vec![stored(
            1,
            ChatMessage::user(format!("Pierwsze pytanie {}", "o".repeat(900))),
            None,
        )];
        for i in 0..40 {
            let seq = 2 + i * 2;
            history.push(stored(
                seq,
                ChatMessage::assistant(format!("Odpowiedź {i} {}", "a".repeat(1500))),
                None,
            ));
            history.push(stored(
                seq + 1,
                ChatMessage::user(format!("Pytanie {i}")),
                None,
            ));
        }
        history.push(stored(100, ChatMessage::user("Podsumuj mi całość."), None));
        history
    }

    async fn conversation_read(window: Option<u32>, config: Value) -> String {
        let llm = WindowLlm::new(window, r#"{"decision": "search"}"#);
        let ctx = ctx_with(long_conversation(), llm.clone());
        RagFollowupNodeAdapter::new()
            .execute(&node(config), &[input("Podsumuj mi całość.")], &ctx)
            .await
            .unwrap();
        let requests = llm.requests.lock().unwrap();
        requests[0].messages.last().unwrap().text_or_default()
    }

    #[tokio::test]
    async fn the_conversation_the_model_reads_follows_its_window() {
        let small = conversation_read(Some(8192), json!({})).await;
        let large = conversation_read(Some(131_072), json!({})).await;
        assert!(small.chars().count() < 24_000, "{}", small.chars().count());
        assert!(
            large.contains("Odpowiedź 0 a"),
            "the large window holds every turn"
        );
        assert!(!large.contains("[...]"));
        assert!(!small.contains("Odpowiedź 0 a"), "the small window cannot");
        for read in [&small, &large] {
            assert!(
                read.contains("Pierwsze pytanie"),
                "the opening question stays"
            );
            assert!(read.contains("Pytanie 39"), "the newest turn is whole");
        }
        assert!(small.contains("(… pominięto część rozmowy …)"));

        // A window the flow sets wins over the one the model reports, larger
        // or smaller.
        let set_large = conversation_read(Some(8192), json!({"context_tokens": 131_072})).await;
        assert_eq!(set_large, large);
        let set_small = conversation_read(Some(131_072), json!({"context_tokens": 8192})).await;
        assert_eq!(set_small, small);
    }

    #[test]
    fn the_transcript_shortens_the_first_question_instead_of_dropping_it() {
        let turns: Vec<Turn> = [
            (1, ChatRole::User, "q".repeat(2000)),
            (2, ChatRole::Assistant, "a".repeat(2000)),
            (3, ChatRole::User, "ostatnie".to_string()),
        ]
        .into_iter()
        .map(|(seq, role, text)| Turn {
            seq,
            role,
            text,
            citations: None,
        })
        .collect();
        let read = transcript(&turns, 1000);
        assert!(read.starts_with("Użytkownik: qqq"), "{read}");
        assert!(read.contains("[...]"));
        assert!(read.ends_with("Użytkownik: ostatnie"), "{read}");
        assert!(read.chars().count() <= 1100, "{}", read.chars().count());
    }
}
