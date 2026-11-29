// =============================================================================
// File: vision_models.rs
// Vision ONNX models (YOLO face, SCRFD, HSEmotion, YOLOv8n-pose, MoveNet
// lightning). A model that is a file of a Hugging Face repository lies in the
// node's hub cache with every other engine's files; the two that come from
// GitHub lie in the vision directory. `ensure_for_kind` fetches at deploy
// time with progress to the `LogSink`; the `*_path()` functions read the disk
// only and answer `None` until the file is there.
// =============================================================================

use std::path::PathBuf;

use crate::hub::model_store::{ModelDownloadSelection, ModelStore};
use crate::paths::vision_models_dir;
use crate::services::deploy::LogSink;
use crate::services::model_download::{download_with_progress, ProgressFn};
use crate::vision::VisionEngineKind;

/// The file is there and is no HTTP error page (at least 100 KB).
fn file_ok(path: &PathBuf) -> bool {
    std::fs::metadata(path)
        .map(|m| m.len() >= 100 * 1024)
        .unwrap_or(false)
}

/// **The engines whose model is a file of a hub repository**: the repository
/// and the file's path in it.
pub(crate) fn hub_file(kind: VisionEngineKind) -> Option<(&'static str, &'static str)> {
    match kind {
        VisionEngineKind::Yolov8Face => Some(("AdamCodd/YOLOv11n-face-detection", "model.onnx")),
        VisionEngineKind::Yolov8nPose => Some(("Xenova/yolov8n-pose", "onnx/model.onnx")),
        VisionEngineKind::MovenetLightning => {
            Some(("Xenova/movenet-singlepose-lightning", "onnx/model.onnx"))
        }
        VisionEngineKind::Scrfd | VisionEngineKind::Hsemotion => None,
    }
}

/// The engine's file where the hub cache holds it.
fn held(kind: VisionEngineKind) -> Option<PathBuf> {
    let (repository, path) = hub_file(kind)?;
    ModelStore::shared()
        .held_file(repository, path)
        .filter(file_ok)
}

pub fn yolov8_face_path() -> Option<PathBuf> {
    held(VisionEngineKind::Yolov8Face)
}

pub fn scrfd_path() -> Option<PathBuf> {
    let p = vision_models_dir().join("scrfd.onnx");
    file_ok(&p).then_some(p)
}

pub fn hsemotion_path() -> Option<PathBuf> {
    let p = vision_models_dir().join("hsemotion.onnx");
    file_ok(&p).then_some(p)
}

pub fn yolov8n_pose_path() -> Option<PathBuf> {
    held(VisionEngineKind::Yolov8nPose)
}

pub fn movenet_lightning_path() -> Option<PathBuf> {
    held(VisionEngineKind::MovenetLightning)
}

/// HSEmotion's file name and URL: the one engine fetched as a plain file.
const HSEMOTION: (&str, &str) = (
    "hsemotion.onnx",
    "https://github.com/HSE-asavchenko/face-emotion-recognition/raw/main/models/affectnet_emotions/onnx/enet_b0_8_best_afew.onnx",
);

/// Buduje progress callback emitujący do `LogSink::progress` w fazie
/// `downloading-vision`. `LogSink: Clone` — closure capture przez move.
fn progress_for_sink(sink: LogSink, label: String) -> ProgressFn {
    Box::new(move |downloaded: u64, total: u64, _label: &str| {
        let pct: u8 = if total > 0 {
            (((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0)) as u8
        } else {
            0
        };
        let line = if total > 0 {
            format!(
                "{}: {}/{} KB ({}%)",
                label,
                downloaded / 1024,
                total / 1024,
                pct
            )
        } else {
            format!("{}: {} KB", label, downloaded / 1024)
        };
        sink.progress("downloading-vision", pct, &line);
    })
}

/// Brings the engine's model to the node: a hub repository's file into the
/// hub cache, SCRFD and HSEmotion into the vision directory. Nothing is
/// fetched twice. Progress goes to `log_sink`; the answer is the file, or
/// `None` where the download failed.
pub async fn ensure_for_kind(
    kind: VisionEngineKind,
    log_sink: Option<&LogSink>,
) -> Option<PathBuf> {
    if let Some((repository, path)) = hub_file(kind) {
        if let Some(held) = held(kind) {
            return Some(held);
        }
        let named = ModelDownloadSelection::Files(vec![path.to_string()]);
        return match ModelStore::shared()
            .fetch_to_log(repository, None, named, log_sink, "vision")
            .await
        {
            Ok(snapshot) => Some(snapshot.join(path)),
            Err(e) => {
                if let Some(s) = log_sink {
                    s.info(&format!("vision: {repository} download failed: {e}"));
                }
                None
            }
        };
    }

    if let Err(e) = std::fs::create_dir_all(vision_models_dir()) {
        if let Some(s) = log_sink {
            s.info(&format!(
                "vision: cannot create {}: {}",
                vision_models_dir().display(),
                e
            ));
        }
        return None;
    }

    if matches!(kind, VisionEngineKind::Scrfd) {
        return ensure_scrfd_async(log_sink).await;
    }

    let (filename, url) = HSEMOTION;
    let dest = vision_models_dir().join(filename);
    if file_ok(&dest) {
        return Some(dest);
    }

    if let Some(s) = log_sink {
        s.phase("downloading-vision", &format!("Downloading {}", filename));
    }

    let progress: Option<ProgressFn> = log_sink
        .cloned()
        .map(|sink| progress_for_sink(sink, filename.to_string()));

    match download_with_progress(url, &dest, filename, progress).await {
        Ok(_) => {
            if let Some(s) = log_sink {
                s.info(&format!("vision: {} downloaded", filename));
            }
            Some(dest)
        }
        Err(e) => {
            if let Some(s) = log_sink {
                s.info(&format!("vision: {} download failed: {}", filename, e));
            }
            None
        }
    }
}

/// SCRFD siedzi w `buffalo_s.zip` z InsightFace. Pobieramy zip z progress,
/// wyciągamy `det_*.onnx` jako `scrfd.onnx`, kasujemy zip.
async fn ensure_scrfd_async(log_sink: Option<&LogSink>) -> Option<PathBuf> {
    let dir = vision_models_dir();
    let target = dir.join("scrfd.onnx");
    if file_ok(&target) {
        return Some(target);
    }

    let zip_path = dir.join("buffalo_s.zip");
    let needs_download = !zip_path.exists();
    if needs_download {
        let zip_url =
            "https://github.com/deepinsight/insightface/releases/download/v0.7/buffalo_s.zip";
        if let Some(s) = log_sink {
            s.phase("downloading-vision", "Pobieram buffalo_s.zip (SCRFD)");
        }
        let progress: Option<ProgressFn> = log_sink
            .cloned()
            .map(|sink| progress_for_sink(sink, "buffalo_s.zip".to_string()));

        if let Err(e) = download_with_progress(zip_url, &zip_path, "buffalo_s.zip", progress).await
        {
            if let Some(s) = log_sink {
                s.info(&format!("scrfd: download buffalo_s.zip failed: {}", e));
            }
            return None;
        }
    }

    // Ekstrakcja synchroniczna — zip jest mały (≈30 MB) i szybko się rozpakuje.
    let zip_bytes = std::fs::read(&zip_path).ok()?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).ok()?;
    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let name = entry.name().to_string();
        if name.ends_with(".onnx") && name.contains("det_") {
            let mut out = std::fs::File::create(&target).ok()?;
            if std::io::copy(&mut entry, &mut out).is_err() {
                let _ = std::fs::remove_file(&target);
                return None;
            }
            let _ = std::fs::remove_file(&zip_path);
            if let Some(s) = log_sink {
                s.info(&format!("scrfd: wyekstrahowany do {}", target.display()));
            }
            return Some(target);
        }
    }
    if let Some(s) = log_sink {
        s.info("scrfd: brak det_*.onnx w buffalo_s.zip");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A vision model of a hub repository is read from the node's hub
    /// cache**: nothing until the snapshot `refs/main` names holds the file,
    /// and a stub of an error page is no model.
    #[test]
    fn a_hub_model_is_found_in_the_hub_cache() {
        let root = crate::paths::TestModelsRoot::new();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let cases: [(VisionEngineKind, fn() -> Option<PathBuf>); 3] = [
            (VisionEngineKind::Yolov8Face, yolov8_face_path),
            (VisionEngineKind::Yolov8nPose, yolov8n_pose_path),
            (VisionEngineKind::MovenetLightning, movenet_lightning_path),
        ];
        for (kind, path_of) in cases {
            let (repository, path) = hub_file(kind).unwrap();
            assert_eq!(path_of(), None);
            let repo_dir = root
                .dir
                .path()
                .join(format!("models--{}", repository.replace('/', "--")));
            let file = repo_dir.join("snapshots").join(commit).join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::create_dir_all(repo_dir.join("refs")).unwrap();
            std::fs::write(repo_dir.join("refs/main"), commit).unwrap();
            std::fs::write(&file, b"an error page").unwrap();
            assert_eq!(path_of(), None, "a stub is no model");
            std::fs::write(&file, vec![0u8; 100 * 1024]).unwrap();
            assert_eq!(path_of(), Some(file));
        }
        assert_eq!(hub_file(VisionEngineKind::Scrfd), None);
        assert_eq!(hub_file(VisionEngineKind::Hsemotion), None);
    }
}
