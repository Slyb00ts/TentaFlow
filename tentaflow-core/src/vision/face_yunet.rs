// =============================================================================
// File: vision/face_yunet.rs - YuNet face detector on ort (CUDA) for the privacy probe
// =============================================================================
//
// YuNet (OpenCV zoo, MIT, `face_detection_yunet_2023mar.onnx`) finds faces the
// person detector cannot: people cut off at the frame edge, faces behind a
// window, a face too close to the camera for a whole-body box. The privacy
// probe blurs its boxes next to the head regions derived from person boxes.
//
// Model contract: input `input [1,3,640,640]` f32 in B,G,R order with RAW
// 0..255 values, STRETCH-resized (measured better than a letterbox on the
// reference photo). Per stride s ∈ {8,16,32} over an (640/s)² grid (row-major)
// the graph emits `cls_s`/`obj_s [1,N,1]`, `bbox_s [1,N,4]` and `kps_s [1,N,10]`
// (landmarks, not read here). Decode: score = sqrt(clamp(cls)·clamp(obj)),
// `cx = (gx + b0)·s`, `w = exp(b2)·s` in input pixels; a stretch makes input
// pixels / 640 the fraction of the frame directly. NMS IoU 0.3.

#![cfg(all(feature = "inference-vision-gpu", feature = "vision-ort"))]

use anyhow::{anyhow, bail, Result};
use tracing::info;

use crate::paths;
use crate::vision::nms::nms;
use crate::vision::preprocessing::{ChannelOrder, FrameFit};
use crate::vision::FaceDetection;

/// Square input side of the exported graph.
pub const RESOLUTION: u32 = 640;

/// How a frame is fitted into the input.
pub const INPUT_FIT: FrameFit = FrameFit::Stretch;

/// Channel order of the input (OpenCV-trained).
pub const INPUT_ORDER: ChannelOrder = ChannelOrder::Bgr;

/// Mean/std pair for the fused GPU kernel (`(v/255 - mean)/std`): std = 1/255
/// yields the raw 0..255 value the model reads.
pub const INPUT_MEAN: [f32; 3] = [0.0, 0.0, 0.0];
pub const INPUT_STD: [f32; 3] = [1.0 / 255.0, 1.0 / 255.0, 1.0 / 255.0];

/// Default score floor for privacy. OpenCV's demo uses 0.9 because it wants
/// clean detections; here a missed face is a privacy leak while a false
/// positive only pixelates a patch of background, so the floor sits much lower.
/// On the reference photo the real faces score ≥ 0.9 and nothing else clears
/// 0.5.
pub const FACE_SCORE_THRESHOLD: f32 = 0.5;

/// NMS IoU threshold (the OpenCV zoo default for this model).
const NMS_IOU_THRESHOLD: f32 = 0.3;

/// Head strides; each emits its own group of four outputs.
const STRIDES: [u32; 3] = [8, 16, 32];

/// Input tensor name in the ONNX graph.
const INPUT_NAME: &str = "input";

/// Pool size: the privacy probe needs at most `min(privacy_cameras, 2)`
/// concurrent forwards and a session costs a few MB of VRAM.
const SESSIONS: usize = 2;

/// One detected face: `bbox` is `[x, y, w, h]` as fractions of the frame
/// (0..1), `score` the YuNet confidence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaceBox {
    pub bbox: [f32; 4],
    pub score: f32,
}

/// Raw outputs of one stride group, borrowed from the ort result.
pub(crate) struct StrideOutputs<'a> {
    pub stride: u32,
    pub cls: &'a [f32],
    pub obj: &'a [f32],
    pub bbox: &'a [f32],
}

/// Loaded YuNet detector: one ort session pool, `&self` detect (the pool is
/// internally concurrent), shared by every privacy camera.
pub struct YuNetDetector {
    pub(crate) version: crate::inference::artifact::Version,
    pool: crate::vision::ort_common::SessionPool,
}

impl YuNetDetector {
    /// Builds the detector from `vision_models_dir()/face_detection_yunet_2023mar.onnx`.
    pub fn load() -> Result<Self> {
        let dir = paths::vision_models_dir();
        let onnx_path = dir.join(crate::vision::camera_cv_models::YUNET_FILE);
        if !onnx_path.exists() {
            bail!("YuNet ONNX missing: {}", onnx_path.display());
        }
        crate::vision::ort_common::ensure_ort_dylib();
        let n = crate::vision::ort_common::pool_size(SESSIONS);
        let pool = crate::vision::ort_common::build_session_pool_from_file(
            &onnx_path,
            &dir.join("trt-cache-yunet"),
            // Static [1,3,640,640] graph: no dynamic-batch profile to pin.
            None,
            n,
            // FP32: small, distant faces sit near the score floor, and the
            // model is so small that FP16 buys nothing worth that risk.
            false,
            crate::vision::ort_common::EpChain::CudaOnly,
        )
        .map_err(|e| anyhow!("building YuNet ort session pool of {n} session(s): {e:#}"))?;
        info!(
            "[yunet] loaded {} (backend ort CUDA→CPU, pool={} session(s))",
            onnx_path.display(),
            pool.len()
        );
        Ok(Self {
            pool,
            version: crate::inference::artifact::Version::measure(&onnx_path)?,
        })
    }

    /// Number of pooled ort sessions.
    pub fn pool_size(&self) -> usize {
        self.pool.len()
    }

    /// Single-frame face detect on a model input that ALREADY lives in CUDA
    /// memory. `input` is a `[1, 3, 640, 640]` f32 NCHW tensor on CUDA device 0
    /// prepared per [`INPUT_FIT`] / [`INPUT_ORDER`] / [`INPUT_MEAN`] /
    /// [`INPUT_STD`] (e.g. by `preprocess_nv12_device_into`), owned and reused
    /// by the caller. Returns the faces above `score_threshold` after NMS,
    /// normalized to 0..1 of the frame.
    ///
    /// Blocks the calling thread until the forward finished; the forward runs
    /// on the pool's dedicated session thread.
    ///
    /// # Safety
    /// * `input` must point to at least `3·640·640` initialized f32 in CUDA
    ///   device-0 memory and stay allocated until this call returns.
    /// * Every write to `input` must be COMPLETE before the call (ort reads it
    ///   on the CUDA EP's own stream, which does not wait on the caller's).
    /// * On return ort no longer reads `input`.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    pub unsafe fn detect_device_input(
        &self,
        input: *const f32,
        score_threshold: f32,
    ) -> Result<Vec<FaceBox>> {
        let ptr = input as usize;
        let res = RESOLUTION as i64;
        self.pool.run(move |session| {
            use ort::memory::{AllocationDevice, AllocatorType, MemoryInfo, MemoryType};
            use ort::value::{Shape, TensorRefMut};

            let info = MemoryInfo::new(
                AllocationDevice::CUDA,
                0,
                AllocatorType::Device,
                MemoryType::Default,
            )
            .map_err(|e| anyhow!("yunet-ort gpu: MemoryInfo::new: {e}"))?;
            // SAFETY: the caller guarantees 3·640·640 initialized f32 on device 0
            // at `ptr`, alive until this blocking run returns.
            let tensor = unsafe {
                TensorRefMut::<f32>::from_raw(
                    info,
                    (ptr as *mut ()).cast(),
                    Shape::new([1, 3, res, res]),
                )
            }
            .map_err(|e| anyhow!("yunet-ort gpu: TensorRefMut::from_raw: {e}"))?;
            let outputs = session
                .run(ort::inputs! { INPUT_NAME => tensor })
                .map_err(|e| anyhow!("yunet-ort gpu: session.run: {e}"))?;
            let mut groups = Vec::with_capacity(STRIDES.len());
            for stride in STRIDES {
                let n = ((RESOLUTION / stride) * (RESOLUTION / stride)) as usize;
                groups.push(StrideOutputs {
                    stride,
                    cls: output(&outputs, &format!("cls_{stride}"), n)?,
                    obj: output(&outputs, &format!("obj_{stride}"), n)?,
                    bbox: output(&outputs, &format!("bbox_{stride}"), 4 * n)?,
                });
            }
            Ok(decode_yunet(&groups, score_threshold))
        })
    }
}

/// Borrows the f32 data of output `name`, which must hold exactly `len` values.
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn output<'a>(
    outputs: &'a ort::session::SessionOutputs<'_>,
    name: &str,
    len: usize,
) -> Result<&'a [f32]> {
    let (_, data) = outputs[name]
        .try_extract_tensor::<f32>()
        .map_err(|e| anyhow!("yunet-ort: extract {name}: {e}"))?;
    if data.len() != len {
        bail!("yunet-ort: {name} has {} values, want {len}", data.len());
    }
    Ok(data)
}

/// Decodes the per-stride YuNet outputs into NMS'd faces normalized by the
/// (stretched) input side. `pub(crate)` so unit tests drive it synthetically.
pub(crate) fn decode_yunet(groups: &[StrideOutputs<'_>], score_threshold: f32) -> Vec<FaceBox> {
    let mut candidates: Vec<FaceDetection> = Vec::new();
    for g in groups {
        let side = RESOLUTION / g.stride;
        let s = g.stride as f32;
        for (i, (&cls, &obj)) in g.cls.iter().zip(g.obj).enumerate() {
            let score = (cls.clamp(0.0, 1.0) * obj.clamp(0.0, 1.0)).sqrt();
            if score < score_threshold {
                continue;
            }
            let gx = (i as u32 % side) as f32;
            let gy = (i as u32 / side) as f32;
            let b = &g.bbox[i * 4..i * 4 + 4];
            let cx = (gx + b[0]) * s;
            let cy = (gy + b[1]) * s;
            let w = b[2].exp() * s;
            let h = b[3].exp() * s;
            candidates.push(FaceDetection {
                bbox: (cx - w * 0.5, cy - h * 0.5, cx + w * 0.5, cy + h * 0.5),
                score,
                keypoints: None,
            });
        }
    }
    let r = RESOLUTION as f32;
    nms(candidates, NMS_IOU_THRESHOLD)
        .into_iter()
        .map(|d| {
            let x1 = (d.bbox.0 / r).clamp(0.0, 1.0);
            let y1 = (d.bbox.1 / r).clamp(0.0, 1.0);
            let x2 = (d.bbox.2 / r).clamp(0.0, 1.0);
            let y2 = (d.bbox.3 / r).clamp(0.0, 1.0);
            FaceBox {
                bbox: [x1, y1, (x2 - x1).max(0.0), (y2 - y1).max(0.0)],
                score: d.score,
            }
        })
        .collect()
}
