// =============================================================================
// Plik: flow_engine/node_adapters/mod.rs
// Opis: Nowe adaptery dla flow_engine clean rewrite (plan v4.2). Każdy
//       implementuje `flow_engine::node_adapter::NodeAdapter` (single execute
//       method). Stage 1b: standalone - koegzystują z legacy `flow_engine::
//       adapters` do czasu executor rewrite w stage 1c.
// =============================================================================

pub mod activity_result;
pub mod addon;
pub mod agent_block;
pub mod agent_context;
pub mod agent_router;
pub mod ask_user;
pub mod await_subagents;
pub mod bus_consume;
pub mod bus_publish;
pub mod bus_transform;
pub mod camera_alert;
pub mod camera_verdict;
pub mod chunk;
pub mod combine;
pub mod document_create;
pub mod compact_context;
pub mod condition;
pub mod conversation_history;
pub mod critic_gate;
pub mod delegate_cli;
pub mod document_merge;
pub mod document_parse;
pub mod document_router;
pub mod embed_chunks;
pub mod embeddings;
pub mod exec_command;
pub mod task_gate;
pub mod flow_result;
pub mod external_service;
pub mod fhir_resource;
pub mod files;
pub mod graphic_elements;
mod health;
pub mod hl7_message;
pub mod interval;
pub mod knowledge_search;
mod library_prompt;
pub mod llm;
pub mod loop_block;
pub mod map_block;
pub mod memory;
pub mod model_call;
pub mod ocr;
pub mod ocr_pages;
pub mod office_extract;
pub mod on_subagent_complete;
pub mod output;
pub mod page_branch;
pub mod page_detect;
pub mod page_detect_pages;
pub mod patch_review;
pub mod pdf_rasterize;
pub mod persist_turn;
pub mod send_email;
pub mod data_watch;
pub mod data_protection;
pub mod pii_filter;
pub mod platform_switch;
pub mod rag_followup;
pub mod rag_subqueries;
pub mod rag_multihop;
pub mod reranker;
pub mod sentence_buffer;
pub mod session_context;
pub mod settings;
pub mod spawn;
pub mod speaker_context;
pub mod store;
pub mod stt;
pub mod subagent_status;
pub mod subflow;
pub mod table_structure;
pub mod tentagraf_build;
pub mod tentagraf_openie;
pub mod text_extract;
pub mod tool_exec;
pub mod trigger;
pub mod tts;
pub mod tts_clean;
pub mod variable_merge;
pub mod vector;
pub mod vision_classify;
pub mod vision_crop;
pub mod vision_llm;
pub mod vision_ocr;
pub mod vision_parse;
pub mod vision_parse_pages;
pub mod workspace_context;

pub use activity_result::ActivityResultNodeAdapter;
pub use addon::AddonNodeAdapter;
pub use agent_block::{flow_for, AgentNodeAdapter, AGENT_RUN_FLOW_ID, CLI_AGENT_RUN_FLOW_ID};
pub use agent_context::AgentContextNodeAdapter;
pub use agent_router::AgentRouterNodeAdapter;
pub use ask_user::AskUserNodeAdapter;
pub use await_subagents::AwaitSubagentsNodeAdapter;
pub use bus_consume::{BusConsumeNodeAdapter, ConsumeConfig, OnError as BusConsumeOnError};
pub use bus_publish::BusPublishNodeAdapter;
pub use bus_transform::BusTransformNodeAdapter;
pub use camera_alert::CameraAlertNodeAdapter;
pub use camera_verdict::CameraVerdictNodeAdapter;
pub use chunk::ChunkNodeAdapter;
pub use combine::CombineNodeAdapter;
pub use document_create::DocumentCreateNodeAdapter;
pub use compact_context::CompactContextNodeAdapter;
pub use condition::ConditionNodeAdapter;
pub use conversation_history::ConversationHistoryNodeAdapter;
pub use critic_gate::CriticGateNodeAdapter;
pub use delegate_cli::DelegateCliNodeAdapter;
pub use document_merge::DocumentMergeNodeAdapter;
pub use document_parse::DocumentParseNodeAdapter;
pub use document_router::DocumentRouterNodeAdapter;
pub use embed_chunks::EmbedChunksNodeAdapter;
pub use embeddings::EmbeddingsNodeAdapter;
pub use exec_command::ExecCommandNodeAdapter;
pub use flow_result::FlowResultNodeAdapter;
pub use external_service::ExternalServiceNodeAdapter;
pub use fhir_resource::FhirResourceNodeAdapter;
pub use files::FileNodeAdapter;
pub use graphic_elements::GraphicElementsNodeAdapter;
pub use hl7_message::Hl7MessageNodeAdapter;
pub use interval::IntervalNodeAdapter;
pub use knowledge_search::KnowledgeSearchNodeAdapter;
pub use llm::LlmNodeAdapter;
pub use loop_block::LoopNodeAdapter;
pub use map_block::MapNodeAdapter;
pub use memory::MemoryNodeAdapter;
pub use ocr::OcrNodeAdapter;
pub use ocr_pages::OcrPagesNodeAdapter;
pub use office_extract::{ExcelExtractNodeAdapter, PptxExtractNodeAdapter, WordExtractNodeAdapter};
pub use on_subagent_complete::{CompletionFilter, OnSubagentCompleteNodeAdapter};
pub use output::OutputNodeAdapter;
pub use page_detect::PageDetectNodeAdapter;
pub use page_detect_pages::PageDetectPagesNodeAdapter;
pub use patch_review::{InteractionGate, PatchReviewNodeAdapter};
pub use pdf_rasterize::PdfRasterizeNodeAdapter;
pub use persist_turn::PersistTurnNodeAdapter;
pub use send_email::SendEmailNodeAdapter;
pub use data_watch::DataWatchNodeAdapter;
pub use pii_filter::PiiFilterNodeAdapter;
pub use platform_switch::PlatformSwitchNodeAdapter;
pub use rag_followup::RagFollowupNodeAdapter;
pub use rag_subqueries::RagSubqueriesNodeAdapter;
pub use rag_multihop::{RagAccumulateNodeAdapter, RagFinalizeNodeAdapter, RagQuerySeedNodeAdapter};
pub use reranker::RerankerNodeAdapter;
pub use sentence_buffer::SentenceBufferNodeAdapter;
pub use session_context::SessionContextNodeAdapter;
pub use spawn::SpawnNodeAdapter;
pub use speaker_context::SpeakerContextNodeAdapter;
pub use store::StoreNodeAdapter;
pub use stt::SttNodeAdapter;
pub use subagent_status::SubagentStatusNodeAdapter;
pub use subflow::SubflowNodeAdapter;
pub use table_structure::TableStructureNodeAdapter;
pub use task_gate::TaskGateNodeAdapter;
pub use tentagraf_build::TentaGrafBuildNodeAdapter;
pub use tentagraf_openie::TentaGrafOpenIeNodeAdapter;
pub use text_extract::TextExtractNodeAdapter;
pub use tool_exec::ToolExecNodeAdapter;
pub use trigger::TriggerNodeAdapter;
pub use tts::TtsNodeAdapter;
pub use tts_clean::TtsCleanNodeAdapter;
pub use vector::VectorNodeAdapter;
pub use vision_classify::VisionClassifyNodeAdapter;
pub use vision_llm::VisionNodeAdapter;
pub use vision_ocr::VisionOcrNodeAdapter;
pub use vision_parse::VisionParseNodeAdapter;
pub use vision_parse_pages::VisionParsePagesNodeAdapter;
pub use workspace_context::WorkspaceContextNodeAdapter;

/// What a single-call block takes from the agent it names in `agent_id`: the
/// parts of the call a user tunes in the Agents screen instead of in code.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct BlockAgent {
    pub prompt: Option<String>,
    pub model: Option<String>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// Sent to the model as is. A reasoning model left without it thinks by
    /// default on some servers (vLLM with Gemma 4), which made one extraction
    /// call several times longer for reasoning no block reads.
    pub reasoning_effort: Option<String>,
    /// One-shot examples (`params_json.examples`, a list of `{user,
    /// assistant}`), replayed to the model as real turns before the input. A
    /// model imitates the answer it was shown far more reliably than a format
    /// described in the prompt.
    pub examples: Vec<crate::services::tentagraf::openie::Example>,
}

impl BlockAgent {
    pub(crate) fn from_row(agent: &crate::db::models::DbAgent) -> Self {
        // `params_json` is validated as a JSON object when the agent is saved.
        let params: serde_json::Value =
            serde_json::from_str(&agent.params_json).unwrap_or_default();
        Self {
            prompt: agent
                .system_prompt
                .clone()
                .filter(|prompt| !prompt.trim().is_empty()),
            model: agent.model.clone().filter(|model| !model.is_empty()),
            temperature: params
                .get("temperature")
                .and_then(|v| v.as_f64())
                .map(|t| t as f32),
            max_tokens: params
                .get("max_tokens")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0),
            reasoning_effort: params
                .get("reasoning_effort")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            examples: params
                .get("examples")
                .and_then(|v| v.as_array())
                .map(|examples| {
                    examples
                        .iter()
                        .filter_map(|example| {
                            Some(crate::services::tentagraf::openie::Example {
                                user: example.get("user")?.as_str()?.to_string(),
                                assistant: example.get("assistant")?.as_str()?.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// The agent named by the block's `agent_id` setting; `None` when the block
/// names none. A missing or disabled agent is an error, not a silent return to
/// built-in behaviour: the operator chose that agent.
pub(crate) fn block_agent(
    node: &crate::flow_engine::types::FlowNode,
) -> anyhow::Result<Option<BlockAgent>> {
    block_agent_at(node, "agent_id")
}

/// [`block_agent`] for a block that names more than one agent: `key` is the
/// setting holding this one's id.
pub(crate) fn block_agent_at(
    node: &crate::flow_engine::types::FlowNode,
    key: &str,
) -> anyhow::Result<Option<BlockAgent>> {
    let Some(agent_id) = node
        .config
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    block_agent_named(&node.node_type, agent_id).map(Some)
}

/// The agent `agent_id` for the block type `block`. A missing or disabled
/// agent is an error, not a silent return to built-in behaviour.
pub(crate) fn block_agent_named(block: &str, agent_id: &str) -> anyhow::Result<BlockAgent> {
    let pool = crate::db::global_pool()
        .ok_or_else(|| anyhow::anyhow!("{block}: core database unavailable"))?;
    let agent = crate::db::repository::get_agent(&pool, agent_id)?
        .ok_or_else(|| anyhow::anyhow!("{block}: agent '{agent_id}' not found"))?;
    if !agent.is_enabled {
        anyhow::bail!("{block}: agent '{}' is disabled", agent.name);
    }
    Ok(BlockAgent::from_row(&agent))
}

/// Integer setting of a block (`node.config[key]`), clamped to `min..=max`. An
/// absent, non-integer or zero value means "not set" and yields `default`.
pub(crate) fn setting_usize(
    node: &crate::flow_engine::types::FlowNode,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> usize {
    node.config
        .get(key)
        .and_then(|v| v.as_u64())
        .filter(|n| *n > 0)
        .map(|n| (n.min(max as u64) as usize).max(min))
        .unwrap_or(default)
}

/// Chars-per-token estimate for context budgets. Deliberately low: Polish prose
/// measured 2.6 chars per token on Gemma, and an estimate that undercounts lets
/// a conversation overrun the window before anything reacts.
pub(crate) const CONTEXT_CHARS_PER_TOKEN: usize = 3;

/// Window assumed when neither the deployment, the model's files nor its
/// endpoint state one (`repository::model_context_tokens` returned `None`, or
/// the model is served by another node). Deliberately small: a budget below
/// the real window only trims history earlier than needed, one above it makes
/// the server refuse the request.
const UNKNOWN_CONTEXT_TOKENS: usize = 32_768;

/// Context window, in tokens, of the model the envelope's conversation runs on.
pub(crate) async fn context_window_tokens(
    envelope: &crate::flow_engine::envelope::FlowEnvelope,
    ctx: &crate::flow_engine::node_adapter::ExecutionContext,
) -> usize {
    let model = envelope
        .meta
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    model_window_tokens(ctx, model).await
}

/// Context window, in tokens, of `model` (a model or an alias) as the run's
/// dispatcher reports it.
pub(crate) async fn model_window_tokens(
    ctx: &crate::flow_engine::node_adapter::ExecutionContext,
    model: &str,
) -> usize {
    match ctx.llm.context_tokens(model).await {
        Some(n) if n > 0 => n as usize,
        _ => UNKNOWN_CONTEXT_TOKENS,
    }
}

/// Block setting: the window, in tokens, the block budgets for. Set, it is
/// used as given - smaller or larger than what the model reports, the flow's
/// author decides; absent, the window of the model the budget is for applies.
pub(crate) const CONTEXT_TOKENS_SETTING: &str = "context_tokens";

/// Block setting: the agent whose model call the block's output feeds; its
/// model, reply limit and prompt size what the block may fill.
pub(crate) const WINDOW_AGENT_SETTING: &str = "window_agent_id";

/// Block setting: the share (0-1] of that agent's input the block may fill.
/// Without it the block keeps its fixed limits.
pub(crate) const WINDOW_SHARE_SETTING: &str = "window_share";

/// Model a RAG step runs on when neither its agent nor its knowledge source
/// names one.
pub(crate) const RAG_MODEL_FALLBACK: &str = "rag-llm";

/// Characters kept for what a harness puts around a system prompt (the
/// anti-injection note, message framing) when a budget subtracts the prompt.
const PROMPT_FRAMING_CHARS: usize = 2000;

/// The window a block budgets for: its own `context_tokens` when set, else
/// the window of `model`.
pub(crate) async fn block_window_tokens(
    node: &crate::flow_engine::types::FlowNode,
    ctx: &crate::flow_engine::node_adapter::ExecutionContext,
    model: &str,
) -> usize {
    match node
        .config
        .get(CONTEXT_TOKENS_SETTING)
        .and_then(|v| v.as_u64())
        .filter(|n| *n > 0)
    {
        Some(n) => n as usize,
        None => model_window_tokens(ctx, model).await,
    }
}

/// Characters of input one model call may carry in a window of
/// `window_tokens`: the window less the reply limit and the system prompt.
/// A call without a reply limit keeps a quarter of the window for the reply;
/// a limit above half the window is counted as half, or a small window would
/// leave nothing to read.
pub(crate) fn input_chars(window_tokens: usize, reply_tokens: Option<u32>, prompt_chars: usize) -> usize {
    let reply = reply_tokens
        .map(|n| n as usize)
        .unwrap_or(window_tokens / 4)
        .min(window_tokens / 2);
    (window_tokens.saturating_sub(reply) * CONTEXT_CHARS_PER_TOKEN)
        .saturating_sub(prompt_chars + PROMPT_FRAMING_CHARS)
}

/// The model a block's agent runs on: the agent's own, else the one the
/// run's knowledge source names, else the RAG alias - the order the RAG agent
/// harness resolves it in.
pub(crate) fn agent_model(
    agent: Option<&BlockAgent>,
    ctx: &crate::flow_engine::node_adapter::ExecutionContext,
) -> String {
    agent
        .and_then(|a| a.model.clone())
        .or_else(|| source_model_hint(ctx).map(str::to_string))
        .unwrap_or_else(|| RAG_MODEL_FALLBACK.to_string())
}

/// Characters a block may fill in the input of the agent it feeds, when the
/// block sets `window_share`: that share of what the agent's model can read
/// besides its prompt and reply. `None` when the block sets no share.
pub(crate) async fn shared_window_chars(
    node: &crate::flow_engine::types::FlowNode,
    ctx: &crate::flow_engine::node_adapter::ExecutionContext,
) -> anyhow::Result<Option<usize>> {
    let Some(share) = node
        .config
        .get(WINDOW_SHARE_SETTING)
        .and_then(|v| v.as_f64())
        .filter(|s| *s > 0.0)
        .map(|s| s.min(1.0))
    else {
        return Ok(None);
    };
    let agent = block_agent_at(node, WINDOW_AGENT_SETTING)?;
    let model = agent_model(agent.as_ref(), ctx);
    let window = block_window_tokens(node, ctx, &model).await;
    let prompt = agent
        .as_ref()
        .and_then(|a| a.prompt.as_deref())
        .map_or(0, |p| p.chars().count());
    let input = input_chars(window, agent.as_ref().and_then(|a| a.max_tokens), prompt);
    Ok(Some((input as f64 * share) as usize))
}

/// A block's own integer limit, when the flow sets one; with a budget derived
/// from the window it is an upper bound on that budget.
pub(crate) fn explicit_limit(node: &crate::flow_engine::types::FlowNode, key: &str) -> Option<usize> {
    node.config
        .get(key)
        .and_then(|v| v.as_u64())
        .filter(|n| *n > 0)
        .map(|n| n as usize)
}

/// Boolean setting of a block; anything but an explicit boolean yields `default`.
pub(crate) fn setting_bool(
    node: &crate::flow_engine::types::FlowNode,
    key: &str,
    default: bool,
) -> bool {
    node.config
        .get(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(default)
}

/// Config key of a block that asks for the model its knowledge source names
/// (a project's "Model projektu") when nothing more specific is set.
pub(crate) const KNOWLEDGE_MODEL_SETTING: &str = "knowledge_model";

/// The model the run's knowledge source names, when the block asks for it with
/// `knowledge_model: true`. Read from the scope Core bound to the run, never
/// from the envelope, so neither a node nor the model can choose it.
pub(crate) fn knowledge_model<'a>(
    node: &crate::flow_engine::types::FlowNode,
    ctx: &'a crate::flow_engine::node_adapter::ExecutionContext,
) -> Option<&'a str> {
    if !setting_bool(node, KNOWLEDGE_MODEL_SETTING, false) {
        return None;
    }
    source_model_hint(ctx)
}

/// The model the run's knowledge source (or every source of its set) names.
pub(crate) fn source_model_hint(
    ctx: &crate::flow_engine::node_adapter::ExecutionContext,
) -> Option<&str> {
    // A run over several sources takes their model only when all name the same.
    ctx.knowledge
        .as_deref()
        .and_then(|scope| scope.model_hint())
        .or_else(|| ctx.knowledge_set.as_deref().and_then(|set| set.model_hint()))
        .filter(|model| !model.is_empty())
}

