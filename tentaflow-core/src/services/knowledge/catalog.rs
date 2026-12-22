// ===== File: services/knowledge/catalog.rs - what a knowledge source holds =====
//
// The list of a source's documents and the summaries written for them, read
// through the scope rather than from the Projects module storage, so a block or a
// tool asks the source it was given and not a project it derived.

use anyhow::Result;

use super::scope::{KnowledgeKind, KnowledgeScope};
use crate::db::DbPool;
use crate::project_studio::summary::{self, StoredSummary};
use crate::project_studio::{knowledge, project_db, repository};

/// Read access to the documents of one knowledge source.
pub trait KnowledgeCatalog: Send + Sync {
    /// The source's document collections with their counters.
    fn sources_json(&self) -> Result<serde_json::Value>;
    /// Stored summaries of the named documents.
    fn summaries_for(&self, file_ids: &[String]) -> Result<Vec<StoredSummary>>;
    /// One page of ready summaries and how many there are in all.
    fn list_summaries(
        &self,
        source_ids: &[String],
        offset: u32,
        limit: u32,
    ) -> Result<(Vec<StoredSummary>, u32)>;
    /// `count` ready summaries picked at random.
    fn random_summaries(&self, source_ids: &[String], count: u32) -> Result<Vec<StoredSummary>>;
    /// Every ready document as `(file_id, path)`; `file_id` is the `doc_id`
    /// its fragments are stored under.
    fn ready_files(&self) -> Result<Vec<(String, String)>>;
}

struct ProjectCatalog {
    project_id: String,
    pool: DbPool,
}

impl KnowledgeCatalog for ProjectCatalog {
    fn sources_json(&self) -> Result<serde_json::Value> {
        knowledge::list_sources_json(&self.project_id)
    }

    fn summaries_for(&self, file_ids: &[String]) -> Result<Vec<StoredSummary>> {
        summary::summaries_for_files(&self.pool, file_ids)
    }

    fn list_summaries(
        &self,
        source_ids: &[String],
        offset: u32,
        limit: u32,
    ) -> Result<(Vec<StoredSummary>, u32)> {
        summary::list_summaries(&self.pool, source_ids, offset, limit)
    }

    fn random_summaries(&self, source_ids: &[String], count: u32) -> Result<Vec<StoredSummary>> {
        summary::random_summaries(&self.pool, source_ids, count)
    }

    fn ready_files(&self) -> Result<Vec<(String, String)>> {
        repository::ready_file_paths(&self.pool)
    }
}

impl KnowledgeScope {
    pub(crate) fn catalog_for(&self, handle: &str) -> Result<Box<dyn KnowledgeCatalog>> {
        if self.handle().to_string() == handle || self.source_id() == handle {
            return self.catalog();
        }
        let reader = self
            .readers()
            .iter()
            .find(|r| r.handle().to_string() == handle)
            .ok_or_else(knowledge::access_denied)?;
        Ok(Box::new(reader.clone()))
    }

    /// The catalog of this scope's source.
    pub fn catalog(&self) -> Result<Box<dyn KnowledgeCatalog>> {
        match self.kind() {
            KnowledgeKind::AddonSource => {
                let reader = self
                    .readers()
                    .first()
                    .ok_or_else(knowledge::access_denied)?;
                Ok(Box::new(reader.clone()))
            }
            KnowledgeKind::Project => Ok(Box::new(ProjectCatalog {
                project_id: self.source_id().to_string(),
                pool: project_db::open(self.source_id())?,
            })),
        }
    }
}
