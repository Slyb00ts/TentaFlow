// ===== File: flow_engine/dispatchers/prompts.rs - prompts of the library for the blocks of a flow =====

use anyhow::Result;
use async_trait::async_trait;

#[async_trait]
pub trait PromptStore: Send + Sync {
    /// The text of a prompt: the newest one, or that of the version `version`
    /// names. `None` when there is no such prompt.
    async fn get_prompt(&self, reference: &str, version: Option<&str>) -> Result<Option<String>>;
}
