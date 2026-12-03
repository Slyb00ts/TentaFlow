// =============================================================================
// Plik: inference/mlx_swift_bridge.rs
// Opis: Bridge do Swift MLX na iOS - deleguje inferencje do natywnego mlx-swift
//       przez FFI callback registration pattern.
// =============================================================================

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tracing::{debug, warn};

use crate::inference::call_turn::{self, CallTurn};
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

/// Swift return code of a generation that ended at `max_tokens` (or at the
/// context cap) instead of an end-of-turn: the answer may be cut off.
const MLX_OK_MAX_TOKENS: i32 = 1;

/// Swift return code when no LLM is loaded from the requested path.
const MLX_ERR_MODEL_NOT_LOADED: i32 = -2;

/// Swift return code of a generation stopped before its prefill, because the
/// callback said nobody takes the output any more (the caller gave up while
/// the call waited for the bridge's generation lock).
const MLX_ERR_STOPPED_BEFORE_START: i32 = -20;

/// Version of the C contract between this crate and the Swift bridge
/// (`MLXBridge_abiVersion` in MLXBridge.swift and MLXSwiftEngine.swift). Bump
/// it on ANY change to a callback signature or to the meaning of a return
/// code: a stale dylib built against another contract is refused at
/// registration instead of being called through a mismatched pointer.
pub const MLX_BRIDGE_ABI_VERSION: u32 = 2;

/// Callback wolany przez Swift dla kazdego wygenerowanego tokena. `token_text`
/// is the model's raw output with its special tokens left in, reasoning
/// markers included: the split into reasoning and answer happens in Rust.
/// Returns whether the generation should go on: `false` means nobody takes
/// the output any more and Swift stops generating at that token. Swift calls
/// it once with an empty, non-final piece right after it takes the
/// generation lock and before the prefill: a caller that gave up while the
/// call waited is then never computed. The final call carries the counters
/// only; the outcome (finish reason or error) is the return code of
/// `generate`, which Rust folds into one terminal token.
type TokenCallbackFn = extern "C" fn(
    token_text: *const c_char,
    is_final: bool,
    prompt_tokens: u32,
    completion_tokens: u32,
    prefill_tps: f32,
    completion_tps: f32,
    callback_context: *mut c_void,
) -> bool;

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
/// `abi_version` is the bridge's `MLXBridge_abiVersion()`; a bridge built
/// against another contract is refused (returns `false`) and MLX stays
/// unavailable instead of calling Swift through mismatched signatures.
#[no_mangle]
pub extern "C" fn tentaflow_register_mlx_swift(
    abi_version: u32,
    load_fn: LoadModelFn,
    unload_fn: UnloadModelFn,
    generate_fn: GenerateFn,
    model_info_fn: ModelInfoFn,
    context: *mut c_void,
) -> bool {
    if abi_version != MLX_BRIDGE_ABI_VERSION {
        tracing::error!(
            "Swift MLX bridge refused: it implements contract version {abi_version}, this \
             binary needs {MLX_BRIDGE_ABI_VERSION} - rebuild the MLX bridge together with the \
             binary"
        );
        return false;
    }
    let _ = SWIFT_CALLBACKS.set(SwiftCallbacks {
        load_fn,
        unload_fn,
        generate_fn,
        model_info_fn,
        context,
    });
    tracing::info!("Swift MLX callbacks zarejestrowane");
    true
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

/// Capacity of the channel between the generating thread and its consumer.
/// The consumer (the collector in `generate`, the caller of `generate_stream`)
/// reads while the model writes, so the channel only absorbs bursts: memory
/// stays bounded whatever `max_tokens` is, and a slow reader slows the model
/// down instead of piling its output up.
const TOKEN_CHANNEL_CAPACITY: usize = 256;

/// How long one piece may wait for room in a full channel before the
/// generation is stopped. Swift runs every MLX generation under one lock, so
/// a consumer that keeps its receiver but no longer reads would otherwise
/// stall every model on the node. Same default as llama.cpp's
/// `stream_stall_timeout`.
const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Longest pause between two attempts to put a piece into a full channel.
const FULL_CHANNEL_POLL_MAX: Duration = Duration::from_millis(20);

/// Outcome of handing one piece to the consumer.
#[derive(Debug, PartialEq, Eq)]
enum Delivery {
    Delivered,
    /// The receiver was dropped: the caller gave up or was cancelled.
    ConsumerGone,
    /// The receiver is alive but took nothing for the whole stall timeout.
    Stalled,
}

/// Puts `token` into `tx`, waiting at most `timeout` for room. Never blocks
/// past the deadline, so the thread inside the Swift generation (holding the
/// bridge's generation lock) is never parked on a reader that will not come.
///
/// It polls with a short, growing pause instead of parking on the channel: the
/// caller is a Swift thread outside any tokio runtime, a timed async send would
/// need a runtime handle whose timer may already be shut down, and a panic
/// here would cross the FFI boundary. A full channel is the rare case; the
/// common one is a single `try_send`.
fn send_within(tx: &mpsc::Sender<StreamToken>, token: StreamToken, timeout: Duration) -> Delivery {
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(1);
    let mut token = token;
    loop {
        match tx.try_send(token) {
            Ok(()) => return Delivery::Delivered,
            Err(TrySendError::Closed(_)) => return Delivery::ConsumerGone,
            Err(TrySendError::Full(back)) => {
                let now = Instant::now();
                if now >= deadline {
                    return Delivery::Stalled;
                }
                token = back;
                std::thread::sleep(pause.min(deadline - now));
                pause = (pause * 2).min(FULL_CHANNEL_POLL_MAX);
            }
        }
    }
}

/// Why a sink stopped taking pieces.
const SINK_RUNNING: u8 = 0;
const SINK_CONSUMER_GONE: u8 = 1;
const SINK_STALLED: u8 = 2;

/// Error of the terminal token of a generation whose consumer stopped reading.
const CONSUMER_STALLED: &str = "consumer stalled";

/// Limits of one generation, named in the out-of-memory error.
#[derive(Debug, Clone, Copy, Default)]
struct GenerationLimits {
    max_context_tokens: u32,
    memory_budget_mb: i32,
}

/// How a generation ended, from the Swift return code: the finish reason of a
/// completed generation, or the error that ended it.
fn generation_end(code: i32, limits: GenerationLimits) -> std::result::Result<StopReason, String> {
    let request_failed = crate::error::MODEL_REQUEST_FAILED_CODE;
    match code {
        MLX_OK_MAX_TOKENS => Ok(StopReason::MaxTokens),
        code if code >= 0 => Ok(StopReason::EndOfText),
        // The model cannot answer anything until someone loads it: not this
        // request's fault, so no `model.request_failed` code.
        MLX_ERR_MODEL_NOT_LOADED => {
            Err("Swift MLX: the model is not loaded in the MLX bridge".to_string())
        }
        MLX_ERR_STOPPED_BEFORE_START => {
            Err("Swift MLX: the caller left before the generation started".to_string())
        }
        MLX_ERR_OUT_OF_MEMORY => Err(format!(
            "{request_failed}: Swift MLX: out of memory - the context or the model exceeds the \
             limit (max_context_tokens={}, memory_budget_mb={}), the request was not completed",
            limits.max_context_tokens, limits.memory_budget_mb
        )),
        code => Err(format!(
            "{request_failed}: Swift MLX: the generation failed (code {code})"
        )),
    }
}

/// What a generation hands Swift as `callback_context`.
struct TokenSink {
    tx: mpsc::Sender<StreamToken>,
    /// Room for the terminal token, taken when the sink is made: the token
    /// that tells the consumer how the generation ended must reach it even
    /// when the pieces before it filled the channel.
    terminal: std::sync::Mutex<Option<mpsc::OwnedPermit<StreamToken>>>,
    /// Swift's final piece (text held back by the reasoning split, counters),
    /// kept until the return code says how the generation ended.
    final_piece: std::sync::Mutex<Option<StreamToken>>,
    channels: std::sync::Mutex<ChannelStream>,
    stall_timeout: Duration,
    /// `SINK_RUNNING` until a piece could not be delivered; every later
    /// callback then tells Swift to stop without waiting again.
    state: AtomicU8,
    /// The caller's turn (`inference::call_turn`), marked started at Swift's
    /// first callback.
    turn: Option<Arc<CallTurn>>,
}

impl TokenSink {
    fn new(
        tx: mpsc::Sender<StreamToken>,
        markers: Option<ReasoningMarkers>,
        prompt: &str,
        stall_timeout: Duration,
    ) -> Self {
        let terminal = tx.clone().try_reserve_owned().ok();
        let turn = call_turn::current();
        if let Some(turn) = &turn {
            turn.mark_queued();
        }
        Self {
            tx,
            terminal: std::sync::Mutex::new(terminal),
            final_piece: std::sync::Mutex::new(None),
            channels: std::sync::Mutex::new(ChannelStream::new(markers, prompt)),
            stall_timeout,
            state: AtomicU8::new(SINK_RUNNING),
            turn,
        }
    }

    fn stopped(&self) -> bool {
        self.state.load(Ordering::Relaxed) != SINK_RUNNING
    }

    fn stop(&self, why: u8) {
        let _ =
            self.state
                .compare_exchange(SINK_RUNNING, why, Ordering::Relaxed, Ordering::Relaxed);
    }

    /// Whether anybody still takes the output; Swift's probe before the
    /// prefill and every piece that carries no text ask this.
    fn consumer_alive(&self) -> bool {
        if self.tx.is_closed() {
            self.stop(SINK_CONSUMER_GONE);
        }
        !self.stopped()
    }

    /// Hands `token` to the consumer; `false` means the generation must stop.
    fn deliver(&self, token: StreamToken) -> bool {
        if self.stopped() {
            return false;
        }
        match send_within(&self.tx, token, self.stall_timeout) {
            Delivery::Delivered => true,
            Delivery::ConsumerGone => {
                debug!("[mlx-bridge] consumer dropped the stream, stopping the generation");
                self.stop(SINK_CONSUMER_GONE);
                false
            }
            Delivery::Stalled => {
                warn!(
                    "[mlx-bridge] consumer read nothing for {:?}, stopping the generation",
                    self.stall_timeout
                );
                self.stop(SINK_STALLED);
                false
            }
        }
    }

    /// Keeps Swift's final piece for the terminal token.
    fn keep_final(&self, piece: StreamToken) {
        let mut kept = self.final_piece.lock().unwrap_or_else(|p| p.into_inner());
        match kept.as_mut() {
            Some(earlier) => {
                earlier.text.push_str(&piece.text);
                earlier.reasoning.push_str(&piece.reasoning);
            }
            None => *kept = Some(piece),
        }
    }

    /// Sends the ONE terminal token of the generation through the reserved
    /// room: Swift's final piece with the finish reason, or with the error
    /// that ended the generation. A consumer that stopped reading gets
    /// `consumer stalled`; one that is gone gets nothing.
    fn finish(self, end: std::result::Result<StopReason, String>) {
        let kept = self
            .final_piece
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let mut token = kept.unwrap_or_else(|| StreamToken {
            text: String::new(),
            reasoning: String::new(),
            is_final: true,
            finish_reason: None,
            error: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            prefill_tps: 0.0,
            completion_tps: 0.0,
            ttft_ms: 0,
        });
        token.is_final = true;
        let end = if self.state.load(Ordering::Relaxed) == SINK_STALLED {
            Err(CONSUMER_STALLED.to_string())
        } else {
            end
        };
        match end {
            Ok(reason) => token.finish_reason = Some(reason),
            Err(error) => token.error = Some(error),
        }
        let permit = self
            .terminal
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        match permit {
            Some(permit) => {
                permit.send(token);
            }
            // The receiver was gone before the sink was made.
            None => debug!("[mlx-bridge] no consumer for the terminal token"),
        }
    }

    /// The sink as Swift's `callback_context`.
    fn as_context(&self) -> *mut c_void {
        self as *const TokenSink as *mut c_void
    }
}

/// What one generation streamed, gathered while it ran.
struct Collected {
    text: String,
    reasoning: String,
    /// Pieces that carried text; the token count when the engine reports none.
    chunk_count: u32,
    first_token_at: Option<Instant>,
    final_token: Option<StreamToken>,
}

/// Drains `rx` until the generation drops its sender.
async fn collect_tokens(mut rx: mpsc::Receiver<StreamToken>) -> Collected {
    let mut collected = Collected {
        text: String::new(),
        reasoning: String::new(),
        chunk_count: 0,
        first_token_at: None,
        final_token: None,
    };
    while let Some(token) = rx.recv().await {
        let produced = !token.text.is_empty() || !token.reasoning.is_empty();
        if produced {
            collected.first_token_at.get_or_insert_with(Instant::now);
            collected.chunk_count += 1;
        }
        collected.text.push_str(&token.text);
        collected.reasoning.push_str(&token.reasoning);
        if token.is_final {
            collected.final_token = Some(token);
        }
    }
    collected
}

/// Runs `generate` (the blocking FFI call, given the sink as Swift's callback
/// context) on a blocking thread while THIS task drains what it streams.
///
/// Draining only after the call returned would deadlock as soon as a
/// generation outgrows the channel: the generating thread waits for room,
/// nobody reads, and the bridge's generation lock stays held for every other
/// MLX request. Dropping this future drops the receiver, which stops the
/// generation at its next piece.
async fn generate_collecting<F>(
    sink: TokenSink,
    rx: mpsc::Receiver<StreamToken>,
    limits: GenerationLimits,
    generate: F,
) -> Result<(i32, Collected)>
where
    F: FnOnce(*mut c_void) -> i32 + Send + 'static,
{
    let worker = tokio::task::spawn_blocking(move || {
        let result = generate(sink.as_context());
        // The terminal token goes out and the sink is dropped, which closes
        // the channel and ends the collector.
        sink.finish(generation_end(result, limits));
        result
    });
    let (result, collected) = tokio::join!(worker, collect_tokens(rx));
    Ok((result.context("Błąd wątku generowania")?, collected))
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
) -> bool {
    // SAFETY: callback_context to &TokenSink rzutowany na *mut c_void w
    // generate/generate_stream. Zycie ujscia jest gwarantowane przez blok wywolujacy.
    let sink = unsafe { &*(callback_context as *const TokenSink) };
    if let Some(turn) = &sink.turn {
        turn.mark_started();
    }
    if sink.stopped() {
        return false;
    }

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
        return sink.consumer_alive();
    }

    // Counters are non-zero only on the final piece, which waits for the
    // return code of `generate` (the finish reason or the error) and goes out
    // as the one terminal token (`TokenSink::finish`).
    let piece = StreamToken {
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
    };
    if is_final {
        sink.keep_final(piece);
        return true;
    }
    sink.deliver(piece)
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
        TokenSink::new(tx, markers, prompt, STREAM_STALL_TIMEOUT)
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

        let (tx, rx) = mpsc::channel::<StreamToken>(TOKEN_CHANNEL_CAPACITY);
        let sink = self.token_sink(tx, &prompt);

        let start = Instant::now();

        let limits = GenerationLimits {
            max_context_tokens: params.max_context_tokens,
            memory_budget_mb,
        };
        let (gen_result, collected) = generate_collecting(sink, rx, limits, move |sink_ptr| {
            let c_path = to_cstring(&model_path);
            let c_prompt = to_cstring(&prompt);
            generate_fn(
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
            )
        })
        .await?;

        let stop_reason = generation_end(gen_result, limits).map_err(anyhow::Error::msg)?;

        // Liczniki i predkosci faz niesie WYLACZNIE token finalny (Swift liczy
        // prompt/gen i oddaje realne tempo z GenerateCompletionInfo) - liczenie
        // wywolan callbacku byloby liczeniem fragmentow tekstu, nie tokenow.
        let Collected {
            text: full_text,
            reasoning,
            chunk_count,
            first_token_at: first_token_time,
            final_token,
        } = collected;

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
            stop_reason,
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

        // The caller reads the receiver while the model writes; dropping it
        // stops the generation at its next piece.
        let (tx, rx) = mpsc::channel::<StreamToken>(TOKEN_CHANNEL_CAPACITY);
        let sink = self.token_sink(tx, &prompt);
        let limits = GenerationLimits {
            max_context_tokens: params.max_context_tokens,
            memory_budget_mb,
        };

        tokio::task::spawn_blocking(move || {
            let c_path = to_cstring(&model_path);
            let c_prompt = to_cstring(&prompt);
            let sink_ptr = sink.as_context();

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

            // One terminal token: the finish reason or the error, never a
            // final piece followed by an error piece.
            sink.finish(generation_end(result, limits));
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
        embed_call_error, generate_collecting, generation_end, rust_token_callback, send_within,
        split_reasoning, tentaflow_register_mlx_swift, ChannelStream, Delivery, GenerationLimits,
        ReasoningMarkers, SplitOutput, StopReason, StreamToken, TokenSink, CONSUMER_STALLED,
        EMBED_NOT_LOADED, MLX_BRIDGE_ABI_VERSION, MLX_ERR_MODEL_NOT_LOADED, MLX_ERR_OUT_OF_MEMORY,
        MLX_OK_MAX_TOKENS, STREAM_STALL_TIMEOUT, TOKEN_CHANNEL_CAPACITY,
    };
    use crate::inference::call_turn::{self, CallTurn};
    use std::ffi::{c_void, CString};
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;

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

    /// Calls the token callback the way Swift does for one piece.
    fn swift_emits(sink_ptr: *mut c_void, text: &str, is_final: bool) -> bool {
        let text = CString::new(text).unwrap();
        let completion_tokens = if is_final { 7 } else { 0 };
        rust_token_callback(
            text.as_ptr(),
            is_final,
            0,
            completion_tokens,
            0.0,
            0.0,
            sink_ptr,
        )
    }

    fn sink(capacity: usize, stall: Duration) -> (TokenSink, mpsc::Receiver<StreamToken>) {
        let (tx, rx) = mpsc::channel(capacity);
        (TokenSink::new(tx, None, "", stall), rx)
    }

    /// Regression: a model that loops to its token limit streams far more
    /// pieces than the channel holds. The generation must finish, with every
    /// piece collected, instead of parking the generating thread on a full
    /// channel that is read only after the generation returns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_generation_longer_than_the_channel_completes_with_every_piece() {
        let pieces = TOKEN_CHANNEL_CAPACITY * 20;
        let (sink, rx) = sink(TOKEN_CHANNEL_CAPACITY, STREAM_STALL_TIMEOUT);
        let run = generate_collecting(sink, rx, GenerationLimits::default(), move |sink_ptr| {
            for _ in 0..pieces {
                assert!(swift_emits(sink_ptr, "ab", false));
            }
            swift_emits(sink_ptr, "", true);
            0
        });
        let (code, collected) = tokio::time::timeout(Duration::from_secs(30), run)
            .await
            .expect("the generation must not hang on a full channel")
            .expect("the generating thread must not fail");
        assert_eq!(code, 0);
        assert_eq!(collected.text.len(), pieces * 2);
        assert_eq!(collected.chunk_count as usize, pieces);
        let last = collected.final_token.expect("a terminal token");
        assert_eq!(last.completion_tokens, 7);
        assert_eq!(last.finish_reason, Some(StopReason::EndOfText));
    }

    /// Swift returns `MLX_OK_MAX_TOKENS` when the answer ran into its token
    /// limit; it must reach the consumer as `MaxTokens`, so a cut-off JSON
    /// answer is repaired instead of read as complete.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_generation_cut_at_the_token_limit_ends_with_max_tokens() {
        let (sink, rx) = sink(TOKEN_CHANNEL_CAPACITY, STREAM_STALL_TIMEOUT);
        let (code, collected) =
            generate_collecting(sink, rx, GenerationLimits::default(), |sink_ptr| {
                assert!(swift_emits(sink_ptr, "{\"fact\": [[\"a\"", false));
                swift_emits(sink_ptr, "", true);
                MLX_OK_MAX_TOKENS
            })
            .await
            .expect("the generating thread must not fail");
        assert_eq!(code, MLX_OK_MAX_TOKENS);
        assert_eq!(collected.text, "{\"fact\": [[\"a\"");
        let last = collected.final_token.expect("a terminal token");
        assert_eq!(last.finish_reason, Some(StopReason::MaxTokens));
        assert_eq!(last.error, None);
        assert_eq!(last.completion_tokens, 7, "the counters survive");
    }

    /// A generation that failed after Swift's final piece ends with ONE
    /// terminal token carrying the error, not a clean final token followed by
    /// an error token the consumer would never read.
    #[test]
    fn a_failed_generation_ends_with_one_terminal_token_that_carries_the_error() {
        let (sink, mut rx) = sink(8, STREAM_STALL_TIMEOUT);
        let sink_ptr = sink.as_context();
        assert!(swift_emits(sink_ptr, "abc", false));
        swift_emits(sink_ptr, "", true);
        sink.finish(generation_end(-1, GenerationLimits::default()));
        let mut finals = Vec::new();
        while let Ok(token) = rx.try_recv() {
            if token.is_final {
                finals.push(token);
            }
        }
        assert_eq!(finals.len(), 1, "exactly one terminal token");
        let error = finals[0].error.clone().expect("the error is on the terminal token");
        assert!(crate::error::is_request_scoped_failure_text(&error), "{error}");
        assert_eq!(finals[0].finish_reason, None);
    }

    /// The return codes are sorted the way a fragment's model call is: a
    /// failed or out-of-memory generation is that request's own failure, a
    /// model that is not loaded is not.
    #[test]
    fn return_codes_map_to_finish_reasons_and_scoped_errors() {
        let limits = GenerationLimits::default();
        assert_eq!(generation_end(0, limits), Ok(StopReason::EndOfText));
        assert_eq!(
            generation_end(MLX_OK_MAX_TOKENS, limits),
            Ok(StopReason::MaxTokens)
        );
        for code in [-1, MLX_ERR_OUT_OF_MEMORY] {
            let error = generation_end(code, limits).expect_err("a failure");
            assert!(crate::error::is_request_scoped_failure_text(&error), "{error}");
        }
        let error = generation_end(MLX_ERR_MODEL_NOT_LOADED, limits).expect_err("a failure");
        assert!(!crate::error::is_request_scoped_failure_text(&error), "{error}");
        assert!(!crate::error::is_backend_unavailable_text(&error), "{error}");
    }

    /// Swift probes the sink right after it takes the generation lock: a
    /// caller that left while its call waited stops the generation before the
    /// prefill, and the caller's turn says when the call stopped waiting.
    #[tokio::test]
    async fn the_probe_before_prefill_stops_a_call_whose_caller_left_and_marks_it_started() {
        let turn = CallTurn::new();
        let (sink, rx) =
            call_turn::scope(turn.clone(), async { sink(8, STREAM_STALL_TIMEOUT) }).await;
        assert!(turn.still_queued(), "a sink made for a call queues its turn");
        let sink_ptr = sink.as_context();
        assert!(swift_emits(sink_ptr, "", false), "a live caller lets it run");
        assert!(!turn.still_queued(), "the first callback starts the turn");
        drop(rx);
        assert!(!swift_emits(sink_ptr, "", false), "a gone caller stops it");
    }

    #[test]
    fn a_bridge_built_against_another_contract_is_refused() {
        extern "C" fn load(_: *const std::ffi::c_char, _: *mut c_void) -> i32 {
            0
        }
        extern "C" fn unload(_: *const std::ffi::c_char, _: *mut c_void) {}
        #[allow(clippy::too_many_arguments)]
        extern "C" fn generate(
            _: *const std::ffi::c_char,
            _: *const std::ffi::c_char,
            _: i32,
            _: f32,
            _: f32,
            _: i32,
            _: f32,
            _: i32,
            _: i32,
            _: super::TokenCallbackFn,
            _: *mut c_void,
            _: *mut c_void,
        ) -> i32 {
            0
        }
        extern "C" fn info(_: *const std::ffi::c_char, _: *mut c_void) -> *mut std::ffi::c_char {
            std::ptr::null_mut()
        }
        assert!(!tentaflow_register_mlx_swift(
            MLX_BRIDGE_ABI_VERSION + 1,
            load,
            unload,
            generate,
            info,
            std::ptr::null_mut(),
        ));
        assert!(!super::is_available(), "a refused bridge registers nothing");
    }

    /// A caller that gives up (its future, and with it the receiver, is
    /// dropped) stops the generation instead of leaving it to run into a dead
    /// channel up to the token limit.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dropped_caller_stops_the_generation() {
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<usize>();
        let (sink, rx) = sink(TOKEN_CHANNEL_CAPACITY, STREAM_STALL_TIMEOUT);
        let run = generate_collecting(sink, rx, GenerationLimits::default(), move |sink_ptr| {
            let mut emitted = 0;
            // Stands in for a model that would otherwise loop forever.
            while swift_emits(sink_ptr, "x", false) {
                emitted += 1;
            }
            // Later calls (Swift's final piece) are refused without waiting.
            assert!(!swift_emits(sink_ptr, "", true));
            stop_tx.send(emitted).unwrap();
            0
        });
        let cancelled = tokio::time::timeout(Duration::from_millis(50), run).await;
        assert!(
            cancelled.is_err(),
            "the endless generation cannot finish by itself"
        );
        let emitted =
            tokio::task::spawn_blocking(move || stop_rx.recv_timeout(Duration::from_secs(10)))
                .await
                .unwrap()
                .expect("the generation must stop once its caller is gone");
        assert!(emitted > 0);
    }

    /// A consumer that keeps its receiver but never reads must not hold the
    /// generating thread (and the bridge's generation lock) forever.
    #[test]
    fn a_consumer_that_stops_reading_stops_the_generation_after_the_stall_timeout() {
        let (sink, mut rx) = sink(4, Duration::from_millis(50));
        let sink_ptr = sink.as_context();
        let started = Instant::now();
        let mut delivered = 0;
        while swift_emits(sink_ptr, "x", false) {
            delivered += 1;
            assert!(delivered <= 3, "a full channel cannot take more pieces");
        }
        assert_eq!(delivered, 3, "one slot stays reserved for the terminal token");
        assert!(started.elapsed() < Duration::from_secs(5));
        let again = Instant::now();
        assert!(!swift_emits(sink_ptr, "x", false));
        assert!(
            again.elapsed() < Duration::from_millis(40),
            "after a stall the generation is refused at once"
        );
        // The stalled stream still ends with a terminal token that says why.
        swift_emits(sink_ptr, "", true);
        sink.finish(generation_end(0, GenerationLimits::default()));
        let tokens: Vec<StreamToken> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(tokens.len(), 4);
        let last = tokens.last().expect("a terminal token");
        assert!(last.is_final);
        assert_eq!(last.error.as_deref(), Some(CONSUMER_STALLED));
    }

    #[test]
    fn a_full_channel_that_drains_in_time_delivers() {
        let (tx, mut rx) = mpsc::channel::<StreamToken>(1);
        let token = || StreamToken {
            text: "x".into(),
            reasoning: String::new(),
            is_final: false,
            finish_reason: None,
            error: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            prefill_tps: 0.0,
            completion_tps: 0.0,
            ttft_ms: 0,
        };
        assert_eq!(
            send_within(&tx, token(), Duration::ZERO),
            Delivery::Delivered
        );
        assert_eq!(send_within(&tx, token(), Duration::ZERO), Delivery::Stalled);
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            let first = rx.blocking_recv();
            (first, rx)
        });
        assert_eq!(
            send_within(&tx, token(), Duration::from_secs(5)),
            Delivery::Delivered
        );
        let (_, rx) = reader.join().unwrap();
        drop(rx);
        assert_eq!(
            send_within(&tx, token(), Duration::from_secs(5)),
            Delivery::ConsumerGone
        );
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
