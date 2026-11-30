// =============================================================================
// Plik: diarization/error.rs
// Opis: Typy bledow dla diarization module.
// =============================================================================

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DiarizationError {
    #[error("Błąd ładowania modelu: {0}")]
    ModelLoad(String),

    #[error("Błąd ekstrakcji embeddingu: {0}")]
    Extract(String),

    #[error("Niepoprawny rozmiar wejścia: {0}")]
    InvalidInput(String),
}
