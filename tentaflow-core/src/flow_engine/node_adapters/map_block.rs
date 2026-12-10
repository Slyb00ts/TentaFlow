// ===== File: flow_engine/node_adapters/map_block.rs - MapNodeAdapter
// (node_type "map", category logic). Dynamic parallelism ("50 tasks at once"):
// evaluates `items` to an array, runs the body flow once per element via the
// shared SubflowRunner with a concurrency cap (JoinSet + semaphore), and
// assembles the per-element results into a `FlowValue::Json` array in input
// order. A static DAG cannot express "N branches known only at runtime", so
// `map` is the engine's equivalent of Airflow/Temporal dynamic task mapping;
// together with `loop` it forms the family of control blocks whose body is
// another flow. Element body runs are light (no per-element flow_executions
// row) and inherit the same depth + visited recursion guard as `subflow`.
// Each element's `item` and `index` are exposed to the body through
// `envelope.meta` so the body can read them with CEL (`meta.item` / `meta.index`).
// Element output variables are merged in element order through the SAME
// per-key conflict policy as combine (error on conflict by default, or a
// declared `variable_merge_policy`), so a variable two elements both write
// resolves deterministically rather than by completion order. (Harness §3.5
// block 2, §3.5.0, §3.10, §3.11 C, §3.12.) =====

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::flow_engine::dispatchers::ProgressEvent;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, flow_value_to_json, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::node_adapters::variable_merge::{merge_ordered, MergeSource};
use crate::flow_engine::subflow_runner::{SubflowRunner, SubflowRunnerSlot, MAX_SUBFLOW_DEPTH};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "map";

/// Default concurrency when config omits it.
const DEFAULT_CONCURRENCY: usize = 4;

/// Hard cap on concurrency regardless of config - bounds resource use when a
/// model-author sets an unreasonable value.
const MAX_CONCURRENCY: usize = 16;

/// Default `items` expression: the whole payload, expected to be a JSON array.
const DEFAULT_ITEMS: &str = "payload";

/// How a failing element body is handled (§3.5 block 2).
#[derive(Clone, Copy, PartialEq)]
enum ErrorPolicy {
    /// First failure aborts the map and propagates as a node error.
    FailFast,
    /// Failures are collected as `{"error": "..."}` entries in the result.
    Collect,
}

pub struct MapNodeAdapter {
    runner: SubflowRunnerSlot,
}

impl MapNodeAdapter {
    pub fn new(runner: SubflowRunnerSlot) -> Self {
        Self { runner }
    }

    fn body_flow_id(node: &FlowNode) -> Result<String> {
        node.config
            .get("body_flow_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow!("map: missing config 'body_flow_id'"))
    }

    fn items_expr(node: &FlowNode) -> String {
        node.config
            .get("items")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ITEMS)
            .to_string()
    }

    /// Resolves the fan-out width: `meta.map_max_concurrency` (set by
    /// agent_context from the agent's subagent budget) overrides node config,
    /// which overrides the default; always clamped to `MAX_CONCURRENCY`.
    /// The agent budget wins because it is the operator's cap on how much one
    /// agent may run at once - a flow author's number must not raise it.
    fn concurrency(node: &FlowNode, envelope: &FlowEnvelope) -> usize {
        let from_meta = envelope
            .meta
            .get("map_max_concurrency")
            .and_then(|v| v.as_i64())
            .filter(|n| *n > 0)
            .map(|n| n as usize);
        let from_config = node
            .config
            .get("concurrency")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .filter(|n| *n > 0);
        from_meta
            .or(from_config)
            .unwrap_or(DEFAULT_CONCURRENCY)
            .min(MAX_CONCURRENCY)
    }

    fn error_policy(node: &FlowNode) -> ErrorPolicy {
        match node.config.get("error_policy").and_then(|v| v.as_str()) {
            Some("collect") => ErrorPolicy::Collect,
            _ => ErrorPolicy::FailFast,
        }
    }

    /// Evaluates `items` to a JSON array. A non-array result is a node error -
    /// `map` over a scalar is a misconfiguration the author should see, not a
    /// silent single-element run.
    fn resolve_items(expr: &str, envelope: &FlowEnvelope) -> Result<Vec<Value>> {
        let extras: [(&str, Value); 0] = [];
        let scope = ExprScope {
            vars: &envelope.variables,
            payload: &envelope.payload,
            artifacts: &envelope.artifacts,
            meta: &envelope.meta,
            extras: &extras,
        };
        let value = evaluate(expr, &scope, None).map_err(|e| anyhow!("map items: {e}"))?;
        match value {
            Value::Array(items) => Ok(items),
            other => Err(anyhow!(
                "map items expression must resolve to an array, got {}",
                json_type_name(&other)
            )),
        }
    }

    /// Splices one level of nesting out of the resolved items.
    ///
    /// A fan-out that first searches N queries in parallel arrives at the next
    /// stage holding N result LISTS, and what it wants to distribute is the
    /// flat list of individual results. CEL has no flatten macro, so without
    /// this the flow would have to nest a second map inside the first - which
    /// multiplies the concurrency caps instead of applying one. Opt-in per node
    /// (`flatten_items`), one level only: deeper nesting is a modelling
    /// mistake, not something to silently collapse.
    fn flatten_one_level(items: Vec<Value>) -> Vec<Value> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Value::Array(inner) => out.extend(inner),
                other => out.push(other),
            }
        }
        out
    }

    fn flatten_enabled(node: &FlowNode) -> bool {
        node.config
            .get("flatten_items")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
}

/// One element body result paired with its input index, so out-of-order
/// completions reassemble into input order.
struct ElementOutcome {
    index: usize,
    /// The body's final payload as JSON (or an `{"error": ...}` object under
    /// the collect policy).
    payload: Value,
    /// The body's output variables. Indexed by element order (not completion
    /// order) and merged through the same conflict policy as `combine`, so a
    /// variable two elements both write resolves deterministically (error by
    /// default) rather than by whichever task finished first.
    variables: BTreeMap<String, FlowValue>,
    /// `Some` only under fail_fast when the element failed - propagated as the
    /// node error after the JoinSet drains.
    error: Option<String>,
}

/// Runs one element body and projects its result. Owns everything it needs so
/// it can run on a JoinSet task. `base` is the seed envelope cloned per element
/// (carries the parent context / variables); the element value and its index go
/// into `meta` for the body to read via CEL.
async fn run_element(
    runner: Arc<SubflowRunner>,
    body_flow_id: String,
    base: FlowEnvelope,
    item: Value,
    index: usize,
    ctx: ExecutionContext,
    policy: ErrorPolicy,
) -> ElementOutcome {
    let mut element_env = base;
    element_env.payload = FlowValue::Json(item.clone());
    element_env.meta.insert("item".into(), item);
    element_env
        .meta
        .insert("index".into(), Value::from(index as u64));

    // Light-mode body run (§3.5 block 2): the runner skips the per-element
    // flow_executions row.
    match runner.run(&body_flow_id, element_env, &ctx, 1, true).await {
        Ok(final_env) => {
            let payload = flow_value_to_json(&final_env.payload);
            ElementOutcome {
                index,
                payload,
                variables: final_env.variables,
                error: None,
            }
        }
        Err(e) => match policy {
            ErrorPolicy::Collect => ElementOutcome {
                index,
                payload: serde_json::json!({ "error": e.to_string() }),
                variables: BTreeMap::new(),
                error: None,
            },
            ErrorPolicy::FailFast => ElementOutcome {
                index,
                payload: Value::Null,
                variables: BTreeMap::new(),
                error: Some(e.to_string()),
            },
        },
    }
}

#[async_trait]
impl NodeAdapter for MapNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Any)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let body_flow_id = Self::body_flow_id(node)?;

        // Same recursion guards as `subflow` / `loop` (§3.10).
        if ctx.subflow_depth >= MAX_SUBFLOW_DEPTH {
            return Err(anyhow!(
                "map: max nesting depth {MAX_SUBFLOW_DEPTH} reached (body flow '{body_flow_id}')"
            ));
        }
        if ctx.subflow_visited.iter().any(|v| v == &body_flow_id) {
            return Err(anyhow!(
                "map: cycle detected - body flow '{body_flow_id}' already on the call path"
            ));
        }

        let runner = self
            .runner
            .read()
            .clone()
            .ok_or_else(|| anyhow!("map: SubflowRunner slot not wired"))?;

        let base: FlowEnvelope = inputs
            .first()
            .map(|i| (*i.envelope).clone())
            .unwrap_or_else(|| (*ctx.initial_envelope).clone());

        let mut items = Self::resolve_items(&Self::items_expr(node), &base)?;
        if Self::flatten_enabled(node) {
            items = Self::flatten_one_level(items);
        }
        let total = items.len() as u32;
        let concurrency = Self::concurrency(node, &base);
        let policy = Self::error_policy(node);

        let semaphore = Arc::new(Semaphore::new(concurrency));
        let mut join_set: JoinSet<ElementOutcome> = JoinSet::new();

        for (index, item) in items.into_iter().enumerate() {
            // Honour cancel / deadline before scheduling more elements - an
            // already-cancelled map must not keep spawning bodies. Uses
            // `effective_deadline` so a body that parked in `waiting_user`
            // (ask_user / permission grant) and extended the shared deadline Arc
            // is not aborted by the human-wait time it just added back (§3.13).
            if ctx.cancel_token.is_cancelled()
                || ctx
                    .effective_deadline()
                    .is_some_and(|d| Instant::now() >= d)
            {
                join_set.abort_all();
                return Err(anyhow!("map '{}': cancelled before completion", node.id));
            }

            let permit = semaphore
                .clone()
                .acquire_owned()
                .await
                .map_err(|e| anyhow!("map '{}': semaphore closed: {e}", node.id))?;
            let runner = runner.clone();
            let body = body_flow_id.clone();
            let element_base = base.clone();
            let element_ctx = ctx.clone();
            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::MapElement {
                    node_id: node.id.clone(),
                    index: index as u32,
                    total,
                    status: "started".into(),
                },
            );
            join_set.spawn(async move {
                let outcome =
                    run_element(runner, body, element_base, item, index, element_ctx, policy).await;
                drop(permit);
                outcome
            });
        }

        // Sized to total so out-of-order completions slot back into input order.
        let mut results: Vec<Option<Value>> = vec![None; total as usize];
        // Element variables indexed by element order (not completion order) so
        // the merge is deterministic regardless of which task finishes first.
        let mut element_vars: Vec<Option<BTreeMap<String, FlowValue>>> =
            (0..total as usize).map(|_| None).collect();
        let mut fail_fast_error: Option<String> = None;

        while let Some(joined) = join_set.join_next().await {
            // Cancel / deadline aborts the rest in flight (effective deadline -
            // see the pre-spawn gate above).
            if ctx.cancel_token.is_cancelled()
                || ctx
                    .effective_deadline()
                    .is_some_and(|d| Instant::now() >= d)
            {
                join_set.abort_all();
                return Err(anyhow!("map '{}': cancelled mid-flight", node.id));
            }
            let outcome =
                joined.map_err(|e| anyhow!("map '{}': element task join: {e}", node.id))?;
            let status = if outcome.error.is_some() {
                "error"
            } else {
                "ok"
            };
            ctx.progress.emit(
                &ctx.progress_scope,
                ProgressEvent::MapElement {
                    node_id: node.id.clone(),
                    index: outcome.index as u32,
                    total,
                    status: status.into(),
                },
            );
            if let Some(err) = outcome.error {
                // fail_fast: keep the first failure, abort the rest.
                if fail_fast_error.is_none() {
                    fail_fast_error = Some(err);
                }
                join_set.abort_all();
                break;
            }
            element_vars[outcome.index] = Some(outcome.variables);
            results[outcome.index] = Some(outcome.payload);
        }

        if let Some(err) = fail_fast_error {
            return Err(anyhow!("map '{}': element failed: {err}", node.id));
        }

        // Every slot is filled under collect (failures became error objects) and
        // under fail_fast that returned early; here all succeeded.
        let assembled: Vec<Value> = results
            .into_iter()
            .map(|r| r.unwrap_or(Value::Null))
            .collect();

        // Element output variables merged through the SAME conflict policy as
        // combine (§3.12 / §3.5 block 2), in element order: a key two elements
        // both write errors by default, or honours `variable_merge_policy` when
        // the map node declares one. The block's own seed variables come first
        // so an element can override a seed default under last_wins. Scoped so
        // the borrows of `base`/`element_vars` end before `base` is moved out.
        let merged = {
            let mut sources: Vec<MergeSource<'_>> = Vec::with_capacity(total as usize + 1);
            sources.push(MergeSource {
                port: None,
                variables: &base.variables,
            });
            for slot in element_vars.iter().flatten() {
                sources.push(MergeSource {
                    port: None,
                    variables: slot,
                });
            }
            merge_ordered(node, &format!("map node '{}'", node.id), &sources)?
        };

        // Output = the seed envelope with the assembled array as payload and the
        // deterministically merged element variables.
        let mut out = base;
        out.payload = FlowValue::Json(Value::Array(assembled));
        out.variables = merged;
        Ok(out)
    }
}

fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    
    
    
    use serde_json::json;
    

    fn node(config: serde_json::Value) -> FlowNode {
        FlowNode {
            id: "map1".into(),
            node_type: NODE_TYPE.into(),
            config,
            position: None,
            label: None,
            region: None,
        }
    }

    #[test]
    fn fan_out_width_is_clamped_to_the_hard_cap() {
        let mut env = FlowEnvelope::empty();
        env.meta
            .insert("map_max_concurrency".into(), json!(9_999));

        assert_eq!(
            MapNodeAdapter::concurrency(&node(json!({})), &env),
            MAX_CONCURRENCY
        );
    }

}
