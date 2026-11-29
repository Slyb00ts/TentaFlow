// ===== File: rag_settings.rs — per-project choice of RAG flows and model =====

use crate::db::models::DbFlow;
use crate::db::seed::{RAG_INGEST_FLOW_ID, RAG_QUERY_FLOW_ID};
use crate::db::DbPool;
use crate::project_studio::repository;

/// Model every project agent without a model of its own runs on. Stored in
/// `project.db`; absent or empty means the flow's alias fallback decides.
pub const PROJECT_MODEL_SETTING: &str = "project_model";

/// The two places a project runs a RAG flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RagFlowKind {
    Ingest,
    Search,
}

impl RagFlowKind {
    pub const ALL: [RagFlowKind; 2] = [RagFlowKind::Ingest, RagFlowKind::Search];

    fn setting_key(self) -> &'static str {
        match self {
            RagFlowKind::Ingest => "rag_ingest_flow",
            RagFlowKind::Search => "rag_search_flow",
        }
    }

    fn service_type(self) -> &'static str {
        match self {
            RagFlowKind::Ingest => "ingest",
            RagFlowKind::Search => "chat",
        }
    }

    /// Wire name of the kind (`ProjectFlowOption.kind`).
    pub fn wire_name(self) -> &'static str {
        match self {
            RagFlowKind::Ingest => "ingest",
            RagFlowKind::Search => "search",
        }
    }

    pub fn factory_flow_id(self) -> &'static str {
        match self {
            RagFlowKind::Ingest => RAG_INGEST_FLOW_ID,
            RagFlowKind::Search => RAG_QUERY_FLOW_ID,
        }
    }

    /// Whether `flow` can serve this kind. Ingest is dispatched by published
    /// name (the same entry the RAG addon uses), so an unpublished ingest flow
    /// could be chosen but never run.
    fn accepts(self, flow: &DbFlow) -> bool {
        flow.status == "active"
            && flow.service_type.as_deref() == Some(self.service_type())
            && (self == RagFlowKind::Search
                || flow
                    .published_model_name
                    .as_deref()
                    .is_some_and(|name| !name.is_empty()))
    }
}

fn stored(project_pool: &DbPool, key: &str) -> Option<String> {
    repository::get_setting(project_pool, key)
        .ok()
        .flatten()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The project's own choice for `kind`; `None` = it follows the factory flow.
pub fn chosen_flow_id(project_pool: &DbPool, kind: RagFlowKind) -> Option<String> {
    stored(project_pool, kind.setting_key())
}

/// Flow the project runs for `kind`.
pub fn flow_id(project_pool: &DbPool, kind: RagFlowKind) -> String {
    chosen_flow_id(project_pool, kind).unwrap_or_else(|| kind.factory_flow_id().to_string())
}

pub fn project_model(project_pool: &DbPool) -> Option<String> {
    stored(project_pool, PROJECT_MODEL_SETTING)
}

/// Flows a project may pick for `kind`, factory flow first.
pub fn selectable_flows(core_db: &DbPool, kind: RagFlowKind) -> anyhow::Result<Vec<DbFlow>> {
    let mut flows: Vec<DbFlow> = crate::db::repository::list_flows(core_db, 0, i64::MAX)?
        .into_iter()
        .filter(|flow| kind.accepts(flow))
        .collect();
    flows.sort_by_key(|flow| flow.id != kind.factory_flow_id());
    Ok(flows)
}

/// Stores the project's choice for `kind`; an empty id returns it to the
/// factory flow. A flow that cannot serve the kind is refused here, so the
/// failure is a settings error and not a broken ingest or chat later.
pub fn set_flow(
    core_db: &DbPool,
    project_pool: &DbPool,
    kind: RagFlowKind,
    flow_id: &str,
) -> Result<(), String> {
    let flow_id = flow_id.trim();
    if !flow_id.is_empty() {
        let flow = crate::db::repository::get_flow(core_db, flow_id)
            .map_err(|e| format!("flow lookup failed: {e}"))?
            .ok_or_else(|| "the selected flow does not exist".to_string())?;
        if !kind.accepts(&flow) {
            return Err(format!(
                "flow '{}' cannot be used as the project's {} flow",
                flow.name,
                kind.wire_name()
            ));
        }
    }
    repository::set_setting(project_pool, kind.setting_key(), flow_id)
        .map_err(|e| format!("settings write failed: {e}"))
}

/// Published name of the project's ingest flow — the name an ingest request is
/// dispatched by.
pub fn ingest_flow_model(core_db: &DbPool, project_pool: &DbPool) -> Result<String, String> {
    let id = flow_id(project_pool, RagFlowKind::Ingest);
    let flow = crate::db::repository::get_flow(core_db, &id)
        .map_err(|e| format!("ingest flow lookup failed: {e}"))?
        .ok_or_else(|| "the project's ingest flow no longer exists".to_string())?;
    if !RagFlowKind::Ingest.accepts(&flow) {
        return Err(format!(
            "the project's ingest flow '{}' is not an active, published ingest flow",
            flow.name
        ));
    }
    Ok(flow.published_model_name.unwrap_or_default())
}
