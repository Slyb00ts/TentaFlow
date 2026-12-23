// =============================================================================
// File: tts/apple_tts.rs - speech of Apple's system voices
//
// macOS opens the Swift functions `MLXAppleTTS_*` in libMLXBridge.dylib; the iOS
// app hands its own over with `tentaflow_register_apple_tts`. An engine is bound
// to one installed voice when it loads and speaks with that voice or not at all,
// because the evidence of a request names the model, so also its voice.
// =============================================================================

#![cfg(any(target_os = "macos", target_os = "ios"))]

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use tracing::info;

use super::{SynthesizeParams, SynthesizeResult, TtsEngine, TtsModelInfo};

type ListVoicesFn = unsafe extern "C" fn() -> *mut c_char;
type SynthesizeFn = unsafe extern "C" fn(
    text: *const c_char,
    voice_id: *const c_char,
    language: *const c_char,
    rate: f32,
    out_sample_rate: *mut i32,
    out_num_samples: *mut i32,
) -> *mut f32;
type FreeBufferFn = unsafe extern "C" fn(ptr: *mut f32);

extern "C" {
    #[link_name = "free"]
    fn libc_free(ptr: *mut c_void);
}

struct Bridge {
    list_voices: ListVoicesFn,
    synthesize: SynthesizeFn,
    free_buffer: FreeBufferFn,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

#[cfg(target_os = "macos")]
fn bridge() -> Result<&'static Bridge> {
    use libloading::{Library, Symbol};

    if let Some(bridge) = BRIDGE.get() {
        return Ok(bridge);
    }
    let path = crate::macos_ffi::locate_mlx_bridge_dylib()
        .context("libMLXBridge.dylib with Apple TTS not found")?;
    crate::macos_ffi::ensure_mlx_metallib_next_to(&path);
    let library = unsafe { Library::new(&path) }
        .with_context(|| format!("cannot open {}", path.display()))?;
    // The functions below stay valid for the life of the process.
    let library: &'static Library = Box::leak(Box::new(library));
    let opened = unsafe {
        let list_voices: Symbol<ListVoicesFn> = library
            .get(b"MLXAppleTTS_listVoices\0")
            .context("libMLXBridge.dylib has no MLXAppleTTS_listVoices")?;
        let synthesize: Symbol<SynthesizeFn> = library
            .get(b"MLXAppleTTS_synthesize\0")
            .context("libMLXBridge.dylib has no MLXAppleTTS_synthesize")?;
        let free_buffer: Symbol<FreeBufferFn> = library
            .get(b"MLXAppleTTS_freeBuffer\0")
            .context("libMLXBridge.dylib has no MLXAppleTTS_freeBuffer")?;
        Bridge {
            list_voices: *list_voices,
            synthesize: *synthesize,
            free_buffer: *free_buffer,
        }
    };
    Ok(BRIDGE.get_or_init(|| opened))
}

#[cfg(target_os = "ios")]
fn bridge() -> Result<&'static Bridge> {
    BRIDGE
        .get()
        .context("the app did not call tentaflow_register_apple_tts at its start")
}

/// Takes the Swift functions of the iOS app. AppDelegate calls it once, before
/// `tentaflow_mobile_start()`.
#[cfg(target_os = "ios")]
#[no_mangle]
pub extern "C" fn tentaflow_register_apple_tts(
    list_voices: ListVoicesFn,
    synthesize: SynthesizeFn,
    free_buffer: FreeBufferFn,
) {
    let _ = BRIDGE.set(Bridge {
        list_voices,
        synthesize,
        free_buffer,
    });
    info!("[apple-tts] Swift functions registered");
}

#[derive(Debug, Clone, Deserialize)]
struct SystemVoice {
    id: String,
    language: String,
}

fn system_voices() -> Result<Vec<SystemVoice>> {
    let list = unsafe { (bridge()?.list_voices)() };
    ensure!(!list.is_null(), "the system did not list its voices");
    let json = unsafe { CStr::from_ptr(list) }.to_bytes().to_vec();
    unsafe { libc_free(list.cast()) };
    serde_json::from_slice(&json).context("unreadable list of system voices")
}

/// The voice behind a service model, as `<language>.<name>`: the preset's
/// `repo`, or the model name itself when the service was deployed without one.
fn wanted_voice(model: &str) -> &str {
    crate::services::manifest::registry()
        .by_id("apple-tts")
        .and_then(|engine| engine.model_presets.iter().find(|p| p.id == model))
        .map_or(model, |preset| preset.repo.as_str())
}

/// The best installed tier of exactly this voice. There is no second choice:
/// another voice or language is a different model.
fn installed_voice<'a>(installed: &'a [SystemVoice], wanted: &str) -> Option<&'a SystemVoice> {
    ["premium", "enhanced", "compact", "super-compact"]
        .iter()
        .find_map(|tier| {
            let id = format!("com.apple.voice.{tier}.{wanted}");
            installed.iter().find(|voice| voice.id == id)
        })
}

/// Whether the `voice` of a request leaves the choice to the service or names
/// the service's own voice. "alloy" is what OpenAI clients, and Core itself for
/// a flow without a voice, send when nobody chose one.
fn accepts(requested: Option<&str>, model: &str, wanted: &str, voice_id: &str) -> bool {
    let requested = requested.map(str::trim).unwrap_or_default();
    let name = wanted.split_once('.').map_or(wanted, |(_, name)| name);
    requested.is_empty()
        || ["alloy", name, wanted, model, voice_id]
            .iter()
            .any(|own| own.eq_ignore_ascii_case(requested))
}

/// `AppleTTSFailure.voiceUnavailable`, negated.
const VOICE_UNAVAILABLE: i32 = -2;

/// Meaning of the negated `AppleTTSFailure` from `AppleTtsEngine.swift`.
fn failure(code: i32) -> &'static str {
    match code {
        -1 => "the call had no text, voice or language",
        VOICE_UNAVAILABLE => "the system replaced or removed the voice; ask again",
        -3 => "the main thread of this process does not serve its queue, so no audio can arrive",
        -4 => "the system did not deliver the audio in time",
        -5 => "the system cancelled the speech",
        -6 => "the text gave no audible speech",
        _ => "the system gave no reason",
    }
}

pub struct AppleTtsEngine {
    model: String,
    wanted: String,
    voice: SystemVoice,
    /// The system swaps the tier of a voice by itself, also under a running
    /// service. The request that meets it fails, because its evidence already
    /// names the old tier.
    voice_gone: AtomicBool,
    info: TtsModelInfo,
}

impl AppleTtsEngine {
    /// Binds the engine to the installed voice of a service model. Asks the
    /// system for its voices, so it blocks.
    pub fn for_model(model: &str) -> Result<Self> {
        let wanted = wanted_voice(model);
        let installed = system_voices()?;
        let voice = installed_voice(&installed, wanted)
            .with_context(|| format!("voice '{wanted}' of '{model}' is not installed"))?
            .clone();
        info!("[apple-tts] '{model}' speaks with {}", voice.id);
        Ok(Self {
            info: TtsModelInfo {
                name: voice.id.clone(),
                backend: "apple-tts".to_string(),
                sample_rate: 22_050,
                speakers: 1,
            },
            model: model.to_string(),
            wanted: wanted.to_string(),
            voice,
            voice_gone: AtomicBool::new(false),
        })
    }

    pub(super) fn voice_id(&self) -> &str {
        &self.voice.id
    }
}

impl TtsEngine for AppleTtsEngine {
    fn backend_name(&self) -> &str {
        "apple-tts"
    }

    /// The voice belongs to the system: there are no files to load.
    fn load_model(&mut self, _model_dir: &Path) -> Result<TtsModelInfo> {
        Ok(self.info.clone())
    }

    /// `params.language` does not choose here: the voice has one language, and
    /// `/v1/audio/speech` fills a missing field with the account's language.
    fn synthesize(&self, params: SynthesizeParams) -> Result<SynthesizeResult> {
        let requested = params.voice.as_deref();
        if !accepts(requested, &self.model, &self.wanted, &self.voice.id) {
            bail!(
                "'{}' speaks only with the voice '{}', not with '{}'",
                self.model,
                self.wanted,
                requested.unwrap_or_default()
            );
        }
        let bridge = bridge()?;
        let text = CString::new(params.text.replace('\0', " "))?;
        let voice = CString::new(self.voice.id.as_str())?;
        let language = CString::new(self.voice.language.as_str())?;
        // Apple's scale runs from 0 to 1 and 0.5 is its normal tempo.
        let rate = (params.speed * 0.5).clamp(0.0, 1.0);
        let mut sample_rate = 0;
        let mut count = 0;
        let buffer = unsafe {
            (bridge.synthesize)(
                text.as_ptr(),
                voice.as_ptr(),
                language.as_ptr(),
                rate,
                &mut sample_rate,
                &mut count,
            )
        };
        if buffer.is_null() {
            if count == VOICE_UNAVAILABLE {
                self.voice_gone.store(true, Ordering::Relaxed);
            }
            bail!("Apple TTS: {}", failure(count));
        }
        let samples = usize::try_from(count)
            .map(|count| unsafe { std::slice::from_raw_parts(buffer, count) }.to_vec());
        unsafe { (bridge.free_buffer)(buffer) };
        let samples = samples?;
        ensure!(
            !samples.is_empty() && sample_rate > 0,
            "Apple TTS: {}",
            failure(-6)
        );
        Ok(SynthesizeResult {
            samples,
            sample_rate: sample_rate as u32,
        })
    }

    fn model_info(&self) -> Option<&TtsModelInfo> {
        Some(&self.info)
    }

    fn usable(&self) -> bool {
        !self.voice_gone.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(ids: &[&str]) -> Vec<SystemVoice> {
        ids.iter()
            .map(|id| SystemVoice {
                id: id.to_string(),
                language: String::new(),
            })
            .collect()
    }

    /// Every service spoke with the default English voice while the evidence
    /// named its own preset.
    #[test]
    fn a_model_speaks_with_its_own_voice_or_not_at_all() {
        assert_eq!(wanted_voice("zosia-pl"), "pl-PL.Zosia");
        assert_eq!(wanted_voice("daniel-en-gb"), "en-GB.Daniel");
        assert_eq!(wanted_voice("en-US.Zoe"), "en-US.Zoe");

        let voices = installed(&[
            "com.apple.voice.compact.en-US.Samantha",
            "com.apple.voice.super-compact.pl-PL.Zosia",
            "com.apple.voice.enhanced.pl-PL.Zosia",
        ]);
        let best = installed_voice(&voices, wanted_voice("zosia-pl")).unwrap();
        assert_eq!(best.id, "com.apple.voice.enhanced.pl-PL.Zosia");
        assert!(installed_voice(&voices, wanted_voice("daniel-en-gb")).is_none());
        assert!(installed_voice(&voices, "system").is_none());
    }

    #[test]
    fn a_request_cannot_ask_a_service_for_another_voice() {
        let id = "com.apple.voice.super-compact.pl-PL.Zosia";
        let asks = |voice| accepts(voice, "zosia-pl", "pl-PL.Zosia", id);
        for own in ["", "alloy", "Zosia", "zosia", "zosia-pl", "pl-PL.Zosia", id] {
            assert!(asks(Some(own)), "{own}");
        }
        assert!(asks(None));
        for other in [
            "Samantha",
            "samantha-en",
            "com.apple.voice.compact.pl-PL.Zosia",
        ] {
            assert!(!asks(Some(other)), "{other}");
        }
    }
}
