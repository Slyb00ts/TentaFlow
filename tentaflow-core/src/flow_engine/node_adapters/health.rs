// ===== File: flow_engine/node_adapters/health.rs - what the blocks for documents of hospitals share =====
//
// Two ways out: `full`, and `error` with the places and the rules that were broken. An
// `error` port nobody wired ends the run with the same reason. No failure holds a value
// of the document: it belongs to a patient, and a reason is kept in the log.

use std::collections::HashSet;

use serde_json::{json, Value};

use crate::flow_engine::dispatchers::SafeFailure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue};
use crate::flow_engine::node_adapter::{PortFailure, PortSpec};
use crate::flow_engine::types::FlowDataType;

pub(super) const DONE: &str = "full";
const REFUSED: &str = "error";
/// Which port the block answered on.
const PORT_META: &str = "health_port";
/// The reason stays one a person can read; the `error` port has every problem.
const MOST_NAMED: usize = 5;

pub(super) fn ports(done: FlowDataType) -> Vec<PortSpec> {
    vec![
        PortSpec::new(DONE, done),
        PortSpec::new(REFUSED, FlowDataType::Json),
    ]
}

pub(super) fn active_ports(out: &FlowEnvelope) -> HashSet<String> {
    let port = out.meta.get(PORT_META).and_then(Value::as_str);
    HashSet::from([port.unwrap_or(DONE).to_string()])
}

pub(super) fn done(mut out: FlowEnvelope, payload: FlowValue) -> FlowEnvelope {
    out.payload = payload;
    out.meta.insert(PORT_META.into(), json!(DONE));
    out
}

/// Why a block could not do its work with this document.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Refusal {
    /// By which the console says it in the reader's language.
    pub code: &'static str,
    pub sentence: String,
    /// `{place, rule}` each.
    pub problems: Vec<Value>,
}

impl Refusal {
    pub fn new(code: &'static str, sentence: impl Into<String>) -> Self {
        Self {
            code,
            sentence: sentence.into(),
            problems: Vec::new(),
        }
    }

    pub fn into_failure(self, block: &str, input: &FlowEnvelope) -> anyhow::Error {
        let Self {
            code,
            sentence,
            problems,
        } = self;
        let named = Value::from(problems[..problems.len().min(MOST_NAMED)].to_vec());
        let reason = format!("{block}.{code} {named}: {sentence}");
        let mut out = input.clone();
        out.payload =
            FlowValue::Json(json!({ "error": code, "message": sentence, "problems": problems }));
        out.meta.insert(PORT_META.into(), json!(REFUSED));
        anyhow::Error::new(PortFailure {
            port: REFUSED,
            envelope: Box::new(out),
            failure: SafeFailure::new(reason.clone(), reason),
        })
    }
}
