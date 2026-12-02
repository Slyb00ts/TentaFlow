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

pub mod catalog;
pub mod scope;

pub use catalog::KnowledgeCatalog;
pub use scope::{
    project_vector_scope, KnowledgeAccess, KnowledgeHandle, KnowledgeKind, KnowledgeScope,
    KnowledgeSet, PROJECT_ID_KEY, PROJECT_NAME_KEY,
};
