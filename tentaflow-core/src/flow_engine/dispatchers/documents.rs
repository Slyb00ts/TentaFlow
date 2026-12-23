// =============================================================================
// Plik: flow_engine/dispatchers/documents.rs
// Opis: DocumentsDispatcher - narrow trait dla node-adapterów flow-ingestu RAG
//       (page_detect / table_structure / graphic_elements / ocr - PARTIA 2).
//       Wrapper nad `ModelRuntimeExecutor::execute_document_infer` (typed surface
//       `Documents`, `/v1/infer`) z tym samym failoverem aliasów co rerank.
//       Adapter widzi tylko obraz + task, dostaje listę regionów (`DocRegion`).
// =============================================================================

use anyhow::Result;
use async_trait::async_trait;

use tentaflow_protocol::DocumentInferResult;

use crate::flow_engine::dispatcher::CallProvenance;

#[async_trait]
pub trait DocumentsDispatcher: Send + Sync {
    /// Detekcja struktury strony dokumentu. `task` ∈ {"page_elements",
    /// "table_structure", "graphic_elements", "ocr"}.
    ///
    /// A data protection refusal comes back typed (`CoreError::DataProtection`):
    /// the flow executor tells by the type that nothing may go on, so a text
    /// error here would let the run continue past the refusal.
    ///
    /// `provenance` is the calling flow's §2.5 stamp (`ctx.provenance()`). The
    /// impl builds its runtime context from it, so an alias resolving onto a
    /// flow surface keeps the entry point instead of resetting to `system`.
    async fn infer(
        &self,
        model: &str,
        image: &[u8],
        mime: &str,
        task: &str,
        provenance: CallProvenance,
    ) -> Result<DocumentInferResult>;

    /// Parsuje stronę dokumentu (obraz) na markdown ze strukturą (tabele GFM/
    /// HTML, wzory, kolejność czytania) przez `execute_documents`: stronę czyta
    /// model czatu z obrazem albo wbudowany parser PaddleOCR-VL (MLX) tego
    /// węzła, z failoverem aliasu. Zwraca markdown całej strony albo błąd,
    /// nigdy jej ucięty początek.
    /// `provenance` carries the calling flow's §2.5 stamp, like `infer`.
    async fn parse(
        &self,
        model: &str,
        image: &[u8],
        mime: &str,
        provenance: CallProvenance,
    ) -> Result<String>;
}
