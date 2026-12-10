// =============================================================================
// Plik: flow_engine/node_adapters/condition.rs
// Opis: ConditionNodeAdapter - eval warunku na polu envelope. Plan v4.2 D1:
//       czyta wyłącznie z inputs[0] (single-input hard rule). Bez cross-node
//       lookupu. Decyzja: `config.expression` (CEL bool nad envelope, §3.12)
//       albo legacy field/operator/value. Wynik trafia do
//       envelope.meta["condition_result"]; executor routuje krawędzie po
//       `from_port == "true" | "false"` (skip-semantyka §3.11 A).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashSet;
use tracing::warn;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate_bool, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub struct ConditionNodeAdapter;

impl ConditionNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ConditionNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for ConditionNodeAdapter {
    fn node_type(&self) -> &str {
        "condition"
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("true", FlowDataType::Any),
            PortSpec::new("false", FlowDataType::Any),
        ]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("condition node requires exactly 1 input edge"))?;

        // Two decision sources, expression preferred (§3.12). A CEL bool over
        // the envelope is the general path; the legacy field/operator/value
        // triple stays for flows that predate CEL. The chosen source writes the
        // bool into `decision.result`, which `active_output_ports` reads back
        // for gating - the standalone bool is not needed past that point.
        let decision = if let Some(expr) = node
            .config
            .get("expression")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            let extras: [(&str, Value); 0] = [];
            let scope = ExprScope {
                vars: &input.envelope.variables,
                payload: &input.envelope.payload,
                artifacts: &input.envelope.artifacts,
                meta: &input.envelope.meta,
                extras: &extras,
            };
            let result = evaluate_bool(expr, &scope, None)
                .map_err(|e| anyhow!("condition node '{}': {e}", node.id))?;
            serde_json::json!({ "expression": expr, "result": result })
        } else {
            let field = node
                .config
                .get("field")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let operator = node
                .config
                .get("operator")
                .and_then(|v| v.as_str())
                .unwrap_or("equals");
            let expected = node.config.get("value").cloned().unwrap_or(Value::Null);
            let actual = resolve_field_value(field, &input.envelope);
            let result = evaluate_condition(&actual, operator, &expected);
            serde_json::json!({
                "field": field,
                "operator": operator,
                "result": result,
            })
        };

        // Passthrough envelope, ale dopisujemy decision do meta. `condition_result`
        // zostaje dla downstream odczytów (back-compat), ale faktyczne bramkowanie
        // robi teraz `active_output_ports` - executor pomija gałąź nieaktywnego
        // portu zamiast wykonywać obie.
        let mut out = (*input.envelope).clone();
        out.meta.insert("condition_result".into(), decision);
        Ok(out)
    }

    /// Bramkowanie (§3.11 A): aktywuje dokładnie jeden port wyjściowy. Wynik
    /// czytamy z `meta.condition_result.result` zapisanego w `execute` - jedno
    /// źródło prawdy, brak ponownej ewaluacji warunku. Brak wpisu (np. wynik
    /// przepuszczony przez inny adapter) traktujemy jako `false`, więc gałąź
    /// `true` jest bramkowana zachowawczo.
    fn active_output_ports(
        &self,
        _node: &FlowNode,
        result: &FlowEnvelope,
    ) -> Option<HashSet<String>> {
        let decided = result
            .meta
            .get("condition_result")
            .and_then(|v| v.get("result"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let port = if decided { "true" } else { "false" };
        Some(HashSet::from([port.to_string()]))
    }
}

/// Resolver pól z pojedynczego envelope. Brak cross-node lookupu (plan v4.2
/// D1). `field` może być:
/// - `"input"` → payload jako Text (Empty/non-Text → Null)
/// - `"model"` → meta["model"]
/// - `"x"` lub `"x.y.z"` → najpierw artifacts["x"] z opcjonalnym Json path,
///   potem fallback na meta path
pub fn resolve_field_value(field: &str, envelope: &FlowEnvelope) -> Value {
    if field == "input" {
        return flow_value_to_json(&envelope.payload);
    }
    if field == "model" {
        return envelope.meta.get("model").cloned().unwrap_or(Value::Null);
    }

    let (head, tail) = match field.split_once('.') {
        Some((h, t)) => (h, Some(t)),
        None => (field, None),
    };

    if let Some(artifact) = envelope.artifacts.get(head) {
        let as_json = flow_value_to_json(artifact);
        return match tail {
            Some(path) => resolve_json_path(&as_json, path),
            None => as_json,
        };
    }

    if let Some(meta_value) = envelope.meta.get(head) {
        return match tail {
            Some(path) => resolve_json_path(meta_value, path),
            None => meta_value.clone(),
        };
    }

    Value::Null
}

/// Konwersja FlowValue → serde_json::Value używana wyłącznie przez condition.
/// FlowValue ma adjacently-tagged serde (`{"kind": ..., "data": ...}`), co
/// rozsadza Json path adapters; tu wyciągamy "naturalną" reprezentację:
/// Text → String, Json → wewnętrzny Value, Embedding → Array<f64>, blob-y →
/// objekt z metadanymi (mime/size/sha) bez bytów.
fn flow_value_to_json(v: &FlowValue) -> Value {
    match v {
        FlowValue::Empty => Value::Null,
        FlowValue::Text(t) => Value::String(t.clone()),
        FlowValue::Json(j) => j.clone(),
        FlowValue::Embedding(vec) => {
            Value::Array(vec.iter().map(|f| serde_json::json!(*f)).collect())
        }
        FlowValue::Audio {
            blob_ref,
            mime,
            sample_rate,
        } => serde_json::json!({
            "blob_id": blob_ref.id,
            "size_bytes": blob_ref.size_bytes,
            "sha256": blob_ref.sha256,
            "mime": mime,
            "sample_rate": sample_rate,
        }),
        FlowValue::Image {
            blob_ref,
            mime,
            dims,
        } => serde_json::json!({
            "blob_id": blob_ref.id,
            "size_bytes": blob_ref.size_bytes,
            "sha256": blob_ref.sha256,
            "mime": mime,
            "dims": dims,
        }),
        FlowValue::Video {
            blob_ref,
            mime,
            duration_ms,
        } => serde_json::json!({
            "blob_id": blob_ref.id,
            "size_bytes": blob_ref.size_bytes,
            "sha256": blob_ref.sha256,
            "mime": mime,
            "duration_ms": duration_ms,
        }),
        FlowValue::Other {
            blob_ref,
            mime,
            filename,
        } => serde_json::json!({
            "blob_id": blob_ref.id,
            "size_bytes": blob_ref.size_bytes,
            "sha256": blob_ref.sha256,
            "mime": mime,
            "filename": filename,
        }),
    }
}

fn resolve_json_path(value: &Value, path: &str) -> Value {
    let mut current = value;
    for key in path.split('.') {
        match current.get(key) {
            Some(v) => current = v,
            None => return Value::Null,
        }
    }
    current.clone()
}

fn compare_numbers<F: Fn(f64, f64) -> bool>(a: &Value, b: &Value, cmp: F) -> bool {
    let to_num = |v: &Value| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64));
    match (to_num(a), to_num(b)) {
        (Some(x), Some(y)) => cmp(x, y),
        _ => false,
    }
}

pub fn evaluate_condition(actual: &Value, operator: &str, expected: &Value) -> bool {
    match operator {
        "equals" | "eq" | "==" => actual == expected,
        "not_equals" | "neq" | "!=" => actual != expected,
        "contains" => match (actual.as_str(), expected.as_str()) {
            (Some(h), Some(n)) => h.contains(n),
            _ => false,
        },
        "not_contains" => match (actual.as_str(), expected.as_str()) {
            (Some(h), Some(n)) => !h.contains(n),
            _ => true,
        },
        "gt" | ">" => compare_numbers(actual, expected, |a, b| a > b),
        "gte" | ">=" => compare_numbers(actual, expected, |a, b| a >= b),
        "lt" | "<" => compare_numbers(actual, expected, |a, b| a < b),
        "lte" | "<=" => compare_numbers(actual, expected, |a, b| a <= b),
        "exists" => !actual.is_null(),
        "not_exists" => actual.is_null(),
        "is_empty" => {
            actual.is_null()
                || actual.as_str().is_some_and(|s| s.is_empty())
                || actual.as_array().is_some_and(|a| a.is_empty())
        }
        "is_not_empty" => {
            !actual.is_null()
                && !actual.as_str().is_some_and(|s| s.is_empty())
                && !actual.as_array().is_some_and(|a| a.is_empty())
        }
        _ => {
            warn!(operator, "condition: unknown operator");
            false
        }
    }
}
