// =============================================================================
// Plik: flow_engine/node_adapters/rag_multihop.rs
// Opis: Węzły pętli multi-hop RAG (E2.2). Trzy adaptery składające ciało pętli
//       retrieval-round wykonywanej przez `loop` block:
//         * `rag_query_seed`  - ustawia payload = bieżące pod-pytanie
//           (`meta.rag_current_query`, init = oryginalne pytanie z payloadu),
//           żeby embeddings/vector szukały po właściwym zapytaniu tego hopu.
//         * `rag_accumulate`  - akumuluje pasaże zrerankowane W TYM hopie
//           (`meta.rag_citations`) do `meta.rag_accumulated` z DEDUP po
//           (doc_id, chunk_index) i CAP całkowitej liczby; buduje payload =
//           kontekst (pytanie + zakumulowane pasaże) dla sędziego LLM.
//         * `rag_judge`       - parsuje odpowiedź sędziego LLM `{enough,
//           next_query}` z payloadu i ustawia `meta.harness_done=true` (starczy)
//           albo `meta.rag_current_query = next_query` (kolejny hop).
//       Akumulacja w meta PRZETRWA iteracje pętli, bo `loop` block podaje
//       output-envelope iteracji N jako input iteracji N+1 (subflow_runner).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;

use crate::flow_engine::cache::LOOP_SHOULD_EXIT_META;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::output::{OUTPUT_MODE_CITATIONS, OUTPUT_MODE_META};
use crate::flow_engine::node_adapters::rag_graphrag::{
    fuse_context, fuse_graph_round, graph_round_citations, META_GRAPH_FACTS, META_GRAPH_ROUND,
};
use crate::flow_engine::node_adapters::{setting_bool, setting_usize};
use crate::flow_engine::types::{FlowDataType, FlowNode};

/// Default of the `max_passages` setting: how many accumulated passages a block
/// keeps (the best by score). The multi-hop loop must not grow the answer
/// context without bound.
pub const DEFAULT_MAX_PASSAGES: usize = 20;
/// Ceiling of `max_passages`, whatever a flow asks for.
const MAX_PASSAGES_LIMIT: usize = 200;

/// Twardy cap długości pod-pytania (`next_query`) zwróconego przez sędziego LLM.
/// Sędzia czyta payload pochodzący z pasaży, więc prompt-injection mógłby wymusić
/// gigantyczne pod-pytanie idące dalej do embed/search - przycinamy je char-safe.
/// Characters of passages one prompt may carry (~11k tokens): the judge and the
/// answer model each also hold a system prompt, the conversation and the
/// question inside a 32k window, so an unbounded context would overflow it.
pub const DEFAULT_MAX_CONTEXT_CHARS: usize = 32_000;
const MAX_CONTEXT_CHARS_LIMIT: usize = 400_000;
pub const DEFAULT_MAX_NEXT_QUERY_CHARS: usize = 1024;
const MAX_NEXT_QUERY_CHARS_LIMIT: usize = 8192;

/// Meta-klucz: oryginalne pytanie użytkownika (stash przez `rag_query_seed` w
/// pierwszym hopie). Sędzia i finalna odpowiedź zawsze widzą ORYGINALNE pytanie,
/// nie bieżące pod-pytanie.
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
/// Meta-klucz: bieżące pod-pytanie tego hopu (init = oryginalne pytanie).
const META_CURRENT_QUERY: &str = "rag_current_query";
/// Every query a round has already searched for, in the comparable form of
/// [`comparable_query`]. The judge asking for one of them again cannot bring a
/// new passage, so the loop ends instead of repeating the round.
const META_ASKED_QUERIES: &str = "rag_asked_queries";
/// Meta-klucz: lista zakumulowanych pasaży (rośnie między hopami).
const META_ACCUMULATED: &str = "rag_accumulated";
/// Meta-klucz: cytaty zrerankowane W TYM hopie (ustawiane przez reranker/vector).
const META_CITATIONS: &str = "rag_citations";
/// Meta key: what the judge wants an overview of. Set by `rag_judge`, consumed by
/// `rag_overview` in the next round.
const META_OVERVIEW_FOCUS: &str = "rag_overview_focus";
/// Meta key: the overview was already added, so the judge cannot ask for it twice.
const META_OVERVIEW_DONE: &str = "rag_overview_done";
/// Meta key: the file catalog was already added to the context.
const META_CATALOG_DONE: &str = "rag_catalog_done";
/// Defaults of the `rag_overview` settings: files listed in the catalog and how
/// much of each summary it quotes.
const DEFAULT_CATALOG_FILES: usize = 40;
const DEFAULT_CATALOG_GIST_CHARS: usize = 300;

/// Files an overview digests. A chat turn waits for it, so a larger project is
/// sampled instead of folded whole.
const DEFAULT_OVERVIEW_FILES: usize = 40;
/// Size of the digest the overview adds to the context.
const DEFAULT_OVERVIEW_DIGEST_TOKENS: usize = 3000;
/// Ceilings of the overview settings: every listed file costs prompt tokens on
/// each later round of the turn.
const OVERVIEW_FILES_LIMIT: usize = 500;
const OVERVIEW_DIGEST_TOKENS_LIMIT: usize = 16_000;

/// How much retrieved context a block keeps, read from its own settings
/// (`max_passages`, `max_context_chars`). Each block has its own budget, so a
/// flow can hand the judge a smaller context than the answer.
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
/// Longest `focus` the judge may pass on (it is derived from user-supplied text).
const MAX_OVERVIEW_FOCUS_CHARS: usize = 512;

// =============================================================================
// Czysta logika akumulacji + dedup (testowalna bez ABI/DB)
// =============================================================================

/// Klucz dedup pasaża: `(doc_id, chunk_index)` w formie znormalizowanej do
/// stringa (oba pola mogą być Null/Int/Str w cytatach z vector/reranker).
fn dedup_key(passage: &Value) -> String {
    let doc = passage.get("doc_id").cloned().unwrap_or(Value::Null);
    let chunk = passage.get("chunk_index").cloned().unwrap_or(Value::Null);
    format!("{doc}|{chunk}")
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

/// Passages that span the whole project rather than one file.
const PROJECT_WIDE_DOCS: [&str; 2] = ["project-files", "project-overview"];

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
        if PROJECT_WIDE_DOCS.contains(&doc) {
            continue;
        }
        let source = passage_source(p);
        if source.is_empty() || seen.contains(&source) {
            continue;
        }
        match notes.get(doc).filter(|note| !note.is_empty()) {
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

/// Buduje tekst kontekstu dla LLM (sędziego / finalnej odpowiedzi) z pytania i
/// zakumulowanych pasaży. Format jawnie numerowany, żeby model mógł cytować.
/// With `file_notes` (document id → one line about the file) the fragments are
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
        let fragment = format!("=== Fragment [F{}] - plik: {source} ===\n{text}\n\n", i + 1);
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
// rag_query_seed - ustawia payload = bieżące pod-pytanie tego hopu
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
            .ok_or_else(|| anyhow!("rag_query_seed: brak krawędzi wejściowej"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();

        // Pierwszy hop: meta nie ma jeszcze rag_current_query - bierzemy
        // oryginalne pytanie z payloadu Text (trigger → ten węzeł). Stash
        // oryginalnego pytania w meta, żeby sędzia/finalna odpowiedź zawsze
        // widziały je, nie bieżące pod-pytanie. Kolejne hopy: rag_current_query
        // ustawione przez rag_judge poprzedniego hopu.
        let current = out
            .meta
            .get(META_CURRENT_QUERY)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| out.payload.as_text().map(|s| s.to_string()))
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "rag_query_seed: brak pytania - ani meta.rag_current_query, ani payload Text"
                )
            })?;

        out.meta
            .entry(META_ORIGINAL_QUESTION.to_string())
            .or_insert_with(|| Value::String(current.clone()));
        out.meta.insert(
            META_CURRENT_QUERY.to_string(),
            Value::String(current.clone()),
        );
        out.payload = FlowValue::Text(current);
        Ok(out)
    }
}

// =============================================================================
// rag_accumulate - dedup + akumulacja pasaży tego hopu, build kontekstu sędziego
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
        vec![
            PortSpec::new("in", FlowDataType::Any),
            PortSpec::new("graph", FlowDataType::Any),
        ]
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
        // Two branches may meet here. The vector branch carries this round's
        // passages and is the envelope the round continues on; the graph
        // branch only reports what it found.
        let graph_round = inputs
            .iter()
            .find_map(|i| i.envelope.meta.get(META_GRAPH_ROUND))
            .cloned();
        let input = inputs
            .iter()
            .find(|i| !i.envelope.meta.contains_key(META_GRAPH_ROUND))
            .or_else(|| inputs.first())
            .ok_or_else(|| anyhow!("rag_accumulate: brak krawędzi wejściowej"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();
        let budget = ContextBudget::from_node(node);

        // Pasaże tego hopu = rerankowane cytaty (reranker nadpisał rag_citations
        // rerankowaną kolejnością + score cross-encodera). Łączymy z dotąd
        // zakumulowanymi, dedup po (doc_id, chunk_index), cap `max_passages`.
        let existing = passages_from_meta(&out, META_ACCUMULATED);
        let mut incoming = passages_from_meta(&out, META_CITATIONS);
        // Fragments the graph branch reached join the same list: one
        // numbering for the model to cite and for the reader to open.
        incoming.extend(graph_round_citations(graph_round.as_ref()));
        let merged = merge_accumulated(&existing, &incoming, budget.max_passages);

        out.meta
            .insert(META_ACCUMULATED.to_string(), Value::Array(merged.clone()));

        // Payload = kontekst (oryginalne pytanie + zakumulowane pasaże) dla
        // sędziego LLM. Sędzia ocenia, czy STARCZA do odpowiedzi na ORYGINALNE
        // pytanie - dlatego budujemy kontekst wokół niego, nie pod-pytania.
        let question = out
            .meta
            .get(META_ORIGINAL_QUESTION)
            .and_then(|v| v.as_str())
            .or_else(|| out.meta.get(META_CURRENT_QUERY).and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        let (vector_context, _) =
            build_context_text(&question, &merged, budget.max_context_chars, None);
        let context = fuse_graph_round(&mut out, graph_round.as_ref(), &vector_context);
        out.payload = FlowValue::Text(context);
        Ok(out)
    }
}

// =============================================================================
// rag_judge - parsuje {enough,next_query} sędziego, ustawia harness_done/next
// =============================================================================

pub struct RagJudgeNodeAdapter;

impl RagJudgeNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagJudgeNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// Wynik parsowania werdyktu sędziego. Czysta struktura - testowana osobno.
#[derive(Debug, Clone, PartialEq)]
pub struct JudgeVerdict {
    pub enough: bool,
    pub next_query: Option<String>,
    /// The question is about the project as a whole (summarise the files, what
    /// does it contain), which passages cannot answer. Holds the requested focus,
    /// empty when the judge named none.
    pub overview: Option<String>,
}

/// Parsuje odpowiedź sędziego LLM na `{enough:bool, next_query?:string}`.
/// Toleruje JSON owinięty w tekst/markdown (wyłuskuje pierwszy obiekt `{...}`).
/// Brak parsowalnego JSON-a albo `enough` nie-bool → traktujemy jako „starczy"
/// (bezpieczny default: kończymy pętlę zamiast pętlić w nieskończoność na
/// niejasnym werdykcie). `next_query` pusty/whitespace → None.
/// A query reduced to what makes two queries the same search: case and spacing
/// do not change what the vector search returns.
fn comparable_query(query: &str) -> String {
    query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn parse_judge_verdict(raw: &str) -> JudgeVerdict {
    let json = extract_json_object(raw);
    let Some(v) = json else {
        return JudgeVerdict {
            enough: true,
            next_query: None,
            overview: None,
        };
    };
    let enough = v.get("enough").and_then(|x| x.as_bool()).unwrap_or(true);
    let next_query = v
        .get("next_query")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let overview = match v.get("overview") {
        Some(Value::Bool(true)) => Some(
            v.get("focus")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
        ),
        Some(Value::String(focus)) if !focus.trim().is_empty() => Some(focus.trim().to_string()),
        _ => None,
    };
    JudgeVerdict {
        enough,
        next_query,
        overview,
    }
}

/// Wyłuskuje pierwszy obiekt JSON z tekstu (model może owinąć go w prozę albo
/// fence ```json). Najpierw próba parsowania całości, potem wycinek od pierwszego
/// `{` do ostatniego `}`, na końcu obiekt o zbilansowanych nawiasach.
pub(crate) fn extract_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Some(v);
        }
    }
    let start = trimmed.find('{')?;
    if let Some(end) = trimmed.rfind('}').filter(|end| *end > start) {
        if let Some(v) = serde_json::from_str::<Value>(&trimmed[start..=end])
            .ok()
            .filter(|v| v.is_object())
        {
            return Some(v);
        }
    }
    serde_json::from_str::<Value>(&balanced_object(&trimmed[start..])?)
        .ok()
        .filter(|v| v.is_object())
}

/// The object that opens at the start of `text`, cut where its braces balance
/// and closed where they do not. A small model ending a long list writes one
/// closer too many (`]}}`) or one too few (`]`) often enough that a tenth of
/// the batches of a legal text were lost to it. An answer cut inside a string
/// is not repaired: its last item is incomplete.
fn balanced_object(text: &str) -> Option<String> {
    let mut open: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => open.push('}'),
            '[' => open.push(']'),
            '}' | ']' => {
                if open.pop() != Some(c) {
                    return None;
                }
                if open.is_empty() {
                    return Some(text[..=i].to_string());
                }
            }
            _ => {}
        }
    }
    if in_string || open.is_empty() {
        return None;
    }
    let mut closed = text.trim_end().trim_end_matches(',').to_string();
    closed.extend(open.iter().rev());
    Some(closed)
}

#[async_trait]
impl NodeAdapter for RagJudgeNodeAdapter {
    fn node_type(&self) -> &str {
        crate::flow_engine::cache::RAG_JUDGE_NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Text)]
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
            .ok_or_else(|| anyhow!("rag_judge: brak krawędzi wejściowej"))?;
        let max_next_query_chars = setting_usize(
            node,
            "max_next_query_chars",
            DEFAULT_MAX_NEXT_QUERY_CHARS,
            16,
            MAX_NEXT_QUERY_CHARS_LIMIT,
        );
        let mut out: FlowEnvelope = (*input.envelope).clone();

        let raw = out.payload.as_text().unwrap_or_default().to_string();
        let verdict = parse_judge_verdict(&raw);

        // A judge run as an `llm` block appends its own prompt and JSON reply to
        // the conversation. Left in place, the answer model of the shell sees an
        // earlier assistant turn shaped like `{"enough": true}` and imitates it
        // instead of answering, and later rounds would judge their own verdicts.
        out.context.messages.clear();

        // Pod-pytanie sędziego przycinamy do twardego capa (char-boundary-safe):
        // prompt-injection mógłby wstrzyknąć ogromne `next_query` idące do
        // embed/search. Po przycięciu pusty string → brak sensownego pod-pytania.
        let next_query = verdict.next_query.and_then(|next| {
            let capped: String = next.chars().take(max_next_query_chars).collect();
            let capped = capped.trim().to_string();
            (!capped.is_empty()).then_some(capped)
        });

        // An overview is served once; a second request, or one in a round whose
        // overview already ran, only ends the loop.
        let overview_pending = verdict.overview.is_some()
            && !verdict.enough
            && !out.meta.contains_key(META_OVERVIEW_DONE);
        if overview_pending {
            let focus: String = verdict
                .overview
                .unwrap_or_default()
                .chars()
                .take(MAX_OVERVIEW_FOCUS_CHARS)
                .collect();
            out.meta
                .insert(META_OVERVIEW_FOCUS.to_string(), Value::String(focus));
            out.meta
                .insert(LOOP_SHOULD_EXIT_META.to_string(), Value::Bool(false));
            return Ok(out);
        }

        let mut asked: Vec<String> = out
            .meta
            .get(META_ASKED_QUERIES)
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|q| q.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let searched = out
            .meta
            .get(META_CURRENT_QUERY)
            .or_else(|| out.meta.get(META_ORIGINAL_QUESTION))
            .and_then(|v| v.as_str())
            .map(comparable_query)
            .filter(|q| !q.is_empty());
        if let Some(searched) = searched {
            if !asked.contains(&searched) {
                asked.push(searched);
            }
        }
        let next_query = next_query.filter(|next| !asked.contains(&comparable_query(next)));
        out.meta
            .insert(META_ASKED_QUERIES.to_string(), serde_json::json!(asked));

        // What the plan set out to look for is searched whatever the judge
        // says: it reads one round's fragments, the plan read the question.
        let mut planned = planned_queries(&out);
        planned.retain(|query| !asked.contains(&comparable_query(query)));
        if !planned.is_empty() {
            let next = planned.remove(0);
            out.meta
                .insert(META_PLANNED_QUERIES.to_string(), serde_json::json!(planned));
            out.meta
                .insert(META_CURRENT_QUERY.to_string(), Value::String(next));
            out.meta
                .insert(LOOP_SHOULD_EXIT_META.to_string(), Value::Bool(false));
            return Ok(out);
        }

        match next_query {
            // Kolejny hop: ustaw pod-pytanie; harness_done pozostaje nieustawione
            // (loop until = false), więc pętla wykona następną iterację.
            Some(next) if !verdict.enough => {
                out.meta
                    .insert(META_CURRENT_QUERY.to_string(), Value::String(next));
                out.meta
                .insert(LOOP_SHOULD_EXIT_META.to_string(), Value::Bool(false));
            }
            // Starczy (albo sędzia nie podał nowego pod-pytania) → zakończ pętlę. Bez
            // next_query nie ma czego dalej szukać, więc też kończymy - inaczej
            // kolejny hop powtórzyłby identyczne zapytanie (jałowy obrót).
            _ => {
                out.meta
                    .insert(LOOP_SHOULD_EXIT_META.to_string(), Value::Bool(true));
            }
        }
        Ok(out)
    }
}

// =============================================================================
// rag_overview - digest of the project's file summaries, on the judge's request
// =============================================================================

pub struct RagOverviewNodeAdapter;

impl RagOverviewNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagOverviewNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// Project id behind a vector scope (`ps-<project_id>`), the only scope shape the
/// project chat mints.
fn project_id_from_scope(scope: &str) -> Option<&str> {
    scope.strip_prefix("ps-")
}

/// Adds a passage that spans the whole project at the top of the accumulated
/// context, so the judge, the answer and the citation list treat it like any
/// retrieved passage.
fn insert_top_passage(
    out: &mut FlowEnvelope,
    doc_id: &str,
    title: &str,
    text: String,
    budget: ContextBudget,
) {
    let mut accumulated = passages_from_meta(out, META_ACCUMULATED);
    accumulated.insert(
        0,
        serde_json::json!({
            "doc_id": doc_id,
            "chunk_index": 0,
            "path": title,
            "text": text,
            "score": 1.0,
        }),
    );
    out.meta.insert(
        META_ACCUMULATED.to_string(),
        Value::Array(merge_accumulated(&accumulated, &[], budget.max_passages)),
    );
    let question = out
        .meta
        .get(META_ORIGINAL_QUESTION)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (context, _) = build_context_text(
        &question,
        &passages_from_meta(out, META_ACCUMULATED),
        budget.max_context_chars,
        None,
    );
    let graph_facts = out
        .meta
        .get(META_GRAPH_FACTS)
        .and_then(|v| v.as_str())
        .unwrap_or("");
    out.payload = FlowValue::Text(fuse_context(&context, graph_facts));
}

/// One line about each file the passages come from, read from the project's
/// stored summaries (`summary::gist_line`), keyed by document id. The scope and
/// the user come from the context the caller minted, and membership is checked
/// like for every other read of the project. Anything missing - no project
/// scope, no summary, an unreadable database - leaves the file without a line:
/// the description helps the answer, it is never a reason to fail it.
fn file_notes(
    ctx: &ExecutionContext,
    passages: &[Value],
) -> std::collections::HashMap<String, String> {
    use crate::project_studio::{knowledge, project_db, summary};
    let mut notes = std::collections::HashMap::new();
    let (Some(project_id), Some(user_id)) = (
        ctx.addon_id.as_deref().and_then(project_id_from_scope),
        ctx.user_id.as_deref(),
    ) else {
        return notes;
    };
    let mut docs: Vec<String> = Vec::new();
    for doc in passages
        .iter()
        .filter_map(|p| p.get("doc_id").and_then(|v| v.as_str()))
        .filter(|doc| !PROJECT_WIDE_DOCS.contains(doc))
    {
        if !docs.iter().any(|known| known == doc) {
            docs.push(doc.to_string());
        }
    }
    if docs.is_empty() {
        return notes;
    }
    let org = ctx
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());
    let rows = knowledge::require_member(&org, project_id, user_id)
        .and_then(|_| project_db::open(project_id))
        .and_then(|pool| summary::summaries_for_files(&pool, &docs));
    match rows {
        Ok(rows) => {
            for row in rows {
                let line = summary::gist_line(&row.summary, FILE_NOTE_CHARS);
                if !line.is_empty() {
                    notes.insert(row.file_id, line);
                }
            }
        }
        Err(error) => tracing::debug!("rag_finalize: file descriptions unavailable: {error:#}"),
    }
    notes
}

/// One line per file: path plus the opening of its stored summary.
fn catalog_text(
    rows: &[crate::project_studio::summary::StoredSummary],
    total: u32,
    gist_chars: usize,
) -> String {
    let mut text = format!(
        "Pliki w projekcie ({} z {total}), każdy z początkiem streszczenia (wpis zakończony znakiem […] jest SKRÓCONY):\n",
        rows.len()
    );
    for r in rows {
        let gist: String = r.summary.split_whitespace().collect::<Vec<_>>().join(" ");
        // A cut preview is marked, or the answer model reads the missing tail
        // (a code, a number) as absent and invents it.
        let gist = if gist.chars().count() > gist_chars {
            let head: String = gist.chars().take(gist_chars).collect();
            format!("{head} […]")
        } else {
            gist
        };
        text.push_str(&format!("- {}: {gist}\n", r.path));
    }
    text
}

#[async_trait]
impl NodeAdapter for RagOverviewNodeAdapter {
    fn node_type(&self) -> &str {
        "rag_overview"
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
        use crate::project_studio::{knowledge, project_db, summary};

        let budget = ContextBudget::from_node(node);
        let catalog_enabled = setting_bool(node, "catalog_enabled", true);
        let overview_enabled = setting_bool(node, "overview_enabled", true);
        let catalog_files = setting_usize(
            node,
            "catalog_files",
            DEFAULT_CATALOG_FILES,
            1,
            OVERVIEW_FILES_LIMIT,
        ) as u32;
        let catalog_gist_chars = setting_usize(
            node,
            "catalog_gist_chars",
            DEFAULT_CATALOG_GIST_CHARS,
            20,
            4000,
        );
        let overview_files = setting_usize(
            node,
            "overview_files",
            DEFAULT_OVERVIEW_FILES,
            1,
            OVERVIEW_FILES_LIMIT,
        ) as u32;
        let overview_digest_tokens = setting_usize(
            node,
            "overview_digest_tokens",
            DEFAULT_OVERVIEW_DIGEST_TOKENS,
            200,
            OVERVIEW_DIGEST_TOKENS_LIMIT,
        ) as u32;

        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("rag_overview: brak krawędzi wejściowej"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();

        // The scope and the user come from the context the chat handler minted,
        // never from the model; membership is re-checked like for the tools.
        let project_id = ctx.addon_id.as_deref().and_then(project_id_from_scope);
        let org = ctx
            .org_id
            .clone()
            .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());

        // Without the judge's request the node only adds the file catalog, once:
        // a small judge does not reliably ask for an overview, yet "which files
        // are there" must be answerable from the first round.
        let Some(focus) = out
            .meta
            .remove(META_OVERVIEW_FOCUS)
            .and_then(|v| v.as_str().map(str::to_string))
        else {
            let (Some(project_id), Some(user_id)) = (project_id, ctx.user_id.as_deref()) else {
                return Ok(out);
            };
            if !catalog_enabled || out.meta.contains_key(META_CATALOG_DONE) {
                return Ok(out);
            }
            out.meta
                .insert(META_CATALOG_DONE.to_string(), Value::Bool(true));
            knowledge::require_member(&org, project_id, user_id)?;
            let pool = project_db::open(project_id)?;
            let (rows, total) = summary::list_summaries(&pool, &[], 0, catalog_files)?;
            if rows.is_empty() {
                return Ok(out);
            }
            let text = catalog_text(&rows, total, catalog_gist_chars);
            insert_top_passage(&mut out, "project-files", "Pliki projektu", text, budget);
            return Ok(out);
        };
        // The judge's request is consumed either way: a disabled overview must
        // not leave the focus behind for a later round.
        if !overview_enabled {
            return Ok(out);
        }
        let project_id = project_id.ok_or_else(|| anyhow!("rag_overview: not a project scope"))?;
        let user_id = ctx
            .user_id
            .as_deref()
            .ok_or_else(|| anyhow!("rag_overview: requires a user identity"))?;
        out.meta
            .insert(META_OVERVIEW_DONE.to_string(), Value::Bool(true));

        let question = out
            .meta
            .get(META_ORIGINAL_QUESTION)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let focus = if focus.is_empty() { question } else { focus };
        knowledge::require_member(&org, project_id, user_id)?;

        let pool = project_db::open(project_id)?;
        let (_, total) = summary::list_summaries(&pool, &[], 0, 1)?;
        if total == 0 {
            return Ok(out);
        }
        let rows = if total <= overview_files {
            summary::list_summaries(&pool, &[], 0, overview_files)?.0
        } else {
            summary::random_summaries(&pool, &[], overview_files)?
        };
        let model = summary::ContextModel {
            llm: ctx.llm.clone(),
            provenance: ctx.provenance(),
            user_id: ctx.user_id.clone(),
            user_role: ctx.user_role.clone(),
            cancel: ctx.cancel_token.clone(),
            reasoning_effort: crate::project_studio::rag_settings::summary_reasoning_effort(&pool),
        };
        let used = rows.len();
        let digest =
            summary::digest_rows(&model, rows, total, &focus, overview_digest_tokens).await?;
        let text = format!(
            "Zbiorcze podsumowanie projektu na podstawie {used} z {total} streszczeń plików:\n{}",
            digest["digest"].as_str().unwrap_or_default()
        );

        insert_top_passage(
            &mut out,
            "project-overview",
            "Podsumowanie projektu",
            text,
            budget,
        );
        Ok(out)
    }
}

// =============================================================================
// rag_finalize - po pętli: zbuduj payload-kontekst dla finalnego LLM i przepnij
// zakumulowane pasaże na rag_citations, żeby output je wyemitował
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
            .ok_or_else(|| anyhow!("rag_finalize: brak krawędzi wejściowej"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();
        let budget = ContextBudget::from_node(node);

        // Po pętli payload to werdykt sędziego ostatniego hopu - odbudowujemy
        // payload jako kontekst (oryginalne pytanie + WSZYSTKIE zakumulowane
        // pasaże) dla finalnego LLM, który ma na ich podstawie odpowiedzieć.
        // Fragments an agent gathered through its tools arrive as the run's
        // source list and join the accumulated ones; without a retrieval
        // loop in front, the question is still the flow's own input.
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
        // GraphRAG (E3.2): finalny kontekst FUZUJE pasaże wektorowe z faktami
        // grafowymi ostatniego hopu (meta.rag_graph_facts), żeby finalny LLM -
        // tak jak sędzia - widział OBA źródła. Brak faktów → sam kontekst pasaży.
        let notes = file_notes(ctx, &accumulated);
        let (vector_context, files) =
            build_context_text(&question, &accumulated, budget.max_context_chars, Some(&notes));
        if files.is_empty() {
            out.meta.remove(META_FILE_NOTES);
        } else {
            out.meta
                .insert(META_FILE_NOTES.to_string(), Value::String(files));
        }
        let graph_facts = out
            .meta
            .get(META_GRAPH_FACTS)
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let mut context = fuse_context(&vector_context, graph_facts);
        // A second answer is written knowing why the first one was rejected.
        let retry_note = node.config.get("retry_note").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(reason) = out.meta.get(META_REJECTED_REASON).and_then(|v| v.as_str()) {
            if !retry_note.trim().is_empty() {
                context.push_str("\n\n");
                context.push_str(&retry_note.replace(REASON_PLACEHOLDER, reason));
            }
        }
        out.payload = FlowValue::Text(context);

        // Cytaty finalnej odpowiedzi = WSZYSTKIE zakumulowane pasaże (dedup, top
        // wg score) - przepinamy je na rag_citations, bo output emituje stamtąd.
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

// =============================================================================
// rag_answer_check / rag_answer_verdict - the answer is read once more, against
// the fragments it cites, before the chat stores it
// =============================================================================

/// Meta key holding the text that replaces an answer the verifier rejected.
pub const META_ANSWER_REJECTED: &str = "rag_answer_rejected";
/// Meta key holding the answer written after a rejection; the chat stores it
/// in place of the streamed one.
pub const META_ANSWER_REPAIRED: &str = "rag_answer_repaired";
const META_REJECTED_NOTICE: &str = "rag_rejected_notice";
const META_REJECTED_REASON: &str = "rag_rejected_reason";
const META_CHECKED_CHARS: &str = "rag_checked_chars";
/// A rejected answer longer than this keeps its warning but is not rewritten:
/// in a long overview the verifier always finds one loose sentence, and a
/// second answer of the same length draws the same verdict.
const DEFAULT_REPAIR_MAX_ANSWER_CHARS: usize = 1200;
const REASON_PLACEHOLDER: &str = "{reason}";

/// Builds what the verifying agent reads: the question, the answer as the
/// model wrote it and the fragments that answer cites. A model with the right
/// fragment first in its context still answered from the other document's
/// fragment; reading the finished answer against its own sources is a far
/// easier task than writing it, and catches exactly that.
pub struct RagAnswerCheckNodeAdapter;

impl RagAnswerCheckNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagAnswerCheckNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for RagAnswerCheckNodeAdapter {
    fn node_type(&self) -> &str {
        "rag_answer_check"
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
            .ok_or_else(|| anyhow!("rag_answer_check: no input edge"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();
        let answer = out.payload.as_text().unwrap_or("").to_string();
        // An earlier verdict on this envelope means this is the second answer:
        // it replaces the streamed one, and is judged on its own.
        out.meta.remove(META_ANSWER_REJECTED);
        out.meta.insert(
            META_CHECKED_CHARS.to_string(),
            Value::from(answer.chars().count() as u64),
        );
        if out.meta.remove(META_REJECTED_REASON).is_some() {
            out.meta
                .insert(META_ANSWER_REPAIRED.to_string(), Value::String(answer.clone()));
        }
        let question = out
            .meta
            .get(META_ORIGINAL_QUESTION)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let cited = crate::project_studio::citations::settle(&answer, out.meta.get(META_CITATIONS))
            .citations
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let max_chars = ContextBudget::from_node(node).max_context_chars;
        let mut text = format!("Pytanie: {question}\n\nOdpowiedź asystenta:\n{answer}\n\nFragmenty, na które odpowiedź się powołuje:\n");
        if cited.is_empty() {
            text.push_str("(brak)\n");
        }
        for fragment in &cited {
            if text.chars().count() >= max_chars {
                break;
            }
            let n = fragment.get("n").and_then(|v| v.as_u64()).unwrap_or(0);
            let body = fragment.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let file = fragment.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let body = explicit_empty_cells(body);
            text.push_str(&format!(
                "=== Fragment [F{n}] - plik: {file} ===\n{body}\n\n"
            ));
        }
        out.payload = FlowValue::Text(text);
        // The verifier reads this one text; the conversation the answer was
        // written in would only invite it to answer the question itself.
        out.context.messages.clear();
        if let Some(notice) = node.config.get("rejected_notice").and_then(|v| v.as_str()) {
            out.meta
                .insert(META_REJECTED_NOTICE.to_string(), Value::String(notice.to_string()));
        }
        Ok(out)
    }
}

/// Reads the verifier's `{"errors": [..], "query": "…"}`. An answer it
/// rejects is replaced by the block's notice; a reply that cannot be read
/// leaves the answer alone, because a verifier that failed proves nothing.
pub struct RagAnswerVerdictNodeAdapter;

impl RagAnswerVerdictNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagAnswerVerdictNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// Why the verifier rejected an answer, and what it would look up to settle it.
#[derive(Debug, PartialEq)]
pub struct AnswerRejection {
    pub reason: String,
    pub query: Option<String>,
}

/// `None` when the answer stands or the reply cannot be read. The verifier
/// lists the claims it found wrong (`{"errors": [..], "query": ".."}`): asked
/// for a yes/no, a small model answered "no" with a reason that agreed with
/// the answer, while an empty list leaves it nothing to misread.
pub fn parse_answer_verdict(raw: &str) -> Option<AnswerRejection> {
    let verdict = extract_json_object(raw)?;
    let errors: Vec<&str> = verdict
        .get("errors")?
        .as_array()?
        .iter()
        .filter_map(|e| e.as_str())
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect();
    if errors.is_empty() {
        return None;
    }
    Some(AnswerRejection {
        reason: errors.join(" "),
        query: verdict
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string),
    })
}

#[async_trait]
impl NodeAdapter for RagAnswerVerdictNodeAdapter {
    fn node_type(&self) -> &str {
        "rag_answer_verdict"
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
            .ok_or_else(|| anyhow!("rag_answer_verdict: no input edge"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();
        let rejection = parse_answer_verdict(out.payload.as_text().unwrap_or(""));
        let notice = out
            .meta
            .remove(META_REJECTED_NOTICE)
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let Some(rejection) = rejection.filter(|_| !notice.trim().is_empty()) else {
            return Ok(out);
        };
        out.meta.insert(
            META_ANSWER_REJECTED.to_string(),
            Value::String(notice.replace(REASON_PLACEHOLDER, &rejection.reason)),
        );
        let checked_chars = out
            .meta
            .remove(META_CHECKED_CHARS)
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        if checked_chars
            > setting_usize(node, "repair_max_answer_chars", DEFAULT_REPAIR_MAX_ANSWER_CHARS, 0, 100_000)
        {
            return Ok(out);
        }
        // A repair round behind this block searches for what the verifier
        // missed, or for the question again when it named nothing.
        let query: String = rejection
            .query
            .or_else(|| {
                out.meta
                    .get(META_ORIGINAL_QUESTION)
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default()
            .chars()
            .take(DEFAULT_MAX_NEXT_QUERY_CHARS)
            .collect();
        if !query.trim().is_empty() {
            out.meta
                .insert(META_CURRENT_QUERY.to_string(), Value::String(query));
        }
        out.meta
            .insert(META_REJECTED_REASON.to_string(), Value::String(rejection.reason));
        Ok(out)
    }
}

// =============================================================================
// rag_plan - what to search for, read from the question before the first search
// =============================================================================

const META_PLANNED_QUERIES: &str = "rag_planned_queries";
const DEFAULT_PLANNED_QUERIES: usize = 2;

fn planned_queries(envelope: &FlowEnvelope) -> Vec<String> {
    envelope
        .meta
        .get(META_PLANNED_QUERIES)
        .and_then(|v| v.as_array())
        .map(|list| list.iter().filter_map(|q| q.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// Letters of a word that identify it across its inflected forms.
const QUERY_STEM_CHARS: usize = 5;

/// The words a query searches by: longer than a function word, cut to a stem,
/// lowercased. Numbers stay whole - "art. 31" and "art. 32" are different.
fn query_stems(query: &str) -> std::collections::HashSet<String> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() > 3 || word.chars().any(|c| c.is_ascii_digit()))
        .map(|word| {
            let lower = word.to_lowercase();
            if lower.chars().any(|c| c.is_ascii_digit()) {
                lower
            } else {
                lower.chars().take(QUERY_STEM_CHARS).collect()
            }
        })
        .collect()
}

/// The planner's `{"overview": bool, "queries": [..]}`; an unreadable reply
/// plans nothing and the search runs on the question alone.
pub fn parse_plan(raw: &str) -> (bool, Vec<String>) {
    let Some(plan) = extract_json_object(raw) else {
        return (false, Vec::new());
    };
    let overview = plan.get("overview").and_then(|v| v.as_bool()).unwrap_or(false);
    let queries = plan
        .get("queries")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|q| q.as_str())
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    (overview, queries)
}

/// Turns the planning agent's reply into the search rounds of the loop behind
/// it. One search on the user's own words finds one provision; a question that
/// needs several facts, or is about the documents as a whole, got "I do not
/// know" from fragments that each answered a part of it.
pub struct RagPlanNodeAdapter;

impl RagPlanNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RagPlanNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for RagPlanNodeAdapter {
    fn node_type(&self) -> &str {
        "rag_plan"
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
            .ok_or_else(|| anyhow!("rag_plan: no input edge"))?;
        let mut out: FlowEnvelope = (*input.envelope).clone();
        let (overview, queries) = parse_plan(out.payload.as_text().unwrap_or(""));
        // The planning agent replaced the payload with its plan; the search
        // behind this block starts from what the flow was asked.
        let question = ctx
            .initial_envelope
            .payload
            .as_text()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| anyhow!("rag_plan: the flow was not started with a text question"))?
            .to_string();
        let overview = overview && setting_bool(node, "overview_enabled", true);
        // A question about the collection is answered from the file overview;
        // extra searches only delay it.
        let max_queries = if overview {
            0
        } else {
            setting_usize(node, "max_queries", DEFAULT_PLANNED_QUERIES, 0, 8)
        };
        // A planned query earns its round by looking for something the
        // searches before it did not: a small model restates the question as
        // its first "query", and that round would find the same fragments.
        let mut searched = query_stems(&question);
        let mut planned: Vec<String> = Vec::new();
        for query in queries {
            let query: String = query.chars().take(DEFAULT_MAX_NEXT_QUERY_CHARS).collect();
            let stems = query_stems(&query);
            if planned.len() < max_queries && stems.iter().any(|stem| !searched.contains(stem)) {
                searched.extend(stems);
                planned.push(query);
            }
        }
        out.meta
            .insert(META_PLANNED_QUERIES.to_string(), serde_json::json!(planned));
        if overview {
            out.meta
                .insert(META_OVERVIEW_FOCUS.to_string(), Value::String(question.clone()));
        }
        out.payload = FlowValue::Text(question);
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
    fn json_object_survives_a_surplus_or_missing_closer() {
        let surplus = r#"{"relations":[{"source":"a","relation":"r","target":"b }"}]}}"#;
        let missing = r#"{"relations":[{"source":"a","relation":"r","target":"b"}]"#;
        for raw in [surplus, missing] {
            let value = extract_json_object(raw).expect("repaired");
            assert_eq!(value["relations"].as_array().map(Vec::len), Some(1), "{raw}");
        }
        assert!(extract_json_object(r#"{"relations":[{"source":"a","rel"#).is_none());
    }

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

    // --- parse_judge_verdict -----------------------------------------------

    #[test]
    fn judge_parses_enough_true() {
        let v = parse_judge_verdict(r#"{"enough": true}"#);
        assert!(v.enough);
        assert!(v.next_query.is_none());
    }

    #[test]
    fn judge_parses_next_query_when_not_enough() {
        let v = parse_judge_verdict(r#"{"enough": false, "next_query": "kto był prezesem?"}"#);
        assert!(!v.enough);
        assert_eq!(v.next_query.as_deref(), Some("kto był prezesem?"));
    }

    #[test]
    fn judge_extracts_json_wrapped_in_prose() {
        let v = parse_judge_verdict(
            "Oto mój werdykt:\n```json\n{\"enough\": false, \"next_query\": \"X\"}\n```\nGotowe.",
        );
        assert!(!v.enough);
        assert_eq!(v.next_query.as_deref(), Some("X"));
    }

    #[test]
    fn judge_defaults_to_enough_on_unparseable() {
        // Brak JSON → bezpieczny default „starczy" (kończymy pętlę).
        let v = parse_judge_verdict("nie wiem, może wystarczy");
        assert!(v.enough);
        assert!(v.next_query.is_none());
    }

    #[test]
    fn judge_blank_next_query_is_none() {
        let v = parse_judge_verdict(r#"{"enough": false, "next_query": "   "}"#);
        assert!(!v.enough);
        assert!(v.next_query.is_none(), "pusty next_query → None");
    }

    // --- rag_query_seed -----------------------------------------------------

    #[tokio::test]
    async fn query_seed_first_hop_uses_payload_and_stashes_original() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("oryginalne pytanie".into());
        let out = RagQuerySeedNodeAdapter::new()
            .execute(&node("rag_query_seed"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.payload.as_text(), Some("oryginalne pytanie"));
        assert_eq!(
            out.meta
                .get(META_ORIGINAL_QUESTION)
                .and_then(|v| v.as_str()),
            Some("oryginalne pytanie")
        );
        assert_eq!(
            out.meta.get(META_CURRENT_QUERY).and_then(|v| v.as_str()),
            Some("oryginalne pytanie")
        );
    }

    #[tokio::test]
    async fn query_seed_later_hop_uses_meta_current_query() {
        let mut env = FlowEnvelope::empty();
        // Drugi hop: payload to śmieci po poprzednim output, ale meta niesie
        // pod-pytanie i oryginalne pytanie.
        env.payload = FlowValue::Text("stary output".into());
        env.meta
            .insert(META_ORIGINAL_QUESTION.into(), json!("oryginalne pytanie"));
        env.meta
            .insert(META_CURRENT_QUERY.into(), json!("pod-pytanie hop 2"));
        let out = RagQuerySeedNodeAdapter::new()
            .execute(&node("rag_query_seed"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.payload.as_text(), Some("pod-pytanie hop 2"));
        // Oryginalne pytanie NIE zostaje nadpisane pod-pytaniem.
        assert_eq!(
            out.meta
                .get(META_ORIGINAL_QUESTION)
                .and_then(|v| v.as_str()),
            Some("oryginalne pytanie")
        );
    }

    // --- rag_accumulate -----------------------------------------------------

    #[tokio::test]
    async fn accumulate_grows_across_hops_via_meta() {
        // Hop 1: rag_citations = [d1#0]; brak rag_accumulated.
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
        let acc1 = out1
            .meta
            .get(META_ACCUMULATED)
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(acc1.len(), 1);

        // Hop 2: meta z hopu 1 (akumulacja przetrwała) + nowy cytat [d2#0].
        let mut env2 = out1;
        env2.meta.insert(
            META_CITATIONS.into(),
            json!([{"doc_id": "d2", "chunk_index": 0, "text": "pasaz2", "score": 0.9}]),
        );
        let out2 = RagAccumulateNodeAdapter::new()
            .execute(&node("rag_accumulate"), &[input(env2)], &stub_ctx())
            .await
            .unwrap();
        let acc2 = out2
            .meta
            .get(META_ACCUMULATED)
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(acc2.len(), 2, "akumulacja rośnie między hopami");
        // Payload to kontekst dla sędziego - zawiera pytanie i oba pasaże.
        let ctx_text = out2.payload.as_text().unwrap();
        assert!(ctx_text.contains("Pytanie: Q"));
        assert!(ctx_text.contains("pasaz1") && ctx_text.contains("pasaz2"));
    }

    // --- rag_judge ----------------------------------------------------------

    #[tokio::test]
    async fn judge_sets_harness_done_when_enough() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text(r#"{"enough": true}"#.into());
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            out.meta.get(LOOP_SHOULD_EXIT_META).and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[tokio::test]
    async fn judge_sets_next_query_when_not_enough() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text(r#"{"enough": false, "next_query": "dalej"}"#.into());
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            out.meta.get(LOOP_SHOULD_EXIT_META),
            Some(&json!(false)),
            "pętla trwa"
        );
        assert_eq!(
            out.meta.get(META_CURRENT_QUERY).and_then(|v| v.as_str()),
            Some("dalej")
        );
    }

    #[tokio::test]
    async fn judge_repeating_a_searched_query_ends_the_loop() {
        let mut env = FlowEnvelope::empty();
        env.meta
            .insert(META_CURRENT_QUERY.into(), json!("Cennik  licencji"));
        env.payload =
            FlowValue::Text(r#"{"enough": false, "next_query": "cennik licencji"}"#.into());
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.meta.get(LOOP_SHOULD_EXIT_META), Some(&json!(true)));

        // A different sub-question still opens another round, and the query it
        // replaces is remembered for the rounds after it.
        let mut env = FlowEnvelope::empty();
        env.meta
            .insert(META_CURRENT_QUERY.into(), json!("cennik licencji"));
        env.payload = FlowValue::Text(r#"{"enough": false, "next_query": "plany cenowe"}"#.into());
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.meta.get(LOOP_SHOULD_EXIT_META), Some(&json!(false)));
        assert_eq!(out.meta.get(META_CURRENT_QUERY), Some(&json!("plany cenowe")));
        assert_eq!(
            out.meta.get(META_ASKED_QUERIES),
            Some(&json!(["cennik licencji"]))
        );
    }

    #[tokio::test]
    async fn judge_caps_next_query_length() {
        // Sędzia (potencjalnie prompt-injected) zwraca olbrzymie pod-pytanie -
        // adapter przycina je do DEFAULT_MAX_NEXT_QUERY_CHARS przed zapisem do meta.
        let long = "a".repeat(DEFAULT_MAX_NEXT_QUERY_CHARS + 500);
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text(json!({"enough": false, "next_query": long}).to_string());
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            out.meta.get(LOOP_SHOULD_EXIT_META),
            Some(&json!(false)),
            "pętla trwa"
        );
        let next = out
            .meta
            .get(META_CURRENT_QUERY)
            .and_then(|v| v.as_str())
            .unwrap();
        assert_eq!(
            next.chars().count(),
            DEFAULT_MAX_NEXT_QUERY_CHARS,
            "next_query przycięty do twardego capa"
        );
    }

    #[tokio::test]
    async fn judge_empty_next_query_ends_loop() {
        // Brak sensownego pod-pytania (po trim puste) → kończymy pętlę zamiast
        // odpalać kolejny hop z pustym zapytaniem.
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text(r#"{"enough": false, "next_query": "   "}"#.into());
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            out.meta.get(LOOP_SHOULD_EXIT_META).and_then(|v| v.as_bool()),
            Some(true),
            "pusty next_query → harness_done"
        );
        assert!(
            out.meta.get(META_CURRENT_QUERY).is_none(),
            "brak pod-pytania w meta"
        );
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
        // Payload to werdykt sędziego - finalize go nadpisuje kontekstem.
        env.payload = FlowValue::Text(r#"{"enough": true}"#.into());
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

    #[tokio::test]
    async fn judge_verdict_drops_the_judge_turn_from_the_conversation() {
        use crate::flow_engine::envelope::ChatMessage;
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text(r#"{"enough": true}"#.into());
        env.context.messages = vec![
            ChatMessage::user("context for the judge"),
            ChatMessage::assistant(r#"{"enough": true}"#),
        ];
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert!(out.context.messages.is_empty());
    }

    #[test]
    fn judge_parses_an_overview_request() {
        let v = parse_judge_verdict(r#"{"enough": false, "overview": true, "focus": "decyzje"}"#);
        assert!(!v.enough);
        assert_eq!(v.overview.as_deref(), Some("decyzje"));
        assert!(parse_judge_verdict(r#"{"enough": true}"#)
            .overview
            .is_none());
    }

    #[tokio::test]
    async fn judge_overview_request_continues_the_loop_once() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text(r#"{"enough": false, "overview": true}"#.into());
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert!(out.meta.contains_key(META_OVERVIEW_FOCUS));
        assert_eq!(out.meta.get(LOOP_SHOULD_EXIT_META), Some(&json!(false)));

        // After the overview ran, asking again ends the loop instead of repeating it.
        let mut again = FlowEnvelope::empty();
        again.payload = FlowValue::Text(r#"{"enough": false, "overview": true}"#.into());
        again
            .meta
            .insert(META_OVERVIEW_DONE.into(), Value::Bool(true));
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(again)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.meta.get(LOOP_SHOULD_EXIT_META), Some(&Value::Bool(true)));
    }

    #[tokio::test]
    async fn overview_is_a_pass_through_without_a_request() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("context".into());
        let out = RagOverviewNodeAdapter::new()
            .execute(&node("rag_overview"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(out.payload.as_text(), Some("context"));
        assert!(!out.meta.contains_key(META_OVERVIEW_DONE));
    }

    #[test]
    fn project_scope_resolves_only_the_project_prefix() {
        assert_eq!(project_id_from_scope("ps-abc"), Some("abc"));
        assert_eq!(project_id_from_scope("addon-1"), None);
    }

    // --- walidacja flow JSON (R1-R10) --------------------------------------

    /// Flow wyszukiwania RAG musi przejść pełną
    /// walidację R1–R10 z rejestrem wszystkich adapterów (w tym nowych węzłów
    /// multi-hop). To strażnik kontraktu: flow nie wejdzie do produkcji
    /// (register_engine_flows woła tę samą `validate`), jeśli kształt jest zły.
    fn validate_flow_json(
        json: &str,
    ) -> Result<(), crate::flow_engine::validation::FlowValidationError> {
        let def: crate::flow_engine::types::FlowDefinition =
            serde_json::from_str(json).expect("flow JSON parsuje się do FlowDefinition");
        let registry = crate::flow_engine::dispatcher::build_registry_for_test();
        crate::flow_engine::validation::validate(&def, &registry)
    }

    #[test]
    fn outer_query_flow_validates() {
        let json = include_str!("../../../flows/rag/query.flow.json");
        validate_flow_json(json).expect("outer query.flow.json musi przejść R1-R10");
    }

    #[test]
    fn ingest_flow_validates() {
        let json = include_str!("../../../flows/rag/ingest.flow.json");
        validate_flow_json(json).expect("ingest.flow.json musi przejść R1-R10");
    }

    /// Outer flow naprawdę używa loop block wskazującego ciało przez STAŁE
    /// `body_flow_id` i `max_iterations` <= twardego capu (anti-DoS). Asercja na
    /// realnej konfiguracji, nie na opisie.
    ///
    /// `body_flow_engine_id` byłby tu błędem: składa nazwę `{addon}:{local}` i
    /// wymaga `ctx.addon_id`, więc dla wołającego spoza addona (projekt) nigdy by
    /// się nie rozwiązał.
    /// The search loop is an inline region: its verdict block ends it, and
    /// the round budget sits on the region's first block where the builder
    /// shows it.
    #[test]
    fn search_loop_is_a_gated_region_with_a_capped_round_budget() {
        let json = include_str!("../../../flows/rag/query.flow.json");
        let def: crate::flow_engine::types::FlowDefinition = serde_json::from_str(json).unwrap();
        assert!(def.nodes.iter().all(|n| n.node_type != "loop"));
        assert!(def
            .nodes
            .iter()
            .filter(|n| n.region.as_deref() == Some("retrieval"))
            .any(|n| crate::flow_engine::cache::is_loop_gate(&n.node_type)));
        let back = def
            .edges
            .iter()
            .find(|e| e.kind.as_deref() == Some("loop_back"))
            .expect("the region has a back edge");
        let entry = def.nodes.iter().find(|n| n.id == back.to).unwrap();
        assert_eq!(entry.node_type, "rag_query_seed");
        let max_rounds = entry
            .config
            .get("loop_max_iterations")
            .and_then(|v| v.as_u64())
            .expect("the entry block carries the round budget");
        assert!((1..=4).contains(&max_rounds), "round budget: {max_rounds}");
    }

    #[tokio::test]
    async fn judge_ends_loop_when_not_enough_but_no_next_query() {
        // „not enough" bez next_query nie może pętlić w kółko - kończymy.
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text(r#"{"enough": false}"#.into());
        let out = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(env)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            out.meta.get(LOOP_SHOULD_EXIT_META).and_then(|v| v.as_bool()),
            Some(true)
        );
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
            json!({"doc_id": "project-files", "chunk_index": 0, "text": "lista", "path": "Pliki projektu"}),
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
        assert!(!files.contains("Pliki projektu"));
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

    /// Outside a project scope no summary can be read: the files are still
    /// listed, bare, and the section is kept for the figure check.
    #[tokio::test]
    async fn finalize_lists_the_files_without_a_project_and_keeps_the_section() {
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
    #[test]
    fn a_rejected_answer_is_read_from_the_verifiers_reply() {
        assert_eq!(parse_answer_verdict(r#"{"errors": []}"#), None);
        assert_eq!(
            parse_answer_verdict(
                "```json\n{\"errors\": [\"F7 to inna ustawa.\", \"Brak kwoty w F2.\"], \"query\": \"skala 2021\"}\n```"
            ),
            Some(AnswerRejection {
                reason: "F7 to inna ustawa. Brak kwoty w F2.".to_string(),
                query: Some("skala 2021".to_string()),
            })
        );
        assert_eq!(parse_answer_verdict("nie wiem"), None);
        assert_eq!(parse_answer_verdict(r#"{"query": "brak pola"}"#), None);
    }

    #[tokio::test]
    async fn the_verifier_is_given_the_answer_with_only_the_fragments_it_cites() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("Stawka wynosi 12% [F2].".into());
        env.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Jaka stawka?"));
        env.meta.insert(
            META_CITATIONS.into(),
            json!([
                {"doc_id": "a", "chunk_index": 0, "path": "a.pdf", "text": "nie na temat"},
                {"doc_id": "b", "chunk_index": 1, "path": "b.pdf", "text": "Podatek wynosi 12%."},
            ]),
        );
        let mut check = node("rag_answer_check");
        check.config = json!({"rejected_notice": "Odrzucono: {reason}"});
        let seeded = RagAnswerCheckNodeAdapter::new()
            .execute(&check, &[input(env)], &stub_ctx())
            .await
            .unwrap();
        let text = seeded.payload.as_text().unwrap().to_string();
        assert!(text.contains("Pytanie: Jaka stawka?") && text.contains("Stawka wynosi 12% [F2]."));
        assert!(text.contains("=== Fragment [F2] - plik: b.pdf ===\nPodatek wynosi 12%."));
        assert!(!text.contains("nie na temat"));

        let mut replied = seeded;
        replied.payload = FlowValue::Text(r#"{"errors": ["zły dokument"]}"#.into());
        let judged = RagAnswerVerdictNodeAdapter::new()
            .execute(&node("rag_answer_verdict"), &[input(replied)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            judged.meta.get(META_ANSWER_REJECTED).and_then(|v| v.as_str()),
            Some("Odrzucono: zły dokument")
        );
        // Nothing to look up was named, so the repair round asks the question again.
        assert_eq!(
            judged.meta.get(META_CURRENT_QUERY).and_then(|v| v.as_str()),
            Some("Jaka stawka?")
        );

        // The second answer passes the same block: it becomes the stored
        // answer and starts with no verdict against it.
        let mut second = judged;
        second.payload = FlowValue::Text("Stawka wynosi 12% [F2].".into());
        let rechecked = RagAnswerCheckNodeAdapter::new()
            .execute(&check, &[input(second)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            rechecked.meta.get(META_ANSWER_REPAIRED).and_then(|v| v.as_str()),
            Some("Stawka wynosi 12% [F2].")
        );
        assert!(!rechecked.meta.contains_key(META_ANSWER_REJECTED));
    }

    #[test]
    fn a_plan_is_read_and_an_unreadable_one_plans_nothing() {
        assert_eq!(
            parse_plan(r#"{"overview": true, "queries": ["stawka podatku liniowego", " "]}"#),
            (true, vec!["stawka podatku liniowego".to_string()])
        );
        assert_eq!(parse_plan("nie wiem"), (false, Vec::new()));
    }

    #[tokio::test]
    async fn planned_queries_are_searched_before_the_judge_may_end_the_loop() {
        let mut ctx = stub_ctx();
        let mut asked = FlowEnvelope::empty();
        asked.payload = FlowValue::Text("Ile zapłacę podatku?".into());
        ctx.initial_envelope = Arc::new(asked);
        let mut plan = FlowEnvelope::empty();
        plan.payload = FlowValue::Text(
            r#"{"overview": false, "queries": ["ile zapłacę podatku", "stawka podatku liniowego", "składka zdrowotna"]}"#.into(),
        );
        let planned = RagPlanNodeAdapter::new()
            .execute(&node("rag_plan"), &[input(plan)], &ctx)
            .await
            .unwrap();
        // The first query only restates the question and is not searched again.
        assert_eq!(planned.payload.as_text(), Some("Ile zapłacę podatku?"));
        assert_eq!(planned_queries(&planned), vec!["stawka podatku liniowego", "składka zdrowotna"]);

        let mut round = planned;
        round.meta.insert(META_ORIGINAL_QUESTION.into(), json!("Ile zapłacę?"));
        round.meta.insert(META_CURRENT_QUERY.into(), json!("Ile zapłacę?"));
        round.payload = FlowValue::Text(r#"{"enough": true}"#.into());
        let judged = RagJudgeNodeAdapter::new()
            .execute(&node("rag_judge"), &[input(round)], &stub_ctx())
            .await
            .unwrap();
        assert_eq!(
            judged.meta.get(META_CURRENT_QUERY).and_then(|v| v.as_str()),
            Some("stawka podatku liniowego")
        );
        assert_eq!(judged.meta.get(LOOP_SHOULD_EXIT_META), Some(&Value::Bool(false)));
        assert_eq!(planned_queries(&judged), vec!["składka zdrowotna"]);
    }
}
