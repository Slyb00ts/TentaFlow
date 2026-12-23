// =============================================================================
// Plik: tts/mod.rs
// Opis: Embedded TTS engines - wkompilowane bezposrednio w binarke przez
//       Cargo features. Symetria do `inference/` (LLM) i `stt/` (Whisper).
//
//       Aktualnie wspierane:
//         - `inference-sherpa` (sherpa-onnx VITS Piper)
//         - apple-tts (AVSpeechSynthesizer, ZAWSZE na macOS/iOS - bez feature flag)
//         - `inference-mlx-kokoro` (Kokoro 82M przez mlx-swift, macOS/iOS)
// =============================================================================

/// Cache regul czyszczenia TTS (emoji strip + reguly z `tts_cleaning_rules`).
/// Modul niezalezny od backendu - uzywany przez routing/tts.rs przed dispatch
/// oraz przez flow_engine adapter `tts_clean`.
pub mod clean_cache;

// Pure file I/O (Piper phoneme map -> sherpa tokens.txt) - kept outside the
// `inference-sherpa` gate so the logic and its tests build without linking
// the native sherpa-onnx library.
pub mod piper_tokens;

#[cfg(feature = "inference-sherpa")]
pub mod sherpa;

// Apple TTS jest ZAWSZE skompilowany na macOS/iOS - bez feature flag.
// AVSpeechSynthesizer to systemowy silnik, nie wymaga zewnetrznych deps,
// uzytkownik nie ma jak go wylaczyc i nie powinien.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod apple_tts;

#[cfg(feature = "inference-mlx-kokoro")]
pub mod mlx_kokoro;

#[cfg(feature = "inference-supertonic")]
pub mod supertonic;

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Informacje o zaladowanym modelu TTS.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsModelInfo {
    pub name: String,
    pub backend: String,
    pub sample_rate: u32,
    pub speakers: u32,
}

/// Wynik syntezy: surowe sample float32 + sample rate. Caller (FastAPI/
/// SSE/QUIC) konwertuje do WAV/PCM/Opus wedlug zapotrzebowania.
#[derive(Debug, Clone)]
pub struct SynthesizeResult {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// Parametry syntezy. `speaker_id` dla modeli multi-speaker (VITS Piper
/// czesto ma 1, niektore np. cmu-arctic maja kilkadziesiat). `speed` to
/// tempo (1.0 = normalne, 0.5 = 2x wolniej, 2.0 = 2x szybciej).
#[derive(Debug, Clone)]
pub struct SynthesizeParams {
    pub text: String,
    pub speaker_id: i32,
    pub speed: f32,
    /// Voice preset (np. `M1`/`F2` dla Supertonic, `af_heart` dla Kokoro).
    /// `None` => silnik bierze swoj domyslny glos. Niezalezne od `speaker_id`,
    /// ktore VITS Piper uzywa jako numeryczny indeks mowcy.
    pub voice: Option<String>,
    /// Jezyk syntezy (ISO-639-1: "pl", "en", ...). Multilingual silniki
    /// (Supertonic) owijaja tekst tagiem jezyka; jednojezyczne ignoruja.
    pub language: Option<String>,
}

impl Default for SynthesizeParams {
    fn default() -> Self {
        Self {
            text: String::new(),
            speaker_id: 0,
            speed: 1.0,
            voice: None,
            language: None,
        }
    }
}

/// Trait dla embedded TTS engines.
pub trait TtsEngine: Send + Sync {
    fn backend_name(&self) -> &str;
    fn load_model(&mut self, model_dir: &Path) -> anyhow::Result<TtsModelInfo>;
    fn synthesize(&self, params: SynthesizeParams) -> anyhow::Result<SynthesizeResult>;
    fn model_info(&self) -> Option<&TtsModelInfo>;
    /// False once the engine lost its model; the next request then loads it anew.
    fn usable(&self) -> bool {
        true
    }
}

// =============================================================================
// TtsManager - analog SttManager. Trzyma zarejestrowane engine'y po nazwie i
// pozwala routerowi syntezowac przez wybrany backend.
// =============================================================================

static SHARED_TTS: std::sync::OnceLock<Arc<RwLock<TtsManager>>> = std::sync::OnceLock::new();

pub fn shared_tts_manager() -> Arc<RwLock<TtsManager>> {
    SHARED_TTS
        .get_or_init(|| Arc::new(RwLock::new(TtsManager::new())))
        .clone()
}

/// Every loaded embedded TTS engine with the version of what it runs, by
/// `slot`. `ensure_embedded_engine_loaded` registers them.
pub struct TtsManager {
    artifacts: std::collections::HashMap<String, crate::inference::artifact::Version>,
    engines: std::collections::HashMap<String, Box<dyn TtsEngine>>,
}

/// The place of a service model. Apple speaks for several services of one node,
/// each with the voice of its own model, so every model has its own place there.
/// Another engine holds one model at a time.
fn slot(engine_id: &str, model: &str) -> String {
    match engine_id {
        "apple-tts" => format!("{engine_id}/{model}"),
        _ => engine_id.to_owned(),
    }
}

impl TtsManager {
    pub fn new() -> Self {
        Self {
            engines: std::collections::HashMap::new(),
            artifacts: std::collections::HashMap::new(),
        }
    }

    fn register(
        &mut self,
        engine_id: &str,
        model: &str,
        engine: Box<dyn TtsEngine>,
        version: crate::inference::artifact::Version,
    ) {
        let slot = slot(engine_id, model);
        self.artifacts.insert(slot.clone(), version);
        self.engines.insert(slot, engine);
    }

    /// Releases everything the engine holds. A model of another service that is
    /// still running loads again with its next request.
    pub fn unregister(&mut self, engine_id: &str) {
        let kept = |slot: &str| slot.split('/').next() != Some(engine_id);
        self.engines.retain(|slot, _| kept(slot));
        self.artifacts.retain(|slot, _| kept(slot));
    }

    fn has(&self, engine_id: &str, model: &str) -> bool {
        self.engines
            .get(&slot(engine_id, model))
            .is_some_and(|engine| engine.usable())
    }

    /// The version of what speaks for `model`, as the evidence records it.
    pub(crate) fn version(
        &self,
        engine_id: &str,
        model: &str,
    ) -> Option<crate::inference::artifact::Version> {
        self.artifacts.get(&slot(engine_id, model)).cloned()
    }

    /// Speaks with the engine loaded for `model`. Without one it is an error,
    /// so the caller can turn to another TTS service.
    pub fn synthesize(
        &self,
        engine_id: &str,
        model: &str,
        params: SynthesizeParams,
    ) -> anyhow::Result<SynthesizeResult> {
        self.engines
            .get(&slot(engine_id, model))
            .ok_or_else(|| anyhow::anyhow!("TTS engine '{engine_id}' is not loaded for '{model}'"))?
            .synthesize(params)
    }
}

impl Default for TtsManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Laduje embedded silnik TTS do `shared_tts_manager()` dla `engine_id`
/// (== manifest `engine.id`) i modelu uslugi - tej samej pary uzywa
/// `ModelRuntimeExecutor::execute_tts` w `synthesize`. Idempotentne: gdy
/// silnik juz zarejestrowany, no-op (tani read-check przed pobraniem modelu).
///
/// Wolane przy deploy (`EmbeddedDeploy::prepare_embedded_tts`) oraz leniwie
/// przez executor, gdy po restarcie procesu `TtsManager` startuje pusty mimo
/// `status=running` uslugi. `model_repo` to HF repo (sherpa/kokoro); dla
/// apple-tts to logiczny voice id (glosy systemowe, bez pobierania).
// Gdy build nie ma zadnego embedded TTS engine (brak inference-sherpa /
// inference-mlx-kokoro i nie macOS/iOS), `match` ma tylko arm `other =>
// bail!`, ktory diverguje - caly load-body jest wtedy legalnie martwy, a
// `model_repo` nieuzywany. Allow zawezony dokladnie do tego configu.
#[cfg_attr(
    not(any(
        feature = "inference-sherpa",
        feature = "inference-mlx-kokoro",
        feature = "inference-supertonic",
        target_os = "macos",
        target_os = "ios"
    )),
    allow(unreachable_code, unused_variables)
)]
pub async fn ensure_embedded_engine_loaded(
    engine_id: &str,
    model_repo: &str,
    // Nazwa modelu uslugi (id presetu). Wybiera tez voice z wielogłosowego
    // repo: sherpa (`<voice>.onnx`) oraz supertonic (preset `M1`/`F2`).
    voice_hint: Option<&str>,
    // The processor cores the service is held to. Asked only when the engine is
    // loaded here, because the caller may have to read the service row for it.
    #[cfg_attr(not(feature = "inference-sherpa"), allow(unused_variables))]
    cpu_cores: impl FnOnce() -> Option<u32>,
) -> anyhow::Result<()> {
    // A deploy without a preset names its model by the repo.
    let model = voice_hint.unwrap_or(model_repo);
    if shared_tts_manager().read().await.has(engine_id, model) {
        return Ok(());
    }

    let (engine,artifact): (Box<dyn TtsEngine>,crate::inference::artifact::Version) = match engine_id {
        #[cfg(feature = "inference-sherpa")]
        "sherpa-onnx" => {
            use anyhow::Context;
            let dir = sherpa::prepare_model(model_repo)
                .await
                .with_context(|| format!("prepare sherpa model '{model_repo}'"))?;
            let version=crate::inference::artifact::Version::load(&dir).await?;
            let mut e = sherpa::SherpaTtsEngine::new();
            // Wielogłosowe repo (np. WitoldG/polish_piper_models) - wybierz voice
            // pasujacy do presetu, inaczej `load_model` bierze pierwszy z dysku.
            e.set_voice_hint(voice_hint);
            e.set_cpu_cores(cpu_cores());
            <sherpa::SherpaTtsEngine as TtsEngine>::load_model(&mut e, &dir)
                .context("load sherpa-onnx VITS model")?;
            (Box::new(e),version)
        }
        #[cfg(feature = "inference-mlx-kokoro")]
        "kokoro" => {
            use anyhow::Context;
            let dir = mlx_kokoro::prepare_model(model_repo)
                .await
                .with_context(|| format!("prepare kokoro model '{model_repo}'"))?;
            let version=crate::inference::artifact::Version::load(&dir).await?;
            let mut e = mlx_kokoro::MlxKokoroEngine::new();
            <mlx_kokoro::MlxKokoroEngine as TtsEngine>::load_model(&mut e, &dir)
                .context("load kokoro")?;
            (Box::new(e),version)
        }
        #[cfg(feature = "inference-supertonic")]
        "supertonic" => {
            use anyhow::Context;
            let dir = supertonic::prepare_model(model_repo)
                .await
                .with_context(|| format!("prepare supertonic model '{model_repo}'"))?;
            let version=crate::inference::artifact::Version::load(&dir).await?;
            let mut e = supertonic::SupertonicTtsEngine::new();
            // Voice preset (M1/F2/...) z presetu deployu - bez podpowiedzi
            // silnik bierze pierwszy dostepny voice_style z dysku.
            e.set_voice_hint(voice_hint);
            <supertonic::SupertonicTtsEngine as TtsEngine>::load_model(&mut e, &dir)
                .context("load supertonic ONNX model")?;
            (Box::new(e),version)
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        "apple-tts" => {
            let wanted = model.to_owned();
            // The system answers from another process, so the wait has a limit.
            let engine = tokio::time::timeout(
                std::time::Duration::from_secs(20),
                tokio::task::spawn_blocking(move || apple_tts::AppleTtsEngine::for_model(&wanted)),
            )
            .await
            .map_err(|_| anyhow::anyhow!("the system did not list its voices in time"))
            .and_then(|loaded| loaded?)
            // A request only learns that the model is unavailable.
            .inspect_err(|e| tracing::warn!("[apple-tts] {e:#}"))?;
            let version =
                crate::inference::artifact::Version::of_system_voice(engine.voice_id())?;
            (Box::new(engine), version)
        }
        other => anyhow::bail!(
            "embedded TTS engine '{other}' nie jest dostępny w tym buildzie \
             (brak loadera lub wymaganego feature flag - np. inference-sherpa)"
        ),
    };

    let mgr = shared_tts_manager();
    let mut guard = mgr.write().await;
    // Double-check pod write lockiem - inny task mogl zarejestrowac w trakcie
    // pobierania/ladowania modelu.
    if !guard.has(engine_id, model) {
        guard.register(engine_id, model, engine, artifact);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::artifact::Version;

    struct Speaker(f32);

    impl TtsEngine for Speaker {
        fn backend_name(&self) -> &str {
            "speaker"
        }
        fn load_model(&mut self, _model_dir: &Path) -> anyhow::Result<TtsModelInfo> {
            unreachable!()
        }
        fn synthesize(&self, _params: SynthesizeParams) -> anyhow::Result<SynthesizeResult> {
            Ok(SynthesizeResult {
                samples: vec![self.0],
                sample_rate: 1,
            })
        }
        fn model_info(&self) -> Option<&TtsModelInfo> {
            None
        }
    }

    /// Two Apple services shared one voice and one recorded version.
    #[test]
    fn each_apple_service_keeps_its_own_voice_and_version() {
        let mut manager = TtsManager::new();
        for (engine, model, sample) in [
            ("apple-tts", "zosia-pl", 1.0),
            ("apple-tts", "samantha-en", 2.0),
            ("kokoro", "kokoro-82m", 3.0),
        ] {
            let version = Version {
                value: model.to_owned(),
                source: "revision",
            };
            manager.register(engine, model, Box::new(Speaker(sample)), version);
        }
        let speaks = |manager: &TtsManager, engine: &str, model: &str| {
            let said = manager.synthesize(engine, model, SynthesizeParams::default());
            let version = manager.version(engine, model).map(|v| v.value);
            said.ok().map(|said| said.samples[0]).zip(version)
        };
        for (model, sample) in [("zosia-pl", 1.0), ("samantha-en", 2.0)] {
            assert_eq!(
                speaks(&manager, "apple-tts", model),
                Some((sample, model.to_owned()))
            );
        }
        assert_eq!(speaks(&manager, "apple-tts", "karen-en-au"), None);

        manager.unregister("apple-tts");
        assert_eq!(speaks(&manager, "apple-tts", "zosia-pl"), None);
        assert!(speaks(&manager, "kokoro", "kokoro-82m").is_some());
    }
}
