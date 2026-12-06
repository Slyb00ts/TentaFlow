// =============================================================================
// Plik: flow_engine/node_adapters/vector.rs
// Opis: VectorNodeAdapter (NODE_TYPE="vector") - węzeł flow upsert/search/hybrid
//       nad `NamespaceManager` z `ctx.vectors`, scoped do (org, addon_instance,
//       namespace). The owner is the knowledge source Core bound to the run or
//       the calling addon instance (`ExecutionContext::storage_scope`); with
//       neither the block refuses instead of touching someone else's space.
// Przykład: node config {"op":"search","namespace":"passages","dim":4,"top_k":10}
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{ChatMessage, FinishReason, FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::model_call::{self, ChatCall};
use crate::flow_engine::node_adapters::{
    block_agent_named, setting_bool, setting_usize, BlockAgent,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::knowledge::{KnowledgeScope, KnowledgeSet, PROJECT_ID_KEY, PROJECT_NAME_KEY};
use crate::services::vector::backend::{Field, FieldSpec, Fusion, Metric, SparseVector};
use tentaflow_sdk_spec::{FieldType, FieldValue, Filter};

const NODE_TYPE: &str = "vector";

/// Block setting: a search adds the TentaGraf's list to the fusion when the
/// run's knowledge source has the switch on.
const TENTAGRAF_SETTING: &str = "tentagraf";

/// Block setting: the agent that filters the candidate facts; absent = the
/// built-in filter prompt.
const TENTAGRAF_FILTER_AGENT_SETTING: &str = "tentagraf_filter_agent_id";

/// Block setting: weight of the TentaGraf list in the fusion.
const TENTAGRAF_WEIGHT_SETTING: &str = "tentagraf_weight";

/// Key of a search hit the TentaGraf ranked: its 1-based place in the graph's
/// passage list. The reranker reserves context slots by it; a hit the graph
/// did not rank, or a search without the graph, carries no such key.
pub(crate) const HIT_GRAPH_RANK: &str = "graph_rank";

/// `meta["tentagraf_skipped"]` of a run whose knowledge source has the
/// TentaGraf search switch on while no search block of its flow takes part:
/// without it a flow saved before the block learned the setting would ignore
/// the switch in silence.
pub(crate) const TENTAGRAF_SKIPPED_FLOW_WITHOUT: &str = "flow_without_tentagraf";

/// Whether `node` is a search block that adds the TentaGraf's list when the
/// run's knowledge source has the switch on.
pub(crate) fn searches_with_tentagraf(node: &FlowNode) -> bool {
    node.node_type == NODE_TYPE
        && node.config.get("op").and_then(|v| v.as_str()) == Some("search")
        && setting_bool(node, TENTAGRAF_SETTING, false)
}

/// Says in `initial.meta` that the TentaGraf will not be searched although the
/// run's knowledge source asks for it, because no block of `nodes` takes part.
/// A run without a knowledge source, one that writes (an ingest) or one whose
/// source has the switch off is left as it is.
pub(crate) fn note_flow_without_tentagraf(
    nodes: &[FlowNode],
    knowledge: Option<&KnowledgeScope>,
    initial: &mut FlowEnvelope,
) {
    let wants_graph = knowledge.is_some_and(|source| {
        source.tentagraf_search()
            && source.access() == crate::services::knowledge::KnowledgeAccess::Read
    });
    if wants_graph && !nodes.iter().any(searches_with_tentagraf) {
        initial.meta.insert(
            "tentagraf_skipped".into(),
            serde_json::json!(TENTAGRAF_SKIPPED_FLOW_WITHOUT),
        );
    }
}

/// Weight of the TentaGraf list next to dense and words (1 each) until a
/// measurement says otherwise.
const DEFAULT_TENTAGRAF_WEIGHT: f64 = 0.5;

/// Model of the filter when neither its agent nor the source names one.
const DEFAULT_FILTER_MODEL: &str = "rag-llm";

const DEFAULT_FILTER_TIMEOUT_SECS: usize = 120;

/// Where a TentaGraf search runs and what its hits must carry.
struct TentaGrafSearch<'a> {
    org: &'a str,
    scope: &'a str,
    namespace: &'a str,
    question: &'a str,
    query: &'a [f32],
    /// Model that embedded `query` (stamped by the `embeddings` block); a
    /// question of unknown origin is not compared with the graph's vectors.
    query_model: Option<&'a str>,
    top_k: usize,
    filter: Option<&'a Filter>,
    output_fields: &'a [String],
}

/// What one search asks of a store, the same for every store of a set.
struct StoreSearch<'a> {
    namespace: &'a str,
    top_k: usize,
    query: &'a [f32],
    filter: Option<&'a Filter>,
    output_fields: &'a [String],
    /// The question's text, for the word search and the TentaGraf.
    question: Option<&'a str>,
}

/// A search hit with its 1-based place in the TentaGraf's passage list of its
/// own store; `None` when the graph did not rank it or took no part. Kept
/// beside the hit, not keyed by `ref_id`, because a search over several
/// sources returns the same id from different projects. `pinned` marks a
/// fragment the question pointed at by name (a place or a file): it heads the
/// merged list of a search over several sources too.
struct RankedHit {
    hit: crate::services::vector::backend::SearchHit,
    graph_rank: Option<usize>,
    pinned: bool,
}

/// Counter keys of the TentaGraf list that a search over several sources sums.
const TENTAGRAF_COUNTERS: [&str; 4] = [
    "tentagraf_candidates",
    "tentagraf_facts",
    "tentagraf_passages",
    "tentagraf_passages_missing",
];

/// The TentaGraf's meta of a search over several sources: the counters summed
/// over the sources and the reason each skipped source gave, by its name.
#[derive(Default)]
struct GraphReport {
    counters: std::collections::BTreeMap<&'static str, u64>,
    skipped: serde_json::Map<String, serde_json::Value>,
}

impl GraphReport {
    fn add(&mut self, label: &str, source: &FlowEnvelope) {
        for key in TENTAGRAF_COUNTERS {
            if let Some(n) = source.meta.get(key).and_then(|v| v.as_u64()) {
                *self.counters.entry(key).or_default() += n;
            }
        }
        if let Some(reason) = source.meta.get("tentagraf_skipped") {
            self.skipped.insert(label.to_string(), reason.clone());
        }
    }

    fn write(self, out: &mut FlowEnvelope) {
        for (key, n) in self.counters {
            out.meta.insert(key.to_string(), serde_json::json!(n));
        }
        if !self.skipped.is_empty() {
            out.meta.insert(
                "tentagraf_skipped".into(),
                serde_json::Value::Object(self.skipped),
            );
        }
    }
}

/// Marks a hit with the knowledge source it came from: the project's id and
/// name join the fields of the index, so the reranker, the context and the
/// citations each know which project a fragment belongs to.
fn tag_source(hit: &mut crate::services::vector::backend::SearchHit, source: &KnowledgeScope) {
    hit.fields.retain(|f| f.name != PROJECT_ID_KEY && f.name != PROJECT_NAME_KEY);
    hit.fields.push(Field {
        name: PROJECT_ID_KEY.to_string(),
        value: FieldValue::Str(source.source_id().to_string()),
    });
    hit.fields.push(Field {
        name: PROJECT_NAME_KEY.to_string(),
        value: FieldValue::Str(source.label().to_string()),
    });
}

/// One list out of the lists of several sources, `top_k` long.
///
/// Scores of different collections are not one scale, so the lists are fused
/// by rank: reciprocal rank fusion with equal weights over lists that share no
/// fragment orders them by their rank in their own source, the sources' order
/// breaking ties - the best of each source before the second best of any. That
/// is also the floor every source with hits gets: its best fragment stands
/// among the first ones whenever `top_k` covers the sources. Past this point
/// the reranker orders the fragments by one model's score, comparable across
/// sources, and may leave a source out of the answer's context; a floor there
/// would push an unrelated project's weakest fragment into every answer.
///
/// A hit leaves with the distance its fused score gives against the best one,
/// the scale `search_namespace` returns.
///
/// Fragments a question named (`pinned`) come before all the others, merged
/// the same way among themselves: a project whose file the question names
/// must not wait behind the best fragment of every other project.
fn merge_source_lists(lists: Vec<Vec<RankedHit>>, top_k: usize) -> Vec<RankedHit> {
    let (pinned, rest): (Vec<_>, Vec<_>) = lists
        .into_iter()
        .map(|list| list.into_iter().partition::<Vec<_>, _>(|hit| hit.pinned))
        .unzip();
    let mut merged = interleave_by_rank(pinned, top_k);
    let room = top_k - merged.len();
    merged.extend(interleave_by_rank(rest, room));
    merged
}

fn interleave_by_rank(lists: Vec<Vec<RankedHit>>, top_k: usize) -> Vec<RankedHit> {
    let rank_constant = f64::from(crate::services::vector::doc_vectors::RRF_RANK_CONSTANT);
    let best = 1.0 / (rank_constant + 1.0);
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    let mut merged = Vec::with_capacity(top_k);
    let mut rank = 0usize;
    while merged.len() < top_k {
        rank += 1;
        let mut advanced = false;
        for list in lists.iter_mut() {
            let Some(mut hit) = list.next() else {
                continue;
            };
            advanced = true;
            let fused = 1.0 / (rank_constant + rank as f64);
            hit.hit.score = (1.0 - fused / best) as f32;
            merged.push(hit);
            if merged.len() == top_k {
                break;
            }
        }
        if !advanced {
            break;
        }
    }
    merged
}

/// The run's model dispatcher as the TentaGraf filter: one call, logged as a
/// step of the block.
struct FilterCall<'a> {
    node: &'a FlowNode,
    envelope: &'a FlowEnvelope,
    ctx: &'a ExecutionContext,
    call: ChatCall,
}

#[async_trait]
impl crate::services::tentagraf::retrieve::FilterModel for FilterCall<'_> {
    async fn complete(
        &self,
        turns: &[crate::services::tentagraf::ChatTurn],
    ) -> Result<crate::services::tentagraf::ChatReply> {
        use crate::services::tentagraf::ChatRole;
        let messages = turns
            .iter()
            .map(|turn| match turn.role {
                ChatRole::System => ChatMessage::system(turn.content.as_str()),
                ChatRole::User => ChatMessage::user(turn.content.as_str()),
                ChatRole::Assistant => ChatMessage::assistant(turn.content.as_str()),
            })
            .collect();
        let response = model_call::chat(
            self.node,
            self.envelope,
            self.ctx,
            format!("{}/tentagraf_filter", self.node.id),
            "tentagraf_filter",
            &self.call,
            messages,
        )
        .await?;
        Ok(crate::services::tentagraf::ChatReply {
            text: response.content,
            truncated: response.finish_reason == FinishReason::Length,
        })
    }
}

/// Twardy cap na `top_k` - lustro `MAX_SEARCH_K` z host-fn wektorowych. `top_k`
/// ponad to jest odrzucane (a nie cicho capowane), żeby flow nie maskował błędu
/// konfiguracji.
const MAX_TOP_K: u32 = 1000;

/// Bezpieczna konwersja JSON-owego ref_id na `u64`. JSON number > i64::MAX nie
/// panikuje (bug 1 z review codex: `is_u64()` + `as_i64().unwrap()`), zwraca
/// błąd z kontekstem. `ref_id == 0` odrzucamy TU, w fazie 1 walidacji - backend
/// zvec też je odrzuca, ale dopiero przy zapisie (faza 2), więc bez tego sprawdzenia
/// zły `ref_id=0` w środku batcha pozwoliłby zapisać wcześniejsze itemy zanim padnie
/// (częściowy zapis łamie inwariant „waliduj wszystko przed jakimkolwiek zapisem").
fn parse_ref_id(v: &serde_json::Value, ctx: &str) -> Result<u64> {
    let id = v
        .as_u64()
        .ok_or_else(|| anyhow!("vector adapter: {ctx}: ref_id musi być nieujemną liczbą całkowitą <= u64::MAX, dostał {v}"))?;
    if id == 0 {
        return Err(anyhow!(
            "vector adapter: {ctx}: ref_id musi być > 0 (0 jest zarezerwowane)"
        ));
    }
    Ok(id)
}

/// Bezpieczna konwersja `u64 → u32` z walidacją zakresu PRZED rzutowaniem (bug 2
/// i 3 z review: `u64 as u32` zawijał np. 4294967297 → 1).
fn u64_to_u32(n: u64, what: &str) -> Result<u32> {
    u32::try_from(n).map_err(|_| {
        anyhow!(
            "vector adapter: {what}={n} poza zakresem u32 (max {})",
            u32::MAX
        )
    })
}

/// Most fragments a search adds for the places its question names.
const MAX_LOOKUP_PLACES: usize = 20;
/// Documents read for a named place: the ones the search itself ranked first.
const MAX_LOOKUP_DOCUMENTS: usize = 4;

/// Shortest file stem a question may name without its extension. A stem must
/// also hold something besides letters ("umowa-2024", "raport_q3"): a stem
/// that is a plain word ("regulamin") names a subject in a question as often
/// as it names the file.
const MIN_NAMED_STEM_CHARS: usize = 6;

/// The ids of the files `question` names, by their whole name or by their
/// name without the extension, standing as a word of their own; at most
/// `MAX_LOOKUP_DOCUMENTS`, the longest names first, so "umowa-2024-aneks.pdf"
/// is preferred to "umowa-2024.pdf" when the question names the first.
fn files_named(question: &str, files: &[(String, String)]) -> Vec<String> {
    let question = question.to_lowercase();
    let mut named: Vec<(usize, &str)> = Vec::new();
    for (file_id, path) in files {
        let name = path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(path)
            .to_lowercase();
        let stem = name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(&name);
        let hit = stands_alone(&question, &name)
            || (stem.chars().count() >= MIN_NAMED_STEM_CHARS
                && !stem.chars().all(char::is_alphabetic)
                && stands_alone(&question, stem));
        if hit {
            named.push((name.chars().count(), file_id));
        }
    }
    named.sort_by(|a, b| b.0.cmp(&a.0));
    named
        .into_iter()
        .take(MAX_LOOKUP_DOCUMENTS)
        .map(|(_, id)| id.to_string())
        .collect()
}

/// `needle` occurs in `text` with no more name glued to either end: neither a
/// letter or digit nor a `-`/`_` joining one ("umowa-2024" inside
/// "umowa-2024-aneks" is part of another name).
fn stands_alone(text: &str, needle: &str) -> bool {
    fn glued(mut next: impl Iterator<Item = char>) -> bool {
        match next.next() {
            Some(c) if c.is_alphanumeric() => true,
            Some('-' | '_') => next.next().is_some_and(char::is_alphanumeric),
            _ => false,
        }
    }
    if needle.is_empty() {
        return false;
    }
    text.match_indices(needle).any(|(at, _)| {
        !glued(text[..at].chars().rev()) && !glued(text[at + needle.len()..].chars())
    })
}

pub struct VectorNodeAdapter;

impl VectorNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// Wybiera `op` z node.config (wymagane). `upsert`|`search`|`hybrid`.
    fn pick_op(node: &FlowNode) -> Result<&str> {
        node.config
            .get("op")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!("vector adapter: brak wymaganego 'op' (upsert|search|hybrid) w node.config")
            })
    }

    /// Namespace z node.config (wymagane).
    fn pick_namespace(node: &FlowNode) -> Result<String> {
        node.config
            .get("namespace")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow!("vector adapter: brak wymaganego 'namespace' w node.config"))
    }

    /// Metric z node.config (domyślnie cosine). Nieznana wartość → błąd.
    fn pick_metric(node: &FlowNode) -> Result<Metric> {
        match node.config.get("metric").and_then(|v| v.as_str()) {
            None => Ok(Metric::Cosine),
            Some(s) => Metric::parse(s).ok_or_else(|| {
                anyhow!("vector adapter: nieznana metryka '{s}' (cosine|euclidean|dot)")
            }),
        }
    }

    /// Parsuje listę typowanych pól metadanych z JSON `[{name,value}]`. Typ
    /// wyprowadzamy z JSON-owej wartości (str/int/float/bool). >i64::MAX dla int
    /// → traktujemy jako float (serde_json zwraca u64), bo `FieldValue::Int` to
    /// i64; zachowanie spójne z host-fn (bez panika).
    fn parse_fields(v: Option<&serde_json::Value>) -> Result<(Vec<FieldSpec>, Vec<Field>)> {
        let Some(arr) = v.and_then(|v| v.as_array()) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let mut specs = Vec::with_capacity(arr.len());
        let mut values = Vec::with_capacity(arr.len());
        for (i, item) in arr.iter().enumerate() {
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("vector adapter: field[{i}] brak 'name'"))?
                .to_string();
            let raw = item
                .get("value")
                .ok_or_else(|| anyhow!("vector adapter: field[{i}] brak 'value'"))?;
            let (field_type, value) = json_to_field_value(raw, i)?;
            let indexed = item
                .get("indexed")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            specs.push(FieldSpec {
                name: name.clone(),
                field_type,
                indexed,
            });
            values.push(Field { name, value });
        }
        Ok((specs, values))
    }

    /// Parsuje sparse vector `{indices:[u32], values:[f32]}`. Każdy index
    /// walidowany do zakresu u32 PRZED rzutowaniem (bug 2: `u64 as u32` bez
    /// kontroli zakresu). Długości muszą być równe.
    fn parse_sparse(v: Option<&serde_json::Value>) -> Result<Option<SparseVector>> {
        let Some(obj) = v else {
            return Ok(None);
        };
        let indices_raw = obj
            .get("indices")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("vector adapter: sparse: brak 'indices' (tablica)"))?;
        let values_raw = obj
            .get("values")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("vector adapter: sparse: brak 'values' (tablica)"))?;
        if indices_raw.len() != values_raw.len() {
            return Err(anyhow!(
                "vector adapter: sparse: indices ({}) i values ({}) mają różną długość",
                indices_raw.len(),
                values_raw.len()
            ));
        }
        let mut indices = Vec::with_capacity(indices_raw.len());
        for (i, idx) in indices_raw.iter().enumerate() {
            let n = idx.as_u64().ok_or_else(|| {
                anyhow!("vector adapter: sparse.indices[{i}] nie jest liczbą całkowitą >= 0")
            })?;
            indices.push(u64_to_u32(n, &format!("sparse.indices[{i}]"))?);
        }
        let mut values = Vec::with_capacity(values_raw.len());
        for (i, val) in values_raw.iter().enumerate() {
            let f = val
                .as_f64()
                .ok_or_else(|| anyhow!("vector adapter: sparse.values[{i}] nie jest liczbą"))?;
            values.push(f as f32);
        }
        Ok(Some(SparseVector { indices, values }))
    }

    /// `top_k` z node.config (priorytet), fallback do `envelope.meta["top_k"]`
    /// (RAG E2.0 - addon przeprowadza top_k przez options llm_generate), na
    /// końcu domyślne 10. Walidacja zakresu (1..=MAX_TOP_K) PRZED rzutowaniem na
    /// u32 (bug 3: 4294967297 zawijał do 1). Wartość z meta JEST capowana do
    /// MAX_TOP_K (a nie odrzucana), bo to podpowiedź addona, nie ręczna
    /// konfiguracja operatora - addon nie powinien wywrócić retrievalu zbyt
    /// dużym top_k; node.config nadal odrzuca poza-zakresową wartość operatora.
    fn parse_top_k(node: &FlowNode, envelope: &FlowEnvelope) -> Result<usize> {
        if let Some(raw) = node.config.get("top_k").and_then(|v| v.as_u64()) {
            let k = u64_to_u32(raw, "top_k")?;
            if k == 0 || k > MAX_TOP_K {
                return Err(anyhow!(
                    "vector adapter: top_k={k} poza zakresem 1..={MAX_TOP_K}"
                ));
            }
            return Ok(k as usize);
        }
        if let Some(raw) = envelope.meta.get("top_k").and_then(|v| v.as_u64()) {
            let k = (raw.clamp(1, MAX_TOP_K as u64)) as u32;
            return Ok(k as usize);
        }
        Ok(10)
    }

    /// Filtr po kolekcji z `envelope.meta["collection_id"]` (RAG E2.0). Gdy
    /// obecny, retrieval jest twardo ograniczony do tej kolekcji w przestrzeni
    /// instancji - bez tego pasaże innych kolekcji tej samej instancji
    /// wyciekałyby do odpowiedzi (izolacja per-kolekcja). Łączymy go z filtrem
    /// z node.config przez `And` (oba muszą być spełnione). Brak collection_id w
    /// meta => zwraca filtr z node.config bez zmian (search po całej instancji).
    fn merge_collection_filter(
        config_filter: Option<Filter>,
        envelope: &FlowEnvelope,
    ) -> Option<Filter> {
        let collection = envelope
            .meta
            .get("collection_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        match (collection, config_filter) {
            (Some(cid), Some(cfg)) => Some(Filter::And(vec![
                Filter::Eq(
                    "collection_id".to_string(),
                    FieldValue::Str(cid.to_string()),
                ),
                cfg,
            ])),
            (Some(cid), None) => Some(Filter::Eq(
                "collection_id".to_string(),
                FieldValue::Str(cid.to_string()),
            )),
            (None, cfg) => cfg,
        }
    }

    /// Fuzja dla hybrid: `{"rrf": k}` albo `{"weighted":[dense,sparse]}`.
    /// Domyślnie `Rrf(60)`. `rrf` walidowany do zakresu u32 PRZED rzutowaniem
    /// (bug 3: `u64 as u32` przed walidacją).
    fn parse_fusion(node: &FlowNode) -> Result<Fusion> {
        let Some(f) = node.config.get("fusion") else {
            return Ok(Fusion::Rrf(60));
        };
        if let Some(k) = f.get("rrf").and_then(|v| v.as_u64()) {
            return Ok(Fusion::Rrf(u64_to_u32(k, "fusion.rrf")?));
        }
        if let Some(w) = f.get("weighted").and_then(|v| v.as_array()) {
            if w.len() != 2 {
                return Err(anyhow!(
                    "vector adapter: fusion.weighted musi mieć 2 elementy [dense, sparse]"
                ));
            }
            let dense = w[0]
                .as_f64()
                .ok_or_else(|| anyhow!("vector adapter: fusion.weighted[0] nie jest liczbą"))?
                as f32;
            let sparse = w[1]
                .as_f64()
                .ok_or_else(|| anyhow!("vector adapter: fusion.weighted[1] nie jest liczbą"))?
                as f32;
            return Ok(Fusion::Weighted(dense, sparse));
        }
        Err(anyhow!(
            "vector adapter: fusion musi być {{\"rrf\": k}} albo {{\"weighted\": [d, s]}}"
        ))
    }

    /// Wyciąga dense query z payload: `FlowValue::Embedding` albo
    /// `FlowValue::Json{vector|query|embedding:[f32]}`.
    fn query_vector(envelope: &FlowEnvelope) -> Result<Vec<f32>> {
        match &envelope.payload {
            FlowValue::Embedding(v) => Ok(v.clone()),
            FlowValue::Json(obj) => obj
                .get("vector")
                .or_else(|| obj.get("query"))
                .or_else(|| obj.get("embedding"))
                .and_then(|v| v.as_array())
                .map(|arr| json_f32_array(arr))
                .transpose()?
                .ok_or_else(|| {
                    anyhow!("vector adapter: search: payload Json bez 'vector'/'query'/'embedding' (tablica f32)")
                }),
            other => Err(anyhow!(
                "vector adapter: search: payload musi być Embedding albo Json, dostał {}",
                other.kind()
            )),
        }
    }

    /// Op upsert: czyta `items:[{ref_id,vector,fields?,sparse?}]` z payload Json.
    /// WALIDACJA-PRZED-ZAPISEM (bug 4): wszystkie itemy (w tym ref_id, długości,
    /// zakresy) parsujemy i sprawdzamy PRZED jakimkolwiek zapisem do backendu;
    /// dopiero potem upsertujemy w pętli. Zły item w batchu → nic nie zapisane.
    async fn op_upsert(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        out: &mut FlowEnvelope,
    ) -> Result<()> {
        let target = ctx.storage_scope("vector adapter")?;
        target.require_write("vector adapter: upsert")?;
        let org = target.org_id.clone();
        let addon = target.scope.as_str();
        let namespace = Self::pick_namespace(node)?;
        let metric = Self::pick_metric(node)?;

        let items = match &envelope.payload {
            FlowValue::Json(obj) => {
                obj.get("items").and_then(|v| v.as_array()).ok_or_else(|| {
                    anyhow!("vector adapter: upsert: payload Json bez 'items' (tablica)")
                })?
            }
            other => {
                return Err(anyhow!(
                    "vector adapter: upsert: payload musi być Json{{items:[...]}}, dostał {}",
                    other.kind()
                ))
            }
        };
        if items.is_empty() {
            return Err(anyhow!("vector adapter: upsert: pusta lista 'items'"));
        }

        // Faza 1 - pełna walidacja WSZYSTKICH itemów (zero zapisów).
        struct PreparedItem {
            ref_id: u64,
            vector: Vec<f32>,
            specs: Vec<FieldSpec>,
            values: Vec<Field>,
            sparse: Option<SparseVector>,
        }
        let mut prepared = Vec::with_capacity(items.len());
        let mut dim: Option<u32> = None;
        for (i, item) in items.iter().enumerate() {
            let ref_id = parse_ref_id(
                item.get("ref_id")
                    .ok_or_else(|| anyhow!("vector adapter: item[{i}] brak 'ref_id'"))?,
                &format!("item[{i}]"),
            )?;
            let vector = item
                .get("vector")
                .and_then(|v| v.as_array())
                .map(|arr| json_f32_array(arr))
                .transpose()?
                .ok_or_else(|| anyhow!("vector adapter: item[{i}] brak 'vector' (tablica f32)"))?;
            if vector.is_empty() {
                return Err(anyhow!("vector adapter: item[{i}] 'vector' jest puste"));
            }
            let item_dim = u64_to_u32(vector.len() as u64, &format!("item[{i}] dim"))?;
            match dim {
                None => dim = Some(item_dim),
                Some(d) if d != item_dim => {
                    return Err(anyhow!(
                        "vector adapter: item[{i}] dim {item_dim} != dim {d} wcześniejszych itemów"
                    ))
                }
                Some(_) => {}
            }
            let (specs, values) = Self::parse_fields(item.get("fields"))?;
            let sparse = Self::parse_sparse(item.get("sparse"))?;
            prepared.push(PreparedItem {
                ref_id,
                vector,
                specs,
                values,
                sparse,
            });
        }
        let dim = dim.expect("items niepuste → dim ustawione");
        let sparse_ns = prepared.iter().any(|p| p.sparse.is_some());

        // Faza 2 - zapis. Walidacja przeszła, więc backend dostaje tylko
        // poprawne itemy. Pierwszy item wytwarza/otwiera namespace ze schematem.
        let mut written = 0u64;
        for p in &prepared {
            let count = ctx
                .vectors
                .upsert_with_quota(
                    &org,
                    addon,
                    &namespace,
                    p.ref_id,
                    &p.vector,
                    dim,
                    metric,
                    &p.specs,
                    &p.values,
                    sparse_ns,
                    p.sparse.as_ref(),
                    target.vectors_home().as_deref(),
                )
                .map_err(|e| anyhow!("vector adapter: upsert: {e}"))?;
            written += 1;
            out.meta
                .insert("vector_count".into(), serde_json::json!(count));
        }

        out.payload = FlowValue::Json(serde_json::json!({
            "op": "upsert",
            "namespace": namespace,
            "written": written,
        }));
        Ok(())
    }

    /// The TentaGraf's passage list for the question, with the fields of the
    /// vector index, best first. A graph that cannot take part (not ready,
    /// other embedding space, a failed read or filter call) gives an empty
    /// list and says why in `meta["tentagraf_skipped"]`; the meta keys carry
    /// counts and states only. The block's own agent setting is an error when
    /// it names a missing agent: that is a broken flow, not a graph state.
    async fn tentagraf_hits(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        source: &KnowledgeScope,
        search: TentaGrafSearch<'_>,
        out: &mut FlowEnvelope,
    ) -> Result<Vec<crate::services::vector::backend::SearchHit>> {
        use crate::services::tentagraf::retrieve::{self, Retrieval, RetrieveSettings};

        let agent = match node
            .config
            .get(TENTAGRAF_FILTER_AGENT_SETTING)
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
        {
            Some(agent_id) => block_agent_named(NODE_TYPE, agent_id)?,
            None => BlockAgent::default(),
        };
        let prompt = retrieve::FilterPrompt {
            system: agent
                .prompt
                .clone()
                .unwrap_or_else(|| retrieve::FilterPrompt::factory().system),
            examples: if agent.prompt.is_some() {
                agent.examples.clone()
            } else {
                retrieve::FilterPrompt::factory().examples
            },
        };
        let model = FilterCall {
            node,
            envelope,
            ctx,
            call: ChatCall {
                model: agent
                    .model
                    .clone()
                    .or_else(|| source.model_hint().map(str::to_string))
                    .unwrap_or_else(|| DEFAULT_FILTER_MODEL.to_string()),
                // Recognition, not writing: the same question keeps the same facts.
                temperature: Some(agent.temperature.unwrap_or(0.0)),
                max_tokens: Some(agent.max_tokens.unwrap_or(crate::services::tentagraf::retrieve::FILTER_MAX_TOKENS)),
                reasoning_effort: agent.reasoning_effort.clone(),
                timeout: std::time::Duration::from_secs(setting_usize(
                    node,
                    "tentagraf_timeout_secs",
                    DEFAULT_FILTER_TIMEOUT_SECS,
                    5,
                    1800,
                ) as u64),
            },
        };
        let settings = RetrieveSettings {
            top_k: search.top_k,
            ..RetrieveSettings::default()
        };
        let Some(query_model) = search.query_model else {
            out.meta.insert(
                "tentagraf_skipped".into(),
                serde_json::json!(retrieve::SkipReason::EmbeddingMismatch.as_str()),
            );
            return Ok(Vec::new());
        };
        // The graph is one optional list of several: when it fails (model
        // down, unreadable store) the search goes on with dense and words, and
        // the run says so instead of losing the answer.
        let outcome = match source.database() {
            Ok(pool) => retrieve::retrieve(
                &pool,
                source.source_id(),
                retrieve::Question {
                    text: search.question,
                    vector: search.query,
                    embedding_model: query_model,
                },
                &prompt,
                &model,
                &settings,
            )
            .await
            .map_err(anyhow::Error::from),
            Err(e) => Err(e),
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(e) => {
                tracing::warn!(node = %node.id, "TentaGraf search failed: {e:#}");
                out.meta
                    .insert("tentagraf_skipped".into(), serde_json::json!("error"));
                return Ok(Vec::new());
            }
        };
        let ranking = match outcome {
            Retrieval::Skipped(reason) => {
                out.meta.insert(
                    "tentagraf_skipped".into(),
                    serde_json::json!(reason.as_str()),
                );
                return Ok(Vec::new());
            }
            Retrieval::Ranked(ranking) => ranking,
        };
        out.meta.insert(
            "tentagraf_candidates".into(),
            serde_json::json!(ranking.candidates),
        );
        out.meta.insert(
            "tentagraf_facts".into(),
            serde_json::json!(ranking.kept_facts),
        );
        let fragments: Vec<crate::services::vector::doc_vectors::FragmentRef> = ranking
            .passages
            .iter()
            .map(|p| crate::services::vector::doc_vectors::FragmentRef {
                ref_id: p.ref_id,
                doc_id: p.doc_id.clone(),
                chunk_index: p.chunk_index,
            })
            .collect();
        // Reading the ranked passages back from the index is part of the
        // optional list as well: a failure there costs the graph's list only.
        let fetched = match crate::services::vector::doc_vectors::fetch_fragments(
            &ctx.vectors,
            search.org,
            search.scope,
            search.namespace,
            search.query,
            &fragments,
            search.filter,
            search.output_fields,
        ) {
            Ok(fetched) => fetched,
            Err(e) => {
                tracing::warn!(node = %node.id, "TentaGraf passages could not be read: {e}");
                out.meta
                    .insert("tentagraf_skipped".into(), serde_json::json!("error"));
                return Ok(Vec::new());
            }
        };
        out.meta.insert(
            "tentagraf_passages".into(),
            serde_json::json!(fetched.hits.len()),
        );
        // Passages the graph ranked that the vector index does not hold: a
        // graph and an index out of step, worth seeing in the run.
        out.meta.insert(
            "tentagraf_passages_missing".into(),
            serde_json::json!(fetched.missing),
        );
        Ok(fetched.hits)
    }

    /// Op search: dense k-NN. Query z payload (Embedding/Json), filter+
    /// output_fields z node.config. A run over several knowledge sources
    /// searches each of them and merges the lists (`search_set`).
    async fn op_search(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        out: &mut FlowEnvelope,
    ) -> Result<()> {
        let namespace = Self::pick_namespace(node)?;
        let query = Self::query_vector(envelope)?;
        let config_filter = parse_filter(node.config.get("filter"))?;
        let filter = Self::merge_collection_filter(config_filter, envelope);
        let output_fields = parse_output_fields(node.config.get("output_fields"));
        let search = StoreSearch {
            namespace: &namespace,
            top_k: Self::parse_top_k(node, envelope)?,
            query: &query,
            filter: filter.as_ref(),
            output_fields: &output_fields,
            // Search by words beside search by meaning needs the question's
            // text, which travels with its embedding.
            question: envelope
                .meta
                .get("rag_query_text")
                .and_then(|v| v.as_str())
                .filter(|text| !text.trim().is_empty()),
        };

        let hits = match ctx.knowledge_set.as_deref() {
            Some(set) => Self::search_set(node, envelope, ctx, set, &search, out).await?,
            None => {
                let target = ctx.storage_scope("vector adapter")?;
                // Wezel flow, ktory pyta o nieistniejaca przestrzen, to blad w grafie, a nie
                // pusty wynik - stad `missing_is_empty = false` (odwrotnie niz w Projektach).
                Self::search_store(
                    node,
                    envelope,
                    ctx,
                    &target.org_id,
                    &target.scope,
                    target.knowledge,
                    &search,
                    false,
                    out,
                )
                .await?
            }
        };

        // RAG E2.0 - realne cytaty z faktycznych hitów retrievalu wędrują w
        // envelope.meta["rag_citations"] (NIE zmyślony SELECT po stronie addona).
        // Każdy hit niesie doc_id/chunk_index/score/text z pól wektora. Meta
        // propaguje się przez combine→llm→output (każdy klonuje envelope bazowy),
        // a output node serializuje {answer, citations} gdy ma ten klucz.
        out.meta.insert(
            "rag_citations".to_string(),
            citations_from_hits(hits.iter().map(|ranked| &ranked.hit)),
        );
        out.payload = FlowValue::Json(hits_to_json(&namespace, "search", hits));
        Ok(())
    }

    /// One search of one store `(org, scope)`: by meaning, by words when the
    /// block asks for it and the namespace stores word vectors, with the
    /// TentaGraf's list when `source` has its switch on, and with the
    /// fragments at the places the question names put first.
    #[allow(clippy::too_many_arguments)]
    async fn search_store(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        org: &str,
        scope: &str,
        source: Option<&KnowledgeScope>,
        search: &StoreSearch<'_>,
        missing_is_empty: bool,
        out: &mut FlowEnvelope,
    ) -> Result<Vec<RankedHit>> {
        let namespace = search.namespace;
        // A namespace written before word search existed does not store word vectors.
        let by_words = setting_bool(node, "lexical", false)
            && ctx
                .vectors
                .stores_sparse(org, scope, namespace)
                .map_err(|e| anyhow!("vector adapter: search: {e}"))?
                == Some(true);

        // The TentaGraf ranking joins the fusion only when the block takes part
        // and the knowledge source Core bound to the run has the project's
        // switch on; otherwise not one `tg_*` row is read.
        let graph_hits = match (source, search.question) {
            (Some(source), Some(question))
                if source.tentagraf_search() && searches_with_tentagraf(node) =>
            {
                Self::tentagraf_hits(
                    node,
                    envelope,
                    ctx,
                    source,
                    TentaGrafSearch {
                        org,
                        scope,
                        namespace,
                        question,
                        query: search.query,
                        query_model: envelope
                            .meta
                            .get(super::embeddings::META_QUERY_EMBEDDING_MODEL)
                            .and_then(|v| v.as_str())
                            .filter(|model| !model.is_empty()),
                        top_k: search.top_k,
                        filter: search.filter,
                        output_fields: search.output_fields,
                    },
                    out,
                )
                .await?
            }
            _ => Vec::new(),
        };
        let graph_weight = node
            .config
            .get(TENTAGRAF_WEIGHT_SETTING)
            .and_then(|v| v.as_f64())
            .filter(|w| w.is_finite() && *w > 0.0)
            .unwrap_or(DEFAULT_TENTAGRAF_WEIGHT) as f32;
        let extra = [crate::services::vector::doc_vectors::RankedList {
            weight: graph_weight,
            hits: &graph_hits,
        }];
        let extra: &[_] = if graph_hits.is_empty() { &[] } else { &extra };
        let graph_ranks: std::collections::HashMap<u64, usize> = graph_hits
            .iter()
            .enumerate()
            .map(|(place, hit)| (hit.ref_id, place + 1))
            .collect();

        let mut hits = crate::services::vector::doc_vectors::search_namespace(
            &ctx.vectors,
            org,
            scope,
            namespace,
            search.query,
            search
                .question
                .filter(|_| by_words)
                .map(crate::services::vector::lexical::encode_query)
                .as_ref(),
            extra,
            search.top_k,
            search.filter,
            search.output_fields,
            missing_is_empty,
        )
        .map_err(|e| anyhow!("vector adapter: search: {e}"))?;

        // A question that names a place ("art. 31", "§ 5") is answered by that
        // place, and a search by meaning or words ranks a provision by what it
        // says, not by its number: the fragments standing at a named place go
        // to the head of the list, where the reranker's `keep_top` keeps them.
        let lookup = crate::flow_engine::node_adapters::setting_usize(
            node,
            "lookup_places",
            0,
            0,
            MAX_LOOKUP_PLACES,
        );
        let mut pinned = Vec::new();
        if let Some(question) = search.question.filter(|_| lookup > 0) {
            // A question that names a document ("w regulaminie-a.docx") is
            // answered from it, and in a source of many near-identical
            // documents the same sentence of the others outranks it.
            if let Some(source) = source {
                let files = files_named(question, &source.catalog()?.ready_files()?);
                for file_id in files {
                    let of_file = Filter::Eq("doc_id".to_string(), FieldValue::Str(file_id));
                    let scoped = match search.filter {
                        Some(outer) => Filter::And(vec![outer.clone(), of_file]),
                        None => of_file,
                    };
                    let found = crate::services::vector::doc_vectors::search_namespace(
                        &ctx.vectors,
                        org,
                        scope,
                        namespace,
                        search.query,
                        Some(question)
                            .filter(|_| by_words)
                            .map(crate::services::vector::lexical::encode_query)
                            .as_ref(),
                        &[],
                        lookup,
                        Some(&scoped),
                        search.output_fields,
                        true,
                    )
                    .map_err(|e| anyhow!("vector adapter: file lookup: {e}"))?;
                    pinned.extend(found);
                }
            }
            let places = crate::services::document::outline::places_named(question);
            if !places.is_empty() {
                let found = Self::fragments_at(
                    ctx, org, scope, namespace, search.query, search.filter,
                    search.output_fields, &hits, &places, lookup,
                )?;
                for fragment in found {
                    if pinned.iter().all(|p| p.ref_id != fragment.ref_id) {
                        pinned.push(fragment);
                    }
                }
            }
            hits.retain(|hit| pinned.iter().all(|p| p.ref_id != hit.ref_id));
        }
        let pinned_count = pinned.len();
        Ok(pinned
            .into_iter()
            .chain(hits)
            .enumerate()
            .map(|(place, hit)| RankedHit {
                graph_rank: graph_ranks.get(&hit.ref_id).copied(),
                pinned: place < pinned_count,
                hit,
            })
            .collect())
    }

    /// One search over every source of `set`. Each source is searched the
    /// way a run bound to it alone would be, and each hit is tagged with its
    /// project, so the same document id in two projects stays two fragments.
    /// A source never indexed adds nothing instead of failing the question.
    async fn search_set(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        set: &KnowledgeSet,
        search: &StoreSearch<'_>,
        out: &mut FlowEnvelope,
    ) -> Result<Vec<RankedHit>> {
        let mut lists = Vec::with_capacity(set.sources().len());
        let mut graph = GraphReport::default();
        for source in set.sources() {
            let indexed = ctx
                .vectors
                .stores_sparse(source.org_id(), source.vector_scope(), search.namespace)
                .map_err(|e| anyhow!("vector adapter: search: {e}"))?
                .is_some();
            if !indexed {
                continue;
            }
            // The graph's counters of each source land in a scratch envelope
            // and are summed below, so one source cannot overwrite another's.
            let mut scratch = FlowEnvelope::empty();
            let mut hits = Self::search_store(
                node,
                envelope,
                ctx,
                source.org_id(),
                source.vector_scope(),
                Some(source),
                search,
                true,
                &mut scratch,
            )
            .await?;
            graph.add(source.label(), &scratch);
            for hit in &mut hits {
                tag_source(&mut hit.hit, source);
            }
            lists.push(hits);
        }
        graph.write(out);
        Ok(merge_source_lists(lists, search.top_k))
    }

    /// Fragments whose own place is one of `places`, read from the documents
    /// the search already reached. The backend cannot be listed, so each
    /// document is read through a search filtered to it.
    #[allow(clippy::too_many_arguments)]
    fn fragments_at(
        ctx: &ExecutionContext,
        org: &str,
        addon: &str,
        namespace: &str,
        query: &[f32],
        filter: Option<&Filter>,
        output_fields: &[String],
        hits: &[crate::services::vector::backend::SearchHit],
        places: &[String],
        limit: usize,
    ) -> Result<Vec<crate::services::vector::backend::SearchHit>> {
        use crate::services::document::outline;
        let field = |hit: &crate::services::vector::backend::SearchHit, name: &str| {
            hit.fields.iter().find(|f| f.name == name).map(|f| f.value.clone())
        };
        let mut documents: Vec<String> = Vec::new();
        for hit in hits {
            if let Some(FieldValue::Str(doc)) = field(hit, "doc_id") {
                if !documents.contains(&doc) && documents.len() < MAX_LOOKUP_DOCUMENTS {
                    documents.push(doc);
                }
            }
        }
        // (depth below the place, order in the document) - the fragment that
        // IS the place comes before the ones inside it.
        let mut found: Vec<((usize, i64), crate::services::vector::backend::SearchHit)> = Vec::new();
        for doc in documents {
            let of_document = Filter::Eq("doc_id".to_string(), FieldValue::Str(doc));
            let scoped = match filter {
                Some(outer) => Filter::And(vec![outer.clone(), of_document]),
                None => of_document,
            };
            let fragments = crate::services::vector::doc_vectors::search_namespace(
                &ctx.vectors,
                org,
                addon,
                namespace,
                query,
                None,
                &[],
                crate::services::vector::doc_vectors::CLEANUP_SEARCH_K,
                Some(&scoped),
                output_fields,
                false,
            )
            .map_err(|e| anyhow!("vector adapter: lookup: {e}"))?;
            for fragment in fragments {
                let Some(FieldValue::Str(text)) = field(&fragment, "text") else {
                    continue;
                };
                let Some(context) = outline::context_of(&text) else {
                    continue;
                };
                let depth = places.iter().filter_map(|place| outline::place_depth(context, place)).min();
                if let Some(depth) = depth {
                    let order = match field(&fragment, "chunk_index") {
                        Some(FieldValue::Int(n)) => n,
                        _ => 0,
                    };
                    found.push(((depth, order), fragment));
                }
            }
        }
        found.sort_by_key(|(rank, _)| *rank);
        Ok(found.into_iter().take(limit).map(|(_, hit)| hit).collect())
    }

    /// Op hybrid: dense + sparse fuzja. Query Json{vector,sparse}; fusion z config.
    fn op_hybrid(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
        out: &mut FlowEnvelope,
    ) -> Result<()> {
        let target = ctx.storage_scope("vector adapter")?;
        let org = target.org_id.clone();
        let addon = target.scope.as_str();
        let namespace = Self::pick_namespace(node)?;
        let top_k = Self::parse_top_k(node, envelope)?;
        let query = Self::query_vector(envelope)?;

        let sparse_json = match &envelope.payload {
            FlowValue::Json(obj) => obj.get("sparse"),
            _ => None,
        };
        let sparse = Self::parse_sparse(sparse_json)?.ok_or_else(|| {
            anyhow!("vector adapter: hybrid: payload Json wymaga 'sparse' {{indices,values}}")
        })?;
        let fusion = Self::parse_fusion(node)?;
        let filter = parse_filter(node.config.get("filter"))?;
        let output_fields = parse_output_fields(node.config.get("output_fields"));

        let backend = ctx
            .vectors
            .get(&org, addon, &namespace)
            .map_err(|e| anyhow!("vector adapter: hybrid: {e}"))?;
        let hits = backend
            .hybrid_search(
                &query,
                &sparse,
                top_k,
                filter.as_ref(),
                &output_fields,
                fusion,
            )
            .map_err(|e| anyhow!("vector adapter: hybrid: {e}"))?;

        let hits = hits
            .into_iter()
            .map(|hit| RankedHit { hit, graph_rank: None, pinned: false })
            .collect();
        out.payload = FlowValue::Json(hits_to_json(&namespace, "hybrid", hits));
        Ok(())
    }
}

impl Default for VectorNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for VectorNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Json)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("vector adapter: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;
        let mut out: FlowEnvelope = (**envelope).clone();

        match Self::pick_op(node)? {
            "upsert" => Self::op_upsert(node, envelope, ctx, &mut out).await?,
            "search" => Self::op_search(node, envelope, ctx, &mut out).await?,
            "hybrid" => Self::op_hybrid(node, envelope, ctx, &mut out)?,
            other => {
                return Err(anyhow!(
                    "vector adapter: nieznane 'op'='{other}' (upsert|search|hybrid)"
                ))
            }
        }
        Ok(out)
    }
}

/// Konwersja JSON-owej tablicy na `Vec<f32>` z błędem przy nie-liczbie.
fn json_f32_array(arr: &[serde_json::Value]) -> Result<Vec<f32>> {
    arr.iter()
        .enumerate()
        .map(|(i, v)| {
            v.as_f64()
                .map(|f| f as f32)
                .ok_or_else(|| anyhow!("vector adapter: element[{i}] wektora nie jest liczbą"))
        })
        .collect()
}

/// JSON value → (FieldType, FieldValue). Liczba całkowita w zakresie i64 →
/// Int; poza zakresem / ułamkowa → Float (bez panika dla >i64::MAX).
fn json_to_field_value(v: &serde_json::Value, i: usize) -> Result<(FieldType, FieldValue)> {
    if let Some(s) = v.as_str() {
        return Ok((FieldType::Str, FieldValue::Str(s.to_string())));
    }
    if let Some(b) = v.as_bool() {
        return Ok((FieldType::Bool, FieldValue::Bool(b)));
    }
    if let Some(n) = v.as_i64() {
        return Ok((FieldType::Int, FieldValue::Int(n)));
    }
    if let Some(f) = v.as_f64() {
        return Ok((FieldType::Float, FieldValue::Float(f)));
    }
    Err(anyhow!(
        "vector adapter: field[{i}].value musi być str|int|float|bool, dostał {v}"
    ))
}

/// Lista nazw pól metadanych do zwrócenia na każdym hicie.
fn parse_output_fields(v: Option<&serde_json::Value>) -> Vec<String> {
    match v {
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect(),
        // The builder edits this setting as one text field.
        Some(serde_json::Value::String(list)) => list
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Parsuje filter AST z JSON (rekurencyjnie). `None` gdy brak. Wspiera
/// `{eq|ne|gt|gte|lt|lte:[field,value]}`, `{in:[field,[values]]}`,
/// `{and|or:[...]}`, `{not: filter}`.
fn parse_filter(v: Option<&serde_json::Value>) -> Result<Option<Filter>> {
    let Some(obj) = v else {
        return Ok(None);
    };
    if obj.is_null() {
        return Ok(None);
    }
    Ok(Some(parse_filter_inner(obj)?))
}

fn parse_filter_inner(v: &serde_json::Value) -> Result<Filter> {
    let obj = v
        .as_object()
        .ok_or_else(|| anyhow!("vector adapter: filter musi być obiektem"))?;
    let (key, val) = obj
        .iter()
        .next()
        .ok_or_else(|| anyhow!("vector adapter: pusty obiekt filter"))?;

    let cmp_pair = || -> Result<(String, FieldValue)> {
        let arr = val
            .as_array()
            .filter(|a| a.len() == 2)
            .ok_or_else(|| anyhow!("vector adapter: filter '{key}' wymaga [field, value]"))?;
        let field = arr[0]
            .as_str()
            .ok_or_else(|| anyhow!("vector adapter: filter '{key}': field nie jest stringiem"))?
            .to_string();
        let (_t, value) = json_to_field_value(&arr[1], 0)?;
        Ok((field, value))
    };

    match key.as_str() {
        "eq" => {
            let (f, v) = cmp_pair()?;
            Ok(Filter::Eq(f, v))
        }
        "ne" => {
            let (f, v) = cmp_pair()?;
            Ok(Filter::Ne(f, v))
        }
        "gt" => {
            let (f, v) = cmp_pair()?;
            Ok(Filter::Gt(f, v))
        }
        "gte" => {
            let (f, v) = cmp_pair()?;
            Ok(Filter::Gte(f, v))
        }
        "lt" => {
            let (f, v) = cmp_pair()?;
            Ok(Filter::Lt(f, v))
        }
        "lte" => {
            let (f, v) = cmp_pair()?;
            Ok(Filter::Lte(f, v))
        }
        "in" => {
            let arr = val
                .as_array()
                .filter(|a| a.len() == 2)
                .ok_or_else(|| anyhow!("vector adapter: filter 'in' wymaga [field, [values]]"))?;
            let field = arr[0]
                .as_str()
                .ok_or_else(|| anyhow!("vector adapter: filter 'in': field nie jest stringiem"))?
                .to_string();
            let values_arr = arr[1].as_array().ok_or_else(|| {
                anyhow!("vector adapter: filter 'in': drugi element musi być tablicą")
            })?;
            let mut values = Vec::with_capacity(values_arr.len());
            for item in values_arr {
                values.push(json_to_field_value(item, 0)?.1);
            }
            Ok(Filter::In(field, values))
        }
        "and" => Ok(Filter::And(parse_filter_list(val)?)),
        "or" => Ok(Filter::Or(parse_filter_list(val)?)),
        "not" => Ok(Filter::Not(Box::new(parse_filter_inner(val)?))),
        other => Err(anyhow!(
            "vector adapter: nieznany operator filter '{other}'"
        )),
    }
}

fn parse_filter_list(v: &serde_json::Value) -> Result<Vec<Filter>> {
    let arr = v
        .as_array()
        .ok_or_else(|| anyhow!("vector adapter: and/or wymaga tablicy filtrów"))?;
    arr.iter().map(parse_filter_inner).collect()
}

/// Serializuje hity do `Json{op, namespace, hits:[{ref_id, score, fields}]}`,
/// posortowane rosnąco po score (najbliższe pierwsze - backend gwarantuje, ale
/// utrwalamy kontrakt w wyjściu).
/// A hit the TentaGraf ranked carries its place there under [`HIT_GRAPH_RANK`].
fn hits_to_json(namespace: &str, op: &str, hits: Vec<RankedHit>) -> serde_json::Value {
    let hits_json: Vec<serde_json::Value> = hits
        .into_iter()
        .map(|RankedHit { hit: h, graph_rank, .. }| {
            let fields: serde_json::Map<String, serde_json::Value> = h
                .fields
                .into_iter()
                .map(|f| (f.name, field_value_to_json(f.value)))
                .collect();
            let mut hit = serde_json::json!({
                "ref_id": h.ref_id,
                "score": h.score,
                "fields": fields,
            });
            if let Some(rank) = graph_rank {
                hit[HIT_GRAPH_RANK] = serde_json::json!(rank);
            }
            hit
        })
        .collect();
    serde_json::json!({
        "op": op,
        "namespace": namespace,
        "hits": hits_json,
    })
}

/// RAG E2.0 - buduje listę cytatów z REALNYCH hitów retrievalu. Każdy cytat to
/// `{doc_id, chunk_index, text, score}` (+ `path`/`location`, gdy namespace je ma) wyciągnięte z pól wektora (output_fields
/// muszą zawierać `doc_id`/`chunk_index`/`text`, jak w agentic.flow.json). `score`
/// to faktyczny dystans z backendu. To jedyne źródło prawdy o cytatach - addon
/// NIE buduje ich osobnym SELECT-em.
fn citations_from_hits<'a>(
    hits: impl Iterator<Item = &'a crate::services::vector::backend::SearchHit>,
) -> serde_json::Value {
    let arr: Vec<serde_json::Value> = hits
        .map(|h| {
            let mut doc_id = serde_json::Value::Null;
            let mut chunk_index = serde_json::Value::Null;
            let mut text = serde_json::Value::Null;
            let mut path = None;
            let mut location = None;
            let mut project_id = None;
            let mut project = None;
            for f in &h.fields {
                match f.name.as_str() {
                    "doc_id" => doc_id = field_value_to_json(f.value.clone()),
                    "chunk_index" => chunk_index = field_value_to_json(f.value.clone()),
                    "text" => text = field_value_to_json(f.value.clone()),
                    "path" => path = Some(field_value_to_json(f.value.clone())),
                    "location" => location = Some(field_value_to_json(f.value.clone())),
                    PROJECT_ID_KEY => project_id = Some(field_value_to_json(f.value.clone())),
                    PROJECT_NAME_KEY => project = Some(field_value_to_json(f.value.clone())),
                    _ => {}
                }
            }
            let mut cite = serde_json::json!({
                "doc_id": doc_id,
                "chunk_index": chunk_index,
                "text": text,
                "score": h.score,
            });
            // Only namespaces that store them carry the file path and the place
            // in it; the addon's namespace does not, and a null would read as
            // "a file named null". Only a search over several sources names
            // the project.
            for (key, value) in [
                ("path", path),
                ("location", location),
                (PROJECT_ID_KEY, project_id),
                (PROJECT_NAME_KEY, project),
            ] {
                if let Some(v) = value.filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
                    cite[key] = v;
                }
            }
            cite
        })
        .collect();
    serde_json::Value::Array(arr)
}

fn field_value_to_json(v: FieldValue) -> serde_json::Value {
    match v {
        FieldValue::Str(s) => serde_json::Value::String(s),
        FieldValue::Int(n) => serde_json::json!(n),
        FieldValue::Float(f) => serde_json::json!(f),
        FieldValue::Bool(b) => serde_json::Value::Bool(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::node_adapter::test_support::{stub_ctx, stub_vectors};
    use serde_json::json;
    use std::sync::Arc;

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "v1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    /// A read run whose source has the TentaGraf switch on says so when no
    /// search block of its flow takes part; a flow that does, a source with
    /// the switch off and an ingest (write) run stay silent.
    #[test]
    fn a_flow_without_a_tentagraf_search_says_so_when_the_switch_is_on() {
        use crate::services::knowledge::KnowledgeAccess;
        let dir = tempfile::tempdir().unwrap();
        let scope = |access, on| {
            KnowledgeScope::for_test("p-1", "org-1", dir.path(), access, None)
                .with_tentagraf_search(on)
        };
        let plain = [node(json!({"op": "search", "namespace": "passages"}))];
        let declined = [node(json!({"op": "search", "namespace": "passages", "tentagraf": false}))];
        let upsert = [node(json!({"op": "upsert", "namespace": "passages", "tentagraf": true}))];
        let graph = [
            node(json!({"op": "search", "namespace": "passages"})),
            node(json!({"op": "search", "namespace": "passages", "tentagraf": true})),
        ];
        let skipped = |nodes: &[FlowNode], source: Option<&KnowledgeScope>| {
            let mut envelope = FlowEnvelope::empty();
            note_flow_without_tentagraf(nodes, source, &mut envelope);
            envelope.meta.get("tentagraf_skipped").cloned()
        };
        let read_on = scope(KnowledgeAccess::Read, true);
        for nodes in [&plain[..], &declined[..], &upsert[..]] {
            assert_eq!(
                skipped(nodes, Some(&read_on)),
                Some(json!(TENTAGRAF_SKIPPED_FLOW_WITHOUT))
            );
        }
        assert_eq!(skipped(&graph, Some(&read_on)), None);
        assert_eq!(skipped(&plain, Some(&scope(KnowledgeAccess::Read, false))), None);
        assert_eq!(skipped(&plain, Some(&scope(KnowledgeAccess::Write, true))), None);
        assert_eq!(skipped(&plain, None), None);
    }

    fn input(payload: FlowValue) -> NodeInput {
        let mut env = FlowEnvelope::empty();
        env.payload = payload;
        NodeInput {
            from_node_id: "trigger".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    /// Kontekst addona - `addon_id`/`org_id` Some, wspólny `vectors` żeby
    /// upsert i search trafiały w tę samą przestrzeń.
    fn addon_ctx(
        addon: &str,
        org: &str,
        vectors: Arc<crate::services::vector::NamespaceManager>,
    ) -> ExecutionContext {
        let mut ctx = stub_ctx();
        ctx.addon_id = Some(addon.to_string());
        ctx.org_id = Some(org.to_string());
        ctx.vectors = vectors;
        ctx
    }

    fn upsert_payload(items: serde_json::Value) -> FlowValue {
        FlowValue::Json(json!({ "items": items }))
    }

    /// Search input z payloadem Embedding + ustawionym `meta` (collection_id,
    /// top_k) - lustro tego, co seeduje routing z opcji addona (RAG E2.0).
    fn search_input_with_meta(query: Vec<f32>, meta: serde_json::Value) -> NodeInput {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Embedding(query);
        if let Some(obj) = meta.as_object() {
            for (k, v) in obj {
                env.meta.insert(k.clone(), v.clone());
            }
        }
        NodeInput {
            from_node_id: "embed".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    #[tokio::test]
    async fn collection_filter_from_meta_isolates_collections() {
        // RAG E2.0 bug 1 - dwie kolekcje w TEJ SAMEJ instancji/namespace.
        // Search z meta.collection_id=A musi zwrócić wyłącznie pasaże A.
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        // Wektor kolekcji A (ref 1) i kolekcji B (ref 2) - niemal identyczne, więc
        // bez filtra B też by się znalazł w top-k dla zapytania ~A.
        VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "passages", "dim": 3})),
                &[input(upsert_payload(json!([
                    {"ref_id": 1, "vector": [1.0, 0.0, 0.0], "fields": [
                        {"name": "collection_id", "value": "col-A"},
                        {"name": "doc_id", "value": "docA"},
                        {"name": "chunk_index", "value": 0},
                        {"name": "text", "value": "pasaz A"}
                    ]},
                    {"ref_id": 2, "vector": [0.99, 0.01, 0.0], "fields": [
                        {"name": "collection_id", "value": "col-B"},
                        {"name": "doc_id", "value": "docB"},
                        {"name": "chunk_index", "value": 0},
                        {"name": "text", "value": "pasaz B"}
                    ]},
                ])))],
                &ctx,
            )
            .await
            .unwrap();

        let search_node = node(json!({
            "op": "search",
            "namespace": "passages",
            "output_fields": ["text", "doc_id", "chunk_index", "collection_id"]
        }));
        let out = VectorNodeAdapter::new()
            .execute(
                &search_node,
                &[search_input_with_meta(
                    vec![1.0, 0.0, 0.0],
                    json!({"collection_id": "col-A", "top_k": 10}),
                )],
                &ctx,
            )
            .await
            .unwrap();

        let hits = match &out.payload {
            FlowValue::Json(v) => v.get("hits").and_then(|h| h.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        assert_eq!(
            hits.len(),
            1,
            "filtr po collection_id zwraca tylko kolekcję A"
        );
        assert_eq!(hits[0]["fields"]["collection_id"].as_str(), Some("col-A"));
        assert_eq!(hits[0]["fields"]["doc_id"].as_str(), Some("docA"));
        // Pasaż kolekcji B NIE może wyciec.
        assert!(
            hits.iter()
                .all(|h| h["fields"]["collection_id"].as_str() != Some("col-B")),
            "pasaż kolekcji B nie może trafić do wyniku zapytania o kolekcję A"
        );
    }

    #[tokio::test]
    async fn citations_in_meta_are_real_hits() {
        // RAG E2.0 bug 2 - meta.rag_citations niesie REALNE hity (doc_id,
        // chunk_index, text, score), nie zmyślony SELECT.
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "passages", "dim": 3})),
                &[input(upsert_payload(json!([
                    {"ref_id": 1, "vector": [1.0, 0.0, 0.0], "fields": [
                        {"name": "collection_id", "value": "col-A"},
                        {"name": "doc_id", "value": "docA"},
                        {"name": "chunk_index", "value": 7},
                        {"name": "text", "value": "realny pasaz"}
                    ]},
                ])))],
                &ctx,
            )
            .await
            .unwrap();

        let out = VectorNodeAdapter::new()
            .execute(
                &node(json!({
                    "op": "search",
                    "namespace": "passages",
                    "output_fields": ["text", "doc_id", "chunk_index", "collection_id"]
                })),
                &[search_input_with_meta(
                    vec![1.0, 0.0, 0.0],
                    json!({"collection_id": "col-A"}),
                )],
                &ctx,
            )
            .await
            .unwrap();

        let cites = out
            .meta
            .get("rag_citations")
            .and_then(|c| c.as_array())
            .cloned()
            .expect("meta.rag_citations obecne po search");
        assert_eq!(cites.len(), 1);
        assert_eq!(cites[0]["doc_id"].as_str(), Some("docA"));
        assert_eq!(cites[0]["chunk_index"].as_i64(), Some(7));
        assert_eq!(cites[0]["text"].as_str(), Some("realny pasaz"));
        assert!(
            cites[0]["score"].as_f64().is_some(),
            "cytat niesie realny score"
        );
    }

    #[tokio::test]
    async fn top_k_from_meta_is_clamped_not_rejected() {
        // top_k z meta (podpowiedź addona) ponad MAX jest CAPOWANE do MAX (nie
        // odrzucane jak ręczna konfiguracja operatora) - search nie pada.
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 2})),
                &[input(upsert_payload(
                    json!([{"ref_id": 1, "vector": [1.0, 0.0]}]),
                ))],
                &ctx,
            )
            .await
            .unwrap();
        let out = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "search", "namespace": "p"})),
                &[search_input_with_meta(
                    vec![1.0, 0.0],
                    json!({"top_k": 9_999_999}),
                )],
                &ctx,
            )
            .await;
        assert!(
            out.is_ok(),
            "top_k z meta ponad MAX ma być capowany, nie błąd"
        );
    }

    #[tokio::test]
    async fn upsert_then_count_reported() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let out = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "passages", "metric": "cosine"})),
                &[input(upsert_payload(json!([
                    {"ref_id": 1, "vector": [1.0, 0.0, 0.0, 0.0]},
                    {"ref_id": 2, "vector": [0.0, 1.0, 0.0, 0.0]},
                ])))],
                &ctx,
            )
            .await
            .unwrap();
        let written = match &out.payload {
            FlowValue::Json(v) => v.get("written").and_then(|n| n.as_u64()).unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        assert_eq!(written, 2);
        assert_eq!(
            out.meta.get("vector_count").and_then(|n| n.as_u64()),
            Some(2)
        );
    }

    #[tokio::test]
    async fn search_returns_sorted_hits() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 4})),
                &[input(upsert_payload(json!([
                    {"ref_id": 10, "vector": [1.0, 0.0, 0.0, 0.0]},
                    {"ref_id": 20, "vector": [0.0, 1.0, 0.0, 0.0]},
                    {"ref_id": 30, "vector": [0.9, 0.1, 0.0, 0.0]},
                ])))],
                &ctx,
            )
            .await
            .unwrap();

        let out = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "search", "namespace": "p", "top_k": 2})),
                &[input(FlowValue::Embedding(vec![1.0, 0.0, 0.0, 0.0]))],
                &ctx,
            )
            .await
            .unwrap();

        let hits = match &out.payload {
            FlowValue::Json(v) => v.get("hits").and_then(|h| h.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        assert_eq!(hits.len(), 2);
        // Najbliższy [1,0,0,0] to ref 10; sortowanie rosnąco po dystansie.
        assert_eq!(hits[0]["ref_id"].as_u64(), Some(10));
        let s0 = hits[0]["score"].as_f64().unwrap();
        let s1 = hits[1]["score"].as_f64().unwrap();
        assert!(s0 <= s1, "score rosnąco: {s0} <= {s1}");
    }

    #[tokio::test]
    async fn isolation_per_org_addon_namespace() {
        // Ten sam manager, trzy konteksty. Izolacja jest po kluczu
        // `(org, addon_instance, namespace)`. PK tabeli to `(addon_id,
        // namespace)`, więc produkcyjny inwariant: różne org → różne instance_id
        // (per-org install path nadaje unikalny instance_id). Test to lustrzy:
        // inst-a-org1 / inst-b-org1 (izolacja per-addon w org) oraz
        // inst-a-org2 (inna org = inny instance_id).
        let v = stub_vectors();
        let ctx_a = addon_ctx("inst-a-org1", "org-1", v.clone());
        let ctx_b = addon_ctx("inst-b-org1", "org-1", v.clone());
        let ctx_c = addon_ctx("inst-a-org2", "org-2", v.clone());

        for ctx in [&ctx_a, &ctx_b, &ctx_c] {
            VectorNodeAdapter::new()
                .execute(
                    &node(json!({"op": "upsert", "namespace": "ns", "dim": 3})),
                    &[input(upsert_payload(json!([
                        {"ref_id": 1, "vector": [1.0, 0.0, 0.0]},
                    ])))],
                    ctx,
                )
                .await
                .unwrap();
        }

        // inst-a/org-1: dorzuć drugi wektor, search ma zwrócić oba; inst-b i
        // inst-a/org-2 dalej mają po jednym.
        VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "ns", "dim": 3})),
                &[input(upsert_payload(json!([
                    {"ref_id": 2, "vector": [0.0, 1.0, 0.0]},
                ])))],
                &ctx_a,
            )
            .await
            .unwrap();

        let count = |out: &FlowEnvelope| match &out.payload {
            FlowValue::Json(v) => v
                .get("hits")
                .and_then(|h| h.as_array())
                .map(|a| a.len())
                .unwrap(),
            _ => panic!("expected Json"),
        };
        let search_node = node(json!({"op": "search", "namespace": "ns", "top_k": 10}));
        let q = || input(FlowValue::Embedding(vec![1.0, 0.0, 0.0]));

        let oa = VectorNodeAdapter::new()
            .execute(&search_node, &[q()], &ctx_a)
            .await
            .unwrap();
        let ob = VectorNodeAdapter::new()
            .execute(&search_node, &[q()], &ctx_b)
            .await
            .unwrap();
        let oc = VectorNodeAdapter::new()
            .execute(&search_node, &[q()], &ctx_c)
            .await
            .unwrap();
        assert_eq!(count(&oa), 2, "inst-a/org-1 ma 2 wektory");
        assert_eq!(
            count(&ob),
            1,
            "inst-b/org-1 ma 1 wektor (izolacja per-addon)"
        );
        assert_eq!(count(&oc), 1, "inst-a/org-2 ma 1 wektor (izolacja per-org)");
    }

    #[tokio::test]
    async fn missing_addon_id_is_error_not_write() {
        let v = stub_vectors();
        let mut ctx = stub_ctx();
        ctx.vectors = v;
        // addon_id None (wywołanie nie-addonowe).
        let err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 3})),
                &[input(upsert_payload(json!([
                    {"ref_id": 1, "vector": [1.0, 0.0, 0.0]},
                ])))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("neither a knowledge source nor a calling addon"),
            "the error must name the missing owner, was: {err}"
        );
    }

    #[tokio::test]
    async fn ref_id_above_i64_max_does_not_panic() {
        // bug 1: u64 > i64::MAX nie panikuje - przechodzi (legalny u64 ref_id).
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let big = u64::MAX; // > i64::MAX
        let out = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 2})),
                &[input(upsert_payload(json!([
                    {"ref_id": big, "vector": [1.0, 0.0]},
                ])))],
                &ctx,
            )
            .await
            .unwrap();
        let written = match &out.payload {
            FlowValue::Json(v) => v.get("written").and_then(|n| n.as_u64()).unwrap(),
            _ => panic!("expected Json"),
        };
        assert_eq!(written, 1);
    }

    #[tokio::test]
    async fn negative_ref_id_is_error_not_panic() {
        // bug 1: wartość spoza u64 (ujemna) → błąd, nie panic.
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 2})),
                &[input(upsert_payload(json!([
                    {"ref_id": -5, "vector": [1.0, 0.0]},
                ])))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("ref_id"), "był: {err}");
    }

    #[tokio::test]
    async fn top_k_above_u32_is_rejected_not_wrapped() {
        // bug 3: 4294967297 (= u32::MAX+2) NIE zawija do 1 - odrzucone.
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 2})),
                &[input(upsert_payload(
                    json!([{"ref_id": 1, "vector": [1.0, 0.0]}]),
                ))],
                &ctx,
            )
            .await
            .unwrap();
        let err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "search", "namespace": "p", "top_k": 4294967297u64})),
                &[input(FlowValue::Embedding(vec![1.0, 0.0]))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("top_k") && err.to_string().contains("u32"),
            "top_k poza u32 ma być odrzucone z błędem zakresu, był: {err}"
        );
    }

    #[tokio::test]
    async fn top_k_above_max_is_rejected() {
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 2})),
                &[input(upsert_payload(
                    json!([{"ref_id": 1, "vector": [1.0, 0.0]}]),
                ))],
                &ctx,
            )
            .await
            .unwrap();
        let err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "search", "namespace": "p", "top_k": 5000})),
                &[input(FlowValue::Embedding(vec![1.0, 0.0]))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("poza zakresem"), "był: {err}");
    }

    #[tokio::test]
    async fn bad_ref_id_in_batch_writes_nothing() {
        // bug 4: walidacja-przed-zapisem - drugi item ma ujemny ref_id, więc
        // CAŁY batch jest odrzucony zanim cokolwiek trafi do backendu.
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 2})),
                &[input(upsert_payload(json!([
                    {"ref_id": 1, "vector": [1.0, 0.0]},
                    {"ref_id": -1, "vector": [0.0, 1.0]},
                ])))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("ref_id"), "był: {err}");

        // Namespace nie powstał / nie ma żadnego wektora - search musi paść
        // NamespaceNotFound (pierwszy item TEŻ nie został zapisany).
        let search_err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "search", "namespace": "p", "top_k": 5})),
                &[input(FlowValue::Embedding(vec![1.0, 0.0]))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(
            search_err.to_string().to_lowercase().contains("not")
                || search_err.to_string().contains("nie"),
            "namespace nie powinien istnieć po odrzuconym batchu, był: {search_err}"
        );
    }

    #[tokio::test]
    async fn ref_id_zero_in_batch_writes_nothing() {
        // bug E1.0: ref_id=0 odrzucany jest przez backend zvec dopiero przy
        // zapisie (faza 2). Bez walidacji w fazie 1 pierwszy (poprawny) item
        // zostałby zapisany ZANIM drugi (ref_id=0) zwróci błąd → częściowy
        // zapis. Tu drugi item ma ref_id=0, więc CAŁY batch pada przed zapisem.
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 2})),
                &[input(upsert_payload(json!([
                    {"ref_id": 1, "vector": [1.0, 0.0]},
                    {"ref_id": 0, "vector": [0.0, 1.0]},
                ])))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("ref_id"), "był: {err}");

        // Pierwszy item NIE został zapisany - namespace nie istnieje, search pada.
        let search_err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "search", "namespace": "p", "top_k": 5})),
                &[input(FlowValue::Embedding(vec![1.0, 0.0]))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(
            search_err.to_string().to_lowercase().contains("not")
                || search_err.to_string().contains("nie"),
            "namespace nie powinien istnieć po odrzuconym batchu, był: {search_err}"
        );
    }

    #[tokio::test]
    async fn sparse_index_above_u32_is_error() {
        // bug 2: sparse index > u32::MAX → błąd, nie zawinięcie.
        let v = stub_vectors();
        let ctx = addon_ctx("inst-a", "org-1", v);
        let err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "p", "dim": 2})),
                &[input(FlowValue::Json(json!({"items": [
                    {"ref_id": 1, "vector": [1.0, 0.0], "sparse": {
                        "indices": [4294967296u64], "values": [0.5]
                    }},
                ]})))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("sparse.indices") && err.to_string().contains("u32"),
            "sparse index poza u32 ma być błędem, był: {err}"
        );
    }

    /// A context bound to a set of two read-only projects whose vectors live
    /// under their `ps-<id>` scopes in `vectors`.
    fn set_ctx(
        org: &str,
        projects: &[&str],
        vectors: Arc<crate::services::vector::NamespaceManager>,
    ) -> ExecutionContext {
        use crate::services::knowledge::KnowledgeAccess;
        let scopes = projects
            .iter()
            .map(|id| {
                KnowledgeScope::for_test(
                    id,
                    org,
                    std::path::Path::new("/tmp/set"),
                    KnowledgeAccess::Read,
                    None,
                )
            })
            .collect();
        let mut ctx = stub_ctx();
        ctx.org_id = Some(org.to_string());
        ctx.vectors = vectors;
        ctx.knowledge_set = Some(Arc::new(KnowledgeSet::from_scopes(scopes).expect("set")));
        ctx
    }

    async fn seed(
        vectors: &Arc<crate::services::vector::NamespaceManager>,
        org: &str,
        project: &str,
        items: serde_json::Value,
    ) {
        let ctx = addon_ctx(
            &crate::services::knowledge::project_vector_scope(project),
            org,
            vectors.clone(),
        );
        VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "passages"})),
                &[input(upsert_payload(items))],
                &ctx,
            )
            .await
            .unwrap();
    }

    fn fragment(ref_id: u64, vector: [f32; 3], doc: &str, chunk: i64, text: &str) -> serde_json::Value {
        json!({"ref_id": ref_id, "vector": vector, "fields": [
            {"name": "doc_id", "value": doc},
            {"name": "chunk_index", "value": chunk},
            {"name": "text", "value": text}
        ]})
    }

    /// One search over a set reads every project's namespace and takes the
    /// lists in turns, best of each first, in the set's order - whatever the
    /// raw distances, which two collections do not share. Each hit and each
    /// citation names its project, and the same document id and chunk in two
    /// projects stay two fragments, even with one ref id.
    #[tokio::test]
    async fn a_search_over_a_set_merges_the_projects_in_turns_and_tags_each_hit() {
        let v = stub_vectors();
        let org = "org-set";
        seed(&v, org, "alfa", json!([
            fragment(1, [1.0, 0.0, 0.0], "shared", 0, "alfa-best"),
            fragment(2, [0.9, 0.1, 0.0], "a2", 0, "alfa-second"),
        ]))
        .await;
        seed(&v, org, "beta", json!([
            fragment(1, [0.0, 1.0, 0.0], "shared", 0, "beta-best"),
            fragment(3, [0.0, 0.0, 1.0], "b2", 0, "beta-second"),
        ]))
        .await;
        let ctx = set_ctx(org, &["alfa", "beta", "never-indexed"], v);
        let search = node(json!({
            "op": "search",
            "namespace": "passages",
            "top_k": 10,
            "output_fields": ["text", "doc_id", "chunk_index"]
        }));
        let run = || async {
            VectorNodeAdapter::new()
                .execute(&search, &[input(FlowValue::Embedding(vec![1.0, 0.0, 0.0]))], &ctx)
                .await
                .expect("a project without an index adds nothing instead of failing")
        };
        let out = run().await;
        let FlowValue::Json(payload) = &out.payload else {
            panic!("expected Json, got {:?}", out.payload)
        };
        let hits = payload["hits"].as_array().unwrap();
        let order: Vec<(&str, &str)> = hits
            .iter()
            .map(|h| {
                (
                    h["fields"][PROJECT_NAME_KEY].as_str().unwrap(),
                    h["fields"]["text"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            order,
            [
                ("project alfa", "alfa-best"),
                ("project beta", "beta-best"),
                ("project alfa", "alfa-second"),
                ("project beta", "beta-second"),
            ]
        );
        assert_eq!(hits[1]["fields"][PROJECT_ID_KEY], "beta");
        let scores: Vec<f64> = hits.iter().map(|h| h["score"].as_f64().unwrap()).collect();
        assert!(scores.windows(2).all(|w| w[0] <= w[1]), "distances grow: {scores:?}");

        let cites = out.meta["rag_citations"].as_array().unwrap();
        let shared: Vec<&serde_json::Value> =
            cites.iter().filter(|c| c["doc_id"] == "shared").collect();
        assert_eq!(shared.len(), 2, "one document id in two projects is two fragments");
        assert_eq!(shared[0][PROJECT_ID_KEY], "alfa");
        assert_eq!(shared[1][PROJECT_ID_KEY], "beta");

        // The same question gives the same list.
        assert_eq!(run().await.payload, out.payload);
    }

    /// `top_k` cuts the merged list, not each project's: with more projects
    /// than places, the first projects keep their best fragment.
    #[test]
    fn the_merged_list_is_cut_to_top_k() {
        use crate::services::vector::backend::SearchHit;
        let hit = |ref_id: u64| RankedHit {
            hit: SearchHit { ref_id, score: 0.0, fields: Vec::new() },
            graph_rank: None,
            pinned: false,
        };
        let merged = merge_source_lists(
            vec![vec![hit(1), hit(2)], vec![], vec![hit(3), hit(4)], vec![hit(5)]],
            4,
        );
        let ids: Vec<u64> = merged.iter().map(|h| h.hit.ref_id).collect();
        assert_eq!(ids, [1, 3, 5, 2]);
        assert_eq!(merged[0].hit.score, 0.0);
        assert_eq!(merged[1].hit.score, 0.0, "the best of each project shares rank one");
        assert!(merged[3].hit.score > 0.0);
    }

    /// A fragment the question named heads the merged list, ahead of the
    /// best fragment of every other project.
    #[test]
    fn a_named_fragment_heads_the_merged_list() {
        use crate::services::vector::backend::SearchHit;
        let hit = |ref_id: u64, pinned: bool| RankedHit {
            hit: SearchHit {
                ref_id,
                score: 0.0,
                fields: Vec::new(),
            },
            graph_rank: None,
            pinned,
        };
        let merged = merge_source_lists(
            vec![
                vec![hit(1, false), hit(2, false)],
                vec![hit(3, true), hit(4, false)],
                vec![hit(5, false)],
            ],
            4,
        );
        let ids: Vec<u64> = merged.iter().map(|h| h.hit.ref_id).collect();
        assert_eq!(ids, [3, 1, 4, 5]);
    }

    #[test]
    fn a_question_names_a_file_by_its_name_or_its_stem() {
        let files = vec![
            ("f1".to_string(), "docs/syn-org12-regulamin-a.docx".to_string()),
            ("f2".to_string(), "syn-org12-regulamin-b.docx".to_string()),
            ("f3".to_string(), "regulamin.pdf".to_string()),
            ("f4".to_string(), "umowa-2024.pdf".to_string()),
            ("f5".to_string(), "umowa-2024-aneks.pdf".to_string()),
        ];
        assert_eq!(
            files_named("Ile wynosi kaucja w syn-org12-regulamin-a.docx?", &files),
            ["f1"]
        );
        assert_eq!(
            files_named("Kaucja w SYN-ORG12-REGULAMIN-B?", &files),
            ["f2"]
        );
        // A plain word is a subject, not a file name; the whole name still is.
        assert!(files_named("Co mówi regulamin o kaucji?", &files).is_empty());
        assert_eq!(
            files_named("Co mówi regulamin.pdf o kaucji?", &files),
            ["f3"]
        );
        // A stem glued to more letters or digits is another name.
        assert_eq!(files_named("Zmiany w umowa-2024-aneks", &files), ["f5"]);
        assert!(files_named("syn-org12-regulamin-ab.docx", &files).is_empty());
    }

    /// A block that works on one store cannot run over a set: it would read
    /// one project, or the calling addon's tree, as if it were all of them.
    #[tokio::test]
    async fn a_single_store_block_refuses_a_run_over_a_set() {
        let v = stub_vectors();
        let mut ctx = set_ctx("org-set", &["alfa", "beta"], v);
        ctx.addon_id = Some("inst-a".into());
        let err = VectorNodeAdapter::new()
            .execute(
                &node(json!({"op": "upsert", "namespace": "passages"})),
                &[input(upsert_payload(json!([{"ref_id": 1, "vector": [1.0, 0.0]}])))],
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("several knowledge sources"), "{err}");
        assert!(ctx.storage_scope("store").is_err());
    }
}
