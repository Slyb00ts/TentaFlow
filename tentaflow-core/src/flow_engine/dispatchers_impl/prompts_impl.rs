// ===== File: flow_engine/dispatchers_impl/prompts_impl.rs - PromptStore over the prompt library =====

use anyhow::Result;
use async_trait::async_trait;

use crate::db::DbPool;
use crate::flow_engine::dispatchers::PromptStore;

/// Reads the library on every call, so a new version works from the next run.
pub struct PromptsImpl {
    db: DbPool,
}

impl PromptsImpl {
    pub fn new(db: DbPool) -> Self {
        Self { db }
    }
}

#[async_trait]
impl PromptStore for PromptsImpl {
    async fn get_prompt(&self, reference: &str, version: Option<&str>) -> Result<Option<String>> {
        crate::prompts::store::text(&self.db, reference, version)
    }
}
