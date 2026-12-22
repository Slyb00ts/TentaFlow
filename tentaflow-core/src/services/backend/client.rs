// =============================================================================
// Plik: services/backend/client.rs
// Opis: HTTP client dla komunikacji z backendami LLM (OpenAI, Azure OpenAI,
//       NVIDIA NIM, lokalne modele). Obsluguje chat completions (streaming
//       i non-streaming), embeddings, audio transcription (Whisper), vision.
// =============================================================================

use crate::config::ServiceBackend;
use crate::error::{CoreError, Result};
use crate::services::limiter::{HoldUntilEnd, ServiceLimiter, ServicePermit};
use crate::services::runtime::circuit_breaker::CallGuard;
use crate::services::runtime::{CircuitBreaker, CircuitBreakerConfig};

use crate::api::openai::types::*;

use reqwest::{Client, StatusCode};
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, error, warn};

/// A reachable host accepts a connection within seconds; waiting the whole
/// silence budget for one only delays the breaker and the next candidate.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

// Dla streaming support
use futures::stream::{Stream, StreamExt};
use std::pin::Pin;

/// HTTP Client dla pojedynczego backendu.
///
/// Uzywa reqwest::Client z connection pooling i timeout.
/// Kazdy backend ma wlasna instancje klienta z osobna konfiguracja.
pub struct BackendClient {
    /// Konfiguracja backendu
    config: ServiceBackend,

    /// HTTP client (reqwest) - reusable, z connection pooling
    client: Client,

    /// API key dla tego backendu (wyekstraktowany z ConnectionType)
    #[allow(dead_code)]
    api_key: String,

    /// Pre-built Authorization header (unika format!() w kazdym requescie)
    auth_header_value: String,

    /// URL backendu (wyekstraktowany z ConnectionType dla szybkiego dostepu)
    url: String,

    /// Custom endpoint path (opcjonalny, wyekstraktowany z ConnectionType)
    #[allow(dead_code)]
    custom_endpoint: Option<String>,

    /// Request format transformation (wyekstraktowany z ConnectionType)
    request_format: Option<String>,

    /// Circuit breaker dla ochrony przed awariami
    circuit_breaker: CircuitBreaker,

    /// Pre-built URL dla /chat/completions (lub custom_endpoint)
    chat_completions_url: String,

    /// Pre-built URL dla /embeddings
    embeddings_url: String,

    /// Pre-built URL dla /audio/transcriptions
    audio_transcriptions_url: String,
    audio_speech_url: String,

    /// Pre-built URL dla /rerank (cross-encoder reranking)
    rerank_url: String,

    /// Pre-built URL dla /parse (RAG E1.2 - vision document parse, multipart image)
    parse_url: String,

    /// Pre-built URL dla /infer (typed surface Documents - detektory struktury
    /// yolox/table/graphic/OCR; fundament flow-ingestu RAG)
    infer_url: String,

    /// Typed request-time parameters z `services.config_json` propagowane
    /// przez `LiveHandlesCache`. Backend materializuje je przy kazdym
    /// requestcie:
    ///   * `ollama_options` → pole `options` w POST body do `/api/generate`/
    ///     `/api/chat`.
    ///   * `python_request` → ekstra fields w POST body do generic Python
    ///     wrappera (qwen-asr, kyutai-tts, xtts itd.). Multipart audio
    ///     dostaje to jako pole `data=<json>`.
    ///   * `whisper_overridable` / `mlx_overridable` - deploy defaults z
    ///     `request_override = true`; konsumowane przez embedded loader, nie
    ///     przez BackendClient (dla HTTP/QUIC trafia przez python_request).
    request_overrides: tentaflow_protocol::RequestTimeParameters,
    /// The request fields the engine behind this client accepts
    /// (`[engine.accepted_request_fields]`); `None` sends requests as they are.
    accepted_fields: Option<crate::services::manifest::AcceptedRequestFields>,
    tentaforge_chat: bool,
    /// The engine reads WAV alone (`[engine] transcription_wav`): an upload is
    /// decoded and sent as 16 kHz mono WAV.
    transcription_wav: bool,

    /// In-flight limit of the service this client talks to. Comes from the
    /// node-global map (`services::limiter`), so rebuilding the client does not
    /// reset it. `None` for a client that belongs to no service (tests, ad-hoc
    /// probes): nothing is limited.
    limiter: Option<Arc<ServiceLimiter>>,

    /// Lazily-initialised ChatGPT subscription (Codex) credential cache. Only
    /// populated when `request_format == "codex"`; holds the refreshed
    /// access/refresh tokens parsed from the pasted `~/.codex/auth.json`.
    codex_creds: super::codex::CodexCredsCache,
}

/// Waliduje kształt odpowiedzi serwisu document-parse. `Ok(())` gdy odpowiedź
/// jest poprawna (ma `markdown` jako string LUB `blocks` jako array i nie niesie
/// pola `error`). `Err(detail)` gdy odpowiedź jest popsuta - wtedy caller MUSI
/// zwrócić błąd zamiast cichego pustego sukcesu, żeby failover schodził dalej.
/// "Walidny pusty wynik" (`{"markdown":"","blocks":[]}`) przechodzi jako Ok.
fn validate_document_parse_shape(body: &serde_json::Value) -> std::result::Result<(), String> {
    if body.get("error").is_some() {
        return Err(body
            .get("error")
            .map(|e| e.to_string())
            .unwrap_or_else(|| "error field present".to_string()));
    }
    let has_markdown = body.get("markdown").map(|v| v.is_string()).unwrap_or(false);
    let has_blocks = body.get("blocks").map(|v| v.is_array()).unwrap_or(false);
    if has_markdown || has_blocks {
        Ok(())
    } else {
        Err("missing markdown(string)/blocks(array)".to_string())
    }
}

/// Mapuje NIM-owy response `/v1/infer` (`{"data":[{index, …}]}`) na płaską listę
/// `DocRegion`. Obsługuje OBA kształty z serwerów `tentaflow-containers/vision`:
/// yolox (`bounding_boxes`: mapa klasa→boxy 0..1) i OCR (`text_detections`:
/// poligon + tekst). Brak rozpoznanego kształtu = brak regionów dla wpisu (nie
/// błąd - pusta strona jest legalna), więc parser nigdy nie panikuje.
fn parse_nim_infer_regions(body: &serde_json::Value) -> Vec<tentaflow_protocol::DocRegion> {
    use tentaflow_protocol::{DocRegion, OcrSpan};

    let mut regions = Vec::new();
    let Some(data) = body.get("data").and_then(|v| v.as_array()) else {
        return regions;
    };

    for entry in data {
        // yolox: bounding_boxes = { "<class>": [ {x_min,y_min,x_max,y_max,confidence}, … ] }.
        if let Some(by_class) = entry.get("bounding_boxes").and_then(|v| v.as_object()) {
            for (class_name, boxes) in by_class {
                let Some(boxes) = boxes.as_array() else {
                    continue;
                };
                for b in boxes {
                    let bbox = [
                        json_f32(b.get("x_min")),
                        json_f32(b.get("y_min")),
                        json_f32(b.get("x_max")),
                        json_f32(b.get("y_max")),
                    ];
                    regions.push(DocRegion {
                        class: class_name.clone(),
                        bbox,
                        score: json_f32(b.get("confidence")),
                        cells: None,
                        ocr_spans: None,
                    });
                }
            }
        }

        // OCR: text_detections = [ { text_prediction:{text,confidence},
        //                            bounding_box:{points:[{x,y}×4]} }, … ].
        if let Some(detections) = entry.get("text_detections").and_then(|v| v.as_array()) {
            for det in detections {
                let pred = det.get("text_prediction");
                let text = pred
                    .and_then(|p| p.get("text"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let score = json_f32(pred.and_then(|p| p.get("confidence")));
                // Poligon 0..1 → osiowo-równoległa obwiednia (min/max po punktach).
                let bbox = polygon_bbox(
                    det.get("bounding_box")
                        .and_then(|bb| bb.get("points"))
                        .and_then(|v| v.as_array()),
                );
                regions.push(DocRegion {
                    class: "text".to_string(),
                    bbox,
                    score,
                    cells: None,
                    ocr_spans: Some(vec![OcrSpan { bbox, text, score }]),
                });
            }
        }
    }

    regions
}

/// Whether an engine's error says it takes no tools: vLLM started without a tool
/// parser, llama.cpp without `--jinja`, Ollama and hosted providers for a model
/// that cannot call them. None of them has an error code for it.
fn refuses_tools(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    ["--tool-call-parser", "tools param requires", "support tool"]
        .iter()
        .any(|said| error.contains(said))
}

/// Konwersja liczby JSON na f32 z domyślnym 0.0 (brakujące/nie-liczbowe pole).
fn json_f32(v: Option<&serde_json::Value>) -> f32 {
    v.and_then(|v| v.as_f64()).unwrap_or(0.0) as f32
}

/// Obwiednia [x_min,y_min,x_max,y_max] z listy punktów poligonu `[{x,y}, …]`.
/// Pusta/niepoprawna lista → zerowy bbox (region i tak niesie tekst+score).
fn polygon_bbox(points: Option<&Vec<serde_json::Value>>) -> [f32; 4] {
    let Some(points) = points else {
        return [0.0; 4];
    };
    let mut x_min = f32::INFINITY;
    let mut y_min = f32::INFINITY;
    let mut x_max = f32::NEG_INFINITY;
    let mut y_max = f32::NEG_INFINITY;
    let mut seen = false;
    for p in points {
        let x = json_f32(p.get("x"));
        let y = json_f32(p.get("y"));
        x_min = x_min.min(x);
        y_min = y_min.min(y);
        x_max = x_max.max(x);
        y_max = y_max.max(y);
        seen = true;
    }
    if seen {
        [x_min, y_min, x_max, y_max]
    } else {
        [0.0; 4]
    }
}

/// The part of an HTTP handle's signature that names its key: empty for no key,
/// else a digest of it. A handle built with another key is another handle (an
/// engine respawned on its port answers a new bearer), and the key itself is in
/// no signature or log.
pub(crate) fn auth_marker(api_key: &str) -> String {
    use sha2::Digest;
    if api_key.is_empty() {
        return String::new();
    }
    let digest = sha2::Sha256::digest(api_key.as_bytes());
    format!("#auth:{}", hex::encode(&digest[..8]))
}

impl BackendClient {
    /// Tworzy nowy backend client.
    ///
    /// Ekstraktuje pola z ConnectionType::OpenAIApi i konfiguruje HTTP client.
    /// Wczytuje API key z config lub zmiennej srodowiskowej.
    ///
    /// Parametry:
    /// - config: ServiceBackend z ConnectionType::OpenAIApi
    /// - circuit_breaker_config: Konfiguracja circuit breakera (opcjonalna, domyslna jesli None)
    ///
    /// Zwraca: Instancje BackendClient
    /// Bledy: ConfigError jesli ConnectionType nie jest OpenAIApi lub API key nie jest ustawiony
    pub fn new(
        config: ServiceBackend,
        circuit_breaker_config: Option<CircuitBreakerConfig>,
    ) -> Result<Self> {
        Self::with_overrides(
            config,
            circuit_breaker_config,
            tentaflow_protocol::RequestTimeParameters::default(),
        )
    }

    /// Wariant `new` przyjmujacy typed request-time overrides z
    /// `LiveHandlesCache`. Wartosci sa serializowane do request body przy
    /// kazdym chat/transcription/speech callu.
    pub fn with_overrides(
        config: ServiceBackend,
        circuit_breaker_config: Option<CircuitBreakerConfig>,
        request_overrides: tentaflow_protocol::RequestTimeParameters,
    ) -> Result<Self> {
        use crate::config::ConnectionType;

        // Ekstraktuj pola z ConnectionType::OpenAIApi
        let (url, api_key_opt, api_key_env_opt, custom_endpoint, request_format) =
            match &config.connection {
                ConnectionType::OpenAIApi {
                    url,
                    api_key,
                    api_key_env,
                    custom_endpoint,
                    request_format,
                    ..
                } => (
                    url.clone(),
                    api_key.clone(),
                    api_key_env.clone(),
                    custom_endpoint.clone(),
                    request_format.clone(),
                ),
                ConnectionType::QUIC { .. } => {
                    return Err(CoreError::ConfigError {
                        message: "BackendClient wymaga ConnectionType::OpenAIApi, otrzymano QUIC"
                            .to_string(),
                        source: anyhow::anyhow!("Invalid connection type for BackendClient"),
                    }
                    .into());
                }
            };

        // Wczytaj API key: priorytet dla direct key, fallback do env var
        let api_key = if let Some(key) = api_key_opt {
            key
        } else if let Some(env_var) = api_key_env_opt {
            std::env::var(&env_var).map_err(|_| CoreError::ConfigError {
                message: format!("Zmienna środowiskowa '{}' nie jest ustawiona", env_var),
                source: anyhow::anyhow!("Missing API key env var"),
            })?
        } else {
            return Err(CoreError::ConfigError {
                message: "Brak api_key ani api_key_env w konfiguracji backend".to_string(),
                source: anyhow::anyhow!("No API key configured"),
            }
            .into());
        };

        // `timeout_ms` bounds SILENCE, not the whole exchange: a streamed answer
        // that keeps arriving behind a busy model is still working, and a
        // total limit cut it mid-body ("error decoding response body") after
        // 600 s. A backend that goes quiet, or never answers a non-streamed
        // request, is still caught after the same time.
        let budget = Duration::from_millis(config.timeout_ms);
        let client = Client::builder()
            .connect_timeout(budget.min(CONNECT_TIMEOUT))
            .read_timeout(budget)
            .pool_max_idle_per_host(config.max_concurrent) // idle pool size only; the in-flight limit is `limiter`
            .build()
            .map_err(|e| CoreError::InternalError {
                message: "Nie można utworzyć HTTP client".to_string(),
                source: Some(e.into()),
            })?;

        // Utworz circuit breaker z konfiguracja
        let cb_config = circuit_breaker_config.unwrap_or_else(|| CircuitBreakerConfig::default());
        let backend_name = url.clone();
        let circuit_breaker = CircuitBreaker::new(backend_name, cb_config);

        let auth_header_value = format!("Bearer {}", api_key);

        // Pre-build URL-e dla poszczegolnych endpointow
        let base = url.trim_end_matches('/');
        let chat_completions_url = format!(
            "{}{}",
            base,
            custom_endpoint.as_deref().unwrap_or("/chat/completions")
        );
        let embeddings_url = format!("{}/embeddings", base);
        let audio_transcriptions_url = format!("{}/audio/transcriptions", base);
        let audio_speech_url = format!("{}/audio/speech", base);
        let rerank_url = format!("{}/rerank", base);
        let parse_url = format!("{}/parse", base);
        let infer_url = format!("{}/infer", base);

        debug!(
            "Backend client utworzony dla: {} (timeout: {}ms, circuit breaker: enabled)",
            url, config.timeout_ms
        );

        Ok(Self {
            config,
            url,
            custom_endpoint,
            request_format,
            client,
            api_key,
            auth_header_value,
            circuit_breaker,
            chat_completions_url,
            embeddings_url,
            audio_transcriptions_url,
            audio_speech_url,
            rerank_url,
            parse_url,
            infer_url,
            request_overrides,
            accepted_fields: None,
            tentaforge_chat: false,
            transcription_wav: false,
            limiter: None,
            codex_creds: tokio::sync::RwLock::new(None),
        })
    }

    #[cfg(test)]
    pub(crate) fn circuit_breaker(&self) -> &CircuitBreaker {
        &self.circuit_breaker
    }

    /// Takes what the manifest of the engine behind this client says about
    /// its requests: the fields it accepts (the rest is dropped before a
    /// request is sent) and whether it reads WAV alone.
    pub fn for_engine(mut self, engine: Option<&crate::services::manifest::Engine>) -> Self {
        self.tentaforge_chat = engine.is_some_and(|engine| engine.id == "tentaforge");
        self.accepted_fields = engine.and_then(|engine| engine.accepted_request_fields.clone());
        self.transcription_wav = engine.is_some_and(|engine| engine.transcription_wav);
        self
    }

    /// Drops every top-level field of `body` outside `accepted`. The engine
    /// refuses a request carrying a field it does not act on, and the fields a
    /// caller may send are a superset of any one engine's.
    fn retain_accepted(body: &mut serde_json::Value, accepted: Option<&[String]>) {
        let (Some(accepted), Some(fields)) = (accepted, body.as_object_mut()) else {
            return;
        };
        fields.retain(|name, _| accepted.iter().any(|kept| kept == name));
    }

    fn accepted_chat_fields(&self) -> Option<&[String]> {
        self.accepted_fields.as_ref()?.chat.as_deref()
    }

    /// Attaches the in-flight limit of the service this client talks to.
    pub fn with_limiter(mut self, limiter: Arc<ServiceLimiter>) -> Self {
        self.limiter = Some(limiter);
        self
    }

    /// Takes a slot of the service's in-flight limit, waiting at most the
    /// service's `timeout_ms`. Called at the point a request is about to be sent
    /// and held by the caller until the call (or the stream) ends. `None` when
    /// the client has no limit.
    pub(crate) async fn acquire_slot(&self) -> Result<Option<ServicePermit>> {
        match &self.limiter {
            Some(limiter) => Ok(Some(limiter.acquire().await?)),
            None => Ok(None),
        }
    }

    /// Sprawdza circuit breaker - zwraca blad jesli backend niedostepny (OPEN)
    fn check_circuit_breaker(&self) -> Result<CallGuard> {
        match self.circuit_breaker.admit() {
            Some(guard) => Ok(guard),
            None => Err(CoreError::BackendUnavailable {
                backend_url: self.url.clone(),
                reason: "circuit breaker open".to_string(),
            }
            .into()),
        }
    }

    /// Zastosuj model_name_override na podanym modelu jesli skonfigurowano
    fn apply_model_override(&self, model: &mut String) {
        if let Some(override_name) = &self.config.model_name_override {
            debug!("Model override: {} -> {}", model, override_name);
            *model = override_name.clone();
        }
    }

    /// Wstrzykuje typed request-time overrides do body chat completion:
    ///   * `ollama_options` → `body.options[key] = value`. Ollama API
    ///     czyta options z root POST body do `/api/generate`/`/api/chat`.
    ///   * `python_request` → top-level `body[key] = value`. Generic
    ///     Python wrappery oczekuja zaplanowanych pol w glownym body.
    /// Whisper/mlx overridable NIE ida tu - tylko przez audio paths
    /// (transcribe).
    fn apply_chat_overrides(&self, body: &mut serde_json::Value) {
        let Some(obj) = body.as_object_mut() else {
            return;
        };
        if !self.request_overrides.ollama_options.is_empty() {
            let options = obj
                .entry("options")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if let Some(opts) = options.as_object_mut() {
                for kv in &self.request_overrides.ollama_options {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&kv.value_json) {
                        opts.insert(kv.key.clone(), v);
                    }
                }
            }
        }
        for kv in &self.request_overrides.python_request {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&kv.value_json) {
                obj.insert(kv.key.clone(), v);
            }
        }
        // The Qwen4 template rejects TentaFlow's "none" spelling with HTTP 400.
        if self.tentaforge_chat
            && obj.get("model").and_then(|v| v.as_str()).is_some_and(|name| {
                name.to_ascii_lowercase().contains("qwen4")
            })
            && obj.get("reasoning_effort").and_then(|v| v.as_str()) == Some("none")
        {
            obj.insert("reasoning_effort".into(), "off".into());
        }
    }

    /// Wariant dla audio multipart: zwraca pole `data=<json>` ktore
    /// nalezy dolepic do `multipart::Form` gdy `python_request` jest
    /// niepusty. Wrappery Python parsuja `data` jako JSON i applikuja
    /// wartosci do request handler. Pusty Vec → None (brak field do
    /// dolepienia).
    fn audio_overrides_data_field(&self) -> Option<String> {
        if self.request_overrides.python_request.is_empty() {
            return None;
        }
        let mut map = serde_json::Map::new();
        for kv in &self.request_overrides.python_request {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&kv.value_json) {
                map.insert(kv.key.clone(), v);
            }
        }
        if map.is_empty() {
            None
        } else {
            Some(serde_json::Value::Object(map).to_string())
        }
    }

    /// Wysyla chat completion request do backendu.
    ///
    /// Parsuje request do JSON, wysyla POST do /v1/chat/completions,
    /// i zwraca sparsowana odpowiedz.
    pub async fn chat_completion(
        &self,
        mut request: ChatCompletionRequest,
    ) -> Result<ChatCompletionResponse> {
        // The slot comes first: a request that gave up waiting for one must not
        // have used up a half-open probe of the breaker.
        let _slot = self.acquire_slot().await?;
        let _probe = self.check_circuit_breaker()?;
        self.apply_model_override(&mut request.model);

        // ChatGPT subscription (Codex) speaks the Responses API at a different
        // endpoint with OAuth-token auth - handled by a dedicated adapter.
        if self.request_format.as_deref() == Some("codex") {
            return super::codex::chat_completion(
                &self.client,
                &self.url,
                &self.codex_creds,
                &self.api_key,
                &request,
            )
            .await;
        }

        let url = &self.chat_completions_url;
        debug!("Wysylanie chat completion do: {}", url);

        // Buduj body: priorytet ma `transform_request` dla non-OpenAI
        // formatow, w przeciwnym razie OpenAI-spec request. Po wybraniu
        // bazowego body wstrzykujemy `request_overrides` (Ollama options,
        // python_request extra fields).
        let mut body = if self.needs_transform() {
            self.transform_request(&request)?
        } else {
            serde_json::to_value(&request).map_err(|e| CoreError::InternalError {
                message: "serializacja chat request".to_string(),
                source: Some(e.into()),
            })?
        };
        self.apply_chat_overrides(&mut body);
        Self::retain_accepted(&mut body, self.accepted_chat_fields());

        let response = self
            .client
            .post(url)
            .header("Authorization", self.auth_header_value.as_str())
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                let error = self.map_reqwest_error(e);
                self.circuit_breaker.record_failure();
                error
            })?;

        let status = response.status();
        debug!("Response status: {}", status);

        // Sprawdz status code
        if !status.is_success() {
            return Err(self.chat_error(status, response, &body).await.into());
        }

        // Parsuj JSON response
        // Jesli backend wymaga transformacji odpowiedzi (np. PaddleOCR), parsuj jako Value i transformuj
        let completion = if self.request_format.as_deref() == Some("paddleocr") {
            let response_value = response.json::<serde_json::Value>().await.map_err(|e| {
                CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować odpowiedzi: {}", e),
                    source: Some(e.into()),
                }
            })?;

            self.transform_response(&response_value)?
        } else {
            response
                .json::<ChatCompletionResponse>()
                .await
                .map_err(|e| CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować odpowiedzi: {}", e),
                    source: Some(e.into()),
                })?
        };

        debug!(
            "Chat completion OK: {} tokens",
            completion
                .usage
                .as_ref()
                .map(|u| u.total_tokens)
                .unwrap_or(0)
        );

        self.circuit_breaker.record_success();

        Ok(completion)
    }

    /// Wysyla streaming chat completion request do backendu.
    ///
    /// Zwraca Stream chunkow SSE zamiast pojedynczej odpowiedzi.
    pub async fn chat_completion_stream(
        &self,
        mut request: ChatCompletionRequest,
    ) -> Result<Pin<Box<dyn Stream<Item = Result<ChatCompletionChunk>> + Send>>> {
        let slot = self.acquire_slot().await?;
        let _probe = self.check_circuit_breaker()?;

        // Wymuszamy stream = true
        request.stream = true;

        self.apply_model_override(&mut request.model);

        if self.request_format.as_deref() == Some("codex") {
            let stream = super::codex::chat_completion_stream(
                &self.client,
                &self.url,
                &self.codex_creds,
                &self.api_key,
                &request,
            )
            .await?;
            return Ok(Box::pin(HoldUntilEnd::new(stream, slot)));
        }

        let url = &self.chat_completions_url;
        debug!("Wysylanie streaming chat completion do: {}", url);

        // Buduj body z typed request-time overrides (jak chat_completion).
        let mut body = serde_json::to_value(&request).map_err(|e| CoreError::InternalError {
            message: "serializacja stream request".to_string(),
            source: Some(e.into()),
        })?;
        self.apply_chat_overrides(&mut body);
        Self::retain_accepted(&mut body, self.accepted_chat_fields());

        let response = self
            .client
            .post(url)
            .header("Authorization", self.auth_header_value.as_str())
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                let error = self.map_reqwest_error(e);
                self.circuit_breaker.record_failure();
                error
            })?;

        let status = response.status();
        debug!("Streaming response status: {}", status);

        // Sprawdz status code
        if !status.is_success() {
            return Err(self.chat_error(status, response, &body).await.into());
        }

        // Konwertuj response na byte stream
        let byte_stream = response.bytes_stream();

        // Przetwarz byte stream na SSE chunks
        let backend_url = self.url.clone();
        let stream = byte_stream
            .map(move |chunk_result| {
                chunk_result.map_err(|e| CoreError::NetworkError {
                    message: format!("Błąd czytania streamu: {}", e),
                    source: e.into(),
                })
            })
            .scan(String::new(), move |buffer, chunk_result| {
                let chunk = match chunk_result {
                    Ok(c) => c,
                    Err(e) => return futures::future::ready(Some(vec![Err(e)])),
                };

                // Dodaj nowe bajty do bufora (unika alokacji Cow::Owned gdy UTF-8 poprawne)
                match std::str::from_utf8(&chunk) {
                    Ok(s) => buffer.push_str(s),
                    Err(_) => buffer.push_str(&String::from_utf8_lossy(&chunk)),
                }

                // Parsuj linie zakonczone \n
                let mut results = Vec::new();
                while let Some(newline_pos) = buffer.find('\n') {
                    let line: String = buffer[..newline_pos].into();
                    buffer.drain(..=newline_pos);

                    // Pomin puste linie
                    if line.trim().is_empty() {
                        continue;
                    }

                    // Parsuj SSE line: "data: {...}" lub "data: [DONE]"
                    if let Some(json_str) = line.strip_prefix("data: ") {
                        // Sprawdz czy to [DONE]
                        if json_str.trim() == "[DONE]" {
                            debug!("Stream zakonczony [DONE]");
                            continue;
                        }

                        // Parsuj JSON do ChatCompletionChunk
                        debug!("Raw SSE JSON: {}", json_str);
                        match serde_json::from_str::<ChatCompletionChunk>(json_str) {
                            Ok(chunk) => {
                                debug!(
                                    "Parsed chunk: id={}, choices={} deltas",
                                    chunk.id,
                                    chunk.choices.len()
                                );
                                if let Some(first_choice) = chunk.choices.first() {
                                    debug!(
                                        "   Delta content: {:?}, reasoning: {:?}",
                                        first_choice.delta.content,
                                        first_choice.delta.reasoning_content
                                    );
                                }
                                results.push(Ok(chunk))
                            }
                            Err(e) => {
                                warn!("Nie mozna sparsowac chunk: {} - blad: {}", json_str, e);
                                results.push(Err(CoreError::BackendError {
                                    backend_url: backend_url.clone(),
                                    message: format!("Nieprawidłowy JSON w SSE chunk: {}", e),
                                    source: Some(e.into()),
                                }));
                            }
                        }
                    }
                }

                // Zawsze zwracaj Some - None konczy stream!
                // Pusta lista zostanie odfiltrowana przez flat_map
                futures::future::ready(Some(results))
            })
            .flat_map(futures::stream::iter)
            .map(|result| result.map_err(|e| e.into())); // Konwertuj CoreError -> anyhow::Error

        // The slot is held while the body is read, not only until the headers
        // arrive: the backend is busy for the whole generation.
        Ok(Box::pin(HoldUntilEnd::new(Box::pin(stream), slot)))
    }

    /// Mapuje reqwest::Error na CoreError.
    ///
    /// Rozroznia typy bledow (timeout, network, etc.) i zwraca odpowiedni CoreError.
    fn map_reqwest_error(&self, err: reqwest::Error) -> CoreError {
        if err.is_timeout() {
            CoreError::Timeout {
                backend_url: self.url.clone(),
                timeout_ms: self.config.timeout_ms,
            }
        } else if err.is_connect() {
            CoreError::BackendUnavailable {
                backend_url: self.url.clone(),
                reason: format!("connection failed: {err}"),
            }
        } else if err.is_request() {
            CoreError::NetworkError {
                message: format!("Błąd połączenia z backendem: {}", self.url),
                source: err.into(),
            }
        } else {
            CoreError::BackendError {
                backend_url: self.url.clone(),
                message: format!("Błąd reqwest: {}", err),
                source: Some(err.into()),
            }
        }
    }

    /// The error behind a non-success answer to a chat request `sent`. A refusal
    /// of tools has its own type, because the caller can ask again without them;
    /// it says nothing about the engine's health, whatever status it comes with.
    async fn chat_error(
        &self,
        status: StatusCode,
        response: reqwest::Response,
        sent: &serde_json::Value,
    ) -> CoreError {
        let error_body = response.text().await.unwrap_or_default();
        let message = match serde_json::from_str::<ErrorResponse>(&error_body) {
            Ok(parsed) => format!(
                "Backend error: {} ({})",
                parsed.error.message, parsed.error.error_type
            ),
            Err(_) => format!(
                "Backend zwrócił błąd HTTP {}: {}",
                status,
                error_body.chars().take(200).collect::<String>()
            ),
        };
        if sent.get("tools").is_some() && refuses_tools(&error_body) {
            return CoreError::ToolsUnsupported { message };
        }
        // A 4xx is the request being wrong, so the breaker does not count it.
        if status.is_server_error() {
            self.circuit_breaker.record_failure();
        }
        error!("{}", message);
        self.status_error(status, message)
    }

    /// The error for a non-success HTTP status. A 5xx is the backend failing,
    /// not the request being wrong - the same split the circuit breaker makes -
    /// so it becomes `BackendUnavailable`, which callers above a flow run can
    /// still recognise after the run has flattened it to text.
    fn status_error(&self, status: StatusCode, message: String) -> CoreError {
        if status.is_server_error() {
            CoreError::BackendUnavailable {
                backend_url: self.url.clone(),
                reason: message,
            }
        } else {
            CoreError::BackendError {
                backend_url: self.url.clone(),
                message,
                source: None,
            }
        }
    }

    /// Wysyla embeddings request do backendu (pelna wersja z EmbeddingRequest).
    ///
    /// Wysyla POST do /v1/embeddings z pelnym EmbeddingRequest i zwraca
    /// pelny EmbeddingResponse (zgodny z OpenAI API).
    pub async fn embeddings_request(
        &self,
        mut request: EmbeddingRequest,
    ) -> Result<EmbeddingResponse> {
        // The slot comes first: a request that gave up waiting for one must not
        // have used up a half-open probe of the breaker.
        let _slot = self.acquire_slot().await?;
        let _probe = self.check_circuit_breaker()?;
        self.apply_model_override(&mut request.model);

        // Wymuszamy base64 jako format TRANSPORTU do backendu: vLLM/OpenAI-compatible
        // zwracają wtedy każdy wektor jako base64 spakowanych f32 LE (jeden decode
        // na wektor) zamiast tablicy tysięcy liczb JSON. `EmbeddingData` deserializuje
        // oba formaty, więc backend bez wsparcia base64 (zwraca tablicę) też działa.
        // Wektory pozostają bit-identyczne. To wyłącznie format na drucie - API-level
        // `encoding_format` żądany przez zewnętrznego klienta jest materializowany przy
        // re-serializacji odpowiedzi w warstwie API, nie tutaj.
        request.encoding_format = Some("base64".to_string());

        let url = &self.embeddings_url;

        debug!(
            "Wysylanie embeddings request do: {} (model: {})",
            url, request.model
        );

        // Wyslij POST request
        let mut body = serde_json::to_value(&request).map_err(|e| CoreError::InternalError {
            message: "serializacja embeddings request".to_string(),
            source: Some(e.into()),
        })?;
        Self::retain_accepted(
            &mut body,
            self.accepted_fields
                .as_ref()
                .and_then(|accepted| accepted.embeddings.as_deref()),
        );

        let response = self
            .client
            .post(url)
            .header("Authorization", self.auth_header_value.as_str())
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                let error = self.map_reqwest_error(e);
                self.circuit_breaker.record_failure();
                error
            })?;

        let status = response.status();
        debug!("Embeddings response status: {}", status);

        // Sprawdz status code
        if !status.is_success() {
            if status.is_server_error() {
                self.circuit_breaker.record_failure();
            }
            let error_body = response.text().await.unwrap_or_else(|_| String::new());
            let message = format!("Embeddings API error ({}): {}", status, error_body);
            return Err(self.status_error(status, message).into());
        }

        // Parsuj JSON response
        let embedding_response =
            response
                .json::<EmbeddingResponse>()
                .await
                .map_err(|e| CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować embeddings response: {}", e),
                    source: Some(e.into()),
                })?;

        debug!(
            "Otrzymano embeddings response: {} embeddingow",
            embedding_response.data.len()
        );

        self.circuit_breaker.record_success();

        Ok(embedding_response)
    }

    /// Wysyla rerank request do backendu (cross-encoder).
    ///
    /// POST do /v1/rerank (vLLM `--task score`, OpenAI/Cohere-compatible).
    /// Zwraca wyniki z `index` (pozycja w oryginalnej liście) + `relevance_score`.
    pub async fn rerank_request(&self, mut request: RerankRequest) -> Result<RerankResponse> {
        // The slot comes first: a request that gave up waiting for one must not
        // have used up a half-open probe of the breaker.
        let _slot = self.acquire_slot().await?;
        let _probe = self.check_circuit_breaker()?;
        self.apply_model_override(&mut request.model);

        let url = &self.rerank_url;
        debug!(
            "Wysylanie rerank request do: {} (model: {}, docs: {})",
            url,
            request.model,
            request.documents.len()
        );

        let response = self
            .client
            .post(url)
            .header("Authorization", self.auth_header_value.as_str())
            .header("Content-Type", "application/json")
            .json(&request)
            .send()
            .await
            .map_err(|e| {
                let error = self.map_reqwest_error(e);
                self.circuit_breaker.record_failure();
                error
            })?;

        let status = response.status();
        debug!("Rerank response status: {}", status);

        if !status.is_success() {
            if status.is_server_error() {
                self.circuit_breaker.record_failure();
            }
            let error_body = response.text().await.unwrap_or_else(|_| String::new());
            let message = format!("Rerank API error ({}): {}", status, error_body);
            return Err(self.status_error(status, message).into());
        }

        let rerank_response =
            response
                .json::<RerankResponse>()
                .await
                .map_err(|e| CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować rerank response: {}", e),
                    source: Some(e.into()),
                })?;

        self.circuit_breaker.record_success();
        Ok(rerank_response)
    }

    /// RAG E1.2 - wysyla obraz strony dokumentu do serwisu vision-parse.
    ///
    /// POST multipart/form-data (pole `image`) do `/parse` (np. nemotron-parse).
    /// Serwis zwraca `{markdown, blocks:[{class, bbox:[x1,y1,x2,y2], text}]}`,
    /// które mapujemy na `DocumentParseResponse`. Reużywa circuit-breakera jak
    /// `rerank_request` - 5xx i błąd transportu otwierają obwód, 4xx nie.
    pub async fn parse_document(
        &self,
        model: &str,
        image_bytes: &[u8],
        mime: &str,
    ) -> Result<crate::services::runtime::executor::DocumentParseResponse> {
        // The slot comes first: a request that gave up waiting for one must not
        // have used up a half-open probe of the breaker.
        let _slot = self.acquire_slot().await?;
        let _probe = self.check_circuit_breaker()?;

        let url = &self.parse_url;
        debug!(
            "Wysylanie document parse request do: {} (model: {}, rozmiar: {} bajtow, mime: {})",
            url,
            model,
            image_bytes.len(),
            mime
        );

        let file_part = reqwest::multipart::Part::bytes(image_bytes.to_vec())
            .file_name("page")
            .mime_str(mime)
            .map_err(|e| CoreError::InternalError {
                message: "Nie można utworzyć image part".to_string(),
                source: Some(e.into()),
            })?;
        let form = reqwest::multipart::Form::new().part("image", file_part);

        let response = self
            .client
            .post(url)
            .header("Authorization", self.auth_header_value.as_str())
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                let error = self.map_reqwest_error(e);
                self.circuit_breaker.record_failure();
                error
            })?;

        let status = response.status();
        debug!("Document parse response status: {}", status);

        if !status.is_success() {
            if status.is_server_error() {
                self.circuit_breaker.record_failure();
            }
            let error_body = response.text().await.unwrap_or_else(|_| String::new());
            let message = format!("Document parse API error ({}): {}", status, error_body);
            return Err(self.status_error(status, message).into());
        }

        let body =
            response
                .json::<serde_json::Value>()
                .await
                .map_err(|e| CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować document parse response: {}", e),
                    source: Some(e.into()),
                })?;

        // Walidacja kształtu PRZED oznaczeniem sukcesu w circuit-breakerze.
        // Backend zwracający `200 {"error":"..."}` albo odpowiedź bez pola
        // `markdown` i bez `blocks` to NIE jest pusty wynik - to popsuta
        // odpowiedź. Cichy "pusty sukces" zatrzymałby failover, więc taką
        // odpowiedź zgłaszamy jako Err (pętla schodzi na kolejnego kandydata).
        if let Err(detail) = validate_document_parse_shape(&body) {
            return Err(CoreError::BackendError {
                backend_url: self.url.clone(),
                message: format!("Document parse response invalid shape: {}", detail),
                source: None,
            }
            .into());
        }

        // Kształt poprawny - dopiero teraz sukces circuit-breakera.
        self.circuit_breaker.record_success();

        let markdown = body
            .get("markdown")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let blocks = crate::services::runtime::executor::parse_blocks_json(body.get("blocks"));
        Ok(crate::services::runtime::executor::DocumentParseResponse {
            markdown,
            blocks,
            usage: None,
        })
    }

    /// Typed surface `Documents` - POST `/v1/infer` do detektorów NVIDIA NIM
    /// (yolox: page-elements / table-structure / graphic-elements, oraz OCR).
    /// Kontrakt jest NIM-owy, NIE `{model,image,task}`: `model`/`task` służą
    /// WYŁĄCZNIE routingowi (rozdzielenie yolox vs OCR przy parsowaniu), a body
    /// to wyłącznie `{"input":[{"type":"image_url","url":"data:<mime>;base64,…"}]}`.
    ///
    /// Response jest też NIM-owy `{"data":[{index, …}]}`:
    /// - yolox (page/table/graphic): `bounding_boxes` to mapa `nazwa_klasy ->
    ///   [{x_min,y_min,x_max,y_max,confidence}]` (współrzędne znormalizowane 0..1)
    ///   → po jednym `DocRegion{class, bbox, score}` na box.
    /// - OCR: `text_detections: [{text_prediction:{text,confidence},
    ///   bounding_box:{points:[{x,y}×4]}}]` → jeden `DocRegion{class:"text",
    ///   ocr_spans}` z bboxem z obwiedni poligonu i `score` z confidence.
    ///
    /// Reużywa circuit-breakera jak `rerank_request`/`parse_document` - 5xx i
    /// błąd transportu otwierają obwód, 4xx nie.
    pub async fn document_infer(
        &self,
        model: &str,
        image_bytes: &[u8],
        task: &str,
        mime: &str,
    ) -> Result<tentaflow_protocol::DocumentInferResult> {
        use base64::Engine as _;
        // The slot comes first: a request that gave up waiting for one must not
        // have used up a half-open probe of the breaker.
        let _slot = self.acquire_slot().await?;
        let _probe = self.check_circuit_breaker()?;

        let url = &self.infer_url;
        let image_b64 = base64::engine::general_purpose::STANDARD.encode(image_bytes);
        let data_url = format!("data:{};base64,{}", mime, image_b64);
        let body = serde_json::json!({
            "input": [ { "type": "image_url", "url": data_url } ],
        });
        debug!(
            "Wysylanie document infer request do: {} (model: {}, task: {}, mime: {}, rozmiar: {} bajtow)",
            url,
            model,
            task,
            mime,
            image_bytes.len()
        );

        let response = self
            .client
            .post(url)
            .header("Authorization", self.auth_header_value.as_str())
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                let error = self.map_reqwest_error(e);
                self.circuit_breaker.record_failure();
                error
            })?;

        let status = response.status();
        debug!("Document infer response status: {}", status);

        if !status.is_success() {
            if status.is_server_error() {
                self.circuit_breaker.record_failure();
            }
            let error_body = response.text().await.unwrap_or_else(|_| String::new());
            let message = format!("Document infer API error ({}): {}", status, error_body);
            return Err(self.status_error(status, message).into());
        }

        let body =
            response
                .json::<serde_json::Value>()
                .await
                .map_err(|e| CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować document infer response: {}", e),
                    source: Some(e.into()),
                })?;

        let regions = parse_nim_infer_regions(&body);

        self.circuit_breaker.record_success();
        Ok(tentaflow_protocol::DocumentInferResult { regions })
    }

    /// Wysyla audio transcription request do backendu (Whisper).
    ///
    /// Tworzy multipart/form-data request z plikiem audio i parametrami,
    /// wysyla POST do /v1/audio/transcriptions i zwraca transkrypcje.
    pub async fn audio_transcription(
        &self,
        mut request: TranscriptionRequest,
    ) -> Result<TranscriptionResponse> {
        // The slot comes first: a request that gave up waiting for one must not
        // have used up a half-open probe of the breaker.
        let _slot = self.acquire_slot().await?;
        let _probe = self.check_circuit_breaker()?;
        self.apply_model_override(&mut request.model);

        let url = &self.audio_transcriptions_url;

        debug!(
            "Wysylanie audio transcription request do: {} (plik: {}, rozmiar: {} bajtow)",
            url,
            request.filename,
            request.file.len()
        );

        let (audio, filename, mime) = if self.transcription_wav {
            let wav = crate::stt::audio::to_wav_16k_mono(request.file.as_ref()).map_err(|e| {
                CoreError::InternalError {
                    message: "the upload could not be decoded to WAV".to_string(),
                    source: Some(e.into()),
                }
            })?;
            (wav, "audio.wav".to_string(), "audio/wav")
        } else {
            (
                request.file.as_ref().to_vec(),
                request.filename.clone(),
                "audio/mpeg",
            )
        };

        // Utworz multipart/form-data request
        let file_part = reqwest::multipart::Part::bytes(audio)
            .file_name(filename)
            .mime_str(mime)
            .map_err(|e| CoreError::InternalError {
                message: "Nie można utworzyć file part".to_string(),
                source: Some(e.into()),
            })?;

        let mut form = reqwest::multipart::Form::new()
            .part("file", file_part)
            .text("model", request.model.clone());

        // Dodaj opcjonalne parametry
        debug!(
            "Audio transcription params: model={}, language={:?}",
            request.model, request.language
        );
        if let Some(language) = request.language {
            debug!("Adding language to form: {}", language);
            form = form.text("language", language);
        }
        if let Some(prompt) = request.prompt {
            form = form.text("prompt", prompt);
        }
        if let Some(response_format) = request.response_format {
            form = form.text("response_format", response_format);
        }
        if let Some(temperature) = request.temperature {
            form = form.text("temperature", temperature.to_string());
        }
        // timestamp_granularities - tylko dla verbose_json
        // Whisper API przyjmuje "timestamp_granularities[]" jako array
        if let Some(granularities) = &request.timestamp_granularities {
            for g in granularities {
                form = form.text("timestamp_granularities[]", g.clone());
            }
        }

        // Typed request-time overrides z LiveHandlesCache (python_request).
        // Wrappery Python (qwen-asr, parakeet) parsuja pole `data` jako
        // JSON i applikuja wartosci po deserializacji.
        if let Some(data_json) = self.audio_overrides_data_field() {
            form = form.text("data", data_json);
        }

        // Wyslij POST request
        let response = self
            .client
            .post(url)
            .header("Authorization", self.auth_header_value.as_str())
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                let error = self.map_reqwest_error(e);
                self.circuit_breaker.record_failure();
                error
            })?;

        let status = response.status();
        debug!("Audio transcription response status: {}", status);

        // Sprawdz status code
        if !status.is_success() {
            if status.is_server_error() {
                self.circuit_breaker.record_failure();
            }
            let error_body = response.text().await.unwrap_or_else(|_| String::new());
            let message = format!("Audio transcription API error ({}): {}", status, error_body);
            return Err(self.status_error(status, message).into());
        }

        // Parsuj JSON response
        let transcription_response =
            response
                .json::<TranscriptionResponse>()
                .await
                .map_err(|e| CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować audio transcription response: {}", e),
                    source: Some(e.into()),
                })?;

        debug!(
            "Audio transcription zakonczona: {} znakow",
            transcription_response.text.len()
        );

        self.circuit_breaker.record_success();

        Ok(transcription_response)
    }

    /// Wysyla TTS request do backendu HTTP (OpenAI-compatible /audio/speech).
    /// Uzywany przez python-bundle TTS (kyutai-tts, voxcpm,
    /// xtts) ktore wystawiaja `/v1/audio/speech` zgodnie z OpenAI API.
    /// Zwraca surowe bajty audio (WAV/PCM/MP3/Opus zaleznie od response_format).
    pub async fn audio_speech(
        &self,
        request: &crate::api::openai::types::TTSRequest,
    ) -> Result<Vec<u8>> {
        let (response, _slot, _probe) = self.send_speech(request, false).await?;
        let audio_bytes = response.bytes().await.map_err(|e| {
            self.circuit_breaker.record_failure();
            CoreError::BackendError {
                backend_url: self.url.clone(),
                message: format!("Audio speech body read: {}", e),
                source: Some(e.into()),
            }
        })?;

        self.circuit_breaker.record_success();
        debug!("audio_speech response: {} bajtow audio", audio_bytes.len());
        Ok(audio_bytes.to_vec())
    }

    async fn send_speech(
        &self,
        request: &TTSRequest,
        stream: bool,
    ) -> Result<(reqwest::Response, Option<ServicePermit>, CallGuard)> {
        // The slot comes first: a request that gave up waiting for one must not
        // have used up a half-open probe of the breaker.
        let slot = self.acquire_slot().await?;
        let probe = self.check_circuit_breaker()?;

        let url = &self.audio_speech_url;
        let mut body = serde_json::json!({
            "model": request.model,
            "input": request.input,
            "voice": request.voice,
        });
        if let Some(fmt) = request.response_format.as_deref() {
            body["response_format"] = serde_json::Value::String(fmt.to_string());
        }
        if let Some(speed) = request.speed {
            if let Some(s) = serde_json::Number::from_f64(speed as f64) {
                body["speed"] = serde_json::Value::Number(s);
            }
        }
        if let Some(lang) = request.language.as_deref() {
            body["language"] = serde_json::Value::String(lang.to_string());
        }
        // model_name_override: backend zna model pod inna nazwa (np. service_name
        // -> faktyczny model w uvicorn). Podmieniamy `model` przed wyslaniem.
        if let Some(override_name) = self.config.model_name_override.as_deref() {
            body["model"] = serde_json::Value::String(override_name.to_string());
        }
        // Typed request-time overrides - TTS wrappery (kyutai-tts,
        // xtts itd.) konsumuja extra fields w body POST do
        // `/v1/audio/speech`.
        self.apply_chat_overrides(&mut body);
        // A VoxCPM2 voice is a reference recording. Only explicit, installed
        // profiles may be read, never a path supplied by a caller.
        let speech_fields = self
            .accepted_fields
            .as_ref()
            .and_then(|accepted| accepted.speech.as_deref());
        if speech_fields.is_some_and(|fields| fields.iter().any(|f| f == "reference_audio"))
            && matches!(body["model"].as_str(), Some("voxcpm2" | "voxcpm2-q4-k"))
            && matches!(
                request.voice.as_str(),
                "M1" | "M2" | "M3" | "M4" | "M5" | "F5" | "jarvis" | "darkman"
            )
        {
            use base64::Engine as _;
            let installed;
            let wav: &[u8] = match request.voice.as_str() {
                "F5" => include_bytes!("voices/F5.wav"),
                "M5" => include_bytes!("voices/M5.wav"),
                voice => {
                    let path = crate::paths::models_root()
                        .join("engine-assets/tentaforge-tts/voxcpm2")
                        .join(format!("{voice}.wav"));
                    installed = tokio::fs::read(path).await.map_err(|error| CoreError::ConfigError {
                        message: format!("Cannot read VoxCPM2 voice {voice}"),
                        source: error.into(),
                    })?;
                    &installed
                }
            };
            body["reference_audio"] = base64::engine::general_purpose::STANDARD.encode(wav).into();
            // The same noise seed keeps successive sentences on the auditioned voice.
            body["seed"] = 42.into();
        }
        if stream {
            anyhow::ensure!(
                speech_fields.is_some_and(|fields| fields.iter().any(|f| f == "stream"))
                    && matches!(body["model"].as_str(), Some("voxcpm2" | "voxcpm2-q4-k")),
                "Backend does not support VoxCPM2 PCM streaming"
            );
            body["stream"] = true.into();
            body["response_format"] = "pcm".into();
        }
        Self::retain_accepted(&mut body, speech_fields);
        debug!(
            "audio_speech POST {} (model={}, input_len={}, voice={})",
            url,
            request.model,
            request.input.len(),
            request.voice
        );

        let response = self
            .client
            .post(url)
            .header("Authorization", self.auth_header_value.as_str())
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                let error = self.map_reqwest_error(e);
                self.circuit_breaker.record_failure();
                error
            })?;

        let status = response.status();
        if !status.is_success() {
            if status.is_server_error() {
                self.circuit_breaker.record_failure();
            }
            let error_body = response.text().await.unwrap_or_else(|_| String::new());
            let message = format!("Audio speech API error ({}): {}", status, error_body);
            return Err(self.status_error(status, message).into());
        }

        Ok((response, slot, probe))
    }

    pub(crate) async fn stream_voxcpm(
        &self,
        request: &TTSRequest,
    ) -> Result<futures::stream::BoxStream<'static, Result<Vec<u8>>>> {
        let (mut response, slot, probe) = self.send_speech(request, true).await?;
        let mime = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default();
        if mime.split(';').next() != Some("audio/pcm") {
            self.circuit_breaker.record_failure();
            anyhow::bail!("Expected VoxCPM2 audio/pcm, received {mime}");
        }
        let breaker = self.circuit_breaker.clone();
        Ok(Box::pin(async_stream::try_stream! {
            // HTTP reads may split a sample. Emit 80 ms of mono PCM16 at 48 kHz
            // per frame and hold the service slot until EOF or cancellation.
            let (_slot, _probe) = (slot, probe);
            const FRAME: usize = 7_680;
            let mut pending = Vec::with_capacity(FRAME);
            let mut emitted = false;
            while let Some(bytes) = response.chunk().await.map_err(|e| {
                breaker.record_failure();
                e
            })? {
                let mut rest = bytes.as_ref();
                while !rest.is_empty() {
                    let (part, tail) = rest.split_at(rest.len().min(FRAME - pending.len()));
                    pending.extend_from_slice(part);
                    rest = tail;
                    if pending.len() == FRAME {
                        emitted = true;
                        yield std::mem::replace(&mut pending, Vec::with_capacity(FRAME));
                    }
                }
            }
            if pending.len() % 2 != 0 || (!emitted && pending.is_empty()) {
                breaker.record_failure();
                Err(anyhow::anyhow!("Empty or misaligned VoxCPM2 PCM stream"))?;
            }
            breaker.record_success();
            if !pending.is_empty() {
                yield pending;
            }
        }))
    }

    /// Wysyla vision request do backendu (image understanding/OCR).
    ///
    /// Konwertuje VisionMessage do formatu chat completions i wysyla do backendu.
    /// Vision API jest implementowane jako chat completions z obrazami w tresci.
    pub async fn vision(
        &self,
        mut model: String,
        messages: Vec<tentaflow_protocol::VisionMessage>,
        max_tokens: Option<u32>,
    ) -> Result<String> {
        use crate::api::openai::types::{ContentPart, ImageUrl, Message, MessageContent};

        // The slot comes first: a request that gave up waiting for one must not
        // have used up a half-open probe of the breaker.
        let _slot = self.acquire_slot().await?;
        let _probe = self.check_circuit_breaker()?;
        self.apply_model_override(&mut model);

        let url = &self.chat_completions_url;

        debug!(
            "Wysylanie vision request do: {} (model: {}, messages: {})",
            url,
            model,
            messages.len()
        );

        // Konwertuj VisionMessage -> ChatCompletionRequest Message
        let chat_messages: Vec<Message> = messages
            .into_iter()
            .map(|vm| {
                let content_parts: Vec<ContentPart> = vm
                    .content
                    .into_iter()
                    .map(|part| match part {
                        tentaflow_protocol::VisionContentPart::Text { text } => {
                            ContentPart::Text { text }
                        }
                        tentaflow_protocol::VisionContentPart::ImageUrl { url, detail } => {
                            ContentPart::ImageUrl {
                                image_url: ImageUrl {
                                    url,
                                    detail: detail.or_else(|| Some("auto".to_string())),
                                },
                            }
                        }
                    })
                    .collect();

                Message {
                    role: vm.role,
                    content: Some(MessageContent::Parts(content_parts)),
                    ..Default::default()
                }
            })
            .collect();

        // Utworz ChatCompletionRequest
        let request = ChatCompletionRequest {
            reasoning_effort: None,
            modalities: None,
            audio: None,
            model: model.clone(),
            messages: chat_messages,
            max_tokens,
            temperature: Some(0.0), // Deterministyczna odpowiedz dla OCR
            top_p: None,
            n: None,
            stream: false,
            stream_options: None,
            stop: None,
            presence_penalty: None,
            frequency_penalty: None,
            user: None,
            tools: None,
            tool_choice: None,
            response_format: None,
            memory_options: None,
            audio_input: None,
            extra: Default::default(),
        };

        // Wyslij POST request (dla formatu openai bezposrednia serializacja, inaczej transformacja)
        let response = if self.needs_transform() {
            let request_body = self.transform_request(&request)?;
            self.client
                .post(url)
                .header("Authorization", self.auth_header_value.as_str())
                .header("Content-Type", "application/json")
                .json(&request_body)
                .send()
                .await
        } else {
            self.client
                .post(url)
                .header("Authorization", self.auth_header_value.as_str())
                .header("Content-Type", "application/json")
                .json(&request)
                .send()
                .await
        }
        .map_err(|e| {
            let error = self.map_reqwest_error(e);
            self.circuit_breaker.record_failure();
            error
        })?;

        let status = response.status();
        debug!("Vision response status: {}", status);

        // Sprawdz status code
        if !status.is_success() {
            if status.is_server_error() {
                self.circuit_breaker.record_failure();
            }
            let error_body = response.text().await.unwrap_or_else(|_| String::new());
            let message = format!("Vision API error ({}): {}", status, error_body);
            return Err(self.status_error(status, message).into());
        }

        // Parsuj JSON response
        let completion = if self.request_format.as_deref() == Some("paddleocr") {
            let response_value = response.json::<serde_json::Value>().await.map_err(|e| {
                CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować vision response: {}", e),
                    source: Some(e.into()),
                }
            })?;

            self.transform_response(&response_value)?
        } else {
            response
                .json::<ChatCompletionResponse>()
                .await
                .map_err(|e| CoreError::BackendError {
                    backend_url: self.url.clone(),
                    message: format!("Nie można sparsować vision response: {}", e),
                    source: Some(e.into()),
                })?
        };

        // Wyciagnij tekst z odpowiedzi
        let text = completion
            .choices
            .first()
            .and_then(|choice| {
                choice
                    .message
                    .content
                    .as_ref()
                    .and_then(|content| match content {
                        MessageContent::Text(t) => Some(t.clone()),
                        MessageContent::Parts(parts) => {
                            let mut result = String::new();
                            for part in parts {
                                if let ContentPart::Text { text } = part {
                                    if !result.is_empty() {
                                        result.push('\n');
                                    }
                                    result.push_str(text);
                                }
                            }
                            Some(result)
                        }
                    })
            })
            .unwrap_or_default();

        debug!("Vision zakonczone: {} znakow", text.len());

        self.circuit_breaker.record_success();

        Ok(text)
    }

    /// Zwraca URL backendu (dla logowania i debugowania)
    pub fn url(&self) -> &str {
        &self.url
    }

    /// True gdy klient ma niepusty klucz/token. Wchodzi do endpoint
    /// signature, zeby supervisor reconcile odroznil handle zbudowany bez
    /// credentials (snapshot upsert) od pozadanego z credami pod tym samym
    /// URL-em - inaczej external provider zostaje na zawsze bez auth.
    pub fn auth_marker(&self) -> String {
        auth_marker(&self.api_key)
    }

    /// Zwraca true jesli request wymaga transformacji (np. PaddleOCR)
    fn needs_transform(&self) -> bool {
        self.request_format.as_deref() != Some("openai") && self.request_format.is_some()
    }

    /// Transformuje request do formatu oczekiwanego przez backend.
    ///
    /// Dla roznych backendow (np. PaddleOCR) moze byc potrzebna transformacja
    /// formatu requestu z OpenAI API na niestandardowy format.
    fn transform_request(&self, request: &ChatCompletionRequest) -> Result<serde_json::Value> {
        let format = self.request_format.as_deref().unwrap_or("openai");

        match format {
            "paddleocr" => {
                // Transformacja OpenAI -> PaddleOCR
                // PaddleOCR oczekuje: {"input": [...]}
                // gdzie input to lista elementow z messages[0].content

                debug!("Transformacja requestu: OpenAI -> PaddleOCR");

                // Wyciagnij content z pierwszej wiadomosci
                let first_message =
                    request
                        .messages
                        .first()
                        .ok_or_else(|| CoreError::InternalError {
                            message: "Brak wiadomości w request".to_string(),
                            source: None,
                        })?;

                // Przeksztalc content do JSON Value
                let mut input_content =
                    serde_json::to_value(&first_message.content).map_err(|e| {
                        CoreError::InternalError {
                            message: format!("Nie można serializować content: {}", e),
                            source: Some(e.into()),
                        }
                    })?;

                // Jesli content jest arrayem, przefiltruj i splaszcz strukture image_url
                if let Some(arr) = input_content.as_array_mut() {
                    let mut filtered_items = Vec::new();

                    for item in arr.iter_mut() {
                        if let Some(obj) = item.as_object_mut() {
                            // Sprawdz typ elementu
                            let item_type = obj.get("type").and_then(|v| v.as_str());

                            // PaddleOCR akceptuje tylko image_url, pomijamy text
                            if item_type == Some("image_url") {
                                // Jesli element ma pole "image_url" z zagniezdzonym "url"
                                if let Some(image_url) =
                                    obj.get("image_url").and_then(|v| v.as_object())
                                {
                                    if let Some(url) = image_url.get("url") {
                                        // Przenieaz url na poziom wyzej
                                        obj.insert("url".to_string(), url.clone());
                                        // Usun zagniezadzone image_url
                                        obj.remove("image_url");
                                    }
                                }
                                filtered_items.push(std::mem::take(item));
                            } else {
                                debug!("Pomijanie elementu typu {:?} dla PaddleOCR", item_type);
                            }
                        }
                    }

                    // Zastap oryginalny array przefiltrowanymi elementami
                    input_content = serde_json::Value::Array(filtered_items);
                }

                // Utworz request PaddleOCR
                let paddleocr_request = serde_json::json!({
                    "input": input_content
                });

                debug!("PaddleOCR request: {}", paddleocr_request);
                Ok(paddleocr_request)
            }
            _ => {
                // Domyslnie: zwroc request bez zmian (OpenAI format)
                serde_json::to_value(request).map_err(|e| {
                    CoreError::InternalError {
                        message: format!("Nie można serializować requestu: {}", e),
                        source: Some(e.into()),
                    }
                    .into()
                })
            }
        }
    }

    /// Transformuje odpowiedz z formatu backendu do formatu OpenAI
    ///
    /// Obsluguje:
    /// - "paddleocr": PaddleOCR -> OpenAI format
    fn transform_response(
        &self,
        response_value: &serde_json::Value,
    ) -> Result<ChatCompletionResponse> {
        debug!("Transformacja odpowiedzi: PaddleOCR -> OpenAI");

        // Wyciagnij dane z PaddleOCR response
        let data = response_value
            .get("data")
            .and_then(|v| v.as_array())
            .ok_or_else(|| CoreError::InternalError {
                message: "Brak pola 'data' w odpowiedzi PaddleOCR".to_string(),
                source: None,
            })?;

        // Przeksztalc text_detections do tekstu
        let mut text_parts = Vec::new();
        for item in data {
            if let Some(detections) = item.get("text_detections").and_then(|v| v.as_array()) {
                for detection in detections {
                    if let Some(text) = detection.get("text").and_then(|v| v.as_str()) {
                        text_parts.push(text.to_string());
                    }
                }
            }
        }

        let content = if text_parts.is_empty() {
            "No text detected".to_string()
        } else {
            text_parts.join("\n")
        };

        // Utworz OpenAI response
        use std::time::{SystemTime, UNIX_EPOCH};

        let completion = ChatCompletionResponse {
            id: format!("chatcmpl-{}", uuid::Uuid::new_v4()),
            object: "chat.completion".to_string(),
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            model: self
                .config
                .model_name_override
                .clone()
                .unwrap_or_else(|| "paddleocr".to_string()),
            choices: vec![Choice {
                index: 0,
                message: Message {
                    role: "assistant".to_string(),
                    content: Some(MessageContent::Text(content)),
                    ..Default::default()
                },
                finish_reason: Some("stop".to_string()),
                logprobs: None,
            }],
            usage: Some(Usage {
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
            }),
            system_fingerprint: None,
            transcribed_text: None,
            speaker_id: None,
            speaker_name: None,
            speaker_confidence: None,
            detected_intent: None,
            detected_tools: None,
        };

        debug!("OpenAI response utworzony");
        Ok(completion)
    }
}

#[cfg(test)]
mod tests {
    /// A field outside the engine's list is dropped and the rest is untouched;
    /// an engine with no list is sent the request as it is.
    #[test]
    fn only_accepted_fields_reach_a_strict_engine() {
        let request = serde_json::json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi", "name": "kept inside a message"}],
            "temperature": 0.5,
            "frequency_penalty": 0.1,
            "user": "caller",
        });
        let accepted = [
            "model".to_string(),
            "messages".to_string(),
            "temperature".to_string(),
        ];
        let mut strict = request.clone();
        super::BackendClient::retain_accepted(&mut strict, Some(&accepted));
        assert_eq!(
            strict,
            serde_json::json!({
                "model": "m",
                "messages": [{"role": "user", "content": "hi", "name": "kept inside a message"}],
                "temperature": 0.5,
            })
        );
        let mut open = request.clone();
        super::BackendClient::retain_accepted(&mut open, None);
        assert_eq!(open, request);
    }
}
