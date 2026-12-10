// =============================================================================
// Plik: config.rs
// Opis: Konfiguracja sidecara - wybor roli + parametry per-rola oraz bind
//       iroh. Ladowana z /data/config.toml (volume mount) z fallbackiem do
//       config.default.toml.
// =============================================================================

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

/// Rola sidecara - okresla co robi z przychodzacymi requestami.
/// Wszystkie role dziela wspolny iroh endpoint i format ModelRequest/ModelResponse.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Role {
    /// Forwarder do lokalnego HTTP API (vLLM, llama.cpp-server, sglang, sherpa-onnx-server).
    /// Kontener uruchamia silnik na `upstream_url`, sidecar tlumaczy iroh ↔ HTTP.
    ReverseProxy {
        /// URL lokalnego HTTP API np. "http://127.0.0.1:8000/v1"
        upstream_url: String,
        /// Timeout requestow (ms)
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
        /// Typ API - okresla format translacji iroh → HTTP
        api: UpstreamApi,
    },
    /// Inferencja ONNX lokalnie w procesie sidecara - dla lekkich modeli
    /// (embeddings, reranker, sherpa-tts). Nie uruchamia osobnego procesu.
    OnnxInProcess {
        /// Sciezka do pliku modelu ONNX
        model_path: String,
        /// Typ zadania
        task: OnnxTask,
    },
    /// Pelny specjalizowany tryb (meeting bot itp.) - tryb nieabstrakcyjny,
    /// logika w osobnym module.
    TeamsBot,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamApi {
    /// OpenAI-compatible: /v1/chat/completions, /v1/embeddings, /v1/audio/transcriptions
    OpenAi,
    /// llama.cpp native: /completion, /tokenize
    LlamaCpp,
    /// Sherpa ONNX HTTP serwer
    Sherpa,
    /// Custom HTTP - forwarduj surowo bez translacji
    RawHttp,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnnxTask {
    Embedding,
    Reranking,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TransportConfig {
    /// Port UDP na ktorym iroh endpoint nasluchuje.
    #[serde(default = "default_transport_port")]
    pub port: u16,
    /// Sciezka do pliku z Ed25519 secret key (32 bajty, raw). Jesli brak -
    /// generuje ephemeral i nadpisuje plik `/data/endpoint-key.bin` jesli zapis
    /// mozliwy. `EndpointId` z tego klucza jest zglaszany routerowi.
    pub secret_key_path: Option<String>,
    /// Wlacz LAN mDNS (default: true).
    #[serde(default = "default_true")]
    pub enable_lan_discovery: bool,
    /// Wlacz DHT pkarr-mainline (default: true).
    #[serde(default = "default_true")]
    pub enable_dht_discovery: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SidecarConfig {
    /// Nazwa instancji, publikowana w ServiceAnnounce (np. "llm-vllm-01")
    pub service_name: String,
    /// Lista aliasow modeli obslugiwanych przez ten sidecar - do rejestracji w routerze.
    #[serde(default)]
    pub model_aliases: Vec<String>,
    /// Transport iroh
    pub transport: TransportConfig,
    /// Rola
    pub role: Role,
}

fn default_transport_port() -> u16 {
    5000
}
fn default_timeout_ms() -> u64 {
    120_000
}
fn default_true() -> bool {
    true
}

impl SidecarConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Nie udało się odczytać configu: {}", path.display()))?;
        let cfg: SidecarConfig = toml::from_str(&content)
            .with_context(|| format!("Błąd parsowania TOML: {}", path.display()))?;
        Ok(cfg)
    }
}
