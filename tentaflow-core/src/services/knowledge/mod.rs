// ===== File: services/knowledge/mod.rs - the knowledge source a flow run works on =====
//
// A run that reads or writes a knowledge base (a project chat turn, a project
// ingest, a question an agent asks a project) carries ONE server-minted
// `KnowledgeScope` in its execution context, or a `KnowledgeSet` when one
// question is asked of several sources at once. Core builds it at the entry point
// after the access check; nothing a model, a block config or an addon says can
// set or widen it. Tools name a source by an opaque `KnowledgeHandle`, and the
// metadata of a source (its files, their summaries) is read through
// `KnowledgeCatalog`, so blocks and tools do not reach into the Projects module
// storage directly.

pub(crate) mod addon_index;
pub mod addon_source;
pub mod catalog;
mod owner_cache;
pub mod scope;

pub use catalog::KnowledgeCatalog;
pub use scope::{
    project_vector_scope, KnowledgeAccess, KnowledgeHandle, KnowledgeKind, KnowledgeScope,
    KnowledgeSet, PROJECT_ID_KEY, PROJECT_NAME_KEY,
};
pub(crate) use scope::{FileIndex, FileIndexWrites};

/// One list out of the ranked lists of several wordings of a question: the
/// lists are read in turns, a fragment found by more than one wording counts
/// once, and `limit` fragments are kept.
pub(crate) fn interleave_hits<T, K: Eq + std::hash::Hash>(
    ranked: Vec<Vec<T>>,
    limit: usize,
    key: impl Fn(&T) -> K,
) -> Vec<T> {
    if limit == 0 {
        return Vec::new();
    }
    let mut lists: Vec<_> = ranked.into_iter().map(Vec::into_iter).collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    loop {
        let mut advanced = false;
        for list in lists.iter_mut() {
            for hit in list.by_ref() {
                advanced = true;
                if seen.insert(key(&hit)) {
                    out.push(hit);
                    break;
                }
            }
            if out.len() >= limit {
                return out;
            }
        }
        if !advanced {
            return out;
        }
    }
}
