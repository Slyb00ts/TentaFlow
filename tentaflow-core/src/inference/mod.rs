// =============================================================================
// Plik: inference/mod.rs
// Opis: Lokalna inferencja modeli LLM - trait InferenceEngine i manager.
// =============================================================================

#[cfg(feature = "inference-llamacpp")]
pub mod llamacpp;
#[cfg(feature = "inference-llamacpp")]
pub mod llama_aux;

// MLX inference - implementacja przez Swift bridge (mlx-swift / MLXLLM).
// Stary modul `mlx` (mlx-rs / mlx-models w Rust) zostal usuniety bo Rust port
// mial bug w 4-bit forward pass: Bielik / Qwen generowaly losowe tokeny.
#[cfg(feature = "inference-mlx")]
pub mod mlx_swift_bridge;

pub mod call_turn;
pub mod local;
pub mod model_manager;
#[cfg(any(feature = "vision-ort", feature = "inference-supertonic"))]
pub mod onnxruntime;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};

/// Globalny wspoldzielony InferenceManager - singleton per proces.
/// Uzywany przez handle_deploy_ws_native do ladowania modeli
/// i przez Router (LocalInferenceHandler) do obslugi requestow in-process.
static SHARED_INFERENCE: std::sync::OnceLock<Arc<RwLock<InferenceManager>>> =
    std::sync::OnceLock::new();

/// Zwraca globalna instancje InferenceManager (tworzy przy pierwszym uzyciu)
pub fn shared_inference_manager() -> Arc<RwLock<InferenceManager>> {
    SHARED_INFERENCE
        .get_or_init(|| Arc::new(RwLock::new(InferenceManager::new())))
        .clone()
}

/// Informacje o zaladowanym modelu
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub parameters: String,
    pub quantization: Option<String>,
    pub context_length: u32,
    pub loaded: bool,
    pub vram_used_mb: u64,
    pub backend: String,
    /// Wykryty szablon chatu - np. "chatml", "llama3", "plain"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_template: Option<String>,
}

/// Parametry generowania tekstu
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerateParams {
    pub prompt: String,
    pub max_tokens: u32,
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: u32,
    pub repeat_penalty: f32,
    pub stop_sequences: Vec<String>,
    pub system_prompt: Option<String>,
    /// The conversation behind `prompt`, for an engine that renders the model's
    /// own chat template (llama.cpp reads it from the GGUF). `None` for plain
    /// completion.
    pub chat: Option<ChatConversation>,
    /// Hard cap on total context (prompt + generated) for the MLX runtime guard.
    /// 0 = use the model's native max. The Swift runner aborts with a clean
    /// "insufficient memory" error instead of OOMing when this is exceeded.
    pub max_context_tokens: u32,
    /// Upper bound (MB) on how much memory the MLX model may use. 0 = no cap.
    /// Enforced via `GPU.set(memoryLimit:)` + a per-token memory snapshot check.
    pub memory_budget_mb: u32,
    /// GBNF that constrains generation once one of `grammar_triggers` appears.
    /// Empty = unconstrained sampling. Used for tool calls: a model told only in
    /// prose to emit `<tool_call>{…}</tool_call>` produces near-misses
    /// constantly, and each one is a call that never runs.
    pub grammar: String,
    /// Literal strings that switch the grammar on, so prose stays free and only
    /// the machine-readable part is forced into shape.
    pub grammar_triggers: Vec<String>,
}

/// Chat turns as (role, content) plus the thinking switch a template takes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatConversation {
    pub messages: Vec<(String, String)>,
    pub enable_thinking: bool,
}

/// Ceiling on a single answer, in tokens. Not a product limit - a guard against
/// a model with a huge advertised window running away forever. Anything the
/// model can hold below this is allowed in full.
pub const RESPONSE_TOKEN_CEILING: u32 = 128_000;

/// How many tokens one answer may use when nothing asked for a specific number.
///
/// The whole context when the model is smaller than the ceiling, the ceiling
/// otherwise. Emphatically NOT a small constant: the previous 2048 silently
/// truncated long answers, and a tool-calling model cut off mid-`<tool_call>`
/// left a half-written block in the chat and a call the harness never ran.
pub fn default_response_budget(context_length: Option<u32>) -> u32 {
    match context_length {
        Some(ctx) => ctx.min(RESPONSE_TOKEN_CEILING),
        None => RESPONSE_TOKEN_CEILING,
    }
}

impl Default for GenerateParams {
    fn default() -> Self {
        Self {
            prompt: String::new(),
            max_tokens: 2048,
            temperature: 0.7,
            top_p: 0.9,
            top_k: 40,
            // 1.0 = no-op (zgodnie z mlx-swift z iOS gdzie Bielik dziala czysto).
            // Dla 4-bit quantized modeli (Bielik 4.5B 4-bit, Qwen 0.8B 4-bit)
            // dodatkowy repeat_penalty na juz zdegradowanej kwantyzacja
            // dystrybucji logitow rozwala koherencje - model losuje tokeny z
            // calego corpusu zamiast trzymac sie watku.
            repeat_penalty: 1.0,
            stop_sequences: vec![],
            system_prompt: None,
            chat: None,
            // Unconstrained by default: a grammar is opt-in per request.
            grammar: String::new(),
            grammar_triggers: Vec::new(),
            // 0 = native max / no cap; the deploy wizard pins real values that
            // persist via the mlx `[[parameter]]` bindings.
            max_context_tokens: 0,
            memory_budget_mb: 0,
        }
    }
}

impl GenerateParams {
    /// Inicjalizuj `GenerateParams` z deploy-time defaults dla MLX engine.
    /// `default_max_tokens` / `default_temperature` / `default_top_p` /
    /// `default_top_k` / `default_repeat_penalty` z `mlx` mapy nadpisuja
    /// hardcoded `Default` jako baseline. Request-time wartosci z OpenAI
    /// API maja priorytet wyzszy (dolaczane przez
    /// `merge_request_override`).
    pub fn from_mlx_deploy_defaults(
        defaults: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Self {
        let mut p = Self::default();
        if let Some(v) = defaults.get("default_max_tokens").and_then(|v| v.as_u64()) {
            p.max_tokens = v as u32;
        }
        if let Some(v) = defaults.get("default_temperature").and_then(|v| v.as_f64()) {
            p.temperature = v as f32;
        }
        if let Some(v) = defaults.get("default_top_p").and_then(|v| v.as_f64()) {
            p.top_p = v as f32;
        }
        if let Some(v) = defaults.get("default_top_k").and_then(|v| v.as_u64()) {
            p.top_k = v as u32;
        }
        if let Some(v) = defaults
            .get("default_repeat_penalty")
            .and_then(|v| v.as_f64())
        {
            p.repeat_penalty = v as f32;
        }
        // Keys match the `mlx_field` bindings in mlx.toml; they are re-derived
        // from the persisted config_json on every (re)deploy and restart.
        if let Some(v) = defaults.get("max_context_tokens").and_then(|v| v.as_u64()) {
            p.max_context_tokens = v as u32;
        }
        if let Some(v) = defaults.get("memory_budget_mb").and_then(|v| v.as_u64()) {
            p.memory_budget_mb = v as u32;
        }
        p
    }
}

/// Wynik generowania
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerateResult {
    pub text: String,
    /// What the model wrote in its reasoning channel, kept out of `text`.
    /// `None` when the model did not reason or the engine cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    pub tokens_generated: u32,
    /// Tokeny na sekunde - liczone od momentu wygenerowania 1-szego tokena (bez prefill)
    pub tokens_per_second: f64,
    pub prompt_tokens: u32,
    pub stop_reason: StopReason,
    /// Czas do pierwszego tokena w milisekundach (prefill + 1 forward pass + sampling)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_to_first_token_ms: Option<u64>,
    /// Calkowity czas generowania w milisekundach (prefill + decode)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_time_ms: Option<u64>,
}

/// Powod zatrzymania generowania
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    MaxTokens,
    StopSequence(String),
    EndOfText,
}

/// Pojedynczy token w streamie
#[derive(Debug, Clone)]
pub struct StreamToken {
    pub text: String,
    /// Reasoning written since the previous token, never part of `text`.
    /// Empty for an engine that does not separate the model's reasoning.
    pub reasoning: String,
    pub is_final: bool,
    /// Powód zakończenia - ustawiany WYŁĄCZNIE na tokenie finalnym (is_final=true).
    /// `None` dla fragmentów. Pozwala konsumentowi zmapować realny finish_reason
    /// zamiast twardego "stop". Backendy, które nie znają powodu, ustawiają
    /// `Some(StopReason::EndOfText)` na finale.
    pub finish_reason: Option<StopReason>,
    /// Twardy błąd silnika (np. llama_decode rc!=0, błąd MTP process). Ustawiany
    /// tylko na tokenie finalnym, gdy generacja przerwana błędem. Konsument musi
    /// propagować ten błąd zamiast cicho kończyć strumień jako "stop".
    pub error: Option<String>,
    /// Liczniki tokenów wypełniane WYŁĄCZNIE na tokenie finalnym (is_final=true),
    /// 0 na fragmentach. Per-request mieszczą się w u32; kumulacja globalna w górę
    /// (token_usage_daily) jest i64 i nigdy nie przenosi sumy tym kanałem.
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    /// Przepustowość faz raportowana przez silnik na tokenie finalnym: prefill
    /// (tokeny promptu / czas prefillu) i dekodowanie (tokeny generacji / czas
    /// generacji). 0.0 = silnik nie podał pomiaru (konsument wraca do wall-clock).
    pub prefill_tps: f32,
    pub completion_tps: f32,
    /// Czas do pierwszego tokena (ms) zmierzony WEWNĄTRZ silnika po granicach faz
    /// slotu, nie zegarem ściennym konsumenta. Ustawiany wyłącznie na tokenie
    /// finalnym; 0 = silnik nie podał pomiaru (konsument wraca do wall-clock).
    pub ttft_ms: u32,
}

/// Przepustowość prefillu w t/s. Pomiar silnika wygrywa: silnik zna realne
/// granice faz swojego slotu, a zegar konsumenta łapie dodatkowo kolejkę kanału
/// i harmonogram tokio. `engine_tps == 0.0` znaczy „silnik nie zmierzył" - tylko
/// wtedy liczymy z okna prefillu. Jeden kontrakt dla KAŻDEGO silnika, żeby
/// kolumny t/s z różnych backendów dało się porównywać.
pub fn prefill_tps(engine_tps: f32, prompt_tokens: u32, prefill_secs: f32) -> f32 {
    if engine_tps > 0.0 {
        engine_tps
    } else if prefill_secs > 0.0 && prompt_tokens > 0 {
        prompt_tokens as f32 / prefill_secs
    } else {
        0.0
    }
}

/// Przepustowość dekodowania w t/s, ta sama zasada co `prefill_tps`. Okno liczy
/// N-1 interwałów między pierwszym a ostatnim tokenem - pierwszy token nie ma
/// poprzednika, więc wliczenie go zawyżałoby tempo.
pub fn decode_tps(engine_tps: f32, completion_tokens: u32, decode_secs: f32) -> f32 {
    if engine_tps > 0.0 {
        engine_tps
    } else if decode_secs > 0.0 && completion_tokens > 1 {
        (completion_tokens - 1) as f32 / decode_secs
    } else {
        0.0
    }
}

/// Parametry embeddingów
#[derive(Debug, Clone)]
pub struct EmbeddingParams {
    pub texts: Vec<String>,
    pub normalize: bool,
}

/// Wynik obliczania embeddingów
#[derive(Debug, Clone)]
pub struct EmbeddingResult {
    pub embeddings: Vec<Vec<f32>>,
    pub dimensions: usize,
    /// Prompt tokens consumed across all inputs, when the engine tokenizes on
    /// its own (llama.cpp). `None` for engines that do not expose counts.
    pub prompt_tokens: Option<u32>,
}

/// Snapshot deploy-time parametrow zwiazanych z aktywnym modelem.
/// Wszystkie mapy `key → JSON value` - backend interpretuje per silnik
/// (np. llama-cpp czyta `ctx_size`/`n_gpu_layers`/`threads`/`batch_size`,
/// MLX trzyma `default_max_tokens`/`default_temperature` jako request-
/// time defaults). Empty snapshot = sensowne defaulty per backend.
#[derive(Debug, Default, Clone)]
pub struct DeployParamsSnapshot {
    pub llamacpp: std::collections::HashMap<String, serde_json::Value>,
    pub mlx: std::collections::HashMap<String, serde_json::Value>,
}

impl DeployParamsSnapshot {
    /// Convenience: legacy `gpu_layers` jako pojedyncze pole - trzymane
    /// dla zachowania prostej sciezki migracji starych callerow ktorzy
    /// znaja tylko `gpu_layers`.
    pub fn with_gpu_layers(layers: Option<u32>) -> Self {
        let mut s = Self::default();
        if let Some(l) = layers {
            s.llamacpp
                .insert("n_gpu_layers".into(), serde_json::json!(l));
        }
        s
    }
}

/// Interfejs silnika inferencji - implementowany przez backendy (llama.cpp, MLX)
#[async_trait]
pub trait InferenceEngine: Send + Sync {
    /// Nazwa backendu ("llamacpp", "mlx")
    fn backend_name(&self) -> &str;

    /// Lista obslugiwanych formatow modeli
    fn supported_formats(&self) -> Vec<String>;

    /// Zaladuj model z podanej sciezki. `deploy_params` niesie typed
    /// load-time tunables - llama-cpp czyta `ctx_size`/`n_gpu_layers`/
    /// `threads`/`batch_size`, MLX nic z load-time nie konsumuje
    /// (deploy defaults zyja przy modelu w `InferenceManager` i sa
    /// materializowane przy kazdym `generate`).
    async fn load_model(
        &self,
        model_path: &Path,
        deploy_params: &DeployParamsSnapshot,
    ) -> anyhow::Result<ModelInfo>;

    /// Wyladuj model z pamieci
    async fn unload_model(&self) -> anyhow::Result<()>;

    /// Informacje o zaladowanym modelu (None jesli nie zaladowany)
    fn model_info(&self) -> Option<ModelInfo>;

    /// Generuj tekst (blokujace - czeka na caly wynik)
    async fn generate(&self, params: GenerateParams) -> anyhow::Result<GenerateResult>;

    /// Generuj tekst ze streamingiem (zwraca kanal z tokenami)
    async fn generate_stream(
        &self,
        params: GenerateParams,
    ) -> anyhow::Result<mpsc::Receiver<StreamToken>>;

    /// Oblicz embeddingi (opcjonalne - nie kazdy backend wspiera)
    async fn embeddings(&self, _params: EmbeddingParams) -> anyhow::Result<EmbeddingResult> {
        anyhow::bail!(
            "Embeddingi nie są obsługiwane przez backend {}",
            self.backend_name()
        )
    }

    /// Czy model jest zaladowany?
    fn is_loaded(&self) -> bool {
        self.model_info().map(|m| m.loaded).unwrap_or(false)
    }
}

/// One embedded model resident in this process, with the engine that holds it.
struct LoadedModel {
    engine: Arc<dyn InferenceEngine>,
    /// Typed deploy params of this model: load-time tunables were consumed by
    /// the engine, request-time defaults are read per request by
    /// `LocalInferenceHandler` as the baseline under the request's own values.
    deploy_params: DeployParamsSnapshot,
}

/// Registry of the embedded generation models of this process, keyed by the
/// model name the router resolves a request to.
///
/// Every loaded model owns its engine instance, so several stay resident side
/// by side and a request reaches exactly the model it named. A single shared
/// engine cannot do that: loading a second model replaced the first while its
/// name stayed routable, and requests for it were answered by the newcomer.
pub struct InferenceManager {
    models: std::collections::HashMap<String, LoadedModel>,
}

impl InferenceManager {
    pub fn new() -> Self {
        Self {
            models: std::collections::HashMap::new(),
        }
    }

    /// Backends this binary can load a model with.
    pub fn available_backends() -> Vec<String> {
        #[allow(unused_mut)]
        let mut backends: Vec<String> = Vec::new();
        #[cfg(feature = "inference-llamacpp")]
        backends.push("llamacpp".to_string());
        // MLX runs through the Swift bridge, which exists only after its
        // callbacks were registered from libMLXBridge.dylib at startup.
        #[cfg(feature = "inference-mlx")]
        if mlx_swift_bridge::is_available() {
            backends.push("mlx".to_string());
        }
        backends
    }

    fn new_engine(backend: &str) -> Option<Arc<dyn InferenceEngine>> {
        match backend {
            #[cfg(feature = "inference-llamacpp")]
            "llamacpp" => Some(Arc::new(llamacpp::LlamaCppEngine::new())),
            #[cfg(feature = "inference-mlx")]
            "mlx" if mlx_swift_bridge::is_available() => {
                Some(Arc::new(mlx_swift_bridge::MlxSwiftEngine::new()))
            }
            _ => None,
        }
    }

    /// Engine and deploy params of a loaded model.
    pub fn model(
        &self,
        model_name: &str,
    ) -> Option<(Arc<dyn InferenceEngine>, DeployParamsSnapshot)> {
        self.models
            .get(model_name)
            .map(|m| (m.engine.clone(), m.deploy_params.clone()))
    }

    /// Names of the models currently resident.
    pub fn loaded_models(&self) -> Vec<String> {
        self.models.keys().cloned().collect()
    }

    /// Loads `model_path` under `model_name`. The backend comes from
    /// `preferred_backend`, otherwise from the path: a directory of safetensors
    /// is MLX, a `.gguf` file is llama.cpp. A model already resident under the
    /// same name is released first, so a redeploy reloads in place.
    pub async fn load_model(
        &mut self,
        model_name: &str,
        model_path: &Path,
        deploy_params: DeployParamsSnapshot,
        preferred_backend: Option<&str>,
    ) -> anyhow::Result<ModelInfo> {
        let backend = match preferred_backend {
            Some(backend) => backend,
            None if model_path.is_dir() => "mlx",
            None => match model_path.extension().and_then(|e| e.to_str()) {
                Some("gguf") => "llamacpp",
                Some("safetensors") | Some("mlx") => "mlx",
                other => anyhow::bail!(
                    "Brak backendu obslugujacego format '{}'",
                    other.unwrap_or("")
                ),
            },
        };
        let engine = Self::new_engine(backend)
            .ok_or_else(|| anyhow::anyhow!("Backend '{}' nie jest dostępny", backend))?;

        self.unload_model(model_name).await?;
        let info = engine.load_model(model_path, &deploy_params).await?;
        self.models.insert(
            model_name.to_string(),
            LoadedModel {
                engine,
                deploy_params,
            },
        );
        Ok(info)
    }

    /// Releases the model held under `model_name`; other models stay resident.
    /// A request already generating keeps its engine alive until it finishes.
    pub async fn unload_model(&mut self, model_name: &str) -> anyhow::Result<()> {
        if let Some(loaded) = self.models.remove(model_name) {
            loaded.engine.unload_model().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod throughput_tests {
    use super::{decode_tps, prefill_tps};

    #[test]
    fn engine_measurement_wins_over_wall_clock() {
        // Zegar konsumenta dałby tu 4x mniej - pomiar silnika nie może przegrać.
        assert_eq!(prefill_tps(800.0, 512, 2.0), 800.0);
        assert_eq!(decode_tps(120.0, 101, 10.0), 120.0);
    }

    #[test]
    fn wall_clock_fills_in_when_engine_is_silent() {
        assert_eq!(prefill_tps(0.0, 512, 2.0), 256.0);
        // N-1 interwałów: 101 tokenów w 10 s to 10 t/s, nie 10.1.
        assert_eq!(decode_tps(0.0, 101, 10.0), 10.0);
    }

    #[test]
    fn unmeasurable_stays_zero_instead_of_fabricated() {
        assert_eq!(prefill_tps(0.0, 0, 2.0), 0.0);
        assert_eq!(prefill_tps(0.0, 512, 0.0), 0.0);
        // Jeden token nie ma okna dekodowania.
        assert_eq!(decode_tps(0.0, 1, 10.0), 0.0);
        assert_eq!(decode_tps(0.0, 100, 0.0), 0.0);
    }
}
