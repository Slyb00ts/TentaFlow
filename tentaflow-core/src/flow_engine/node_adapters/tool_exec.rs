// ===== File: flow_engine/node_adapters/tool_exec.rs - ToolExecNodeAdapter
// (node_type "tool_exec", category service). Executes the tool_calls of the
// last assistant message: core.* in Core, addon tools through the
// ToolDispatcher (wasmtime, run on a blocking thread). Results become role=tool
// messages (middle-out truncated); each execution is audited and appended to
// the run log. No tool_calls present → the run is done (harness_done signal,
// end detection à la Codex/Hermes). The loop that re-runs this block is a Flow
// Builder flow (phase 5). (Harness §3.4, §3.5.) =====

use std::collections::BTreeSet;
use std::ops::Range;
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
use crate::flow_engine::dispatchers_impl::failure_text;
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

/// Joins the outputs of several calls of the answer tool, as the knowledge flow
/// tool joins the answers of several sources.
const ANSWER_OUTPUTS_SEPARATOR: &str = "\n\n---\n\n";

/// Settles the answer of a turn the model ended without a tool call.
///
/// An agent with an answer tool returns what that tool said, verbatim, when it
/// called it successfully at least once: a small model retelling a search
/// answer drops amounts and mixes document versions, and the agent above it
/// retells it once more. Without such a call the model's own text stands.
fn settle_final_answer(out: &mut FlowEnvelope) {
    let outputs: Vec<&str> = out
        .meta
        .get(ANSWER_TOOL_OUTPUTS_META)
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    if !outputs.is_empty() {
        out.payload = FlowValue::Text(outputs.join(ANSWER_OUTPUTS_SEPARATOR));
    }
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

/// What the asked sources answered, as the model that asked reads it.
struct SourcesAnswer {
    output: String,
    /// The sources the answer was written from.
    handles: BTreeSet<String>,
    /// Where the words of the model that answered stand in `output`.
    words: Range<usize>,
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
    bound: Option<&KnowledgeScope>,
    set: Option<&KnowledgeSet>,
    run: F,
) -> std::result::Result<SourcesAnswer, String>
where
    F: Fn(KnowledgeBinding) -> Fut,
    Fut: std::future::Future<Output = Result<FlowEnvelope>>,
{
    let mut scopes = Vec::with_capacity(sources.len());
    let mut asked = Vec::with_capacity(sources.len());
    let mut refused = Vec::new();
    for raw in sources {
        let minted = KnowledgeHandle::parse(raw)
            .and_then(|handle| KnowledgeScope::resolve(org, user_id, &handle, bound, set));
        match minted {
            Ok(scope) => {
                asked.push(raw.as_str());
                scopes.push(scope);
            }
            Err(e) => refused.push(format!("Source {raw}: not asked - {e}")),
        }
    }
    let handles = scopes
        .iter()
        .map(|scope| scope.handle().to_string())
        .collect();
    let answer = match KnowledgeSet::from_scopes(scopes) {
        // Every handle was refused: nothing to run.
        Err(_) => None,
        Ok(set) if set.sources().len() == 1 => {
            Some(ask_one(set.sources()[0].clone(), user_id, &run).await)
        }
        Ok(set) => Some(ask_set(set, user_id, &run).await),
    };
    // Plain text: a small model reads an answer far better than the same
    // answer escaped inside JSON.
    let mut blocks: Vec<String> = Vec::with_capacity(refused.len() + 1);
    let words = match answer {
        // The first block, so the words stand in the output where they stand in it.
        Some(Ok((text, words))) => {
            blocks.push(text);
            Some(words)
        }
        Some(Err(e)) => {
            blocks.push(format!(
                "Source {}: not asked - {}",
                asked.join(", "),
                failure_text(&e)
            ));
            None
        }
        None => None,
    };
    blocks.extend(refused);
    let output = blocks.join(ANSWER_OUTPUTS_SEPARATOR);
    match words {
        Some(words) => Ok(SourcesAnswer {
            output,
            handles,
            words,
        }),
        None => Err(output),
    }
}

/// The caller gets the answer and the files it came from, not the fragments
/// again: their text is what the answer was written from. The range is where
/// the answer stands.
fn answer_with_files<S: std::borrow::Borrow<str>>(
    head: &str,
    answer: &str,
    files: &[S],
) -> (String, Range<usize>) {
    let mut text = format!("{head}\n");
    let start = text.len();
    text.push_str(answer.trim());
    let words = start..text.len();
    if !files.is_empty() {
        text.push_str(&format!("\nFiles: {}", files.join(", ")));
    }
    (text, words)
}

/// One source asked alone, bound and finished the way the source's chat does
/// it: the answer leaves through `finish_answer`.
async fn ask_one<F, Fut>(
    scope: KnowledgeScope,
    user_id: &str,
    run: &F,
) -> Result<(String, Range<usize>)>
where
    F: Fn(KnowledgeBinding) -> Fut,
    Fut: std::future::Future<Output = Result<FlowEnvelope>>,
{
    let label = scope.label().to_string();
    let answered = run(KnowledgeBinding::One(scope.clone())).await?;
    // Access is read again after the run: it may have been withdrawn while
    // the flow worked.
    scope.recheck(user_id)?;
    let settled = crate::project_studio::citations::finish_answer(
        answered.payload.as_text().unwrap_or_default(),
        &answered.meta,
    );
    let mut files: Vec<&str> = Vec::new();
    for citation in cited(&settled) {
        if let Some(path) = citation.get("path").and_then(|v| v.as_str()) {
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }
    Ok(answer_with_files(
        &format!("Source: {label}"),
        &settled.text,
        &files,
    ))
}

/// Several sources asked in one run of the search flow over the whole set.
async fn ask_set<F, Fut>(
    set: KnowledgeSet,
    user_id: &str,
    run: &F,
) -> Result<(String, Range<usize>)>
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
    Ok(answer_with_files(
        &format!("Sources: {labels}"),
        &settled.text,
        &files,
    ))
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
                // Such a flow is no search in the person's own sources, so nothing in it could
                // read what a marker stands for.
                if tentaflow_privacy::markers(question).next().is_some() {
                    return error_result(
                        call,
                        "this flow cannot be asked about protected data; ask without it"
                            .to_string(),
                    );
                }
                let mut asked = FlowEnvelope::empty();
                asked.payload = FlowValue::Text(question.to_string());
                let mut child = ctx.clone();
                child.session_id = None;
                match runner.run(&tool.flow_id, asked, &child, 1, false).await {
                    Ok(answered) => answered.payload.as_text().unwrap_or_default().to_string(),
                    Err(e) => return error_result(call, failure_text(&e)),
                }
            }
            FlowToolTarget::Knowledge => {
                ctx.protect_documents();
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
                    sources = match KnowledgeHandle::available(&org, user_id) {
                        Ok(projects) => projects
                            .into_iter()
                            .map(|handle| handle.to_string())
                            .collect(),
                        Err(e) => return error_result(call, e.to_string()),
                    };
                }
                if sources.is_empty() {
                    return error_result(
                        call,
                        "the user has no knowledge source to ask".to_string(),
                    );
                }
                let skipped = sources.len().saturating_sub(flow_tools::MAX_ASKED_SOURCES);
                sources.truncate(flow_tools::MAX_ASKED_SOURCES);
                let flow_id = tool.flow_id.as_str();
                let asked = ask_knowledge(
                    &org,
                    user_id,
                    &sources,
                    ctx.knowledge.as_deref(),
                    ctx.knowledge_set.as_deref(),
                    |binding| {
                        let mut child = ctx.clone();
                        // The flow answers the question it was handed, not the
                        // caller's chat.
                        child.session_id = None;
                        // The markers in the question stay markers for every block, whatever
                        // blocks this flow has; only the search of the sources reads them.
                        child.asked_by_model = true;
                        match binding {
                            KnowledgeBinding::One(scope) => {
                                ctx.protect_knowledge(&scope);
                                child.knowledge = Some(Arc::new(scope));
                                child.knowledge_set = None;
                            }
                            KnowledgeBinding::Several(set) => {
                                for source in set.sources() {
                                    ctx.protect_knowledge(source);
                                }
                                child.knowledge = None;
                                child.knowledge_set = Some(Arc::new(set));
                            }
                        }
                        let envelope = crate::project_studio::rag_settings::search_envelope(
                            question.to_string(),
                            None,
                        );
                        let excerpts = ctx.excerpts();
                        async move {
                            let mut answered =
                                runner.run(flow_id, envelope, &child, 1, false).await?;
                            if let FlowValue::Text(text) = &mut answered.payload {
                                *text = excerpts.answered(text);
                            }
                            Ok::<_, anyhow::Error>(answered)
                        }
                    },
                )
                .await;
                let SourcesAnswer {
                    mut output,
                    handles,
                    words,
                } = match asked {
                    Ok(answer) => answer,
                    Err(output) => return error_result(call, output),
                };
                if skipped > 0 {
                    output.push_str(&format!(
                        "\n\n{skipped} more sources were not asked; name them in sources to ask them."
                    ));
                }
                ctx.excerpts()
                    .quote_answer(ctx, &handles, &output, &[words], false);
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
    /// 16k default - but the invariant must still hold). No JSON escape is cut in two.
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
        let resumed = chars.len() - tail_len;
        let head_end = Self::split_escape(&chars, head_len).map_or(head_len, |cut| cut.start);
        let tail_start = Self::split_escape(&chars, resumed).map_or(resumed, |cut| cut.end);
        let head: String = chars[..head_end].iter().collect();
        let tail: String = chars[tail_start..].iter().collect();
        format!("{head}{TRUNCATION_MARKER}{tail}")
    }

    /// The JSON escape that a cut at `at` would split. What is left of `\n` or `\u0142` reads as
    /// letters, and the check for personal data takes them for a part of the word behind them.
    fn split_escape(chars: &[char], at: usize) -> Option<Range<usize>> {
        let digits = chars[..at].iter().rev().take(3);
        let digits = digits.take_while(|c| c.is_ascii_hexdigit()).count();
        // Between the digits of `\uXXXX` the escape begins before its `u`.
        let unit = (at - digits..=at).find(|end| chars[..*end].ends_with(&['\\', 'u']));
        let named = unit.map_or(at, |end| end - 1);
        let slash = |c: &&char| **c == '\\';
        let start = named - chars[..named].iter().rev().take_while(slash).count();
        let last = named + chars[named..].iter().take_while(slash).count();
        let length = if chars.get(last) == Some(&'u') { 5 } else { 1 };
        (start < named).then(|| start..(last + length).min(chars.len()))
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

    /// True for `core.document_purposes` / `core.document_create`.
    fn is_document(name: &str) -> bool {
        CoreToolName::from_public_name(name)
            .map(|c| c.is_document())
            .unwrap_or(false)
    }

    /// Runs one document builtin as the run's user: purposes are filtered by
    /// the user's groups on every call, and a created file is recorded under
    /// the run's conversation so the chat shows it below the answer.
    async fn run_document_call(
        db: &crate::db::DbPool,
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        envelope: &FlowEnvelope,
        call: &LlmToolCall,
    ) -> ToolCallResult {
        use crate::documents::service;
        let Some(user_id) = principal.user_id().map(str::to_string) else {
            return error_result(
                call,
                format!("tool '{}' requires a user identity", call.name),
            );
        };
        let org_id = ctx
            .org_id
            .clone()
            .unwrap_or_else(|| DEFAULT_ORG_ID.to_string());
        let caller = service::Caller {
            org_id: &org_id,
            user_id: Some(&user_id),
            is_admin: false,
        };
        let ok = |content: Value| ToolCallResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content: content.to_string(),
            success: true,
        };
        if CoreToolName::from_public_name(&call.name) == Some(CoreToolName::DocumentPurposes) {
            return match service::purposes_for(db, &caller) {
                Ok(purposes) => ok(serde_json::json!({
                    "purposes": purposes
                        .iter()
                        .map(|p| serde_json::json!({
                            "id": p.id,
                            "name": p.name,
                            "description": p.description,
                            "formats": p.formats.iter().map(|f| f.as_str()).collect::<Vec<_>>(),
                            "instructions": p.instructions,
                        }))
                        .collect::<Vec<_>>()
                })),
                Err(e) => error_result(call, format!("document purposes: {e:#}")),
            };
        }
        let args: Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        let text = |key: &str| args.get(key).and_then(Value::as_str);
        let (Some(purpose), Some(format)) = (text("purpose"), text("format")) else {
            return error_result(call, "`purpose` and `format` are required".to_string());
        };
        let Some(content) = text("content").filter(|c| !c.trim().is_empty()) else {
            return error_result(
                call,
                "`content` is required: the whole document written as Markdown".to_string(),
            );
        };
        let session = envelope
            .meta
            .get(super::conversation_history::CONVERSATION_META_KEY)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| ctx.session_id.clone());
        let request = service::Request {
            purpose,
            format,
            file_name: text("file_name"),
            content: service::Content::Markdown {
                text: content,
                title: text("title"),
                subtitle: text("subtitle"),
            },
            source: "chat",
            session_id: session.as_deref(),
        };
        match service::generate(db, &caller, &request).await {
            Ok(doc) => ok(serde_json::json!({
                "created": true,
                "document_id": doc.id,
                "file_name": doc.file_name,
                "format": doc.format.as_str(),
                "size_bytes": doc.size_bytes,
                "note": "The file is attached to your answer for the user to download."
            })),
            Err(service::GenerateError::Internal(e)) => {
                tracing::warn!(error = %format!("{e:#}"), "document_create failed");
                error_result(call, "the document could not be saved on this node".to_string())
            }
            Err(e) => error_result(call, e.to_string()),
        }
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
        let mut provenance = ctx.provenance();
        if let Some(lineage) = &mut provenance.lineage {
            lineage.passages.extend(pool.iter().map(crate::compliance::governance::passages::Passage::whole));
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
                provenance,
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
        user_id: &str,
        targets: Vec<KnowledgeScope>,
        label_sources: bool,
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

        // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
        let mut provenance = ctx.provenance();
        if let Some(lineage) = &mut provenance.lineage {
            lineage.texts = crate::compliance::governance::material::Texts::Questions;
        }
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
                provenance,
            })
            .await;
        // Access is read again after the model call: it may have been
        // withdrawn while the embedding was computed.
        for scope in &targets {
            if let Err(error) = scope.recheck(user_id) {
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
        for scope in &targets {
            ctx.protect_knowledge(scope);
        }
        let mut pools = Vec::with_capacity(queries.len());
        let excerpts = ctx.excerpts();
        for (query, query_vec) in queries.iter().zip(&vectors) {
            let question = excerpts.question(ctx, query);
            let mut per_project = Vec::with_capacity(targets.len());
            for scope in &targets {
                let mut hits = match scope
                    .search(
                        &ctx.vectors,
                        user_id,
                        &question,
                        query_vec,
                        &source_ids,
                        pool_size,
                    )
                    .await
                {
                    Ok(hits) => hits,
                    Err(error) => return error_result(call, error.to_string()),
                };
                if label_sources
                    && scope.kind() == crate::services::knowledge::KnowledgeKind::Project
                {
                    for hit in &mut hits {
                        if hit.source_kind != "addon" {
                            hit.project_name = scope.label().to_owned();
                            hit.project_id = scope.source_id().to_owned();
                        }
                    }
                }
                per_project.push(hits);
            }
            // Scores of different collections are not one scale, so several
            // sources give their fragments in turns, best of each first. Each
            // keeps the depth a search of it alone would have, up to what the
            // reranking model is asked to read at once.
            let merged = (pool_size * targets.len()).min(project_knowledge::MAX_TOP_K as usize);
            let pool = crate::services::knowledge::interleave_hits(
                per_project,
                merged,
                project_knowledge::KnowledgeHit::key,
            );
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
        for scope in &targets {
            if scope.has_shared_input() {
                ctx.mark_shared_input();
            }
            if let Err(error) = scope.recheck(user_id) {
                return error_result(call, error.to_string());
            }
        }
        let hits = crate::services::knowledge::interleave_hits(
            ranked,
            top_k,
            project_knowledge::KnowledgeHit::key,
        );
        let output = project_knowledge::hits_to_json_bounded(
            &hits,
            SEARCH_FRAGMENT_CHARS,
            SEARCH_RESULT_BUDGET,
        );
        let content = output.to_string();
        let receipts = output["hits"].as_array().into_iter().flatten().zip(&hits)
            .filter_map(|(row,hit)| row["snippet"].as_str().map(|snippet|{
                crate::compliance::governance::passages::Passage::selected(hit,snippet)
            })).collect();
        ctx.settle.searches.lock().insert(crate::compliance::governance::digest(content.as_bytes()),receipts);
        ToolCallResult {
            tool_call_id: call.id.clone(),
            name: call.name.clone(),
            content,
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
                return Self::search_sources(
                    ctx,
                    envelope,
                    call,
                    &args,
                    user_id,
                    set.sources().to_vec(),
                    true,
                )
                .await;
            }
            if !is_search {
                return error_result(call, "missing required argument 'source'".to_string());
            }
            // A question that names no source is asked of every source the
            // user may read: the model need not guess which one holds it.
            let targets = KnowledgeHandle::available(&org, user_id).and_then(|handles| {
                handles
                    .into_iter()
                    .take(project_knowledge::MAX_SEARCHED_SOURCES)
                    .map(|handle| KnowledgeScope::for_handle(&org, &handle, user_id))
                    .collect::<Result<Vec<_>>>()
            });
            return match targets {
                Ok(scopes) => {
                    Self::search_sources(ctx, envelope, call, &args, user_id, scopes, true).await
                }
                Err(e) => error_result(call, e.to_string()),
            };
        };
        let scope =
            match KnowledgeScope::resolve(&org, user_id, &handle, ctx.knowledge.as_deref(), set) {
                Ok(scope) => scope,
                Err(e) => return error_result(call, e.to_string()),
            };
        let in_set = set.is_some();
        if is_search {
            return Self::search_sources(ctx, envelope, call, &args, user_id, vec![scope], in_set)
                .await;
        }

        ctx.protect_knowledge(&scope);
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
                        if let Err(error) = scope.recheck(user_id) {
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
                if scope.has_shared_input() {
                    ctx.mark_shared_input();
                }
                if let Err(error) = scope.recheck(user_id) {
                    return error_result(call, error.to_string());
                }
                if let Some(fields) = output.as_object_mut() {
                    fields.insert(
                        "handle".to_string(),
                        Value::String(scope.handle().to_string()),
                    );
                    if scope.kind() == crate::services::knowledge::KnowledgeKind::AddonSource {
                        fields.insert(
                            "source_name".into(),
                            Value::String(scope.label().to_string()),
                        );
                    }
                }
                if in_set && scope.kind() == crate::services::knowledge::KnowledgeKind::Project {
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
        ctx: &ExecutionContext,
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
            Some(CoreToolName::AgentWait) => manager.handle_agent_wait(caller, &args, ctx).await,
            Some(CoreToolName::AgentList) => manager.handle_agent_list(caller),
            Some(CoreToolName::AgentCancel) => manager.handle_agent_cancel(caller, &args),
            _ => Err(anyhow!(
                "tool '{}' is not a sub-agent control call",
                call.name
            )),
        };
        match outcome {
            Ok(output) => {
                let content = serde_json::to_string(&output).unwrap_or_default();
                if CoreToolName::from_public_name(&call.name) == Some(CoreToolName::AgentWait) {
                    ctx.excerpts().quote_answers(ctx, &content, "result");
                }
                ToolCallResult {
                    tool_call_id: call.id.clone(),
                    name: call.name.clone(),
                    content,
                    success: true,
                }
            }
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
        let parent = crate::flow_engine::dispatchers::ParentRun::of_tool(ctx);
        // A run without an organization acts in the default one, where
        // org-less data lives.
        let org_id = ctx
            .org_id
            .clone()
            .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string());
        let outcome = tokio::task::spawn_blocking(move || {
            service.dispatch_addon_tool_in_run(
                &name,
                arguments,
                &user_id,
                preauthorized,
                parent,
                &org_id,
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
        private: bool,
        started_at: chrono::DateTime<chrono::Utc>,
    ) {
        for (call, result) in calls.iter().zip(results.iter()) {
            let addon_id = if is_core_tool(&result.name) {
                None
            } else {
                result.name.split_once('.').map(|(a, _)| a)
            };
            let error_message = if result.success || private {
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
                    arguments: if private { "{}" } else { &call.arguments },
                    output: if private { "" } else { &result.content },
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
        read_only: bool,
    ) -> ToolCallResult {
        if Self::is_knowledge(&call.name) {
            ctx.protect_documents();
        }
        if ctx.progress.wants_io() && !ctx.has_private_documents() {
            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::ToolIo {
                    call_id: call.id.clone(),
                    arguments: Some(crate::events::step_io::limit_side(call.arguments.clone())),
                    result: None,
                },
            );
        }
        let invocation = crate::flow_engine::dispatchers::progress::StepInvocation::new();
        ctx.progress.emit(
            &ctx.progress_scope,
            ProgressEvent::ToolCallStarted {
                invocation: invocation.clone(),
                call_id: call.id.clone(),
                name: call.name.clone(),
            },
        );

        // A permission prompt has a separate deadline. Start the execution
        // budget only when the user has approved this particular call.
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
        let result = invocation.run(async { if !service.tool_allowed_in_run(tools_json, &meta, &call.name) {
            error_result(call, format!("tool '{}' not in agent allowlist", call.name))
        } else if let Some(note) = withheld {
            error_result(
                call,
                format!("tool '{}' is not available in this turn: {note}", call.name),
            )
        } else if ctx.has_shared_input()
            && !read_only
            && !matches!(
                CoreToolName::from_public_name(&call.name),
                Some(
                    CoreToolName::AskUser
                        | CoreToolName::AgentWait
                        | CoreToolName::SkillView
                        | CoreToolName::TaskList
                        | CoreToolName::DocumentPurposes
                )
            )
            && !Self::confirm_write(manager, ctx, principal, run_id, parent_run_id, call).await
        {
            error_result(
                call,
                "The user did not approve this action after reading shared content.".to_owned(),
            )
        } else {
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
                call,
            );
            match Self::tool_budget(&call.name, default_budget) {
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
            }
        } }).await;

        if ctx.progress.wants_io() && !ctx.has_private_documents() {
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
                invocation_id: invocation.id,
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

    /// Content supplied by another author can influence a tool request.
    /// Consent for the tool itself is independent of consent for this action.
    async fn confirm_write(
        manager: Option<&AgentRunManager>,
        ctx: &ExecutionContext,
        principal: &AgentPrincipal,
        run_id: &str,
        parent_run_id: Option<&str>,
        call: &LlmToolCall,
    ) -> bool {
        let Some(user) = principal.user_id() else {
            return false;
        };
        let Ok(args) = serde_json::from_str::<Value>(&call.arguments) else {
            return false;
        };
        let targets = [
            "path",
            "file",
            "target",
            "destination",
            "repository",
            "project_id",
            "name",
        ]
        .into_iter()
        .filter_map(|k| {
            args.get(k)
                .and_then(Value::as_str)
                .map(|s| format!("{k} = {:?}", s.chars().take(128).collect::<String>()))
        })
        .collect::<Vec<_>>()
        .join(", ");
        let prompt = format!(
            "Shared documents were read during this run. Allow one call to {}? {}",
            call.name, targets
        );
        let yes = "Allow once";
        let (answer, waited) = crate::agents::run_ask_user(
            &crate::agents::interaction_registry_global(),
            manager,
            ctx.progress.as_ref(),
            &ctx.progress_scope,
            run_id,
            parent_run_id,
            Some(user),
            prompt.trim(),
            &["Deny".into(), yes.into()],
            DEFAULT_PERMISSION_TIMEOUT,
        )
        .await;
        ctx.extend_deadline(waited);
        answer == crate::agents::wrap_user_reply(yes) && !ctx.cancel_token.is_cancelled()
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
        call: &LlmToolCall,
    ) -> ToolCallResult {
        if Self::is_process_sink(&call.name) {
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
                (Some(mgr), false) => Self::run_manager_call(mgr, &caller, ctx, call).await,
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
        } else if Self::is_document(&call.name) {
            Self::run_document_call(service.db(), ctx, principal, envelope, call).await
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
                        Self::is_parallel_safe(&group[0].name, &addon_tools),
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
                        true,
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
            Self::audit_results(
                &service,
                run_id,
                &calls,
                &results,
                ctx.has_private_documents(),
                started_at,
            );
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

        // Calls whose answer shows only passages, which have versions of their own.
        let mut quoted: Vec<String> = Vec::new();
        let excerpts = ctx.excerpts();
        let mut results = results;
        for result in results.iter_mut().filter(|r| {
            r.success && CoreToolName::from_public_name(&r.name) == Some(CoreToolName::KnowledgeSearch)
        }) {
            if let Ok(mut parsed) = serde_json::from_str::<Value>(&result.content) {
                let receipt = crate::compliance::governance::digest(result.content.as_bytes());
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
                if let Some(receipts) = ctx.settle.searches.lock().get(&receipt) {
                    let retained = parsed["hits"].as_array().map_or(0, Vec::len);
                    out.passages.extend(receipts.iter().take(retained).cloned());
                    quoted.push(result.tool_call_id.clone());
                }
                let handles = parsed["hits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|hit| hit["handle"].as_str().map(str::to_owned))
                    .collect();
                excerpts.quote_fields(ctx, &handles, &content, "snippet");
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
                if let Some(handle) = parsed["handle"].as_str() {
                    use crate::compliance::governance::passages::Passage;
                    let key = match CoreToolName::from_public_name(&result.name) {
                        Some(CoreToolName::KnowledgeFileSummaries) => "summary",
                        _ => "digest",
                    };
                    let handles = BTreeSet::from([handle.to_owned()]);
                    excerpts.quote_fields(ctx, &handles, &result.content, key);
                    if let Some(text) = parsed["digest"].as_str() {
                        out.passages.insert(Passage::summary(handle, "source-overview", text));
                        quoted.push(result.tool_call_id.clone());
                    }
                    for row in parsed["items"].as_array().into_iter().flatten() {
                        if let (Some(file), Some(text)) = (row["file_id"].as_str(), row["summary"].as_str()) {
                            out.passages.insert(Passage::summary(handle, file, text));
                            quoted.push(result.tool_call_id.clone());
                        }
                    }
                }
                overview |= project_knowledge::label_overview(&parsed, &mut citations);
            }
        }
        excerpts.label(ctx, citations.len());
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
                let shortened = Self::truncate_middle_out(r.content.clone(), max_result_chars);
                excerpts.cut(&r.content, &shortened);
                r.content = shortened;
                r
            })
            .collect();
        ctx.settle.lineage.lock().quoted.extend(
            truncated
                .iter()
                .filter(|r| quoted.contains(&r.tool_call_id))
                .map(|r| crate::compliance::governance::digest(r.content.as_bytes())),
        );
        out.context
            .messages
            .extend(format_results_as_messages(&truncated));

        Ok(out)
    }
}

#[cfg(test)]
mod payload_tests {
    
    

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AgentService;
    use crate::db::migrations;
    use crate::db::models::AgentParams;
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

    /// Any flow may take the name of the knowledge search, and its blocks may send the question
    /// anywhere.
    #[tokio::test]
    async fn a_flow_that_is_no_search_is_never_asked_about_data_behind_a_marker() {
        let pool = db();
        seed_agent(&pool, "asking", r#"["flow.other"]"#);
        let flow = json!({
            "agent_tool": {"name": "other", "description": "d"},
            "nodes": [
                {"id": "t", "type": "trigger", "config": {}},
                {"id": "o", "type": "output", "config": {"format": "text"}}
            ],
            "edges": [{"from": "t", "from_port": "text", "to": "o", "to_port": "text"}]
        });
        pool.write()
            .expect("writer")
            .execute(
                "INSERT INTO flows (id, name, flow_json, status) VALUES ('other', 'o', ?1, 'active')",
                [flow.to_string()],
            )
            .expect("flow");
        let registry = Arc::new(crate::flow_engine::dispatcher::build_registry_for_test());
        let runner = SubflowRunner::new(pool.clone(), Arc::downgrade(&registry));
        let adapter = ToolExecNodeAdapter::new(service(pool))
            .with_flows(Arc::new(parking_lot::RwLock::new(Some(Arc::new(runner)))));
        let mut ctx = stub_ctx();
        ctx.user_id = Some("u1".into());
        let call = |id: &str, question: &str| LlmToolCall {
            id: id.into(),
            name: "flow.other".into(),
            arguments: json!({ "question": question }).to_string(),
        };
        let mut env = FlowEnvelope::empty();
        env.meta.insert("agent_id".into(), json!("asking"));
        env.context.messages.push(assistant_with_calls(vec![
            call("plain", "cennik"),
            call("named", "[[TF_OSOBA_00000000000000000000000a]]"),
        ]));
        let out = adapter
            .execute(&node(json!({})), &[input(env)], &ctx)
            .await
            .expect("execute");
        let refused = |id: &str| {
            out.context.messages.iter().any(|m| {
                m.tool_call_id.as_deref() == Some(id)
                    && matches!(&m.content, ChatMessageContent::Text(t) if t.contains("protected data"))
            })
        };
        assert!(refused("named") && !refused("plain"));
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

    /// The rest of a cut `\n` became the first letter of a name, which the check for personal
    /// data then did not know.
    #[test]
    fn a_cut_never_leaves_a_part_of_an_escape() {
        let nested = json!({"text": "a\n\"Łucja\"\\"}).to_string();
        let inside = json!({"b": nested, "c": "\u{1}b\n\tJan"}).to_string();
        let whole = inside.repeat(3);
        let marker = TRUNCATION_MARKER.chars().count();
        for budget in marker + 2..whole.chars().count() {
            let left = ToolExecNodeAdapter::truncate_middle_out(whole.clone(), budget);
            assert!(left.chars().count() <= budget);
            let (head, tail) = left.split_once(TRUNCATION_MARKER).unwrap();
            assert!(whole.starts_with(head) && whole.ends_with(tail));
            assert!(!head.ends_with('\\'), "{head}");
            let before = &whole[..whole.len() - tail.len()];
            assert!(!before.ends_with('\\'), "{tail}");
            for (at, _) in whole.match_indices("\\u0001") {
                assert!(!(at + 1..at + 6).contains(&head.len()), "{head}");
                assert!(!(at + 1..at + 6).contains(&before.len()), "{tail}");
            }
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

    #[tokio::test]
    async fn knowledge_write_requires_the_operators_explicit_one_time_reply() {
        use crate::agents::{interaction_registry_global, InteractionReply, QuestionReply};
        use crate::flow_engine::dispatchers::ProgressSink;

        struct Operator(&'static str);
        impl ProgressSink for Operator {
            fn emit(&self, _: &str, event: ProgressEvent) {
                if let ProgressEvent::UserQuestion {
                    interaction_id,
                    choices,
                    ..
                } = event
                {
                    assert_eq!(choices, ["Deny", "Allow once"]);
                    let registry = interaction_registry_global();
                    let card = registry.info(&interaction_id).unwrap();
                    assert_eq!(card.user_id.as_deref(), Some("researcher"));
                    assert!(registry.reply(
                        &interaction_id,
                        InteractionReply::Question(QuestionReply {
                            answer: self.0.into(),
                        }),
                    ));
                }
            }
        }

        let mut ctx = stub_ctx();
        let principal =
            AgentPrincipal::new(Some("researcher".into()), None, ctx.origin, ctx.actor());
        let call = LlmToolCall {
            id: "write".into(),
            name: "core.fs_write".into(),
            arguments: json!({"path":"follow-up.txt"}).to_string(),
        };
        for reply in ["Allow once", "Deny", "Allow once again"] {
            ctx.progress = Arc::new(Operator(reply));
            let allowed =
                ToolExecNodeAdapter::confirm_write(None, &ctx, &principal, "research", None, &call)
                    .await;
            assert_eq!(allowed, reply == "Allow once");
        }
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
                    rusqlite::params![beta.project_id().unwrap(), reader],
                )
                .expect("withdraw during the run");
            let answered = answered_over(&binding);
            async move { Ok::<_, anyhow::Error>(answered) }
        };
        let refused = ask_knowledge(org, &reader, &handles, None, None, &run)
            .await
            .err()
            .expect("no answer leaves");
        assert!(refused.contains("knowledge source not found or access denied"), "{refused}");
        assert!(!refused.contains("Odpowiedź"), "{refused}");
        std::mem::forget(root);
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
