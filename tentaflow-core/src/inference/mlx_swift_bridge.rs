// =============================================================================
// Plik: inference/mlx_swift_bridge.rs
// Opis: Bridge do Swift MLX na iOS - deleguje inferencje do natywnego mlx-swift
//       przez FFI callback registration pattern.
// =============================================================================

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use anyhow::{Context, Result};
use async_trait::async_trait;
use tokio::sync::mpsc;
use tracing::debug;

use crate::inference::{
    EmbeddingParams, EmbeddingResult, GenerateParams, GenerateResult, InferenceEngine, ModelInfo,
    StopReason, StreamToken,
};

// =============================================================================
// Typy callbackow FFI - musza pasowac do Bridging Header
// =============================================================================

/// Callback: zaladuj model z podanej sciezki. Zwraca 0=OK, <0=blad
type LoadModelFn = extern "C" fn(model_path: *const c_char, context: *mut c_void) -> i32;

/// Callback: wyladuj model zaladowany z `model_path`; pozostale zostaja w pamieci
type UnloadModelFn = extern "C" fn(model_path: *const c_char, context: *mut c_void);

/// Callback: generuj tekst modelem zaladowanym z `model_path` (Swift trzyma ich
/// kilka naraz). prompt=C string, max_tokens, temperature, top_p, top_k
/// (0 = off), repeat_penalty (multiplicative, 1.0 = off).
/// Dla kazdego wygenerowanego tokena Swift wywoluje token_callback.
/// Zwraca 0=OK, <0=blad
type GenerateFn = extern "C" fn(
    model_path: *const c_char,
    prompt: *const c_char,
    max_tokens: i32,
    temperature: f32,
    top_p: f32,
    top_k: i32,
    repeat_penalty: f32,
    max_context_tokens: i32,
    memory_budget_mb: i32,
    token_callback: TokenCallbackFn,
    callback_context: *mut c_void,
    context: *mut c_void,
) -> i32;

/// Sentinel zwracany przez Swift gdy kontekst/model przekracza limit pamieci -
/// guard przerywa generacje zamiast OOM. Rust mapuje to na czysty blad zamiast
/// generycznego "blad generowania". Musi byc zgodny ze strona Swift (@_cdecl).
const MLX_ERR_OUT_OF_MEMORY: i32 = -10;

/// Callback wolany przez Swift dla kazdego wygenerowanego tokena. `token_text`
/// is the model's raw output with its special tokens left in, reasoning
/// markers included: the split into reasoning and answer happens in Rust.
type TokenCallbackFn = extern "C" fn(
    token_text: *const c_char,
    is_final: bool,
    prompt_tokens: u32,
    completion_tokens: u32,
    prefill_tps: f32,
    completion_tps: f32,
    callback_context: *mut c_void,
);

/// Callback: pobierz info o modelu (nazwa, backend, rozmiar). Zwraca JSON C string (caller musi zwolnic)
type ModelInfoFn = extern "C" fn(model_path: *const c_char, context: *mut c_void) -> *mut c_char;

/// Callback: policz embedding dla jednego tekstu. Zwraca bufor `f32` zaalokowany
/// przez malloc (Rust zwalnia przez libc free) i zapisuje dlugosc do `out_len`.
/// NULL = blad. Rejestrowany osobno od czworki gen (`tentaflow_register_mlx_swift_embed`),
/// zeby nie zmieniac sygnatury rejestracji LLM uzywanej tez na iOS.
type EmbedFn =
    extern "C" fn(text: *const c_char, out_len: *mut i32, context: *mut c_void) -> *mut f32;

/// `out_len` the bridge writes beside a NULL embedding when its embedder slot
/// is empty. Must match `MLXBridge_embed` in MLXBridge.swift.
const EMBED_NOT_LOADED: i32 = -1;

/// Turns one embed call's raw result into an error, or `None` for a vector.
///
/// After a node restart the embedder is reloaded in the background while the
/// service is already routable, so the first requests meet an empty slot. That
/// is a backend that is not ready yet: `CoreError::BackendUnavailable` lets a
/// document ingest wait for it (`project_studio::ingest::BACKEND_RETRY`). A
/// NULL from a LOADED embedder stays a hard error, so a text the model cannot
/// embed never turns into a wait.
fn embed_call_error(ptr_is_null: bool, len: i32) -> Option<anyhow::Error> {
    if ptr_is_null && len == EMBED_NOT_LOADED {
        return Some(
            crate::error::CoreError::BackendUnavailable {
                backend_url: "mlx-embedder".to_string(),
                reason: "the embeddings model is not loaded yet".to_string(),
            }
            .into(),
        );
    }
    if ptr_is_null || len <= 0 {
        return Some(anyhow::anyhow!("Swift MLX: embed zwrócił pusty wynik"));
    }
    None
}

// =============================================================================
// Wrapper na raw pointer - bezpieczne przesylanie miedzy watkami
// =============================================================================

/// Opakowanie na `*mut c_void` jako usize - umozliwia przesylanie miedzy watkami.
/// SAFETY: Swift side gwarantuje thread-safety przez DispatchQueue.
/// Uzywamy usize zamiast *mut c_void bo raw pointery nie implementuja Send.
#[derive(Clone, Copy)]
struct SendPtr(usize);

impl SendPtr {
    /// Tworzy SendPtr z raw pointera
    fn from_raw(ptr: *mut c_void) -> Self {
        Self(ptr as usize)
    }

    /// Zwraca raw pointer
    fn as_ptr(self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

// =============================================================================
// Globalny stan callbackow
// =============================================================================

/// Przechowuje zarejestrowane callbacki z Swift
struct SwiftCallbacks {
    load_fn: LoadModelFn,
    unload_fn: UnloadModelFn,
    generate_fn: GenerateFn,
    model_info_fn: ModelInfoFn,
    /// Opaque pointer na Swift object - zarzadzany przez strone Swift
    context: *mut c_void,
}

// Swift callbacks sa thread-safe bo Swift side uzywa DispatchQueue
unsafe impl Send for SwiftCallbacks {}
unsafe impl Sync for SwiftCallbacks {}

/// Globalny singleton - ustawiany raz przy starcie przez Swift
static SWIFT_CALLBACKS: OnceLock<SwiftCallbacks> = OnceLock::new();

/// Callback embeddingow - rejestrowany osobno, bo nie kazda binarka z bridge'm
/// ma symbol `MLXBridge_embed` (starsze dyliby). Kontekst (singleton silnika)
/// wspoldzielony z `SWIFT_CALLBACKS`.
struct SwiftEmbedCallback {
    embed_fn: EmbedFn,
}
unsafe impl Send for SwiftEmbedCallback {}
unsafe impl Sync for SwiftEmbedCallback {}
static SWIFT_EMBED: OnceLock<SwiftEmbedCallback> = OnceLock::new();

/// Rejestruje callback embeddingow MLX (osobno od czworki gen). Wolane z
/// `mlx_swift_init.rs` gdy dylib eksponuje `MLXBridge_embed`.
#[no_mangle]
pub extern "C" fn tentaflow_register_mlx_swift_embed(embed_fn: EmbedFn) {
    let _ = SWIFT_EMBED.set(SwiftEmbedCallback { embed_fn });
    tracing::info!("Swift MLX embed callback zarejestrowany");
}

/// Callback rerankera - `query` + `docs_json` (JSON array stringow) -> malloc'owany
/// bufor `out_len` floatow (score per dokument, kolejnosc wejsciowa). Rejestrowany
/// osobno (nie kazdy dylib ma `MLXBridge_rerank`). Model rerankera (Qwen3 + projector)
/// ladowany ta sama sciezka co embedder (`load_embedder_model`).
type RerankFn = extern "C" fn(
    query: *const c_char,
    docs_json: *const c_char,
    out_len: *mut i32,
    context: *mut c_void,
) -> *mut f32;

struct SwiftRerankCallback {
    rerank_fn: RerankFn,
}
unsafe impl Send for SwiftRerankCallback {}
unsafe impl Sync for SwiftRerankCallback {}
static SWIFT_RERANK: OnceLock<SwiftRerankCallback> = OnceLock::new();

/// Rejestruje callback rerankera MLX. Wolane z `mlx_swift_init.rs` gdy dylib
/// eksponuje `MLXBridge_rerank`.
#[no_mangle]
pub extern "C" fn tentaflow_register_mlx_swift_rerank(rerank_fn: RerankFn) {
    let _ = SWIFT_RERANK.set(SwiftRerankCallback { rerank_fn });
    tracing::info!("Swift MLX rerank callback zarejestrowany");
}

/// Liczy score'y rerankera in-process (embedded MLX): cross-encoder query vs docs.
/// Zwraca `relevance_score` per dokument W KOLEJNOSCI WEJSCIOWEJ (sortowanie robi
/// caller). Reuzywa model zaladowany przez `load_embedder_model` (Qwen3 reranker).
pub async fn rerank(query: &str, documents: &[String]) -> Result<Vec<f32>> {
    let cb = SWIFT_RERANK.get().context(
        "Swift MLX rerank callback nie został zarejestrowany (stary libMLXBridge.dylib?)",
    )?;
    let callbacks = get_callbacks()?;
    let rerank_fn = cb.rerank_fn;
    let ctx = SendPtr::from_raw(callbacks.context);
    let query = query.to_string();
    let docs_json = serde_json::to_string(documents).context("serializacja docs do rerank")?;
    let expected = documents.len();

    // Swift blokuje - na dedykowanym watku.
    let scores = tokio::task::spawn_blocking(move || -> Result<Vec<f32>> {
        let c_query = to_cstring(&query);
        let c_docs = to_cstring(&docs_json);
        let mut len: i32 = 0;
        let ptr = rerank_fn(
            c_query.as_ptr(),
            c_docs.as_ptr(),
            &mut len as *mut i32,
            ctx.as_ptr(),
        );
        if ptr.is_null() || len <= 0 {
            anyhow::bail!("Swift MLX: rerank zwrócił pusty wynik");
        }
        // SAFETY: Swift zaalokowal `len` floatow przez malloc; kopiujemy i zwalniamy.
        let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        let vec = slice.to_vec();
        unsafe {
            libc_free(ptr as *mut c_void);
        }
        Ok(vec)
    })
    .await
    .context("Błąd wątku rerank")??;

    if scores.len() != expected {
        anyhow::bail!(
            "Swift MLX rerank: zwrocono {} score'ow, oczekiwano {}",
            scores.len(),
            expected
        );
    }
    Ok(scores)
}

/// Callback: zaladuj model embeddingow (wymusza sciezke EmbedderModelFactory
/// niezaleznie od `1_Pooling`). Zwraca 0=OK, <0=blad.
type LoadEmbedderFn = extern "C" fn(model_path: *const c_char, context: *mut c_void) -> i32;

struct SwiftLoadEmbedderCallback {
    load_fn: LoadEmbedderFn,
}
unsafe impl Send for SwiftLoadEmbedderCallback {}
unsafe impl Sync for SwiftLoadEmbedderCallback {}
static SWIFT_LOAD_EMBEDDER: OnceLock<SwiftLoadEmbedderCallback> = OnceLock::new();

/// Rejestruje callback ladowania embeddera MLX (osobno od czworki gen). Wolane
/// z `mlx_swift_init.rs` gdy dylib eksponuje `MLXBridge_loadEmbedder`.
#[no_mangle]
pub extern "C" fn tentaflow_register_mlx_swift_load_embedder(load_fn: LoadEmbedderFn) {
    let _ = SWIFT_LOAD_EMBEDDER.set(SwiftLoadEmbedderCallback { load_fn });
    tracing::info!("Swift MLX load-embedder callback zarejestrowany");
}

/// Laduje model embeddingow do slotu embeddera w MLXBridge (osobny od LLM).
/// Wolane przez embedded deploy embeddingow (jina-embed-mlx) - wymusza
/// EmbedderModelFactory niezaleznie od heurystyki `1_Pooling`.
pub async fn load_embedder_model(model_path: &std::path::Path) -> Result<()> {
    let cb = SWIFT_LOAD_EMBEDDER.get().context(
        "Swift MLX load-embedder callback nie został zarejestrowany (stary libMLXBridge.dylib?)",
    )?;
    let callbacks = get_callbacks()?;
    let load_fn = cb.load_fn;
    let ctx = SendPtr::from_raw(callbacks.context);
    let path_str = model_path
        .to_str()
        .context("Ścieżka modelu zawiera nieprawidłowe znaki UTF-8")?
        .to_string();
    let result = tokio::task::spawn_blocking(move || {
        let c_path = to_cstring(&path_str);
        load_fn(c_path.as_ptr(), ctx.as_ptr())
    })
    .await
    .context("Błąd wątku ładowania embeddera")?;
    if result < 0 {
        anyhow::bail!("Swift MLX: błąd ładowania embeddera (kod: {})", result);
    }
    Ok(())
}

// =============================================================================
// Rejestracja FFI - wywolywane z Swift przy starcie aplikacji
// =============================================================================

/// Rejestruje callbacki MLX z natywnej strony Swift.
/// Wywolywane z AppDelegate po `tentaflow_mobile_start()`.
#[no_mangle]
pub extern "C" fn tentaflow_register_mlx_swift(
    load_fn: LoadModelFn,
    unload_fn: UnloadModelFn,
    generate_fn: GenerateFn,
    model_info_fn: ModelInfoFn,
    context: *mut c_void,
) {
    let _ = SWIFT_CALLBACKS.set(SwiftCallbacks {
        load_fn,
        unload_fn,
        generate_fn,
        model_info_fn,
        context,
    });
    tracing::info!("Swift MLX callbacks zarejestrowane");
}

/// Sprawdza czy Swift MLX jest dostepny (callbacki zarejestrowane)
pub fn is_available() -> bool {
    SWIFT_CALLBACKS.get().is_some()
}

// =============================================================================
// Pomocnicze funkcje
// =============================================================================

/// Pobiera callbacki lub zwraca blad
fn get_callbacks() -> Result<&'static SwiftCallbacks> {
    SWIFT_CALLBACKS
        .get()
        .context("Swift MLX callbacks nie zostały zarejestrowane")
}

/// Konwertuje Rust &str na CString (zastepuje wewnetrzne NUL bajty podkresleniem)
fn to_cstring(s: &str) -> CString {
    let sanitized = s.replace('\0', "_");
    CString::new(sanitized).unwrap_or_else(|_| CString::new("").unwrap())
}

// =============================================================================
// Reasoning channel - the model's raw output split into reasoning and answer
// =============================================================================

const THINK_OPEN: &str = "<think>";
const THINK_CLOSE: &str = "</think>";
/// Gemma names the channel it opens; its reasoning starts after that line.
const GEMMA_THOUGHT_CHANNEL: &str = "thought\n";

/// The markers around a model's reasoning, read from the model's own files:
/// `soc_token` / `eoc_token` of `tokenizer_config.json` (Gemma 4), or
/// `<think>` / `</think>` when the chat template writes those.
///
/// Both Apple bridges stream the raw text, so the split happens here, once,
/// and the reasoning reaches the caller as reasoning instead of being lost or
/// mixed into the answer.
#[derive(Debug, Clone, PartialEq)]
struct ReasoningMarkers {
    open: String,
    close: String,
    /// What a channel starts with before its text (Gemma's channel name).
    name: &'static str,
}

impl ReasoningMarkers {
    fn read(model_dir: &Path) -> Option<Self> {
        let config: serde_json::Value =
            std::fs::read_to_string(model_dir.join("tokenizer_config.json"))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
        let field = |key: &str| {
            config
                .get(key)
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        if let (Some(open), Some(close)) = (field("soc_token"), field("eoc_token")) {
            return Some(Self {
                open,
                close,
                name: GEMMA_THOUGHT_CHANNEL,
            });
        }
        let template = std::fs::read_to_string(model_dir.join("chat_template.jinja"))
            .ok()
            .or_else(|| field("chat_template"))?;
        (template.contains(THINK_OPEN) && template.contains(THINK_CLOSE)).then(|| Self {
            open: THINK_OPEN.to_string(),
            close: THINK_CLOSE.to_string(),
            name: "",
        })
    }

    /// A template that switches reasoning on may end the prompt with the
    /// opening marker; the generated text then starts inside the reasoning.
    fn opened_by(&self, prompt: &str) -> bool {
        prompt.trim_end().ends_with(&self.open)
    }
}

/// The model's output divided into what it reasoned and what it answered.
#[derive(Debug, Default, PartialEq)]
struct SplitOutput {
    reasoning: String,
    answer: String,
}

/// Splits `raw` by `markers`. Closed channels and an open one at the end are
/// reasoning; everything outside them is the answer. Several channels are
/// joined by a blank line.
///
/// While the model is still writing (`complete == false`) a tail that may
/// still grow into a marker is held back. The split of a longer text then
/// always extends the split of a shorter one, so a stream can send each part
/// as plain appends.
fn split_reasoning(
    raw: &str,
    markers: Option<&ReasoningMarkers>,
    starts_in_reasoning: bool,
    complete: bool,
) -> SplitOutput {
    let Some(markers) = markers else {
        return SplitOutput {
            reasoning: String::new(),
            answer: raw.to_string(),
        };
    };
    let mut out = SplitOutput::default();
    let mut rest = raw;
    let mut in_reasoning = starts_in_reasoning;
    // A channel the prompt opened has had its name written there already.
    let mut name = if starts_in_reasoning {
        ""
    } else {
        markers.name
    };
    loop {
        let marker = if in_reasoning {
            &markers.close
        } else {
            &markers.open
        };
        let Some(at) = rest.find(marker.as_str()) else {
            let tail = if complete {
                rest
            } else {
                hold_back(rest, marker)
            };
            if in_reasoning {
                push_thought(&mut out.reasoning, tail, name);
            } else {
                out.answer.push_str(tail);
            }
            return out;
        };
        if in_reasoning {
            push_thought(&mut out.reasoning, &rest[..at], name);
        } else {
            out.answer.push_str(&rest[..at]);
            name = markers.name;
        }
        rest = &rest[at + marker.len()..];
        in_reasoning = !in_reasoning;
    }
}

/// `text` without its longest ending that could still become `marker`.
fn hold_back<'a>(text: &'a str, marker: &str) -> &'a str {
    let from = text.len().saturating_sub(marker.len().saturating_sub(1));
    text.char_indices()
        .map(|(at, _)| at)
        .find(|&at| at >= from && marker.starts_with(&text[at..]))
        .map_or(text, |at| &text[..at])
}

/// Appends one channel's text to the reasoning. The channel's name is not
/// reasoning, nor is a beginning that may still turn into it. Trimming both
/// ends keeps the result growing monotonically as the channel grows.
fn push_thought(reasoning: &mut String, channel: &str, name: &str) {
    let text = match channel.strip_prefix(name) {
        Some(text) => text,
        None if name.starts_with(channel) => "",
        None => channel,
    };
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if !reasoning.is_empty() {
        reasoning.push_str("\n\n");
    }
    reasoning.push_str(text);
}

/// Turns the raw text a generation streams into answer and reasoning deltas.
struct ChannelStream {
    markers: Option<ReasoningMarkers>,
    starts_in_reasoning: bool,
    raw: String,
    sent_answer: usize,
    sent_reasoning: usize,
}

impl ChannelStream {
    fn new(markers: Option<ReasoningMarkers>, prompt: &str) -> Self {
        let starts_in_reasoning = markers.as_ref().is_some_and(|m| m.opened_by(prompt));
        Self {
            markers,
            starts_in_reasoning,
            raw: String::new(),
            sent_answer: 0,
            sent_reasoning: 0,
        }
    }

    /// The answer and the reasoning added by `raw`. `complete` releases what
    /// was held back as a possible marker.
    fn push(&mut self, raw: &str, complete: bool) -> (String, String) {
        self.raw.push_str(raw);
        let split = split_reasoning(
            &self.raw,
            self.markers.as_ref(),
            self.starts_in_reasoning,
            complete,
        );
        (
            appended(&split.answer, &mut self.sent_answer),
            appended(&split.reasoning, &mut self.sent_reasoning),
        )
    }
}

/// What `now` adds past the first `sent` bytes already sent.
fn appended(now: &str, sent: &mut usize) -> String {
    let delta = now.get(*sent..).unwrap_or_default().to_string();
    *sent = (*sent).max(now.len());
    delta
}

/// What a generation hands Swift as `callback_context`.
struct TokenSink {
    tx: mpsc::Sender<StreamToken>,
    channels: std::sync::Mutex<ChannelStream>,
}

// =============================================================================
// Token callback - wolany przez Swift dla kazdego wygenerowanego tokena
// =============================================================================

/// Callback extern "C" przekazywany do Swift. Swift wywoluje go dla kazdego tokena.
/// `callback_context` to wskaznik na `TokenSink` generacji.
extern "C" fn rust_token_callback(
    token_text: *const c_char,
    is_final: bool,
    prompt_tokens: u32,
    completion_tokens: u32,
    prefill_tps: f32,
    completion_tps: f32,
    callback_context: *mut c_void,
) {
    // SAFETY: callback_context to &TokenSink rzutowany na *mut c_void w
    // generate/generate_stream. Zycie ujscia jest gwarantowane przez blok wywolujacy.
    let sink = unsafe { &*(callback_context as *const TokenSink) };

    let raw = if token_text.is_null() {
        String::new()
    } else {
        // SAFETY: Swift przekazuje poprawny C string zakonczony NUL
        unsafe { CStr::from_ptr(token_text) }
            .to_string_lossy()
            .to_string()
    };
    let (text, reasoning) = sink
        .channels
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(&raw, is_final);
    if !is_final && text.is_empty() && reasoning.is_empty() {
        return;
    }

    // Ignorujemy blad wyslania - moze sie zdarzyc jesli odbiorca zostal porzucony.
    // Swift nie przekazuje powodu zakonczenia w tym callbacku, wiec finish_reason
    // zostawiamy None (konsument mapuje finalny token bez bledu na EndOfText).
    // Liczniki sa niezerowe tylko na tokenie finalnym (Swift liczy prompt/gen).
    let _ = sink.tx.blocking_send(StreamToken {
        text,
        reasoning,
        is_final,
        prompt_tokens,
        completion_tokens,
        finish_reason: None,
        error: None,
        prefill_tps,
        completion_tps,
        // MLX nie eksponuje granicy faz dla TTFT - konsument liczy wall-clock.
        ttft_ms: 0,
    });
}

// =============================================================================
// Silnik inferencji - MlxSwiftEngine
// =============================================================================

/// Silnik inferencji delegujacy do Swift MLX przez zarejestrowane callbacki.
/// Kazde wywolanie FFI odbywa sie na dedykowanym watku (spawn_blocking)
/// poniewaz Swift side moze blokowac.
///
/// One instance stands for ONE model. The Swift side is a single object that
/// keeps every loaded model, keyed by its directory, so each call names the
/// path this instance loaded.
pub struct MlxSwiftEngine {
    /// Directory of the model this instance loaded; `None` until a load succeeds.
    loaded_path: std::sync::Mutex<Option<String>>,
    /// Cache model info z load_model - zeby model_info() nie traciło chat_template
    cached_info: std::sync::Mutex<Option<ModelInfo>>,
    /// Reasoning markers of the loaded model, read at load.
    reasoning_markers: std::sync::Mutex<Option<ReasoningMarkers>>,
    /// What loading the current model added to the app's footprint: MLX's
    /// share of it, which the C callbacks do not report. `None` while no
    /// model is loaded or when the footprint could not be read.
    #[cfg(target_os = "ios")]
    model_footprint_bytes: std::sync::Mutex<Option<u64>>,
}

impl MlxSwiftEngine {
    pub fn new() -> Self {
        Self {
            loaded_path: std::sync::Mutex::new(None),
            cached_info: std::sync::Mutex::new(None),
            reasoning_markers: std::sync::Mutex::new(None),
            #[cfg(target_os = "ios")]
            model_footprint_bytes: std::sync::Mutex::new(None),
        }
    }

    fn loaded_path(&self) -> Result<String> {
        self.loaded_path
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .context("Swift MLX: silnik nie ma załadowanego modelu")
    }

    /// The sink one generation of `prompt` streams into.
    fn token_sink(&self, tx: mpsc::Sender<StreamToken>, prompt: &str) -> TokenSink {
        let markers = self
            .reasoning_markers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        TokenSink {
            tx,
            channels: std::sync::Mutex::new(ChannelStream::new(markers, prompt)),
        }
    }

    /// MLX memory budget handed to Swift (MB, 0 = no cap).
    ///
    /// On iOS jetsam kills the app once its WHOLE footprint reaches the per-app
    /// limit, before MLX's allocator would fail, and the core, SQLite, TLS and
    /// other engines share that footprint. MLX may therefore keep what it holds
    /// now - the loaded model - and grow only into the headroom left for
    /// models; a larger budget would let the Swift guard trip after the kill.
    fn swift_memory_budget_mb(&self, requested_mb: u32) -> i32 {
        #[cfg(target_os = "ios")]
        let requested_mb = {
            let model = *self
                .model_footprint_bytes
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            match (model, crate::memory::process_memory()) {
                (Some(model), Some(mem)) => {
                    let cap_bytes = model.saturating_add(mem.model_headroom_bytes());
                    // 0 means "no cap" to Swift; a node without room gets the
                    // smallest cap instead, which fails the generation cleanly.
                    let cap_mb = u32::try_from(cap_bytes / (1024 * 1024))
                        .unwrap_or(u32::MAX)
                        .max(1);
                    if requested_mb == 0 {
                        cap_mb
                    } else {
                        requested_mb.min(cap_mb)
                    }
                }
                _ => requested_mb,
            }
        };
        i32::try_from(requested_mb).unwrap_or(i32::MAX)
    }
}

#[async_trait]
impl InferenceEngine for MlxSwiftEngine {
    fn backend_name(&self) -> &str {
        "mlx"
    }

    fn supported_formats(&self) -> Vec<String> {
        vec!["safetensors".to_string(), "mlx".to_string()]
    }

    async fn load_model(
        &self,
        model_path: &Path,
        _deploy_params: &super::DeployParamsSnapshot,
    ) -> Result<ModelInfo> {
        let callbacks = get_callbacks()?;
        let path_str = model_path
            .to_str()
            .context("Ścieżka modelu zawiera nieprawidłowe znaki UTF-8")?
            .to_string();

        let load_fn = callbacks.load_fn;
        let ctx = SendPtr::from_raw(callbacks.context);

        // MLX evaluates the weights while loading, so they are part of the
        // footprint once `load_fn` returns.
        #[cfg(target_os = "ios")]
        let footprint_before = crate::memory::process_memory().map(|m| m.footprint_bytes);

        // Wywolaj load_fn na dedykowanym watku - Swift moze blokowac
        let load_path = path_str.clone();
        let result = tokio::task::spawn_blocking(move || {
            let c_path = to_cstring(&load_path);
            load_fn(c_path.as_ptr(), ctx.as_ptr())
        })
        .await
        .context("Błąd wątku ładowania modelu")?;

        #[cfg(target_os = "ios")]
        {
            let added = match (footprint_before, crate::memory::process_memory()) {
                (Some(before), Some(after)) if result >= 0 => {
                    Some(after.footprint_bytes.saturating_sub(before))
                }
                _ => None,
            };
            *self
                .model_footprint_bytes
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = added;
        }

        if result < 0 {
            anyhow::bail!("Swift MLX: błąd ładowania modelu (kod: {})", result);
        }
        *self.loaded_path.lock().unwrap_or_else(|p| p.into_inner()) = Some(path_str);
        *self
            .reasoning_markers
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = ReasoningMarkers::read(model_path);

        // Wykryj chat template z tokenizer_config.json (tak samo jak mlx.rs na macOS)
        let chat_template = crate::routing::chat_template::detect_chat_template(model_path);
        debug!(
            "[mlx-bridge] Wykryty chat template: {:?}",
            chat_template.name()
        );

        // The window the model directory's config.json states; 0 (unknown to
        // `LocalInferenceHandler`) only when it states none.
        let native_window = crate::services::model_window::from_model_path(model_path).unwrap_or(0);

        // Pobierz info o zaladowanym modelu - nadpisz chat_template wykrytym z pliku
        let mut info = self.model_info().unwrap_or_else(|| ModelInfo {
            name: model_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .to_string(),
            path: model_path.to_string_lossy().to_string(),
            size_bytes: 0,
            parameters: String::new(),
            quantization: None,
            context_length: native_window,
            loaded: true,
            vram_used_mb: 0,
            backend: "mlx".to_string(),
            chat_template: Some(chat_template.name().to_string()),
        });

        // Zawsze nadpisz chat_template wykrytym z pliku (Swift nie przekazuje tego)
        info.chat_template = Some(chat_template.name().to_string());
        if native_window > 0 {
            info.context_length = native_window;
        }

        // Cache info - zeby model_info() per-request zwracalo to samo (z chat_template)
        *self.cached_info.lock().unwrap() = Some(info.clone());

        Ok(info)
    }

    async fn unload_model(&self) -> Result<()> {
        let callbacks = get_callbacks()?;
        let unload_fn = callbacks.unload_fn;
        let ctx = SendPtr::from_raw(callbacks.context);
        let taken = self
            .loaded_path
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let Some(model_path) = taken else {
            return Ok(());
        };
        *self.cached_info.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *self
            .reasoning_markers
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;

        tokio::task::spawn_blocking(move || {
            let c_path = to_cstring(&model_path);
            unload_fn(c_path.as_ptr(), ctx.as_ptr());
        })
        .await
        .context("Błąd wątku wyładowania modelu")?;
        #[cfg(target_os = "ios")]
        {
            *self
                .model_footprint_bytes
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = None;
        }

        Ok(())
    }

    fn model_info(&self) -> Option<ModelInfo> {
        // Zwroc z cache (ustawione w load_model z poprawnym chat_template)
        let cached = self.cached_info.lock().unwrap();
        if cached.is_some() {
            return cached.clone();
        }
        drop(cached);

        // Fallback - zapytaj Swift
        let callbacks = SWIFT_CALLBACKS.get()?;
        let c_path = to_cstring(&self.loaded_path().ok()?);
        let json_ptr = (callbacks.model_info_fn)(c_path.as_ptr(), callbacks.context);

        if json_ptr.is_null() {
            return None;
        }

        let json_cstr = unsafe { CStr::from_ptr(json_ptr) };
        let json_str = json_cstr.to_string_lossy().to_string();

        // Zwolnij pamiec zaalokowana po stronie C/Swift
        unsafe {
            libc_free(json_ptr as *mut c_void);
        }

        serde_json::from_str(&json_str).ok()
    }

    async fn generate(&self, params: GenerateParams) -> Result<GenerateResult> {
        let callbacks = get_callbacks()?;
        let generate_fn = callbacks.generate_fn;
        let ctx = SendPtr::from_raw(callbacks.context);
        let model_path = self.loaded_path()?;

        let prompt = params.prompt.clone();
        let max_tokens = params.max_tokens as i32;
        let temperature = params.temperature;
        let top_p = params.top_p;
        let top_k = i32::try_from(params.top_k).unwrap_or(i32::MAX);
        let repeat_penalty = params.repeat_penalty;
        let max_context_tokens = params.max_context_tokens as i32;
        let memory_budget_mb = self.swift_memory_budget_mb(params.memory_budget_mb);

        // Kanal do zbierania tokenow - bufor wystarczajacy na caly wynik
        let (tx, mut rx) = mpsc::channel::<StreamToken>(4096);
        let sink = self.token_sink(tx, &prompt);

        let start = Instant::now();

        // Wywolaj generate_fn na dedykowanym watku
        let gen_result = tokio::task::spawn_blocking(move || {
            let c_path = to_cstring(&model_path);
            let c_prompt = to_cstring(&prompt);
            let sink_ptr = &sink as *const TokenSink as *mut c_void;

            let result = generate_fn(
                c_path.as_ptr(),
                c_prompt.as_ptr(),
                max_tokens,
                temperature,
                top_p,
                top_k,
                repeat_penalty,
                max_context_tokens,
                memory_budget_mb,
                rust_token_callback,
                sink_ptr,
                ctx.as_ptr(),
            );

            // sink jest dropowany tutaj - zamyka kanal
            drop(sink);
            result
        })
        .await
        .context("Błąd wątku generowania")?;

        if gen_result == MLX_ERR_OUT_OF_MEMORY {
            anyhow::bail!(
                "Brak pamięci: kontekst lub model przekracza limit (max_context_tokens={}, memory_budget_mb={}). Zadanie nie zostało wykonane.",
                params.max_context_tokens,
                memory_budget_mb
            );
        }
        if gen_result < 0 {
            anyhow::bail!("Swift MLX: błąd generowania (kod: {})", gen_result);
        }

        // Zbierz wszystkie tokeny w jeden string. Liczniki i predkosci faz niesie
        // WYLACZNIE token finalny (Swift liczy prompt/gen i oddaje realne tempo
        // z GenerateCompletionInfo) - liczenie wywolan callbacku byloby liczeniem
        // fragmentow tekstu, nie tokenow.
        let mut full_text = String::new();
        let mut reasoning = String::new();
        let mut chunk_count: u32 = 0;
        let mut first_token_time: Option<Instant> = None;
        let mut final_token: Option<StreamToken> = None;

        while let Some(token) = rx.recv().await {
            let produced = !token.text.is_empty() || !token.reasoning.is_empty();
            if first_token_time.is_none() && produced {
                first_token_time = Some(Instant::now());
            }
            if produced {
                chunk_count += 1;
            }
            full_text.push_str(&token.text);
            reasoning.push_str(&token.reasoning);
            if token.is_final {
                final_token = Some(token);
            }
        }

        let total_elapsed = start.elapsed();
        let wall_ttft_ms = first_token_time.map(|t| t.duration_since(start).as_millis() as u64);

        // Wall-clock jest fallbackiem dla silnika, ktory nie podal pomiaru
        // (0.0 / 0) - nigdy nie nadpisuje liczb ze silnika.
        let decode_duration = first_token_time
            .map(|t| total_elapsed - t.duration_since(start))
            .unwrap_or(total_elapsed);
        let engine_completion_tps = final_token
            .as_ref()
            .map(|t| t.completion_tps)
            .unwrap_or(0.0);
        let engine_ttft_ms = final_token.as_ref().map(|t| t.ttft_ms).unwrap_or(0);
        let reported_completion = final_token
            .as_ref()
            .map(|t| t.completion_tokens)
            .unwrap_or(0);
        let tokens_generated = if reported_completion > 0 {
            reported_completion
        } else {
            chunk_count
        };
        let tokens_per_second = f64::from(super::decode_tps(
            engine_completion_tps,
            tokens_generated,
            decode_duration.as_secs_f32(),
        ));

        Ok(GenerateResult {
            text: full_text,
            reasoning: (!reasoning.is_empty()).then_some(reasoning),
            tokens_generated,
            tokens_per_second,
            prompt_tokens: final_token.as_ref().map(|t| t.prompt_tokens).unwrap_or(0),
            stop_reason: StopReason::EndOfText,
            time_to_first_token_ms: if engine_ttft_ms > 0 {
                Some(u64::from(engine_ttft_ms))
            } else {
                wall_ttft_ms
            },
            total_time_ms: Some(total_elapsed.as_millis() as u64),
        })
    }

    async fn generate_stream(&self, params: GenerateParams) -> Result<mpsc::Receiver<StreamToken>> {
        let callbacks = get_callbacks()?;
        let generate_fn = callbacks.generate_fn;
        let ctx = SendPtr::from_raw(callbacks.context);
        let model_path = self.loaded_path()?;

        let prompt = params.prompt.clone();
        let max_tokens = params.max_tokens as i32;
        let temperature = params.temperature;
        let top_p = params.top_p;
        let top_k = i32::try_from(params.top_k).unwrap_or(i32::MAX);
        let repeat_penalty = params.repeat_penalty;
        let max_context_tokens = params.max_context_tokens as i32;
        let memory_budget_mb = self.swift_memory_budget_mb(params.memory_budget_mb);

        // Kanal do streamowania tokenow do callera
        let (tx, rx) = mpsc::channel::<StreamToken>(256);
        let sink = self.token_sink(tx, &prompt);

        // Uruchom generowanie na dedykowanym watku - tokeny beda streamowane przez kanal
        tokio::task::spawn_blocking(move || {
            let c_path = to_cstring(&model_path);
            let c_prompt = to_cstring(&prompt);
            let sink_ptr = &sink as *const TokenSink as *mut c_void;

            let result = generate_fn(
                c_path.as_ptr(),
                c_prompt.as_ptr(),
                max_tokens,
                temperature,
                top_p,
                top_k,
                repeat_penalty,
                max_context_tokens,
                memory_budget_mb,
                rust_token_callback,
                sink_ptr,
                ctx.as_ptr(),
            );

            if result < 0 {
                // Wyslij token bledu jesli generowanie sie nie powiodlo
                let msg = if result == MLX_ERR_OUT_OF_MEMORY {
                    "[BŁĄD: brak pamięci - kontekst/model przekracza limit, zadanie przerwane]"
                        .to_string()
                } else {
                    format!("[BŁĄD: Swift MLX zwrócił kod {}]", result)
                };
                let _ = sink.tx.blocking_send(StreamToken {
                    text: String::new(),
                    reasoning: String::new(),
                    is_final: true,
                    finish_reason: None,
                    error: Some(msg),
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    prefill_tps: 0.0,
                    completion_tps: 0.0,
                    ttft_ms: 0,
                });
            }

            // sink jest dropowany tutaj - zamyka kanal
            drop(sink);
        });

        Ok(rx)
    }

    async fn embeddings(&self, params: EmbeddingParams) -> Result<EmbeddingResult> {
        embeddings(params).await
    }
}

/// Embeds `params.texts` with the model in the bridge's embedder slot (loaded
/// by `load_embedder_model`, or by a model directory carrying `1_Pooling`).
/// The slot is separate from every LLM, so it needs no engine instance.
pub async fn embeddings(params: EmbeddingParams) -> Result<EmbeddingResult> {
    let embed = SWIFT_EMBED.get().context(
        "Swift MLX embed callback nie został zarejestrowany (stary libMLXBridge.dylib?)",
    )?;
    let callbacks = get_callbacks()?;
    let embed_fn = embed.embed_fn;
    let ctx = SendPtr::from_raw(callbacks.context);
    let texts = params.texts.clone();

    // Kazdy tekst liczony osobno na dedykowanym watku - Swift blokuje.
    let embeddings = tokio::task::spawn_blocking(move || -> Result<Vec<Vec<f32>>> {
        let mut out = Vec::with_capacity(texts.len());
        for t in &texts {
            let c_text = to_cstring(t);
            let mut len: i32 = 0;
            let ptr = embed_fn(c_text.as_ptr(), &mut len as *mut i32, ctx.as_ptr());
            if let Some(err) = embed_call_error(ptr.is_null(), len) {
                return Err(err);
            }
            // SAFETY: Swift zaalokowal `len` floatow przez malloc; kopiujemy
            // i zwalniamy przez libc free (ten sam alokator).
            let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
            let vec = slice.to_vec();
            unsafe {
                libc_free(ptr as *mut c_void);
            }
            out.push(vec);
        }
        Ok(out)
    })
    .await
    .context("Błąd wątku embeddingów")??;

    let dimensions = embeddings.first().map(|v| v.len()).unwrap_or(0);
    Ok(EmbeddingResult {
        embeddings,
        dimensions,
        prompt_tokens: None,
    })
}

// =============================================================================
// Pomocnicza funkcja do zwalniania pamieci C
// =============================================================================

extern "C" {
    /// Standardowa funkcja free z libc - uzywana do zwalniania pamieci
    /// zaalokowanej po stronie Swift/C (np. JSON string z model_info_fn)
    #[link_name = "free"]
    fn libc_free(ptr: *mut c_void);
}

#[cfg(test)]
mod tests {
    use super::{
        embed_call_error, split_reasoning, ChannelStream, ReasoningMarkers, SplitOutput,
        EMBED_NOT_LOADED,
    };

    fn gemma() -> ReasoningMarkers {
        ReasoningMarkers {
            open: "<|channel>".into(),
            close: "<channel|>".into(),
            name: "thought\n",
        }
    }

    fn think() -> ReasoningMarkers {
        ReasoningMarkers {
            open: "<think>".into(),
            close: "</think>".into(),
            name: "",
        }
    }

    fn split(raw: &str, markers: &ReasoningMarkers) -> SplitOutput {
        split_reasoning(raw, Some(markers), false, true)
    }

    /// Feeds `pieces` the way the bridge streams them and joins the deltas.
    fn stream(markers: ReasoningMarkers, prompt: &str, pieces: &[&str]) -> SplitOutput {
        let mut channels = ChannelStream::new(Some(markers), prompt);
        let mut out = SplitOutput::default();
        for (index, piece) in pieces.iter().enumerate() {
            let (answer, reasoning) = channels.push(piece, false);
            out.answer += &answer;
            out.reasoning += &reasoning;
            if index + 1 == pieces.len() {
                let (answer, reasoning) = channels.push("", true);
                out.answer += &answer;
                out.reasoning += &reasoning;
            }
        }
        out
    }

    #[test]
    fn gemma_reasoning_is_returned_beside_the_answer_not_dropped() {
        let out = split(
            "<|channel>thought\nThe user greets me.\n<channel|>Hello!",
            &gemma(),
        );
        assert_eq!(out.reasoning, "The user greets me.");
        assert_eq!(out.answer, "Hello!");
    }

    #[test]
    fn an_empty_closed_channel_is_no_reasoning() {
        let out = split("<|channel>thought\n<channel|>Hi", &gemma());
        assert_eq!(
            out,
            SplitOutput {
                reasoning: String::new(),
                answer: "Hi".into()
            }
        );
        let out = split("<|channel>thought<channel|>Hi", &gemma());
        assert_eq!(out.reasoning, "");
    }

    #[test]
    fn a_model_without_markers_answers_with_everything() {
        let out = split_reasoning("<|channel>x<channel|>y", None, false, true);
        assert_eq!(out.answer, "<|channel>x<channel|>y");
        assert!(out.reasoning.is_empty());
    }

    #[test]
    fn a_channel_cut_off_by_the_token_limit_stays_reasoning() {
        let out = split("<|channel>thought\nStill thinking", &gemma());
        assert_eq!(out.reasoning, "Still thinking");
        assert!(out.answer.is_empty());
    }

    #[test]
    fn a_prompt_that_opens_the_block_starts_the_output_inside_it() {
        let markers = think();
        let prompt = "<|im_start|>assistant\n<think>\n";
        let out = stream(markers, prompt, &["Plan", " it.", "</think>", "\n\nDone"]);
        assert_eq!(out.reasoning, "Plan it.");
        assert_eq!(out.answer, "\n\nDone");
    }

    #[test]
    fn several_channels_are_joined_and_the_answer_keeps_its_parts() {
        let out = split(
            "<|channel>thought\nA<channel|>x<|channel>thought\nB<channel|>y",
            &gemma(),
        );
        assert_eq!(out.reasoning, "A\n\nB");
        assert_eq!(out.answer, "xy");
    }

    /// Markers and the channel name may arrive split across pieces; the
    /// stream must neither leak a marker into the answer nor resend text.
    #[test]
    fn a_stream_split_at_any_point_gives_the_same_result_as_the_whole_text() {
        let raw = "Intro <|channel>thought\nStep one.\nStep two.\n<channel|>Answer < 5 and <|done";
        let whole = split(raw, &gemma());
        assert_eq!(whole.reasoning, "Step one.\nStep two.");
        assert_eq!(whole.answer, "Intro Answer < 5 and <|done");
        let chars: Vec<char> = raw.chars().collect();
        for size in 1..=chars.len() {
            let pieces: Vec<String> = chars.chunks(size).map(|c| c.iter().collect()).collect();
            let pieces: Vec<&str> = pieces.iter().map(String::as_str).collect();
            assert_eq!(
                stream(gemma(), "<|turn>model\n", &pieces),
                whole,
                "piece size {size}"
            );
        }
    }

    #[test]
    fn markers_come_from_the_models_own_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("tokenizer_config.json"),
            r#"{"soc_token":"<|channel>","eoc_token":"<channel|>","sot_token":"<|turn>"}"#,
        )
        .unwrap();
        assert_eq!(ReasoningMarkers::read(dir.path()), Some(gemma()));

        std::fs::write(
            dir.path().join("tokenizer_config.json"),
            r#"{"eos_token":"<|im_end|>"}"#,
        )
        .unwrap();
        assert_eq!(ReasoningMarkers::read(dir.path()), None);
        std::fs::write(
            dir.path().join("chat_template.jinja"),
            "{{ '<think>' }}{{ '</think>' }}",
        )
        .unwrap();
        assert_eq!(ReasoningMarkers::read(dir.path()), Some(think()));
    }

    #[test]
    fn an_empty_embedder_slot_is_a_backend_that_is_not_ready() {
        let err = embed_call_error(true, EMBED_NOT_LOADED).expect("an error");
        assert!(crate::error::is_backend_unavailable_text(&format!(
            "dispatch failed for embedded target: {err:#}"
        )));
    }

    #[test]
    fn a_loaded_embedder_that_returns_nothing_is_a_hard_error() {
        let err = embed_call_error(true, 0).expect("an error");
        assert!(!crate::error::is_backend_unavailable_text(&format!(
            "{err:#}"
        )));
        assert!(embed_call_error(false, 1024).is_none());
    }
}
