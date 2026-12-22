// ============ File: evidence.rs - Bind each camera operation to the registered stream, its owner and the exact frame selection. ============

use crate::compliance::governance::{catalog, digest, id};
use crate::db::{repository, DbPool};
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use crate::inference::artifact::Version;
use crate::services::runtime::{context::ExecutionContext, protection};
use anyhow::{anyhow, ensure, Result};
use serde_json::json;
use std::sync::Arc;

pub(super) struct Frame {
    pub camera: String,
    pub captured_ms: u64,
    pub pts_ns: Option<u64>,
    pub width: u32,
    pub height: u32,
    pub data: Arc<[u8]>,
}

pub(crate) struct Capture {
    db: DbPool,
    node: String,
    pub context: ExecutionContext,
}

impl Capture {
    #[cfg(feature = "inference-vision-gpu")]
    pub(super) async fn load(frames: Vec<Frame>) -> Result<Self> {
        tokio::task::spawn_blocking(move || Self::from_frames(&frames)).await?
    }

    pub(super) fn from_frames(frames: &[Frame]) -> Result<Self> {
        let db = crate::db::global_pool().ok_or_else(|| anyhow!("camera database unavailable"))?;
        Self::in_db(db, frames)
    }

    pub(super) fn in_db(db: DbPool, frames: &[Frame]) -> Result<Self> {
        let node = repository::get_setting(&db, repository::LOCAL_NODE_ID_SETTING)?
            .filter(|id| !id.is_empty())
            .ok_or_else(|| anyhow!("camera node identity unavailable"))?;
        let first = frames.first().ok_or_else(|| anyhow!("no frames"))?;
        let identity = |camera: &str| {
            repository::camera_recording_identity(&db, camera)?
                .ok_or_else(|| anyhow!("camera no longer registered"))
        };
        let (owner, org, _) = identity(&first.camera)?;
        ensure!(!org.is_empty() && !owner.is_empty(), "camera has no owner");
        let mut context = ExecutionContext::new(None, FlowOrigin::Camera, FlowActor::addon(&owner))
            .with_addon_identity(Some(owner.clone()), Some(org.clone()));
        if frames.iter().all(|f| f.camera == first.camera) {
            context.lineage.session = Some(first.camera.clone());
        }
        let namespace = serde_json::to_string(&[&node, &owner])?;
        for frame in frames {
            let (addon, tenant, retention) = identity(&frame.camera)?;
            ensure!(tenant == org && addon == owner, "mixed camera domains");
            ensure!(
                !frame.data.is_empty() || frame.pts_ns.is_some(),
                "unidentified camera frame"
            );
            // Frames are immutable selections of a stream segment. No second video archive.
            let segment_ms = frame.captured_ms / 60_000 * 60_000;
            let manifest = json!({
                "camera_id": frame.camera, "node_id": node, "owner": owner,
                "segment_start_ms": segment_ms, "segment_end_ms": segment_ms + 60_000,
                "retention_class": retention,
            });
            let name = repository::camera_display_name(&db, &frame.camera)?
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "Kamera bez nazwy".into());
            let mut input = catalog::register(
                &db,
                &org,
                catalog::Source {
                    kind: "camera",
                    namespace: &namespace,
                    native_id: &frame.camera,
                    name: &name,
                    owner: None,
                    source_version: &segment_ms.to_string(),
                    digest: &digest(&serde_json::to_vec(&manifest)?),
                    manifest: &manifest,
                },
            )?;
            input.selection = json!({
                "kind": "frame", "captured_ms": frame.captured_ms, "pts_ns": frame.pts_ns,
                "width": frame.width, "height": frame.height,
                "sha256": (!frame.data.is_empty()).then(|| digest(&frame.data)),
            })
            .to_string();
            context.lineage.inputs.push(input);
        }
        Ok(Self { db, node, context })
    }

    #[cfg(all(
        feature = "inference-vision-gpu",
        feature = "vision-ort",
        not(any(target_os = "macos", target_os = "ios"))
    ))]
    pub fn subset(&self, context: ExecutionContext) -> Self {
        Self {
            db: self.db.clone(),
            node: self.node.clone(),
            context,
        }
    }

    pub fn operation(&self) -> ExecutionContext {
        let mut context = self.context.clone();
        context.operation_id = id();
        context
    }

    pub fn begin(
        &self,
        kind: &'static str,
        model: &str,
        version: &Version,
    ) -> Result<protection::Access> {
        Ok(protection::native_media(
            &self.db,
            &self.node,
            &self.operation(),
            kind,
            model,
            version,
            None,
        )?)
    }

    /// The same for a model served by a service of this node, given as its id and address.
    #[cfg(any(test, not(feature = "inference-vision-gpu")))]
    pub fn begin_service(
        &self,
        kind: &'static str,
        service: (i64, &str),
        model: &str,
    ) -> Result<protection::Access> {
        Ok(protection::service_media(
            &self.db,
            &self.node,
            self.operation(),
            kind,
            service,
            model,
            None,
        )?)
    }

    pub fn apply<T>(
        &self,
        kind: &'static str,
        model: &str,
        version: &Version,
        f: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let access = self.begin(kind, model, version)?;
        let result = f();
        access.complete(result.is_ok())?;
        result
    }
}
