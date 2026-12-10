// =============================================================================
// Plik: flow_engine/dispatchers_impl/prompts_impl.rs
// Opis: PromptsImpl - wrapper nad SharedPromptRegistry. Adapter widzi tylko
//       `get_prompt(key, locale)`, registry żyje dalej w ServiceManager bez
//       zmian. Locale jest dziś no-op (rejestr nie ma wariantów per locale);
//       gdy dochodzą warianty, suffix budowany w tym wrapperze.
// =============================================================================

use anyhow::Result;
use async_trait::async_trait;

use crate::flow_engine::dispatchers::PromptStore;
use crate::prompt_registry::SharedPromptRegistry;

pub struct PromptsImpl {
    registry: SharedPromptRegistry,
}

impl PromptsImpl {
    pub fn new(registry: SharedPromptRegistry) -> Self {
        Self { registry }
    }
}

#[async_trait]
impl PromptStore for PromptsImpl {
    async fn get_prompt(&self, key: &str, _locale: Option<&str>) -> Result<Option<String>> {
        Ok(self.registry.get_content(key).map(|s| s.to_string()))
    }
}
