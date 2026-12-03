// =============================================================================
// Plik: flow_engine/node_adapters/reranker.rs
// Opis: RerankerNodeAdapter - krok retrievalu RAG między vector-search a LLM.
//       Wejście Json{query, candidates:[{id,text}]} → wyjście Json{ranked:
//       [{id,score,text}]} posortowane malejąco po score, ucięte do top_n.
//       Dispatch przez ctx.reranker (alias `rag-reranker`, /v1/rerank).
//       When the search hits carry TentaGraf ranks, a few slots behind the cut
//       go to the graph's best passages the cut left out.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use tracing::warn;

use crate::flow_engine::dispatchers::RerankRequest;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "reranker";

/// Domyślny alias modelu rerankera (rozwiązywany przez resolver aliasów A1).
pub const DEFAULT_MODEL_ALIAS: &str = "rag-reranker";

/// Twardy cap liczby kandydatów wysyłanych do cross-encodera (plan §8 - kontrola
/// wąskiego gardła). Vector-search może zwrócić tysiące kandydatów; reranker
/// jest drogi, więc obcinamy wejście zanim trafi do modelu.
const MAX_CANDIDATES: usize = 200;

/// Pojedynczy kandydat z portu wejściowego - `id` zachowywany 1:1 na wyjściu,
/// `text` to treść pasaża wysyłana do rerankera. `doc_id`/`chunk_index` są
/// opcjonalne (obecne tylko dla wejścia vector-hits RAG); niosą je tu, żeby
/// po rerankingu odtworzyć cytaty w meta["rag_citations"] w nowej kolejności.
/// `vector_distance` to surowy dystans z vector-search (mniejszy = blizej) (0.0 poza ścieżką RAG) -
/// służy do degradacji do kolejności wektorowej gdy reranker jest niedostępny.
struct Candidate {
    id: String,
    text: String,
    doc_id: serde_json::Value,
    chunk_index: serde_json::Value,
    /// `path` / `location` of the hit, when its namespace stores them, and its
    /// project when it came from a search over several sources - kept so the
    /// rewritten citations still name the file and the place in it.
    place: serde_json::Map<String, serde_json::Value>,
    vector_distance: f32,
    /// Place of the hit in the TentaGraf passage list
    /// ([`super::vector::HIT_GRAPH_RANK`]); `None` when the graph did not rank it.
    graph_rank: Option<usize>,
}

impl Candidate {
    fn citation(&self, score: impl Into<serde_json::Value>) -> serde_json::Value {
        let mut cite = serde_json::json!({
            "doc_id": self.doc_id,
            "chunk_index": self.chunk_index,
            "text": self.text,
            "score": score.into(),
        });
        for (key, value) in &self.place {
            cite[key] = value.clone();
        }
        cite
    }
}

/// Kształt wejścia rozpoznany w `parse_input`. RAG vector-hits ma fallback
/// do kolejności wektorowej (hity niosą `score`); czysty kontrakt
/// `{query,candidates}` go nie ma (brak vector score) - degradacja nie dotyczy.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InputShape {
    Candidates,
    VectorHits,
}

/// Envelope meta key carrying the best relevance score of the last model rerank.
pub const META_TOP_SCORE: &str = "rerank_top_score";

/// Block setting: context slots behind the cut kept for the TentaGraf's best
/// passages the cut left out (0 = none).
const GRAPH_RESERVE_SETTING: &str = "tentagraf_reserve";

/// Block setting: how high in the TentaGraf list a passage must stand to take
/// a reserved slot.
const GRAPH_RESERVE_RANK_SETTING: &str = "tentagraf_reserve_rank";

const DEFAULT_GRAPH_RESERVE: usize = 2;
const MAX_GRAPH_RESERVE: usize = 10;

/// The reference method (HippoRAG 2) hands its reader the first five passages
/// of the PageRank list, so that is what "ranked highly by the graph" means.
const DEFAULT_GRAPH_RESERVE_RANK: usize = 5;
const MAX_GRAPH_RESERVE_RANK: usize = 50;

/// Meta key: how many passages took a reserved TentaGraf slot in this rerank.
/// Set only when the search hits carried graph ranks.
pub const META_GRAPH_RESERVED: &str = "tentagraf_reserved";

/// Meta key: the ref ids of those passages, in graph order.
pub const META_GRAPH_RESERVED_REF_IDS: &str = "tentagraf_reserved_ref_ids";

/// Key of a ranked entry and of a citation that holds a reserved slot; the
/// context blocks keep such a passage within their own passage cap.
pub(crate) const PASSAGE_GRAPH_RESERVED: &str = "tentagraf_reserved";

/// The reranker answers for the question as worded; the TentaGraf for what the
/// question's entities lead to. A passage reached through entities can score
/// low with a cross-encoder and still be the second half of a multi-hop
/// answer, so a few slots behind the cut belong to the graph.
///
/// "Ranked highly" is a RANK in the graph list (`max_rank`), not a share of
/// the top PageRank score: the stationary probabilities scale with the size of
/// the graph and half of the reset mass rests on passages by their dense
/// similarity, so a score share would admit a few passages on one project and
/// dozens on another, while a rank bounds both the noise and the cost.
#[derive(Clone, Copy)]
struct GraphReserve {
    slots: usize,
    max_rank: usize,
}

impl GraphReserve {
    fn from_node(node: &FlowNode) -> Self {
        let read = |key: &str, default: usize, max: usize| {
            node.config
                .get(key)
                .and_then(|v| v.as_u64())
                .map_or(default, |n| (n as usize).min(max))
        };
        Self {
            slots: read(GRAPH_RESERVE_SETTING, DEFAULT_GRAPH_RESERVE, MAX_GRAPH_RESERVE),
            max_rank: read(
                GRAPH_RESERVE_RANK_SETTING,
                DEFAULT_GRAPH_RESERVE_RANK,
                MAX_GRAPH_RESERVE_RANK,
            )
            .max(1),
        }
    }

    fn eligible(&self, candidate: &Candidate) -> bool {
        candidate.graph_rank.is_some_and(|rank| rank <= self.max_rank)
    }

    /// Whether this rerank reserves anything: the graph took part in the
    /// search and ranked one of the candidates high enough. Without the graph
    /// (switch off, graph skipped) no hit has a rank and the rerank is as it
    /// would be without this step.
    fn active(&self, candidates: &[Candidate]) -> bool {
        self.slots > 0 && candidates.iter().any(|c| self.eligible(c))
    }

    /// The graph's best eligible passages among `scored` (every candidate with
    /// its score) that `chosen` does not hold, in graph order. Each keeps the
    /// score it really got, so it neither raises the best score of the rerank
    /// nor jumps ahead of the passages the reranker preferred.
    fn pick<'a>(
        &self,
        scored: &[(f32, &'a Candidate)],
        chosen: &[(f32, &Candidate)],
    ) -> Vec<(f32, &'a Candidate)> {
        let mut left_out: Vec<(f32, &'a Candidate)> = scored
            .iter()
            .filter(|(_, c)| self.eligible(c) && chosen.iter().all(|(_, k)| k.id != c.id))
            .copied()
            .collect();
        left_out.sort_by_key(|(_, c)| c.graph_rank);
        left_out.truncate(self.slots);
        left_out
    }
}

pub struct RerankerNodeAdapter;

impl RerankerNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn pick_model(node: &FlowNode, envelope: &FlowEnvelope) -> String {
        if let Some(m) = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return m.to_string();
        }
        if let Some(m) = envelope
            .meta
            .get("rerank_model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return m.to_string();
        }
        DEFAULT_MODEL_ALIAS.to_string()
    }

    /// Wyciąga `query` + listę kandydatów z payload Json. Adapter toleruje DWA
    /// kształty wejścia:
    ///   1. kontrakt rerankera `{query, candidates:[{id,text}]}` - query bierze
    ///      z payloadu (`query`),
    ///   2. RAG vector-hits `{hits:[{ref_id, score, fields:{text,doc_id,
    ///      chunk_index}}]}` - query bierze z `meta["rag_query_text"]` (tekst
    ///      pytania zachowany przez embeddings node, bo po embeddingu payload to
    ///      wektor, nie tekst), a hity mapuje na kandydatów `{id:ref_id,
    ///      text:fields.text}` + niesie doc_id/chunk_index do odtworzenia cytatów.
    /// Wybór kształtu jest jawny po obecności klucza `candidates`/`hits` - bez
    /// zgadywania. `id` opcjonalny w kontrakcie #1 (fallback do pozycji).
    /// Obecność OBU kluczy jednocześnie to niejednoznaczność (realny vector
    /// output nie ma `candidates`) → czytelny błąd zamiast cichego wyboru.
    fn parse_input(envelope: &FlowEnvelope) -> Result<(String, Vec<Candidate>, InputShape)> {
        let obj = match &envelope.payload {
            FlowValue::Json(v) => v,
            other => {
                return Err(anyhow!(
                    "reranker adapter: payload must be Json, got {}",
                    other.kind()
                ))
            }
        };

        let has_candidates = obj.get("candidates").is_some();
        let has_hits = obj.get("hits").is_some();
        if has_candidates && has_hits {
            return Err(anyhow!(
                "reranker adapter: ambiguous reranker input (both candidates and hits)"
            ));
        }
        if has_candidates {
            let (query, candidates) = Self::parse_candidates_input(obj)?;
            return Ok((query, candidates, InputShape::Candidates));
        }
        if has_hits {
            let (query, candidates) = Self::parse_vector_hits_input(obj, envelope)?;
            return Ok((query, candidates, InputShape::VectorHits));
        }
        Err(anyhow!(
            "reranker adapter: payload Json must carry 'candidates' (\\{{query,candidates\\}}) \
             or 'hits' (vector-search output)"
        ))
    }

    /// Kontrakt #1: `{query, candidates:[{id,text}]}`.
    fn parse_candidates_input(obj: &serde_json::Value) -> Result<(String, Vec<Candidate>)> {
        let query = obj
            .get("query")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("reranker adapter: missing non-empty 'query' in payload"))?
            .to_string();

        let arr = obj
            .get("candidates")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("reranker adapter: missing 'candidates' array in payload"))?;

        let mut candidates = Vec::with_capacity(arr.len());
        for (pos, item) in arr.iter().enumerate() {
            let text = item
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("reranker adapter: candidate[{pos}] missing string 'text'"))?
                .to_string();
            let id = item
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(|s| s.to_string())
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                })
                .unwrap_or_else(|| pos.to_string());
            candidates.push(Candidate {
                id,
                text,
                doc_id: serde_json::Value::Null,
                chunk_index: serde_json::Value::Null,
                place: serde_json::Map::new(),
                vector_distance: 0.0,
                graph_rank: None,
            });
        }
        Ok((query, candidates))
    }

    /// Kontrakt #2: RAG vector-hits `{hits:[{ref_id, fields:{text,...}}]}` +
    /// query z `meta["rag_query_text"]`. Hity bez `fields.text` są pomijane
    /// (nie da się ich zrerankować ani zacytować), nie wywracają węzła.
    fn parse_vector_hits_input(
        obj: &serde_json::Value,
        envelope: &FlowEnvelope,
    ) -> Result<(String, Vec<Candidate>)> {
        let query = envelope
            .meta
            .get("rag_query_text")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "reranker adapter: vector-hits input wymaga query w meta['rag_query_text'] \
                     (tekst pytania stashowany przez embeddings node)"
                )
            })?
            .to_string();

        let arr = obj
            .get("hits")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("reranker adapter: 'hits' must be an array"))?;

        let mut candidates = Vec::with_capacity(arr.len());
        for hit in arr {
            let fields = hit.get("fields");
            let Some(text) = fields
                .and_then(|f| f.get("text"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let id = hit
                .get("ref_id")
                .and_then(|v| {
                    v.as_u64()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_str().map(|s| s.to_string()))
                })
                .unwrap_or_else(|| text.to_string());
            let doc_id = fields
                .and_then(|f| f.get("doc_id"))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            let chunk_index = fields
                .and_then(|f| f.get("chunk_index"))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            // The project of a hit of a search over several sources travels
            // with it, so the context still tells two projects' files apart.
            let place: serde_json::Map<String, serde_json::Value> = [
                "path",
                "location",
                crate::services::knowledge::PROJECT_ID_KEY,
                crate::services::knowledge::PROJECT_NAME_KEY,
            ]
            .into_iter()
            .filter_map(|key| {
                let v = fields.and_then(|f| f.get(key))?;
                v.as_str()
                    .filter(|s| !s.is_empty())
                    .map(|_| (key.to_string(), v.clone()))
            })
            .collect();
            let vector_distance = hit.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let graph_rank = hit
                .get(super::vector::HIT_GRAPH_RANK)
                .and_then(|v| v.as_u64())
                .map(|rank| rank as usize);
            candidates.push(Candidate {
                id,
                text: text.to_string(),
                doc_id,
                chunk_index,
                place,
                vector_distance,
                graph_rank,
            });
        }
        Ok((query, candidates))
    }

    /// Bug 2 (degradacja RAG) - gdy reranker niedostępny, buduje wynik z
    /// kandydatów posortowanych rosnąco po dystansie wektorowym, ucięty do top_n.
    /// Emituje `{ranked:[{id,score,text}]}` ze score=podobienstwo (1 - dystans) oraz
    /// nadpisuje meta["rag_citations"] (z vector score) - RAG odpowiada dalej.
    /// Wołane WYŁĄCZNIE na ścieżce vector-hits (gdzie vector_distance jest realny).
    fn degrade_to_vector_order(
        mut out: FlowEnvelope,
        candidates: &[Candidate],
        top_n: Option<usize>,
        min_score_ratio: Option<f32>,
        reserve: GraphReserve,
    ) -> FlowEnvelope {
        // The vector backend reports a metric DISTANCE (lower = closer), so the
        // order is ascending and the citation score is turned into a similarity.
        let mut scored: Vec<(f32, &Candidate)> = candidates
            .iter()
            .map(|c| (1.0 - c.vector_distance, c))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut chosen = scored.clone();
        // Passages far below the best hit are noise for the answer model: it
        // tends to summarise whatever it is handed, relevant or not.
        if let (Some(ratio), Some(best)) = (min_score_ratio, chosen.first().map(|(s, _)| *s)) {
            if best > 0.0 {
                chosen.retain(|(score, _)| *score >= best * ratio);
            }
        }
        if let Some(n) = top_n {
            chosen.truncate(n);
        }
        let reserved = reserve
            .active(candidates)
            .then(|| reserve.pick(&scored, &chosen));
        Self::write_result(&mut out, &chosen, reserved.as_deref(), true);
        out
    }

    /// Payload `ranked` and, on the RAG path, `rag_citations`: the passages the
    /// cut chose, then those holding a reserved TentaGraf slot. `reserved` is
    /// `None` when nothing was reserved for (no graph in the search), and then
    /// neither the entries nor the meta mention the graph.
    fn write_result(
        out: &mut FlowEnvelope,
        chosen: &[(f32, &Candidate)],
        reserved: Option<&[(f32, &Candidate)]>,
        is_rag: bool,
    ) {
        let entries = chosen
            .iter()
            .map(|entry| (entry, false))
            .chain(reserved.unwrap_or_default().iter().map(|entry| (entry, true)));
        let mut ranked_json = Vec::with_capacity(chosen.len());
        let mut citations = Vec::with_capacity(chosen.len());
        for ((score, cand), held) in entries {
            let mut entry = serde_json::json!({
                "id": cand.id,
                "score": score,
                "text": cand.text,
            });
            let mut cite = cand.citation(*score);
            if held {
                entry[PASSAGE_GRAPH_RESERVED] = serde_json::Value::Bool(true);
                entry[super::vector::HIT_GRAPH_RANK] = serde_json::json!(cand.graph_rank);
                cite[PASSAGE_GRAPH_RESERVED] = serde_json::Value::Bool(true);
            }
            ranked_json.push(entry);
            citations.push(cite);
        }

        // Inwariant (bug 1): na ścieżce vector-hits (RAG) ZAWSZE nadpisujemy
        // meta["rag_citations"] tym, co realnie poszło do LLM - także pustą
        // listą. Dla czystego kontraktu {query,candidates} nie dotykamy cytatów.
        if is_rag {
            out.meta.insert(
                "rag_citations".to_string(),
                serde_json::Value::Array(citations),
            );
        }
        if let Some(reserved) = reserved {
            let ref_ids: Vec<serde_json::Value> = reserved
                .iter()
                .map(|(_, c)| {
                    c.id.parse::<u64>()
                        .map_or_else(|_| serde_json::json!(c.id), |n| serde_json::json!(n))
                })
                .collect();
            out.meta.insert(
                META_GRAPH_RESERVED.to_string(),
                serde_json::json!(reserved.len()),
            );
            out.meta.insert(
                META_GRAPH_RESERVED_REF_IDS.to_string(),
                serde_json::Value::Array(ref_ids),
            );
        }
        out.payload = FlowValue::Json(serde_json::json!({ "ranked": ranked_json }));
    }
}

impl Default for RerankerNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for RerankerNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Json)]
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
            .ok_or_else(|| anyhow!("reranker adapter: missing input edge"))?;
        let envelope = &input.envelope;

        let model = Self::pick_model(node, envelope);
        let (query, mut candidates, shape) = Self::parse_input(envelope)?;

        // top_n: node.config -> envelope.meta. Bez wartości = wszystkie.
        let top_n = node
            .config
            .get("top_n")
            .and_then(|v| v.as_u64())
            .or_else(|| envelope.meta.get("top_n").and_then(|v| v.as_u64()))
            .map(|n| n as usize);

        let mut out: FlowEnvelope = (**envelope).clone();
        let is_rag = shape == InputShape::VectorHits;

        // Pusty zestaw kandydatów → pusty wynik (NIE błąd, NIE panic) - flow
        // retrievalu może legalnie nie znaleźć nic do zrangowania. Inwariant
        // (bug 1): na ścieżce RAG cytaty ZAWSZE odzwierciedlają to co realnie
        // poszło do LLM. Brak kandydatów = zero cytatów → wyczyść stare
        // vector-hity stashowane w meta przez vector node (inaczej output
        // emitowałby nierankowane cytaty mimo pustego kontekstu).
        if candidates.is_empty() {
            if is_rag {
                out.meta.insert(
                    "rag_citations".to_string(),
                    serde_json::Value::Array(Vec::new()),
                );
            }
            out.payload = FlowValue::Json(serde_json::json!({ "ranked": [] }));
            return Ok(out);
        }

        // `mode: "vector"` keeps the vector-search order and never calls a
        // model: a cross-encoder that scores independently of the query (seen
        // with GGUF Jina v3 / Qwen3 on llama.cpp) is worse than no rerank.
        let min_score_ratio = node
            .config
            .get("min_score_ratio")
            .and_then(|v| v.as_f64())
            .map(|r| r as f32);
        let reserve = GraphReserve::from_node(node);
        if is_rag && node.config.get("mode").and_then(|v| v.as_str()) == Some("vector") {
            return Ok(Self::degrade_to_vector_order(
                out,
                &candidates,
                top_n,
                min_score_ratio,
                reserve,
            ));
        }

        // Cap kandydatów PRZED dispatchem (kontrola wąskiego gardła §8).
        if candidates.len() > MAX_CANDIDATES {
            candidates.truncate(MAX_CANDIDATES);
        }

        // The first candidates of the search order stay in the result whatever
        // the model scores them: a cross-encoder rates prose, and the fragment
        // a question is about may be a table or a bare rate it rates low. With
        // candidates to keep the model scores all of them, so the kept ones
        // carry a real score too.
        let keep_top = node
            .config
            .get("keep_top")
            .and_then(|v| v.as_u64())
            .map_or(0, |n| n as usize)
            .min(candidates.len());

        // Cap top_n do liczby dostępnych kandydatów - backend nie powinien
        // zwrócić więcej wpisów niż dokumentów. A reserved TentaGraf slot
        // needs the score of every candidate as well.
        let reserving = reserve.active(&candidates);
        let effective_top_n = top_n
            .filter(|_| keep_top == 0 && !reserving)
            .map(|n| n.min(candidates.len()) as u32);

        let documents: Vec<String> = candidates.iter().map(|c| c.text.clone()).collect();
        let req = RerankRequest {
            model,
            query,
            documents,
            top_n: effective_top_n,
            user_id: ctx.user_id.clone(),
            user_role: ctx.user_role.clone(),
            flow_depth: ctx.subflow_depth,
            // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
            provenance: ctx.provenance(),
        };

        // Bug 2 (resilience): gdy dispatch rerankera zawiedzie (wszystkie
        // targety failover `rag-reranker` padły) i jesteśmy na ścieżce RAG,
        // degradujemy do kolejności vector-score (hity są już vector-scored) -
        // RAG ma odpowiadać także bez rerankera. Czysty kontrakt
        // {query,candidates} nie ma vector score, więc tam błąd jak dotąd.
        let response = match ctx.reranker.rerank(req).await {
            Ok(resp) => resp,
            Err(e) if is_rag => {
                warn!("reranker niedostępny, degradacja do vector order: {e}");
                return Ok(Self::degrade_to_vector_order(
                    out,
                    &candidates,
                    top_n,
                    min_score_ratio,
                    reserve,
                ));
            }
            Err(e) => return Err(anyhow!("reranker adapter: dispatcher failed: {e}")),
        };

        ctx.usage_sink.record(&node.id, response.usage);

        // Mapuj index → kandydat (id+text). Dispatcher gwarantuje malejące
        // sortowanie, ale i tak sortujemy obronnie po score; index spoza
        // zakresu to błąd kontraktu backendu.
        let mut ranked: Vec<(f32, usize, &Candidate)> = Vec::with_capacity(response.results.len());
        for r in &response.results {
            let cand = candidates.get(r.index).ok_or_else(|| {
                anyhow!(
                    "reranker adapter: backend index {} out of range ({} candidates)",
                    r.index,
                    candidates.len()
                )
            })?;
            ranked.push((r.score, r.index, cand));
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let scored: Vec<(f32, &Candidate)> =
            ranked.iter().map(|(score, _, cand)| (*score, *cand)).collect();

        // Ucięcie do top_n na wypadek gdyby backend zignorował parametr. The
        // kept search leaders take the places of the lowest-scored entries.
        if let Some(n) = top_n {
            let (kept, rest): (Vec<_>, Vec<_>) =
                ranked.into_iter().partition(|(_, index, _)| *index < keep_top);
            let room = n.saturating_sub(kept.len());
            ranked = kept.into_iter().chain(rest.into_iter().take(room)).collect();
            ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
            ranked.truncate(n.max(keep_top));
        }
        let ranked: Vec<(f32, &Candidate)> =
            ranked.into_iter().map(|(score, _, cand)| (score, cand)).collect();

        // How sure the reranker is of its best fragment: a flow branches on it
        // (a low score means the plain search found nothing certain). Read off
        // the cut alone - a reserved graph passage must not make the plain
        // search look surer than it was.
        let top_score = ranked.first().map(|(score, _)| *score).unwrap_or(0.0);
        out.meta
            .insert(META_TOP_SCORE.to_string(), serde_json::json!(top_score));

        // RAG E2.1 - cytaty odzwierciedlają RERANKOWANĄ kolejność i score
        // cross-encodera (lepszy sygnał niż surowy dystans wektorowy).
        let reserved = reserving.then(|| reserve.pick(&scored, &ranked));
        Self::write_result(&mut out, &ranked, reserved.as_deref(), is_rag);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatchers::{
        RerankDispatcher, RerankRequest, RerankResponse, RerankResult,
    };
    use crate::flow_engine::envelope::TokenUsage;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "r1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input(envelope: FlowEnvelope) -> NodeInput {
        NodeInput {
            from_node_id: "trigger".into(),
            from_port: "full".into(),
            envelope: Arc::new(envelope),
        }
    }

    /// Reranker który przypisuje score = długość tekstu (krótszy = wyżej gdy
    /// odwrócimy). Zwraca wyniki w kolejności WEJŚCIOWEJ (out-of-order po
    /// score) - adapter musi sam posortować malejąco.
    struct LenReranker {
        last_doc_count: Mutex<usize>,
        last_top_n: Mutex<Option<u32>>,
        last_flow_depth: Mutex<u8>,
    }

    #[async_trait]
    impl RerankDispatcher for LenReranker {
        async fn rerank(&self, req: RerankRequest) -> Result<RerankResponse> {
            *self.last_doc_count.lock().unwrap() = req.documents.len();
            *self.last_top_n.lock().unwrap() = req.top_n;
            *self.last_flow_depth.lock().unwrap() = req.flow_depth;
            // Score = liczba znaków; zwracamy w kolejności wejściowej.
            let results = req
                .documents
                .iter()
                .enumerate()
                .map(|(i, d)| RerankResult {
                    index: i,
                    score: d.len() as f32,
                })
                .collect();
            Ok(RerankResponse {
                results,
                usage: TokenUsage::default(),
            })
        }
    }

    fn payload(query: &str, candidates: serde_json::Value) -> FlowEnvelope {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Json(json!({ "query": query, "candidates": candidates }));
        env
    }

    /// RAG E2.1 - envelope w kształcie vector-hits (output vector node) z
    /// query w meta["rag_query_text"] (stashowanym przez embeddings node).
    fn vector_hits_env(query: &str, hits: serde_json::Value) -> FlowEnvelope {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Json(json!({
            "op": "search",
            "namespace": "passages",
            "hits": hits,
        }));
        env.meta.insert(
            "rag_query_text".into(),
            serde_json::Value::String(query.to_string()),
        );
        env
    }

    #[tokio::test]
    async fn sorts_descending_by_score_and_preserves_id_text() {
        let env = payload(
            "q",
            json!([
                {"id": "a", "text": "short"},
                {"id": "b", "text": "much longer passage"},
                {"id": "c", "text": "mid len"},
            ]),
        );
        let mut ctx = stub_ctx();
        ctx.reranker = Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        });

        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"model": "rag-reranker"})), &[input(env)], &ctx)
            .await
            .unwrap();

        let ranked = match out.payload {
            FlowValue::Json(v) => v.get("ranked").and_then(|r| r.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        assert_eq!(ranked.len(), 3);
        // Najdłuższy tekst ma najwyższy score → "b" pierwszy.
        assert_eq!(ranked[0]["id"], "b");
        assert_eq!(ranked[0]["text"], "much longer passage");
        // Malejąco: b > c > a.
        let scores: Vec<f64> = ranked
            .iter()
            .map(|r| r["score"].as_f64().unwrap())
            .collect();
        assert!(scores[0] >= scores[1] && scores[1] >= scores[2]);
        assert_eq!(ranked[2]["id"], "a");
    }

    #[tokio::test]
    async fn the_search_leader_stays_though_the_model_scores_it_lowest() {
        let env = payload(
            "q",
            json!([
                {"id": "table", "text": "12%"},
                {"id": "b", "text": "a much longer passage"},
                {"id": "c", "text": "a mid passage"},
                {"id": "d", "text": "short one"},
            ]),
        );
        let mut ctx = stub_ctx();
        ctx.reranker = Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        });
        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"top_n": 2, "keep_top": 1})), &[input(env)], &ctx)
            .await
            .unwrap();
        let ranked = match out.payload {
            FlowValue::Json(v) => v.get("ranked").and_then(|r| r.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        let ids: Vec<&str> = ranked.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["b", "table"]);
    }

    #[tokio::test]
    async fn truncates_to_top_n() {
        let env = payload(
            "q",
            json!([
                {"id": "a", "text": "aaaa"},
                {"id": "b", "text": "bbbbbbbb"},
                {"id": "c", "text": "cc"},
            ]),
        );
        let mut ctx = stub_ctx();
        let fake = Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        });
        ctx.reranker = fake.clone();

        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"top_n": 2})), &[input(env)], &ctx)
            .await
            .unwrap();

        let ranked = match out.payload {
            FlowValue::Json(v) => v.get("ranked").and_then(|r| r.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0]["id"], "b");
        // top_n przekazane do dispatchera (capnięte do liczby kandydatów).
        assert_eq!(*fake.last_top_n.lock().unwrap(), Some(2));
    }

    #[tokio::test]
    async fn empty_candidates_returns_empty_ranked_not_error() {
        let env = payload("q", json!([]));
        let ctx = stub_ctx();
        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();
        let ranked = match out.payload {
            FlowValue::Json(v) => v.get("ranked").and_then(|r| r.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        assert!(ranked.is_empty());
    }

    #[tokio::test]
    async fn caps_candidate_count_before_dispatch() {
        let big: Vec<serde_json::Value> = (0..MAX_CANDIDATES + 50)
            .map(|i| json!({"id": i.to_string(), "text": format!("doc {i}")}))
            .collect();
        let env = payload("q", json!(big));
        let mut ctx = stub_ctx();
        let fake = Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        });
        ctx.reranker = fake.clone();

        RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();

        // Dispatcher dostał najwyżej MAX_CANDIDATES dokumentów.
        assert_eq!(*fake.last_doc_count.lock().unwrap(), MAX_CANDIDATES);
    }

    #[tokio::test]
    async fn rejects_non_json_payload() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("not json".into());
        let ctx = stub_ctx();
        let err = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("must be Json"));
    }

    /// Domyślny stub `StubReranker` (deterministyczny) działa bez nadpisania -
    /// dowód że inne węzły z `stub_ctx` nie panickują na ctx.reranker.
    #[tokio::test]
    async fn default_stub_reranker_ranks_without_override() {
        let env = payload(
            "q",
            json!([
                {"id": "x", "text": "first"},
                {"id": "y", "text": "second"},
            ]),
        );
        let ctx = stub_ctx();
        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();
        let ranked = match out.payload {
            FlowValue::Json(v) => v.get("ranked").and_then(|r| r.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        // StubReranker: pierwszy dokument dostaje najwyższy score.
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0]["id"], "x");
    }

    /// RAG C2 (bug 1, recursion guard): adapter PROPAGUJE `ctx.subflow_depth`
    /// do `RerankRequest.flow_depth`. To ono pozwala dispatcherowi zasiać
    /// runtime-context głębokością, więc self-referencyjny rerank-flow narasta
    /// przez guard zamiast resetować do 0.
    #[tokio::test]
    async fn propagates_subflow_depth_into_request_flow_depth() {
        let env = payload("q", json!([{"id": "a", "text": "doc"}]));
        let mut ctx = stub_ctx();
        ctx.subflow_depth = 2;
        let fake = Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        });
        ctx.reranker = fake.clone();

        RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();

        assert_eq!(*fake.last_flow_depth.lock().unwrap(), 2);
    }

    /// RAG E2.1 - reranker bierze query z meta["rag_query_text"] i kandydatów z
    /// vector-hits (`{hits:[{ref_id,fields:{text}}]}`), mapując ref_id→id,
    /// fields.text→text. Bez tego query gubi się po embeddings (payload=wektor).
    #[tokio::test]
    async fn accepts_vector_hits_input_with_query_from_meta() {
        let env = vector_hits_env(
            "jakie jest pytanie?",
            json!([
                {"ref_id": 10, "score": 0.9, "fields": {"text": "short", "doc_id": "docA", "chunk_index": 0}},
                {"ref_id": 20, "score": 0.5, "fields": {"text": "much longer passage", "doc_id": "docB", "chunk_index": 3}},
            ]),
        );
        let mut ctx = stub_ctx();
        let fake = Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        });
        ctx.reranker = fake.clone();

        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"model": "rag-reranker"})), &[input(env)], &ctx)
            .await
            .unwrap();

        // Dispatcher dostał 2 dokumenty (z fields.text), query niepuste.
        assert_eq!(*fake.last_doc_count.lock().unwrap(), 2);
        let ranked = match &out.payload {
            FlowValue::Json(v) => v.get("ranked").and_then(|r| r.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        // LenReranker: najdłuższy tekst → najwyższy score → ref_id 20 (id="20").
        assert_eq!(ranked[0]["id"], "20");
        assert_eq!(ranked[0]["text"], "much longer passage");
    }

    /// Vector-hits bez query w meta → czytelny błąd (reranker nie ma czego rangować).
    #[tokio::test]
    async fn vector_hits_without_query_in_meta_is_error() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Json(json!({
            "hits": [{"ref_id": 1, "fields": {"text": "t"}}]
        }));
        let ctx = stub_ctx();
        let err = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("rag_query_text"), "był: {err}");
    }

    /// RAG E2.1 - po rerankingu meta["rag_citations"] odzwierciedla RERANKOWANĄ
    /// kolejność i score cross-encodera (nie surowy dystans wektorowy). Cytaty
    /// niosą doc_id/chunk_index/text/score z vector hits, ucięte do top_n.
    #[tokio::test]
    async fn rewrites_citations_in_reranked_order_with_reranker_score() {
        let env = vector_hits_env(
            "q",
            json!([
                {"ref_id": 10, "score": 0.1, "fields": {"text": "aa", "doc_id": "docA", "chunk_index": 1}},
                {"ref_id": 20, "score": 0.2, "fields": {"text": "bbbbbb", "doc_id": "docB", "chunk_index": 2}},
                {"ref_id": 30, "score": 0.3, "fields": {"text": "cccc", "doc_id": "docC", "chunk_index": 3}},
            ]),
        );
        let mut ctx = stub_ctx();
        ctx.reranker = Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        });

        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"top_n": 2})), &[input(env)], &ctx)
            .await
            .unwrap();

        let cites = out
            .meta
            .get("rag_citations")
            .and_then(|c| c.as_array())
            .cloned()
            .expect("meta.rag_citations przepisane przez reranker");
        // top_n=2, rerankowana kolejność wg długości tekstu: bbbbbb > cccc.
        assert_eq!(cites.len(), 2);
        assert_eq!(cites[0]["doc_id"], "docB");
        assert_eq!(cites[0]["chunk_index"].as_i64(), Some(2));
        assert_eq!(cites[0]["text"], "bbbbbb");
        assert_eq!(cites[1]["doc_id"], "docC");
        // Score to score rerankera (długość = 6.0 dla "bbbbbb"), malejąco.
        let s0 = cites[0]["score"].as_f64().unwrap();
        let s1 = cites[1]["score"].as_f64().unwrap();
        assert!(s0 >= s1, "cytaty malejąco po score rerankera: {s0} >= {s1}");
        // A flow branches on the best score, so it travels in the envelope.
        assert_eq!(out.meta[META_TOP_SCORE].as_f64(), Some(s0));
    }

    /// A cited fragment must stay traceable to its file: `path` and `location`
    /// of the hit survive the rewrite of `rag_citations`, and a hit without them
    /// (the addon's namespace) gets neither key.
    #[tokio::test]
    async fn citations_keep_the_file_path_and_location_of_the_hit() {
        let env = vector_hits_env(
            "q",
            json!([
                {"ref_id": 10, "score": 0.1, "fields": {"text": "aa", "doc_id": "docA", "chunk_index": 1, "path": "docs/a.pdf", "location": "page 3"}},
                {"ref_id": 20, "score": 0.2, "fields": {"text": "bbbbbb", "doc_id": "docB", "chunk_index": 2}},
            ]),
        );
        let mut ctx = stub_ctx();
        ctx.reranker = Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        });
        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();
        let cites = out.meta["rag_citations"].as_array().unwrap().clone();
        let a = cites.iter().find(|c| c["doc_id"] == "docA").unwrap();
        assert_eq!(a["path"], "docs/a.pdf");
        assert_eq!(a["location"], "page 3");
        let b = cites.iter().find(|c| c["doc_id"] == "docB").unwrap();
        assert!(b.get("path").is_none() && b.get("location").is_none());
    }

    /// Dispatcher który ZAWSZE zawodzi - symuluje padnięcie wszystkich
    /// targetów failover `rag-reranker` (degradacja na ścieżce RAG).
    struct FailingReranker;

    #[async_trait]
    impl RerankDispatcher for FailingReranker {
        async fn rerank(&self, _req: RerankRequest) -> Result<RerankResponse> {
            Err(anyhow!("wszystkie targety rag-reranker padły"))
        }
    }

    /// Bug 1 - vector-hits gdzie WSZYSTKIE hity są bez `fields.text`:
    /// candidates puste → ranked=[] ORAZ meta["rag_citations"]=[] (NIE stare
    /// vector-hity stashowane przez vector node). Inwariant: cytaty odzwierciedlają
    /// realny kontekst LLM.
    #[tokio::test]
    async fn vector_hits_all_without_text_clears_stale_citations() {
        let mut env = vector_hits_env(
            "q",
            json!([
                {"ref_id": 1, "score": 0.9, "fields": {"doc_id": "docA", "chunk_index": 0}},
                {"ref_id": 2, "score": 0.5, "fields": {"text": "", "doc_id": "docB", "chunk_index": 1}},
            ]),
        );
        // Stare cytaty stashowane przez vector node - muszą zostać wyczyszczone.
        env.meta.insert(
            "rag_citations".into(),
            json!([{"doc_id": "stale", "chunk_index": 0, "text": "old", "score": 0.9}]),
        );
        let ctx = stub_ctx();

        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();

        let ranked = match &out.payload {
            FlowValue::Json(v) => v.get("ranked").and_then(|r| r.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        assert!(ranked.is_empty());
        let cites = out
            .meta
            .get("rag_citations")
            .and_then(|c| c.as_array())
            .expect("rag_citations nadpisane na []");
        assert!(cites.is_empty(), "stare cytaty muszą zniknąć: {cites:?}");
    }

    /// Bug 2 - gdy reranker padnie na ścieżce RAG, węzeł degraduje do kolejności
    /// kolejności wektorowej (NIE wywraca flow). Wynik = hity posortowane rosnąco
    /// po dystansie (najbliższe pierwsze), ucięte do top_n, + cytaty z podobieństwem.
    #[tokio::test]
    async fn reranker_failure_degrades_to_vector_order() {
        let env = vector_hits_env(
            "q",
            json!([
                {"ref_id": 10, "score": 0.3, "fields": {"text": "low", "doc_id": "docA", "chunk_index": 0}},
                {"ref_id": 20, "score": 0.9, "fields": {"text": "high", "doc_id": "docB", "chunk_index": 1}},
                {"ref_id": 30, "score": 0.6, "fields": {"text": "mid", "doc_id": "docC", "chunk_index": 2}},
            ]),
        );
        let mut ctx = stub_ctx();
        ctx.reranker = Arc::new(FailingReranker);

        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"top_n": 2})), &[input(env)], &ctx)
            .await
            .expect("RAG degraduje do vector order zamiast wywracać flow");

        let ranked = match &out.payload {
            FlowValue::Json(v) => v.get("ranked").and_then(|r| r.as_array()).cloned().unwrap(),
            other => panic!("expected Json, got {other:?}"),
        };
        // Najmniejszy dystans pierwszy: 0.3 (low) < 0.6 (mid), ucięte do top_n=2.
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0]["id"], "10");
        assert_eq!(ranked[0]["text"], "low");
        assert_eq!(ranked[0]["score"].as_f64().unwrap(), (1.0_f32 - 0.3) as f64);
        assert_eq!(ranked[1]["id"], "30");

        // Cytaty z vector score, w tej samej (vector) kolejności.
        let cites = out
            .meta
            .get("rag_citations")
            .and_then(|c| c.as_array())
            .expect("cytaty z degradacji vector order");
        assert_eq!(cites.len(), 2);
        assert_eq!(cites[0]["doc_id"], "docA");
        assert_eq!(cites[0]["score"].as_f64().unwrap(), (1.0_f32 - 0.3) as f64);
    }

    /// Bug 2 - generyczny kontrakt {query,candidates} (brak vector score) NIE ma
    /// fallbacku: gdy reranker padnie → błąd flow (jak dotąd).
    #[tokio::test]
    async fn reranker_failure_on_candidates_input_is_error() {
        let env = payload("q", json!([{"id": "a", "text": "x"}]));
        let mut ctx = stub_ctx();
        ctx.reranker = Arc::new(FailingReranker);
        let err = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("dispatcher failed"), "był: {err}");
    }

    /// Bug 3 - wejście z OBOMA `candidates` i `hits` → czytelny błąd
    /// (niejednoznaczność), nie ciche wygranie candidates.
    #[tokio::test]
    async fn both_candidates_and_hits_is_ambiguous_error() {
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Json(json!({
            "query": "q",
            "candidates": [{"id": "a", "text": "x"}],
            "hits": [{"ref_id": 1, "score": 0.5, "fields": {"text": "y"}}],
        }));
        let ctx = stub_ctx();
        let err = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("ambiguous reranker input"),
            "był: {err}"
        );
    }

    fn len_reranker() -> Arc<LenReranker> {
        Arc::new(LenReranker {
            last_doc_count: Mutex::new(0),
            last_top_n: Mutex::new(None),
            last_flow_depth: Mutex::new(0),
        })
    }

    /// Search hits of one question: the dense/words leaders are long (the
    /// length reranker likes them), the graph's passages are short.
    fn graph_hits(with_ranks: bool) -> serde_json::Value {
        let rank = |r: u64| if with_ranks { json!(r) } else { serde_json::Value::Null };
        let hits = json!([
            {"ref_id": 1, "score": 0.1, "graph_rank": rank(6), "fields": {"text": "a long dense leader", "doc_id": "d1", "chunk_index": 0}},
            {"ref_id": 2, "score": 0.2, "fields": {"text": "second long one", "doc_id": "d1", "chunk_index": 1}},
            {"ref_id": 3, "score": 0.3, "graph_rank": rank(2), "fields": {"text": "hop B", "doc_id": "d2", "chunk_index": 4}},
            {"ref_id": 4, "score": 0.4, "graph_rank": rank(9), "fields": {"text": "far", "doc_id": "d2", "chunk_index": 5}},
            {"ref_id": 5, "score": 0.5, "graph_rank": rank(1), "fields": {"text": "hop A", "doc_id": "d3", "chunk_index": 2}},
            {"ref_id": 6, "score": 0.6, "graph_rank": rank(3), "fields": {"text": "hop", "doc_id": "d3", "chunk_index": 3}},
        ]);
        // A hit the graph did not rank has no key at all, as the vector block
        // writes it.
        let mut hits = hits;
        for hit in hits.as_array_mut().unwrap() {
            if hit["graph_rank"].is_null() {
                hit.as_object_mut().unwrap().remove("graph_rank");
            }
        }
        hits
    }

    fn ranked_ids(out: &FlowEnvelope) -> Vec<String> {
        match &out.payload {
            FlowValue::Json(v) => v["ranked"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_string())
                .collect(),
            other => panic!("expected Json, got {other:?}"),
        }
    }

    /// The graph's best passages the cut left out take the reserved slots, in
    /// graph order, behind the reranker's choice; a passage beyond the graph
    /// rank window or already chosen takes none. They keep their real score,
    /// carry the reserved mark into the citations, and the run records them.
    #[tokio::test]
    async fn reserved_slots_take_the_graph_passages_the_cut_left_out() {
        let env = vector_hits_env("q", graph_hits(true));
        let mut ctx = stub_ctx();
        let fake = len_reranker();
        ctx.reranker = fake.clone();
        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"top_n": 2})), &[input(env)], &ctx)
            .await
            .unwrap();

        // Cut: the two long passages (ref 1 is graph rank 6, outside the
        // window, and is chosen anyway). Reserved: ranks 1 and 2 of the graph;
        // rank 3 finds no slot, rank 9 is outside the window.
        assert_eq!(ranked_ids(&out), ["1", "2", "5", "3"]);
        assert_eq!(
            *fake.last_top_n.lock().unwrap(),
            None,
            "every candidate is scored when a slot is reserved"
        );
        assert_eq!(out.meta[META_GRAPH_RESERVED], 2);
        assert_eq!(out.meta[META_GRAPH_RESERVED_REF_IDS], json!([5, 3]));

        let cites = out.meta["rag_citations"].as_array().unwrap();
        assert_eq!(cites.len(), 4);
        assert!(cites[..2].iter().all(|c| c.get(PASSAGE_GRAPH_RESERVED).is_none()));
        assert!(cites[2..].iter().all(|c| c[PASSAGE_GRAPH_RESERVED] == true));
        assert_eq!(cites[2]["text"], "hop A");
        assert_eq!(cites[2]["score"].as_f64(), Some("hop A".len() as f64));
        assert_eq!(
            out.meta[META_TOP_SCORE].as_f64(),
            Some("a long dense leader".len() as f64)
        );
    }

    /// Without graph ranks (switch off, graph skipped) or with the reserve set
    /// to 0 the rerank is exactly the plain one: same payload, same meta, the
    /// backend asked for `top_n` only.
    #[tokio::test]
    async fn without_the_graph_the_rerank_is_unchanged() {
        let run = |hits: serde_json::Value, config: serde_json::Value, skipped: bool| async move {
            let mut env = vector_hits_env("q", hits);
            if skipped {
                env.meta.insert("tentagraf_skipped".into(), json!("incomplete"));
            }
            let mut ctx = stub_ctx();
            let fake = len_reranker();
            ctx.reranker = fake.clone();
            let mut out = RerankerNodeAdapter::new()
                .execute(&node(config), &[input(env)], &ctx)
                .await
                .unwrap();
            out.meta.remove("tentagraf_skipped");
            let top_n = *fake.last_top_n.lock().unwrap();
            (out, top_n)
        };
        let (off, off_top_n) = run(graph_hits(false), json!({"top_n": 2}), false).await;
        assert_eq!(ranked_ids(&off), ["1", "2"]);
        assert_eq!(off_top_n, Some(2));
        assert!(!off.meta.contains_key(META_GRAPH_RESERVED));
        assert!(!off.meta.contains_key(META_GRAPH_RESERVED_REF_IDS));

        let (skipped, skipped_top_n) = run(graph_hits(false), json!({"top_n": 2}), true).await;
        assert_eq!(skipped.payload, off.payload);
        assert_eq!(skipped.meta, off.meta);
        assert_eq!(skipped_top_n, off_top_n);

        let (zero, zero_top_n) =
            run(graph_hits(true), json!({"top_n": 2, "tentagraf_reserve": 0}), false).await;
        assert_eq!(zero.payload, off.payload);
        assert_eq!(zero.meta, off.meta);
        assert_eq!(zero_top_n, off_top_n);
    }

    /// A reserved passage the model scored above everything the cut kept (the
    /// cut holds only the search leader) does not become the best score: the
    /// flow's certainty gate reads the cut alone.
    #[tokio::test]
    async fn a_reserved_passage_never_raises_the_top_score() {
        let env = vector_hits_env(
            "q",
            json!([
                {"ref_id": 1, "score": 0.1, "fields": {"text": "lead", "doc_id": "d1", "chunk_index": 0}},
                {"ref_id": 2, "score": 0.2, "graph_rank": 1, "fields": {"text": "a much longer graph passage", "doc_id": "d2", "chunk_index": 0}},
            ]),
        );
        let mut ctx = stub_ctx();
        ctx.reranker = len_reranker();
        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"top_n": 1, "keep_top": 1})), &[input(env)], &ctx)
            .await
            .unwrap();
        assert_eq!(ranked_ids(&out), ["1", "2"]);
        assert_eq!(out.meta[META_TOP_SCORE].as_f64(), Some("lead".len() as f64));
        assert_eq!(out.meta[META_GRAPH_RESERVED_REF_IDS], json!([2]));
    }

    /// The graph ranked a passage the cut already holds: nothing is added
    /// twice, and the run says the graph took part with nothing to add.
    #[tokio::test]
    async fn a_graph_passage_in_the_cut_takes_no_reserved_slot() {
        let env = vector_hits_env(
            "q",
            json!([
                {"ref_id": 1, "score": 0.1, "graph_rank": 1, "fields": {"text": "the longest passage", "doc_id": "d1", "chunk_index": 0}},
                {"ref_id": 2, "score": 0.2, "fields": {"text": "short", "doc_id": "d1", "chunk_index": 1}},
            ]),
        );
        let mut ctx = stub_ctx();
        ctx.reranker = len_reranker();
        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({"top_n": 1})), &[input(env)], &ctx)
            .await
            .unwrap();
        assert_eq!(ranked_ids(&out), ["1"]);
        assert_eq!(out.meta[META_GRAPH_RESERVED], 0);
        assert_eq!(out.meta[META_GRAPH_RESERVED_REF_IDS], json!([]));
    }

    /// The vector-order mode reserves the same way, past its score threshold.
    #[tokio::test]
    async fn vector_order_mode_reserves_graph_slots_past_the_threshold() {
        let env = vector_hits_env(
            "q",
            json!([
                {"ref_id": 1, "score": 0.1, "fields": {"text": "near", "doc_id": "d1", "chunk_index": 0}},
                {"ref_id": 2, "score": 0.2, "fields": {"text": "near too", "doc_id": "d1", "chunk_index": 1}},
                {"ref_id": 3, "score": 0.95, "graph_rank": 4, "fields": {"text": "far hop", "doc_id": "d2", "chunk_index": 0}},
            ]),
        );
        let out = RerankerNodeAdapter::new()
            .execute(
                &node(json!({"mode": "vector", "top_n": 5, "min_score_ratio": 0.5})),
                &[input(env)],
                &stub_ctx(),
            )
            .await
            .unwrap();
        assert_eq!(ranked_ids(&out), ["1", "2", "3"]);
        assert_eq!(out.meta[META_GRAPH_RESERVED_REF_IDS], json!([3]));
        let cites = out.meta["rag_citations"].as_array().unwrap();
        assert_eq!(cites[2][PASSAGE_GRAPH_RESERVED], true);
    }

    /// Czysty kontrakt {query,candidates} NIE dotyka meta["rag_citations"]
    /// (brak pól RAG) - generyczny rerank poza RAG nie wstrzykuje cytatów.
    #[tokio::test]
    async fn candidates_input_does_not_touch_citations() {
        let env = payload("q", json!([{"id": "a", "text": "x"}]));
        let ctx = stub_ctx();
        let out = RerankerNodeAdapter::new()
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .unwrap();
        assert!(out.meta.get("rag_citations").is_none());
    }
}
