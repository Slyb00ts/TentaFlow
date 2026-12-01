// ===== File: services/tentagraf/synonyms.rs - synonym pairs by brute-force cosine KNN =====
//
// New entities of a document are compared with every entity of the store
// (new against all, never all against all, which made indexing one document
// at a time quadratic per document). A neighbour counts while its cosine is
// at least the threshold, at most `max_neighbors` per query entity; a pair is
// stored once, unordered, keeping the higher score.
//
// The entity matrix of a store is kept in memory between documents and is
// valid for one (store_id, graph_version): reading every entity vector per
// document would cost more than the KNN itself. A commit that only added
// entities extends the cached matrix; anything else drops it.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use super::normalize::alnum_count;

/// Synonym parameters. Defaults: cosine >= 0.8, at most 100 neighbours, a
/// query entity needs at least 3 alphanumeric characters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SynonymSettings {
    pub threshold: f32,
    pub max_neighbors: usize,
    pub min_alnum: usize,
}

impl Default for SynonymSettings {
    fn default() -> Self {
        SynonymSettings {
            threshold: 0.8,
            max_neighbors: 100,
            min_alnum: 3,
        }
    }
}

/// One synonym pair, `a < b`.
#[derive(Debug, Clone, PartialEq)]
pub struct SynonymPair {
    pub a: String,
    pub b: String,
    pub score: f32,
}

/// Row-major matrix of L2-normalized entity vectors.
#[derive(Debug, Clone, Default)]
pub struct EntityVectors {
    pub dim: usize,
    pub ids: Vec<String>,
    pub data: Vec<f32>,
}

impl EntityVectors {
    pub fn new(dim: usize) -> Self {
        EntityVectors {
            dim,
            ids: Vec::new(),
            data: Vec::new(),
        }
    }

    pub fn push(&mut self, id: String, vector: &[f32]) {
        debug_assert_eq!(vector.len(), self.dim);
        self.ids.push(id);
        self.data.extend_from_slice(vector);
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    fn row(&self, i: usize) -> &[f32] {
        &self.data[i * self.dim..(i + 1) * self.dim]
    }
}

/// A query entity of the KNN.
#[derive(Debug, Clone)]
pub struct Query<'a> {
    pub id: &'a str,
    pub norm: &'a str,
    pub vector: &'a [f32],
}

/// Pairs found and the number of vector comparisons made (|queries| x |keys|).
#[derive(Debug, Clone, Default)]
pub struct KnnResult {
    pub pairs: Vec<SynonymPair>,
    pub comparisons: u64,
}

/// Synonym pairs of `queries` against every row of every part of `keys`.
/// Queries with fewer than `min_alnum` alphanumeric characters ask nothing
/// (they can still be neighbours). Neighbours are taken in descending score
/// (ties by id, so the result is deterministic) until the score drops below
/// the threshold or `max_neighbors` were taken.
pub fn knn(
    queries: &[Query<'_>],
    keys: &[&EntityVectors],
    settings: &SynonymSettings,
) -> KnnResult {
    let key_count: usize = keys.iter().map(|k| k.len()).sum();
    let mut best: BTreeMap<(String, String), f32> = BTreeMap::new();
    let mut comparisons = 0u64;
    let mut candidates: Vec<(f32, &str)> = Vec::new();
    for query in queries {
        if alnum_count(query.norm) < settings.min_alnum {
            continue;
        }
        comparisons += key_count as u64;
        candidates.clear();
        for part in keys {
            for (i, id) in part.ids.iter().enumerate() {
                if id == query.id {
                    continue;
                }
                let score = dot(query.vector, part.row(i)).min(1.0);
                if score >= settings.threshold && score > 0.0 {
                    candidates.push((score, id.as_str()));
                }
            }
        }
        candidates.sort_by(|x, y| y.0.total_cmp(&x.0).then_with(|| x.1.cmp(y.1)));
        for &(score, id) in candidates.iter().take(settings.max_neighbors) {
            let pair = if query.id < id {
                (query.id.to_string(), id.to_string())
            } else {
                (id.to_string(), query.id.to_string())
            };
            let slot = best.entry(pair).or_insert(score);
            *slot = slot.max(score);
        }
    }
    KnnResult {
        pairs: best
            .into_iter()
            .map(|((a, b), score)| SynonymPair { a, b, score })
            .collect(),
        comparisons,
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

struct CachedMatrix {
    source_key: String,
    store_id: String,
    graph_version: i64,
    vectors: Arc<EntityVectors>,
}

/// Stores whose matrices stay in memory at once; a process indexing more
/// sources than this reloads the least recently used one.
const MAX_CACHED_MATRICES: usize = 8;

fn cache() -> &'static parking_lot::Mutex<Vec<CachedMatrix>> {
    static CACHE: OnceLock<parking_lot::Mutex<Vec<CachedMatrix>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Cached matrix of `source_key`, if it was built for this exact store state.
pub(crate) fn cached_matrix(
    source_key: &str,
    store_id: &str,
    graph_version: i64,
) -> Option<Arc<EntityVectors>> {
    let mut entries = cache().lock();
    let pos = entries.iter().position(|e| e.source_key == source_key)?;
    let entry = entries.remove(pos);
    if entry.store_id != store_id || entry.graph_version != graph_version {
        return None;
    }
    let vectors = entry.vectors.clone();
    entries.push(entry);
    Some(vectors)
}

/// Records the matrix of `source_key` at a store state.
pub(crate) fn remember_matrix(
    source_key: &str,
    store_id: &str,
    graph_version: i64,
    vectors: Arc<EntityVectors>,
) {
    let mut entries = cache().lock();
    entries.retain(|e| e.source_key != source_key);
    if entries.len() >= MAX_CACHED_MATRICES {
        entries.remove(0);
    }
    entries.push(CachedMatrix {
        source_key: source_key.to_string(),
        store_id: store_id.to_string(),
        graph_version,
        vectors,
    });
}

/// Drops the matrix of `source_key`.
pub(crate) fn forget_matrix(source_key: &str) {
    cache().lock().retain(|e| e.source_key != source_key);
}
