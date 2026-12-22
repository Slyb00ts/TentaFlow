// =============================================================================
// Plik: flow_engine/node_adapters/trigger.rs
// Opis: TriggerNodeAdapter - punkt wejścia flow. Brak input edge'a; bierze
//       envelope z `ctx.initial_envelope` (seed dostarczony przez routing
//       przed `execute_blocking`/`execute_streaming`). Plan v4.2 D2.
// =============================================================================

use std::collections::HashSet;

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub struct TriggerNodeAdapter;

impl TriggerNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for TriggerNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

// Sześć typed output portów per modality: `text` / `audio` / `image` /
// `video` / `embedding` / `other`. Każde wyjście emituje typed `FlowDataType`,
// R8 walidacja krawedzi wymusza ze krawedz z portu `audio` laczy sie tylko
// z node'm o input_port_type = Audio (lub Any). Runtime: trigger emituje
// pojedynczy envelope (passthrough z `ctx.initial_envelope`); informacja o
// porcie sluzy walidacji compile-time + GUI rendering. Multi-modal payload
// w envelope niesie wszystkie typy z requestu, downstream node konsumuje
// swoja czesc.
//
// `other` to kanał dla plików ktore nie sa native media (PDF, DOCX, XLSX,
// ZIP itp.) - adapter konsumujacy musi czytac `FlowValue::Other.mime`.

#[async_trait]
impl NodeAdapter for TriggerNodeAdapter {
    fn node_type(&self) -> &str {
        "trigger"
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        Vec::new()
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("text", FlowDataType::Text),
            PortSpec::new("audio", FlowDataType::Audio),
            PortSpec::new("image", FlowDataType::Image),
            PortSpec::new("video", FlowDataType::Video),
            PortSpec::new("embedding", FlowDataType::Embedding),
            PortSpec::new("other", FlowDataType::Other),
        ]
    }

    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        // Trigger jest źródłem flow - nie powinien dostać input edge'a.
        // Validation w stage 1c (compile) odrzuca flow z trigger-with-input,
        // tu defensywne bail.
        if !inputs.is_empty() {
            return Err(anyhow!(
                "trigger node must not have incoming edges (got {})",
                inputs.len()
            ));
        }
        Ok((*ctx.initial_envelope).clone())
    }

    /// Bramkowanie gałęzi po modalności (§3.11 A): aktywne są tylko porty
    /// odpowiadające modalnościom obecnym w envelope - payload + artefakty
    /// `input_*` (multimodalny seed: pierwsze wejście → payload, kolejne →
    /// artefakty `input_{n}`, patrz `flow_envelope_from_inputs`). Payload Text
    /// nie aktywuje gałęzi `audio` (STT), payload Audio nie aktywuje gałęzi
    /// `text` itd. Envelope bez żadnej modalności (Empty seed, np. synthetic
    /// flow bez payloadu) nie bramkuje - `None` = wszystkie porty aktywne.
    fn active_output_ports(
        &self,
        _node: &FlowNode,
        result: &FlowEnvelope,
    ) -> Option<HashSet<String>> {
        let mut ports = HashSet::new();
        if let Some(p) = modality_port(&result.payload) {
            ports.insert(p.to_string());
        }
        for (name, value) in &result.artifacts {
            if name.starts_with("input_") {
                if let Some(p) = modality_port(value) {
                    ports.insert(p.to_string());
                }
            }
        }
        if ports.is_empty() {
            None
        } else {
            Some(ports)
        }
    }
}

/// Mapuje wariant `FlowValue` na nazwę output portu triggera. `Json` idzie
/// kanałem `text` (structured data konsumowane przez gałęzie tekstowe, nie
/// plikowe). `Empty` nie niesie modalności - brak portu.
fn modality_port(value: &FlowValue) -> Option<&'static str> {
    match value {
        FlowValue::Empty => None,
        FlowValue::Text(_) | FlowValue::Json(_) => Some("text"),
        FlowValue::Audio { .. } => Some("audio"),
        FlowValue::Image { .. } => Some("image"),
        FlowValue::Video { .. } => Some("video"),
        FlowValue::Embedding(_) => Some("embedding"),
        FlowValue::Other { .. } => Some("other"),
    }
}
