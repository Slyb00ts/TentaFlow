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
//     source list; after a follow-up router (`rag_followup`) it also shows the
//     earlier answers of the conversation, their footnotes pointing at this
//     context's fragments.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::output::{OUTPUT_MODE_CITATIONS, OUTPUT_MODE_META};
use crate::flow_engine::node_adapters::{explicit_limit, setting_usize, shared_window_chars};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::knowledge::{KnowledgeHandle, PROJECT_ID_KEY, PROJECT_NAME_KEY};

/// Default of the `max_passages` setting: how many accumulated passages a block
/// keeps (the best by score), so the answer context cannot grow without bound.
pub const DEFAULT_MAX_PASSAGES: usize = 20;
/// Ceiling of `max_passages`, whatever a flow asks for.
const MAX_PASSAGES_LIMIT: usize = 200;

/// Characters of passages a block without a window share carries. A block
/// with `window_share` sizes its context from the window of the model that
/// answers instead (`ContextBudget::scaled`).
pub const DEFAULT_MAX_CONTEXT_CHARS: usize = 32_000;
const MAX_CONTEXT_CHARS_LIMIT: usize = 400_000;
/// Smallest context a block builds, whatever its window says: one fragment.
const MIN_CONTEXT_CHARS: usize = 1000;

/// Head kept of a text shortened to fit a budget.
const SHORTENED_CHARS: usize = 400;

/// Meta key: the user's question, stashed by `rag_query_seed`. The context and
/// the answer always refer to it.
pub const META_ORIGINAL_QUESTION: &str = "rag_original_question";

/// Meta key: the self-contained question the search runs with when the user's
/// message only made sense with the conversation (`rag_followup`). Absent =
/// the search runs with the original question.
pub const META_SEARCH_QUERY: &str = "rag_search_query";

/// Meta key: the earlier answers of the conversation a follow-up works on, as
/// `[{"text": …, "cites": {"<n>": "<passage key>"}}]` oldest first. `cites`
/// maps each footnote number the stored answer uses to the passage it named,
/// so the context can renumber the footnotes to its own fragment labels.
pub const META_EARLIER_ANSWERS: &str = "rag_earlier_answers";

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
pub(crate) const META_ACCUMULATED: &str = "rag_accumulated";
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
    /// The block's budget as a share of the window of the model its output
    /// feeds (`window_share`, `window_agent_id`, `context_tokens`); without a
    /// share, its fixed limits. With a share, `max_context_chars` and
    /// `max_passages` count only when the flow sets them, as upper bounds.
    pub async fn scaled(node: &FlowNode, ctx: &ExecutionContext) -> Result<Self> {
        let Some(chars) = shared_window_chars(node, ctx).await? else {
            return Ok(Self::from_node(node));
        };
        Ok(Self {
            max_passages: explicit_limit(node, "max_passages")
                .map_or(MAX_PASSAGES_LIMIT, |n| n.min(MAX_PASSAGES_LIMIT)),
            max_context_chars: explicit_limit(node, "max_context_chars")
                .map_or(chars, |limit| limit.min(chars))
                .max(MIN_CONTEXT_CHARS),
        })
    }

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
                MIN_CONTEXT_CHARS,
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
pub(crate) fn dedup_key(passage: &Value) -> String {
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

/// Whether a passage holds a slot the reranker reserved for the TentaGraf.
fn graph_reserved(passage: &Value) -> bool {
    passage
        .get(super::reranker::PASSAGE_GRAPH_RESERVED)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Łączy `existing` (dotychczas zakumulowane) z `incoming` (pasaże tego hopu):
/// dedup po (doc_id, chunk_index) z zachowaniem WYŻSZEGO score, sort malejąco po
/// score, cap do `max_passages`. Czysta funkcja - fundament inwariantu, że
/// finalne cytaty = wszystkie zakumulowane pasaże (dedup, top wg score).
/// A passage holding a reserved TentaGraf slot carries its real, low reranker
/// score; the cap keeps it anyway (the slot is reserved, not earned), taking
/// the place of the weakest other passage.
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
        match by_key.get_mut(&key) {
            Some(prev) if passage_score(prev) >= passage_score(passage) => {
                // Zachowaj poprzedni (lepszy lub równy score).
                if graph_reserved(passage) {
                    prev[super::reranker::PASSAGE_GRAPH_RESERVED] = Value::Bool(true);
                }
            }
            Some(prev) => {
                let reserved = graph_reserved(prev);
                *prev = passage.clone();
                if reserved {
                    prev[super::reranker::PASSAGE_GRAPH_RESERVED] = Value::Bool(true);
                }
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
    with_subquery_quota(merged, max_passages)
}

/// Caps passages sorted best first at `max_passages`, a passage holding a
/// reserved TentaGraf slot kept before the weakest others.
fn cap_by_score(mut passages: Vec<Value>, max_passages: usize) -> Vec<Value> {
    if passages.len() > max_passages {
        let reserved = passages.iter().filter(|p| graph_reserved(p)).count().min(max_passages);
        let mut others_left = max_passages - reserved;
        let mut reserved_left = reserved;
        passages.retain(|p| {
            let left = if graph_reserved(p) { &mut reserved_left } else { &mut others_left };
            let keep = *left > 0;
            *left = left.saturating_sub(1);
            keep
        });
    }
    passages
}

/// The sub-query that found a passage, in a search split into several.
fn passage_subquery(passage: &Value) -> Option<u64> {
    passage
        .get(super::rag_subqueries::PASSAGE_SUBQUERY)
        .and_then(|v| v.as_u64())
}

/// Caps passages sorted best first so that no sub-query of a split search
/// pushes out another: reranker scores of different sub-queries do not
/// measure one thing, and the part of a question with weaker matches is still
/// a part to answer. Each sub-query keeps its best `max_passages / n` passages
/// (at least one), placed first and interleaved by their rank within the
/// sub-query, so a context cut short by its character budget still holds the
/// best of every part; the rest follow by score. Passages of one sub-query or
/// none are only capped by score.
fn with_subquery_quota(passages: Vec<Value>, max_passages: usize) -> Vec<Value> {
    let mut groups: Vec<u64> = Vec::new();
    for group in passages.iter().filter_map(passage_subquery) {
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    if groups.len() < 2 {
        return cap_by_score(passages, max_passages);
    }
    let quota = (max_passages / groups.len()).max(1);
    let mut taken: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    let mut guaranteed: Vec<(usize, Value)> = Vec::new();
    let mut rest: Vec<Value> = Vec::new();
    for passage in passages {
        match passage_subquery(&passage) {
            Some(group) => {
                let rank = taken.entry(group).or_default();
                if *rank < quota {
                    guaranteed.push((*rank, passage));
                } else {
                    rest.push(passage);
                }
                *rank += 1;
            }
            None => rest.push(passage),
        }
    }
    // A stable sort keeps the score order among passages of the same rank.
    guaranteed.sort_by_key(|(rank, _)| *rank);
    guaranteed.truncate(max_passages);
    let room = max_passages - guaranteed.len();
    guaranteed
        .into_iter()
        .map(|(_, passage)| passage)
        .chain(cap_by_score(rest, room))
        .collect()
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

/// The head of `text`, `chars` long, marked as cut; the text itself when it
/// is not longer.
pub(crate) fn shortened(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_string();
    }
    let head: String = text.chars().take(chars).collect();
    format!("{head} [...]")
}

/// Fits texts (oldest first) into `budget` characters: the newest stay whole
/// while they fit, every older one is cut to its head, and one whose head no
/// longer fits is left out (`None`). Once one text had to be cut, no older one
/// is whole again. With `keep_first` the first text is never left out: its
/// head is reserved before the rest is placed - the question a conversation
/// started from says what the rest of it is about.
pub(crate) fn fit_newest_whole(
    texts: &[&str],
    budget: usize,
    keep_first: bool,
) -> Vec<Option<String>> {
    let mut fitted: Vec<Option<String>> = vec![None; texts.len()];
    if texts.is_empty() {
        return fitted;
    }
    let first_len = texts[0].chars().count();
    let reserved = if keep_first {
        first_len.min(SHORTENED_CHARS)
    } else {
        0
    };
    let mut left = budget.saturating_sub(reserved);
    let start = usize::from(keep_first);
    let mut cutting = false;
    for i in (start..texts.len()).rev() {
        let len = texts[i].chars().count();
        if !cutting && len <= left {
            fitted[i] = Some(texts[i].to_string());
            left -= len;
            continue;
        }
        cutting = true;
        let head = shortened(texts[i], SHORTENED_CHARS);
        let head_len = head.chars().count();
        if head_len <= left {
            left -= head_len;
            fitted[i] = Some(head);
        }
    }
    if keep_first {
        let room = left + reserved;
        fitted[0] = Some(if first_len <= room && !cutting {
            texts[0].to_string()
        } else {
            shortened(texts[0], room.max(reserved).min(first_len))
        });
    }
    fitted
}

/// What a context carries besides the question and its fragments.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ContextExtras<'a> {
    /// The question the search ran with, when it is not the user's own words.
    pub search_query: Option<&'a str>,
    /// Earlier answers of the conversation ([`META_EARLIER_ANSWERS`]).
    pub earlier_answers: &'a [Value],
}

/// Buduje tekst kontekstu dla LLM (agenta badacza / finalnej odpowiedzi) z pytania i
/// zakumulowanych pasaży. Format jawnie numerowany, żeby model mógł cytować.
/// With `file_notes` (`note_key` → one line about the file) the fragments are
/// preceded by the files section; the second value is that section and
/// the third how many of `accumulated` the budget let in.
///
/// The question comes LAST, after everything it is to be answered from: a
/// model with a short sliding attention window and few global layers (Gemma)
/// reads a question placed before thousands of characters of fragments much
/// worse than one that closes the turn.
fn build_context_text(
    question: &str,
    accumulated: &[Value],
    max_context_chars: usize,
    file_notes: Option<&std::collections::HashMap<String, String>>,
    extras: ContextExtras<'_>,
) -> (String, String, usize) {
    const FRAGMENTS_HEADER: &str = "Kontekst (zakumulowane pasaże):\n";
    let mut tail = format!("Pytanie: {question}\n");
    if let Some(query) = extras.search_query.filter(|q| q.trim() != question.trim()) {
        tail.push_str(&format!("Pytanie uzupełnione z rozmowy: {query}\n"));
    }
    let mut body = String::new();
    let mut used = tail.chars().count() + FRAGMENTS_HEADER.chars().count();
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
    let answers = earlier_answers_section(extras.earlier_answers, &accumulated[..rendered]);
    // Every fragment ends with a blank line; without one the question still
    // stands apart from the header.
    if body.is_empty() {
        body.push('\n');
    }
    (
        format!("{files}{answers}{FRAGMENTS_HEADER}{body}{tail}"),
        files,
        rendered,
    )
}

/// The earlier answers a follow-up works on, oldest first, with every footnote
/// renumbered to the label its fragment has in this context. A footnote whose
/// fragment is not in the context is removed: the answer may copy the
/// footnotes it reads, so each one must point at a fragment it was given.
fn earlier_answers_section(answers: &[Value], rendered: &[Value]) -> String {
    if answers.is_empty() {
        return String::new();
    }
    let labels: std::collections::HashMap<String, usize> = rendered
        .iter()
        .enumerate()
        .map(|(i, p)| (dedup_key(p), i + 1))
        .collect();
    let mut section = String::from(
        "Wcześniejsze odpowiedzi w tej rozmowie, od najstarszej (przypisy [F…] wskazują fragmenty poniżej):\n",
    );
    for (i, answer) in answers.iter().enumerate() {
        let text = answer.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let cites = answer.get("cites").and_then(|v| v.as_object());
        let relabeled = relabel_footnotes(text, |n| {
            cites
                .and_then(|c| c.get(&n.to_string()))
                .and_then(|key| key.as_str())
                .and_then(|key| labels.get(key).copied())
        });
        section.push_str(&format!("--- Odpowiedź {} ---\n{relabeled}\n\n", i + 1));
    }
    section
}

/// `text` with every footnote `[n]` / `[n, m]` rewritten to `[Fa][Fb]` by
/// `label`; numbers it gives no label are dropped, and a footnote left with
/// none disappears with the space before it. Brackets holding anything but
/// numbers, and markdown links, are the text's own.
pub(crate) fn relabel_footnotes(text: &str, label: impl Fn(usize) -> Option<usize>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '[' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let close = chars[i + 1..]
            .iter()
            .position(|c| !(c.is_ascii_digit() || *c == ',' || *c == ' '))
            .map(|p| i + 1 + p)
            .filter(|&c| chars[c] == ']' && chars.get(c + 1) != Some(&'('));
        let numbers: Option<Vec<usize>> = close.and_then(|c| {
            let inner: String = chars[i + 1..c].iter().collect();
            inner
                .split(',')
                .map(|part| part.trim().parse::<usize>().ok())
                .collect()
        });
        let (Some(close), Some(numbers)) = (close, numbers) else {
            out.push('[');
            i += 1;
            continue;
        };
        let mut labels: Vec<usize> = Vec::new();
        for n in numbers {
            if let Some(l) = label(n) {
                if !labels.contains(&l) {
                    labels.push(l);
                }
            }
        }
        if labels.is_empty() {
            if out.ends_with(' ') {
                out.pop();
            }
        } else {
            for l in labels {
                out.push_str(&format!("[F{l}]"));
            }
        }
        i = close + 1;
    }
    out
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
        if let Some(round) = subquery_round(&out) {
            close_subquery_round(&mut out, round);
        }

        // The reranker rewrote `rag_citations` in its order with its scores;
        // they join what was gathered before, deduplicated and capped.
        let merged = merge_accumulated(
            &passages_from_meta(&out, META_ACCUMULATED),
            &passages_from_meta(&out, META_CITATIONS),
            budget.max_passages,
        );
        out.meta
            .insert(META_ACCUMULATED.to_string(), Value::Array(merged.clone()));

        // The context goes to the steps that search further (the research
        // agent), so it names the question the search runs with.
        let question = [META_SEARCH_QUERY, META_ORIGINAL_QUESTION]
            .iter()
            .find_map(|key| out.meta.get(*key).and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        let (context, _, _) = build_context_text(
            &question,
            &merged,
            budget.max_context_chars,
            None,
            ContextExtras::default(),
        );
        out.payload = FlowValue::Text(context);
        Ok(out)
    }
}

/// The round of a search split into sub-queries (`rag_subqueries`): its
/// index and the number of sub-queries. `None` outside such a search.
fn subquery_round(envelope: &FlowEnvelope) -> Option<(usize, usize)> {
    use super::rag_subqueries::{META_SUBQUERIES, META_SUBQUERY_INDEX};
    let index = envelope.meta.get(META_SUBQUERY_INDEX)?.as_u64()? as usize;
    let count = envelope.meta.get(META_SUBQUERIES)?.as_array()?.len();
    Some((index, count))
}

/// Ends one round of a split search: with several sub-queries the round's
/// passages are marked with its sub-query, and the best rerank score of the
/// search becomes the WEAKEST round's best, so a flow that branches on it
/// still sends a part no fragment covers to the research agent. A round whose
/// reranker reported no score makes the whole search report none. With one
/// sub-query nothing is marked and the score is the round's own.
fn close_subquery_round(out: &mut FlowEnvelope, (index, count): (usize, usize)) {
    use super::rag_subqueries::{PASSAGE_SUBQUERY, META_SUBQUERY_TOP_SCORES};
    use super::reranker::META_TOP_SCORE;
    if count > 1 {
        let mut cited = passages_from_meta(out, META_CITATIONS);
        for passage in &mut cited {
            if let Some(fields) = passage.as_object_mut() {
                fields.insert(PASSAGE_SUBQUERY.into(), Value::from(index as u64));
            }
        }
        out.meta.insert(META_CITATIONS.into(), Value::Array(cited));
    }
    let mut scores = out
        .meta
        .get(META_SUBQUERY_TOP_SCORES)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if scores.len() <= index {
        scores.resize(index + 1, Value::Null);
    }
    scores[index] = out
        .meta
        .get(META_TOP_SCORE)
        .filter(|v| v.is_number())
        .cloned()
        .unwrap_or(Value::Null);
    let weakest = scores
        .iter()
        .map(|score| score.as_f64())
        .try_fold(f64::INFINITY, |low, score| score.map(|s| low.min(s)));
    match weakest {
        Some(low) if low.is_finite() => {
            out.meta.insert(META_TOP_SCORE.into(), serde_json::json!(low));
        }
        _ => {
            out.meta.remove(META_TOP_SCORE);
        }
    }
    out.meta
        .insert(META_SUBQUERY_TOP_SCORES.into(), Value::Array(scores));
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
        let budget = ContextBudget::scaled(node, ctx).await?;

        // A follow-up that works on the conversation (`rag_followup`) brings
        // the earlier answers and the fragments they cited, newest first: the
        // budget then cuts the oldest, not the lowest-scored. Otherwise the
        // fragments an agent gathered through its tools arrive as the run's
        // source list and join the accumulated ones.
        let earlier = passages_from_meta(&out, META_EARLIER_ANSWERS);
        let mut accumulated = if earlier.is_empty() {
            merge_accumulated(
                &passages_from_meta(&out, META_ACCUMULATED),
                &passages_from_meta(&out, META_CITATIONS),
                budget.max_passages,
            )
        } else {
            let mut kept = passages_from_meta(&out, META_ACCUMULATED);
            kept.truncate(budget.max_passages);
            kept
        };
        // The earlier answers take at most a third of the context, newest
        // whole; the fragments they cite get the rest.
        let texts: Vec<&str> = earlier
            .iter()
            .map(|a| a.get("text").and_then(|v| v.as_str()).unwrap_or(""))
            .collect();
        let earlier: Vec<Value> = fit_newest_whole(&texts, budget.max_context_chars / 3, false)
            .into_iter()
            .zip(earlier.iter())
            .filter_map(|(text, answer)| {
                let mut answer = answer.clone();
                answer
                    .as_object_mut()?
                    .insert("text".into(), Value::String(text?));
                Some(answer)
            })
            .collect();
        let answer_chars: usize = earlier
            .iter()
            .filter_map(|a| a.get("text").and_then(|v| v.as_str()))
            .map(|t| t.chars().count())
            .sum();
        let fragment_chars = budget
            .max_context_chars
            .saturating_sub(answer_chars)
            .max(MIN_CONTEXT_CHARS);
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
        let (context, _, rendered) = build_context_text(
            &question,
            &accumulated,
            fragment_chars,
            Some(&notes),
            ContextExtras {
                search_query: out.meta.get(META_SEARCH_QUERY).and_then(|v| v.as_str()),
                earlier_answers: &earlier,
            },
        );
        out.payload = FlowValue::Text(context);

        // The answer's sources are the passages its context shows; the output
        // block emits them from `rag_citations`.
        accumulated.truncate(rendered);
        out.meta
            .insert(META_CITATIONS.to_string(), Value::Array(accumulated));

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
    // --- searches split into sub-queries (`rag_subqueries`) -------------------

    fn accumulate_node(config: Value) -> FlowNode {
        FlowNode {
            config,
            ..node("rag_accumulate")
        }
    }

    fn cite(doc: &str, score: f64) -> Value {
        json!({"doc_id": doc, "chunk_index": 0, "text": format!("tekst {doc}"), "score": score})
    }

    /// One round of a split search as the loop hands it to `rag_accumulate`:
    /// the round's reranked passages and its best score on top of what the
    /// previous round left.
    fn round(
        previous: FlowEnvelope,
        queries: &[&str],
        index: u64,
        cited: Vec<Value>,
        top: Option<f64>,
    ) -> FlowEnvelope {
        use super::super::rag_subqueries::{META_SUBQUERIES, META_SUBQUERY_INDEX};
        let mut env = previous;
        env.meta.insert(META_ORIGINAL_QUESTION.into(), json!(queries[0]));
        env.meta.insert(META_SUBQUERIES.into(), json!(queries));
        env.meta.insert(META_SUBQUERY_INDEX.into(), json!(index));
        env.meta.insert(META_CITATIONS.into(), Value::Array(cited));
        env.meta.remove(super::super::reranker::META_TOP_SCORE);
        if let Some(top) = top {
            env.meta
                .insert(super::super::reranker::META_TOP_SCORE.into(), json!(top));
        }
        env
    }

    async fn accumulate(node: &FlowNode, env: FlowEnvelope) -> FlowEnvelope {
        RagAccumulateNodeAdapter::new()
            .execute(node, &[input(env)], &stub_ctx())
            .await
            .unwrap()
    }

    fn docs(passages: &Value) -> Vec<String> {
        passages
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["doc_id"].as_str().unwrap().to_string())
            .collect()
    }

    /// The part of a question with weak matches keeps its fragments: capped
    /// by score alone, the strong passages of the other parts would take all
    /// six places, so each of the three sub-queries keeps its best two,
    /// interleaved by rank so a context cut short still shows every part. A
    /// fragment two sub-queries found is one passage with its best score.
    #[tokio::test]
    async fn every_sub_query_keeps_its_share_of_the_passages() {
        let queries = ["las i darowizna", "las", "darowizna"];
        let node = accumulate_node(json!({"max_passages": 6}));
        let first = accumulate(
            &node,
            round(
                FlowEnvelope::empty(),
                &queries,
                0,
                vec![cite("a1", 9.0), cite("a2", 8.0), cite("a3", 7.0), cite("a4", 6.5)],
                Some(9.0),
            ),
        )
        .await;
        let second = accumulate(
            &node,
            round(
                first,
                &queries,
                1,
                vec![cite("a1", 9.5), cite("a5", 6.0), cite("a6", 5.0)],
                Some(9.5),
            ),
        )
        .await;
        let third = accumulate(
            &node,
            round(second, &queries, 2, vec![cite("art4a", 0.5), cite("b2", 0.4)], Some(0.5)),
        )
        .await;
        let kept = &third.meta[META_ACCUMULATED];
        assert_eq!(docs(kept), vec!["a1", "a2", "art4a", "a3", "a5", "b2"]);
        assert_eq!(kept[0]["score"], 9.5, "found twice, kept once with its best score");
        assert!(third.payload.as_text().unwrap().contains("tekst art4a"));

        // Without the split the same passages are capped by score alone and
        // the third part loses its only fragments.
        let plain = merge_accumulated(
            &[],
            &[
                cite("a1", 9.5), cite("a2", 8.0), cite("a3", 7.0), cite("a4", 6.5),
                cite("a5", 6.0), cite("a6", 5.0), cite("art4a", 0.5), cite("b2", 0.4),
            ],
            6,
        );
        assert!(!docs(&Value::Array(plain)).contains(&"art4a".to_string()));
    }

    /// The search's best score is its weakest sub-query's best, so the sure
    /// gate of the factory flow sends a part no fragment covers to the
    /// research agent even when another part found a sure fragment.
    #[tokio::test]
    async fn the_weakest_sub_query_sends_the_search_to_the_researcher() {
        use super::super::condition::ConditionNodeAdapter;
        use super::super::rag_subqueries::META_SUBQUERY_TOP_SCORES;
        use super::super::reranker::META_TOP_SCORE;
        let flow: crate::flow_engine::types::FlowDefinition =
            serde_json::from_str(include_str!("../../../flows/rag/agentic.flow.json")).unwrap();
        let gate = flow.nodes.iter().find(|n| n.id == "sure_gate").unwrap().clone();
        let port = |env: FlowEnvelope| {
            let gate = gate.clone();
            async move {
                let adapter = ConditionNodeAdapter::new();
                let out = adapter.execute(&gate, &[input(env)], &stub_ctx()).await.unwrap();
                adapter
                    .active_output_ports(&gate, &out)
                    .unwrap()
                    .into_iter()
                    .collect::<Vec<_>>()
            }
        };
        let queries = ["las i darowizna", "las", "darowizna"];
        let node = accumulate_node(json!({}));
        let first = accumulate(&node, round(FlowEnvelope::empty(), &queries, 0, vec![cite("a", 9.0)], Some(9.0))).await;
        assert_eq!(port(first.clone()).await, vec!["true".to_string()]);
        let second = accumulate(&node, round(first, &queries, 1, vec![cite("b", 8.0)], Some(8.0))).await;
        let third = accumulate(&node, round(second, &queries, 2, vec![cite("c", 2.0)], Some(2.0))).await;
        assert_eq!(third.meta[META_TOP_SCORE].as_f64(), Some(2.0));
        assert_eq!(third.meta[META_SUBQUERY_TOP_SCORES], json!([9.0, 8.0, 2.0]));
        assert_eq!(port(third).await, vec!["false".to_string()]);

        // A round whose reranker reported no score leaves the search without
        // one, like a single search whose reranker was down.
        let first = accumulate(&node, round(FlowEnvelope::empty(), &queries, 0, vec![cite("a", 9.0)], Some(9.0))).await;
        let second = accumulate(&node, round(first, &queries, 1, vec![cite("b", 0.1)], None)).await;
        assert!(second.meta.get(META_TOP_SCORE).is_none());
        assert_eq!(port(second).await, vec!["false".to_string()]);
    }

    /// A question that stays one sub-query searches exactly as the flow did
    /// before the split: the same passages, unmarked, the same context, the
    /// same best score and the same answer context.
    #[tokio::test]
    async fn a_single_sub_query_accumulates_exactly_as_a_plain_search() {
        use super::super::reranker::META_TOP_SCORE;
        let cited = vec![cite("d1", 7.25), cite("d2", 3.5), cite("d1", 1.0)];
        let mut plain = FlowEnvelope::empty();
        plain.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Q"));
        plain.meta.insert(META_CITATIONS.into(), Value::Array(cited.clone()));
        plain.meta.insert(META_TOP_SCORE.into(), json!(7.25_f32));
        let mut split = round(plain.clone(), &["Q"], 0, cited, Some(7.25));
        split.meta.insert(META_TOP_SCORE.into(), json!(7.25_f32));

        let acc = accumulate_node(json!({}));
        let a = accumulate(&acc, plain).await;
        let b = accumulate(&acc, split).await;
        assert_eq!(a.payload.as_text(), b.payload.as_text());
        for key in [META_ACCUMULATED, META_CITATIONS, META_TOP_SCORE] {
            assert_eq!(a.meta.get(key), b.meta.get(key), "{key}");
        }
        assert!(!b.meta[META_ACCUMULATED].to_string().contains("rag_subquery"));

        let finalize = |env: FlowEnvelope| async move {
            RagFinalizeNodeAdapter::new()
                .execute(&node("rag_finalize"), &[input(env)], &stub_ctx())
                .await
                .unwrap()
        };
        let (fa, fb) = (finalize(a).await, finalize(b).await);
        assert_eq!(fa.payload.as_text(), fb.payload.as_text());
        assert_eq!(fa.meta.get(META_CITATIONS), fb.meta.get(META_CITATIONS));
    }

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

    /// A reserved TentaGraf passage keeps its slot under the cap although its
    /// score is the lowest; the weakest other passage gives way. A later copy
    /// of it with a better score keeps the mark.
    #[test]
    fn merge_keeps_a_reserved_graph_passage_within_the_cap() {
        let existing = vec![
            json!({"doc_id": "d", "chunk_index": 0, "text": "a", "score": 9.0}),
            json!({"doc_id": "d", "chunk_index": 1, "text": "b", "score": 8.0}),
            json!({"doc_id": "g", "chunk_index": 0, "text": "hop", "score": 0.5, "tentagraf_reserved": true}),
        ];
        let incoming = vec![json!({"doc_id": "d", "chunk_index": 2, "text": "c", "score": 7.0})];
        let merged = merge_accumulated(&existing, &incoming, 3);
        let texts: Vec<&str> = merged.iter().map(|p| p["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["a", "b", "hop"], "best first, the reserved one kept");

        let better = vec![json!({"doc_id": "g", "chunk_index": 0, "text": "hop", "score": 9.5})];
        let merged = merge_accumulated(&existing, &better, 3);
        assert_eq!(merged[0]["text"], "hop");
        assert_eq!(merged[0]["tentagraf_reserved"], true);

        let plain = merge_accumulated(&existing[..2], &incoming, 2);
        let texts: Vec<&str> = plain.iter().map(|p| p["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["a", "b"], "without a reservation the cap is by score");
    }

    /// The whole chain reranker -> rag_accumulate -> rag_finalize with a
    /// reserved TentaGraf slot: the graph passage reaches the answer's context
    /// under an `[Fn]` label whose number is its place in the citations the
    /// chat settles footnotes against.
    #[tokio::test]
    async fn a_reserved_graph_passage_is_numbered_like_any_fragment() {
        use crate::flow_engine::node_adapters::reranker::RerankerNodeAdapter;
        let mut env = FlowEnvelope::empty();
        env.meta.insert("rag_query_text".into(), json!("Q"));
        env.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Q"));
        env.payload = FlowValue::Json(json!({"hits": [
            {"ref_id": 1, "score": 0.1, "fields": {"text": "pierwszy fragment", "doc_id": "d1", "chunk_index": 0}},
            {"ref_id": 2, "score": 0.2, "fields": {"text": "drugi", "doc_id": "d1", "chunk_index": 1}},
            {"ref_id": 3, "score": 0.3, "graph_rank": 1, "fields": {"text": "fragment z grafu", "doc_id": "d2", "chunk_index": 7}},
        ]}));
        let mut rerank = node("reranker");
        rerank.config = json!({"top_n": 1});
        let ctx = stub_ctx();
        let reranked = RerankerNodeAdapter::new()
            .execute(&rerank, &[input(env)], &ctx)
            .await
            .unwrap();
        let accumulated = RagAccumulateNodeAdapter::new()
            .execute(&node("rag_accumulate"), &[input(reranked)], &ctx)
            .await
            .unwrap();
        let out = RagFinalizeNodeAdapter::new()
            .execute(&node("rag_finalize"), &[input(accumulated)], &ctx)
            .await
            .unwrap();
        let cites = out.meta[META_CITATIONS].as_array().unwrap();
        let place = cites
            .iter()
            .position(|c| c["text"] == "fragment z grafu")
            .expect("the reserved passage is a source of the answer");
        assert_eq!(cites[place]["tentagraf_reserved"], true);
        let context = out.payload.as_text().unwrap();
        let label = format!("=== Fragment [F{}] - plik: d2 ===\nfragment z grafu", place + 1);
        assert!(context.contains(&label), "{context}");
        assert_eq!(cites.len(), 2, "one chosen by the cut, one reserved");
        assert!(context.contains("[F1]") && context.contains("[F2]") && !context.contains("[F3]"));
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
        assert!(ctx_text.contains("p1") && ctx_text.contains("p2"));
        // The question closes the context, after every fragment.
        assert!(ctx_text.ends_with("p2\n\nPytanie: Q\n"), "{ctx_text}");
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
        let (text, _, _) = build_context_text("q", &passages, DEFAULT_MAX_CONTEXT_CHARS, None, ContextExtras::default());
        assert!(text.contains("=== Fragment [F1] - plik: opis.docx ===\nt\n"));
        assert!(text.contains("=== Fragment [F2] - plik: d2 ===\nu\n"));
    }

    /// The question, and the one the search completed from the conversation,
    /// close the context: the model reads them right before it answers.
    #[test]
    fn the_question_closes_the_context() {
        let passages = vec![json!({"doc_id": "d1", "chunk_index": 0, "text": "t", "path": "a.pdf"})];
        let extras = ContextExtras {
            search_query: Some("Jaki jest termin w aneksie z 2023 r.?"),
            earlier_answers: &[],
        };
        let (text, _, _) = build_context_text("A w tym drugim?", &passages, DEFAULT_MAX_CONTEXT_CHARS, None, extras);
        assert_eq!(
            text,
            "Kontekst (zakumulowane pasaże):\n=== Fragment [F1] - plik: a.pdf ===\nt\n\n\
             Pytanie: A w tym drugim?\n\
             Pytanie uzupełnione z rozmowy: Jaki jest termin w aneksie z 2023 r.?\n"
        );
        let (empty, _, rendered) = build_context_text("q", &[], DEFAULT_MAX_CONTEXT_CHARS, None, ContextExtras::default());
        assert_eq!(rendered, 0);
        assert_eq!(empty, "Kontekst (zakumulowane pasaże):\n\nPytanie: q\n");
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
        let (text, files, _) = build_context_text("q", &passages, DEFAULT_MAX_CONTEXT_CHARS, Some(&notes), ContextExtras::default());
        assert!(files.contains("- D20212105.pdf - Ustawa z dnia 29 października 2021 r."), "{files}");
        assert!(files.contains("- D20221265.pdf - Ustawa z dnia 9 czerwca 2022 r."), "{files}");
        assert!(files.contains("- notatka.txt\n"), "{files}");
        assert_eq!(files.matches("D20212105.pdf").count(), 1);
        assert!(!files.contains("source overview"));
        assert!(!files.contains('['));
        assert!(text.starts_with(&format!("{files}Kontekst")), "{text}");
        assert!(text.find(&files).unwrap() < text.find("=== Fragment [F1]").unwrap());
        assert!(text.ends_with("bez streszczenia\n\nPytanie: q\n"), "{text}");

        // A fragment the budget left out names no file.
        passages.push(json!({"doc_id": "z", "chunk_index": 0, "text": "y".repeat(40_000), "path": "late.pdf"}));
        passages.push(json!({"doc_id": "q", "chunk_index": 0, "text": "never", "path": "cut.pdf"}));
        let (_, files, _) = build_context_text("q", &passages, DEFAULT_MAX_CONTEXT_CHARS, Some(&notes), ContextExtras::default());
        assert!(files.contains("late.pdf"));
        assert!(!files.contains("cut.pdf"));

        // Without notes the context is the fragments alone.
        let (text, files, _) = build_context_text("q", &passages[..2], DEFAULT_MAX_CONTEXT_CHARS, None, ContextExtras::default());
        assert!(files.is_empty());
        assert!(text.starts_with("Kontekst"), "{text}");
        assert!(text.ends_with("\n\nPytanie: q\n"), "{text}");
        assert_eq!(text.matches("Pytanie:").count(), 1);
    }

    /// Without a knowledge source no summary can be read: the files are still
    /// listed, bare.
    #[tokio::test]
    async fn finalize_lists_the_files_without_a_source() {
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
        let context = out.payload.as_text().unwrap();
        assert!(context.contains("- a.pdf\n\n"), "{context}");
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
        let files = out.payload.as_text().unwrap();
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
        let (text, files, _) =
            build_context_text("q", &merged, DEFAULT_MAX_CONTEXT_CHARS, Some(&notes), ContextExtras::default());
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
        let (text, _, _) = build_context_text("q", &passages, DEFAULT_MAX_CONTEXT_CHARS, None, ContextExtras::default());
        assert!(text.chars().count() < DEFAULT_MAX_CONTEXT_CHARS + 2200);
        assert!(text.contains("plik: d0 ==="));
        assert!(!text.contains("plik: d39 ==="));
    }

    async fn budget_for(window: Option<u32>, config: Value) -> ContextBudget {
        let mut ctx = stub_ctx();
        ctx.llm = crate::flow_engine::node_adapter::test_support::WindowLlm::new(window, "");
        let mut finalize = node("rag_finalize");
        finalize.config = config;
        ContextBudget::scaled(&finalize, &ctx).await.unwrap()
    }

    /// The answer's context is a share of the window of the model that
    /// answers: larger window, larger context. A window the flow sets wins
    /// over the reported one, and a limit it sets caps the share.
    #[tokio::test]
    async fn the_context_budget_follows_the_window_of_the_answering_model() {
        let share = json!({"window_share": 0.7});
        let small = budget_for(Some(8192), share.clone()).await;
        let large = budget_for(Some(131_072), share.clone()).await;
        assert!(small.max_context_chars < 16_000, "{small:?}");
        let tenfold = 10 * small.max_context_chars;
        assert!(large.max_context_chars > tenfold, "{large:?}");
        let set_large = json!({"window_share": 0.7, "context_tokens": 131_072});
        assert_eq!(budget_for(Some(8192), set_large).await, large);
        let set_small = json!({"window_share": 0.7, "context_tokens": 8192});
        assert_eq!(budget_for(Some(131_072), set_small).await, small);
        let capped = budget_for(
            Some(131_072),
            json!({"window_share": 0.7, "max_context_chars": 20_000, "max_passages": 12}),
        )
        .await;
        assert_eq!(capped.max_context_chars, 20_000);
        assert_eq!(capped.max_passages, 12);
        // Without a share the block keeps its fixed limits.
        let fixed = budget_for(Some(131_072), json!({})).await;
        assert_eq!(fixed, ContextBudget::default());
    }

    #[test]
    fn footnotes_of_an_earlier_answer_take_the_labels_of_this_context() {
        let label = |n: usize| match n {
            1 => Some(4),
            2 => Some(1),
            _ => None,
        };
        assert_eq!(
            relabel_footnotes("a [1] b [1, 2] c [3] [robot] [x](y) d [2].", label),
            "a [F4] b [F4][F1] c [robot] [x](y) d [F1]."
        );
    }

    #[test]
    fn fitting_keeps_the_newest_whole_and_cuts_the_older() {
        let texts = ["a".repeat(1000), "b".repeat(1000), "c".repeat(100)];
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let fitted = fit_newest_whole(&refs, 1600, false);
        assert_eq!(fitted[2].as_deref(), Some(texts[2].as_str()));
        assert_eq!(fitted[1].as_deref(), Some(texts[1].as_str()));
        assert!(fitted[0].as_deref().unwrap().ends_with(" [...]"));
        let fitted = fit_newest_whole(&refs, 600, false);
        assert_eq!(
            fitted[1].as_deref().map(|t| t.chars().count()),
            Some(SHORTENED_CHARS + 6)
        );
        // An older text left without room is dropped.
        assert!(fitted[0].is_none());
    }
}
