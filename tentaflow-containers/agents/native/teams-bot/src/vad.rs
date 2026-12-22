// =============================================================================
// Plik: vad.rs
// Opis: Voice Activity Detection - wrapper na tentaflow-voice::SileroVadStreaming
//       z dodatkowa logika sledzenia Speech/Transition/Silence dla pipeline STT.
//
// Bez modelu bot nie slucha: tylko model, ktorego wersje zna Core, moze oceniac
// mowe uczestnikow, wiec blad ladowania konczy bota.
//
// Silero VAD oczekuje blokow 512 probek (32ms @ 16kHz). Chunki od JS moga miec
// rozmiar 250ms (4000 probek) - dzielimy je na sub-windows i bierzemy max prob.
// =============================================================================

use anyhow::{Context, Result};
use tentaflow_voice::SileroVadStreaming;

const SILERO_WINDOW: usize = 512;

/// Wynik detekcji VAD dla jednego chunka audio
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadResult {
    /// Wykryto mowe
    Speech,
    /// Quiet audio inside a phrase can contain weak consonants.
    Pause,
    /// Cisza
    Silence,
    /// Przejscie z mowy do ciszy (koniec wypowiedzi)
    Transition,
}

enum Model {
    /// Silero VAD streaming inference (pure Rust forward pass)
    Silero(SileroVadStreaming),
    /// Speech is whatever is loud, for tests of what follows the detection.
    #[cfg(test)]
    Loudness,
}

/// Detektor VAD - Silero ONNX (pure Rust, bez ort) + logika Speech/Transition
pub struct VadDetector {
    model: Model,

    /// The model could not process a part of the last chunk.
    failed: bool,

    /// Prog prawdopodobienstwa mowy (0.0-1.0)
    speech_threshold: f32,

    /// Liczba kolejnych chunkow ciszy
    silence_chunks: u32,

    /// Prog ciszy w chunkach do Transition
    silence_chunks_threshold: u32,

    /// Czy poprzedni chunk byl mowa
    was_speech: bool,

    /// Reusable buffer dla konwersji i16 → f32 - clear() zachowuje capacity,
    /// dzieki czemu unikamy realokacji per chunk audio (~4 alloc/s na sesje).
    f32_buf: Vec<f32>,

    /// Reusable buffer dla zero-padded ogonka (ostatnie okno gdy chunk
    /// nie jest wielokrotnoscia 512 sampli).
    tail_buf: Vec<f32>,
}

/// Precomputed reciprocal - mnozenie ~3-5 cycles vs dzielenie ~10 cycles na f32.
const I16_TO_F32_SCALE: f32 = 1.0 / 32768.0;

impl VadDetector {
    /// Tworzy nowy detektor VAD z modelu `model_path` (silero_vad.onnx).
    pub fn new(
        model_path: Option<&str>,
        chunk_duration_ms: u32,
        silence_threshold_ms: u32,
    ) -> Result<Self> {
        let path = model_path.context("Brak sciezki do modelu Silero VAD")?;
        let silero = SileroVadStreaming::from_file(path)
            .map_err(|e| anyhow::anyhow!("Nie zaladowano Silero VAD: {e}"))?;
        tracing::info!(path, "Silero VAD (pure Rust) zaladowany");
        Ok(Self::with_model(
            Model::Silero(silero),
            chunk_duration_ms,
            silence_threshold_ms,
        ))
    }

    #[cfg(test)]
    pub fn by_loudness(chunk_duration_ms: u32, silence_threshold_ms: u32) -> Self {
        Self::with_model(Model::Loudness, chunk_duration_ms, silence_threshold_ms)
    }

    fn with_model(model: Model, chunk_duration_ms: u32, silence_threshold_ms: u32) -> Self {
        Self {
            model,
            failed: false,
            speech_threshold: 0.5,
            silence_chunks: 0,
            silence_chunks_threshold: silence_threshold_ms.div_ceil(chunk_duration_ms),
            was_speech: false,
            f32_buf: Vec::with_capacity(8192),
            tail_buf: vec![0.0_f32; SILERO_WINDOW],
        }
    }

    /// Przetwarza chunk audio (raw i16 mono 16kHz) i zwraca wynik VAD.
    /// Dla chunkow wiekszych niz 512 probek bierzemy MAX probability
    /// po wszystkich sub-windows (512 sampli kazdy).
    pub fn process_chunk(&mut self, samples: &[i16]) -> VadResult {
        if self.hears_speech(samples) {
            self.silence_chunks = 0;
            self.was_speech = true;
            VadResult::Speech
        } else {
            self.silence_chunks += 1;
            if self.was_speech && self.silence_chunks >= self.silence_chunks_threshold {
                self.was_speech = false;
                self.silence_chunks = 0;
                VadResult::Transition
            } else if self.was_speech {
                VadResult::Pause
            } else {
                VadResult::Silence
            }
        }
    }

    /// Whether the model failed on the last chunk, which then counted as silence.
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Resetuje stan detektora - nowy meeting/utwor
    pub fn reset(&mut self) {
        self.silence_chunks = 0;
        self.was_speech = false;
        match &mut self.model {
            Model::Silero(silero) => silero.reset(),
            #[cfg(test)]
            Model::Loudness => {}
        }
    }

    /// Uruchamia Silero VAD na chunku. Dzieli chunk na sub-windows 512 sampli
    /// (wymagany rozmiar Silero) i zwraca true jesli max prob > threshold.
    fn hears_speech(&mut self, samples: &[i16]) -> bool {
        // Split-borrow: rozdzielamy pola zeby silero (&mut) i f32_buf (&) mogly
        // wspolistniec.
        let Self {
            model,
            failed,
            f32_buf,
            tail_buf,
            speech_threshold,
            ..
        } = self;
        *failed = false;

        let silero = match model {
            Model::Silero(silero) => silero,
            #[cfg(test)]
            Model::Loudness => return samples.iter().any(|sample| sample.abs() > 100),
        };

        // Konwersja i16 → f32 [-1, 1] do reusable bufora. clear() zachowuje
        // capacity wiec po pierwszym chunku unikamy realokacji. extend(map)
        // jest wyraznie szybszy niz petla push() (auto-wektoryzacja LLVM).
        f32_buf.clear();
        f32_buf.extend(samples.iter().map(|&s| s as f32 * I16_TO_F32_SCALE));

        let mut max_prob = 0.0_f32;
        let mut any_window_processed = false;

        for window in f32_buf.chunks_exact(SILERO_WINDOW) {
            match silero.predict(window) {
                Ok(prob) => {
                    any_window_processed = true;
                    if prob > max_prob {
                        max_prob = prob;
                    }
                }
                Err(e) => {
                    tracing::warn!("Silero predict blad: {}", e);
                    *failed = true;
                    return false;
                }
            }
        }

        // Obsluga ogonka - jesli chunk nie jest wielokrotnoscia 512, dopad
        // zerami ostatnie okno (tail_buf jest pre-alokowany na SILERO_WINDOW).
        let tail_len = f32_buf.len() % SILERO_WINDOW;
        if tail_len > 0 {
            let tail_start = f32_buf.len() - tail_len;
            tail_buf[..tail_len].copy_from_slice(&f32_buf[tail_start..]);
            // Zero-pad reszty okna (poprzednia iteracja mogla zostawic stare dane).
            for slot in tail_buf[tail_len..].iter_mut() {
                *slot = 0.0;
            }
            match silero.predict(tail_buf.as_slice()) {
                Ok(prob) => {
                    any_window_processed = true;
                    if prob > max_prob {
                        max_prob = prob;
                    }
                }
                Err(e) => {
                    tracing::warn!("Silero predict blad: {}", e);
                    *failed = true;
                }
            }
        }

        any_window_processed && max_prob > *speech_threshold
    }
}
