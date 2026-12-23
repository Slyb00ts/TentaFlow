// ===== File: flow_engine/node_adapters/tentagraf_openie.rs - TentaGraf entity and triple extraction per stored fragment =====
//
// Stands behind `store` in the ingest flow and reads the fragments `store`
// has just written (same `ref_id` as their dense/BM25 vectors). For each one
// it asks the model for the named entities, then for the triples between
// them, through `services::tentagraf::openie`, which caches every answer by
// fragment text and extractor identity - a re-ingest of unchanged text calls
// no model. The answers ride on the fragments to `tentagraf_build`.
//
// Behind `store` and not beside it on purpose: the executor aborts every
// branch at the first failing block, so a graph branch running in parallel
// could cut the vector write short. Here dense and BM25 are already stored
// when the first model call starts.
//
// Runs only when the run may write the graph of its knowledge source (a
// project ingest, or a build of the graph of an indexed file, which hands the
// stored fragments over in the place of `store`) and `tentagraf_enabled` is
// not explicitly false. Otherwise the envelope passes untouched: not one model
// call, not one write.

use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::{json, Value};

use crate::flow_engine::envelope::{ChatMessage, FinishReason, FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::model_call::{self, ChatCall};
use crate::flow_engine::node_adapters::{
    block_agent_named, knowledge_model, setting_usize, BlockAgent,
};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::knowledge::{KnowledgeAccess, KnowledgeScope};
use crate::services::tentagraf::openie::{self, Extraction, Extractor, OpenIeSettings, StepPrompt};
use crate::services::tentagraf::{
    fragment_call_error, prompts, ChatModel, ChatReply, ChatRequest, ChatRole, OpenIeStep,
};

pub const NODE_TYPE: &str = "tentagraf_openie";

/// Envelope key of the TentaGraf switch a caller sends with an ingest (a
/// project's `graph_extraction` setting). Absent means ON.
pub const META_TENTAGRAF_ENABLED: &str = "tentagraf_enabled";

/// Chat alias used when nothing more specific names a model.
pub const DEFAULT_CHAT_MODEL: &str = "rag-llm";

/// Default deadline of one model call (seconds). A reasoning model thinks
/// through most of a 16000-token answer limit before it answers.
pub(crate) const DEFAULT_CALL_TIMEOUT_SECS: usize = 1000;

/// Whether TentaGraf is switched on for this run: the block's own config
/// first, then the envelope, then on.
pub(crate) fn tentagraf_enabled(node: &FlowNode, envelope: &FlowEnvelope) -> bool {
    node.config
        .get(META_TENTAGRAF_ENABLED)
        .and_then(|v| v.as_bool())
        .or_else(|| {
            envelope
                .meta
                .get(META_TENTAGRAF_ENABLED)
                .and_then(|v| v.as_bool())
        })
        .unwrap_or(true)
}

/// The knowledge source of the run when it may write its graph. A chat holds
/// its source read-only and an addon run has none, so neither builds a graph.
pub(crate) fn graph_source(ctx: &ExecutionContext) -> Option<&KnowledgeScope> {
    ctx.knowledge
        .as_deref()
        .filter(|source| source.access() != KnowledgeAccess::Read)
}

/// The document the run writes: the one Core bound the run to, else the
/// block's own `doc_id`, else the one the envelope carries (the
/// `source_files.file_id` of a project file).
pub(crate) fn document_id(
    source: &KnowledgeScope,
    node: &FlowNode,
    envelope: &FlowEnvelope,
    block: &str,
) -> Result<String> {
    if let Some(doc) = source.addon_ingest() {
        return Ok(doc.doc_id.clone());
    }
    if let Some(reading) = source.graph_reading() {
        return Ok(reading.file.file_id.clone());
    }
    node.config
        .get("doc_id")
        .and_then(|v| v.as_str())
        .or_else(|| envelope.meta.get("doc_id").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("{block}: no 'doc_id' (node config or envelope meta)"))
}

/// The fragments `store` passed on, in document order.
pub(crate) fn fragments(envelope: &FlowEnvelope, block: &str) -> Result<Vec<Value>> {
    let FlowValue::Json(payload) = &envelope.payload else {
        return Err(anyhow!(
            "{block}: payload must be the Json output of `store`, got {}",
            envelope.payload.kind()
        ));
    };
    payload
        .get("fragments")
        .and_then(|v| v.as_array())
        .cloned()
        .ok_or_else(|| {
            anyhow!("{block}: input has no 'fragments' - the block must follow `store`")
        })
}

/// The model one step calls, as named and as resolved.
#[derive(Debug, Clone)]
pub(crate) struct StepModel {
    /// Name the request carries (an alias or a model).
    pub request: String,
    pub reasoning_effort: Option<String>,
}

/// First of: pinned on the block, the agent's own, the knowledge source's
/// (when the block asks for it), the block's fallback, the platform alias.
pub(crate) fn pick_model(
    pinned: Option<&str>,
    agent: &BlockAgent,
    knowledge: Option<&str>,
    fallback: Option<&str>,
) -> String {
    pinned
        .or(agent.model.as_deref())
        .or(knowledge)
        .or(fallback)
        .unwrap_or(DEFAULT_CHAT_MODEL)
        .to_string()
}

/// The model `name` stands for: the target of an active alias, else the name.
/// The extractor identity uses it, so two aliases of one model share the
/// cache and an alias pointed at another model does not.
pub(crate) fn target_model(name: &str) -> String {
    crate::db::global_pool()
        .and_then(|pool| crate::db::repository::model_alias_target(&pool, name).ok())
        .unwrap_or_else(|| name.to_string())
}

/// One OpenIE step from its agent: the agent's prompt, examples, sampling and
/// answer limit, falling back to the built-in prompt when the agent has none.
pub(crate) fn step_prompt(agent: &BlockAgent, model: &str, built_in: &str) -> StepPrompt {
    StepPrompt {
        system: agent.prompt.clone().unwrap_or_else(|| built_in.to_string()),
        examples: agent.examples.clone(),
        model: target_model(model),
        // Extraction is a reading task: sampling would turn one document into
        // a different graph on every ingest.
        temperature: Some(agent.temperature.unwrap_or(0.0)),
        max_tokens: agent.max_tokens,
    }
}

/// The factory configuration of a step, used when the block names no agent:
/// the built-in prompt with its one-shot example, sampling off, the answer
/// limit of the reference extraction.
pub(crate) fn factory_agent(step: OpenIeStep) -> BlockAgent {
    let (system, user, answer, max_tokens) = match step {
        OpenIeStep::Ner => (
            prompts::NER_SYSTEM_PROMPT,
            prompts::ner_user_turn(prompts::EXAMPLE_FRAGMENT),
            prompts::NER_EXAMPLE_ANSWER,
            openie::NER_MAX_TOKENS,
        ),
        OpenIeStep::Triples => (
            prompts::TRIPLES_SYSTEM_PROMPT,
            prompts::triples_user_turn(prompts::EXAMPLE_FRAGMENT, prompts::EXAMPLE_ENTITIES),
            prompts::TRIPLES_EXAMPLE_ANSWER,
            openie::TRIPLES_MAX_TOKENS,
        ),
    };
    BlockAgent {
        prompt: Some(system.to_string()),
        temperature: Some(0.0),
        max_tokens: Some(max_tokens),
        examples: vec![openie::Example {
            user,
            assistant: answer.to_string(),
        }],
        ..BlockAgent::default()
    }
}

/// The agent a step names in `key`; none named means the factory step.
fn step_agent(node: &FlowNode, key: &str, step: OpenIeStep) -> Result<BlockAgent> {
    match setting_str(node, key) {
        Some(agent_id) => block_agent_named(NODE_TYPE, agent_id),
        None => Ok(factory_agent(step)),
    }
}

/// The extractor of two agents with the models their steps call.
pub(crate) fn extractor(
    ner_agent: &BlockAgent,
    ner_model: &str,
    triple_agent: &BlockAgent,
    triple_model: &str,
) -> Extractor {
    Extractor {
        ner: step_prompt(ner_agent, ner_model, prompts::NER_SYSTEM_PROMPT),
        triples: step_prompt(triple_agent, triple_model, prompts::TRIPLES_SYSTEM_PROMPT),
    }
}

/// The JSON a fragment carries to `tentagraf_build`.
pub(crate) fn extraction_json(extractor_id: &str, extraction: &Extraction) -> Value {
    json!({
        "extractor_id": extractor_id,
        "state": extraction.state.as_str(),
        "entities": extraction.entities,
        "triples": extraction.triples,
    })
}

/// Chat messages of one OpenIE call.
pub(crate) fn messages(request: &ChatRequest<'_>) -> Vec<ChatMessage> {
    request
        .turns
        .iter()
        .map(|turn| match turn.role {
            ChatRole::System => ChatMessage::system(turn.content.as_str()),
            ChatRole::User => ChatMessage::user(turn.content.as_str()),
            ChatRole::Assistant => ChatMessage::assistant(turn.content.as_str()),
        })
        .collect()
}

/// Step id of one call on the Events log: `<block>/<ner|triples>#<fragment>`,
/// with the attempt appended for the repair call.
pub(crate) fn call_id(block_id: &str, request: &ChatRequest<'_>) -> String {
    let base = format!("{block_id}/{}#{}", request.step.as_str(), request.fragment);
    if request.attempt == 0 {
        base
    } else {
        format!("{base}.{}", request.attempt)
    }
}

/// The run's model dispatcher as a TentaGraf chat model: every call is a step
/// on the Events log with its own deadline. A call that times out or fails on
/// its own costs only its fragment (counted unreadable); an outage or a
/// stopped run still fails the block, so the ingest waits and retries.
struct FlowChatModel<'a> {
    node: &'a FlowNode,
    envelope: &'a FlowEnvelope,
    ctx: &'a ExecutionContext,
    ner: StepModel,
    triples: StepModel,
    timeout: Duration,
}

#[async_trait]
impl ChatModel for FlowChatModel<'_> {
    async fn chat(&self, request: ChatRequest<'_>) -> Result<ChatReply> {
        let model = match request.step {
            OpenIeStep::Ner => &self.ner,
            OpenIeStep::Triples => &self.triples,
        };
        let call = ChatCall {
            model: model.request.clone(),
            temperature: request.prompt.temperature,
            max_tokens: request.prompt.max_tokens,
            reasoning_effort: model.reasoning_effort.clone(),
            timeout: self.timeout,
            task_kind: Some(crate::services::tentagraf::TASK_KIND),
        };
        if let Some(scope) = &self.ctx.knowledge {
            if let Some(doc) = scope.addon_ingest() {
                crate::services::knowledge::addon_index::charge_extraction(scope.org_id(), doc)?;
            }
            // Fragments read back from the index may take hours of calls, and none may follow a
            // new reading of the file or the withdrawal of the initiator's access.
            if let Some(reading) = scope.graph_reading() {
                reading.check()?;
            }
        }
        let response = model_call::chat(
            self.node,
            self.envelope,
            self.ctx,
            call_id(&self.node.id, &request),
            request.step.as_str(),
            &call,
            messages(&request),
        )
        .await
        .map_err(|e| fragment_call_error(e, model_call::run_stopped(self.ctx)))?;
        Ok(ChatReply {
            text: response.content,
            truncated: response.finish_reason == FinishReason::Length,
        })
    }
}

fn setting_str<'a>(node: &'a FlowNode, key: &str) -> Option<&'a str> {
    node.config
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

pub struct TentaGrafOpenIeNodeAdapter;

impl TentaGrafOpenIeNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn settings(node: &FlowNode) -> OpenIeSettings {
        let defaults = OpenIeSettings::default();
        OpenIeSettings {
            concurrency: setting_usize(node, "concurrency", defaults.concurrency, 1, 8),
            max_items: setting_usize(node, "max_items", defaults.max_items, 1, 2048),
            max_element_chars: setting_usize(
                node,
                "max_element_chars",
                defaults.max_element_chars,
                20,
                1000,
            ),
            unreadable_limit: node
                .config
                .get("unreadable_limit")
                .and_then(|v| v.as_f64())
                .map(|v| v.clamp(0.0, 1.0))
                .unwrap_or(defaults.unreadable_limit),
        }
    }
}

impl Default for TentaGrafOpenIeNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for TentaGrafOpenIeNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Json)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Json)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("{NODE_TYPE}: missing input edge"))?;
        let envelope = &input.envelope;
        let mut out = (**envelope).clone();
        if !tentagraf_enabled(node, envelope) {
            return Ok(out);
        }
        let Some(source) = graph_source(ctx) else {
            return Ok(out);
        };

        if source
            .addon_ingest()
            .is_some_and(|doc| !doc.extract_graph())
        {
            return Ok(out);
        }
        let doc_id = document_id(source, node, envelope, NODE_TYPE)?;
        let mut fragments = fragments(envelope, NODE_TYPE)?;
        let texts = fragments
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.get("text")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .ok_or_else(|| anyhow!("{NODE_TYPE}: fragment {i} has no text"))
            })
            .collect::<Result<Vec<_>>>()?;

        let ner_agent = step_agent(node, "ner_agent_id", OpenIeStep::Ner)?;
        let triple_agent = step_agent(node, "triple_agent_id", OpenIeStep::Triples)?;
        let knowledge = knowledge_model(node, ctx);
        let fallback = setting_str(node, "model_fallback");
        let pinned = setting_str(node, "model");
        let ner_model = pick_model(pinned, &ner_agent, knowledge, fallback);
        let triple_model = pick_model(pinned, &triple_agent, knowledge, fallback);
        let extractor = extractor(&ner_agent, &ner_model, &triple_agent, &triple_model);
        let model = FlowChatModel {
            node,
            envelope,
            ctx,
            ner: StepModel {
                request: ner_model,
                reasoning_effort: ner_agent.reasoning_effort.clone(),
            },
            triples: StepModel {
                request: triple_model,
                reasoning_effort: triple_agent.reasoning_effort.clone(),
            },
            timeout: Duration::from_secs(setting_usize(
                node,
                "call_timeout_secs",
                DEFAULT_CALL_TIMEOUT_SECS,
                60,
                3600,
            ) as u64),
        };
        let db = if let Some(doc) = source.addon_ingest() {
            doc.cache.track_extractions(&texts, &extractor.id())?;
            doc.cache.db.clone()
        } else {
            source.database()?
        };
        let outcome = openie::extract(
            &db,
            &model,
            &extractor,
            &doc_id,
            &texts,
            &Self::settings(node),
        )
        .await;
        // The last permitted call may be consumed mid-fragment. The graph
        // still needs its passages even when extraction resumes tomorrow.
        if source
            .addon_ingest()
            .is_some_and(|doc| !doc.extract_graph())
        {
            return Ok(out);
        }
        let outcome = outcome.map_err(|e| anyhow!("TentaGraf: {e}"))?;

        for (fragment, extraction) in fragments.iter_mut().zip(&outcome.fragments) {
            if let Some(obj) = fragment.as_object_mut() {
                obj.insert(
                    "openie".to_string(),
                    extraction_json(&outcome.extractor_id, extraction),
                );
            }
        }
        if let FlowValue::Json(payload) = &mut out.payload {
            payload["fragments"] = Value::Array(fragments);
        }
        // Numbers only: entity names and triples are document content.
        for (key, value) in [
            ("tentagraf_fragments", outcome.fragments.len()),
            ("tentagraf_llm_calls", outcome.llm_calls),
            ("tentagraf_cache_hits", outcome.cache_hits),
            ("tentagraf_unreadable_fragments", outcome.unreadable),
        ] {
            out.meta.insert(key.to_string(), json!(value));
        }
        Ok(out)
    }
}
