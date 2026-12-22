// =============================================================================
// File: audio_models.rs
// The Silero VAD model of the Meeting Bot, a GitHub file fetched into the audio
// directory in the background at start-up by `bootstrap()`.
// `silero_vad_path()` reads the disk only: `None` until the bootstrap has
// brought the file.
// =============================================================================

use std::path::PathBuf;

use crate::paths::audio_models_dir;
use crate::services::model_download::download_with_progress;

const SILERO_VAD_FILENAME: &str = "silero_vad.onnx";
const SILERO_VAD_URL: &str =
    "https://github.com/snakers4/silero-vad/raw/v5.1/src/silero_vad/data/silero_vad.onnx";

/// The Silero VAD file if it is on the disk. Never downloads.
pub fn silero_vad_path() -> Option<PathBuf> {
    let path = audio_models_dir().join(SILERO_VAD_FILENAME);
    file_ok(&path).then_some(path)
}

fn file_ok(path: &PathBuf) -> bool {
    std::fs::metadata(path)
        .map(|m| m.len() >= 100 * 1024)
        .unwrap_or(false)
}

/// Fetches what is not on the disk yet. Spawned at start-up
/// (`tokio::spawn(audio_models::bootstrap())`); a second call fetches nothing.
pub async fn bootstrap() {
    let dir = audio_models_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("audio_models: create dir {}: {}", dir.display(), e);
        return;
    }

    let silero_dest = dir.join(SILERO_VAD_FILENAME);
    if let Err(e) =
        download_with_progress(SILERO_VAD_URL, &silero_dest, "silero_vad.onnx", None).await
    {
        tracing::warn!("audio_models: silero_vad download failed: {}", e);
    }

    tracing::info!("audio_models: bootstrap completed");
}
