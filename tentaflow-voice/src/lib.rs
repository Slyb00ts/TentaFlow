// =============================================================================
// Plik: lib.rs
// Opis: Pure Rust library do VAD (Silero) - bez ort/onnxruntime.
//       Ladowanie wag z plikow .onnx, forward pass recznie zaimplementowany
//       z optymalizacjami SIMD przez crate `wide`.
// =============================================================================

pub mod error;
pub mod onnx_loader;
pub mod ops;
pub mod silero_vad;

mod generated {
    include!("generated/onnx.rs");
}

pub use error::{VoiceError, VoiceResult};
pub use onnx_loader::OnnxWeights;
pub use silero_vad::{SileroVad, SileroVadStreaming};
