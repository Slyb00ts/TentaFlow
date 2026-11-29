// =============================================================================
// File: audio_models.rs
// Audio ONNX models, fetched in the background at start-up by `bootstrap()`:
// Silero VAD (a GitHub file, in the audio directory) and the WeSpeaker
// embedding (a file of a Hugging Face repository, in the node's hub cache
// with every other engine's files). The `*_path()` functions read the disk
// only: `None` until the bootstrap has brought the file.
// =============================================================================

use std::path::PathBuf;

use crate::hub::model_store::{ModelDownloadSelection, ModelStore};
use crate::paths::audio_models_dir;
use crate::services::model_download::download_with_progress;

const SILERO_VAD_FILENAME: &str = "silero_vad.onnx";
const SILERO_VAD_URL: &str =
    "https://github.com/snakers4/silero-vad/raw/v5.1/src/silero_vad/data/silero_vad.onnx";

const WESPEAKER_REPOSITORY: &str = "Wespeaker/wespeaker-ecapa-tdnn512-LM";
const WESPEAKER_FILE: &str = "voxceleb_ECAPA512_LM.onnx";

/// The Silero VAD file if it is on the disk. Never downloads.
pub fn silero_vad_path() -> Option<PathBuf> {
    let path = audio_models_dir().join(SILERO_VAD_FILENAME);
    file_ok(&path).then_some(path)
}

/// The WeSpeaker embedding if the hub cache holds it. Never downloads.
pub fn diarization_embedding_path() -> Option<PathBuf> {
    ModelStore::shared()
        .held_file(WESPEAKER_REPOSITORY, WESPEAKER_FILE)
        .filter(file_ok)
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

    if diarization_embedding_path().is_none() {
        let named = ModelDownloadSelection::Files(vec![WESPEAKER_FILE.to_string()]);
        if let Err(e) = ModelStore::shared()
            .fetch_to_log(WESPEAKER_REPOSITORY, None, named, None, "audio")
            .await
        {
            tracing::warn!("audio_models: wespeaker download failed: {}", e);
        }
    }

    tracing::info!("audio_models: bootstrap completed");
}
