// =============================================================================
// Plik: flow_engine/node_adapters/vision_crop.rs
// Opis: Wspólny helper kadrowania detekcji dla węzłów wizyjnych (vision_ocr /
//       vision_classify). Wycina ciasny RGB24 crop wg znormalizowanego bbox
//       detekcji, tak jak robi to hardcoded enrich path - jeden kod, jeden test.
// =============================================================================

/// A tightly-packed RGB24 crop plus its pixel dimensions.
pub struct RgbCrop {
    pub rgb: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Minimum crop edge (px). Sub-8px crops carry no readable plate/placard and
/// would only waste an inference call - skipped (matches the enrich path).
const MIN_CROP_EDGE: u32 = 8;

/// Cuts a crop from a full RGB24 frame for one detection's normalized bbox
/// (`[x, y, w, h]` in `0..=1`). Clamps to frame bounds; returns `None` when the
/// clamped crop is smaller than [`MIN_CROP_EDGE`] on either edge (nothing worth
/// running a model on). `frame` must be exactly `frame_w * frame_h * 3` bytes.
pub fn crop_detection(frame: &[u8], frame_w: u32, frame_h: u32, bbox: [f32; 4]) -> Option<RgbCrop> {
    let fw = frame_w as f32;
    let fh = frame_h as f32;
    let x0 = (bbox[0] * fw).round().clamp(0.0, fw) as u32;
    let y0 = (bbox[1] * fh).round().clamp(0.0, fh) as u32;
    let cw = (bbox[2] * fw).round().max(0.0) as u32;
    let ch = (bbox[3] * fh).round().max(0.0) as u32;
    let cw = cw.min(frame_w.saturating_sub(x0));
    let ch = ch.min(frame_h.saturating_sub(y0));
    if cw < MIN_CROP_EDGE || ch < MIN_CROP_EDGE {
        return None;
    }
    let stride = frame_w as usize * 3;
    let row_bytes = cw as usize * 3;
    let mut rgb = Vec::with_capacity(row_bytes * ch as usize);
    for row in 0..ch as usize {
        let start = (y0 as usize + row) * stride + x0 as usize * 3;
        rgb.extend_from_slice(&frame[start..start + row_bytes]);
    }
    Some(RgbCrop {
        rgb,
        width: cw,
        height: ch,
    })
}
