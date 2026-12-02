// ===== File: rag_settings.rs - per-project choice of RAG flows and model =====

use crate::db::models::DbFlow;
use crate::db::seed::{LEGACY_RAG_QUERY_FLOW_ID, RAG_AGENTIC_FLOW_ID, RAG_INGEST_FLOW_ID};
use crate::db::DbPool;
use crate::project_studio::repository;

/// Model every project agent without a model of its own runs on. Stored in
/// `project.db`; it reaches a run as the knowledge scope's model hint, and
/// absent or empty means the flow's alias fallback decides.
pub const PROJECT_MODEL_SETTING: &str = "project_model";

/// The search flow without an agent. Its row stays for the runs it recorded,
/// but nothing runs it: it cannot be chosen, and a project that had chosen it
/// follows the factory flow.
const RETIRED_SEARCH_FLOW_ID: &str = LEGACY_RAG_QUERY_FLOW_ID;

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
            RagFlowKind::Search => RAG_AGENTIC_FLOW_ID,
        }
    }

    /// Whether `flow` can serve this kind. Ingest is dispatched by published
    /// name (the same entry the RAG addon uses), so an unpublished ingest flow
    /// could be chosen but never run.
    fn accepts(self, flow: &DbFlow) -> bool {
        flow.status == "active"
            && flow.id != RETIRED_SEARCH_FLOW_ID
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
    stored(project_pool, kind.setting_key()).filter(|id| id != RETIRED_SEARCH_FLOW_ID)
}

/// Flow the project runs for `kind`.
pub fn flow_id(project_pool: &DbPool, kind: RagFlowKind) -> String {
    chosen_flow_id(project_pool, kind).unwrap_or_else(|| kind.factory_flow_id().to_string())
}

pub fn project_model(project_pool: &DbPool) -> Option<String> {
    stored(project_pool, PROJECT_MODEL_SETTING)
}

/// `reasoning_effort` the file summaries and their digests send to the summary
/// model (`summary::SUMMARY_ALIAS`). They run through no agent, so this is
/// where the level a RAG block takes from its agent is set for them. Absent or
/// empty sends nothing and the model keeps its own default.
pub const SUMMARY_REASONING_SETTING: &str = "summary_reasoning_effort";

/// Longest value [`SUMMARY_REASONING_SETTING`] accepts. Levels are short
/// words (`none`, `low`, `high`); the set is the model's, not ours, so only the
/// length is checked.
pub const SUMMARY_REASONING_MAX_LEN: usize = 32;

pub fn summary_reasoning_effort(project_pool: &DbPool) -> Option<String> {
    stored(project_pool, SUMMARY_REASONING_SETTING)
}

/// Project setting "Wyszukiwanie z TentaGrafem": whether a search in this
/// project's knowledge adds the TentaGraf's passage ranking to the fusion. It
/// reaches a run only through the knowledge scope Core mints, never through
/// anything a model or a block config says.
pub const TENTAGRAF_SEARCH_SETTING: &str = "tentagraf_search";

/// Reads the switch. Absent means ON: a project builds its graph at ingest by
/// default, and a graph nobody searches only costs. A stored value other than
/// the two canonical truthy spellings is OFF, and so is an unreadable one.
pub fn tentagraf_search_enabled(project_pool: &DbPool) -> bool {
    match repository::get_setting(project_pool, TENTAGRAF_SEARCH_SETTING) {
        Ok(Some(raw)) => matches!(raw.trim(), "1" | "true"),
        Ok(None) => true,
        Err(e) => {
            tracing::warn!("project TentaGraf search setting unreadable: {e}");
            false
        }
    }
}

/// Stores the switch.
pub fn set_tentagraf_search(project_pool: &DbPool, enabled: bool) -> anyhow::Result<()> {
    repository::set_setting(
        project_pool,
        TENTAGRAF_SEARCH_SETTING,
        if enabled { "1" } else { "0" },
    )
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

/// Published name of the project's ingest flow - the name an ingest request is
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

/// The search flow a question to this project runs: what its chat starts from.
pub fn search_flow_id(project_id: &str) -> Option<String> {
    let pool = super::project_db::open(project_id).ok()?;
    Some(flow_id(&pool, RagFlowKind::Search))
}

/// Builds the envelope for ONE question to a knowledge source (a chat turn,
/// a flow tool call). Everything here is an entry point stamp about the shape
/// the answer must come back in - never which source is searched or which
/// model answers: those ride on the run's `KnowledgeScope`, which no node can
/// rewrite.
///
/// `tentagraf_enabled` is deliberately ABSENT: it is the ingest switch and
/// means ON when missing; whether a search uses the TentaGraf comes from the
/// project's own setting through the knowledge scope, never from the envelope.
pub fn search_envelope(
    message: String,
    session_id: Option<&str>,
) -> crate::flow_engine::envelope::FlowEnvelope {
    use crate::flow_engine::envelope::{FlowEnvelope, FlowValue};

    let mut envelope = FlowEnvelope::empty();
    envelope.payload = FlowValue::Text(message);
    // A question asked outside a conversation carries no session: the flow's
    // history block then adds nothing and the question stands alone.
    if let Some(session_id) = session_id {
        envelope.meta.insert(
            "session_id".into(),
            serde_json::Value::String(session_id.to_string()),
        );
    }
    // Terminal shape: the chat streams, so the shell's output node must not
    // rewrite the answer into the addon's `{answer, citations}` JSON. The
    // stamp belongs to the entry point (never to the model's content), same
    // rule as the knowledge scope minted by the handler.
    envelope.meta.insert(
        crate::flow_engine::node_adapters::output::OUTPUT_MODE_META.into(),
        serde_json::Value::String(
            crate::flow_engine::node_adapters::output::OUTPUT_MODE_STREAM.into(),
        ),
    );
    envelope
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tentagraf_search_is_on_until_switched_off() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (pool, _) =
            crate::project_studio::project_db::open_pool_at(dir.path()).expect("project.db");
        assert!(tentagraf_search_enabled(&pool), "on by default");
        set_tentagraf_search(&pool, false).unwrap();
        assert!(!tentagraf_search_enabled(&pool));
        set_tentagraf_search(&pool, true).unwrap();
        assert!(tentagraf_search_enabled(&pool));
        set_tentagraf_search(&pool, false).unwrap();
        assert!(!tentagraf_search_enabled(&pool));
        // Anything but a canonical truthy spelling is off.
        repository::set_setting(&pool, TENTAGRAF_SEARCH_SETTING, "yes").unwrap();
        assert!(!tentagraf_search_enabled(&pool));
        repository::set_setting(&pool, TENTAGRAF_SEARCH_SETTING, " true ").unwrap();
        assert!(tentagraf_search_enabled(&pool));
    }
}
