// =============================================================================
// Plik: flow_engine/node_adapters/document_router.rs
// Opis: DocumentRouterNodeAdapter - klasyfikuje plik wejściowy (mime +
//       magic-bytes) i routuje envelope na DOKŁADNIE jeden port wyjściowy
//       (pdf/xlsx/docx/pptx/image/text/unknown). Wzór routingu jak condition.rs
//       (override active_output_ports). Bez modelu - czysta klasyfikacja.
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::collections::HashSet;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::document::extract::{classify_source, SourceKind};

const NODE_TYPE: &str = "document_router";

/// Klucz meta, pod którym router zapisuje wybrany port - czytany przez
/// `active_output_ports` (jedno źródło prawdy, brak ponownej klasyfikacji).
const ROUTE_META_KEY: &str = "document_route";

pub struct DocumentRouterNodeAdapter;

impl DocumentRouterNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// Wyciąga (mime, bajty) z payloadu. Router wymaga blob-payloadu (`Other`/
    /// `Image`); inne warianty są błędem konfiguracji flow (router stoi na
    /// początku ingestu, przed jakąkolwiek transformacją). Bajty są potrzebne do
    /// magic-bytes fallbacku, gdy mime jest generyczny.
    async fn fetch_payload(
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
    ) -> Result<(String, Vec<u8>)> {
        match &envelope.payload {
            FlowValue::Other { blob_ref, mime, .. } => {
                let bytes = ctx
                    .blobs
                    .get(blob_ref)
                    .await
                    .map_err(|e| anyhow!("document_router: pobranie bloba: {e}"))?;
                Ok((mime.clone(), bytes))
            }
            FlowValue::Image { blob_ref, mime, .. } => {
                let bytes = ctx
                    .blobs
                    .get(blob_ref)
                    .await
                    .map_err(|e| anyhow!("document_router: pobranie obrazu: {e}"))?;
                Ok((mime.clone(), bytes))
            }
            other => Err(anyhow!(
                "document_router: payload musi być Other(plik) albo Image, dostał {}",
                other.kind()
            )),
        }
    }
}

impl Default for DocumentRouterNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for DocumentRouterNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("pdf", FlowDataType::Other),
            PortSpec::new("xlsx", FlowDataType::Other),
            PortSpec::new("docx", FlowDataType::Other),
            PortSpec::new("pptx", FlowDataType::Other),
            PortSpec::new("image", FlowDataType::Image),
            PortSpec::new("text", FlowDataType::Other),
            PortSpec::new("unknown", FlowDataType::Any),
        ]
    }

    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("document_router: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let (mime, bytes) = Self::fetch_payload(envelope, ctx).await?;
        let kind = classify_source(&mime, &bytes);
        let port = kind.router_port();

        // Passthrough envelope - router NIE zmienia payloadu, tylko wybiera port.
        // Wybór trafia w meta, skąd `active_output_ports` go odczyta (lustro
        // condition.rs::condition_result). Dopisujemy też rozpoznany mime, by
        // węzły downstream nie musiały zgadywać.
        let mut out = (**envelope).clone();
        out.meta.insert(
            ROUTE_META_KEY.to_string(),
            serde_json::json!({ "port": port, "mime": mime, "kind": format!("{kind:?}") }),
        );
        Ok(out)
    }

    /// Bramkowanie: aktywuje DOKŁADNIE jeden port - ten zapisany w
    /// `meta.document_route.port` przez `execute`. Brak wpisu (envelope
    /// przepuszczony inaczej) → `unknown`, by gałęzie typowane nie odpaliły się
    /// błędnie.
    fn active_output_ports(
        &self,
        _node: &FlowNode,
        result: &FlowEnvelope,
    ) -> Option<HashSet<String>> {
        let port = result
            .meta
            .get(ROUTE_META_KEY)
            .and_then(|v| v.get("port"))
            .and_then(|v| v.as_str())
            .unwrap_or(SourceKind::Unknown.router_port())
            .to_string();
        Some(HashSet::from([port]))
    }
}
