// =============================================================================
// File: vision/detector_coco.rs - YOLOX-tiny COCO detector: vehicles + persons (ort+CUDA)
// =============================================================================
//
// One YOLOX-tiny COCO graph and ONE ort session pool serve two consumers:
//   * vehicles - a SECOND, parallel detector next to RF-DETR (ADR/plate/sticker)
//     on the SAME frame, so each placard / plate / sticker can be associated to
//     the vehicle it sits on (the per-truck separation). Its own pool (independent
//     CUDA streams) makes a `tokio::join!` of both forwards cost ~max(DETR, YOLOX);
//   * persons - the camera privacy probe (`detect_device_input`), fed a
//     preprocessed tensor that already lives in CUDA memory.
//
// Model: the official Megvii YOLOX-tiny release (Apache-2.0), file
// `yolox_tiny.onnx`. Input `images [1,3,416,416]` f32 in B,G,R order with RAW
// 0..255 values (no /255, no mean/std), letterboxed: aspect-preserving resize
// into the TOP-LEFT corner, pad value 114. Output `output [1,3549,85]`, per
// anchor `[dx, dy, dw, dh, obj, 80 class scores]` NOT decoded into boxes: the
// anchors are the grids of strides 8/16/32 (52² + 26² + 13², row-major gy then
// gx) and `cx = (dx + gx)·stride`, `w = exp(dw)·stride` in input pixels. `obj`
// and the class scores are already sigmoided; confidence = obj · class. The
// graph has a static batch of 1, so every batch entry point runs one forward
// per frame on the same pool session.
//
// The decode keeps a caller-chosen class set (`VEHICLE_CLASSES` = {2 car,
// 5 bus, 7 truck} → "vehicle", `PERSON_CLASSES` = {0} → "person"), runs NMS per
// output label and maps the box back to 0..1 of the frame by dividing by the
// letterbox content size - the exact `Detection` shape the rest of the
// pipeline consumes.

#![cfg(all(feature = "inference-vision-gpu", feature = "vision-ort"))]

use anyhow::{anyhow, bail, Result};
use tracing::info;

use crate::paths;
use crate::services::detection_bus::Detection;
use crate::vision::nms::nms;
use crate::vision::preprocessing::{letterbox_content, ChannelOrder, FrameFit};
use crate::vision::FaceDetection;

/// Square input side the exported YOLOX-tiny graph expects.
pub const RESOLUTION: u32 = 416;

/// How a frame is fitted into the input (the training-time preprocessing).
pub const INPUT_FIT: FrameFit = FrameFit::Letterbox { pad: 114 };

/// Channel order of the input (OpenCV-trained).
pub const INPUT_ORDER: ChannelOrder = ChannelOrder::Bgr;

/// Mean/std pair for the fused GPU kernel, which computes `(v/255 - mean)/std`:
/// std = 1/255 turns that back into the raw 0..255 value the model reads.
pub const INPUT_MEAN: [f32; 3] = [0.0, 0.0, 0.0];
pub const INPUT_STD: [f32; 3] = [1.0 / 255.0, 1.0 / 255.0, 1.0 / 255.0];

/// Input tensor name in the YOLOX ONNX graph.
const INPUT_NAME: &str = "images";

/// Output tensor name in the YOLOX ONNX graph.
const OUTPUT_NAME: &str = "output";

/// Detection-head strides; the anchor list is their grids concatenated.
const STRIDES: [u32; 3] = [8, 16, 32];

/// Number of COCO classes in the head.
const NUM_CLASSES: usize = 80;

/// Values per anchor: 4 box offsets + objectness + 80 class scores.
const ATTRS: usize = 5 + NUM_CLASSES;

/// Anchors for a 416 input: 52² + 26² + 13².
const ANCHORS: usize = 3549;

/// Confidence floor (obj · class) for a kept vehicle box. Vehicles are large,
/// high-contrast objects; 0.35 keeps distant trucks while dropping noise.
pub const VEHICLE_SCORE_THRESHOLD: f32 = 0.35;

/// Confidence floor for a kept person box. Lower than the vehicle floor on
/// purpose: the privacy probe blurs heads from these boxes, so a missed person
/// leaks a face while a false positive only blurs a patch of background. On the
/// reference photo a half-visible person at the frame edge scores 0.42 and
/// background clutter stays under 0.2, so 0.3 keeps the former with margin.
pub const PERSON_SCORE_THRESHOLD: f32 = 0.3;

/// NMS IoU threshold for overlapping boxes of one output label.
const NMS_IOU_THRESHOLD: f32 = 0.45;

/// The one class name every kept vehicle box carries.
pub const VEHICLE_CLASS: &str = "vehicle";

/// The class name every kept person box carries.
pub const PERSON_CLASS: &str = "person";

/// COCO class ids we treat as a vehicle: 2 = car, 5 = bus, 7 = truck. All map to
/// a single `klasa = "vehicle"` - the association layer only needs the box.
pub const VEHICLE_CLASSES: &[(usize, &str)] =
    &[(2, VEHICLE_CLASS), (5, VEHICLE_CLASS), (7, VEHICLE_CLASS)];

/// COCO class 0 = person.
pub const PERSON_CLASSES: &[(usize, &str)] = &[(0, PERSON_CLASS)];

/// Small session pool - the model is tiny (~20 MB per session), so 2 sessions
/// give parallel forwards at negligible VRAM. The privacy probe shares this
/// pool and needs `min(privacy_cameras, 2)` concurrent forwards, which the
/// default already covers. Configurable via `[vision] vehicle_sessions`.
const DEFAULT_SESSIONS: usize = 2;

thread_local! {
    /// Reusable host input buffer for `detect_batch`: grows to the largest
    /// batch this thread has seen and stays resident so the per-batch alloc +
    /// page-fault churn is paid once. Passed to ort as a BORROWED tensor (raw
    /// pointer, blocking run).
    static HOST_INPUT_SCRATCH: std::cell::RefCell<Vec<f32>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Loaded YOLOX COCO detector: one ort session pool shared by the vehicle and
/// person consumers. `detect*` take `&self` (the pool is internally concurrent),
/// so the launcher can drive it in parallel with RF-DETR and the privacy probe
/// can run on the same pool from its own thread.
pub struct CocoDetector {
    pub(crate) version: crate::inference::artifact::Version,
    pool: crate::vision::ort_common::SessionPool,
}

impl CocoDetector {
    /// Builds the detector from `vision_models_dir()/yolox_tiny.onnx`.
    pub fn load() -> Result<Self> {
        let dir = paths::vision_models_dir();
        let onnx_path = dir.join(crate::vision::camera_cv_models::YOLOX_TINY_FILE);
        if !onnx_path.exists() {
            bail!("YOLOX ONNX missing: {}", onnx_path.display());
        }
        crate::vision::ort_common::ensure_ort_dylib();
        let n = crate::vision::ort_common::pool_size(configured_sessions());
        let pool = crate::vision::ort_common::build_session_pool_from_file(
            &onnx_path,
            &dir.join("trt-cache-yolox"),
            // Static [1,3,416,416] graph: no dynamic-batch profile to pin.
            None,
            n,
            // FP16 ok - vehicle and person boxes are coarse and robust to it
            // (head regions for the privacy blur carry a generous margin).
            true,
            crate::vision::ort_common::EpChain::CudaOnly,
        )
        .map_err(|e| anyhow!("building YOLOX ort session pool of {n} session(s): {e:#}"))?;
        info!(
            "[coco] loaded {} (backend ort CUDA→CPU, pool={} session(s))",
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

    /// Runs N RGB24 frames through host-tensor forwards (one per frame, the
    /// graph has a static batch of 1) and returns their boxes of `classes` scoring
    /// at least `score_threshold`. The host preprocess is the YOLOX one: letterbox
    /// into 416, BGR, raw 0..255, NCHW. Output order == input order, length ==
    /// `frames.len()`.
    pub fn detect_batch(
        &self,
        frames: &[(&[u8], u32, u32)],
        classes: &[(usize, &str)],
        score_threshold: f32,
    ) -> Result<Vec<Vec<Detection>>> {
        if frames.is_empty() {
            return Ok(Vec::new());
        }
        let n = frames.len();
        HOST_INPUT_SCRATCH.with(|cell| {
            let mut data = cell.borrow_mut();
            let need = n * frame_elements();
            if data.len() < need {
                data.resize(need, 0.0);
            }
            let mut contents = Vec::with_capacity(n);
            for (bi, &(rgb, w, h)) in frames.iter().enumerate() {
                contents.push(fill_frame_yolox(&mut data[..need], bi, rgb, w, h)?);
            }
            let outputs = self.forward(data.as_mut_ptr() as usize, InputMemory::Host, n)?;
            Ok(decode_all(&outputs, &contents, classes, score_threshold))
        })
    }

    /// GPU-resident detect from a batch of NV12 frames: the fused kernel
    /// letterboxes each frame into 416 as B,G,R raw 0..255 in a device buffer
    /// and ort reads it in place (zero host↔device copy of the model input).
    /// Returns the vehicle boxes per frame.
    #[cfg(all(
        any(target_os = "linux", target_os = "windows"),
        feature = "vision-cuda-preprocess"
    ))]
    pub fn detect_batch_gpu(
        &self,
        frames: &[crate::vision::gpu_preprocess::Nv12Frame<'_>],
        color: crate::vision::gpu_preprocess::ColorCoeffs,
    ) -> Result<Vec<Vec<Detection>>> {
        if frames.is_empty() {
            return Ok(Vec::new());
        }
        let n = frames.len();
        let batch = crate::vision::gpu_preprocess::preprocess_nv12_batch_gpu(
            frames,
            RESOLUTION as usize,
            INPUT_MEAN,
            INPUT_STD,
            INPUT_FIT,
            INPUT_ORDER,
            color,
        )?;
        let contents: Vec<(u32, u32)> = frames
            .iter()
            .map(|f| letterbox_content(f.w, f.h, RESOLUTION))
            .collect();
        // `batch` borrows this thread's preprocess scratch; the blocking forward
        // below finishes before any other preprocess can run on this thread.
        let outputs = self.forward(batch.device_ptr() as usize, InputMemory::Cuda, n);
        drop(batch);
        Ok(decode_all(
            &outputs?,
            &contents,
            VEHICLE_CLASSES,
            VEHICLE_SCORE_THRESHOLD,
        ))
    }

    /// Single-frame detect on a model input that ALREADY lives in CUDA memory -
    /// the privacy probe's entry point. `input` is a `[1, 3, 416, 416]` f32 NCHW
    /// tensor on CUDA device 0 prepared per [`INPUT_FIT`] / [`INPUT_ORDER`] /
    /// [`INPUT_MEAN`] / [`INPUT_STD`] (e.g. by `preprocess_nv12_device_into`),
    /// owned and reused by the caller. `content` is the `(dw, dh)` size the frame
    /// was resized to inside the input - the value that preprocess returns - and
    /// maps boxes back to the frame. Returns the boxes of `keep` (COCO id →
    /// label) above `score_threshold`, NMS'd per label, normalized to 0..1.
    ///
    /// Blocks the calling thread until the forward finished and its outputs are
    /// on the host; the forward itself runs on the pool's dedicated session
    /// thread (see [`crate::vision::ort_common::SessionPool::run`]).
    ///
    /// # Safety
    /// * `input` must point to at least `3·416·416` initialized f32 in CUDA
    ///   device-0 memory and stay allocated until this call returns.
    /// * Every write to `input` must be COMPLETE before the call: ort reads it on
    ///   the CUDA EP's own stream, which does not wait on the caller's stream, so
    ///   the caller synchronizes its stream (or an event recorded after the
    ///   preprocess) first.
    /// * On return ort no longer reads `input` (the outputs were copied to the
    ///   host on the same EP stream), so the caller may overwrite it immediately.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    pub unsafe fn detect_device_input(
        &self,
        input: *const f32,
        content: (u32, u32),
        keep: &[(usize, &str)],
        score_threshold: f32,
    ) -> Result<Vec<Detection>> {
        let outputs = self.forward(input as usize, InputMemory::Cuda, 1)?;
        Ok(decode_yolox(&outputs[0], content, keep, score_threshold))
    }

    /// Runs `n` consecutive `[1,3,416,416]` f32 inputs starting at `base_ptr`
    /// (in `memory`) through one pool session and returns each raw `[3549, 85]`
    /// output. The caller keeps the buffer alive and fully written for the
    /// whole blocking call.
    fn forward(&self, base_ptr: usize, memory: InputMemory, n: usize) -> Result<Vec<Vec<f32>>> {
        let res = RESOLUTION as i64;
        let frame_bytes = frame_elements() * std::mem::size_of::<f32>();
        self.pool.run(move |session| {
            // Built on the session thread: `MemoryInfo` is not `Send`.
            let info = memory.info()?;
            let mut outputs = Vec::with_capacity(n);
            for i in 0..n {
                let ptr = base_ptr + i * frame_bytes;
                // SAFETY: the caller guarantees `n` initialized frames of
                // 3·416·416 f32 at `base_ptr` in `memory`, alive
                // until this blocking run returns.
                let value = unsafe {
                    ort::value::TensorRefMut::<f32>::from_raw(
                        info.clone(),
                        (ptr as *mut ()).cast(),
                        ort::value::Shape::new([1, 3, res, res]),
                    )
                }
                .map_err(|e| anyhow!("yolox-ort: TensorRefMut::from_raw: {e}"))?;
                let result = session
                    .run(ort::inputs! { INPUT_NAME => value })
                    .map_err(|e| anyhow!("yolox-ort: session.run: {e}"))?;
                let (shape, out) = result[OUTPUT_NAME]
                    .try_extract_tensor::<f32>()
                    .map_err(|e| anyhow!("yolox-ort: extract {OUTPUT_NAME}: {e}"))?;
                validate_output_shape(shape, out.len())?;
                outputs.push(out[..ANCHORS * ATTRS].to_vec());
            }
            Ok(outputs)
        })
    }
}

/// f32 elements of one `[3, 416, 416]` input frame.
fn frame_elements() -> usize {
    3 * (RESOLUTION as usize) * (RESOLUTION as usize)
}

/// Where a forward's input tensor lives.
#[derive(Clone, Copy)]
enum InputMemory {
    Host,
    /// CUDA device 0 (the device nvcodec, the preprocess kernels and ort bind).
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    Cuda,
}

impl InputMemory {
    fn info(self) -> Result<ort::memory::MemoryInfo> {
        match self {
            InputMemory::Host => Ok(ort::memory::MemoryInfo::default()),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            InputMemory::Cuda => {
                use ort::memory::{AllocationDevice, AllocatorType, MemoryInfo, MemoryType};
                MemoryInfo::new(
                    AllocationDevice::CUDA,
                    0,
                    AllocatorType::Device,
                    MemoryType::Default,
                )
                .map_err(|e| anyhow!("yolox-ort gpu: MemoryInfo::new: {e}"))
            }
        }
    }
}

/// Resolves the pool size from `[vision] vehicle_sessions` (defaults to
/// [`DEFAULT_SESSIONS`] when unset/zero).
fn configured_sessions() -> usize {
    let cfg = crate::vision::settings::get().vehicle_sessions;
    if cfg == 0 {
        DEFAULT_SESSIONS
    } else {
        cfg
    }
}

/// Requires the official export layout `[1, 3549, 85]`. `shape` derefs to
/// `[i64]` (ort `Shape`).
fn validate_output_shape(shape: &[i64], data_len: usize) -> Result<()> {
    if shape != [1, ANCHORS as i64, ATTRS as i64] {
        bail!("yolox-ort: unexpected output shape {shape:?}, want [1, {ANCHORS}, {ATTRS}]");
    }
    if data_len < ANCHORS * ATTRS {
        bail!("yolox-ort: output buffer too short: {data_len}");
    }
    Ok(())
}

/// Decodes one raw output per frame with that frame's letterbox content size.
fn decode_all(
    outputs: &[Vec<f32>],
    contents: &[(u32, u32)],
    keep: &[(usize, &str)],
    score_threshold: f32,
) -> Vec<Vec<Detection>> {
    outputs
        .iter()
        .zip(contents)
        .map(|(out, &content)| decode_yolox(out, content, keep, score_threshold))
        .collect()
}

/// Decodes one frame's raw `[3549, 85]` YOLOX output (anchor-major). For each
/// anchor the confidence is `obj · best class`; the anchor counts only if that
/// WINNING class is in `keep` (taking the max over the kept classes alone would
/// let a person anchor with a weak truck score sneak in as a vehicle). Boxes
/// are decoded on the stride grids, NMS'd per output label and normalized by
/// the letterbox content `(dw, dh)` - the part of the input the frame covers.
/// `pub(crate)` so the unit tests can drive it with a synthetic tensor.
pub(crate) fn decode_yolox(
    out: &[f32],
    content: (u32, u32),
    keep: &[(usize, &str)],
    score_threshold: f32,
) -> Vec<Detection> {
    // Output labels in first-seen order: several COCO ids may share one label
    // (car/bus/truck → "vehicle") and are suppressed against each other.
    let mut labels: Vec<&str> = Vec::with_capacity(keep.len());
    for &(_, label) in keep {
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    let mut candidates: Vec<Vec<FaceDetection>> = vec![Vec::with_capacity(16); labels.len()];
    let mut anchor = 0usize;
    for stride in STRIDES {
        let side = RESOLUTION / stride;
        let s = stride as f32;
        for gy in 0..side {
            for gx in 0..side {
                let a = &out[anchor * ATTRS..(anchor + 1) * ATTRS];
                anchor += 1;
                let obj = a[4];
                // Class scores are ≤ 1, so an objectness under the floor can
                // never produce a kept box - skips ~all anchors of a frame.
                if obj < score_threshold {
                    continue;
                }
                let mut cls = usize::MAX;
                let mut cls_score = 0.0f32;
                for (c, &v) in a[5..].iter().enumerate() {
                    if v > cls_score {
                        cls = c;
                        cls_score = v;
                    }
                }
                let score = obj * cls_score;
                if score < score_threshold {
                    continue;
                }
                let Some(&(_, label)) = keep.iter().find(|(id, _)| *id == cls) else {
                    continue;
                };
                let group = labels
                    .iter()
                    .position(|l| *l == label)
                    .expect("every kept label was registered above");
                let cx = (a[0] + gx as f32) * s;
                let cy = (a[1] + gy as f32) * s;
                let w = a[2].exp() * s;
                let h = a[3].exp() * s;
                candidates[group].push(FaceDetection {
                    bbox: (cx - w * 0.5, cy - h * 0.5, cx + w * 0.5, cy + h * 0.5),
                    score,
                    keypoints: None,
                });
            }
        }
    }
    let (cw, ch) = (content.0.max(1) as f32, content.1.max(1) as f32);
    let mut dets = Vec::new();
    // NMS runs per label: a person standing in front of a car must not be
    // suppressed by the car box (and vice versa).
    for (label, group) in labels.into_iter().zip(candidates) {
        for d in nms(group, NMS_IOU_THRESHOLD) {
            // Input px → fraction of the frame, clamped (the pad is off-frame).
            let x1 = (d.bbox.0 / cw).clamp(0.0, 1.0);
            let y1 = (d.bbox.1 / ch).clamp(0.0, 1.0);
            let x2 = (d.bbox.2 / cw).clamp(0.0, 1.0);
            let y2 = (d.bbox.3 / ch).clamp(0.0, 1.0);
            dets.push(Detection {
                klasa: label.to_string(),
                bbox: [x1, y1, (x2 - x1).max(0.0), (y2 - y1).max(0.0)],
                score: d.score,
                stan: Vec::new(),
                tekst: None,
                tekst_conf: None,
                tekst_thumb_ref: None,
                track_id: 0,
                vehicle_id: 0,
                vx: 0.0,
                vy: 0.0,
            });
        }
    }
    dets
}

/// Writes one RGB24 frame into batch slot `bi` of a flat NCHW buffer with the
/// YOLOX preprocessing: letterbox into the top-left of 416×416 (the SAME Q8
/// bilinear resize as the GPU kernel), pad 114, B,G,R planes, raw 0..255.
/// Returns the content size `(dw, dh)` the decode maps boxes back with.
pub(crate) fn fill_frame_yolox(
    data: &mut [f32],
    bi: usize,
    rgb: &[u8],
    w: u32,
    h: u32,
) -> Result<(u32, u32)> {
    let res = RESOLUTION as usize;
    let plane = res * res;
    let base = bi * 3 * plane;
    let slot = &mut data[base..base + 3 * plane];
    let pad = match INPUT_FIT {
        FrameFit::Letterbox { pad } => pad as f32,
        FrameFit::Stretch => 0.0,
    };
    slot.fill(pad);
    let (dw, dh) = letterbox_content(w, h, RESOLUTION);
    let resized = if (dw, dh) == (w, h) {
        std::borrow::Cow::Borrowed(rgb)
    } else {
        std::borrow::Cow::Owned(
            crate::vision::resize::resize_rgb(rgb, w, h, dw, dh)
                .map_err(|e| anyhow!("resize_rgb failed: {e}"))?,
        )
    };
    if resized.len() != (dw * dh * 3) as usize {
        bail!("RGB frame {w}x{h}: buffer of {} bytes", rgb.len());
    }
    let (b_plane, rest) = slot.split_at_mut(plane);
    let (g_plane, r_plane) = rest.split_at_mut(plane);
    let dw = dw as usize;
    for (y, row) in resized.chunks_exact(dw * 3).enumerate() {
        let off = y * res;
        for (x, px) in row.chunks_exact(3).enumerate() {
            r_plane[off + x] = px[0] as f32;
            g_plane[off + x] = px[1] as f32;
            b_plane[off + x] = px[2] as f32;
        }
    }
    Ok((dw as u32, dh))
}
