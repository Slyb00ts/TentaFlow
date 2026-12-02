// ===== File: flow_engine/node_adapters/tool_exec.rs - ToolExecNodeAdapter
// (node_type "tool_exec", category service). Executes the tool_calls of the
// last assistant message: core.* in Core, addon tools through the
// ToolDispatcher (wasmtime, run on a blocking thread). Results become role=tool
// messages (middle-out truncated); each execution is audited and appended to
// the run log. No tool_calls present → the run is done (harness_done signal,
// end detection à la Codex/Hermes). The loop that re-runs this block is a Flow
// Builder flow (phase 5). (Harness §3.4, §3.5.) =====

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use chrono::Utc;
use serde_json::Value;

use crate::addon::tool_dispatch::{format_results_as_messages, ToolCallResult};
use crate::agents::{
    is_core_tool, AgentPrincipal, AgentRunManager, AgentService, AgentServiceSlot, CallerRun,
    CoreToolName, PermissionDecision, DEFAULT_INTERACTION_TIMEOUT_SECS,
};
use crate::code_studio::tools as code_studio_tools;
use crate::db::repository;
use crate::flow_engine::dispatchers::EmbeddingsRequest;
use crate::flow_engine::dispatchers::ProgressEvent;
use crate::flow_engine::dispatchers::RerankRequest;
use crate::flow_engine::envelope::{ChatRole, FlowEnvelope, FlowValue, LlmToolCall, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::InteractionGate;
use crate::flow_engine::subflow_runner::{SubflowRunner, SubflowRunnerSlot};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::processes::agent_sink as process_sink;
use crate::project_studio::{
    generation as project_generation, ingest as project_ingest, knowledge as project_knowledge,
    summary,
};
use crate::services::knowledge::{KnowledgeHandle, KnowledgeScope, KnowledgeSet};
use crate::services::org::DEFAULT_ORG_ID;

const NODE_TYPE: &str = "tool_exec";
const DEFAULT_MAX_TOOL_CALLS: usize = 16;
const TRUNCATION_MARKER: &str = "\n…[truncated]…\n";
/// Flow variable holding how many tool calls the turn dispatched, summed over
/// the loop's iterations. A downstream graph reads it to tell a turn that did
/// work from a turn that only answered.
pub const TOOL_CALLS_TOTAL_VAR: &str = "tool_calls_total";

/// Meta key: every distinct successful output of the agent's answer tool
/// (`agent_context::ANSWER_TOOL_META`) in this run, untruncated and in order.
pub const ANSWER_TOOL_OUTPUTS_META: &str = "harness_answer_tool_outputs";

/// Meta key: text appended to the final answer after the model wrote it. The
/// streaming executor sends it after the streamed answer, so the reader sees
/// what the stored turn holds.
pub const ANSWER_TAIL_META: &str = "harness_answer_tail";

/// Joins the outputs of several calls of the answer tool, as the knowledge flow
/// tool joins the answers of several sources.
const ANSWER_OUTPUTS_SEPARATOR: &str = "\n\n---\n\n";

/// Settles the answer of a turn the model ended without a tool call.
///
/// An agent with an answer tool returns what that tool said, verbatim, when it
/// called it successfully at least once: a small model retelling a search
/// answer drops amounts and mixes document versions, and the agent above it
/// retells it once more. Without such a call the model's own text stands.
///
/// An answer written from delegated results is checked figure by figure
/// against those results, the other tool results of the conversation and the
/// user's messages; a figure that stands in none of them gets the agent's
/// warning appended. The answer itself stays: an overview written from several
/// results is worth reading even with one figure the reader has to check.
fn settle_final_answer(out: &mut FlowEnvelope) {
    use crate::flow_engine::node_adapters::agent_context::{
        FIGURE_NOTICE_META, RESULTS_DELIVERED_META, TURN_REQUEST_META,
    };
    let outputs: Vec<&str> = out
        .meta
        .get(ANSWER_TOOL_OUTPUTS_META)
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    if !outputs.is_empty() {
        out.payload = FlowValue::Text(outputs.join(ANSWER_OUTPUTS_SEPARATOR));
        return;
    }

    let delivered = out.meta.get(RESULTS_DELIVERED_META).and_then(|v| v.as_bool()) == Some(true);
    let notice = out
        .meta
        .get(FIGURE_NOTICE_META)
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if !delivered || notice.trim().is_empty() {
        return;
    }
    let answer = out.payload.as_text().unwrap_or_default();
    use crate::flow_engine::envelope::{ChatMessageContent, MessagePart};
    let mut sources: Vec<&str> = out
        .context
        .messages
        .iter()
        .filter(|m| matches!(m.role, ChatRole::Tool | ChatRole::User))
        .flat_map(|m| match &m.content {
            ChatMessageContent::Text(text) => vec![text.as_str()],
            ChatMessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
        })
        .collect();
    if let Some(request) = out.meta.get(TURN_REQUEST_META).and_then(|v| v.as_str()) {
        sources.push(request);
    }
    let Some(warning) = crate::project_studio::citations::unconfirmed_notice(answer, notice, &sources)
    else {
        return;
    };
    let tail = format!("\n\n{warning}");
    out.payload = FlowValue::Text(format!("{answer}{tail}"));
    if let Some(last) = out
        .context
        .messages
        .iter_mut()
        .rev()
        .find(|m| matches!(m.role, ChatRole::Assistant))
    {
        if let ChatMessageContent::Text(text) = &mut last.content {
            text.push_str(&tail);
        }
    }
    out.meta.insert(ANSWER_TAIL_META.into(), Value::String(tail));
}

/// Budget for a `core.knowledge_search` result JSON - headroom under the default
/// 16k middle-out truncation, so the model always receives intact JSON (a
/// middle-out cut through JSON would be unparseable).
const SEARCH_RESULT_BUDGET: usize = 15_000;

/// Set once a run read a knowledge source as a whole (digest, summaries,
/// collections):
/// an answer written from an overview is not checked claim by claim.
pub const RAG_OVERVIEW_META: &str = "rag_overview_done";

/// Meta key of the knowledge searches a run has already made.
const SEARCH_QUERIES_META: &str = "knowledge_search_queries";

fn normalized_query(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// How many wordings one `core.knowledge_search` call may carry.
const SEARCH_MAX_QUERIES: usize = 6;

/// The wordings a `core.knowledge_search` call asks for: `queries`, or the
/// single `query` a model writes when it has one thing to look for.
fn requested_search_queries(args: &Value) -> Vec<String> {
    let mut queries: Vec<String> = Vec::new();
    let listed = args.get("queries").and_then(|v| v.as_array());
    for query in listed
        .into_iter()
        .flatten()
        .chain(args.get("query"))
        .filter_map(|v| v.as_str())
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        if !queries.iter().any(|q| normalized_query(q) == normalized_query(query)) {
            queries.push(query.to_string());
        }
    }
    queries.truncate(SEARCH_MAX_QUERIES);
    queries
}

/// What a searched query is remembered under: the wording and the source it
/// was asked in. The same words in another source are another search.
fn search_query_key(args: &Value, query: &str) -> String {
    let source = args
        .get("source")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default();
    format!("{source}\u{1f}{}", normalized_query(query))
}

fn asked_search_queries(envelope: &FlowEnvelope) -> Vec<String> {
    envelope
        .meta
        .get(SEARCH_QUERIES_META)
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|q| q.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Meta key of the numbered source list a RAG answer is settled against; the
/// search flow's blocks and the chat read the same key.
pub const RAG_CITATIONS_META: &str = "rag_citations";

/// How many search hits the reranker reads for each one `core.knowledge_search`
/// returns: the search order alone put the wanted provision outside the first
/// eight often enough that an agent gave up after one call.
const SEARCH_POOL_FACTOR: usize = 4;

/// Longest fragment text `core.knowledge_search` returns whole. A fragment is one
/// provision; the answer usually stands past its first sentences.
const SEARCH_FRAGMENT_CHARS: usize = 6_000;

/// How many first hits of the search order `core.knowledge_search` returns
/// without asking the reranker - the same guard as the reranker block's
/// `keep_top` in the search flow.
const SEARCH_KEEP_TOP: usize = 2;

/// Human-wait budget for a permission grant card (§3.13 B). A grant has no
/// model-supplied timeout (unlike ask_user), so it uses the shared default.
/// Sufit na JEDNO wywolanie narzedzia, gdy narzedzie nie trzyma wlasnego
/// deadline'u (patrz `tool_budget`). Bez tego zawieszone narzedzie addonu
/// zatrzymuje cala ture, a model nie dostaje nawet informacji, ze cos poszlo nie
/// tak.
const DEFAULT_TOOL_TIMEOUT_SECS: usize = 120;

/// Ile niezaleznych wywolan wolno miec w locie naraz. Odczyty sa tanie, ale
/// kazde trzyma bufor wyniku, wiec pula ma sufit.
const DEFAULT_MAX_PARALLEL_TOOL_CALLS: usize = 4;

/// Core tools that only read. They may run alongside the other calls of a turn
/// and are the whole of what a critic of a process step may use.
pub const READ_ONLY_CORE_TOOLS: [CoreToolName; 13] = [
    CoreToolName::FsRead,
    CoreToolName::FsList,
    CoreToolName::FsGlob,
    CoreToolName::FsGrep,
    CoreToolName::GitRead,
    CoreToolName::CodeSearch,
    CoreToolName::WorkspaceInfo,
    CoreToolName::AgentList,
    CoreToolName::KnowledgeSearch,
    CoreToolName::KnowledgeSources,
    CoreToolName::KnowledgeList,
    CoreToolName::KnowledgeFileSummaries,
    CoreToolName::KnowledgeDigest,
];

const DEFAULT_PERMISSION_TIMEOUT: Duration = Duration::from_secs(DEFAULT_INTERACTION_TIMEOUT_SECS);

fn string_array(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Shapes a failed tool call into a recoverable `[TOOL_ERROR]`-style result the
/// model can adapt to (mirrors the service's private helper).
fn error_result(call: &LlmToolCall, error: String) -> ToolCallResult {
    ToolCallResult {
        tool_call_id: call.id.clone(),
        name: call.name.clone(),
        content: serde_json::json!({ "error": error }).to_string(),
        success: false,
    }
}

/// True when a tool that RAN says in its own payload that it failed.
///
/// The addon SDK wraps every answer as `{"ok": true, ...}` / `{"ok": false,
/// "error": "..."}`, and a host function that fails still hands the guest a
/// well-formed response - so the wasm call succeeds while the operation did not.
/// Reading the flag here is what makes that difference visible to the agent loop,
/// the run log, the audit trail and the run timeline; without it a whole research
/// run of nothing but errors reported as sixteen successful tool calls.
///
/// A payload with no `ok` field is NOT a failure: core tools and hand-written
/// addons return bare result objects, and only the SDK helpers add the flag.
fn addon_payload_failed(output: &Value) -> bool {
    output.get("ok").and_then(Value::as_bool) == Some(false)
}

/// Resolves an ask_user `timeout_secs` argument (clamped to a sane ceiling),
/// defaulting to the shared 600 s budget when absent (§3.13 A).
fn resolve_timeout(args: &Value) -> Duration {
    let secs = args
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_INTERACTION_TIMEOUT_SECS)
        // Cap at one hour so a model-chosen timeout cannot park a run for days.
        .min(3600);
    Duration::from_secs(secs)
}

/// Runs one synchronous core builtin (skill_view) and shapes its result. Async
/// core builtins (ask_user, agent_*) never reach here - they route on the async
/// path in `execute`.
fn run_core_sync(service: &AgentService, call: &LlmToolCall) -> ToolCallResult {
    let arguments = match serde_json::from_str::<Value>(&call.arguments) {
        Ok(v) => v,
        Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
    };
    match service.execute_core_tool(&call.name, &arguments) {
        Ok(output) => ToolCallResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content: serde_json::to_string(&output).unwrap_or_default(),
            success: true,
        },
        Err(e) => error_result(call, e.to_string()),
    }
}

/// Audits one permission decision to the `audit_log` chain (§3.13 B - every
/// decision is recorded). Best-effort: an audit write failure must not abort the
/// tool loop.
fn record_permission_decision(
    service: &AgentService,
    user_id: &str,
    tool_name: &str,
    decision: PermissionDecision,
) {
    let addon_id = tool_name.split_once('.').map(|(a, _)| a);
    let details = serde_json::json!({
        "tool": tool_name,
        "decision": decision.as_str(),
    })
    .to_string();
    let _ = repository::log_audit(
        service.db(),
        Some(user_id),
        addon_id,
        "agent.permission_decision",
        Some(tool_name),
        Some(&details),
        None,
        None,
    );
}

/// What a knowledge flow called as a tool is bound to: one source, or several
/// asked at once.
enum KnowledgeBinding {
    One(KnowledgeScope),
    Several(KnowledgeSet),
}

/// One question to the sources named by `sources` (raw handles), as `user_id`.
/// `run` runs the search flow with the binding it is handed; it is called ONCE
/// whatever the number of sources: one search pipeline over the whole set
/// instead of one per source, each of which would run its own embeddings,
/// reranker and answer model.
///
/// Each handle is checked alone, so a refused one is reported beside the
/// answer of the others instead of failing them; a refused handle and a
/// missing one read alike. `Err` carries the text of a call that asked no
/// source at all.
async fn ask_knowledge<F, Fut>(
    org: &str,
    user_id: &str,
    sources: &[String],
    run: F,
) -> std::result::Result<String, String>
where
    F: Fn(KnowledgeBinding) -> Fut,
    Fut: std::future::Future<Output = Result<FlowEnvelope>>,
{
    let mut scopes = Vec::with_capacity(sources.len());
    let mut asked = Vec::with_capacity(sources.len());
    let mut refused = Vec::new();
    for raw in sources {
        let minted = KnowledgeHandle::parse(raw)
            .and_then(|handle| KnowledgeScope::for_project(org, handle.project_id(), user_id));
        match minted {
            Ok(scope) => {
                asked.push(raw.as_str());
                scopes.push(scope);
            }
            Err(e) => refused.push(format!("Source {raw}: not asked - {e}")),
        }
    }
    let answer = match KnowledgeSet::from_scopes(scopes) {
        // Every handle was refused: nothing to run.
        Err(_) => None,
        Ok(set) if set.sources().len() == 1 => {
            Some(ask_one(set.sources()[0].clone(), org, user_id, &run).await)
        }
        Ok(set) => Some(ask_set(set, user_id, &run).await),
    };
    // Plain text: a small model reads an answer far better than the same
    // answer escaped inside JSON.
    let mut blocks: Vec<String> = Vec::with_capacity(refused.len() + 1);
    let answered = match answer {
        Some(Ok(text)) => {
            blocks.push(text);
            true
        }
        Some(Err(e)) => {
            blocks.push(format!("Source {}: not asked - {e}", asked.join(", ")));
            false
        }
        None => false,
    };
    blocks.extend(refused);
    let output = blocks.join(ANSWER_OUTPUTS_SEPARATOR);
    if answered {
        Ok(output)
    } else {
        Err(output)
    }
}

/// One source asked alone, bound and finished the way the source's chat does
/// it: the answer leaves through `finish_answer`.
async fn ask_one<F, Fut>(
    scope: KnowledgeScope,
    org: &str,
    user_id: &str,
    run: &F,
) -> Result<String>
where
    F: Fn(KnowledgeBinding) -> Fut,
    Fut: std::future::Future<Output = Result<FlowEnvelope>>,
{
    let label = scope.label().to_string();
    let project_id = scope.source_id().to_string();
    let answered = run(KnowledgeBinding::One(scope)).await?;
    // Access is read again after the run: it may have been withdrawn while
    // the flow worked.
    project_knowledge::require_member(org, &project_id, user_id)?;
    let settled = crate::project_studio::citations::finish_answer(
        answered.payload.as_text().unwrap_or_default(),
        &answered.meta,
    );
    // The caller gets the answer and the files it came from, not the
    // fragments again: their text is what the answer was written from.
    let mut files: Vec<&str> = Vec::new();
    for citation in cited(&settled) {
        if let Some(path) = citation.get("path").and_then(|v| v.as_str()) {
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }
    let mut answer = format!("Source: {label}\n{}", settled.text.trim());
    if !files.is_empty() {
        answer.push_str(&format!("\nFiles: {}", files.join(", ")));
    }
    Ok(answer)
}

/// Several sources asked in one run of the search flow over the whole set.
async fn ask_set<F, Fut>(set: KnowledgeSet, user_id: &str, run: &F) -> Result<String>
where
    F: Fn(KnowledgeBinding) -> Fut,
    Fut: std::future::Future<Output = Result<FlowEnvelope>>,
{
    let labels = set.labels().join(", ");
    let answered = run(KnowledgeBinding::Several(set.clone())).await?;
    // The answer mixes fragments of every source and cannot be split back,
    // so access withdrawn from any of them while the flow worked fails the
    // whole answer.
    set.recheck(user_id)?;
    let settled = crate::project_studio::citations::finish_answer(
        answered.payload.as_text().unwrap_or_default(),
        &answered.meta,
    );
    // Each file with its project: two projects may hold a file of one name.
    let mut files: Vec<String> = Vec::new();
    for citation in cited(&settled) {
        let Some(path) = citation.get("path").and_then(|v| v.as_str()) else {
            continue;
        };
        let file = match citation
            .get(crate::services::knowledge::PROJECT_NAME_KEY)
            .and_then(|v| v.as_str())
            .filter(|name| !name.is_empty())
        {
            Some(project) => format!("{project}: {path}"),
            None => path.to_string(),
        };
        if !files.contains(&file) {
            files.push(file);
        }
    }
    let mut answer = format!("Sources: {labels}\n{}", settled.text.trim());
    if !files.is_empty() {
        answer.push_str(&format!("\nFiles: {}", files.join(", ")));
    }
    Ok(answer)
}

/// The fragments a settled answer cites.
fn cited(settled: &crate::project_studio::citations::Settled) -> impl Iterator<Item = &Value> {
    settled
        .citations
        .as_ref()
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
}

pub struct ToolExecNodeAdapter {
    service: AgentServiceSlot,
    /// Runs a flow an agent calls as a tool. Empty where no dispatcher wired
    /// one: a flow tool then answers that flows are unavailable.
    flows: SubflowRunnerSlot,
}

impl ToolExecNodeAdapter {
    pub fn new(service: AgentServiceSlot) -> Self {
        Self {
            service,
            flows: Arc::new(parking_lot::RwLock::new(None)),
        }
    }

    pub fn with_flows(mut self, flows: SubflowRunnerSlot) -> Self {
        self.flows = flows;
        self
    }

    /// A flow called as a tool (`agents::flow_tools`). The model supplies the
    /// question and, for a knowledge flow, candidate source handles; which
    /// sources are asked is decided here, after the access check.
    async fn run_flow_tool_call(
        service: &AgentService,
        flows: Option<&Arc<SubflowRunner>>,
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        use crate::agents::flow_tools;
        use crate::flow_engine::types::FlowToolTarget;

        let Some(runner) = flows else {
            return error_result(call, "flows are not available on this node".to_string());
        };
        let args: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        let Some(question) = args
            .get("question")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|q| !q.is_empty())
        else {
            return error_result(call, "missing required argument 'question'".to_string());
        };
        let Some(user_id) = principal.user_id() else {
            return error_result(
                call,
                format!("tool '{}' requires a user identity", call.name),
            );
        };
        let tool = match flow_tools::find(service.db(), &call.name) {
            Ok(Some(tool)) => tool,
            Ok(None) => return error_result(call, format!("flow tool '{}' not found", call.name)),
            Err(e) => return error_result(call, e.to_string()),
        };
        if ctx.subflow_depth >= crate::flow_engine::subflow_runner::MAX_SUBFLOW_DEPTH
            || ctx.subflow_visited.iter().any(|id| id == &tool.flow_id)
        {
            return error_result(
                call,
                format!(
                    "flow tool '{}' cannot be called from inside itself",
                    call.name
                ),
            );
        }
        let output = match tool.tool.target {
            FlowToolTarget::None => {
                let mut asked = FlowEnvelope::empty();
                asked.payload = FlowValue::Text(question.to_string());
                let mut child = ctx.clone();
                child.session_id = None;
                match runner.run(&tool.flow_id, asked, &child, 1, false).await {
                    Ok(answered) => answered.payload.as_text().unwrap_or_default().to_string(),
                    Err(e) => return error_result(call, e.to_string()),
                }
            }
            FlowToolTarget::Knowledge => {
                let org = ctx
                    .org_id
                    .clone()
                    .unwrap_or_else(|| DEFAULT_ORG_ID.to_string());
                // The model's handles first; then the sources Core bound to the
                // run (a chat inside a project, or a question already asked of
                // several); then every source the user may read.
                let mut sources = string_array(&args, "sources");
                if sources.is_empty() {
                    if let Some(scope) = ctx.knowledge.as_deref() {
                        sources.push(scope.handle().to_string());
                    } else if let Some(set) = ctx.knowledge_set.as_deref() {
                        sources.extend(set.sources().iter().map(|s| s.handle().to_string()));
                    }
                }
                if sources.is_empty() {
                    sources = match project_knowledge::readable_projects(&org, user_id) {
                        Ok(projects) => projects
                            .into_iter()
                            .map(|record| KnowledgeHandle::Project(record.project_id).to_string())
                            .collect(),
                        Err(e) => return error_result(call, e.to_string()),
                    };
                }
                if sources.is_empty() {
                    return error_result(call, "the user has no knowledge source to ask".to_string());
                }
                let skipped = sources.len().saturating_sub(flow_tools::MAX_ASKED_SOURCES);
                sources.truncate(flow_tools::MAX_ASKED_SOURCES);
                let flow_id = tool.flow_id.as_str();
                let asked = ask_knowledge(&org, user_id, &sources, |binding| {
                    let mut child = ctx.clone();
                    // The flow answers the question it was handed, not the
                    // caller's chat.
                    child.session_id = None;
                    match binding {
                        KnowledgeBinding::One(scope) => {
                            child.knowledge = Some(Arc::new(scope));
                            child.knowledge_set = None;
                        }
                        KnowledgeBinding::Several(set) => {
                            child.knowledge = None;
                            child.knowledge_set = Some(Arc::new(set));
                        }
                    }
                    let envelope = crate::project_studio::rag_settings::search_envelope(
                        question.to_string(),
                        None,
                    );
                    async move { runner.run(flow_id, envelope, &child, 1, false).await }
                })
                .await;
                let mut output = match asked {
                    Ok(output) => output,
                    Err(output) => return error_result(call, output),
                };
                if skipped > 0 {
                    output.push_str(&format!(
                        "\n\n{skipped} more sources were not asked; name them in sources to ask them."
                    ));
                }
                output
            }
        };
        ToolCallResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content: output,
            success: true,
        }
    }

    /// Pulls the tool_calls off the last assistant message (the turn the model
    /// just produced). Returns an empty slice when the last message has none -
    /// that is the run's "final response, no more tools" signal.
    fn last_assistant_tool_calls(envelope: &FlowEnvelope) -> Vec<LlmToolCall> {
        envelope
            .context
            .messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::Assistant)
            .and_then(|m| m.tool_calls.clone())
            .unwrap_or_default()
    }

    /// Middle-out truncation (Codex/Hermes): keep the head and tail of an
    /// oversized tool result, drop the middle. Smaller than the limit → as-is.
    /// The result never exceeds `max_chars`: when the budget is too small to
    /// fit even the marker, the marker is dropped and the content is hard-cut
    /// to the budget (a pathological config like `max_result_chars: 5`, not the
    /// 16k default - but the invariant must still hold).
    fn truncate_middle_out(content: String, max_chars: usize) -> String {
        let total = content.chars().count();
        if total <= max_chars {
            return content;
        }
        let marker_len = TRUNCATION_MARKER.chars().count();
        if max_chars <= marker_len {
            return content.chars().take(max_chars).collect();
        }
        let keep = max_chars - marker_len;
        let head_len = keep / 2;
        let tail_len = keep - head_len;
        let chars: Vec<char> = content.chars().collect();
        let head: String = chars[..head_len].iter().collect();
        let tail: String = chars[chars.len() - tail_len..].iter().collect();
        format!("{head}{TRUNCATION_MARKER}{tail}")
    }

    /// True for the async sub-agent control builtins, dispatched through the
    /// AgentRunManager rather than the synchronous core path.
    fn is_subagent_control(name: &str) -> bool {
        CoreToolName::from_public_name(name)
            .map(|c| c.is_subagent_control())
            .unwrap_or(false)
    }

    /// True for the Project Studio knowledge builtins - async (the query
    /// embedding goes through `ctx.embeddings`), so they must never fall
    /// through to the synchronous core path.
    fn is_knowledge(name: &str) -> bool {
        CoreToolName::from_public_name(name)
            .map(|c| c.is_knowledge())
            .unwrap_or(false)
    }

    /// True for `core.project_case_save` - the generation sink with its own
    /// arm (it reads the envelope's server-minted binding).
    fn is_case_save(name: &str) -> bool {
        CoreToolName::from_public_name(name)
            .map(|c| c.is_case_save())
            .unwrap_or(false)
    }

    /// True for `core.task_complete` - the sink of a process agent step.
    fn is_process_sink(name: &str) -> bool {
        CoreToolName::from_public_name(name)
            .map(|c| c.is_process_sink())
            .unwrap_or(false)
    }

    /// Runs one `core.task_complete` call. `run_id` is the id of the run the
    /// engine is executing (`ExecutionContext::request_id`), not a meta entry;
    /// meta only names the step the run claims, and the sink accepts the claim
    /// only when the database agrees (see `processes::agent_sink`). A run without
    /// the claim gets a tool error. A rejected report is a `[TOOL_ERROR]` the
    /// model can repair and retry, except a second report, which is final.
    async fn run_task_complete_call(
        service: &Arc<AgentService>,
        run_id: &str,
        nested: bool,
        envelope: &FlowEnvelope,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        let args: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        let db = service.db().clone();
        let run_id = run_id.to_owned();
        let meta = envelope.meta.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let sealed = process_sink::sealed_meta(&db, &run_id, nested, &meta);
            let Some(binding) = process_sink::binding_from_meta(&sealed) else {
                return Err("this run is not a process step \
                     (core.task_complete works only inside a process agent step)"
                    .to_string());
            };
            process_sink::complete_task(
                &db,
                &binding,
                &run_id,
                &args,
                Utc::now().timestamp_millis(),
            )
        })
        .await;
        match outcome {
            Ok(Ok(output)) => ToolCallResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: output.to_string(),
                success: true,
            },
            Ok(Err(message)) => error_result(call, message),
            Err(e) => error_result(call, format!("task completion join failed: {e}")),
        }
    }

    /// True for the Code Studio verbs (§10). Async: every one of them binds its
    /// session from `envelope.meta["code_session"]`, runs the policy enforcement
    /// point (which may park the run on a human) and journals an operation.
    fn is_code_studio(name: &str) -> bool {
        CoreToolName::from_public_name(name)
            .map(|c| c.is_code_studio())
            .unwrap_or(false)
    }

    /// Runs one Code Studio tool call. The workspace and session are NOT
    /// parameters: they come from the server-minted binding in the envelope, so
    /// a model cannot point a write at another person's worktree. A run without
    /// that binding gets a tool error, exactly like a non-generation run calling
    /// `core.project_case_save`.
    async fn run_code_studio_call(
        service: &Arc<AgentService>,
        manager: Option<&AgentRunManager>,
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        run_id: &str,
        parent_run_id: Option<&str>,
        envelope: &FlowEnvelope,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        let arguments: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        let Some(tool) = CoreToolName::from_public_name(&call.name) else {
            return error_result(call, format!("unknown core tool '{}'", call.name));
        };
        let Some(user_id) = principal.user_id().map(|s| s.to_string()) else {
            return error_result(
                call,
                format!("tool '{}' requires a user identity", call.name),
            );
        };
        let Some(binding) = code_studio_tools::binding_from_meta(&envelope.meta) else {
            return error_result(
                call,
                "this run is not bound to a Code Studio session \
                 (the workspace tools work only inside a Code Studio run)"
                    .to_string(),
            );
        };

        let registry = crate::agents::interaction_registry_global();
        let extend = |waited: Duration| ctx.extend_deadline(waited);
        let gate = InteractionGate::new(
            &registry,
            manager,
            ctx.progress.as_ref(),
            &ctx.progress_scope,
            run_id,
            parent_run_id,
            &extend,
        );
        let call_ctx = code_studio_tools::ToolCallCtx {
            main_db: service.db(),
            user_id: &user_id,
            run_id: (!run_id.is_empty()).then_some(run_id),
            tool_call_id: &call.id,
            binding: &binding,
            gate: &gate,
        };
        match code_studio_tools::execute(&call_ctx, tool, &arguments).await {
            Ok(output) => ToolCallResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: serde_json::to_string(&output).unwrap_or_default(),
                success: true,
            },
            Err(e) => error_result(call, e.to_string()),
        }
    }

    /// Runs one `core.project_case_save` call. The binding comes ONLY from
    /// `envelope.meta["ps_generation"]` (minted by GenerationStart at spawn) -
    /// a run without it (any non-generation agent) gets a tool error, so the
    /// model cannot target an arbitrary project. Validation failures are
    /// per-case `[TOOL_ERROR]`s the model repairs and retries.
    async fn run_case_save_call(
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        envelope: &FlowEnvelope,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        let args: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        let Some(user_id) = principal.user_id().map(|s| s.to_string()) else {
            return error_result(
                call,
                format!("tool '{}' requires a user identity", call.name),
            );
        };
        let Some(binding) = project_generation::binding_from_meta(&envelope.meta) else {
            return error_result(
                call,
                "this run is not bound to a test-case generation \
                 (core.project_case_save works only inside GenerationStart runs)"
                    .to_string(),
            );
        };
        let org = ctx
            .org_id
            .clone()
            .unwrap_or_else(|| DEFAULT_ORG_ID.to_string());
        let agent_id = envelope
            .meta
            .get("agent_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let agent_run_id = envelope
            .meta
            .get("agent_run_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        // Blocking SQLite work off the async worker.
        let outcome = tokio::task::spawn_blocking(move || {
            project_generation::save_generated_case(
                &org,
                &user_id,
                &binding,
                &agent_id,
                &agent_run_id,
                &args,
            )
        })
        .await;
        match outcome {
            Ok(Ok(output)) => ToolCallResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: serde_json::to_string(&output).unwrap_or_default(),
                success: true,
            },
            Ok(Err(message)) => error_result(call, message),
            Err(e) => error_result(call, format!("case save join failed: {e}")),
        }
    }

    /// Orders a pool of search hits by the reranking model and keeps `top_k`.
    /// The first `SEARCH_KEEP_TOP` hits of the search order stay in
    /// the result whatever the model scores: it judges prose and can turn down the table
    /// or the bare rate that was asked for. Without a reranker the search
    /// order stands - an agent must still be able to search.
    async fn rerank_hits(
        ctx: &ExecutionContext,
        query: &str,
        pool: Vec<project_knowledge::KnowledgeHit>,
        top_k: usize,
    ) -> Vec<project_knowledge::KnowledgeHit> {
        if pool.len() <= top_k {
            return pool;
        }
        let response = ctx
            .reranker
            .rerank(RerankRequest {
                model: super::reranker::DEFAULT_MODEL_ALIAS.to_string(),
                query: query.to_string(),
                documents: pool.iter().map(|hit| hit.text.clone()).collect(),
                top_n: None,
                user_id: ctx.user_id.clone(),
                user_role: ctx.user_role.clone(),
                flow_depth: ctx.subflow_depth,
                provenance: ctx.provenance(),
            })
            .await;
        let mut order: Vec<usize> = (0..SEARCH_KEEP_TOP.min(pool.len())).collect();
        let mut pool: Vec<Option<project_knowledge::KnowledgeHit>> =
            pool.into_iter().map(Some).collect();
        let reranked = response.is_ok();
        match response {
            Ok(ranked) => {
                // A hit leaves with the reranking model's score, the scale the
                // fragments of a search flow are ordered by.
                for result in &ranked.results {
                    if let Some(Some(hit)) = pool.get_mut(result.index) {
                        hit.score = result.score;
                    }
                }
                order.extend(
                    ranked
                        .results
                        .into_iter()
                        .map(|result| result.index)
                        .filter(|index| *index >= SEARCH_KEEP_TOP && *index < pool.len()),
                );
            }
            Err(error) => {
                tracing::warn!("core.knowledge_search: reranker unavailable, search order kept: {error}");
                order.extend(SEARCH_KEEP_TOP..pool.len());
            }
        }
        order.truncate(top_k);
        let mut hits: Vec<project_knowledge::KnowledgeHit> = order
            .into_iter()
            .filter_map(|index| pool[index].take())
            .collect();
        // The kept search leaders hold a place in the result, not its head:
        // a caller with a small result cap reads only the first fragments.
        if reranked {
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        }
        hits
    }

    /// One `core.knowledge_search` call over `targets` - `(project id, label)`
    /// of the source the call or the conversation names, or of every source
    /// the user may read when neither does. The label marks each hit (empty
    /// for a single named source).
    #[allow(clippy::too_many_arguments)]
    async fn search_sources(
        ctx: &ExecutionContext,
        envelope: &FlowEnvelope,
        call: &LlmToolCall,
        args: &Value,
        org: &str,
        user_id: &str,
        targets: Vec<(String, String)>,
    ) -> ToolCallResult {
        // A small model re-sends the query that just failed it. The
        // same words find the same fragments, so a repeat is dropped,
        // and a call made of repeats alone is refused with the one
        // thing that helps: a reason to change the words.
        let asked = asked_search_queries(envelope);
        let requested = requested_search_queries(args);
        if requested.is_empty() {
            return error_result(call, "missing required argument 'queries'".to_string());
        }
        let queries: Vec<String> = requested
            .into_iter()
            .filter(|query| !asked.contains(&search_query_key(args, query)))
            .collect();
        if queries.is_empty() {
            return error_result(
                call,
                "every one of these queries was already searched in this run and their \
                 fragments are above; search with different words (terms the documents \
                 themselves use, a provision number) or finish"
                    .to_string(),
            );
        }
        let top_k =
            project_knowledge::clamp_top_k(args.get("top_k").and_then(|v| v.as_u64()));
        let source_ids = string_array(args, "source_ids");

        let embed = ctx
            .embeddings
            .embed(EmbeddingsRequest {
                model: project_ingest::EMBEDDINGS_ALIAS.to_string(),
                inputs: queries.clone(),
                dimensions: None,
                encoding_format: None,
                user: None,
                extra: serde_json::Map::new(),
                user_id: Some(user_id.to_string()),
                user_role: ctx.user_role.clone(),
                flow_depth: ctx.subflow_depth,
                // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
                provenance: ctx.provenance(),
            })
            .await;
        // Access is read again after the model call: it may have been
        // withdrawn while the embedding was computed.
        for (project_id, _) in &targets {
            if let Err(error) = project_knowledge::require_member(org, project_id, user_id) {
                return error_result(call, error.to_string());
            }
        }
        let vectors = match embed {
            Ok(response) if response.vectors.len() == queries.len() => response.vectors,
            Ok(_) => return error_result(call, "query embedding empty".to_string()),
            Err(e) => return error_result(call, format!("query embedding: {e}")),
        };
        // The reranking model reads every fragment of every pool, so
        // several wordings share the depth one wording would get.
        let pool_size = (top_k * SEARCH_POOL_FACTOR / queries.len())
            .max(top_k)
            .min(project_knowledge::MAX_TOP_K as usize);
        let mut pools = Vec::with_capacity(queries.len());
        for (query, query_vec) in queries.iter().zip(&vectors) {
            let mut per_project = Vec::with_capacity(targets.len());
            for (project_id, project_name) in &targets {
                match project_knowledge::search(
                    &ctx.vectors,
                    org,
                    project_id,
                    query_vec,
                    Some(query),
                    &source_ids,
                    pool_size,
                ) {
                    Ok(hits) => per_project.push(
                        hits.into_iter()
                            .map(|mut hit| {
                                if !project_name.is_empty() {
                                    hit.project_name = project_name.clone();
                                    hit.project_id = project_id.clone();
                                }
                                hit
                            })
                            .collect(),
                    ),
                    Err(error) => return error_result(call, error.to_string()),
                }
            }
            // Scores of different collections are not one scale, so several
            // sources give their fragments in turns, best of each first. Each
            // keeps the depth a search of it alone would have, up to what the
            // reranking model is asked to read at once.
            let merged = (pool_size * targets.len()).min(project_knowledge::MAX_TOP_K as usize);
            let pool = project_knowledge::interleave_hits(per_project, merged);
            pools.push(pool);
        }
        // Every wording is ranked against its own words, then the
        // lists are taken in turns: the best fragment of each wording
        // comes before the second best of any.
        let ranked = futures::future::join_all(
            queries
                .iter()
                .zip(pools)
                .map(|(query, pool)| Self::rerank_hits(ctx, query, pool, top_k)),
        )
        .await;
        let hits = project_knowledge::interleave_hits(ranked, top_k);
        let output = project_knowledge::hits_to_json_bounded(
            &hits,
            SEARCH_FRAGMENT_CHARS,
            SEARCH_RESULT_BUDGET,
        );
        ToolCallResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content: output.to_string(),
            success: true,
        }
    }

    /// Runs one knowledge tool call. The source is the call's `source` handle,
    /// else the one Core bound to the run (a chat inside a project), and only
    /// a search may go on to every source the user may read. A run bound to
    /// several sources keeps every call inside them: a search without a
    /// `source` covers the whole set, the other calls need one of its sources
    /// named, and their results say which project they read. The principal's
    /// user must be allowed to read the source; a refused source and a missing
    /// one answer identically, so an agent cannot probe which exist. Search
    /// shares the node-adapter pipeline: `rag-embeddings` query embedding + the
    /// source's `passages` namespace, with the result JSON bounded to fit the
    /// tool budget intact.
    async fn run_knowledge_call(
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        envelope: &FlowEnvelope,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        let args: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        let Some(user_id) = principal.user_id() else {
            return error_result(
                call,
                format!("tool '{}' requires a user identity", call.name),
            );
        };
        let org = ctx
            .org_id
            .clone()
            .unwrap_or_else(|| DEFAULT_ORG_ID.to_string());
        let tool = CoreToolName::from_public_name(&call.name);
        if tool == Some(CoreToolName::KnowledgeList) {
            return match project_knowledge::readable_sources_json(&org, user_id) {
                Ok(output) => ToolCallResult {
                    tool_call_id: call.id.clone(),
                    name: call.name.clone(),
                    content: output.to_string(),
                    success: true,
                },
                Err(e) => error_result(call, e.to_string()),
            };
        }
        let named = match args
            .get("source")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            Some(raw) => match KnowledgeHandle::parse(raw) {
                Ok(handle) => Some(handle),
                Err(e) => return error_result(call, e.to_string()),
            },
            None => ctx.knowledge.as_deref().map(|scope| scope.handle()),
        };
        let is_search = tool == Some(CoreToolName::KnowledgeSearch);
        let set = ctx.knowledge_set.as_deref();
        let Some(handle) = named else {
            if let Some(set) = set {
                if !is_search {
                    let named: Vec<String> = set
                        .sources()
                        .iter()
                        .map(|source| format!("{} ({})", source.handle(), source.label()))
                        .collect();
                    return error_result(
                        call,
                        format!(
                            "this run reads several knowledge sources; name one of them in \
                             'source': {}",
                            named.join(", ")
                        ),
                    );
                }
                let targets: Vec<(String, String)> = set
                    .sources()
                    .iter()
                    .map(|source| (source.source_id().to_string(), source.label().to_string()))
                    .collect();
                return Self::search_sources(ctx, envelope, call, &args, &org, user_id, targets)
                    .await;
            }
            if !is_search {
                return error_result(call, "missing required argument 'source'".to_string());
            }
            // A question that names no source is asked of every source the
            // user may read: the model need not guess which one holds it.
            let mut targets: Vec<(String, String)> =
                match project_knowledge::readable_projects(&org, user_id) {
                    Ok(projects) => projects
                        .into_iter()
                        .map(|record| (record.project_id, record.name))
                        .collect(),
                    Err(e) => return error_result(call, e.to_string()),
                };
            targets.truncate(project_knowledge::MAX_SEARCHED_SOURCES);
            return Self::search_sources(ctx, envelope, call, &args, &org, user_id, targets).await;
        };
        // A source outside the run's set is refused like a missing one.
        if set.is_some_and(|set| set.get(&handle).is_none()) {
            return error_result(call, project_knowledge::access_denied().to_string());
        }
        let scope = match KnowledgeScope::for_project(&org, handle.project_id(), user_id) {
            Ok(scope) => scope,
            Err(e) => return error_result(call, e.to_string()),
        };
        // In a run over several sources every fragment names its project, so
        // the context and the footnotes keep the projects apart.
        let in_set = set.is_some();
        if is_search {
            let label = if in_set { scope.label().to_string() } else { String::new() };
            let targets = vec![(scope.source_id().to_string(), label)];
            return Self::search_sources(ctx, envelope, call, &args, &org, user_id, targets).await;
        }

        let outcome = match tool {
            Some(CoreToolName::KnowledgeSources) => {
                scope.catalog().and_then(|catalog| catalog.sources_json())
            }
            Some(CoreToolName::KnowledgeFileSummaries) => {
                let source_ids = string_array(&args, "source_ids");
                let file_ids = string_array(&args, "file_ids");
                scope.catalog().and_then(|catalog| {
                    let (rows, total) = if !file_ids.is_empty() {
                        let rows = catalog.summaries_for(&file_ids)?;
                        let total = rows.len() as u32;
                        (rows, total)
                    } else if args.get("mode").and_then(|v| v.as_str()) == Some("random") {
                        let count = args
                            .get("count")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(5)
                            .clamp(1, 50) as u32;
                        let rows = catalog.random_summaries(&source_ids, count)?;
                        let total = rows.len() as u32;
                        (rows, total)
                    } else {
                        let offset =
                            args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        let limit = args
                            .get("limit")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(20)
                            .clamp(1, 200) as u32;
                        catalog.list_summaries(&source_ids, offset, limit)?
                    };
                    Ok(summary::summaries_to_json_bounded(
                        &rows,
                        total,
                        summary::TOOL_RESULT_BUDGET_CHARS,
                    ))
                })
            }
            Some(CoreToolName::KnowledgeDigest) => {
                let source_ids = string_array(&args, "source_ids");
                let file_ids = string_array(&args, "file_ids");
                let focus = args.get("focus").and_then(|v| v.as_str()).unwrap_or("");
                let budget = args
                    .get("max_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(3000)
                    .clamp(256, summary::SUMMARY_MAX_TOKENS as u64) as u32;
                let selection = scope.catalog().and_then(|catalog| {
                    if !file_ids.is_empty() {
                        let rows = catalog.summaries_for(&file_ids)?;
                        let total = rows.len() as u32;
                        Ok((rows, total))
                    } else if let Some(count) = args.get("random_count").and_then(|v| v.as_u64()) {
                        let rows = catalog.random_summaries(
                            &source_ids,
                            (count as u32).clamp(1, summary::MAX_DIGEST_FILES),
                        )?;
                        let total = rows.len() as u32;
                        Ok((rows, total))
                    } else {
                        catalog.list_summaries(&source_ids, 0, summary::MAX_DIGEST_FILES)
                    }
                });
                match selection {
                    Ok((rows, _)) if rows.is_empty() => Err(anyhow!(
                        "no summaries yet: files are summarised after indexing finishes"
                    )),
                    Ok((rows, total)) => {
                        let model = summary::ContextModel {
                            llm: ctx.llm.clone(),
                            provenance: ctx.provenance(),
                            user_id: Some(user_id.to_string()),
                            user_role: ctx.user_role.clone(),
                            cancel: ctx.cancel_token.clone(),
                            reasoning_effort: scope.database().ok().and_then(|pool| {
                                crate::project_studio::rag_settings::summary_reasoning_effort(&pool)
                            }),
                        };
                        let outcome =
                            summary::digest_rows(&model, rows, total, focus, budget).await;
                        if let Err(error) =
                            project_knowledge::require_member(&org, scope.source_id(), user_id)
                        {
                            return error_result(call, error.to_string());
                        }
                        outcome
                    }
                    Err(e) => Err(e),
                }
            }
            _ => Err(anyhow!("tool '{}' is not a knowledge call", call.name)),
        };
        match outcome {
            Ok(mut output) => {
                // The overview of one project of a set enters the run's source
                // list under that project (`label_overview`), beside the others.
                if in_set {
                    if let Some(fields) = output.as_object_mut() {
                        fields.insert(
                            crate::services::knowledge::PROJECT_ID_KEY.into(),
                            Value::String(scope.source_id().to_string()),
                        );
                        fields.insert(
                            crate::services::knowledge::PROJECT_NAME_KEY.into(),
                            Value::String(scope.label().to_string()),
                        );
                    }
                }
                ToolCallResult {
                    tool_call_id: call.id.clone(),
                    name: call.name.clone(),
                    content: serde_json::to_string(&output).unwrap_or_default(),
                    success: true,
                }
            }
            Err(e) => error_result(call, e.to_string()),
        }
    }

    /// Runs one sub-agent control call (agent_spawn/wait/list/cancel) through the
    /// manager and shapes the outcome into a ToolCallResult. A missing manager
    /// (headless / not wired) or any handler error becomes a recoverable tool
    /// error - never an aborted iteration.
    async fn run_manager_call(
        manager: &AgentRunManager,
        caller: &CallerRun,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        let args: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => {
                return error_result(call, format!("invalid arguments JSON: {e}"));
            }
        };
        let outcome = match CoreToolName::from_public_name(&call.name) {
            Some(CoreToolName::AgentSpawn) => manager.handle_agent_spawn(caller, &args).await,
            Some(CoreToolName::AgentWait) => manager.handle_agent_wait(caller, &args).await,
            Some(CoreToolName::AgentList) => manager.handle_agent_list(caller),
            Some(CoreToolName::AgentCancel) => manager.handle_agent_cancel(caller, &args),
            _ => Err(anyhow!(
                "tool '{}' is not a sub-agent control call",
                call.name
            )),
        };
        match outcome {
            Ok(output) => ToolCallResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: serde_json::to_string(&output).unwrap_or_default(),
                success: true,
            },
            Err(e) => error_result(call, e.to_string()),
        }
    }

    /// Runs one `core.ask_user` call (§3.13 A): raises a question interaction,
    /// parks the run in `waiting_user` (releasing its permit + pausing its
    /// deadline) and awaits the operator's reply with the configured timeout.
    /// The reply enters the model result wrapped in a trusted-user-channel
    /// marker; a timeout yields the no-response sentinel so the model adapts.
    async fn run_ask_user_call(
        manager: Option<&AgentRunManager>,
        ctx: &ExecutionContext,
        run_id: &str,
        parent_run_id: Option<&str>,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        let args: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        let question = args
            .get("question")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let Some(question) = question else {
            return error_result(call, "ask_user: 'question' is required".to_string());
        };
        // At most 4 choices (§3.13 A); the dashboard appends its own "other".
        let choices: Vec<String> = args
            .get("choices")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .take(4)
                    .collect()
            })
            .unwrap_or_default();
        let timeout = resolve_timeout(&args);

        let (answer, waited) = crate::agents::run_ask_user(
            &crate::agents::interaction_registry_global(),
            manager,
            ctx.progress.as_ref(),
            &ctx.progress_scope,
            run_id,
            parent_run_id,
            ctx.user_id.as_deref(),
            question,
            &choices,
            timeout,
        )
        .await;
        // Human think-time must not consume the run's deadline (§3.13).
        ctx.extend_deadline(waited);

        ToolCallResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content: serde_json::json!({
                "question": question,
                "choices_offered": choices,
                "user_response": answer,
            })
            .to_string(),
            success: true,
        }
    }

    /// Runs one non-control tool call: `core.skill_view` (sync DB read) or an
    /// addon tool. Addon tools are permission-gated (§3.13 B): a NotConfigured
    /// deny raises a grant card and waits for the operator's decision; AllowOnce
    /// /AllowForRun dispatch pre-authorized, Always persists the grant, Deny /
    /// timeout becomes a `[TOOL_ERROR] permission denied` result. An explicit
    /// (configured) deny is final - it never prompts.
    async fn run_tool_call(
        service: &Arc<AgentService>,
        manager: Option<&AgentRunManager>,
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        run_id: &str,
        parent_run_id: Option<&str>,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        // Core builtins (skill_view) run synchronously on a blocking thread.
        if is_core_tool(&call.name) {
            let service = service.clone();
            let call_for_blocking = call.clone();
            return tokio::task::spawn_blocking(move || {
                run_core_sync(&service, &call_for_blocking)
            })
            .await
            .unwrap_or_else(|e| {
                error_result(call, format!("core tool dispatch join failed: {e}"))
            });
        }

        // Addon tools need a user principal.
        let Some(user_id) = principal.user_id().map(|s| s.to_string()) else {
            return error_result(
                call,
                format!("tool '{}' requires a user principal", call.name),
            );
        };
        let arguments: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };

        let registry = crate::agents::interaction_registry_global();
        // A grant earned earlier in this run skips the prompt (§3.13 B).
        let run_granted = !run_id.is_empty() && registry.run_grant_holds(run_id, &call.name);

        let mut preauthorized = run_granted;
        if !run_granted {
            use crate::addon::permissions::PermissionResult;
            match service.permission_for_tool(&call.name, &user_id) {
                // Already granted (explicit grant / default / admin bypass):
                // dispatch through the normal checked path.
                PermissionResult::Granted => {}
                // Explicitly denied - final, never prompts.
                PermissionResult::Denied => {
                    return error_result(
                        call,
                        format!("[TOOL_ERROR] permission denied for '{}'", call.name),
                    );
                }
                // NotConfigured → raise a grant card and wait for a decision.
                PermissionResult::NotConfigured => {
                    let addon_id = call
                        .name
                        .split_once('.')
                        .map(|(a, _)| a)
                        .unwrap_or(&call.name);
                    let (decision, waited) = crate::agents::run_permission_request(
                        &registry,
                        manager,
                        ctx.progress.as_ref(),
                        &ctx.progress_scope,
                        run_id,
                        parent_run_id,
                        Some(user_id.as_str()),
                        addon_id,
                        &call.name,
                        "llm",
                        DEFAULT_PERMISSION_TIMEOUT,
                    )
                    .await;
                    ctx.extend_deadline(waited);
                    record_permission_decision(service, &user_id, &call.name, decision);

                    use crate::agents::PermissionDecision;
                    match decision {
                        PermissionDecision::Deny => {
                            return error_result(
                                call,
                                format!("[TOOL_ERROR] permission denied for '{}'", call.name),
                            );
                        }
                        PermissionDecision::AllowOnce => preauthorized = true,
                        PermissionDecision::AllowForRun => {
                            if !run_id.is_empty() {
                                registry.grant_for_run(run_id, &call.name);
                            }
                            preauthorized = true;
                        }
                        PermissionDecision::Always => {
                            // Persist a principal-scoped grant; the refreshed
                            // checker lets the normal path through (not pre-auth).
                            if let Err(e) = service.persist_tool_grant(
                                &call.name,
                                &user_id,
                                false,
                                Some(&user_id),
                            ) {
                                return error_result(call, format!("failed to persist grant: {e}"));
                            }
                        }
                    }
                }
            }
        }

        // Dispatch on a blocking thread (wasmtime, §2.12). Pre-authorized retries
        // (AllowOnce / AllowForRun) skip the in-line permission re-check.
        let service = service.clone();
        let name = call.name.clone();
        let call_for_err = call.clone();
        // The run this tool call belongs to, so the model calls the tool makes
        // are recorded as steps of it (and not at all for a bus run), and the
        // organisation the run acts in.
        let parent = crate::flow_engine::dispatchers::ParentRun::new(
            ctx.origin,
            ctx.progress.clone(),
            ctx.progress_scope.clone(),
        );
        let expected_org = ctx.org_id.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            service.dispatch_addon_tool_in_run(
                &name,
                arguments,
                &user_id,
                preauthorized,
                parent,
                expected_org.as_deref(),
            )
        })
        .await;
        match outcome {
            // A wasm tool that ran to completion still reports its own outcome in
            // the payload: the addon SDK envelope carries `ok: false` plus an
            // `error` when the call failed. Without reading it a failed research
            // call reached the model, the run log and the timeline as a success,
            // and the agent loop had no reason to stop retrying.
            Ok(Ok(output)) => ToolCallResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: serde_json::to_string(&output).unwrap_or_default(),
                success: !addon_payload_failed(&output),
            },
            Ok(Err(e)) => error_result(call, e.to_string()),
            Err(e) => error_result(&call_for_err, format!("tool dispatch join failed: {e}")),
        }
    }

    /// Records every executed call against the run's AI event (§3.10). Core
    /// tools have no owning addon; addon tools carry their addon id. Best-effort
    /// - failures are swallowed inside the service.
    fn audit_results(
        service: &AgentService,
        run_id: &str,
        calls: &[LlmToolCall],
        results: &[ToolCallResult],
        started_at: chrono::DateTime<chrono::Utc>,
    ) {
        for (call, result) in calls.iter().zip(results.iter()) {
            let addon_id = if is_core_tool(&result.name) {
                None
            } else {
                result.name.split_once('.').map(|(a, _)| a)
            };
            let error_message = if result.success {
                None
            } else {
                Some(result.content.as_str())
            };
            service.record_tool_execution(
                run_id,
                &crate::compliance::ai_gateway::ToolExecution {
                    tool_call_id: &result.tool_call_id,
                    addon_id,
                    tool_name: &result.name,
                    arguments: &call.arguments,
                    output: &result.content,
                    success: result.success,
                    error_message,
                    started_at,
                },
            );
        }
    }

    /// Czy wywolanie tego narzedzia wolno puscic obok innych.
    ///
    /// Lista jest ALLOWLISTA, nie denylista, i to jest celowe: narzedzie nieznane
    /// tej funkcji - w tym KAZDE narzedzie addonu - laduje w trybie wylacznym.
    /// Pomylka w te strone kosztuje czas; w druga kosztowalaby splatane zapisy
    /// albo dwa rownolegle pytania do czlowieka.
    /// Whether `name` may run alongside the other calls of the same turn.
    ///
    /// Core read-only tools are listed here. An addon tool qualifies only when
    /// its manifest declares `read_only` - the harness cannot infer it, and
    /// guessing wrong means running a mutating tool concurrently with itself.
    /// Addon instances already come from a bounded pool, so concurrency is safe
    /// for the runtime; what needed declaring is the tool's own semantics.
    ///
    /// Without this an agent that emits five searches in one turn ran them
    /// strictly one after another, because every addon tool fell through to the
    /// sequential path.
    fn is_parallel_safe(name: &str, addon_tools: &[crate::addon::ToolDefinition]) -> bool {
        if CoreToolName::from_public_name(name)
            .is_some_and(|tool| READ_ONLY_CORE_TOOLS.contains(&tool))
        {
            return true;
        }
        crate::addon::tool_dispatch::resolve_tool(addon_tools, name)
            .map(|t| t.read_only)
            .unwrap_or(false)
    }

    /// Wykonuje JEDNO wywolanie narzedzia. Wydzielone z petli, zeby ta sama
    /// sciezka obslugiwala wykonanie pojedyncze i rownolegla grupe.
    #[allow(clippy::too_many_arguments)]
    async fn dispatch_one(
        service: &Arc<AgentService>,
        flows: Option<&Arc<SubflowRunner>>,
        manager: Option<&AgentRunManager>,
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        caller: &CallerRun,
        run_id: &str,
        parent_run_id: Option<&str>,
        envelope: &FlowEnvelope,
        tools_json: &str,
        default_budget: Duration,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        if ctx.progress.wants_io() {
            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::ToolIo {
                    call_id: call.id.clone(),
                    arguments: Some(crate::events::step_io::limit_side(call.arguments.clone())),
                    result: None,
                },
            );
        }
        ctx.progress.emit(
            &ctx.progress_scope,
            ProgressEvent::ToolCallStarted {
                call_id: call.id.clone(),
                name: call.name.clone(),
            },
        );

        let inner = Self::dispatch_inner(
            service,
            flows,
            manager,
            ctx,
            principal,
            caller,
            run_id,
            parent_run_id,
            envelope,
            tools_json,
            call,
        );
        let result = match Self::tool_budget(&call.name, default_budget) {
            None => inner.await,
            Some(budget) => match tokio::time::timeout(budget, inner).await {
                Ok(result) => result,
                // Blad ustrukturyzowany, a nie awaria flow: model widzi, ze
                // narzedzie nie zdazylo, i moze sprobowac inaczej. Przerwanie
                // dziala przez DROP futures - zadanie `spawn_blocking`, ktore juz
                // ruszylo, dobiegnie konca w tle, tylko jego wynik zostanie
                // porzucony. To granica tego mechanizmu i powod, dla ktorego
                // `core.exec` ma wlasny, twardszy limit w sandboxie.
                Err(_) => error_result(
                    call,
                    format!(
                        "tool '{}' exceeded its {} s budget",
                        call.name,
                        budget.as_secs()
                    ),
                ),
            },
        };

        if ctx.progress.wants_io() {
            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::ToolIo {
                    call_id: call.id.clone(),
                    arguments: None,
                    result: Some(crate::events::step_io::limit_side(result.content.clone())),
                },
            );
        }
        ctx.progress.emit(
            &ctx.progress_scope,
            ProgressEvent::ToolCallFinished {
                call_id: call.id.clone(),
                name: call.name.clone(),
                status: if result.success { "ok" } else { "error" }.to_string(),
            },
        );
        result
    }

    /// Ile czasu ma to narzedzie. `None` = narzedzie SAMO trzyma swoj deadline i
    /// nadlozenie drugiego tylko by go skrocilo:
    ///
    ///  * `ask_user` czeka na czlowieka i ma wlasny `timeout_secs`,
    ///  * `agent_wait` czeka na dzieci, ktore moga pracowac dowolnie dlugo,
    ///  * `exec` ma limit wybierany przez model z sufitem ORAZ idle-timeout
    ///    liczony od aktywnosci - kompilacja godzine milczaca przez minute jest
    ///    poprawna, a budzet scienny by ja zabil.
    fn tool_budget(name: &str, default_budget: Duration) -> Option<Duration> {
        // A flow is a whole run of its own - search rounds and several model
        // calls - and carries the deadline of the run that called it.
        if crate::agents::flow_tools::is_flow_tool(name) {
            return None;
        }
        match CoreToolName::from_public_name(name) {
            Some(CoreToolName::AskUser)
            | Some(CoreToolName::AgentWait)
            | Some(CoreToolName::AgentSpawn)
            | Some(CoreToolName::Exec) => None,
            _ => Some(default_budget),
        }
    }

    /// Rozdzielacz wywolan. Bez pomiaru czasu i bez zdarzen postepu - te trzyma
    /// `dispatch_one`, zeby przekroczony budzet tez zamykal pare start/koniec.
    #[allow(clippy::too_many_arguments)]
    async fn dispatch_inner(
        service: &Arc<AgentService>,
        flows: Option<&Arc<SubflowRunner>>,
        manager: Option<&AgentRunManager>,
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        caller: &CallerRun,
        run_id: &str,
        parent_run_id: Option<&str>,
        envelope: &FlowEnvelope,
        tools_json: &str,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        let meta = process_sink::sealed_meta(
            service.db(),
            &ctx.request_id,
            ctx.nested_agent,
            &envelope.meta,
        );
        let withheld = envelope
            .meta
            .get(super::agent_context::WITHHELD_TOOLS_META)
            .and_then(|tools| tools.get(&call.name))
            .and_then(|note| note.as_str());
        if !service.tool_allowed_in_run(&tools_json, &meta, &call.name) {
            error_result(call, format!("tool '{}' not in agent allowlist", call.name))
        } else if let Some(note) = withheld {
            error_result(
                call,
                format!("tool '{}' is not available in this turn: {note}", call.name),
            )
        } else if Self::is_process_sink(&call.name) {
            Self::run_task_complete_call(service, &ctx.request_id, ctx.nested_agent, envelope, call)
                .await
        } else if CoreToolName::from_public_name(&call.name)
            .map(|c| c.is_ask_user())
            .unwrap_or(false)
        {
            Self::run_ask_user_call(
                manager.as_deref(),
                ctx,
                &run_id,
                parent_run_id.as_deref(),
                call,
            )
            .await
        } else if Self::is_subagent_control(&call.name) {
            match (&manager, run_id.is_empty()) {
                (Some(mgr), false) => Self::run_manager_call(mgr, &caller, call).await,
                (Some(_), true) => error_result(
                    call,
                    "sub-agent control requires a managed run context".to_string(),
                ),
                (None, _) => error_result(
                    call,
                    "sub-agent control is not available on this node".to_string(),
                ),
            }
        } else if crate::agents::flow_tools::is_flow_tool(&call.name) {
            Self::run_flow_tool_call(service, flows, ctx, principal, call).await
        } else if Self::is_knowledge(&call.name) {
            Self::run_knowledge_call(ctx, principal, envelope, call).await
        } else if Self::is_case_save(&call.name) {
            Self::run_case_save_call(ctx, &principal, envelope, call).await
        } else if Self::is_code_studio(&call.name) {
            Self::run_code_studio_call(
                &service,
                manager.as_deref(),
                ctx,
                &principal,
                &run_id,
                parent_run_id.as_deref(),
                envelope,
                call,
            )
            .await
        } else {
            Self::run_tool_call(
                &service,
                manager.as_deref(),
                ctx,
                &principal,
                &run_id,
                parent_run_id.as_deref(),
                call,
            )
            .await
        }
    }
}

#[async_trait]
impl NodeAdapter for ToolExecNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        // `full` is the blocking output (one envelope per iteration / final
        // turn). `stream` marks this node as an inline loop region's exit-side
        // stream producer: when a region's exit wires its `stream` port, the
        // executor drives the region's streaming runner (the real tokens come
        // from the region's `llm` member), forwarding live deltas through here.
        // tool_exec itself never produces tokens - the port exists so a region
        // exit can be wired as the producer (R3/R7) without a synthetic node.
        vec![
            PortSpec::new("full", FlowDataType::Any),
            PortSpec::new("stream", FlowDataType::Text),
        ]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("tool_exec: missing input edge"))?;
        let envelope = &input.envelope;

        let service = self
            .service
            .read()
            .clone()
            .ok_or_else(|| anyhow!("tool_exec: AgentService slot not wired"))?;

        let max_tool_calls =
            super::setting_usize(node, "max_tool_calls_per_iteration", DEFAULT_MAX_TOOL_CALLS, 1, usize::MAX);

        let mut out: FlowEnvelope = (**envelope).clone();
        let mut calls = Self::last_assistant_tool_calls(envelope);

        // End detection: an assistant turn without tool calls is the final
        // response - signal the loop to stop (§1.1, §3.4).
        if calls.is_empty() {
            // The counter must EXIST after the loop even when the turn called
            // nothing: a graph downstream asks "did this turn do any work?", and
            // an absent variable makes that question a hard evaluation error
            // instead of the answer "no".
            if !out.variables.contains_key(TOOL_CALLS_TOTAL_VAR) {
                out.variables.insert(
                    TOOL_CALLS_TOTAL_VAR.to_string(),
                    FlowValue::Json(serde_json::json!(0)),
                );
            }
            out.meta
                .insert("harness_done".into(), serde_json::json!(true));
            out.meta.insert(
                "harness_exit_reason".into(),
                serde_json::json!("final_response"),
            );
            settle_final_answer(&mut out);
            return Ok(out);
        }

        // Cap calls per iteration: a runaway model cannot fan out unbounded tool
        // work in one turn. Excess calls are dropped before dispatch.
        if calls.len() > max_tool_calls {
            calls.truncate(max_tool_calls);
        }

        // How much the turn DID, accumulated across the loop's iterations. A
        // graph downstream of the tool loop has no other way to tell "the agent
        // answered a question" from "the agent changed the repository", and the
        // difference decides whether an expensive review pipeline is worth
        // running at all. Counted before dispatch, because a call that failed
        // is still work the turn attempted.
        let executed_before = out
            .variables
            .get(TOOL_CALLS_TOTAL_VAR)
            .and_then(|v| match v {
                FlowValue::Json(json) => json.as_i64(),
                _ => None,
            })
            .unwrap_or(0);
        out.variables.insert(
            TOOL_CALLS_TOTAL_VAR.to_string(),
            FlowValue::Json(serde_json::json!(executed_before + calls.len() as i64)),
        );

        // The effective tool surface is the agent's allowlist (§3.3); reload it
        // from the agent the harness pinned in meta. No agent id = no allowlist
        // (every call is rejected as out-of-surface - a misconfigured flow).
        let agent_id = envelope.meta.get("agent_id").and_then(|v| v.as_str());
        let tools_json = service.agent_tools_json(agent_id);

        // §2.5 - the run inherits the flow context's provenance verbatim; nothing
        // here derives an actor from `user_id`.
        let principal = AgentPrincipal::new(
            ctx.user_id.clone(),
            ctx.org_id.clone(),
            ctx.origin,
            ctx.actor(),
        )
        .with_correlation_id(ctx.correlation_id.clone());
        let started_at = Utc::now();

        // The calling run, as the engine knows it: for a process step the id the
        // run executes under, never the one a node wrote into the meta.
        let caller = CallerRun::from_envelope(service.db(), ctx, envelope, principal.clone());
        let run_id = caller.run_id.clone();

        // Dispatch every call in order. Each goes to exactly one path:
        //   - core.ask_user → async question interaction (§3.13 A),
        //   - sub-agent control → async AgentRunManager (§3.6),
        //   - addon tool → permission-gated dispatch, which may raise an async
        //     grant card on a NotConfigured deny (§3.13 B),
        //   - other core.* (skill_view) → synchronous DB read.
        // Order is preserved so results line up with the assistant turn for the
        // audit. wasmtime dispatch is offloaded per call to a blocking thread.
        let manager = crate::agents::agent_run_manager_global();
        let flows = self.flows.read().clone();
        let mut results: Vec<ToolCallResult> = Vec::with_capacity(calls.len());

        // Parent chain for bubbling a child's question to the same principal
        // (§3.13 A): the dashboard sees the parent_run_id so the ask is visibly
        // attributed up the spawn tree.
        let parent_run_id = if run_id.is_empty() {
            None
        } else {
            repository::get_agent_run(service.db(), &run_id)
                .ok()
                .flatten()
                .and_then(|r| r.parent_run_id)
        };

        // Wywolania niezalezne jada ROWNOLEGLE, reszta pojedynczo. Podzial nie
        // jest optymalizacja "na wszelki wypadek": narzedzia mutujace maja
        // preconditiony CAS i skutki uboczne, dla ktorych kolejnosc modelu JEST
        // znaczeniem, a `ask_user` i sterowanie sub-agentami musza widziec stan
        // ustalony. Rownolegle puszczamy wylacznie odczyty.
        //
        // Wyniki i tak wracaja w kolejnosci modelu - `join_all` zachowuje
        // kolejnosc wejscia - wiec audyt i wiadomosci role=tool ustawiaja sie
        // dokladnie tak, jak przy wykonaniu sekwencyjnym.
        // Read once per turn: the grouping below asks about every call, and the
        // catalog is a clone of the whole registry.
        let addon_tools = service.addon_tool_catalog();
        let max_parallel = super::setting_usize(node, "max_parallel_tool_calls", DEFAULT_MAX_PARALLEL_TOOL_CALLS, 1, usize::MAX)
        .max(1);
        let tool_budget = Duration::from_secs(
            super::setting_usize(node, "tool_timeout_secs", DEFAULT_TOOL_TIMEOUT_SECS, 1, usize::MAX).max(1) as u64,
        );
        let mut idx = 0usize;
        while idx < calls.len() {
            // Anulowanie sprawdzane PRZED kazda grupa. Executor zauwaza je dopiero
            // po UKONCZENIU wezla, wiec bez tego zatrzymany przebieg dokanczalby
            // cala partie wywolan - a sa wsrod nich zapisy, commity i `exec`.
            // Zatrzymanie zbiegłego agenta ma go zatrzymac, a nie poprosic.
            //
            // Pominietym wywolaniom dopisujemy wynik, zamiast urywac liste: audyt
            // i wiadomosci `role=tool` paruja sie z tura asystenta po indeksie, a
            // brakujacy wynik zostawilby wywolanie bez odpowiedzi.
            if ctx.cancel_token.is_cancelled() {
                for call in &calls[idx..] {
                    results.push(error_result(
                        call,
                        "run cancelled before this tool call started".to_string(),
                    ));
                }
                break;
            }
            let group_len = if Self::is_parallel_safe(&calls[idx].name, &addon_tools) {
                calls[idx..]
                    .iter()
                    .take(max_parallel)
                    .take_while(|c| Self::is_parallel_safe(&c.name, &addon_tools))
                    .count()
            } else {
                1
            };
            let group = &calls[idx..idx + group_len];

            if group_len == 1 {
                results.push(
                    Self::dispatch_one(
                        &service,
                        flows.as_ref(),
                        manager.as_deref(),
                        ctx,
                        &principal,
                        &caller,
                        &run_id,
                        parent_run_id.as_deref(),
                        envelope,
                        &tools_json,
                        tool_budget,
                        &group[0],
                    )
                    .await,
                );
            } else {
                let futures_iter = group.iter().map(|call| {
                    Self::dispatch_one(
                        &service,
                        flows.as_ref(),
                        manager.as_deref(),
                        ctx,
                        &principal,
                        &caller,
                        &run_id,
                        parent_run_id.as_deref(),
                        envelope,
                        &tools_json,
                        tool_budget,
                        call,
                    )
                });
                results.extend(futures::future::join_all(futures_iter).await);
            }
            idx += group_len;
        }

        // Audit + run log against the run's AI event before truncation (the
        // audit keeps the full output; only the model-facing message is cut).
        if !run_id.is_empty() {
            let run_id = run_id.as_str();
            Self::audit_results(&service, run_id, &calls, &results, started_at);
            let step = serde_json::json!({
                "kind": "tool_exec",
                "calls": results
                    .iter()
                    .map(|r| serde_json::json!({
                        "name": r.name,
                        "success": r.success,
                    }))
                    .collect::<Vec<_>>(),
                "at": Utc::now().to_rfc3339(),
            });
            let _ = repository::append_agent_run_log(service.db(), run_id, &step.to_string());
        }

        // Fragments a search returned join the run's one numbered source list,
        // after the parallel calls are back in the model's order.
        let mut citations = out
            .meta
            .get(RAG_CITATIONS_META)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let known = citations.len();
        // A block that sets no cap sizes results to the model: all results of
        // one turn share half of its context window, and a single one takes at
        // most a quarter, so the turn still fits beside what came before it.
        let max_result_chars = match node
            .config
            .get("max_result_chars")
            .and_then(|v| v.as_u64())
            .filter(|n| *n > 0)
        {
            Some(n) => n as usize,
            None => {
                let window_chars = super::context_window_tokens(envelope, ctx).await
                    * super::CONTEXT_CHARS_PER_TOKEN;
                (window_chars / 2 / results.len().max(1)).min(window_chars / 4)
            }
        };

        let mut results = results;
        for result in results.iter_mut().filter(|r| {
            r.success && CoreToolName::from_public_name(&r.name) == Some(CoreToolName::KnowledgeSearch)
        }) {
            if let Ok(mut parsed) = serde_json::from_str::<Value>(&result.content) {
                project_knowledge::label_hits(&mut parsed, &mut citations);
                // A block with a smaller cap than the search budget gets fewer
                // whole fragments: a result cut in the middle is not JSON, and
                // the fragments it loses stay in the run's source list.
                let mut content = parsed.to_string();
                while content.chars().count() > max_result_chars {
                    match parsed.get_mut("hits").and_then(|h| h.as_array_mut()) {
                        Some(hits) if hits.len() > 1 => hits.pop(),
                        _ => break,
                    };
                    content = parsed.to_string();
                }
                result.content = content;
            }
        }
        let mut overview = false;
        for result in results.iter().filter(|r| {
            r.success
                && matches!(
                    CoreToolName::from_public_name(&r.name),
                    Some(
                        CoreToolName::KnowledgeDigest
                            | CoreToolName::KnowledgeFileSummaries
                            | CoreToolName::KnowledgeSources
                    )
                )
        }) {
            if let Ok(parsed) = serde_json::from_str::<Value>(&result.content) {
                overview |= project_knowledge::label_overview(&parsed, &mut citations);
            }
        }
        if citations.len() > known || overview {
            out.meta
                .insert(RAG_CITATIONS_META.into(), Value::Array(citations));
        }
        if overview {
            out.meta.insert(RAG_OVERVIEW_META.into(), Value::Bool(true));
        }
        let mut asked = asked_search_queries(&out);
        let asked_before = asked.len();
        // Only a search that ran: a call refused before it searched (a project
        // name in place of an id) left no fragments, and counting its words as
        // asked would refuse the corrected call that repeats them.
        for call in calls.iter().filter(|call| {
            CoreToolName::from_public_name(&call.name) == Some(CoreToolName::KnowledgeSearch)
                && results
                    .iter()
                    .any(|result| result.tool_call_id == call.id && result.success)
        }) {
            let Ok(args) = serde_json::from_str::<Value>(&call.arguments) else {
                continue;
            };
            for query in requested_search_queries(&args) {
                let query = search_query_key(&args, &query);
                if !asked.contains(&query) {
                    asked.push(query);
                }
            }
        }
        if asked.len() > asked_before {
            out.meta
                .insert(SEARCH_QUERIES_META.into(), serde_json::json!(asked));
        }

        // The answer tool's output is kept whole, before the model-facing copy
        // is cut: it is what the run returns.
        if let Some(tool) = out
            .meta
            .get(crate::flow_engine::node_adapters::agent_context::ANSWER_TOOL_META)
            .and_then(|v| v.as_str())
            .map(str::to_string)
        {
            let mut outputs = out
                .meta
                .get(ANSWER_TOOL_OUTPUTS_META)
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let before = outputs.len();
            for result in results.iter().filter(|r| r.success && r.name == tool) {
                let output = Value::String(result.content.clone());
                if !result.content.trim().is_empty() && !outputs.contains(&output) {
                    outputs.push(output);
                }
            }
            if outputs.len() > before {
                out.meta
                    .insert(ANSWER_TOOL_OUTPUTS_META.into(), Value::Array(outputs));
            }
        }

        // Truncate each result middle-out, then append as role=tool messages
        // after the assistant turn that requested them.
        let truncated: Vec<ToolCallResult> = results
            .into_iter()
            .map(|mut r| {
                r.content = Self::truncate_middle_out(r.content, max_result_chars);
                r
            })
            .collect();
        out.context
            .messages
            .extend(format_results_as_messages(&truncated));

        Ok(out)
    }
}

#[cfg(test)]
mod payload_tests {
    use super::addon_payload_failed;
    use serde_json::json;

    /// The SDK failure envelope must mark the call failed - otherwise a whole
    /// research run of errors reports as successful tool calls.
    #[test]
    fn ok_false_is_a_failure() {
        assert!(addon_payload_failed(&json!({"ok": false, "error": "http status 404"})));
    }

    #[test]
    fn ok_true_is_a_success() {
        assert!(!addon_payload_failed(&json!({"ok": true, "results": []})));
    }

    /// Core tools and hand-written addons return bare objects with no flag;
    /// treating those as failures would break every one of them.
    #[test]
    fn missing_flag_is_not_a_failure() {
        assert!(!addon_payload_failed(&json!({"results": [1, 2]})));
        assert!(!addon_payload_failed(&json!("plain string")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AgentService;
    use crate::db::migrations;
    use crate::db::models::{AgentParams, SkillParams};
    use crate::db::DbPool;
    use crate::flow_engine::envelope::{ChatMessage, ChatMessageContent};
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use serde_json::json;
    use std::sync::Arc;

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("memory db");
        migrations::run(&conn).expect("migrations");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn service(pool: DbPool) -> AgentServiceSlot {
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
        let addon_manager =
            Arc::new(crate::addon::AddonManager::new(pool.clone(), cipher).expect("addon manager"));
        let svc = Arc::new(AgentService::new(pool, addon_manager));
        Arc::new(parking_lot::RwLock::new(Some(svc)))
    }

    fn seed_skill(pool: &DbPool, id: &str, name: &str) {
        repository::upsert_skill(
            pool,
            &SkillParams {
                id,
                name,
                display_name: None,
                description: "desc",
                content: "# Skill\nthe full instructions",
                tags_json: "[]",
                category: None,
                source: "user",
                source_ref: None,
                status: "active",
                created_by: None,
                actor_user_id: None,
            },
        )
        .expect("seed skill");
    }

    fn seed_agent(pool: &DbPool, id: &str, tools: &str) {
        repository::upsert_agent(
            pool,
            &AgentParams {
                runtime_json: crate::agents::LLM_RUNTIME_JSON,
                id,
                name: "a",
                display_name: None,
                description: "d",
                system_prompt: None,
                model: None,
                tools_json: tools,
                skills_json: "{}",
                params_json: "{}",
                max_iterations: 5,
                timeout_secs: 600,
                max_subagents: 0,
                max_spawn_depth: 1,
                flow_id: None,
                routable: true,
                is_enabled: true,
                on_child_complete: "notify",
                allowed_agents_json: None,
                actor_user_id: None,
            },
        )
        .expect("seed agent");
    }

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "te1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    fn input(env: FlowEnvelope) -> NodeInput {
        NodeInput {
            from_node_id: "llm".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        }
    }

    fn assistant_with_calls(calls: Vec<LlmToolCall>) -> ChatMessage {
        let mut m = ChatMessage::assistant("");
        m.tool_calls = Some(calls);
        m
    }

    /// Zatrzymany przebieg NIE dokancza partii wywolan. Executor zauwaza
    /// anulowanie dopiero po ukonczeniu wezla, wiec bez tej bramki zatrzymanie
    /// zbieglego agenta pozwalaloby mu jeszcze zapisac pliki i zrobic commit.
    ///
    /// Pominiete wywolania dostaja WYNIK, a nie znikaja: audyt i wiadomosci
    /// `role=tool` paruja sie z tura asystenta po indeksie.
    #[tokio::test]
    async fn cancelled_run_skips_remaining_tool_calls_but_still_answers_them() {
        let slot = service(db());
        let mut env = FlowEnvelope::empty();
        env.context.messages.push(assistant_with_calls(vec![
            LlmToolCall {
                id: "c1".into(),
                name: "core.fs_write".into(),
                arguments: "{}".into(),
            },
            LlmToolCall {
                id: "c2".into(),
                name: "core.fs_write".into(),
                arguments: "{}".into(),
            },
        ]));

        let ctx = stub_ctx();
        ctx.cancel_token.cancel();

        let out = ToolExecNodeAdapter::new(slot)
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .expect("wezel konczy sie normalnie, anulowanie nie jest bledem tutaj");

        // Kazde wywolanie ma odpowiedz - zadne nie zostalo bez pary.
        let tool_msgs = out
            .context
            .messages
            .iter()
            .filter(|m| matches!(m.role, ChatRole::Tool))
            .count();
        assert_eq!(tool_msgs, 2, "oba wywolania musza dostac wynik");
    }

    #[tokio::test]
    async fn no_tool_calls_sets_harness_done() {
        let slot = service(db());
        let mut env = FlowEnvelope::empty();
        env.context
            .messages
            .push(ChatMessage::assistant("final answer"));
        let ctx = stub_ctx();

        let out = ToolExecNodeAdapter::new(slot)
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .expect("execute");

        assert_eq!(
            out.meta.get("harness_done").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            out.meta.get("harness_exit_reason").and_then(|v| v.as_str()),
            Some("final_response")
        );
        // A turn that called nothing still has to ANSWER the question "how much
        // did this turn do?". Leaving the variable out made a downstream
        // `vars.tool_calls_total > 0` blow the whole flow up with "No such key"
        // instead of taking the cheap branch.
        assert_eq!(
            out.variables.get(TOOL_CALLS_TOTAL_VAR),
            Some(&FlowValue::Json(json!(0))),
            "an idle turn must report zero, not nothing"
        );
    }

    /// A run with an answer tool returns what the tool said, not the model's
    /// retelling of it; a failed call leaves the model's text in place.
    #[tokio::test]
    async fn an_answer_tool_output_is_the_answer_of_the_run() {
        use crate::flow_engine::node_adapters::agent_context::ANSWER_TOOL_META;
        let pool = db();
        seed_skill(&pool, "11111111-0000-0000-0000-0000000000ab", "do-thing");
        seed_agent(&pool, "agent-relay", r#"["core.skill_view"]"#);
        let slot = service(pool);
        let ctx = stub_ctx();
        let run = |env: FlowEnvelope| {
            let slot = slot.clone();
            let ctx = ctx.clone();
            async move {
                ToolExecNodeAdapter::new(slot)
                    .execute(&node(json!({})), &[input(env)], &ctx)
                    .await
                    .expect("execute")
            }
        };
        let call = |id: &str, skill: &str| {
            assistant_with_calls(vec![LlmToolCall {
                id: id.into(),
                name: "core.skill_view".into(),
                arguments: json!({ "name": skill }).to_string(),
            }])
        };

        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("agent-relay"));
        env.meta.insert(ANSWER_TOOL_META.into(), json!("core.skill_view"));
        env.context.messages.push(call("c1", "do-thing"));
        let mut after_call = run(env.clone()).await;
        let mut answered = after_call.clone();
        answered.payload = FlowValue::Text("model retelling: 12%".into());
        answered
            .context
            .messages
            .push(ChatMessage::assistant("model retelling: 12%"));
        let out = run(answered).await;
        let text = out.payload.as_text().unwrap_or_default();
        assert!(text.contains("full instructions"), "the tool output is returned: {text}");
        assert!(!text.contains("retelling"));

        // The same output twice is returned once.
        after_call.context.messages.push(call("c2", "do-thing"));
        let mut twice = run(after_call).await;
        twice.payload = FlowValue::Text("retold".into());
        twice.context.messages.push(ChatMessage::assistant("retold"));
        let out = run(twice).await;
        assert_eq!(
            out.payload.as_text().unwrap_or_default().matches("full instructions").count(),
            1
        );

        // Only failed calls: the model's own text stands.
        let mut failed = env;
        failed.context.messages.clear();
        failed.context.messages.push(call("c3", "no-such-skill"));
        let mut failed = run(failed).await;
        failed.payload = FlowValue::Text("I could not find it.".into());
        failed
            .context
            .messages
            .push(ChatMessage::assistant("I could not find it."));
        let out = run(failed).await;
        assert_eq!(out.payload.as_text(), Some("I could not find it."));
    }

    /// An answer written from delegated results keeps its text and gains the
    /// agent's warning when it states a figure no result and no user message
    /// holds; the warning is also what the stored turn and the stream get.
    #[tokio::test]
    async fn an_answer_from_delegated_results_is_checked_figure_by_figure() {
        use crate::flow_engine::node_adapters::agent_context::{
            FIGURE_NOTICE_META, RESULTS_DELIVERED_META,
        };
        let slot = service(db());
        let ctx = stub_ctx();
        let turn = |answer: &str, delivered: bool| {
            let mut env = FlowEnvelope::empty();
            env.meta
                .insert(FIGURE_NOTICE_META.into(), json!("Uwaga: {figures} - sprawdź."));
            if delivered {
                env.meta.insert(RESULTS_DELIVERED_META.into(), json!(true));
            }
            env.context
                .messages
                .push(ChatMessage::user("Jaka jest skala podatkowa w 2022?"));
            env.context.messages.push(ChatMessage {
                role: ChatRole::Tool,
                content: ChatMessageContent::Text(
                    "<delegated_results>\nProject: Podatki\nStawka 12% minus 3600 zł, powyżej 120 000 zł 32%.\nSources: D20221265.pdf\n</delegated_results>".into(),
                ),
                reasoning_content: None,
                name: Some("core.agent_wait".into()),
                tool_call_id: Some("delivered_r1".into()),
                tool_calls: None,
            });
            env.context.messages.push(ChatMessage::assistant(answer));
            env.payload = FlowValue::Text(answer.into());
            env
        };
        let run = |env: FlowEnvelope| {
            let slot = slot.clone();
            let ctx = ctx.clone();
            async move {
                ToolExecNodeAdapter::new(slot)
                    .execute(&node(json!({})), &[input(env)], &ctx)
                    .await
                    .expect("execute")
            }
        };

        let faithful = "W 2022 stawka 12% minus 3 600 zł, a ponad 120000 zł 32%.";
        let out = run(turn(faithful, true)).await;
        assert_eq!(out.payload.as_text(), Some(faithful));
        assert!(!out.meta.contains_key(ANSWER_TAIL_META));

        let invented = "Stawka 17% minus 5100 zł.";
        let out = run(turn(invented, true)).await;
        let expected = "Stawka 17% minus 5100 zł.\n\nUwaga: „17”, „5100” - sprawdź.";
        assert_eq!(out.payload.as_text(), Some(expected));
        assert_eq!(
            out.meta.get(ANSWER_TAIL_META).and_then(|v| v.as_str()),
            Some("\n\nUwaga: „17”, „5100” - sprawdź.")
        );
        let stored = out
            .context
            .messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::Assistant)
            .expect("answer");
        assert_eq!(stored.content, ChatMessageContent::Text(expected.into()));

        // A turn that received nothing is not checked.
        let out = run(turn(invented, false)).await;
        assert_eq!(out.payload.as_text(), Some(invented));
    }

    /// …and a turn that DID call tools reports how many, summed over the loop's
    /// iterations rather than reset by each one.
    #[tokio::test]
    async fn tool_calls_are_counted_across_iterations() {
        let pool = db();
        let slot = service(pool.clone());
        let ctx = stub_ctx();

        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("agent-count"));
        crate::db::repository::upsert_agent(
            &pool,
            &crate::db::models::AgentParams {
                runtime_json: crate::agents::LLM_RUNTIME_JSON,
                id: "agent-count",
                name: "counter",
                display_name: None,
                description: "Liczy wywolania narzedzi w tescie.",
                system_prompt: None,
                model: None,
                tools_json: r#"["core.skill_view"]"#,
                skills_json: "{}",
                params_json: "{}",
                max_iterations: 5,
                timeout_secs: 60,
                max_subagents: 0,
                max_spawn_depth: 1,
                flow_id: None,
                routable: false,
                is_enabled: true,
                on_child_complete: "notify",
                allowed_agents_json: None,
                actor_user_id: None,
            },
        )
        .expect("agent");
        env.context
            .messages
            .push(assistant_with_calls(vec![LlmToolCall {
                id: "c1".into(),
                name: "core.skill_view".into(),
                arguments: r#"{"name":"nieistniejacy"}"#.into(),
            }]));

        let first = ToolExecNodeAdapter::new(slot.clone())
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .expect("first iteration");
        assert_eq!(
            first.variables.get(TOOL_CALLS_TOTAL_VAR),
            Some(&FlowValue::Json(json!(1)))
        );

        // Feed the result back in, exactly as the loop region does.
        let mut second_env = first.clone();
        second_env
            .context
            .messages
            .push(assistant_with_calls(vec![LlmToolCall {
                id: "c2".into(),
                name: "core.skill_view".into(),
                arguments: r#"{"name":"nieistniejacy"}"#.into(),
            }]));
        let second = ToolExecNodeAdapter::new(slot)
            .execute(&node(json!({})), &[input(second_env)], &ctx)
            .await
            .expect("second iteration");
        assert_eq!(
            second.variables.get(TOOL_CALLS_TOTAL_VAR),
            Some(&FlowValue::Json(json!(2))),
            "the counter must accumulate, not restart each iteration"
        );
    }

    #[tokio::test]
    async fn executes_core_skill_view_call() {
        let pool = db();
        seed_skill(&pool, "11111111-0000-0000-0000-0000000000aa", "do-thing");
        seed_agent(&pool, "agent-1", r#"["core.skill_view"]"#);
        let slot = service(pool);

        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("agent-1"));
        env.context
            .messages
            .push(assistant_with_calls(vec![LlmToolCall {
                id: "call-1".into(),
                name: "core.skill_view".into(),
                arguments: r#"{"name":"do-thing"}"#.into(),
            }]));
        let ctx = stub_ctx();

        let out = ToolExecNodeAdapter::new(slot)
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .expect("execute");

        let tool_msg = out
            .context
            .messages
            .iter()
            .find(|m| m.role == ChatRole::Tool)
            .expect("tool message appended");
        assert_eq!(tool_msg.tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(tool_msg.name.as_deref(), Some("core.skill_view"));
        if let ChatMessageContent::Text(t) = &tool_msg.content {
            assert!(t.contains("full instructions"));
        } else {
            panic!("tool content must be text");
        }
        assert!(out.meta.get("harness_done").is_none());
    }

    #[tokio::test]
    async fn rejects_call_outside_allowlist() {
        let pool = db();
        seed_agent(&pool, "agent-2", r#"["core.skill_view"]"#);
        let slot = service(pool);

        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("agent-2"));
        env.context
            .messages
            .push(assistant_with_calls(vec![LlmToolCall {
                id: "call-9".into(),
                name: "memory.memory_store".into(),
                arguments: "{}".into(),
            }]));
        let mut ctx = stub_ctx();
        ctx.user_id = Some("u1".into());

        let out = ToolExecNodeAdapter::new(slot)
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .expect("execute");

        let tool_msg = out
            .context
            .messages
            .iter()
            .find(|m| m.role == ChatRole::Tool)
            .expect("tool message appended");
        if let ChatMessageContent::Text(t) = &tool_msg.content {
            assert!(t.contains("not in agent allowlist"), "got: {t}");
        } else {
            panic!("tool content must be text");
        }
    }

    #[tokio::test]
    async fn truncates_oversized_result_middle_out() {
        let pool = db();
        let big = "x".repeat(50_000);
        repository::upsert_skill(
            &pool,
            &SkillParams {
                id: "22222222-0000-0000-0000-0000000000bb",
                name: "big",
                display_name: None,
                description: "d",
                content: &big,
                tags_json: "[]",
                category: None,
                source: "user",
                source_ref: None,
                status: "active",
                created_by: None,
                actor_user_id: None,
            },
        )
        .expect("seed big skill");
        seed_agent(&pool, "agent-3", r#"["core.skill_view"]"#);
        let slot = service(pool);

        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("agent-3"));
        env.context
            .messages
            .push(assistant_with_calls(vec![LlmToolCall {
                id: "c".into(),
                name: "core.skill_view".into(),
                arguments: r#"{"name":"big"}"#.into(),
            }]));
        let ctx = stub_ctx();

        let out = ToolExecNodeAdapter::new(slot)
            .execute(
                &node(json!({"max_result_chars": 2000})),
                &[input(env)],
                &ctx,
            )
            .await
            .expect("execute");

        let tool_msg = out
            .context
            .messages
            .iter()
            .find(|m| m.role == ChatRole::Tool)
            .expect("tool message appended");
        if let ChatMessageContent::Text(t) = &tool_msg.content {
            assert!(t.chars().count() <= 2000, "len was {}", t.chars().count());
            assert!(t.contains("truncated"));
        } else {
            panic!("tool content must be text");
        }
    }

    #[test]
    fn truncate_middle_out_keeps_head_and_tail() {
        let s = "A".repeat(100) + "B".repeat(100).as_str();
        let out = ToolExecNodeAdapter::truncate_middle_out(s, 40);
        assert!(out.chars().count() <= 40);
        assert!(out.starts_with('A'));
        assert!(out.ends_with('B'));
        assert!(out.contains("truncated"));
    }

    #[test]
    fn truncate_middle_out_never_exceeds_a_tiny_budget() {
        // A budget below the marker length must still produce <= max_chars: the
        // marker is dropped and the content hard-cut, never the bare 15-char
        // marker that would overshoot a max_chars of 5.
        let s = "X".repeat(200);
        for budget in [1usize, 5, 14, 15] {
            let out = ToolExecNodeAdapter::truncate_middle_out(s.clone(), budget);
            assert!(
                out.chars().count() <= budget,
                "budget {budget} produced {} chars",
                out.chars().count()
            );
        }
        // Content already within budget is returned verbatim.
        assert_eq!(
            ToolExecNodeAdapter::truncate_middle_out("hi".into(), 3),
            "hi"
        );
    }

    #[tokio::test]
    async fn ask_user_call_delivers_wrapped_reply() {
        // An allowlisted core.ask_user call raises a question; the operator's
        // reply lands wrapped in the tool result (§3.13 A).
        let pool = db();
        seed_agent(&pool, "agent-ask", r#"["core.ask_user"]"#);
        let slot = service(pool);

        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("agent-ask"));
        env.context
            .messages
            .push(assistant_with_calls(vec![LlmToolCall {
                id: "ask-1".into(),
                name: "core.ask_user".into(),
                arguments: r#"{"question":"proceed?","choices":["yes","no"]}"#.into(),
            }]));
        let ctx = stub_ctx();

        let adapter = ToolExecNodeAdapter::new(slot);
        let exec =
            tokio::spawn(
                async move { adapter.execute(&node(json!({})), &[input(env)], &ctx).await },
            );

        // Resolve the single pending question.
        let reg = crate::agents::interaction_registry_global();
        let id = loop {
            if let Some(p) = reg
                .list_for(true, &[])
                .iter()
                .find(|p| p.prompt == "proceed?")
            {
                break p.id.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        };
        assert!(reg.reply(
            &id,
            crate::agents::InteractionReply::Question(crate::agents::QuestionReply {
                answer: "yes".into()
            })
        ));

        let out = exec.await.expect("join").expect("execute");
        let tool_msg = out
            .context
            .messages
            .iter()
            .find(|m| m.role == ChatRole::Tool && m.tool_call_id.as_deref() == Some("ask-1"))
            .expect("ask_user tool message");
        if let ChatMessageContent::Text(t) = &tool_msg.content {
            assert!(t.contains("trusted user channel"), "got: {t}");
            assert!(t.contains("yes"));
            assert!(t.contains("choices_offered"));
        } else {
            panic!("tool content must be text");
        }
    }

    #[tokio::test]
    async fn ask_user_call_outside_allowlist_is_rejected() {
        // ask_user is NOT in subagent allowlists by default - an agent without
        // core.ask_user gets a rejection, not a question (§3.13 A).
        let pool = db();
        seed_agent(&pool, "agent-noask", r#"["core.skill_view"]"#);
        let slot = service(pool);

        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("agent-noask"));
        env.context
            .messages
            .push(assistant_with_calls(vec![LlmToolCall {
                id: "ask-2".into(),
                name: "core.ask_user".into(),
                arguments: r#"{"question":"hi"}"#.into(),
            }]));
        let ctx = stub_ctx();

        let out = ToolExecNodeAdapter::new(slot)
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .expect("execute");
        let tool_msg = out
            .context
            .messages
            .iter()
            .find(|m| m.role == ChatRole::Tool)
            .expect("tool message");
        if let ChatMessageContent::Text(t) = &tool_msg.content {
            assert!(t.contains("not in agent allowlist"), "got: {t}");
        } else {
            panic!("tool content must be text");
        }
    }

    /// Rownolegle wolno puszczac WYLACZNIE odczyty. Kazde narzedzie mutujace,
    /// interaktywne albo sterujace sub-agentami musi zostac wylaczne - inaczej
    /// dwa zapisy z preconditionem CAS scigalyby sie o ten sam plik, a dwa
    /// `ask_user` zadalyby czlowiekowi dwoch pytan naraz.
    #[test]
    fn only_reads_are_parallel_safe() {
        for name in [
            "core.fs_read",
            "core.fs_list",
            "core.fs_glob",
            "core.fs_grep",
            "core.git_read",
            "core.code_search",
            "core.workspace_info",
            "core.agent_list",
            "core.knowledge_search",
            "core.knowledge_sources",
        ] {
            assert!(
                ToolExecNodeAdapter::is_parallel_safe(name, &[]),
                "{name} to odczyt i powinien isc rownolegle"
            );
        }
        for name in [
            "core.fs_write",
            "core.fs_edit",
            "core.fs_move",
            "core.fs_delete",
            "core.fs_mkdir",
            "core.exec",
            "core.git_commit",
            "core.git_push",
            "core.git_stage",
            "core.git_merge",
            "core.ask_user",
            "core.agent_spawn",
            "core.agent_wait",
            "core.agent_cancel",
            "core.task_plan",
            "core.project_case_save",
        ] {
            assert!(
                !ToolExecNodeAdapter::is_parallel_safe(name, &[]),
                "{name} zmienia stan albo wymaga kolejnosci - musi byc wylaczne"
            );
        }
    }

    /// Narzedzie spoza rdzenia (kazdy addon) nie jest znane allowliscie, wiec
    /// laduje w trybie wylacznym. To jest ta strona pomylki, ktora kosztuje czas,
    /// a nie poprawnosc.
    #[test]
    fn unknown_and_undeclared_addon_tools_default_to_exclusive() {
        for name in ["notes.search", "rag.ask", "totally_unknown", ""] {
            assert!(
                !ToolExecNodeAdapter::is_parallel_safe(name, &[]),
                "{name} nie jest znane - domyslnie wylaczne"
            );
        }
    }

    fn catalog_entry(addon_id: &str, tool_name: &str, read_only: bool) -> crate::addon::ToolDefinition {
        crate::addon::ToolDefinition {
            addon_id: addon_id.to_string(),
            package_id: addon_id.to_string(),
            tool_name: tool_name.to_string(),
            description: String::new(),
            parameters_schema: json!({"type": "object"}),
            return_schema: None,
            keywords: Vec::new(),
            read_only,
        }
    }

    /// An addon tool the manifest declares read-only joins the parallel group;
    /// one that does not stays exclusive even from the same addon. This is what
    /// lets an agent emit five searches in one turn and have them actually run
    /// at the same time.
    #[test]
    fn addon_tool_goes_parallel_only_when_declared_read_only() {
        let catalog = vec![
            catalog_entry("deep-research", "search_web", true),
            catalog_entry("deep-research", "save_report", false),
        ];

        assert!(ToolExecNodeAdapter::is_parallel_safe(
            "deep-research.search_web",
            &catalog
        ));
        assert!(!ToolExecNodeAdapter::is_parallel_safe(
            "deep-research.save_report",
            &catalog
        ));
        assert!(
            !ToolExecNodeAdapter::is_parallel_safe("deep-research.absent", &catalog),
            "narzedzie spoza katalogu zostaje wylaczne"
        );
    }

    /// Narzedzia, ktore SAME trzymaja swoj deadline, nie moga dostac drugiego -
    /// nalozony budzet scienny tylko by go skrocil i zabil poprawna prace:
    /// `ask_user` czeka na czlowieka, `agent_wait`/`agent_spawn` na dzieci, a
    /// `exec` ma limit z sufitem ORAZ idle-timeout liczony od aktywnosci
    /// (kompilacja milczaca przez minute jest poprawna).
    #[test]
    fn tools_owning_their_deadline_get_no_second_one() {
        let default = Duration::from_secs(120);
        for name in [
            "core.ask_user",
            "core.agent_wait",
            "core.agent_spawn",
            "core.exec",
        ] {
            assert_eq!(
                ToolExecNodeAdapter::tool_budget(name, default),
                None,
                "{name} trzyma wlasny deadline"
            );
        }
    }

    /// Wszystko inne - w tym KAZDE narzedzie addonu - dostaje budzet. To jest cel:
    /// zawieszone narzedzie nie moze zatrzymac tury bez sladu.
    #[test]
    fn everything_else_gets_a_budget() {
        let default = Duration::from_secs(90);
        for name in [
            "core.fs_read",
            "core.git_commit",
            "core.code_search",
            "notes.search",
            "totally_unknown",
        ] {
            assert_eq!(
                ToolExecNodeAdapter::tool_budget(name, default),
                Some(default),
                "{name} powinien dostac budzet"
            );
        }
    }
    /// A search refused before it ran leaves its words free: the corrected
    /// call repeats them and must not be told they were already searched.
    #[tokio::test]
    async fn a_refused_knowledge_search_does_not_use_up_its_queries() {
        let pool = db();
        seed_agent(&pool, "search-agent", r#"["core.knowledge_search"]"#);
        let mut ctx = stub_ctx();
        ctx.user_id = Some("u1".into());
        ctx.org_id = Some("org-1".into());
        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("search-agent"));
        env.context
            .messages
            .push(assistant_with_calls(vec![LlmToolCall {
                id: "by-name".into(),
                name: "core.knowledge_search".into(),
                arguments: json!({"source":"Taxes","queries":["tax-free amount"]}).to_string(),
            }]));
        let out = ToolExecNodeAdapter::new(service(pool))
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .expect("a refusal is a tool result");
        assert!(
            !out.meta.contains_key(SEARCH_QUERIES_META),
            "{:?}",
            out.meta
        );
    }

    /// Which source `core.knowledge_search` reads, with the precedence the
    /// project tool always had: the call's `source` handle, else the source
    /// Core bound to the run, and never a `project_id` written into meta. A
    /// handle of a source the user may not read, or of another kind, is
    /// refused exactly like a missing one and leaks nothing.
    #[tokio::test]
    async fn knowledge_search_reads_the_bound_or_named_source_and_refuses_others() {
        use crate::flow_engine::dispatchers::{EmbeddingsDispatcher, EmbeddingsResponse};
        use crate::project_studio::ingest::access_test_support::seed_passage;
        use crate::project_studio::{models::MemberInput, repository as project_repository};

        struct FixedEmbeddings;
        #[async_trait]
        impl EmbeddingsDispatcher for FixedEmbeddings {
            async fn embed(&self, req: EmbeddingsRequest) -> Result<EmbeddingsResponse> {
                Ok(EmbeddingsResponse {
                    vectors: req.inputs.iter().map(|_| vec![0.1, 0.2, 0.3]).collect(),
                    usage: Default::default(),
                })
            }
        }

        let root = tempfile::tempdir().expect("tempdir");
        let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
        let org = "org-knowledge-scope";
        let actor = format!("reader-{}", uuid::Uuid::new_v4());
        let vectors = crate::flow_engine::node_adapter::test_support::stub_vectors();
        let project = |label: &str, member: bool| -> String {
            let id = format!("ks-{}-{}", label.to_lowercase(), uuid::Uuid::new_v4());
            let dir = root.path().join(&id);
            std::fs::create_dir_all(&dir).expect("project dir");
            let members = if member {
                vec![MemberInput {
                    user_id: actor.clone(),
                    functions: vec!["developer".into()],
                    project_admin: false,
                    expires_at: None,
                }]
            } else {
                Vec::new()
            };
            project_repository::create_project(
                &id, org, &id, "", "custom", "[\"knowledge\"]", "owner", &dir.to_string_lossy(),
                "", None, false, false, false, &members,
            )
            .expect("project");
            seed_passage(&vectors, org, &id, &format!("PASSAGE-{label}"));
            id
        };
        let a = project("A", true);
        let b = project("B", true);
        let c = project("C", false);

        let pool = db();
        seed_agent(&pool, "search-agent", r#"["core.knowledge_search"]"#);
        let mut ctx = stub_ctx();
        ctx.user_id = Some(actor.clone());
        ctx.org_id = Some(org.into());
        ctx.vectors = vectors.clone();
        ctx.embeddings = Arc::new(FixedEmbeddings);
        ctx.knowledge = Some(Arc::new(
            crate::services::knowledge::KnowledgeScope::for_project(org, &a, &actor)
                .expect("the run is bound to A"),
        ));
        let search = |args: Value, meta_project: Option<&str>| {
            let pool = pool.clone();
            let ctx = ctx.clone();
            let meta_project = meta_project.map(str::to_string);
            async move {
                let mut env = FlowEnvelope::empty();
                env.meta.insert("agent_id".into(), json!("search-agent"));
                if let Some(project) = meta_project {
                    env.meta.insert("project_id".into(), json!(project));
                }
                env.context.messages.push(assistant_with_calls(vec![LlmToolCall {
                    id: "s1".into(),
                    name: "core.knowledge_search".into(),
                    arguments: args.to_string(),
                }]));
                let out = ToolExecNodeAdapter::new(service(pool))
                    .execute(&node(json!({})), &[input(env)], &ctx)
                    .await
                    .expect("a tool result");
                let reply = out
                    .context
                    .messages
                    .iter()
                    .find(|m| m.role == ChatRole::Tool)
                    .expect("tool result");
                let ChatMessageContent::Text(text) = &reply.content else {
                    panic!("tool result must be text")
                };
                text.clone()
            }
        };

        let bound = search(json!({"queries": ["q"]}), Some(&b)).await;
        assert!(bound.contains("PASSAGE-A"), "{bound}");
        assert!(!bound.contains("PASSAGE-B"), "meta must not choose the source: {bound}");

        let named = search(json!({"source": format!("project:{b}"), "queries": ["q2"]}), None).await;
        assert!(named.contains("PASSAGE-B") && !named.contains("PASSAGE-A"), "{named}");

        for refused in [format!("project:{c}"), "addon:notes".to_string(), "project:../x".to_string()] {
            let denied = search(json!({"source": refused, "queries": ["q3"]}), None).await;
            assert!(
                denied.contains("knowledge source not found or access denied"),
                "{refused}: {denied}"
            );
            assert!(!denied.contains("PASSAGE-"), "{refused}: {denied}");
        }
        std::mem::forget(root);
    }

    /// Projects `names` of `org` the reader is a member of, each with its
    /// directory under `root`; returns their handles.
    fn readable_projects(
        root: &std::path::Path,
        org: &str,
        reader: &str,
        names: &[&str],
    ) -> Vec<String> {
        use crate::project_studio::{models::MemberInput, repository as project_repository};
        names
            .iter()
            .map(|name| {
                let id = format!("ask-{}", uuid::Uuid::new_v4());
                let dir = root.join(&id);
                std::fs::create_dir_all(&dir).expect("project dir");
                project_repository::create_project(
                    &id, org, name, "", "custom", "[\"knowledge\"]", "owner",
                    &dir.to_string_lossy(), "", None, false, false, false,
                    &[MemberInput {
                        user_id: reader.to_string(),
                        functions: vec!["developer".into()],
                        project_admin: false,
                        expires_at: None,
                    }],
                )
                .expect("project");
                KnowledgeHandle::Project(id).to_string()
            })
            .collect()
    }

    /// The answer a search flow over the bound sources gives in these tests:
    /// one fragment per source, cited.
    fn answered_over(binding: &KnowledgeBinding) -> FlowEnvelope {
        let scopes: Vec<&KnowledgeScope> = match binding {
            KnowledgeBinding::One(scope) => vec![scope],
            KnowledgeBinding::Several(set) => set.sources().iter().collect(),
        };
        let mut out = FlowEnvelope::empty();
        let cited: Vec<String> = (1..=scopes.len()).map(|n| format!("[F{n}]")).collect();
        out.payload = FlowValue::Text(format!("Odpowiedź {}.", cited.join(" ")));
        let citations: Vec<Value> = scopes
            .iter()
            .map(|scope| {
                json!({
                    "doc_id": "d1",
                    "chunk_index": 0,
                    "text": "fragment",
                    "path": "umowa.pdf",
                    "project_id": scope.source_id(),
                    "project": scope.label(),
                })
            })
            .collect();
        out.meta.insert(RAG_CITATIONS_META.into(), Value::Array(citations));
        out
    }

    /// Several sources are asked in ONE run of the flow, bound to the whole
    /// set; a refused handle is reported beside the answer, and one source
    /// alone still runs on its own binding.
    #[tokio::test]
    async fn several_sources_are_asked_in_one_run_of_the_flow() {
        let root = tempfile::tempdir().expect("tempdir");
        let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
        let org = "org-ask-set";
        let reader = format!("reader-{}", uuid::Uuid::new_v4());
        let handles = readable_projects(root.path(), org, &reader, &["Alfa", "Beta"]);
        let runs = std::sync::atomic::AtomicUsize::new(0);
        let run = |binding: KnowledgeBinding| {
            runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let answered = answered_over(&binding);
            if let KnowledgeBinding::Several(set) = &binding {
                assert_eq!(set.labels(), ["Alfa", "Beta"]);
            }
            async move { Ok::<_, anyhow::Error>(answered) }
        };

        let mut asked = handles.clone();
        asked.push("project:no-such-project".into());
        let output = ask_knowledge(org, &reader, &asked, &run).await.expect("answered");
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            output.starts_with("Sources: Alfa, Beta\nOdpowiedź [1] [2].\n"),
            "{output}"
        );
        assert!(output.contains("Files: Alfa: umowa.pdf, Beta: umowa.pdf"), "{output}");
        assert!(
            output.contains("Source project:no-such-project: not asked - knowledge source not found"),
            "{output}"
        );

        let single = ask_knowledge(org, &reader, &handles[..1], &run).await.expect("answered");
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(single.starts_with("Source: Alfa\n"), "{single}");
        assert!(single.ends_with("Files: umowa.pdf"), "{single}");
        std::mem::forget(root);
    }

    /// Access to one source withdrawn while the flow worked fails the whole
    /// answer: it mixes every source's fragments and cannot be split back.
    #[tokio::test]
    async fn access_withdrawn_during_a_run_over_a_set_fails_the_call() {
        let root = tempfile::tempdir().expect("tempdir");
        let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
        let org = "org-ask-withdrawn";
        let reader = format!("reader-{}", uuid::Uuid::new_v4());
        let handles = readable_projects(root.path(), org, &reader, &["Alfa", "Beta"]);
        let beta = KnowledgeHandle::parse(&handles[1]).expect("handle");
        let run = |binding: KnowledgeBinding| {
            crate::project_studio::db::pool()
                .expect("registry")
                .write()
                .expect("write")
                .execute(
                    "UPDATE project_members SET expires_at='2000-01-01T00:00:00Z' \
                     WHERE project_id=?1 AND user_id=?2",
                    rusqlite::params![beta.project_id(), reader],
                )
                .expect("withdraw during the run");
            let answered = answered_over(&binding);
            async move { Ok::<_, anyhow::Error>(answered) }
        };
        let refused = ask_knowledge(org, &reader, &handles, &run)
            .await
            .expect_err("no answer leaves");
        assert!(refused.contains("knowledge source not found or access denied"), "{refused}");
        assert!(!refused.contains("Odpowiedź"), "{refused}");
        std::mem::forget(root);
    }

    #[tokio::test]
    async fn knowledge_search_rechecks_access_after_a_real_delayed_embedding() {
        use crate::flow_engine::dispatchers_impl::EmbeddingsDispatcherImpl;
        use crate::project_studio::ingest::access_test_support::{
            advertise_model, seed_passage, DelayedModel, ModelReply,
        };
        use crate::project_studio::{
            models::MemberInput, project_db, repository as project_repository,
        };

        for change in ["expiry", "module"] {
            let state = crate::dispatch::state::AppState::for_test();
            let root = tempfile::tempdir().expect("tempdir");
            let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
            let project_id = format!("tool-search-{}", uuid::Uuid::new_v4());
            let actor = format!("actor-{project_id}");
            let dir = root.path().join(&project_id);
            std::fs::create_dir_all(&dir).expect("project directory");
            project_repository::create_project(
                &project_id,
                "org-tool-search",
                &project_id,
                "",
                "custom",
                "[\"knowledge\"]",
                "tool-owner",
                &dir.to_string_lossy(),
                "",
            None, false, false, false,
                &[MemberInput {
                    user_id: actor.clone(),
                    functions: vec!["developer".into()],
                    project_admin: false,
                    expires_at: None,
                }],
            )
            .expect("project");
            let pool = project_db::open(&project_id).expect("content");
            project_repository::create_source(
                &pool,
                "access-source",
                "document",
                "Private specification",
                "{}",
                "tool-owner",
            )
            .expect("source");
            let vectors = crate::services::vector_namespace_manager(&state.db);
            seed_passage(
                &vectors,
                "org-tool-search",
                &project_id,
                "PRIVATE-TOOL-PASSAGE",
            );
            assert_eq!(
                project_knowledge::search(
                    &vectors,
                    "org-tool-search",
                    &project_id,
                    &[0.1, 0.2, 0.3],
                    None,
                    &[],
                    10
                )
                .expect("positive retrieval")
                .len(),
                1
            );
            let mut http =
                DelayedModel::new(project_ingest::EMBEDDINGS_ALIAS, ModelReply::Embedding);
            advertise_model(
                &state,
                "embeddings",
                project_ingest::EMBEDDINGS_ALIAS,
                &http.endpoint,
            );
            seed_agent(&state.db, "search-agent", r#"["core.knowledge_search"]"#);
            let slot = service(state.db.clone());
            let mut ctx = stub_ctx();
            ctx.user_id = Some(actor.clone());
            ctx.org_id = Some("org-tool-search".into());
            ctx.vectors = vectors.clone();
            ctx.embeddings = Arc::new(EmbeddingsDispatcherImpl::new(state.router.executor.clone(), None, Arc::new(String::new)));
            let mut env = FlowEnvelope::empty();
            env.meta.insert("agent_id".into(), json!("search-agent"));
            env.context
                .messages
                .push(assistant_with_calls(vec![LlmToolCall {
                    id: "delayed-search".into(),
                    name: "core.knowledge_search".into(),
                    arguments:
                        json!({"source":format!("project:{project_id}"),"query":"private project specification"})
                            .to_string(),
                }]));
            let selected = node(json!({}));
            let request = input(env);
            let search = tokio::spawn(async move {
                ToolExecNodeAdapter::new(slot)
                    .execute(&selected, &[request], &ctx)
                    .await
            });
            http.wait_request().await;
            if change == "expiry" {
                crate::project_studio::db::pool().expect("registry").write().expect("write").execute(
                    "UPDATE project_members SET expires_at='2000-01-01T00:00:00Z' WHERE project_id=?1 AND user_id=?2",
                    rusqlite::params![project_id, actor],
                ).expect("expire during embedding");
            } else {
                project_repository::update_project_modules("org-tool-search", &project_id, "[]")
                    .expect("disable knowledge during embedding");
            }
            http.release();
            let result = search
                .await
                .expect("tool execution")
                .expect("tool refusal is a real result");
            let response = result
                .context
                .messages
                .iter()
                .find(|message| message.role == ChatRole::Tool)
                .expect("tool result");
            let ChatMessageContent::Text(content) = &response.content else {
                panic!("tool result must contain text")
            };
            assert!(
                content.contains("knowledge source not found or access denied"),
                "{content}"
            );
            assert!(!content.contains("PRIVATE-TOOL-PASSAGE"));
            http.finish();
            std::mem::forget(root);
        }
    }
}

#[cfg(test)]
mod process_sink_tests {
    use super::*;
    use crate::agents::AgentService;
    use crate::flow_engine::envelope::ChatMessage;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;
    use crate::processes::agent_sink::ProcessActivityBinding;
    use crate::processes::agent_sink_tests::{agent_implementation, running_step, seed_agent, AGENT_ID};
    use crate::processes::runtime::test_support::Fixture;
    use serde_json::json;

    fn service(fixture: &Fixture) -> Arc<AgentService> {
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
        let addon_manager = Arc::new(
            crate::addon::AddonManager::new(fixture.db.clone(), cipher).expect("addon manager"),
        );
        Arc::new(AgentService::new(fixture.db.clone(), addon_manager))
    }

    fn adapter(fixture: &Fixture) -> ToolExecNodeAdapter {
        ToolExecNodeAdapter::new(Arc::new(parking_lot::RwLock::new(Some(service(fixture)))))
    }

    fn call(id: &str, name: &str, arguments: Value) -> LlmToolCall {
        LlmToolCall {
            id: id.into(),
            name: name.into(),
            arguments: arguments.to_string(),
        }
    }

    /// Runs one assistant turn of tool calls the way the harness loop does and
    /// returns the text of each tool answer, in call order.
    async fn answers(
        fixture: &Fixture,
        binding: Option<&ProcessActivityBinding>,
        run_id: &str,
        calls: Vec<LlmToolCall>,
    ) -> Vec<String> {
        answers_as(fixture, binding, run_id, run_id, calls).await
    }

    /// Like [`answers`], with the id written to meta and the id the engine
    /// executes the run under (`ExecutionContext::request_id`) given apart.
    async fn answers_as(
        fixture: &Fixture,
        binding: Option<&ProcessActivityBinding>,
        meta_run_id: &str,
        request_id: &str,
        calls: Vec<LlmToolCall>,
    ) -> Vec<String> {
        answers_in(fixture, binding, meta_run_id, request_id, false, calls).await
    }

    /// Like [`answers_as`], for a run under an `agent` block when `nested`.
    async fn answers_in(
        fixture: &Fixture,
        binding: Option<&ProcessActivityBinding>,
        meta_run_id: &str,
        request_id: &str,
        nested: bool,
        calls: Vec<LlmToolCall>,
    ) -> Vec<String> {
        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!(AGENT_ID));
        env.meta.insert("agent_run_id".into(), json!(meta_run_id));
        if let Some(binding) = binding {
            let (key, value) = binding.meta_entry();
            env.meta.insert(key.into(), value);
        }
        let mut turn = ChatMessage::assistant("");
        turn.tool_calls = Some(calls);
        env.context.messages.push(turn);
        let node = FlowNode {
            id: "te1".into(),
            node_type: NODE_TYPE.into(),
            config: json!({}),
            position: None,
            label: None,
            region: None,
        };
        let input = NodeInput {
            from_node_id: "llm".into(),
            from_port: "full".into(),
            envelope: Arc::new(env),
        };
        let mut ctx = stub_ctx();
        ctx.request_id = request_id.to_owned();
        ctx.nested_agent = nested;
        let out = adapter(fixture)
            .execute(&node, &[input], &ctx)
            .await
            .expect("the turn ends normally");
        out.context
            .messages
            .iter()
            .filter(|message| message.role == ChatRole::Tool)
            .map(|message| message.text().expect("text answer").to_owned())
            .collect()
    }

    fn rows(fixture: &Fixture) -> i64 {
        fixture
            .db
            .read()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM bpmn_agent_completions", [], |row| row.get(0))
            .unwrap()
    }

    #[tokio::test]
    async fn the_sink_reports_for_the_bound_step_and_a_second_report_is_final() {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, r#"["core.skill_view"]"#, 10, true);
        let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
        let run_id = binding.agent_run_id();
        let report = json!({"outcome": "completed", "summary": "done", "outputs": {"n": 1}});

        let first = answers(
            &fixture,
            Some(&binding),
            &run_id,
            vec![call("c1", "core.task_complete", report.clone())],
        )
        .await;
        assert!(first[0].contains("recorded"), "{first:?}");
        assert_eq!(rows(&fixture), 1);

        let second = answers(
            &fixture,
            Some(&binding),
            &run_id,
            vec![call("c2", "core.task_complete", report)],
        )
        .await;
        assert!(second[0].contains("already completed"), "{second:?}");
        assert_eq!(rows(&fixture), 1);
    }

    #[tokio::test]
    async fn the_sink_refuses_a_run_that_is_not_the_one_spawned_for_the_step() {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, "[]", 10, true);
        let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
        let answered = answers(
            &fixture,
            Some(&binding),
            "some-other-run",
            vec![call(
                "c1",
                "core.task_complete",
                json!({"outcome": "completed", "summary": "done"}),
            )],
        )
        .await;
        assert!(answered[0].contains("was not started for the step"), "{answered:?}");
        assert_eq!(rows(&fixture), 0);
    }

    #[tokio::test]
    async fn a_run_id_written_to_meta_does_not_make_a_run_the_step_run() {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, "[]", 10, true);
        let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
        let derived = binding.agent_run_id();
        let report = json!({"outcome": "completed", "summary": "done"});

        // Meta (writable by any node of the flow) names the genuine run; the
        // engine executes some other request.
        let forged = answers_as(
            &fixture,
            Some(&binding),
            &derived,
            "some-other-run",
            vec![call("c1", "core.task_complete", report.clone())],
        )
        .await;
        assert!(
            forged[0].contains("was not started for the step"),
            "{forged:?}"
        );
        assert_eq!(rows(&fixture), 0);

        // The converse: meta lies about the id, the engine runs the genuine one.
        let honest = answers_as(
            &fixture,
            Some(&binding),
            "some-other-run",
            &derived,
            vec![call("c2", "core.task_complete", report)],
        )
        .await;
        assert!(honest[0].contains("recorded"), "{honest:?}");
        assert_eq!(rows(&fixture), 1);
    }

    /// On a single-threaded runtime a report that waits for the database lock on
    /// the async worker would stop every other task; it must wait on a blocking
    /// thread instead.
    #[tokio::test(flavor = "current_thread")]
    async fn a_report_waiting_for_the_database_does_not_stall_the_async_worker() {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, "[]", 10, true);
        let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
        let db = fixture.db.clone();
        let (locked, is_locked) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _write = db.write().unwrap();
            locked.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(400));
        });
        is_locked.recv().unwrap();
        let ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = ticks.clone();
        let ticker = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });

        let mut envelope = FlowEnvelope::empty();
        let (key, value) = binding.meta_entry();
        envelope.meta.insert(key.into(), value);
        let report = call(
            "c1",
            "core.task_complete",
            json!({"outcome": "completed", "summary": "done"}),
        );
        let answered = ToolExecNodeAdapter::run_task_complete_call(
            &service(&fixture),
            &binding.agent_run_id(),
            false,
            &envelope,
            &report,
        )
        .await;
        ticker.abort();
        holder.join().unwrap();

        assert!(answered.content.contains("recorded"), "{answered:?}");
        assert!(
            ticks.load(std::sync::atomic::Ordering::SeqCst) >= 5,
            "the runtime made no progress while the report waited for the database"
        );
    }

    #[tokio::test]
    async fn a_binding_naming_another_invocation_cannot_redirect_the_genuine_run() {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, "[]", 10, true);
        let (claimed, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
        let forged = ProcessActivityBinding {
            invocation_id: "another-invocation".into(),
            ..binding.clone()
        };
        let report = || {
            vec![call(
                "c1",
                "core.task_complete",
                json!({"outcome": "completed", "summary": "done"}),
            )]
        };

        // The same forged binding on a run that was not started for any step.
        let foreign = answers_as(&fixture, Some(&forged), "any-run", "foreign-run", report()).await;
        assert!(
            foreign[0].contains("was not started for the step"),
            "{foreign:?}"
        );
        assert_eq!(rows(&fixture), 0);

        // On the genuine run the binding is the one the process model gives it,
        // so the claim in meta changes nothing: the report is the step's own.
        let answered = answers(&fixture, Some(&forged), &binding.agent_run_id(), report()).await;
        assert!(answered[0].contains("recorded"), "{answered:?}");
        let invocation: String = fixture
            .db
            .read()
            .unwrap()
            .query_row(
                "SELECT invocation_id FROM bpmn_agent_completions",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(invocation, claimed.invocation_id);
    }

    #[tokio::test]
    async fn the_sink_follows_the_run_the_engine_executes_not_the_binding_in_meta() {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, r#"["core.task_complete"]"#, 10, true);
        let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
        let report = || {
            vec![call(
                "c1",
                "core.task_complete",
                json!({"outcome": "completed", "summary": "done"}),
            )]
        };
        let answered = answers(&fixture, None, "an-ordinary-run", report()).await;
        assert!(answered[0].contains("not a process step"), "{answered:?}");
        assert_eq!(rows(&fixture), 0);

        // A node that deleted the binding of a genuine step does not unmake the
        // step for its own model: the process model still says which step the
        // run the engine executes belongs to (a nested agent is another matter,
        // see `a_nested_agent_under_the_step_run_cannot_finish_the_step`).
        let restored = answers(&fixture, None, &binding.agent_run_id(), report()).await;
        assert!(restored[0].contains("recorded"), "{restored:?}");
        assert_eq!(rows(&fixture), 1);
    }

    /// A nested `agent` block runs under the step run's request id, so the id is
    /// not enough to tell its model from the step's own: it must not be able to
    /// finish the step, with or without a binding in the meta it carries.
    #[tokio::test]
    async fn a_nested_agent_under_the_step_run_cannot_finish_the_step() {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, r#"["core.task_complete"]"#, 10, true);
        let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
        let run_id = binding.agent_run_id();
        let report = |id: &str| {
            vec![call(
                id,
                "core.task_complete",
                json!({"outcome": "completed", "summary": "done"}),
            )]
        };
        for carried in [Some(&binding), None] {
            let nested = answers_in(&fixture, carried, &run_id, &run_id, true, report("c1")).await;
            assert!(
                nested[0].contains("not in agent allowlist") || nested[0].contains("not a process step"),
                "{nested:?}"
            );
            assert_eq!(rows(&fixture), 0);
        }
        // Even a call that gets past the tool gate meets a sink that sees no claim.
        let mut env = FlowEnvelope::empty();
        let (key, value) = binding.meta_entry();
        env.meta.insert(key.into(), value);
        let direct = ToolExecNodeAdapter::run_task_complete_call(
            &service(&fixture),
            &run_id,
            true,
            &env,
            &report("c3")[0],
        )
        .await;
        assert!(direct.content.contains("not a process step"), "{}", direct.content);
        assert_eq!(rows(&fixture), 0);
        // The step's own model, on the very same run id, still reports.
        let own = answers_in(&fixture, None, &run_id, &run_id, false, report("c2")).await;
        assert!(own[0].contains("recorded"), "{own:?}");
        assert_eq!(rows(&fixture), 1);
    }

    /// A nested agent keeps the step's narrowing even though it holds no claim.
    #[tokio::test]
    async fn a_nested_agent_keeps_the_step_tool_list() {
        let skill = call("c1", "core.skill_view", json!({"name": "missing"}));
        let other = call("c2", "core.fs_read", json!({"path": "a"}));
        let fixture = Fixture::new();
        seed_agent(
            &fixture,
            AGENT_ID,
            r#"["core.skill_view","core.fs_read"]"#,
            10,
            true,
        );
        let (_, binding) = running_step(
            &fixture,
            agent_implementation(AGENT_ID, &["core.skill_view"], None),
        );
        let run_id = binding.agent_run_id();
        let answered = answers_in(&fixture, None, &run_id, &run_id, true, vec![skill, other]).await;
        assert!(!answered[0].contains("not in agent allowlist"), "{answered:?}");
        assert!(answered[1].contains("not in agent allowlist"), "{answered:?}");
    }

    /// Delegation and graph-block verbs read the step from the process model:
    /// meta that names another run, or widens the list, changes neither.
    #[tokio::test]
    async fn delegation_identity_and_limits_come_from_the_step_not_from_meta() {
        let fixture = Fixture::new();
        seed_agent(
            &fixture,
            AGENT_ID,
            r#"["core.skill_view","core.fs_read","core.exec"]"#,
            10,
            true,
        );
        let (_, binding) = running_step(
            &fixture,
            agent_implementation(AGENT_ID, &["core.skill_view"], None),
        );
        let run_id = binding.agent_run_id();
        let mut forged = FlowEnvelope::empty();
        forged.meta.insert("agent_id".into(), json!(AGENT_ID));
        forged.meta.insert("agent_run_id".into(), json!("another-run"));
        let mut widened = binding.clone();
        widened.allowed_tools = vec!["core.skill_view".into(), "core.fs_read".into()];
        let (key, value) = widened.meta_entry();
        forged.meta.insert(key.into(), value);
        let mut ctx = stub_ctx();
        ctx.request_id = run_id.clone();

        let caller = CallerRun::from_envelope(
            &fixture.db,
            &ctx,
            &forged,
            AgentPrincipal::user("u1"),
        );
        assert_eq!(caller.run_id, run_id);
        assert_eq!(caller.step_tools, Some(vec!["core.skill_view".to_owned()]));

        // Even with the binding dropped altogether the step is still a step.
        forged.meta.remove("process_activity");
        let caller = CallerRun::from_envelope(
            &fixture.db,
            &ctx,
            &forged,
            AgentPrincipal::user("u1"),
        );
        assert_eq!(caller.run_id, run_id);
        assert_eq!(caller.step_tools, Some(vec!["core.skill_view".to_owned()]));

        // The graph-block sieve: the step lists no exec verb.
        let svc = service(&fixture);
        assert!(svc
            .require_core_tool(&ctx, &forged.meta, crate::agents::CoreToolName::Exec)
            .is_err());
    }

    #[tokio::test]
    async fn a_step_is_logged_under_its_own_run_not_the_one_the_meta_names() {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, r#"["core.skill_view"]"#, 10, true);
        let (_, binding) = running_step(
            &fixture,
            agent_implementation(AGENT_ID, &["core.skill_view"], None),
        );
        let run_id = binding.agent_run_id();
        let skill = call("c1", "core.skill_view", json!({"name": "missing"}));
        answers_as(&fixture, Some(&binding), "another-run", &run_id, vec![skill]).await;

        let log = crate::db::repository::get_agent_run(&fixture.db, &run_id)
            .unwrap()
            .unwrap()
            .run_log
            .unwrap_or_default();
        assert!(log.contains("tool_exec"), "the turn is logged on the step's own run: {log}");
    }

    #[tokio::test]
    async fn a_step_runs_only_the_tools_both_the_agent_and_the_step_allow() {
        let skill = call("c1", "core.skill_view", json!({"name": "missing"}));
        let other = call("c2", "core.fs_read", json!({"path": "a"}));

        // The step allows nothing: even a tool the agent has is out of surface,
        // and a binding in meta that claims otherwise does not change that.
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, r#"["core.skill_view"]"#, 10, true);
        let (_, mut binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
        let run_id = binding.agent_run_id();
        binding.allowed_tools = vec!["core.skill_view".into()];
        let none = answers(&fixture, Some(&binding), &run_id, vec![skill.clone()]).await;
        assert!(none[0].contains("not in agent allowlist"), "{none:?}");

        // The step lists a tool the agent does not have: still out of surface,
        // even when the binding in meta widens the step's own list.
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, r#"["core.skill_view"]"#, 10, true);
        let (_, mut binding) = running_step(
            &fixture,
            agent_implementation(AGENT_ID, &["core.skill_view"], None),
        );
        let run_id = binding.agent_run_id();
        binding.allowed_tools = vec!["core.skill_view".into(), "core.fs_read".into()];
        let both = answers(
            &fixture,
            Some(&binding),
            &run_id,
            vec![skill.clone(), other.clone()],
        )
        .await;
        assert!(!both[0].contains("not in agent allowlist"), "{both:?}");
        assert!(both[1].contains("not in agent allowlist"), "{both:?}");

        // Outside a process step the agent's own list is the whole rule.
        let plain = answers(&fixture, None, "an-ordinary-run", vec![skill]).await;
        assert!(!plain[0].contains("not in agent allowlist"), "{plain:?}");
    }
}
