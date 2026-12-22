// ===== File: services/vector/doc_vectors.rs - document-scoped vector primitives =====
//
// One implementation of the three operations every "store the chunks of a
// document" path needs: derive a stable ref id, wipe a document's previous
// vectors before rewriting it, and roll a failed batch back.
//
// They used to exist twice - in the `store` flow node and in the Project Studio
// ingest job - and the copies had already drifted: the node cleaned up in a
// single pass while ingest looped until a pass came back empty. Divergence like
// that is the reason this module exists; the retrieval quality of both consumers
// depends on cleanup actually being complete.

use std::collections::{HashMap, HashSet};

use super::backend::{Metric, SearchHit, SparseVector, VectorBackend};
use super::error::{Result, VectorError};
use super::NamespaceManager;
use tentaflow_sdk_spec::{FieldValue, Filter};

/// Rank constant of reciprocal rank fusion; 60 is the value the method was
/// published with and every hybrid search engine defaults to.
pub(crate) const RRF_RANK_CONSTANT: u32 = 60;

/// Cap on the cleanup query. One document never has more chunks than this, so a
/// filtered search with this `k` returns all of them.
pub const CLEANUP_SEARCH_K: usize = 100_000;

/// Upper bound on repeated cleanup passes (see [`delete_doc_vectors`]); a
/// well-behaved index empties in one or two.
pub const CLEANUP_MAX_PASSES: usize = 8;

/// Deterministic ref id from `(doc_id, chunk_index)` - FNV-1a 64-bit over the
/// doc id, mixed with the chunk index.
///
/// Determinism is what makes a re-ingest REPLACE a chunk's vector instead of
/// duplicating it. ref_id 0 is reserved by the zvec backend, so it is forced to
/// a non-zero value.
pub fn ref_id_for(doc_id: &str, chunk_index: u64) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in doc_id.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^= chunk_index.wrapping_add(1);
    hash = hash.wrapping_mul(0x100000001b3);
    if hash == 0 {
        1
    } else {
        hash
    }
}

/// Weight of the dense list and of the word (BM25) list in the fusion. Equal
/// weights make the fusion the plain reciprocal rank fusion the search used
/// before it was computed here.
pub const DENSE_WEIGHT: f32 = 1.0;
pub const WORDS_WEIGHT: f32 = 1.0;

/// One ranked list taking part in a fusion: hits best first, and the weight
/// its rank contributions are multiplied by.
#[derive(Clone, Copy)]
pub struct RankedList<'a> {
    pub weight: f32,
    pub hits: &'a [SearchHit],
}

/// A document after fusion with its fused score (higher = better).
#[derive(Debug, Clone)]
pub struct FusedHit {
    pub hit: SearchHit,
    pub score: f64,
}

/// Weighted reciprocal rank fusion: `score(d) = sum_i w_i / (c + rank_i(d))`,
/// ranks counted from 1 and a list without `d` contributes nothing. That is
/// the formula zvec's RRF reranker applies with all weights 1, so dense + words
/// at 1/1 order documents as the fusion inside zvec did; the weights let a list
/// that comes from outside the vector store (TentaGraf) count for less.
///
/// Ties are broken by the rank in the FIRST list (absent ranks last), then by
/// `ref_id`, so equal scores always come out in the same order. A document
/// keeps the first hit that carries fields, since only some lists return them.
/// A weight that is not a positive finite number drops its list: an infinite
/// one would turn every score of the fusion into infinity or NaN.
pub fn fuse_weighted_rrf(lists: &[RankedList<'_>], rank_constant: u32) -> Vec<FusedHit> {
    struct Entry {
        hit: SearchHit,
        score: f64,
        first_rank: usize,
    }
    let mut fused: Vec<Entry> = Vec::new();
    let mut position: HashMap<u64, usize> = HashMap::new();
    for (list_index, list) in lists.iter().enumerate() {
        if !list.weight.is_finite() || list.weight <= 0.0 {
            continue;
        }
        let weight = f64::from(list.weight);
        let mut seen: HashSet<u64> = HashSet::with_capacity(list.hits.len());
        for (index, hit) in list.hits.iter().enumerate() {
            // A list naming one document twice counts it at its best rank.
            if !seen.insert(hit.ref_id) {
                continue;
            }
            let rank = index + 1;
            let contribution = weight / (f64::from(rank_constant) + rank as f64);
            match position.get(&hit.ref_id) {
                Some(&at) => {
                    let entry = &mut fused[at];
                    entry.score += contribution;
                    if entry.hit.fields.is_empty() && !hit.fields.is_empty() {
                        entry.hit.fields = hit.fields.clone();
                    }
                    if list_index == 0 {
                        entry.first_rank = rank;
                    }
                }
                None => {
                    position.insert(hit.ref_id, fused.len());
                    fused.push(Entry {
                        hit: hit.clone(),
                        score: contribution,
                        first_rank: if list_index == 0 { rank } else { usize::MAX },
                    });
                }
            }
        }
    }
    fused.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(a.first_rank.cmp(&b.first_rank))
            .then(a.hit.ref_id.cmp(&b.hit.ref_id))
    });
    fused
        .into_iter()
        .map(|entry| FusedHit {
            hit: entry.hit,
            score: entry.score,
        })
        .collect()
}

/// Output fields the namespace declares. One retrieval graph serves namespaces
/// with different schemas (the RAG addon's carries `collection_id`, a
/// project's does not), and zvec rejects the whole query over a single
/// undeclared output column. Output fields are a projection, so a column the
/// namespace lacks is simply absent from the hits. A filter is NOT narrowed
/// this way: dropping a condition would widen the result.
fn declared_output_fields(
    vectors: &NamespaceManager,
    org_id: &str,
    scope: &str,
    namespace: &str,
    output_fields: &[String],
) -> Result<Vec<String>> {
    let declared = vectors.declared_fields(org_id, scope, namespace)?;
    Ok(output_fields
        .iter()
        .filter(|name| declared.iter().any(|f| &f.name == *name))
        .cloned()
        .collect())
}

enum Ranking {
    Distance,
    Similarity,
}

impl Ranking {
    // The top k in disjoint partitions contain the global top k. Dense
    // distances and sparse similarities have opposite sort directions.
    fn retain_best(&self, hits: &mut Vec<SearchHit>, top_k: usize) {
        hits.sort_unstable_by(|a, b| {
            let order = match self {
                Self::Distance => a.score.total_cmp(&b.score),
                Self::Similarity => b.score.total_cmp(&a.score),
            };
            order.then(a.ref_id.cmp(&b.ref_id))
        });
        hits.truncate(top_k);
    }
}

/// Keep the native filter bounded.
fn search_documents(
    ranking: Ranking,
    top_k: usize,
    filter: Option<&Filter>,
    documents: Option<&[&str]>,
    search: impl Fn(Option<&Filter>) -> Result<Vec<SearchHit>>,
) -> Result<Vec<SearchHit>> {
    let Some(ids) = documents else {
        return search(filter);
    };
    let mut best = Vec::new();
    for page in ids.chunks(512) {
        let documents = Filter::In(
            "doc_id".into(),
            page.iter().map(|&id| FieldValue::Str(id.into())).collect(),
        );
        let condition = match filter {
            Some(outer) => Filter::And(vec![outer.clone(), documents]),
            None => documents,
        };
        best.extend(search(Some(&condition))?);
        ranking.retain_best(&mut best, top_k);
    }
    Ok(best)
}

#[derive(Debug, Default)]
pub struct NamespaceHits {
    pub hits: Vec<SearchHit>,
    /// Fused distances are normalized to the best hit in this namespace.
    /// Only unfused distances can be compared across storage partitions.
    pub dense_metric: Option<Metric>,
}

/// Join disjoint stores queried with one model. Keep separate rankings when
/// the ingest flow changed metrics between the creation of two stores.
pub(crate) fn combine_partitions(
    mut partitions: Vec<NamespaceHits>,
    limit: usize,
) -> Vec<Vec<SearchHit>> {
    partitions.retain(|p| !p.hits.is_empty());
    if let Some(metric) = partitions.first().and_then(|p| p.dense_metric) {
        if partitions.iter().all(|p| p.dense_metric == Some(metric)) {
            let mut hits = partitions.into_iter().flat_map(|p| p.hits).collect();
            Ranking::Distance.retain_best(&mut hits, limit);
            return vec![hits];
        }
    }
    partitions.into_iter().map(|p| p.hits).collect()
}

/// k-NN over the namespace `(org, scope, namespace)`, fused with a word search
/// over `words` and with the caller's `extra` lists when there are any.
///
/// `missing_is_empty` decides whether a namespace nobody created is an empty
/// result (a project with no ingested knowledge - a normal state) or an error
/// (a flow block asking for a namespace that does not exist - a real mistake).
///
/// Each list fetches `top_k` candidates under the same filter and the fusion
/// keeps the best `top_k`. The fused list is ordered by rank and its scores
/// are fusion scores (higher = better), but every reader of a hit list
/// expects a metric DISTANCE, so each hit is given its share of the best score
/// as one. Hits of an `extra` list must carry the output fields themselves.
#[allow(clippy::too_many_arguments)]
pub fn search_namespace(
    vectors: &NamespaceManager,
    org_id: &str,
    scope: &str,
    namespace: &str,
    query: &[f32],
    words: Option<&SparseVector>,
    extra: &[RankedList<'_>],
    top_k: usize,
    filter: Option<&Filter>,
    documents: Option<&[&str]>,
    output_fields: &[String],
    missing_is_empty: bool,
) -> Result<NamespaceHits> {
    let backend = match vectors.get(org_id, scope, namespace) {
        Ok(b) => b,
        Err(VectorError::NamespaceNotFound { .. }) if missing_is_empty => {
            return Ok(NamespaceHits::default())
        }
        Err(e) => return Err(e),
    };
    let output_fields = declared_output_fields(vectors, org_id, scope, namespace, output_fields)?;
    let words = words.filter(|words| !words.indices.is_empty());
    let dense = search_documents(Ranking::Distance, top_k, filter, documents, |condition| {
        backend.search(query, top_k, condition, &output_fields)
    })?;
    if words.is_none() && extra.is_empty() {
        return Ok(NamespaceHits {
            hits: dense,
            dense_metric: Some(backend.metric()),
        });
    }
    let by_words = match words {
        Some(words) => {
            search_documents(Ranking::Similarity, top_k, filter, documents, |condition| {
                backend.sparse_search(words, top_k, condition, &output_fields)
            })?
        }
        None => Vec::new(),
    };
    let mut lists = Vec::with_capacity(2 + extra.len());
    lists.push(RankedList {
        weight: DENSE_WEIGHT,
        hits: &dense,
    });
    lists.push(RankedList {
        weight: WORDS_WEIGHT,
        hits: &by_words,
    });
    lists.extend_from_slice(extra);
    let mut fused = fuse_weighted_rrf(&lists, RRF_RANK_CONSTANT);
    fused.truncate(top_k);
    let best = fused.iter().map(|f| f.score).fold(0.0_f64, f64::max);
    let hits = fused
        .into_iter()
        .map(|f| {
            let mut hit = f.hit;
            hit.score = if best > 0.0 {
                (1.0 - f.score / best) as f32
            } else {
                1.0
            };
            hit
        })
        .collect();
    Ok(NamespaceHits {
        hits,
        dense_metric: None,
    })
}

/// One fragment a caller wants back from the index by its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FragmentRef {
    pub ref_id: u64,
    pub doc_id: String,
    pub chunk_index: i64,
}

/// What [`fetch_fragments`] read back.
#[derive(Debug, Clone, Default)]
pub struct FetchedFragments {
    /// The fragments found, in the order they were asked for.
    pub hits: Vec<SearchHit>,
    /// Fragments the index does not hold under their `ref_id` at all (not
    /// those it holds but the caller's filter excludes).
    pub missing: usize,
}

/// Reads `fragments` back from the namespace with `output_fields`, so a list
/// that ranked them elsewhere (TentaGraf) can join a fusion with the same
/// fields as a vector hit. The backend cannot be read by key, so each document
/// is read through a search filtered to it and to the wanted chunks, AND the
/// caller's `filter`: a fragment the filter excludes is not returned. The
/// result keeps the order of `fragments`.
///
/// A filtered ANN search may return fewer rows than match (the recall
/// [`delete_doc_vectors`] works around), so a fragment the index holds but a
/// pass missed is asked for again, alone with the other misses of its
/// document, until a pass finds nothing new - at most [`CLEANUP_MAX_PASSES`].
#[allow(clippy::too_many_arguments)]
pub fn fetch_fragments(
    vectors: &NamespaceManager,
    org_id: &str,
    scope: &str,
    namespace: &str,
    probe: &[f32],
    fragments: &[FragmentRef],
    filter: Option<&Filter>,
    output_fields: &[String],
) -> Result<FetchedFragments> {
    if fragments.is_empty() {
        return Ok(FetchedFragments::default());
    }
    let backend = vectors.get(org_id, scope, namespace)?;
    let output_fields = declared_output_fields(vectors, org_id, scope, namespace, output_fields)?;
    let held: Vec<&FragmentRef> = fragments
        .iter()
        .filter(|fragment| backend.has_ref(fragment.ref_id))
        .collect();
    let missing = fragments.len() - held.len();
    let mut found: HashMap<u64, SearchHit> = HashMap::with_capacity(held.len());
    for _ in 0..CLEANUP_MAX_PASSES {
        let mut by_doc: Vec<(&str, Vec<i64>)> = Vec::new();
        for fragment in held.iter().filter(|f| !found.contains_key(&f.ref_id)) {
            match by_doc.iter_mut().find(|(doc, _)| *doc == fragment.doc_id) {
                Some((_, chunks)) => chunks.push(fragment.chunk_index),
                None => by_doc.push((&fragment.doc_id, vec![fragment.chunk_index])),
            }
        }
        if by_doc.is_empty() {
            break;
        }
        let before = found.len();
        for (doc_id, chunks) in by_doc {
            let mut conditions = vec![
                Filter::Eq("doc_id".to_string(), FieldValue::Str(doc_id.to_string())),
                Filter::In(
                    "chunk_index".to_string(),
                    chunks.iter().map(|&c| FieldValue::Int(c)).collect(),
                ),
            ];
            if let Some(outer) = filter {
                conditions.push(outer.clone());
            }
            let hits = backend.search(
                probe,
                chunks.len(),
                Some(&Filter::And(conditions)),
                &output_fields,
            )?;
            for hit in hits {
                found.insert(hit.ref_id, hit);
            }
        }
        // Nothing new: what is left is excluded by the caller's filter.
        if found.len() == before {
            break;
        }
    }
    Ok(FetchedFragments {
        hits: fragments
            .iter()
            .filter_map(|fragment| found.remove(&fragment.ref_id))
            .collect(),
        missing,
    })
}

/// Removes every vector of `doc_id` from `backend`.
///
/// A stable ref id only overwrites chunks at the SAME index, so a re-ingest that
/// produces fewer chunks would strand the tail - hence a delete-by-document pass
/// before every write.
///
/// The backend exposes no delete-by-filter and no full scan, so cleanup rides on
/// filtered ANN searches. A single pass can under-report (HNSW recall is
/// approximate, markedly so with the zero-vector probe the delete-only callers
/// have to use), therefore search+delete repeats until a pass finds nothing -
/// deleting the hits improves reachability of the remainder - bounded by
/// [`CLEANUP_MAX_PASSES`].
///
/// `probe` should be a real vector of the document being written whenever the
/// caller has one: it lands near the old vectors and maximises recall. `None`
/// falls back to the zero vector, which degenerates under cosine.
pub fn delete_doc_vectors(
    backend: &dyn VectorBackend,
    doc_id: &str,
    probe: Option<&[f32]>,
) -> Result<()> {
    let filter = Filter::Eq("doc_id".to_string(), FieldValue::Str(doc_id.to_string()));
    let zero;
    let probe: &[f32] = match probe {
        Some(p) => p,
        None => {
            zero = vec![0.0f32; backend.dim() as usize];
            zero.as_slice()
        }
    };
    for _ in 0..CLEANUP_MAX_PASSES {
        let existing = backend.search(probe, CLEANUP_SEARCH_K, Some(&filter), &[])?;
        if existing.is_empty() {
            return Ok(());
        }
        for hit in existing {
            backend.delete(hit.ref_id)?;
        }
    }
    Ok(())
}

/// One fragment a document is expected to hold in the index.
pub struct ExpectedFragment<'a> {
    pub index: u64,
    pub text: &'a str,
    pub vector: &'a [f32],
}

/// Whether the index holds exactly `fragments` for `doc_id`: a vector under
/// the ref id of every chunk index, none under the next one, and for each
/// fragment the nearest vector of the document carrying the same text. The
/// index returns neither vectors nor rows by id, so the text is the only
/// witness that a stored chunk is the one the chunker produces today; a
/// mismatch means the document has to be written again.
pub fn document_matches(
    backend: &dyn VectorBackend,
    doc_id: &str,
    fragments: &[ExpectedFragment<'_>],
) -> Result<bool> {
    let Some(last) = fragments.iter().map(|f| f.index).max() else {
        return Ok(false);
    };
    if backend.has_ref(ref_id_for(doc_id, last + 1)) {
        return Ok(false);
    }
    let filter = Filter::Eq("doc_id".to_string(), FieldValue::Str(doc_id.to_string()));
    let output = ["text".to_string()];
    for fragment in fragments {
        if !backend.has_ref(ref_id_for(doc_id, fragment.index)) {
            return Ok(false);
        }
        let hits = backend.search(fragment.vector, 1, Some(&filter), &output)?;
        let same_text = hits.first().is_some_and(|hit| {
            hit.fields.iter().any(|field| {
                field.name == "text"
                    && matches!(&field.value, FieldValue::Str(text) if text == fragment.text)
            })
        });
        if !same_text {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Best-effort removal of `refs` after a failed write, so a partially applied
/// batch does not survive as unreachable half-document. Every ref is attempted;
/// the FIRST failure is returned for the caller to append to its own error.
pub fn rollback_refs(backend: &dyn VectorBackend, refs: &[u64]) -> Option<String> {
    let mut first_err: Option<String> = None;
    for r in refs {
        if let Err(e) = backend.delete(*r) {
            first_err.get_or_insert(format!("ref {r}: {e}"));
        }
    }
    first_err
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::vector::backend::SearchHit;

    fn hits(ids: &[u64]) -> Vec<SearchHit> {
        ids.iter()
            .map(|&ref_id| SearchHit {
                ref_id,
                score: 0.0,
                fields: Vec::new(),
            })
            .collect()
    }

    fn order(fused: &[FusedHit]) -> Vec<u64> {
        fused.iter().map(|f| f.hit.ref_id).collect()
    }

    #[test]
    fn nearest_documents_can_all_come_from_the_shared_store() {
        let results = |metric| {
            let mut private = hits(&[1, 2]);
            private[0].score = 0.6;
            private[1].score = 0.8;
            let mut shared = hits(&[3, 4]);
            shared[0].score = 0.1;
            shared[1].score = 0.3;
            combine_partitions(
                vec![
                    NamespaceHits {
                        hits: private,
                        dense_metric: Some(Metric::Cosine),
                    },
                    NamespaceHits {
                        hits: shared,
                        dense_metric: metric,
                    },
                ],
                2,
            )
        };
        let merged = results(Some(Metric::Cosine));
        assert_eq!(merged.len(), 1);
        assert_eq!(
            merged[0].iter().map(|h| h.ref_id).collect::<Vec<_>>(),
            [3, 4]
        );
        assert_eq!(results(Some(Metric::Dot)).len(), 2);
        assert_eq!(results(None).len(), 2);
    }

    /// Dense [A B C], words [B D], graph at 0.5 [D A E] with c = 60:
    ///   A = 1/61 + 0.5/62,  B = 1/62 + 1/61,  C = 1/63,
    ///   D = 1/62 + 0.5/61,  E = 0.5/63  ->  B A D C E.
    #[test]
    fn weighted_rrf_gives_the_hand_computed_scores() {
        let (a, b, c, d, e) = (1, 2, 3, 4, 5);
        let dense = hits(&[a, b, c]);
        let words = hits(&[b, d]);
        let graph = hits(&[d, a, e]);
        let fused = fuse_weighted_rrf(
            &[
                RankedList { weight: 1.0, hits: &dense },
                RankedList { weight: 1.0, hits: &words },
                RankedList { weight: 0.5, hits: &graph },
            ],
            60,
        );
        assert_eq!(order(&fused), vec![b, a, d, c, e]);
        let expected = [
            1.0 / 62.0 + 1.0 / 61.0,
            1.0 / 61.0 + 0.5 / 62.0,
            1.0 / 62.0 + 0.5 / 61.0,
            1.0 / 63.0,
            0.5 / 63.0,
        ];
        for (hit, want) in fused.iter().zip(expected) {
            assert!(
                (hit.score - want).abs() < 1e-15,
                "{}: {} != {want}",
                hit.hit.ref_id,
                hit.score
            );
        }
    }
}
