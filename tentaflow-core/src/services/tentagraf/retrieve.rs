// ===== File: services/tentagraf/retrieve.rs - passage ranking by the TentaGraf (facts, filter, seeds, PPR) =====
//
// The retrieval of the reference method, step by step:
//   1. every fact is scored by the inner product of its unit vector with the
//      question's, and the scores are min-max normalized over ALL facts;
//   2. the top `candidates` (5) facts go to a model that keeps only those
//      that help answer the question (recognition memory); an empty answer
//      ends here with an empty list - dense search is already a list of its
//      own in the fusion, so there is no dense fallback to imitate;
//   3. each end x of a kept fact f gets score(f) / |P(x)| (|P(x)| = passages
//      containing x), averaged over the kept facts naming x; the best
//      `seed_entities` (5) entities are seeds;
//   4. every passage is a seed with min-max(cos(question, passage));
//   5. Personalized PageRank (damping 0.5) over the undirected graph of
//      entities and passages ranks the passages.
//
// One deliberate change to step 4: the reference gives each passage
// 0.05 x its score, so the passage share of the reset mass grows with the
// corpus and the ranking drifts towards dense order. Here passages hold a
// FIXED share (`passage_mass_share`) of the reset mass and entities the rest,
// whatever the corpus size.
//
// The graph (adjacency, fact and passage vectors, entity specificity) is
// built once per store state and kept in a small LRU in memory.
//
// Example:
//   let question = Question { text, vector: &vector, embedding_model: "bge-m3" };
//   let outcome = retrieve(&pool, &project_id, question, &prompt, &model, &settings).await?;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use rusqlite::Connection;

use super::csr::Csr;
use super::normalize::normalize;
use super::openie::{parse_filtered_facts, Example};
use super::ppr::personalized_pagerank;
use super::{
    any_file_without_graph, entity_pair_weights, fact_rows, index_meta, passage_entity_links,
    passage_rows, prompts, ChatReply, ChatRole, ChatTurn, Result, TentaGrafError,
};
use crate::db::DbPool;

/// Answer limit of the fact filter, sized for a reasoning model that thinks
/// before it names the facts it keeps.
pub const FILTER_MAX_TOKENS: u32 = 16_000;

/// Filter limits earlier builds seeded; a row still holding one was never
/// tuned by an admin and takes [`FILTER_MAX_TOKENS`].
pub const FILTER_SEEDED_MAX_TOKENS: &[u32] = &[512];

/// Tunables of one retrieval. The defaults are the reference method's, except
/// `passage_mass_share` (see the file header).
#[derive(Debug, Clone, PartialEq)]
pub struct RetrieveSettings {
    /// Top facts shown to the filter.
    pub candidates: usize,
    /// Entities kept as seeds.
    pub seed_entities: usize,
    /// Share of the reset mass held by passages, the rest by entity seeds.
    pub passage_mass_share: f64,
    /// Probability of following an edge in PageRank.
    pub damping: f64,
    pub max_iterations: usize,
    pub tolerance: f64,
    /// Passages returned.
    pub top_k: usize,
}

impl Default for RetrieveSettings {
    fn default() -> Self {
        Self {
            candidates: 5,
            seed_entities: 5,
            passage_mass_share: 0.5,
            damping: 0.5,
            max_iterations: 100,
            tolerance: 1e-10,
            top_k: 50,
        }
    }
}

/// What the filter model is told: its system prompt and the examples replayed
/// as user/assistant turns before the question.
#[derive(Debug, Clone, PartialEq)]
pub struct FilterPrompt {
    pub system: String,
    pub examples: Vec<Example>,
}

impl FilterPrompt {
    /// The built-in prompt with its one-shot example.
    pub fn factory() -> Self {
        Self {
            system: prompts::FILTER_SYSTEM_PROMPT.to_string(),
            examples: vec![factory_example()],
        }
    }
}

/// The one-shot example of the built-in filter prompt.
pub fn factory_example() -> Example {
    Example {
        user: prompts::filter_user_turn(
            prompts::FILTER_EXAMPLE_QUESTION,
            prompts::FILTER_EXAMPLE_CANDIDATES,
        ),
        assistant: prompts::FILTER_EXAMPLE_ANSWER.to_string(),
    }
}

/// Runs the filter's chat completion. An error aborts the retrieval.
#[async_trait]
pub trait FilterModel: Send + Sync {
    async fn complete(&self, turns: &[ChatTurn]) -> anyhow::Result<ChatReply>;
}

/// Why the graph took no part in a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Some indexed file has no graph: a partial graph would rank the files it
    /// covers above the ones it does not.
    Incomplete,
    /// The vectors were invalidated and wait for re-embedding.
    StaleEmbeddings,
    /// The question was embedded by another model than the graph, or in
    /// another number of dimensions.
    EmbeddingMismatch,
    /// Entity identifiers are only comparable within the same normalization.
    NormalizationMismatch,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::Incomplete => "incomplete",
            SkipReason::StaleEmbeddings => "stale_embeddings",
            SkipReason::EmbeddingMismatch => "embedding_mismatch",
            SkipReason::NormalizationMismatch => "normalization_mismatch",
        }
    }
}

impl super::IndexMeta {
    pub(crate) fn search_dimension(
        &self,
        target: &str,
    ) -> std::result::Result<Option<usize>, SkipReason> {
        if self.stale_embeddings {
            return Err(SkipReason::StaleEmbeddings);
        }
        if self.normalization != super::normalize::NORMALIZATION {
            return Err(SkipReason::NormalizationMismatch);
        }
        if self.embedding_dim.is_some() && self.embedding_target_model != target {
            return Err(SkipReason::EmbeddingMismatch);
        }
        Ok(self.embedding_dim)
    }
}

/// One passage of the graph's ranking.
#[derive(Debug, Clone, PartialEq)]
pub struct RankedPassage {
    pub ref_id: u64,
    pub doc_id: String,
    pub chunk_index: i64,
    /// Stationary probability of the passage node.
    pub score: f64,
}

/// The graph's list for one question and how it came about.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ranking {
    pub passages: Vec<RankedPassage>,
    /// Facts shown to the filter.
    pub candidates: usize,
    /// Facts the filter kept.
    pub kept_facts: usize,
    /// Entities seeding the walk.
    pub seed_entities: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Retrieval {
    Skipped(SkipReason),
    Ranked(Ranking),
}

/// A fact as retrieval needs it: graph positions of its ends and the words
/// the filter reads.
#[derive(Debug, Clone, PartialEq)]
pub struct FactNode {
    pub subject: usize,
    pub object: usize,
    pub words: [String; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct PassageNode {
    pub ref_id: u64,
    pub doc_id: String,
    pub chunk_index: i64,
}

/// The graph of one store state. Nodes `0..entities` are entities (sorted by
/// id), nodes `entities..entities + passages` are passages (sorted by key).
#[derive(Debug)]
pub struct GraphIndex {
    dim: usize,
    entity_ids: Vec<String>,
    /// |P(x)| per entity node.
    entity_passages: Vec<usize>,
    facts: Vec<FactNode>,
    fact_vectors: Vec<f32>,
    passages: Vec<PassageNode>,
    passage_vectors: Vec<f32>,
    csr: Csr,
}

impl GraphIndex {
    /// Reads the graph from the TentaGraf tables. The caller holds a read
    /// transaction, so the five reads see one state.
    pub fn load(conn: &Connection, dim: usize) -> Result<GraphIndex> {
        Self::from_rows(
            dim,
            fact_rows(conn)?,
            passage_rows(conn)?,
            passage_entity_links(conn)?,
            entity_pair_weights(conn)?,
            &[],
        )
    }

    /// Every connection already exposes only its permitted support rows.
    /// Source-local ref_ids are recycled across independent vector stores,
    /// so allocate a dense, deterministic passage space before the walk.
    pub(crate) fn compose(
        sources: &[(&str, &Connection)],
        dim: usize,
        document_edges: &[(String, String)],
        key: &str,
        revision: &str,
    ) -> Result<Arc<Self>> {
        // The probe width selects the participating stores even when the
        // underlying set of authorized documents is unchanged.
        if let Some(index) = cache().lock().get(key, revision, dim as i64) {
            return Ok(index);
        }
        let mut facts = Vec::new();
        let mut passages = Vec::new();
        let mut links = Vec::new();
        let mut pairs = Vec::new();
        for &(prefix, conn) in sources {
            let mut local = HashMap::new();
            for mut passage in passage_rows(conn)? {
                let id = passages.len() as u64 + 1;
                local.insert(passage.ref_id, id);
                passage.ref_id = id;
                passage.doc_id = format!("{prefix}\0{}", passage.doc_id);
                passages.push(passage);
            }
            for (id, entity) in passage_entity_links(conn)? {
                let id = *local
                    .get(&id)
                    .ok_or_else(|| TentaGrafError::Corrupt("unbound source passage".into()))?;
                links.push((id, entity));
            }
            facts.extend(fact_rows(conn)?);
            // Parallel edges contribute their summed weight to the same
            // neighbour. No new synonym is inferred across stores.
            pairs.extend(entity_pair_weights(conn)?);
        }
        let index = Arc::new(Self::from_rows(
            dim,
            facts,
            passages,
            links,
            pairs,
            document_edges,
        )?);
        cache().lock().put(key, revision, dim as i64, index.clone());
        Ok(index)
    }

    fn from_rows(
        dim: usize,
        facts: Vec<super::FactRow>,
        passages: Vec<super::PassageRow>,
        links: Vec<(u64, String)>,
        pairs: Vec<super::EntityPairWeight>,
        document_edges: &[(String, String)],
    ) -> Result<Self> {
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for fact in &facts {
            ids.insert(&fact.subject_id);
            ids.insert(&fact.object_id);
        }
        for (_, entity) in &links {
            ids.insert(entity);
        }
        for pair in &pairs {
            ids.insert(&pair.a);
            ids.insert(&pair.b);
        }
        let entity_ids: Vec<String> = ids.into_iter().map(str::to_string).collect();
        let entity_at: HashMap<&str, usize> = entity_ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        let entity_count = entity_ids.len();
        let passage_at: HashMap<u64, usize> = passages
            .iter()
            .enumerate()
            .map(|(i, p)| (p.ref_id, entity_count + i))
            .collect();

        let corrupt = |what: &str| TentaGrafError::Corrupt(what.to_string());
        let mut edges: Vec<(usize, usize, f64)> = Vec::with_capacity(pairs.len() + links.len());
        for pair in &pairs {
            edges.push((
                entity_at[pair.a.as_str()],
                entity_at[pair.b.as_str()],
                f64::from(pair.weight),
            ));
        }
        let mut entity_passages = vec![0usize; entity_count];
        for (ref_id, entity) in &links {
            let passage = *passage_at
                .get(ref_id)
                .ok_or_else(|| corrupt("passage link names no passage"))?;
            let entity = entity_at[entity.as_str()];
            entity_passages[entity] += 1;
            edges.push((passage, entity, 1.0));
        }

        if !document_edges.is_empty() {
            // Connect one representative per document. A cartesian product
            // would give long documents more influence for the same link.
            let mut roots = HashMap::new();
            for (i, p) in passages.iter().enumerate() {
                let entry = roots
                    .entry(p.doc_id.as_str())
                    .or_insert((p.chunk_index, entity_count + i));
                if p.chunk_index < entry.0 {
                    *entry = (p.chunk_index, entity_count + i);
                }
            }
            for (a, b) in document_edges {
                if let (Some((_, left)), Some((_, right))) =
                    (roots.get(a.as_str()), roots.get(b.as_str()))
                {
                    edges.push((*left, *right, 1.0));
                }
            }
        }

        let mut fact_vectors = Vec::with_capacity(facts.len() * dim);
        let mut fact_nodes = Vec::with_capacity(facts.len());
        for fact in facts {
            if fact.embedding.len() != dim {
                return Err(corrupt("fact vector dimension"));
            }
            fact_vectors.extend_from_slice(&fact.embedding);
            fact_nodes.push(FactNode {
                subject: entity_at[fact.subject_id.as_str()],
                object: entity_at[fact.object_id.as_str()],
                words: [fact.subject_name, fact.predicate, fact.object_name],
            });
        }
        let mut passage_vectors = Vec::with_capacity(passages.len() * dim);
        let mut passage_nodes = Vec::with_capacity(passages.len());
        for passage in passages {
            if passage.embedding.len() != dim {
                return Err(corrupt("passage vector dimension"));
            }
            passage_vectors.extend_from_slice(&passage.embedding);
            passage_nodes.push(PassageNode {
                ref_id: passage.ref_id,
                doc_id: passage.doc_id,
                chunk_index: passage.chunk_index,
            });
        }
        let csr = Csr::from_undirected(entity_count + passage_nodes.len(), &edges);
        Ok(GraphIndex {
            dim,
            entity_ids,
            entity_passages,
            facts: fact_nodes,
            fact_vectors,
            passages: passage_nodes,
            passage_vectors,
            csr,
        })
    }

    /// Bytes held, for the memory budget of the cache.
    fn heap_bytes(&self) -> usize {
        let strings: usize = self.entity_ids.iter().map(String::len).sum::<usize>()
            + self
                .facts
                .iter()
                .flat_map(|f| f.words.iter())
                .map(String::len)
                .sum::<usize>()
            + self.passages.iter().map(|p| p.doc_id.len()).sum::<usize>();
        strings
            + (self.fact_vectors.len() + self.passage_vectors.len()) * std::mem::size_of::<f32>()
            + self.entity_passages.len() * std::mem::size_of::<usize>()
            + self.facts.len() * std::mem::size_of::<FactNode>()
            + self.passages.len() * std::mem::size_of::<PassageNode>()
            + self.csr.heap_bytes()
    }
}

/// Min-max normalized scores of every fact against the unit question vector.
/// A zero range gives every fact 1 (the reference's convention).
pub fn fact_scores(index: &GraphIndex, query: &[f32]) -> Vec<f32> {
    min_max(similarities(&index.fact_vectors, index.dim, query))
}

/// Min-max normalized cosine of every passage with the question.
pub fn passage_scores(index: &GraphIndex, query: &[f32]) -> Vec<f32> {
    min_max(similarities(&index.passage_vectors, index.dim, query))
}

fn similarities(matrix: &[f32], dim: usize, query: &[f32]) -> Vec<f32> {
    matrix
        .chunks_exact(dim)
        .map(|row| row.iter().zip(query).map(|(a, b)| a * b).sum())
        .collect()
}

fn min_max(scores: Vec<f32>) -> Vec<f32> {
    let lo = scores.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let range = hi - lo;
    // NaN (a NaN score) and a flat list both leave nothing to scale.
    if range.is_nan() || range <= 0.0 {
        return vec![1.0; scores.len()];
    }
    scores.into_iter().map(|s| (s - lo) / range).collect()
}

/// The `n` best facts, best first; equal scores keep fact order.
pub fn top_facts(scores: &[f32], n: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).collect();
    let best = |&a: &usize, &b: &usize| scores[b].total_cmp(&scores[a]).then(a.cmp(&b));
    if n < order.len() {
        order.select_nth_unstable_by(n, best);
        order.truncate(n);
    }
    order.sort_unstable_by(best);
    order
}

/// Candidates the filter kept, as positions in `candidates`, in the filter's
/// order without repeats. A kept fact is the candidate with the same
/// normalized words; failing that, the only candidate with the same normalized
/// subject and object (the model rephrased the relation). Anything else is
/// dropped: unlike the reference, which maps every answer to its closest
/// candidate, a fact the model invented never becomes a seed.
pub fn match_kept(candidates: &[[String; 3]], kept: &[[String; 3]]) -> Vec<usize> {
    let norm = |words: &[String; 3]| words.clone().map(|w| normalize(&w).unwrap_or_default());
    let normalized: Vec<[String; 3]> = candidates.iter().map(norm).collect();
    let mut picked = Vec::new();
    for fact in kept {
        let fact = norm(fact);
        let exact = normalized.iter().position(|c| *c == fact);
        let found = exact.or_else(|| {
            let mut ends = normalized
                .iter()
                .enumerate()
                .filter(|(_, c)| c[0] == fact[0] && c[2] == fact[2]);
            match (ends.next(), ends.next()) {
                (Some((i, _)), None) => Some(i),
                _ => None,
            }
        });
        if let Some(i) = found.filter(|i| !picked.contains(i)) {
            picked.push(i);
        }
    }
    picked
}

/// Entity seeds of the kept facts: each end x of a kept fact f collects
/// `score(f) / |P(x)|`, averaged over the facts naming x; the best `limit`
/// with a positive weight are kept, best first (equal weights in node order).
/// An entity in no passage has no specificity and is not a seed.
///
/// One departure from the reference: when every kept fact scores 0 after the
/// min-max normalization (the filter kept only the facts least similar to the
/// question), the kept facts count equally instead of seeding nothing. The
/// filter's verdict is the stronger signal there, and a zero mass would throw
/// it away and leave the graph's list empty.
pub fn entity_seeds(
    index: &GraphIndex,
    kept: &[usize],
    scores: &[f32],
    limit: usize,
) -> Vec<(usize, f64)> {
    let uniform = kept.iter().all(|&fact| scores[fact] <= 0.0);
    let score = |fact: usize| {
        if uniform {
            1.0
        } else {
            f64::from(scores[fact])
        }
    };
    let mut sums: HashMap<usize, (f64, usize)> = HashMap::new();
    for &fact in kept {
        let node = &index.facts[fact];
        let ends: &[usize] = if node.subject == node.object {
            &[node.subject]
        } else {
            &[node.subject, node.object]
        };
        for &entity in ends {
            let passages = index.entity_passages[entity];
            if passages == 0 {
                continue;
            }
            let entry = sums.entry(entity).or_default();
            entry.0 += score(fact) / passages as f64;
            entry.1 += 1;
        }
    }
    let mut seeds: Vec<(usize, f64)> = sums
        .into_iter()
        .map(|(entity, (sum, count))| (entity, sum / count as f64))
        .filter(|(_, weight)| *weight > 0.0)
        .collect();
    seeds.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    seeds.truncate(limit);
    seeds
}

/// The reset vector: entity seeds scaled to `1 - share` of the mass, passage
/// scores to `share`. A side with no mass leaves its share to the other.
pub fn reset_vector(
    index: &GraphIndex,
    entities: &[(usize, f64)],
    passage_scores: &[f32],
    share: f64,
) -> Vec<(usize, f64)> {
    let share = share.clamp(0.0, 1.0);
    let entity_mass: f64 = entities.iter().map(|(_, w)| w).sum();
    let passage_mass: f64 = passage_scores.iter().map(|&s| f64::from(s)).sum();
    let (entity_share, passage_share) = match (entity_mass > 0.0, passage_mass > 0.0) {
        (true, true) => (1.0 - share, share),
        (true, false) => (1.0, 0.0),
        (false, true) => (0.0, 1.0),
        (false, false) => (0.0, 0.0),
    };
    let first_passage = index.entity_ids.len();
    let mut reset: Vec<(usize, f64)> = Vec::with_capacity(entities.len() + passage_scores.len());
    if entity_share > 0.0 {
        reset.extend(
            entities
                .iter()
                .map(|&(node, w)| (node, entity_share * w / entity_mass)),
        );
    }
    if passage_share > 0.0 {
        reset.extend(
            passage_scores
                .iter()
                .enumerate()
                .filter(|&(_, &s)| s > 0.0)
                .map(|(i, &s)| {
                    (
                        first_passage + i,
                        passage_share * f64::from(s) / passage_mass,
                    )
                }),
        );
    }
    reset
}

/// Passages by their PageRank probability, best first (equal scores by
/// `ref_id`), at most `settings.top_k`.
pub fn rank_passages(
    index: &GraphIndex,
    reset: &[(usize, f64)],
    settings: &RetrieveSettings,
) -> Vec<RankedPassage> {
    let pi = personalized_pagerank(
        &index.csr,
        reset,
        settings.damping,
        settings.max_iterations,
        settings.tolerance,
    );
    let first_passage = index.entity_ids.len();
    let mut ranked: Vec<RankedPassage> = index
        .passages
        .iter()
        .enumerate()
        .map(|(i, p)| RankedPassage {
            ref_id: p.ref_id,
            doc_id: p.doc_id.clone(),
            chunk_index: p.chunk_index,
            score: pi[first_passage + i],
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.ref_id.cmp(&b.ref_id)));
    ranked.truncate(settings.top_k);
    ranked
}

/// Chat turns of one filter call: system prompt, examples, the question.
pub fn filter_turns(
    prompt: &FilterPrompt,
    question: &str,
    candidates: &[[String; 3]],
) -> Vec<ChatTurn> {
    let mut turns = Vec::with_capacity(2 + 2 * prompt.examples.len());
    turns.push(ChatTurn {
        role: ChatRole::System,
        content: prompt.system.clone(),
    });
    for example in &prompt.examples {
        turns.push(ChatTurn {
            role: ChatRole::User,
            content: example.user.clone(),
        });
        turns.push(ChatTurn {
            role: ChatRole::Assistant,
            content: example.assistant.clone(),
        });
    }
    turns.push(ChatTurn {
        role: ChatRole::User,
        content: prompts::filter_user_turn(question, candidates),
    });
    turns
}

/// The question as retrieval takes it: its text for the filter, its vector,
/// and the model that embedded it (an alias already resolved to its target).
#[derive(Debug, Clone, Copy)]
pub struct Question<'a> {
    pub text: &'a str,
    pub vector: &'a [f32],
    pub embedding_model: &'a str,
}

/// Ranks the passages of the store in `pool` (source `source_key`) for one
/// question. A graph that is not `ready`, or embedded by another model or in
/// another number of dimensions than the question, is skipped: two models'
/// vectors of one size still measure nothing against each other. Only reads:
/// the store is never changed.
pub async fn retrieve(
    pool: &DbPool,
    source_key: &str,
    question: Question<'_>,
    prompt: &FilterPrompt,
    model: &dyn FilterModel,
    settings: &RetrieveSettings,
) -> Result<Retrieval> {
    let query = question.vector;
    let index = {
        let pool = pool.clone();
        let source_key = source_key.to_string();
        let space = (question.embedding_model.to_string(), query.len());
        tokio::task::spawn_blocking(move || graph_for_search(&pool, &source_key, &space))
            .await
            .map_err(|e| TentaGrafError::Worker(e.to_string()))??
    };
    let index = match index {
        Ok(index) => index,
        Err(reason) => return Ok(Retrieval::Skipped(reason)),
    };
    let Some(index) = index else {
        return Ok(Retrieval::Ranked(Ranking::default()));
    };
    rank_index(
        index,
        question,
        FactSelection::Prompt(prompt, model),
        settings,
    )
    .await
}

/// Interactive result lists use the nearest facts as graph seeds. An answer
/// can spend an extra model call on filtering them before generation.
pub(crate) enum FactSelection<'a> {
    Similarity,
    Prompt(&'a FilterPrompt, &'a dyn FilterModel),
}

pub(crate) async fn rank_index(
    index: Arc<GraphIndex>,
    question: Question<'_>,
    selection: FactSelection<'_>,
    settings: &RetrieveSettings,
) -> Result<Retrieval> {
    let query = question.vector;
    let query = unit(query).ok_or_else(|| {
        TentaGrafError::InvalidEmbedding("the question vector is zero or not finite".into())
    })?;

    let scores = fact_scores(&index, &query);
    let candidates = top_facts(&scores, settings.candidates);
    let mut ranking = Ranking {
        candidates: candidates.len(),
        ..Ranking::default()
    };
    if candidates.is_empty() {
        return Ok(Retrieval::Ranked(ranking));
    }
    let kept = match selection {
        FactSelection::Similarity => candidates,
        FactSelection::Prompt(prompt, model) => {
            let words: Vec<[String; 3]> = candidates
                .iter()
                .map(|&i| index.facts[i].words.clone())
                .collect();
            let reply = model
                .complete(&filter_turns(prompt, question.text, &words))
                .await
                .map_err(TentaGrafError::Model)?;
            let answered = parse_filtered_facts(&reply.text, reply.truncated).unwrap_or_default();
            match_kept(&words, &answered)
                .into_iter()
                .take(settings.candidates)
                .map(|i| candidates[i])
                .collect()
        }
    };
    ranking.kept_facts = kept.len();
    if kept.is_empty() {
        return Ok(Retrieval::Ranked(ranking));
    }

    let entities = entity_seeds(&index, &kept, &scores, settings.seed_entities);
    ranking.seed_entities = entities.len();
    if entities.is_empty() {
        return Ok(Retrieval::Ranked(ranking));
    }
    let passages = passage_scores(&index, &query);
    let reset = reset_vector(&index, &entities, &passages, settings.passage_mass_share);
    ranking.passages = rank_passages(&index, &reset, settings);
    Ok(Retrieval::Ranked(ranking))
}

/// The graph a search may use: `Err` = skipped, `Ok(None)` = nothing built
/// yet (no vectors recorded), else the cached or freshly loaded graph.
type GraphForSearch = std::result::Result<Option<Arc<GraphIndex>>, SkipReason>;

/// The graph a search may use, for a question embedded by `space.0` in
/// `space.1` dimensions. Asks only what the decision needs - the index
/// metadata and whether any ready file lacks its graph - not the counts the
/// status view shows.
fn graph_for_search(
    pool: &DbPool,
    source_key: &str,
    space: &(String, usize),
) -> Result<GraphForSearch> {
    let (query_model, query_dim) = space;
    let conn = pool.read()?;
    let tx = conn.unchecked_transaction()?;
    let meta = index_meta(&tx)?;
    let dimension = match meta.search_dimension(query_model) {
        Ok(dimension) => dimension,
        Err(reason) => return Ok(Err(reason)),
    };
    if any_file_without_graph(&tx)? {
        return Ok(Err(SkipReason::Incomplete));
    }
    let Some(dim) = dimension else {
        return Ok(Ok(None));
    };
    if dim != *query_dim {
        return Ok(Err(SkipReason::EmbeddingMismatch));
    }
    if let Some(index) = cache()
        .lock()
        .get(source_key, &meta.store_id, meta.graph_version)
    {
        return Ok(Ok(Some(index)));
    }
    let index = Arc::new(GraphIndex::load(&tx, dim)?);
    cache().lock().put(
        source_key,
        &meta.store_id,
        meta.graph_version,
        index.clone(),
    );
    Ok(Ok(Some(index)))
}

fn unit(vector: &[f32]) -> Option<Vec<f32>> {
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    // `is_finite` also rejects NaN.
    if !norm.is_finite() || norm <= 0.0 {
        return None;
    }
    Some(vector.iter().map(|x| x / norm).collect())
}

struct CachedGraph {
    source_key: String,
    store_id: String,
    graph_version: i64,
    bytes: usize,
    index: Arc<GraphIndex>,
}

/// Graphs kept in memory, least recently used first: one per source, bounded
/// by count and by bytes. A graph larger than the whole byte budget is never
/// kept: it is loaded for its search and dropped, rather than pinned in memory
/// for the life of the process.
pub(crate) struct GraphCache {
    entries: Vec<CachedGraph>,
    max_graphs: usize,
    max_bytes: usize,
}

/// Sources whose graph stays in memory at once.
const MAX_CACHED_GRAPHS: usize = 4;

/// Memory the cached graphs may hold together.
const MAX_CACHED_BYTES: usize = 256 * 1024 * 1024;

impl GraphCache {
    pub(crate) fn new(max_graphs: usize, max_bytes: usize) -> Self {
        Self {
            entries: Vec::new(),
            max_graphs,
            max_bytes,
        }
    }

    /// The graph of `source_key` if it was built at exactly this store state;
    /// a hit becomes the most recently used entry.
    pub(crate) fn get(
        &mut self,
        source_key: &str,
        store_id: &str,
        graph_version: i64,
    ) -> Option<Arc<GraphIndex>> {
        let pos = self
            .entries
            .iter()
            .position(|e| e.source_key == source_key)?;
        let entry = &self.entries[pos];
        if entry.store_id != store_id || entry.graph_version != graph_version {
            return None;
        }
        let entry = self.entries.remove(pos);
        let index = entry.index.clone();
        self.entries.push(entry);
        Some(index)
    }

    /// Records the graph of `source_key` at a store state, replacing the
    /// source's older graph and evicting the least recently used beyond the
    /// limits.
    pub(crate) fn put(
        &mut self,
        source_key: &str,
        store_id: &str,
        graph_version: i64,
        index: Arc<GraphIndex>,
    ) {
        self.entries.retain(|e| e.source_key != source_key);
        let bytes = index.heap_bytes();
        if bytes > self.max_bytes {
            return;
        }
        self.entries.push(CachedGraph {
            source_key: source_key.to_string(),
            store_id: store_id.to_string(),
            graph_version,
            bytes,
            index,
        });
        while self.entries.len() > self.max_graphs
            || self.entries.iter().map(|e| e.bytes).sum::<usize>() > self.max_bytes
        {
            self.entries.remove(0);
        }
    }
}

fn cache() -> &'static parking_lot::Mutex<GraphCache> {
    static CACHE: OnceLock<parking_lot::Mutex<GraphCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        parking_lot::Mutex::new(GraphCache::new(MAX_CACHED_GRAPHS, MAX_CACHED_BYTES))
    })
}
