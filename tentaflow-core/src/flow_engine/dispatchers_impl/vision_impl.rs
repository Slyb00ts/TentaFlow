// ============ File: vision_impl.rs - Route vision work through the authorized model executor. ============

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::sync::Arc;

use super::ModelRuntimeSlot;
use crate::flow_engine::dispatcher::CallProvenance;
use crate::flow_engine::dispatchers::{VisionClassifyRequest, VisionDispatcher, VisionOcrRequest};
use crate::services::runtime::context::ExecutionContext as RuntimeContext;
use crate::services::runtime::executor::{ExecutorError, ModelRuntimeExecutor};
use crate::services::runtime::local_cv::{CameraCvOpLocal, CameraCvRequest, CvFrameLocal};
use tentaflow_protocol::{CameraCvResult, CvOcrMode};

/// Domyślne aliasy katalogowe gdy request nie wskazuje modelu (seed
/// `seed_camera_cv_aliases` gwarantuje ich istnienie).
const DEFAULT_OCR_ALIAS: &str = "tentavision-ocr";
const DEFAULT_CLASSIFY_ALIAS: &str = "tentavision-stan";

pub struct VisionDispatcherImpl {
    runtime: ModelRuntimeSlot,
}

impl VisionDispatcherImpl {
    pub fn new(runtime: ModelRuntimeSlot) -> Self {
        Self { runtime }
    }

    /// Leniwie czyta slot executora. `None` = bootstrap/testy przed wpięciem
    /// executora - caller spada wtedy na bezpośrednią ścieżkę singletonów.
    fn runtime(&self) -> Option<Arc<ModelRuntimeExecutor>> {
        self.runtime.read().as_ref().cloned()
    }
}

/// Buduje zero-copy klatkę lokalnego surface'u CameraCv z pól requestu
/// dispatchera (RGB24, stride = width * 3).
fn frame_from(rgb: Vec<u8>, width: u32, height: u32) -> CvFrameLocal {
    CvFrameLocal {
        data: Arc::from(rgb),
        width,
        height,
    }
}

/// Kontekst runtime dla wywołania CV z flow - węzły vision nie niosą
/// tożsamości użytkownika, ale caller addon przechodzi do resolvera
/// (widoczność aliasów / permission gating).
fn runtime_ctx(caller_addon_id: Option<String>, provenance: CallProvenance) -> RuntimeContext {
    let mut ctx = RuntimeContext::new(None, provenance.origin, provenance.actor);
    ctx.nested_in_run = provenance.nested_in_run;
    ctx.org_id = provenance.org_id;
    ctx.lineage = provenance.lineage.unwrap_or_default();
    ctx.private_documents = provenance.private_documents;
    ctx.addon_id = caller_addon_id;
    ctx
}

/// An executor failure as an `anyhow` error. A service at its concurrency limit
/// keeps its type, so the edge can answer 503 with `Retry-After` instead of a
/// flattened 500; everything else becomes text as before.
fn executor_failure(what: &str, e: ExecutorError) -> anyhow::Error {
    match e {
        ExecutorError::Busy {
            backend,
            retry_after_ms,
        } => crate::error::CoreError::BackendBusy {
            backend,
            retry_after_ms,
        }
        .into(),
        other => anyhow!("{what}: {other}"),
    }
}

/// OCR przez executor: alias → resolve → local/mesh dispatch. Tryb `Plate`
/// jest jedynym wariantem osiągalnym z flow - `VisionOcrRequest` nie niesie
/// klasy tablicy (ADR ma dedykowaną ścieżkę w silniku kamer).
async fn ocr_via_executor(
    executor: Arc<ModelRuntimeExecutor>,
    req: VisionOcrRequest,
) -> Result<Option<String>> {
    let model = if req.alias.is_empty() {
        DEFAULT_OCR_ALIAS.to_string()
    } else {
        req.alias.clone()
    };
    let cv_req = CameraCvRequest {
        model,
        op: CameraCvOpLocal::Ocr {
            crop: frame_from(req.rgb, req.width, req.height),
            mode: CvOcrMode::Plate,
        },
    };
    let mut ctx = runtime_ctx(req.caller_addon_id, req.provenance);
    match executor.execute_camera_cv(cv_req, &mut ctx).await {
        Ok(CameraCvResult::Text { tekst }) => Ok(tekst),
        Ok(_) => Err(anyhow!(
            "vision ocr: nieoczekiwany wariant wyniku camera-cv"
        )),
        Err(e) => Err(executor_failure("vision ocr", e)),
    }
}

/// Klasyfikacja stanu przez executor - lustro `ocr_via_executor`.
async fn classify_via_executor(
    executor: Arc<ModelRuntimeExecutor>,
    req: VisionClassifyRequest,
) -> Result<Vec<String>> {
    let model = if req.alias.is_empty() {
        DEFAULT_CLASSIFY_ALIAS.to_string()
    } else {
        req.alias.clone()
    };
    let cv_req = CameraCvRequest {
        model,
        op: CameraCvOpLocal::ClassifyState {
            crop: frame_from(req.rgb, req.width, req.height),
        },
    };
    let mut ctx = runtime_ctx(req.caller_addon_id, req.provenance);
    match executor.execute_camera_cv(cv_req, &mut ctx).await {
        Ok(CameraCvResult::Labels { stan }) => Ok(stan),
        Ok(_) => Err(anyhow!(
            "vision classify: nieoczekiwany wariant wyniku camera-cv"
        )),
        Err(e) => Err(executor_failure("vision classify", e)),
    }
}

#[async_trait]
impl VisionDispatcher for VisionDispatcherImpl {
    async fn ocr(&self, req: VisionOcrRequest) -> Result<Option<String>> {
        let executor = self.runtime().ok_or_else(|| anyhow!("vision runtime unavailable"))?;
        ocr_via_executor(executor, req).await
    }

    async fn classify(&self, req: VisionClassifyRequest) -> Result<Vec<String>> {
        let executor = self.runtime().ok_or_else(|| anyhow!("vision runtime unavailable"))?;
        classify_via_executor(executor, req).await
    }
}
