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

use super::backend::{SearchHit, SparseVector, VectorBackend};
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
    output_fields: &[String],
    missing_is_empty: bool,
) -> Result<Vec<SearchHit>> {
    let backend = match vectors.get(org_id, scope, namespace) {
        Ok(b) => b,
        Err(VectorError::NamespaceNotFound { .. }) if missing_is_empty => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let output_fields = declared_output_fields(vectors, org_id, scope, namespace, output_fields)?;
    let words = words.filter(|words| !words.indices.is_empty());
    let dense = backend.search(query, top_k, filter, &output_fields)?;
    if words.is_none() && extra.is_empty() {
        return Ok(dense);
    }
    let by_words = match words {
        Some(words) => backend.sparse_search(words, top_k, filter, &output_fields)?,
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
    Ok(fused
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
        .collect())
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
    use crate::services::vector::backend::{Fusion, Metric, SearchHit, SparseVector};
    use crate::services::vector::error::VectorError;
    use std::sync::Mutex;
    use tentaflow_sdk_spec::{Field, FieldSpec};

    /// Backend, ktory zwraca tylko CZESC pasujacych wektorow na przebieg -
    /// odwzorowuje przyblizony recall filtrowanego ANN. Jednoprzebiegowy cleanup
    /// zostawilby na nim orphany.
    struct PartialRecallBackend {
        /// Kolejne "strony" wynikow; kazdy `search` zdejmuje jedna.
        pages: Mutex<Vec<Vec<u64>>>,
        deleted: Mutex<Vec<u64>>,
        searches: Mutex<usize>,
    }

    impl VectorBackend for PartialRecallBackend {
        fn upsert(
            &self,
            _ref_id: u64,
            _vector: &[f32],
            _fields: &[Field],
            _sparse: Option<&SparseVector>,
        ) -> Result<()> {
            Ok(())
        }
        fn search(
            &self,
            _query: &[f32],
            _k: usize,
            _filter: Option<&Filter>,
            _output_fields: &[String],
        ) -> Result<Vec<SearchHit>> {
            *self.searches.lock().unwrap() += 1;
            let mut pages = self.pages.lock().unwrap();
            if pages.is_empty() {
                return Ok(Vec::new());
            }
            let page = pages.remove(0);
            Ok(page
                .into_iter()
                .map(|ref_id| SearchHit {
                    ref_id,
                    score: 1.0,
                    fields: Vec::new(),
                })
                .collect())
        }
        fn sparse_search(
            &self,
            _sparse: &SparseVector,
            _k: usize,
            _filter: Option<&Filter>,
            _output_fields: &[String],
        ) -> Result<Vec<SearchHit>> {
            Err(VectorError::Backend("not used".into()))
        }
        fn hybrid_search(
            &self,
            _dense: &[f32],
            _sparse: &SparseVector,
            _k: usize,
            _filter: Option<&Filter>,
            _output_fields: &[String],
            _fusion: Fusion,
        ) -> Result<Vec<SearchHit>> {
            Err(VectorError::Backend("not used".into()))
        }
        fn delete(&self, ref_id: u64) -> Result<bool> {
            self.deleted.lock().unwrap().push(ref_id);
            Ok(true)
        }
        fn has_ref(&self, _ref_id: u64) -> bool {
            false
        }
        fn count(&self) -> u64 {
            0
        }
        fn save(&self) -> Result<()> {
            Ok(())
        }
        fn reconcile_fields(&self, _stored: &[FieldSpec], _desired: &[FieldSpec]) -> Result<()> {
            Ok(())
        }
        fn dim(&self) -> u32 {
            3
        }
        fn metric(&self) -> Metric {
            Metric::Cosine
        }
    }

    /// Cleanup powtarza search+delete az przebieg nic nie znajdzie. To jest
    /// wlasnie zachowanie, ktorego brakowalo kopii w nodzie `store`: przy
    /// czesciowym recall jeden przebieg zostawia stare wektory dokumentu, a te
    /// wracaja pozniej w wynikach wyszukiwania.
    #[test]
    fn cleanup_repeats_until_a_pass_finds_nothing() {
        let backend = PartialRecallBackend {
            pages: Mutex::new(vec![vec![1, 2], vec![3], vec![4, 5]]),
            deleted: Mutex::new(Vec::new()),
            searches: Mutex::new(0),
        };
        delete_doc_vectors(&backend, "doc-a", Some(&[0.1, 0.2, 0.3])).unwrap();
        assert_eq!(
            *backend.deleted.lock().unwrap(),
            vec![1, 2, 3, 4, 5],
            "kazdy przebieg musi skasowac to, co znalazl"
        );
        assert_eq!(
            *backend.searches.lock().unwrap(),
            4,
            "trzy przebiegi z trafieniami + jeden pusty konczacy petle"
        );
    }

    /// Petla ma twardy limit - backend, ktory zawsze cos zwraca, nie moze
    /// zawiesic ingestu.
    #[test]
    fn cleanup_is_bounded_by_max_passes() {
        let backend = PartialRecallBackend {
            pages: Mutex::new((0..100).map(|i| vec![i as u64 + 1]).collect()),
            deleted: Mutex::new(Vec::new()),
            searches: Mutex::new(0),
        };
        delete_doc_vectors(&backend, "doc-a", None).unwrap();
        assert_eq!(*backend.searches.lock().unwrap(), CLEANUP_MAX_PASSES);
    }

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

    /// An empty list and a list with a non-positive weight change nothing; a
    /// document named twice by one list counts at its best rank only.
    #[test]
    fn empty_lists_and_repeats_do_not_change_the_fusion() {
        let dense = hits(&[1, 2, 3]);
        let words = hits(&[3, 1]);
        let base = fuse_weighted_rrf(
            &[
                RankedList { weight: 1.0, hits: &dense },
                RankedList { weight: 1.0, hits: &words },
            ],
            60,
        );
        let empty: Vec<SearchHit> = Vec::new();
        let ignored = hits(&[9]);
        let with_noise = fuse_weighted_rrf(
            &[
                RankedList { weight: 1.0, hits: &dense },
                RankedList { weight: 1.0, hits: &words },
                RankedList { weight: 0.5, hits: &empty },
                RankedList { weight: 0.0, hits: &ignored },
            ],
            60,
        );
        assert_eq!(order(&base), order(&with_noise));
        for (a, b) in base.iter().zip(&with_noise) {
            assert_eq!(a.score, b.score);
        }
        let repeated = hits(&[3, 3, 1]);
        let fused = fuse_weighted_rrf(
            &[
                RankedList { weight: 1.0, hits: &dense },
                RankedList { weight: 1.0, hits: &repeated },
            ],
            60,
        );
        let three = fused.iter().find(|f| f.hit.ref_id == 3).unwrap();
        assert_eq!(three.score, 1.0 / 63.0 + 1.0 / 61.0);
    }

    /// Equal scores: the document the first list ranks better goes first,
    /// then the lower `ref_id`; the order does not depend on list order.
    #[test]
    fn ties_are_broken_by_the_first_list_then_ref_id() {
        let dense = hits(&[7]);
        let words = hits(&[4]);
        let fused = fuse_weighted_rrf(
            &[
                RankedList { weight: 1.0, hits: &dense },
                RankedList { weight: 1.0, hits: &words },
            ],
            60,
        );
        assert_eq!(fused[0].score, fused[1].score);
        assert_eq!(order(&fused), vec![7, 4], "the dense hit wins the tie");

        let none: Vec<SearchHit> = Vec::new();
        let left = hits(&[9]);
        let right = hits(&[3]);
        for lists in [[&left, &right], [&right, &left]] {
            let fused = fuse_weighted_rrf(
                &[
                    RankedList { weight: 1.0, hits: &none },
                    RankedList { weight: 1.0, hits: lists[0] },
                    RankedList { weight: 1.0, hits: lists[1] },
                ],
                60,
            );
            assert_eq!(order(&fused), vec![3, 9]);
        }
    }

    /// A list weighted by infinity or NaN is dropped like a non-positive one:
    /// it would make every score infinite or NaN and the order meaningless.
    #[test]
    fn a_weight_that_is_not_finite_drops_its_list() {
        let dense = hits(&[1, 2]);
        let words = hits(&[2, 1]);
        let base = fuse_weighted_rrf(
            &[
                RankedList { weight: 1.0, hits: &dense },
                RankedList { weight: 1.0, hits: &words },
            ],
            60,
        );
        let graph = hits(&[2, 9]);
        for weight in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            let fused = fuse_weighted_rrf(
                &[
                    RankedList { weight: 1.0, hits: &dense },
                    RankedList { weight: 1.0, hits: &words },
                    RankedList { weight, hits: &graph },
                ],
                60,
            );
            assert_eq!(order(&fused), order(&base), "weight {weight}");
            assert!(fused.iter().all(|f| f.score.is_finite()), "weight {weight}");
            assert!(fused.iter().all(|f| f.hit.ref_id != 9), "weight {weight}");
        }
    }

    /// A document keeps the fields of the first list that returned any.
    #[test]
    fn a_fused_hit_keeps_the_fields_some_list_returned() {
        let bare = hits(&[1]);
        let mut with_text = hits(&[1]);
        with_text[0].fields.push(tentaflow_sdk_spec::Field {
            name: "text".into(),
            value: FieldValue::Str("fragment".into()),
        });
        let fused = fuse_weighted_rrf(
            &[
                RankedList { weight: 1.0, hits: &bare },
                RankedList { weight: 0.5, hits: &with_text },
            ],
            60,
        );
        assert_eq!(fused[0].hit.fields.len(), 1);
    }

    #[test]
    fn ref_id_is_stable_and_never_zero() {
        assert_eq!(ref_id_for("doc-a", 0), ref_id_for("doc-a", 0));
        assert_ne!(ref_id_for("doc-a", 0), ref_id_for("doc-a", 1));
        assert_ne!(ref_id_for("doc-a", 0), ref_id_for("doc-b", 0));
        for i in 0..2000u64 {
            assert_ne!(ref_id_for("doc", i), 0, "ref_id 0 jest zarezerwowane");
        }
    }
}
