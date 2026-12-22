// =============================================================================
// File: services/camera_ingest/mod.rs - camera ingest public surface
// =============================================================================
//
// F1a M1.W6 camera ingest layer. Only the `fake_file` vendor (mp4 replay
// via GStreamer) is supported in this chunk. Host-functions ABI, DB sync,
// and streaming bus arrive in later chunks.

pub mod credentials;
pub mod decoder_detect;
pub mod error;
pub mod fakefile;
/// Zero-copy NVDEC CUDA-buffer map (Stage 4) - device NV12 detect without a
/// GPU→CPU→GPU round-trip. Only meaningful with the GPU inference features (they
/// link cudart and provide the device-tensor detect path).
#[cfg(all(
    any(target_os = "linux", target_os = "windows"),
    feature = "inference-vision-gpu",
    feature = "vision-ort",
    feature = "vision-cuda-preprocess"
))]
pub mod gst_cuda_ffi;
pub mod local;
pub mod metadata_bus;
pub mod metadata_supervisor;
pub mod mjpeg;
/// Lighting-robust directional motion estimator (ZNCC block flow) - the event
/// recorder's trigger, since the vehicle detector misses tankers that fill frame.
pub mod motion;
pub mod onvif_discovery;
pub mod onvif_events;
pub mod onvif_media;
pub mod onvif_metadata_parser;
/// GPU privacy probe (person detection + irreversible head anonymization) on
/// the NVDEC side of the CUDA tee; same gate as the zero-copy path it builds on.
#[cfg(all(
    any(target_os = "linux", target_os = "windows"),
    feature = "inference-vision-gpu",
    feature = "vision-ort",
    feature = "vision-cuda-preprocess"
))]
pub mod privacy;
pub mod privacy_options;
pub mod rtsp;
pub mod session;
pub mod stage_metrics;
pub mod stream_publisher;
pub mod supervisor;
pub mod webrtc_source;

#[cfg(feature = "inference-vision-gpu")]
pub mod vision_analysis;

#[cfg(feature = "inference-vision-gpu")]
pub mod tracker;

pub mod depth_mapping;

pub(crate) mod evidence;
pub mod gesture;

pub mod cv_pipeline;

pub use credentials::{credentials_cipher, CredentialsCipher, CredentialsError};
pub use decoder_detect::{detect_hw_decoder, detect_profile, HardwareProfile, HwDecoder};
pub use error::{CameraIngestError, Result};
pub use local::{list_local_devices, LocalCameraDevice};
pub use session::{
    spawn_session, CameraConfig, CameraHandle, CameraHealth, CameraStatus, PixelFormat,
    SessionCommand, SnapshotData,
};
pub use supervisor::{
    start_supervisor, CameraIngestSupervisor, MAX_CAMERAS_GLOBAL, MAX_CAMERAS_PER_ADDON,
};

#[cfg(test)]
mod integration_tests {
    use super::*;

    fn sample_path() -> Option<std::path::PathBuf> {
        // Resolve relative to the crate root: `cargo test` sets CWD to the
        // crate's manifest directory.
        let p = std::path::PathBuf::from("assets/test/sample_traffic.mp4");
        if p.exists() {
            Some(p)
        } else {
            None
        }
    }

    #[tokio::test]
    async fn test_duplicate_add_cleans_up() {
        // After a duplicate add the registry must contain exactly one entry
        // and the second (orphaned) session must have been stopped - we
        // exercise the supervisor::add_camera cleanup path.
        let sup = start_supervisor().await.expect("supervisor");
        let url = match sample_path() {
            Some(p) => p.to_string_lossy().into_owned(),
            None => {
                eprintln!("skipping - sample mp4 missing");
                return;
            }
        };
        let cfg = CameraConfig {
            camera_id: "race".into(),
            vendor: "fake_file".into(),
            url,
            target_fps: 30,
            resolution: None,
            owner_addon_id: None,
            credentials_encrypted: None,
            decoder_override: None,
            privacy: crate::services::camera_ingest::privacy_options::PrivacyOptions::OFF,
        };
        sup.add_camera(cfg.clone()).await.expect("first add");
        let err = sup.add_camera(cfg).await.unwrap_err();
        assert!(matches!(err, CameraIngestError::AlreadyExists(_)));
        let listed = sup.list_handles().await;
        assert_eq!(listed.len(), 1, "exactly one entry must remain in registry");
        sup.shutdown().await.ok();
    }
}
