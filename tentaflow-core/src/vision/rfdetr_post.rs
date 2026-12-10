// =============================================================================
// File: vision/rfdetr_post.rs - shared RF-DETR postprocess (DETR head → boxes)
// =============================================================================
//
// Backend-agnostyczny postprocess wyjscia RF-DETR, wydzielony z
// `detector_rfdetr.rs` i sparametryzowany klasami + progiem, zeby dynamiczne
// modele rejestru `vision_models` (kontrakt `rfdetr`, runner `onnx_cv`) i
// wbudowany detektor ADR (ort i Burn) liczyly wspolrzedne co do bitu tak samo.

#![cfg(any(feature = "inference-vision-gpu", feature = "vision-ort"))]

use crate::services::detection_bus::Detection;

/// Minimum sigmoid confidence to surface a detection when the caller passes
/// no explicit threshold (the historical RF-DETR default).
pub const DEFAULT_SCORE_THRESHOLD: f32 = 0.5;

/// Per-image DETR postprocess: per-query sigmoid + argmax over the real
/// classes (index `classes.len()` is the background slot), threshold, and
/// cxcywh→xywh-normalized box. No NMS. `threshold = None` uses
/// [`DEFAULT_SCORE_THRESHOLD`].
///
/// Caller contract (validated by both backends before slicing): `dets` is one
/// image slot `[queries * 4]` (cxcywh), `labels` is `[queries * label_dim]`
/// with `label_dim > classes.len()`.
pub fn postprocess_image(
    dets: &[f32],
    labels: &[f32],
    queries: usize,
    label_dim: usize,
    classes: &[String],
    threshold: Option<f32>,
) -> Vec<Detection> {
    let num_classes = classes.len();
    let score_threshold = threshold.unwrap_or(DEFAULT_SCORE_THRESHOLD);
    // Conservative pre-gate in logit space: sigmoid is strictly monotonic, so a
    // query can only pass `sigmoid(best) > t` when `best > logit(t)`. The 1e-3
    // margin absorbs f32 rounding of ln/exp (orders of magnitude larger than
    // their error near the gate), so the pre-gate can only let borderline
    // queries THROUGH to the exact sigmoid check below - never drop one the
    // exact check would keep. Degenerate thresholds (<=0, >=1, NaN) disable the
    // gate entirely and fall through to the exact check, preserving historical
    // behavior bit-for-bit. This skips the per-query `exp` for the vast
    // majority of DETR queries (typically ~300 per image, few above threshold).
    let logit_gate = if score_threshold > 0.0 && score_threshold < 1.0 {
        (score_threshold / (1.0 - score_threshold)).ln() - 1e-3
    } else {
        f32::NEG_INFINITY
    };
    let mut items = Vec::new();
    for q in 0..queries {
        let logits = &labels[q * label_dim..q * label_dim + num_classes];
        // Pass 1: value-only running max over the real classes (background slot
        // excluded by the slice bound) - a branch-free select fold the compiler
        // can keep in registers. NaN logits never win (`>` is false), same as
        // the index-tracking fold below.
        let mut max_logit = f32::NEG_INFINITY;
        for &l in logits {
            max_logit = if l > max_logit { l } else { max_logit };
        }
        if max_logit < logit_gate {
            continue;
        }
        // Pass 2 (rare - only near/above threshold): the original first-max
        // argmax fold, so index tie-breaking and the reported score are exactly
        // the historical ones.
        let mut best_idx = 0usize;
        let mut best_logit = f32::NEG_INFINITY;
        for (idx, &l) in logits.iter().enumerate() {
            if l > best_logit {
                best_logit = l;
                best_idx = idx;
            }
        }
        let score = sigmoid(best_logit);
        if score <= score_threshold {
            continue;
        }
        let base = q * 4;
        let cx = dets[base];
        let cy = dets[base + 1];
        let bw = dets[base + 2];
        let bh = dets[base + 3];
        let x1 = (cx - bw / 2.0).clamp(0.0, 1.0);
        let y1 = (cy - bh / 2.0).clamp(0.0, 1.0);
        let x2 = (cx + bw / 2.0).clamp(0.0, 1.0);
        let y2 = (cy + bh / 2.0).clamp(0.0, 1.0);
        items.push(Detection {
            klasa: classes[best_idx].clone(),
            bbox: [x1, y1, x2 - x1, y2 - y1],
            score,
            stan: Vec::new(),
            tekst: None,
            tekst_conf: None,
            tekst_thumb_ref: None,
            track_id: 0,
            vehicle_id: 0,
            vx: 0.,
            vy: 0.,
        });
    }
    items
}

#[inline]
pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}
