// =============================================================================
// Plik: flow_engine/node_adapters/pdf_rasterize.rs
// Opis: PdfRasterizeNodeAdapter - przyjmuje PDF (payload Other) i wybiera ścieżkę
//       ingestu: PDF z GOTOWĄ warstwą tekstową → szybka ekstrakcja tekstu
//       (FPDFText) na port `text` (pomija vision = sekundy zamiast minut); skan/
//       obraz → rasteryzacja stron na obrazy (PNG, port `images`) dla
//       vision-parse. Strony lądują w blob store (ctx.blobs). Bez modelu.
// =============================================================================

use std::collections::HashSet;

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::document::rasterize::{
    extract_pdf_text, rasterize_pdf_streaming, PageRender, PdfTextResult, SinkClosed,
};
use crate::services::document::{DEFAULT_RENDER_DPI, MAX_PDF_PAGES, MIN_TEXT_LAYER_CHARS_PER_PAGE};

const NODE_TYPE: &str = "pdf_rasterize";

const PAGE_PNG_MIME: &str = "image/png";

/// Klucz meta, pod którym `execute` zapisuje wybraną ścieżkę (`text` albo
/// `images`). Czytany przez `active_output_ports` - jedno źródło prawdy, brak
/// ponownej ekstrakcji (lustro `document_router` / `condition`).
const ROUTE_META_KEY: &str = "pdf_route";

pub struct PdfRasterizeNodeAdapter;

impl PdfRasterizeNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    /// DPI z node.config (domyślnie DEFAULT_RENDER_DPI). Wartość <= 0 / nie-liczba
    /// → domyślne (rasteryzer i tak klampuje, ale walidujemy tu czytelnie).
    fn pick_dpi(node: &FlowNode) -> f32 {
        node.config
            .get("dpi")
            .and_then(|v| v.as_f64())
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(|d| d as f32)
            .unwrap_or(DEFAULT_RENDER_DPI)
    }

    /// Cap stron z node.config (domyślnie MAX_PDF_PAGES). Nadrzędny cap
    /// MAX_PDF_PAGES jest i tak egzekwowany przez rasteryzer - node tylko może go
    /// dodatkowo zacieśnić.
    fn pick_max_pages(node: &FlowNode) -> u32 {
        node.config
            .get("max_pages")
            .and_then(|v| v.as_u64())
            .map(|n| (n as u32).min(MAX_PDF_PAGES))
            .unwrap_or(MAX_PDF_PAGES)
            .max(1)
    }

    /// Decyzja text-vs-vision: PDF ma UŻYTECZNĄ warstwę tekstową gdy średnia
    /// liczba znaków na stronę osiąga próg (`MIN_TEXT_LAYER_CHARS_PER_PAGE`).
    /// Skan/obraz daje ~0 znaków/stronę → `false` → ścieżka rasteryzacja+vision.
    /// PDF z osadzonym tekstem → `true` → ekstrakcja tekstu (sekundy zamiast
    /// minut, bo pomijamy model vision strona-po-stronie).
    fn has_text_layer(text: &PdfTextResult, min_chars_per_page: usize) -> bool {
        if text.page_count == 0 {
            return false;
        }
        text.total_chars / text.page_count >= min_chars_per_page
    }

    /// Average characters per page from which a PDF counts as having a text
    /// layer (block setting `min_text_chars_per_page`).
    fn min_text_chars_per_page(node: &FlowNode) -> usize {
        super::setting_usize(
            node,
            "min_text_chars_per_page",
            MIN_TEXT_LAYER_CHARS_PER_PAGE,
            1,
            100_000,
        )
    }
}

impl Default for PdfRasterizeNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for PdfRasterizeNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Other)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        // Dwa wzajemnie wykluczające się porty (aktywny dokładnie jeden, patrz
        // `active_output_ports`):
        //   `images` - lista stron-obrazów jako Json (blob-refy) dla vision-parse.
        //     Engine ma cardinality 1:1 (envelope.rs hard rule 5), więc zamiast N
        //     envelope emitujemy JEDEN z listą; downstream iteruje po `pages`.
        //   `text` - gotowa warstwa tekstowa PDF (Text) wpięta wprost w combine,
        //     z pominięciem vision (szybka ścieżka dla PDF z osadzonym tekstem).
        vec![
            PortSpec::new("images", FlowDataType::Json),
            PortSpec::new("text", FlowDataType::Text),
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
            .ok_or_else(|| anyhow!("pdf_rasterize: brak krawędzi wejściowej"))?;
        let envelope = &input.envelope;

        let (blob_ref, mime) = match &envelope.payload {
            FlowValue::Other { blob_ref, mime, .. } => (blob_ref.clone(), mime.clone()),
            other => {
                return Err(anyhow!(
                    "pdf_rasterize: payload musi być Other(pdf), dostał {}",
                    other.kind()
                ))
            }
        };

        let pdf_bytes = ctx
            .blobs
            .get(&blob_ref)
            .await
            .map_err(|e| anyhow!("pdf_rasterize: pobranie PDF: {e}"))?;
        if pdf_bytes.is_empty() {
            return Err(anyhow!("pdf_rasterize: pusty plik PDF (mime={mime})"));
        }

        let dpi = Self::pick_dpi(node);
        let max_pages = Self::pick_max_pages(node);

        // Szybka ścieżka: najpierw próba ekstrakcji warstwy tekstowej (FPDFText).
        // PDF z osadzonym tekstem (oficjalne publikacje) ingestuje się w sekundy
        // zamiast minut, bo pomijamy rasteryzację + model vision strona-po-stronie.
        // Blokujące FFI pdfium → spawn_blocking. Skan/obraz da ~0 znaków → niżej
        // schodzimy na ścieżkę rasteryzacja+vision (gałąź NIENARUSZONA).
        let text_pdf_bytes = pdf_bytes.clone();
        let text_max_pages = max_pages as usize;
        let text_result: PdfTextResult =
            tokio::task::spawn_blocking(move || extract_pdf_text(&text_pdf_bytes, text_max_pages))
                .await
                .map_err(|e| anyhow!("pdf_rasterize: join ekstrakcji tekstu: {e}"))?
                .map_err(|e| anyhow!("pdf_rasterize: ekstrakcja tekstu: {e}"))?;

        if Self::has_text_layer(&text_result, Self::min_text_chars_per_page(node)) {
            let mut out = (**envelope).clone();
            out.payload = FlowValue::Text(text_result.markdown);
            out.meta
                .insert(ROUTE_META_KEY.to_string(), serde_json::json!("text"));
            out.meta.insert(
                "pdf_page_count".to_string(),
                serde_json::json!(text_result.page_count),
            );
            out.meta.insert(
                "pdf_text_chars".to_string(),
                serde_json::json!(text_result.total_chars),
            );
            return Ok(out);
        }

        // Rasteryzacja jest blokująca (FFI pdfium + kodowanie PNG) - odpalamy ją w
        // spawn_blocking, zbierając wyrenderowane strony przez sink. Reużywamy
        // `rasterize_pdf_streaming` (executor.rs::execute_documents_pdf): O(1)
        // pamięci na render strony, cap-y anti-DoS po stronie rasteryzera. Tu
        // zbieramy PNG-i eager (potrzebujemy ich wszystkich do listy blob-refów),
        // ale render→PNG nadal odbywa się strona-po-stronie.
        let pages: Vec<PageRender> = tokio::task::spawn_blocking(move || {
            let mut collected: Vec<PageRender> = Vec::new();
            rasterize_pdf_streaming(&pdf_bytes, dpi, max_pages, |page| {
                collected.push(page);
                Ok::<(), SinkClosed>(())
            })?;
            Ok::<Vec<PageRender>, crate::services::document::rasterize::RasterizeError>(collected)
        })
        .await
        .map_err(|e| anyhow!("pdf_rasterize: join rasteryzacji: {e}"))?
        .map_err(|e| anyhow!("pdf_rasterize: {e}"))?;

        if pages.is_empty() {
            return Err(anyhow!("pdf_rasterize: PDF nie ma renderowalnych stron"));
        }

        // Każda strona → blob PNG w ctx.blobs; lista blob-refów + metadane w Json.
        let mut page_entries: Vec<serde_json::Value> = Vec::with_capacity(pages.len());
        for page in pages {
            let page_ref = ctx
                .blobs
                .put(page.png, PAGE_PNG_MIME)
                .await
                .map_err(|e| anyhow!("pdf_rasterize: zapis strony {}: {e}", page.index))?;
            page_entries.push(serde_json::json!({
                "index": page.index,
                "blob_id": page_ref.id,
                "sha256": page_ref.sha256,
                "size_bytes": page_ref.size_bytes,
                "mime": PAGE_PNG_MIME,
            }));
        }

        let page_count = page_entries.len();
        let mut out = (**envelope).clone();
        out.payload = FlowValue::Json(serde_json::json!({
            "kind": "pdf_pages",
            "page_count": page_count,
            "pages": page_entries,
        }));
        out.meta
            .insert("pdf_page_count".to_string(), serde_json::json!(page_count));
        out.meta
            .insert(ROUTE_META_KEY.to_string(), serde_json::json!("images"));
        Ok(out)
    }

    /// Bramkowanie: aktywuje DOKŁADNIE jeden port - ten zapisany w
    /// `meta.pdf_route` przez `execute` (`text` dla PDF z warstwą tekstową,
    /// `images` dla skanu/obrazu). Następnik osiągalny tylko nieaktywnym portem
    /// (cała gałąź vision albo krawędź `text→combine`) staje się Skipped, więc do
    /// `combine` (fan-in) dociera dokładnie jedna żywa ścieżka PDF. Brak wpisu →
    /// `images` (zachowawczo: pełen render+vision, nie cichy pusty ingest).
    fn active_output_ports(
        &self,
        _node: &FlowNode,
        result: &FlowEnvelope,
    ) -> Option<HashSet<String>> {
        let port = result
            .meta
            .get(ROUTE_META_KEY)
            .and_then(|v| v.as_str())
            .unwrap_or("images")
            .to_string();
        Some(HashSet::from([port]))
    }
}
