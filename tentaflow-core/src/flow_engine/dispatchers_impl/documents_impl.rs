// =============================================================================
// Plik: flow_engine/dispatchers_impl/documents_impl.rs
// Opis: DocumentsDispatcherImpl - wrapper nad
//       `services::runtime::executor::ModelRuntimeExecutor::execute_document_infer`.
//       Node-adaptery flow-ingestu RAG widzą tylko narrow trait; failover aliasu
//       (np. `rag-detect`) jest TEN SAM co rerank/embeddings (A1). Świeży runtime
//       `ExecutionContext` per call. To fundament PARTII 2 (page_detect/table/ocr).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use super::ModelRuntimeSlot;
use crate::flow_engine::dispatcher::CallProvenance;
use crate::flow_engine::dispatchers::DocumentsDispatcher;
use crate::services::runtime::context::ExecutionContext as RuntimeContext;
use crate::services::runtime::executor::{DocumentInferRequest, DocumentParseRequest};

use tentaflow_protocol::DocumentInferResult;

pub struct DocumentsDispatcherImpl {
    runtime: ModelRuntimeSlot,
}

impl DocumentsDispatcherImpl {
    pub fn new(runtime: ModelRuntimeSlot) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl DocumentsDispatcher for DocumentsDispatcherImpl {
    async fn infer(
        &self,
        model: &str,
        image: &[u8],
        mime: &str,
        task: &str,
        provenance: CallProvenance,
    ) -> Result<DocumentInferResult> {
        if image.is_empty() {
            return Err(anyhow!("DocumentsDispatcher: empty image"));
        }

        let request = DocumentInferRequest {
            model: model.to_string(),
            image_bytes: image.to_vec(),
            mime: mime.to_string(),
            task: task.to_string(),
            flow_depth: 0,
        };

        // §2.5 - the calling flow's stamp, not a fresh one: this dispatcher is
        // reached only from a document node inside a flow that an entry point
        // already stamped.
        let mut rctx = RuntimeContext::new(None, provenance.origin, provenance.actor);
        rctx.nested_in_run = provenance.nested_in_run;
        rctx.org_id = provenance.org_id;
        rctx.lineage = provenance.lineage.unwrap_or_default();
        rctx.private_documents = provenance.private_documents;
        let runtime = self
            .runtime
            .read()
            .as_ref()
            .cloned()
            .ok_or_else(|| anyhow!("DocumentsDispatcher: ModelRuntimeExecutor not wired"))?;
        let response = runtime
            .execute_document_infer(request, &mut rctx)
            .await
            .map_err(|e| super::dispatcher_failure("DocumentsDispatcher", e.into_anyhow()))?;

        Ok(DocumentInferResult {
            regions: response.regions,
        })
    }

    async fn parse(
        &self,
        model: &str,
        image: &[u8],
        mime: &str,
        provenance: CallProvenance,
    ) -> Result<String> {
        if image.is_empty() {
            return Err(anyhow!("DocumentsDispatcher: empty image"));
        }

        let request = DocumentParseRequest {
            model: model.to_string(),
            image_bytes: image.to_vec(),
            mime: mime.to_string(),
            flow_depth: 0,
        };

        // §2.5 - the calling flow's stamp, not a fresh one: this dispatcher is
        // reached only from a document node inside a flow that an entry point
        // already stamped.
        let mut rctx = RuntimeContext::new(None, provenance.origin, provenance.actor);
        rctx.nested_in_run = provenance.nested_in_run;
        rctx.org_id = provenance.org_id;
        rctx.lineage = provenance.lineage.unwrap_or_default();
        rctx.private_documents = provenance.private_documents;
        let runtime = self
            .runtime
            .read()
            .as_ref()
            .cloned()
            .ok_or_else(|| anyhow!("DocumentsDispatcher: ModelRuntimeExecutor not wired"))?;
        let response = runtime
            .execute_documents(request, &mut rctx)
            .await
            .map_err(|e| super::dispatcher_failure("DocumentsDispatcher", e.into_anyhow()))?;

        Ok(response.markdown)
    }
}
