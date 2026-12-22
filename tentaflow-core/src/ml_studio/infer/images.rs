// ============ File: images.rs - Relate each visual model call to the immutable pixels or dataset it consumed. ============

use crate::compliance::governance::{catalog, digest, id};
use crate::db::DbPool;
use crate::dispatch::HandlerContext;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use crate::services::rbac::OrgContext;
use crate::services::runtime::context::ExecutionContext;
#[cfg(feature = "inference-vision-gpu")]
use crate::services::runtime::protection;
use anyhow::Result;
use serde_json::{json, Value};
use tentaflow_protocol::compliance::TaskInput;

pub(crate) struct ImageJob {
    pub db: DbPool,
    pub node: String,
    org: String,
    project: String,
    base: ExecutionContext,
}

impl ImageJob {
    pub fn new(ctx: &HandlerContext, scope: &OrgContext, project: &str) -> Self {
        let mut base =
            ExecutionContext::new(None, FlowOrigin::Dashboard, FlowActor::user(&scope.user_id));
        base.org_id = Some(scope.org_id.clone());
        Self {
            db: ctx.state.db.clone(),
            node: ctx.state.local_node_id.to_string(),
            org: scope.org_id.clone(),
            project: project.to_owned(),
            base,
        }
    }

    pub fn task_id(&self) -> &str {
        &self.base.lineage.task_id
    }

    pub fn source(
        &self,
        kind: &str,
        key: &str,
        name: &str,
        hash: &str,
        manifest: Value,
    ) -> Result<TaskInput> {
        Ok(catalog::register(
            &self.db,
            &self.org,
            catalog::Source {
                kind,
                namespace: &self.project,
                native_id: key,
                name,
                owner: None,
                digest: hash,
                source_version: hash,
                manifest: &manifest,
            },
        )?)
    }

    pub fn attempt(
        &self,
        input: &TaskInput,
        selection: Value,
        parent: Option<&str>,
    ) -> ExecutionContext {
        let mut context = self.base.clone();
        let mut item = input.clone();
        item.selection = selection.to_string();
        context.lineage.inputs = vec![item];
        context.lineage.parent_operation = parent.map(str::to_owned);
        context.operation_id = id();
        context
    }

    pub fn evaluate(&self, bytes: &[u8]) -> Result<ExecutionContext> {
        let input = self.source(
            "image",
            self.task_id(),
            "Obraz do oceny",
            &digest(bytes),
            json!({"bytes":bytes.len(),"node":self.node}),
        )?;
        Ok(self.attempt(&input, json!({"kind":"image"}), None))
    }

    #[cfg(feature = "inference-vision-gpu")]
    pub fn dataset(&self, id: &str) -> Result<TaskInput> {
        let user = self
            .base
            .actor
            .user_id()
            .ok_or_else(|| anyhow::anyhow!("missing image owner"))?;
        let dataset = super::super::repository::get_dataset(user, id)?
            .filter(|d| d.project_id == self.project && d.kind == "coco_path")
            .ok_or_else(|| anyhow::anyhow!("missing recognition dataset"))?;
        let raw = super::super::repository::get_dataset_raw(user, id)?;
        Ok(crate::compliance::governance::training::register(
            &self.db, &self.node, &self.org, &dataset, &raw,
        )?)
    }

    #[cfg(feature = "inference-vision-gpu")]
    pub fn begin(
        &self,
        context: &ExecutionContext,
        kind: &'static str,
        model: &str,
        version: &crate::inference::artifact::Version,
    ) -> Result<protection::Access> {
        Ok(protection::native_media(
            &self.db, &self.node, context, kind, model, version, None,
        )?)
    }
}
