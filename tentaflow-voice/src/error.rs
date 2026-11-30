// =============================================================================
// Plik: error.rs
// Opis: Typy bledow dla tentaflow-voice.
// =============================================================================

use thiserror::Error;

#[derive(Debug, Error)]
pub enum VoiceError {
    #[error("Błąd I/O: {0}")]
    Io(#[from] std::io::Error),

    #[error("Błąd parsowania ONNX: {0}")]
    OnnxParse(String),

    #[error("Brak tensora '{0}' w modelu")]
    MissingTensor(String),

    #[error("Niepoprawny shape tensora '{name}': oczekiwano {expected:?}, dostano {actual:?}")]
    ShapeMismatch {
        name: String,
        expected: Vec<usize>,
        actual: Vec<usize>,
    },

    #[error("Niepoprawny rozmiar wejścia: {0}")]
    InvalidInput(String),

    #[error("Nieobsługiwany typ danych: {0}")]
    UnsupportedDtype(String),
}

pub type VoiceResult<T> = Result<T, VoiceError>;

impl From<prost::DecodeError> for VoiceError {
    fn from(e: prost::DecodeError) -> Self {
        VoiceError::OnnxParse(format!("protobuf decode: {}", e))
    }
}
