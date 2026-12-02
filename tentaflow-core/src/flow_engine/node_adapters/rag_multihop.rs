// =============================================================================
// File: flow_engine/node_adapters/rag_multihop.rs
// Purpose: blocks that build the context of a RAG answer from retrieved passages:
//   * `rag_query_seed` - takes the question from the payload and keeps it in
//     `meta.rag_original_question`, so the context and the answer always refer
//     to the user's question;
//   * `rag_accumulate` - adds the passages reranked by this search
//     (`meta.rag_citations`) to `meta.rag_accumulated`, deduplicated by
//     (doc_id, chunk_index) and capped, and renders the context text;
//   * `rag_finalize` - composes the answering model's context and the answer's
//     source list.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::output::{OUTPUT_MODE_CITATIONS, OUTPUT_MODE_META};
use crate::flow_engine::node_adapters::setting_usize;
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::knowledge::{KnowledgeHandle, PROJECT_ID_KEY, PROJECT_NAME_KEY};

/// Default of the `max_passages` setting: how many accumulated passages a block
/// keeps (the best by score), so the answer context cannot grow without bound.
pub const DEFAULT_MAX_PASSAGES: usize = 20;
/// Ceiling of `max_passages`, whatever a flow asks for.
const MAX_PASSAGES_LIMIT: usize = 200;

/// Characters of passages one prompt may carry (~11k tokens): the answer model
/// also holds a system prompt, the conversation and the question inside a 32k
/// window, so an unbounded context would overflow it.
pub const DEFAULT_MAX_CONTEXT_CHARS: usize = 32_000;
const MAX_CONTEXT_CHARS_LIMIT: usize = 400_000;

/// Meta key: the user's question, stashed by `rag_query_seed`. The context and
/// the answer always refer to it.
pub const META_ORIGINAL_QUESTION: &str = "rag_original_question";

/// Writes `-` into the empty cells of table rows (`| a |  | c |`). A model
/// reading "|  | 120 000 | 17% |" under the header "| ponad | do | |" took the
/// one number for the lower bound: with nothing in a cell it cannot tell which
/// column a value stands in. Rows of other text are left as they are.
pub fn explicit_empty_cells(text: &str) -> std::borrow::Cow<'_, str> {
    // The cells of a table row, or `None` for any other line.
    fn cells(line: &str) -> Option<Vec<&str>> {
        let line = line.trim();
        (line.len() > 2 && line.starts_with('|') && line.ends_with('|'))
            .then(|| line[1..line.len() - 1].split('|').map(str::trim).collect())
    }
    let has_gap = |line: &str| cells(line).is_some_and(|row| row.iter().any(|c| c.is_empty()));
    if !text.lines().any(has_gap) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 16);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        match cells(line) {
            Some(row) => {
                out.push('|');
                for cell in row {
                    out.push(' ');
                    out.push_str(if cell.is_empty() { "-" } else { cell });
                    out.push_str(" |");
                }
            }
            None => out.push_str(line),
        }
    }
    std::borrow::Cow::Owned(out)
}
/// Meta-klucz: lista zakumulowanych pasaży (rośnie między hopami).
const META_ACCUMULATED: &str = "rag_accumulated";
/// Meta-klucz: cytaty zrerankowane W TYM hopie (ustawiane przez reranker/vector).
const META_CITATIONS: &str = "rag_citations";

/// How much retrieved context a block keeps, read from its own settings
/// (`max_passages`, `max_context_chars`). Each block has its own budget, so a
/// flow can gather a smaller context than the one the answer reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    pub max_passages: usize,
    pub max_context_chars: usize,
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self {
            max_passages: DEFAULT_MAX_PASSAGES,
            max_context_chars: DEFAULT_MAX_CONTEXT_CHARS,
        }
    }
}

impl ContextBudget {
    pub fn from_node(node: &FlowNode) -> Self {
        Self {
            max_passages: setting_usize(
                node,
                "max_passages",
                DEFAULT_MAX_PASSAGES,
                1,
                MAX_PASSAGES_LIMIT,
            ),
            max_context_chars: setting_usize(
                node,
                "max_context_chars",
                DEFAULT_MAX_CONTEXT_CHARS,
                1000,
                MAX_CONTEXT_CHARS_LIMIT,
            ),
        }
    }
}

// =============================================================================
// Czysta logika akumulacji + dedup (testowalna bez ABI/DB)
// =============================================================================

/// Klucz dedup pasaża: `(doc_id, chunk_index)` w formie znormalizowanej do
/// stringa (oba pola mogą być Null/Int/Str w cytatach z vector/reranker). A
/// passage of a search over several sources also carries its project: the
/// same document id in two projects is two passages.
fn dedup_key(passage: &Value) -> String {
    let doc = passage.get("doc_id").cloned().unwrap_or(Value::Null);
    let chunk = passage.get("chunk_index").cloned().unwrap_or(Value::Null);
    match passage_project_id(passage) {
        Some(project) => format!("{project}|{doc}|{chunk}"),
        None => format!("{doc}|{chunk}"),
    }
}

/// The project a passage came from, set only by a search over several sources.
fn passage_project_id(passage: &Value) -> Option<&str> {
    passage
        .get(PROJECT_ID_KEY)
        .and_then(|v| v.as_str())
        .filter(|id| !id.is_empty())
}

/// The name of the project a passage came from, beside `passage_project_id`.
fn passage_project(passage: &Value) -> Option<&str> {
    passage
        .get(PROJECT_NAME_KEY)
        .and_then(|v| v.as_str())
        .filter(|name| !name.is_empty())
}

/// What the file notes are keyed by: the document id, prefixed with the
/// project when the passage names one, since document ids of two projects are
/// not one namespace.
fn note_key(project_id: Option<&str>, doc: &str) -> String {
    match project_id {
        Some(project) => format!("{project}\u{1f}{doc}"),
        None => doc.to_string(),
    }
}

/// Score pasaża (malejąco = lepszy). Brak/nie-liczba → `f64::MIN`, żeby pasaże
/// bez score lądowały na końcu przy cappingu.
fn passage_score(passage: &Value) -> f64 {
    passage
        .get("score")
        .and_then(|v| v.as_f64())
        .unwrap_or(f64::MIN)
}

/// Łączy `existing` (dotychczas zakumulowane) z `incoming` (pasaże tego hopu):
/// dedup po (doc_id, chunk_index) z zachowaniem WYŻSZEGO score, sort malejąco po
/// score, cap do `max_passages`. Czysta funkcja - fundament inwariantu, że
/// finalne cytaty = wszystkie zakumulowane pasaże (dedup, top wg score).
pub fn merge_accumulated(
    existing: &[Value],
    incoming: &[Value],
    max_passages: usize,
) -> Vec<Value> {
    use std::collections::HashMap;

    // Mapa klucz→pasaż z najlepszym dotąd score (zachowuje kolejność wstawień
    // przez równoległy wektor kluczy - deterministyczny wynik przy równych score).
    let mut by_key: HashMap<String, Value> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for passage in existing.iter().chain(incoming.iter()) {
        // Pomijamy pasaże bez treści (nie da się ich pokazać / zacytować).
        if passage.get("text").and_then(|v| v.as_str()).is_none() {
            continue;
        }
        let key = dedup_key(passage);
        match by_key.get(&key) {
            Some(prev) if passage_score(prev) >= passage_score(passage) => {
                // Zachowaj poprzedni (lepszy lub równy score).
            }
            Some(_) => {
                by_key.insert(key, passage.clone());
            }
            None => {
                order.push(key.clone());
                by_key.insert(key, passage.clone());
            }
        }
    }

    let mut merged: Vec<Value> = order
        .into_iter()
        .filter_map(|k| by_key.remove(&k))
        .collect();

    // Sort malejąco po score (stabilny względem kolejności wstawień dla remisów).
    merged.sort_by(|a, b| passage_score(b).total_cmp(&passage_score(a)));
    merged.truncate(max_passages);
    merged
}

/// Wyciąga tablicę pasaży z wartości meta (None gdy brak / nie-tablica).
fn passages_from_meta(envelope: &FlowEnvelope, key: &str) -> Vec<Value> {
    envelope
        .meta
        .get(key)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// Meta key: the files section the answer model read, kept so the figure check
/// of the answer accepts a date the model took from a file's description.
pub const META_FILE_NOTES: &str = "rag_file_notes";

/// Longest description of one file in the files section.
const FILE_NOTE_CHARS: usize = 240;

/// Passages that span the whole knowledge source rather than one file
/// (`knowledge::label_overview`).
const WHOLE_SOURCE_DOCS: [&str; 1] = ["source-overview"];

/// What a passage is called in its header: its path, else its document id.
fn passage_source(p: &Value) -> String {
    p.get("path")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| match p.get("doc_id") {
            Some(Value::String(doc)) => doc.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        })
}

/// The "files" section: every file with a fragment in the context, once, with
/// what its summary says it is. A model shown only "D20212105.pdf" and
/// "D20221265.pdf" cannot tell the original act from the later amendment; the
/// date and the kind of document in one line can. A file without a summary is
/// listed bare.
fn files_section(rendered: &[Value], notes: &std::collections::HashMap<String, String>) -> String {
    let mut seen: Vec<String> = Vec::new();
    let mut section = String::new();
    for p in rendered {
        let doc = p.get("doc_id").and_then(|v| v.as_str()).unwrap_or_default();
        if WHOLE_SOURCE_DOCS.contains(&doc) {
            continue;
        }
        let file = passage_source(p);
        if file.is_empty() {
            continue;
        }
        // Two projects may hold a file of the same name; each is its own line.
        let source = match passage_project(p) {
            Some(project) => format!("{project} / {file}"),
            None => file,
        };
        if seen.contains(&source) {
            continue;
        }
        let key = note_key(passage_project_id(p), doc);
        match notes.get(&key).filter(|note| !note.is_empty()) {
            Some(note) => section.push_str(&format!("- {source} - {note}\n")),
            None => section.push_str(&format!("- {source}\n")),
        }
        seen.push(source);
    }
    if section.is_empty() {
        return section;
    }
    format!(
        "Pliki, z których pochodzą fragmenty - czym jest każdy plik (data i rodzaj dokumentu mówią, który jest późniejszy i co zmienia):\n{section}\n"
    )
}

/// Buduje tekst kontekstu dla LLM (agenta badacza / finalnej odpowiedzi) z pytania i
/// zakumulowanych pasaży. Format jawnie numerowany, żeby model mógł cytować.
/// With `file_notes` (`note_key` → one line about the file) the fragments are
/// preceded by the files section; the second value is that section.
fn build_context_text(
    question: &str,
    accumulated: &[Value],
    max_context_chars: usize,
    file_notes: Option<&std::collections::HashMap<String, String>>,
) -> (String, String) {
    const FRAGMENTS_HEADER: &str = "Kontekst (zakumulowane pasaże):\n";
    let head = format!("Pytanie: {question}\n\n");
    let mut body = String::new();
    let mut used = head.chars().count() + FRAGMENTS_HEADER.chars().count();
    let mut rendered = 0;
    for (i, p) in accumulated.iter().enumerate() {
        // Passages arrive best first, so the budget drops the weakest ones; the
        // first always stays so an oversized chunk cannot empty the context.
        if i > 0 && used >= max_context_chars {
            break;
        }
        rendered = i + 1;
        let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let source = passage_source(p);
        // 1-based and in citation order: the answer cites `[Fn]` and the UI
        // labels each source fragment with the same number. The label is the
        // only bracketed thing in the header - a model copies what it sees
        // there - and it carries a letter because a bare number is also what
        // a numbered list inside the text looks like: asked for "[n]", a model
        // cited "[6]" for item 6 of a list in a context of five fragments.
        let text = explicit_empty_cells(text);
        // A fragment of a search over several sources names its project
        // first: the answer must not take one project's fact for another's.
        let place = match passage_project(p) {
            Some(project) => format!("projekt: {project}, plik: {source}"),
            None => format!("plik: {source}"),
        };
        let fragment = format!("=== Fragment [F{}] - {place} ===\n{text}\n\n", i + 1);
        used += fragment.chars().count();
        body.push_str(&fragment);
    }
    let files = file_notes
        .map(|notes| files_section(&accumulated[..rendered], notes))
        .unwrap_or_default();
    (
        format!("{head}{files}{FRAGMENTS_HEADER}{body}"),
        files,
    )
}

// =============================================================================
// rag_query_seed - the question of the search, kept for the context and answer
// =============================================================================

pub struct RagQuerySeedNodeAdapter;

impl RagQuerySeedNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagQuerySeedNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for RagQuerySeedNodeAdapter {
    fn node_type(&self) -> &str {
        "rag_query_seed"
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Text)]
    }

    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("rag_query_seed: no input edge"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();
        let question = out
            .payload
            .as_text()
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow!("rag_query_seed: the payload carries no question text"))?;
        // A question already stashed by an earlier block stays the one the
        // answer is about.
        out.meta
            .entry(META_ORIGINAL_QUESTION.to_string())
            .or_insert_with(|| Value::String(question.clone()));
        out.payload = FlowValue::Text(question);
        Ok(out)
    }
}

// =============================================================================
// rag_accumulate - dedup + accumulation of the reranked passages, context text
// =============================================================================

pub struct RagAccumulateNodeAdapter;

impl RagAccumulateNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagAccumulateNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for RagAccumulateNodeAdapter {
    fn node_type(&self) -> &str {
        "rag_accumulate"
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
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("rag_accumulate: no input edge"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();
        let budget = ContextBudget::from_node(node);

        // The reranker rewrote `rag_citations` in its order with its scores;
        // they join what was gathered before, deduplicated and capped.
        let merged = merge_accumulated(
            &passages_from_meta(&out, META_ACCUMULATED),
            &passages_from_meta(&out, META_CITATIONS),
            budget.max_passages,
        );
        out.meta
            .insert(META_ACCUMULATED.to_string(), Value::Array(merged.clone()));

        let question = out
            .meta
            .get(META_ORIGINAL_QUESTION)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let (context, _) = build_context_text(&question, &merged, budget.max_context_chars, None);
        out.payload = FlowValue::Text(context);
        Ok(out)
    }
}

/// One line about each file the passages come from, read from the stored
/// summaries of the run's knowledge source, keyed by `note_key`. The source is
/// the one Core bound to the run, or, in a run over several sources, the
/// source of the set each passage names; without one, or without a summary,
/// or with an unreadable catalog, a file simply gets no line: the description
/// helps the answer, it is never a reason to fail it.
fn file_notes(
    ctx: &ExecutionContext,
    passages: &[Value],
) -> std::collections::HashMap<String, String> {
    let mut notes = std::collections::HashMap::new();
    // The documents of each source, a passage's project naming its source in
    // a set; `None` is the source a single-source run is bound to.
    let mut wanted: Vec<(Option<&str>, Vec<String>)> = Vec::new();
    for p in passages {
        let Some(doc) = p
            .get("doc_id")
            .and_then(|v| v.as_str())
            .filter(|doc| !WHOLE_SOURCE_DOCS.contains(doc))
        else {
            continue;
        };
        let project = passage_project_id(p);
        let at = match wanted.iter().position(|(known, _)| *known == project) {
            Some(at) => at,
            None => {
                wanted.push((project, Vec::new()));
                wanted.len() - 1
            }
        };
        if !wanted[at].1.iter().any(|known| known == doc) {
            wanted[at].1.push(doc.to_string());
        }
    }
    for (project, docs) in wanted {
        let scope = match (project, ctx.knowledge_set.as_deref()) {
            (Some(project), Some(set)) => {
                set.get(&KnowledgeHandle::Project(project.to_string()))
            }
            (None, None) => ctx.knowledge.as_deref(),
            // A passage naming a project outside the run's set, or a run over
            // a set handed a passage without one: no source to read from.
            _ => None,
        };
        let Some(scope) = scope else {
            continue;
        };
        match scope.catalog().and_then(|catalog| catalog.summaries_for(&docs)) {
            Ok(rows) => {
                for row in rows {
                    let line =
                        crate::project_studio::summary::gist_line(&row.summary, FILE_NOTE_CHARS);
                    if !line.is_empty() {
                        notes.insert(note_key(project, &row.file_id), line);
                    }
                }
            }
            Err(error) => {
                tracing::debug!("rag_finalize: file descriptions unavailable: {error:#}")
            }
        }
    }
    notes
}

// =============================================================================
// rag_finalize - the answer model's context and the answer's source list
// =============================================================================

pub struct RagFinalizeNodeAdapter;

impl RagFinalizeNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagFinalizeNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for RagFinalizeNodeAdapter {
    fn node_type(&self) -> &str {
        "rag_finalize"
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
            .ok_or_else(|| anyhow!("rag_finalize: no input edge"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();
        let budget = ContextBudget::from_node(node);

        // Fragments an agent gathered through its tools arrive as the run's
        // source list and join the accumulated ones; without a seed block in
        // front, the question is still the flow's own input.
        let accumulated = merge_accumulated(
            &passages_from_meta(&out, META_ACCUMULATED),
            &passages_from_meta(&out, META_CITATIONS),
            budget.max_passages,
        );
        let question = out
            .meta
            .get(META_ORIGINAL_QUESTION)
            .and_then(|v| v.as_str())
            .or_else(|| ctx.initial_envelope.payload.as_text())
            .unwrap_or("")
            .to_string();
        out.meta
            .entry(META_ORIGINAL_QUESTION.to_string())
            .or_insert_with(|| Value::String(question.clone()));
        let notes = file_notes(ctx, &accumulated);
        let (context, files) =
            build_context_text(&question, &accumulated, budget.max_context_chars, Some(&notes));
        if files.is_empty() {
            out.meta.remove(META_FILE_NOTES);
        } else {
            out.meta
                .insert(META_FILE_NOTES.to_string(), Value::String(files));
        }
        out.payload = FlowValue::Text(context);

        // The answer's sources are every accumulated passage; the output block
        // emits them from `rag_citations`.
        out.meta
            .insert(META_CITATIONS.to_string(), Value::Array(accumulated));

        // The chat checks the figures of the answer against these fragments
        // and replaces an answer that fails with this text; empty = no check.
        if let Some(notice) = node.config.get("unconfirmed_notice").and_then(|v| v.as_str()) {
            out.meta.insert(
                crate::project_studio::citations::UNCONFIRMED_NOTICE_META.to_string(),
                Value::String(notice.to_string()),
            );
        }

        // Terminal shape of the shared RAG shell. A caller that did not choose
        // one gets the citation block, because a blocking RAG answer stripped
        // of its citations is exactly what the shell exists to prevent. An
        // entry point that streams (project chat) stamps its own mode on the
        // initial envelope, so `entry(..).or_insert` must never overwrite it.
        out.meta
            .entry(OUTPUT_MODE_META.to_string())
            .or_insert_with(|| Value::String(OUTPUT_MODE_CITATIONS.to_string()));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_table_cell_is_written_out() {
        let table = "skala:\n| ponad | do |  |\n|  | 120 000 | 12% minus 3600 zł |\n| 120 000 |  | 10 800 zł + 32% |\nkoniec";
        assert_eq!(
            explicit_empty_cells(table),
            "skala:\n| ponad | do | - |\n| - | 120 000 | 12% minus 3600 zł |\n| 120 000 | - | 10 800 zł + 32% |\nkoniec"
        );
        let plain = "a | b\n| pełny | wiersz |";
        assert!(matches!(explicit_empty_cells(plain), std::borrow::Cow::Borrowed(_)));
    }
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::flow_engine::node_adapters::output::OUTPUT_MODE_STREAM;
    use serde_json::json;
    use std::sync::Arc;

    fn node(node_type: &str) -> FlowNode {
        FlowNode {
            id: format!("{node_type}-1"),
            node_type: node_type.into(),
            config: serde_json::Value::Null,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input(env: FlowEnvelope) -> NodeInput {
        NodeInput {
            from_node_id: "prev".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    // --- merge_accumulated (dedup + cap) -----------------------------------

    #[test]
    fn merge_dedups_by_doc_and_chunk_keeping_best_score() {
        let existing = vec![json!({"doc_id": "d1", "chunk_index": 0, "text": "a", "score": 0.2})];
        // Ten sam (d1,0) z wyższym score nadpisuje; (d1,1) to nowy pasaż.
        let incoming = vec![
            json!({"doc_id": "d1", "chunk_index": 0, "text": "a-better", "score": 0.9}),
            json!({"doc_id": "d1", "chunk_index": 1, "text": "b", "score": 0.5}),
        ];
        let merged = merge_accumulated(&existing, &incoming, DEFAULT_MAX_PASSAGES);
        assert_eq!(merged.len(), 2, "dedup po (doc_id,chunk_index)");
        // Najlepszy score pierwszy; (d1,0) zachował WYŻSZY score (0.9) i jego tekst.
        assert_eq!(merged[0]["doc_id"], "d1");
        assert_eq!(merged[0]["chunk_index"].as_i64(), Some(0));
        assert_eq!(merged[0]["score"].as_f64(), Some(0.9));
        assert_eq!(merged[0]["text"], "a-better");
        assert_eq!(merged[1]["chunk_index"].as_i64(), Some(1));
    }

    #[test]
    fn merge_keeps_existing_when_incoming_score_is_lower() {
        let existing = vec![json!({"doc_id": "d", "chunk_index": 0, "text": "good", "score": 0.8})];
        let incoming =
            vec![json!({"doc_id": "d", "chunk_index": 0, "text": "worse", "score": 0.1})];
        let merged = merge_accumulated(&existing, &incoming, DEFAULT_MAX_PASSAGES);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0]["score"].as_f64(), Some(0.8));
        assert_eq!(merged[0]["text"], "good");
    }

    #[test]
    fn merge_caps_total_at_max_accumulated() {
        let incoming: Vec<Value> = (0..(DEFAULT_MAX_PASSAGES + 10))
            .map(|i| json!({"doc_id": "d", "chunk_index": i, "text": "t", "score": i as f64}))
            .collect();
        let merged = merge_accumulated(&[], &incoming, DEFAULT_MAX_PASSAGES);
        assert_eq!(
            merged.len(),
            DEFAULT_MAX_PASSAGES,
            "cap całkowitej liczby pasaży"
        );
        // Top po score - najwyższy chunk_index (= najwyższy score) pierwszy.
        assert_eq!(
            merged[0]["chunk_index"].as_i64(),
            Some((DEFAULT_MAX_PASSAGES + 10 - 1) as i64)
        );
    }

    #[test]
    fn merge_skips_passages_without_text() {
        let incoming = vec![
            json!({"doc_id": "d", "chunk_index": 0, "score": 0.9}),
            json!({"doc_id": "d", "chunk_index": 1, "text": "ok", "score": 0.5}),
        ];
        let merged = merge_accumulated(&[], &incoming, DEFAULT_MAX_PASSAGES);
        assert_eq!(merged.len(), 1, "pasaż bez text pominięty");
        assert_eq!(merged[0]["text"], "ok");
    }


    // --- rag_query_seed -----------------------------------------------------

    #[tokio::test]
    async fn query_seed_stashes_the_question_of_the_payload() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("oryginalne pytanie".into());
        let out = RagQuerySeedNodeAdapter::new()
            .execute(&node("rag_query_seed"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.payload.as_text(), Some("oryginalne pytanie"));
        assert_eq!(
            out.meta.get(META_ORIGINAL_QUESTION).and_then(|v| v.as_str()),
            Some("oryginalne pytanie")
        );
    }

    #[tokio::test]
    async fn query_seed_keeps_a_question_stashed_before_it() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("przeformułowane".into());
        env.meta
            .insert(META_ORIGINAL_QUESTION.into(), json!("oryginalne pytanie"));
        let out = RagQuerySeedNodeAdapter::new()
            .execute(&node("rag_query_seed"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.payload.as_text(), Some("przeformułowane"));
        assert_eq!(
            out.meta.get(META_ORIGINAL_QUESTION).and_then(|v| v.as_str()),
            Some("oryginalne pytanie")
        );
    }

    // --- rag_accumulate -----------------------------------------------------

    #[tokio::test]
    async fn accumulate_grows_across_searches_via_meta() {
        let mut env = FlowEnvelope::empty();
        env.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Q"));
        env.meta.insert(
            META_CITATIONS.into(),
            json!([{"doc_id": "d1", "chunk_index": 0, "text": "pasaz1", "score": 0.7}]),
        );
        let out1 = RagAccumulateNodeAdapter::new()
            .execute(&node("rag_accumulate"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out1.meta[META_ACCUMULATED].as_array().map(Vec::len), Some(1));

        let mut env2 = out1;
        env2.meta.insert(
            META_CITATIONS.into(),
            json!([{"doc_id": "d2", "chunk_index": 0, "text": "pasaz2", "score": 0.9}]),
        );
        let out2 = RagAccumulateNodeAdapter::new()
            .execute(&node("rag_accumulate"), &[input(env2)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out2.meta[META_ACCUMULATED].as_array().map(Vec::len), Some(2));
        let ctx_text = out2.payload.as_text().unwrap();
        assert!(ctx_text.contains("Pytanie: Q"));
        assert!(ctx_text.contains("pasaz1") && ctx_text.contains("pasaz2"));
    }

    /// An envelope still carrying the keys the removed graph hop wrote (a run
    /// of an edited flow, a replayed envelope) gets the same context as one
    /// without them: the block has a single input and reads only passages.
    #[tokio::test]
    async fn accumulate_ignores_keys_of_the_removed_graph_hop() {
        let passages = json!([{"doc_id": "d1", "chunk_index": 0, "text": "pasaz", "score": 0.7}]);
        let mut plain = FlowEnvelope::empty();
        plain.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Q"));
        plain.meta.insert(META_CITATIONS.into(), passages.clone());
        let mut stale = plain.clone();
        stale.meta.insert(
            "rag_graph_round".into(),
            json!({"facts": [{"source": "a", "rel": "r", "target": "b"}], "passages": []}),
        );
        stale.meta.insert("rag_graph_facts".into(), json!("a - r → b"));
        stale.meta.insert("graph_seeds".into(), json!([{"id": "a", "weight": 1.0}]));

        let adapter = RagAccumulateNodeAdapter::new();
        assert_eq!(adapter.input_ports().len(), 1);
        let from_plain = adapter
            .execute(&node("rag_accumulate"), &[input(plain)], &stub_ctx())
            .await
            .unwrap();
        let from_stale = adapter
            .execute(&node("rag_accumulate"), &[input(stale)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(from_plain.payload.as_text(), from_stale.payload.as_text());
        assert_eq!(
            from_plain.meta[META_ACCUMULATED],
            from_stale.meta[META_ACCUMULATED]
        );
        assert!(!from_stale.payload.as_text().unwrap().contains("a - r → b"));
    }

    // --- rag_finalize -------------------------------------------------------

    #[tokio::test]
    async fn finalize_promotes_accumulated_to_citations_and_builds_context() {
        let mut env = FlowEnvelope::empty();
        env.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Q"));
        env.meta.insert(
            META_ACCUMULATED.into(),
            json!([
                {"doc_id": "d1", "chunk_index": 0, "text": "p1", "score": 0.9},
                {"doc_id": "d2", "chunk_index": 1, "text": "p2", "score": 0.5}
            ]),
        );
        // Whatever the block before it left as payload is replaced by the
        // context; keys of the removed graph hop add nothing to it.
        env.payload = FlowValue::Text("odpowiedź agenta badacza".into());
        env.meta.insert("rag_graph_facts".into(), json!("a - r → b"));
        let out = RagFinalizeNodeAdapter::new()
            .execute(&node("rag_finalize"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        // rag_citations = zakumulowane pasaże (output je wyemituje).
        let cites = out
            .meta
            .get(META_CITATIONS)
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(cites.len(), 2);
        assert_eq!(cites[0]["doc_id"], "d1");
        // Payload to kontekst dla finalnego LLM (pytanie + pasaże).
        let ctx_text = out.payload.as_text().unwrap();
        assert!(ctx_text.contains("Pytanie: Q"));
        assert!(ctx_text.contains("p1") && ctx_text.contains("p2"));
        assert!(!ctx_text.contains("a - r → b"));
        // A caller that chose no terminal shape gets the citation block - a
        // blocking RAG answer stripped of its citations is what the shell
        // exists to prevent.
        assert_eq!(
            out.meta.get(OUTPUT_MODE_META).and_then(|v| v.as_str()),
            Some(OUTPUT_MODE_CITATIONS)
        );
    }

    /// The entry point owns the terminal shape: a streaming caller (project
    /// chat) stamps it on the initial envelope and `rag_finalize` must not
    /// overwrite it, or the shell would rewrite the streamed answer into JSON.
    #[tokio::test]
    async fn finalize_keeps_the_output_mode_chosen_by_the_entry_point() {
        let mut env = FlowEnvelope::empty();
        env.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Q"));
        env.meta.insert(META_ACCUMULATED.into(), json!([]));
        env.meta
            .insert(OUTPUT_MODE_META.into(), json!(OUTPUT_MODE_STREAM));
        let out = RagFinalizeNodeAdapter::new()
            .execute(&node("rag_finalize"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            out.meta.get(OUTPUT_MODE_META).and_then(|v| v.as_str()),
            Some(OUTPUT_MODE_STREAM)
        );
    }

    // --- flow validation (R1-R10) ------------------------------------------

    /// The RAG flows must pass the full validation with the registry of every
    /// adapter: `register_engine_flows` runs the same `validate`, so a broken
    /// shape would never reach production.
    fn validate_flow_json(
        json: &str,
    ) -> Result<(), crate::flow_engine::validation::FlowValidationError> {
        let def: crate::flow_engine::types::FlowDefinition =
            serde_json::from_str(json).expect("flow JSON parses into a FlowDefinition");
        let registry = crate::flow_engine::dispatcher::build_registry_for_test();
        crate::flow_engine::validation::validate(&def, &registry)
    }

    #[test]
    fn agentic_flow_validates() {
        let json = include_str!("../../../flows/rag/agentic.flow.json");
        validate_flow_json(json).expect("agentic.flow.json must pass R1-R10");
    }

    #[test]
    fn ingest_flow_validates() {
        let json = include_str!("../../../flows/rag/ingest.flow.json");
        validate_flow_json(json).expect("ingest.flow.json must pass R1-R10");
    }

    #[test]
    fn context_header_names_the_file_when_known() {
        let passages = vec![
            json!({"doc_id": "6d30", "chunk_index": 3, "text": "t", "path": "opis.docx"}),
            json!({"doc_id": "d2", "chunk_index": 1, "text": "u"}),
        ];
        let (text, _) = build_context_text("q", &passages, DEFAULT_MAX_CONTEXT_CHARS, None);
        assert!(text.contains("=== Fragment [F1] - plik: opis.docx ===\nt\n"));
        assert!(text.contains("=== Fragment [F2] - plik: d2 ===\nu\n"));
    }

    /// Every file with a fragment in the context is named once, with its line
    /// when its summary gave one; project-wide passages and fragments the
    /// budget cut are not files of this context. The fragment labels stay the
    /// only bracketed text.
    #[test]
    fn the_files_section_says_what_each_file_of_the_context_is() {
        let mut passages = vec![
            json!({"doc_id": "source-overview", "chunk_index": 0, "text": "skrót", "path": "source overview"}),
            json!({"doc_id": "a", "chunk_index": 1, "text": "17% minus 5100", "path": "D20212105.pdf"}),
            json!({"doc_id": "b", "chunk_index": 4, "text": "12% minus 3600", "path": "D20221265.pdf"}),
            json!({"doc_id": "a", "chunk_index": 2, "text": "dalej", "path": "D20212105.pdf"}),
            json!({"doc_id": "c", "chunk_index": 0, "text": "bez streszczenia", "path": "notatka.txt"}),
        ];
        let notes: std::collections::HashMap<String, String> = [
            ("a".to_string(), "Ustawa z dnia 29 października 2021 r. o zmianie ustawy …".to_string()),
            ("b".to_string(), "Ustawa z dnia 9 czerwca 2022 r. o zmianie ustawy …".to_string()),
        ]
        .into_iter()
        .collect();
        let (text, files) = build_context_text("q", &passages, DEFAULT_MAX_CONTEXT_CHARS, Some(&notes));
        assert!(files.contains("- D20212105.pdf - Ustawa z dnia 29 października 2021 r."), "{files}");
        assert!(files.contains("- D20221265.pdf - Ustawa z dnia 9 czerwca 2022 r."), "{files}");
        assert!(files.contains("- notatka.txt\n"), "{files}");
        assert_eq!(files.matches("D20212105.pdf").count(), 1);
        assert!(!files.contains("source overview"));
        assert!(!files.contains('['));
        assert!(text.starts_with(&format!("Pytanie: q\n\n{files}Kontekst")));
        assert!(text.find(&files).unwrap() < text.find("=== Fragment [F1]").unwrap());

        // A fragment the budget left out names no file.
        passages.push(json!({"doc_id": "z", "chunk_index": 0, "text": "y".repeat(40_000), "path": "late.pdf"}));
        passages.push(json!({"doc_id": "q", "chunk_index": 0, "text": "never", "path": "cut.pdf"}));
        let (_, files) = build_context_text("q", &passages, DEFAULT_MAX_CONTEXT_CHARS, Some(&notes));
        assert!(files.contains("late.pdf"));
        assert!(!files.contains("cut.pdf"));

        // Without notes the context is the fragments alone.
        let (text, files) = build_context_text("q", &passages[..2], DEFAULT_MAX_CONTEXT_CHARS, None);
        assert!(files.is_empty());
        assert!(text.starts_with("Pytanie: q\n\nKontekst"));
    }

    /// Without a knowledge source no summary can be read: the files are still
    /// listed, bare, and the section is kept for the figure check.
    #[tokio::test]
    async fn finalize_lists_the_files_without_a_source_and_keeps_the_section() {
        let mut env = FlowEnvelope::empty();
        env.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Q"));
        env.meta.insert(
            META_ACCUMULATED.into(),
            json!([{"doc_id": "d1", "chunk_index": 0, "text": "p1", "path": "a.pdf", "score": 0.9}]),
        );
        let out = RagFinalizeNodeAdapter::new()
            .execute(&node("rag_finalize"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        let files = out.meta[META_FILE_NOTES].as_str().unwrap();
        assert!(files.ends_with("- a.pdf\n\n"), "{files}");
        assert!(out.payload.as_text().unwrap().contains(files));
    }

    /// With a knowledge source bound to the run, each file gets the opening
    /// of its stored summary, read through the source's catalog; a file
    /// without a summary stays bare.
    #[tokio::test]
    async fn finalize_describes_the_files_from_the_bound_sources_summaries() {
        use crate::project_studio::{project_db, repository, summary};
        let root = tempfile::tempdir().expect("tempdir");
        let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
        let project_id = format!("fin-{}", uuid::Uuid::new_v4());
        let dir = root.path().join(&project_id);
        std::fs::create_dir_all(&dir).expect("project dir");
        repository::create_project(
            &project_id, "org-1", "Podatki", "", "custom", r#"["knowledge"]"#, "owner",
            &dir.to_string_lossy(), "", None, false, false, false, &[],
        )
        .expect("project");
        let pool = project_db::open(&project_id).expect("project db");
        summary::store_summary(
            &pool,
            "d1",
            "src-1",
            "a.pdf",
            "sha-a",
            &Ok(summary::Summary {
                text: "Ustawa z dnia 9 czerwca 2022 r. o zmianie ustawy. Dalsza treść.".into(),
                tokens: 20,
                source_chars: 400,
                coverage_pct: 100,
            }),
        )
        .expect("summary");

        let mut ctx = stub_ctx();
        ctx.knowledge = Some(Arc::new(
            crate::services::knowledge::KnowledgeScope::for_project("org-1", &project_id, "owner")
                .expect("the owner reads the project"),
        ));
        let mut env = FlowEnvelope::empty();
        env.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Q"));
        env.meta.insert(
            META_ACCUMULATED.into(),
            json!([
                {"doc_id": "d1", "chunk_index": 0, "text": "p1", "path": "a.pdf", "score": 0.9},
                {"doc_id": "d2", "chunk_index": 0, "text": "p2", "path": "b.pdf", "score": 0.5}
            ]),
        );
        let out = RagFinalizeNodeAdapter::new()
            .execute(&node("rag_finalize"), &[input(env)], &ctx)
            .await
            .unwrap();
        let files = out.meta[META_FILE_NOTES].as_str().unwrap();
        assert!(
            files.contains("- a.pdf - Ustawa z dnia 9 czerwca 2022 r. o zmianie ustawy.\n"),
            "{files}"
        );
        assert!(files.contains("- b.pdf\n"), "{files}");
        std::mem::forget(root);
    }

    /// Fragments of a run over several projects: one document id in two
    /// projects is two passages, each header names its project before the
    /// file, the label stays the header's only bracketed text, and the files
    /// section lists each project's file on its own line with its own note.
    #[test]
    fn fragments_of_several_projects_stay_apart_and_name_their_project() {
        let incoming = vec![
            json!({"doc_id": "d1", "chunk_index": 0, "text": "alfa", "path": "umowa.pdf",
                   "project_id": "pa", "project": "Alfa", "score": 0.9}),
            json!({"doc_id": "d1", "chunk_index": 0, "text": "beta", "path": "umowa.pdf",
                   "project_id": "pb", "project": "Beta", "score": 0.8}),
        ];
        let merged = merge_accumulated(&[], &incoming, DEFAULT_MAX_PASSAGES);
        assert_eq!(merged.len(), 2);
        let notes: std::collections::HashMap<String, String> = [
            (note_key(Some("pa"), "d1"), "Umowa Alfy z 2021 r.".to_string()),
            (note_key(Some("pb"), "d1"), "Umowa Bety z 2023 r.".to_string()),
        ]
        .into_iter()
        .collect();
        let (text, files) =
            build_context_text("q", &merged, DEFAULT_MAX_CONTEXT_CHARS, Some(&notes));
        assert!(text.contains("=== Fragment [F1] - projekt: Alfa, plik: umowa.pdf ===\nalfa\n"));
        assert!(text.contains("=== Fragment [F2] - projekt: Beta, plik: umowa.pdf ===\nbeta\n"));
        assert!(files.contains("- Alfa / umowa.pdf - Umowa Alfy z 2021 r.\n"), "{files}");
        assert!(files.contains("- Beta / umowa.pdf - Umowa Bety z 2023 r.\n"), "{files}");
        for line in text.lines().filter(|l| l.starts_with("=== Fragment")) {
            assert_eq!(line.matches('[').count(), 1, "{line}");
        }
    }

    #[test]
    fn context_text_stops_at_the_character_budget() {
        let passages: Vec<Value> = (0..40)
            .map(|i| serde_json::json!({"doc_id": format!("d{i}"), "chunk_index": 0, "text": "x".repeat(2000)}))
            .collect();
        let (text, _) = build_context_text("q", &passages, DEFAULT_MAX_CONTEXT_CHARS, None);
        assert!(text.chars().count() < DEFAULT_MAX_CONTEXT_CHARS + 2200);
        assert!(text.contains("plik: d0 ==="));
        assert!(!text.contains("plik: d39 ==="));
    }
}
