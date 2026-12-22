// =============================================================================
// Plik: vision/paddle_ocr_mlx.rs
// Opis: DocumentParser oparty na PaddleOCR-VL (MLX) przez libMLXBridge.dylib
//       (Swift cdecl `MLXPaddleOCR_*`). Czyta obraz strony na markdown ze
//       struktura (tekst + tabele + wzory). Zawsze na macOS/iOS (gating
//       target_os, BEZ feature flag) - mirror `apple_ocr.rs`: dlopen na macOS,
//       rejestracja wskaznikow ze Swift na iOS. Deploy `paddle-ocr-mlx` laduje
//       model i rejestruje go w `super::DOCUMENT_PARSER`, a strony podaje mu
//       wylacznie `ModelRuntimeExecutor::execute_chat`, po ochronie danych.
// =============================================================================

#![cfg(any(target_os = "macos", target_os = "ios"))]

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{ensure, Context, Result};
#[cfg(target_os = "macos")]
use libloading::{Library, Symbol};
use tracing::info;

use super::{DocumentParser, ParsedPage};
use crate::inference::artifact::{Version, Weights};

/// `MLXPaddleOCR_load(modelPath)` -> 0 OK / <0 kod bledu (`failure`).
type LoadFn = unsafe extern "C" fn(model_path: *const c_char) -> i32;
/// `MLXPaddleOCR_unload()`.
type UnloadFn = unsafe extern "C" fn();
/// `MLXPaddleOCR_recognize(bytes, len, task, maxTokens, outcome)` -> C string (strdup;
/// zwalniany przez libc free). NULL przy bledzie. `outcome` to trzy i32: jak skonczyla
/// sie strona (`FINISHED` / `TOKEN_LIMIT`, przy NULL kod bledu dla `failure`), tokeny
/// promptu, tokeny odpowiedzi.
type RecognizeFn = unsafe extern "C" fn(
    bytes: *const u8,
    len: i32,
    task: *const c_char,
    max_tokens: i32,
    outcome: *mut i32,
) -> *mut c_char;

/// Written by the bridge when the model itself ended the page.
const FINISHED: i32 = 1;
/// Written by the bridge when the page was cut at `maxTokens`.
const TOKEN_LIMIT: i32 = 2;

/// The words for a code of `PaddleOcrFailure` in `PaddleOcrBridge.swift`. The bridge sends only the
/// number, because the text of its errors holds paths of the machine.
fn failure(code: i32) -> &'static str {
    match code {
        -1 => "model nie jest załadowany",
        -2 => "obrazu strony nie da się odczytać",
        -3 => "most nie zna tego zadania",
        -4 => "GPU przekroczyło limit czasu",
        -5 => "zabrakło pamięci GPU",
        -6 => "błąd silnika MLX",
        -7 => "w tekście strony jest znak NUL",
        -8 => "plików modelu nie da się wczytać",
        -9 => "ładowanie trwało zbyt długo",
        _ => "nieznana przyczyna",
    }
}

/// Whole-page reading that keeps the layout. The other tasks of the model (table, formula, chart)
/// read a cut-out, not a page.
const PAGE_TASK: &CStr = c"ocr";

extern "C" {
    #[link_name = "free"]
    fn libc_free(ptr: *mut c_void);
}

struct Bridge {
    load: LoadFn,
    unload: UnloadFn,
    recognize: RecognizeFn,
}

// macOS: wypelniany przy pierwszym deployu (dlopen). iOS: przez rejestracje ze Swift.
static BRIDGE: OnceLock<Bridge> = OnceLock::new();

#[cfg(target_os = "macos")]
fn bridge() -> Result<&'static Bridge> {
    if let Some(bridge) = BRIDGE.get() {
        return Ok(bridge);
    }
    let path = crate::macos_ffi::locate_mlx_bridge_dylib()
        .context("Nie znaleziono libMLXBridge.dylib (PaddleOCR-VL)")?;
    crate::macos_ffi::ensure_mlx_metallib_next_to(&path);
    let lib = unsafe { Library::new(&path) }
        .with_context(|| format!("dlopen {} nieudane", path.display()))?;
    // The function pointers below live as long as the process, so the library must too.
    let lib: &'static Library = Box::leak(Box::new(lib));
    let (load, unload, recognize): (
        Symbol<'static, LoadFn>,
        Symbol<'static, UnloadFn>,
        Symbol<'static, RecognizeFn>,
    ) = unsafe {
        (
            lib.get(b"MLXPaddleOCR_load\0")
                .context("Brak symbolu MLXPaddleOCR_load (zaktualizuj libMLXBridge.dylib)")?,
            lib.get(b"MLXPaddleOCR_unload\0")
                .context("Brak symbolu MLXPaddleOCR_unload")?,
            lib.get(b"MLXPaddleOCR_recognize\0")
                .context("Brak symbolu MLXPaddleOCR_recognize")?,
        )
    };
    Ok(BRIDGE.get_or_init(|| Bridge {
        load: *load,
        unload: *unload,
        recognize: *recognize,
    }))
}

#[cfg(target_os = "ios")]
fn bridge() -> Result<&'static Bridge> {
    BRIDGE.get().context(
        "PaddleOCR-VL nie zarejestrowany ze Swift - tentaflow_register_paddle_ocr \
         nie zostało wywołane przy starcie aplikacji",
    )
}

/// Rejestruje wskazniki cdecl PaddleOCR-VL ze strony Swift (iOS). Mirror
/// `tentaflow_register_apple_ocr`.
#[cfg(target_os = "ios")]
#[no_mangle]
pub extern "C" fn tentaflow_register_paddle_ocr(
    load: LoadFn,
    unload: UnloadFn,
    recognize: RecognizeFn,
) {
    let _ = BRIDGE.set(Bridge {
        load,
        unload,
        recognize,
    });
    tracing::info!("[paddle-ocr] Swift callbacks zarejestrowane");
}

struct PaddleOcrMlx {
    bridge: &'static Bridge,
    model_name: String,
    version: Version,
}

impl PaddleOcrMlx {
    /// Laduje model z katalogu (HF safetensors MLX). Brak dylibu i blad ladowania
    /// wychodza tutaj, zanim usluga bedzie RUNNING.
    fn load(model_name: String, model_path: &Path) -> Result<Self> {
        let bridge = bridge()?;
        let c_path = CString::new(
            model_path
                .to_str()
                .context("PaddleOCR: ścieżka modelu nie jest poprawnym UTF-8")?,
        )?;
        let weights = Weights::measure(model_path)?;
        // Two sets of weights may not fit in memory, and a load that fails must not leave the
        // model of the previous service behind: nothing would release it any more.
        unsafe { (bridge.unload)() };
        let code = unsafe { (bridge.load)(c_path.as_ptr()) };
        ensure!(
            code >= 0,
            "PaddleOCR: model niezaładowany, {} (kod {code})",
            failure(code)
        );
        // The bridge does not say which bytes it read, and the evidence of every page will name
        // this version.
        if !weights.unchanged() {
            unsafe { (bridge.unload)() };
            anyhow::bail!("PaddleOCR: pliki modelu zmieniły się w trakcie ładowania");
        }
        Ok(Self {
            bridge,
            model_name,
            version: weights.version().clone(),
        })
    }
}

impl DocumentParser for PaddleOcrMlx {
    fn model_name(&self) -> &str {
        &self.model_name
    }

    fn version(&self) -> &Version {
        &self.version
    }

    fn parse(&self, image: &[u8], max_tokens: u32) -> Result<ParsedPage> {
        let mut outcome = [0i32; 3];
        let ptr = unsafe {
            (self.bridge.recognize)(
                image.as_ptr(),
                i32::try_from(image.len()).context("PaddleOCR: obraz strony jest za duży")?,
                PAGE_TASK.as_ptr(),
                i32::try_from(max_tokens).unwrap_or(i32::MAX),
                outcome.as_mut_ptr(),
            )
        };
        ensure!(
            !ptr.is_null(),
            "PaddleOCR: strona nieodczytana, {} (kod {})",
            failure(outcome[0]),
            outcome[0]
        );
        let markdown = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { libc_free(ptr as *mut c_void) };
        let [ending, prompt_tokens, completion_tokens] = outcome;
        Ok(ParsedPage {
            markdown,
            // A bridge built before `outcome` existed leaves the zeros, and such a page is no
            // page: nobody knows whether it is whole.
            finish_reason: match ending {
                FINISHED => Some("stop"),
                TOKEN_LIMIT => Some("length"),
                _ => None,
            },
            prompt_tokens: prompt_tokens.max(0) as u32,
            completion_tokens: completion_tokens.max(0) as u32,
        })
    }
}

/// Laduje model i rejestruje go jako in-process DocumentParser pod nazwa, jaka jego usluga ma w
/// katalogu. Wolane przez deploy embedded `paddle-ocr-mlx`.
pub(crate) async fn register_as_document_parser(
    model_name: String,
    model_path: PathBuf,
) -> Result<()> {
    // The bridge holds one model. Pages still waiting for the previous one fail instead of being
    // read by its successor, and the page being read now is let to its end.
    *super::DOCUMENT_PARSER.write() = None;
    let turn = super::DOCUMENT_PARSER_TURN.lock().await;
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        let engine = PaddleOcrMlx::load(model_name, &model_path)
            .context("init paddle-ocr-mlx (brak libMLXBridge.dylib lub model?)")?;
        info!(
            model = %engine.model_name,
            version = %engine.version.value,
            "[paddle-ocr-mlx] zarejestrowany jako in-process DocumentParser"
        );
        *super::DOCUMENT_PARSER.write() = Some(Arc::new(engine));
        Ok(())
    })
    .await?
}

/// Wyrejestrowuje parser i zwalnia jego model (rollback / stop / eksmisja z pamieci). Usluga,
/// ktorej miejsce zajal juz inny deploy tego silnika, niczego nie zwalnia.
pub(crate) fn unregister_as_document_parser(model_name: &str) {
    let mut slot = super::DOCUMENT_PARSER.write();
    if !slot
        .as_ref()
        .is_some_and(|parser| parser.model_name() == model_name)
    {
        return;
    }
    *slot = None;
    if let Some(bridge) = BRIDGE.get() {
        unsafe { (bridge.unload)() };
    }
}
