// ============ File: step_io.rs - Bound transient input and decode historical step bodies. ============

use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::io::Read;

/// Largest input or output kept per step, in bytes of UTF-8 text.
pub const MAX_SIDE_BYTES: usize = 16 * 1024 * 1024;

/// The two sides of one step, as they are read back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepIoBody {
    pub input: String,
    pub output: String,
}

const CUT_TAIL: &str = "more bytes were not stored]";

/// Where a producer cuts a side: far enough under [`MAX_SIDE_BYTES`] that the
/// marker and the redaction pass cannot push it back over.
const PRODUCER_CAP_BYTES: usize = MAX_SIDE_BYTES - 4096;

pub(super) fn was_cut(text: &str) -> bool {
    text.ends_with(CUT_TAIL)
}

/// Limit transient snapshots before broadcasting them to live subscribers.
pub fn limit_side(mut text: String) -> String {
    if text.len() <= PRODUCER_CAP_BYTES {
        return text;
    }
    let end = text.floor_char_boundary(PRODUCER_CAP_BYTES);
    let dropped = text.len() - end;
    text.truncate(end);
    text.push_str(&format!("\n[… cut: {dropped} {CUT_TAIL}"));
    text
}

pub fn unpack(z: &str) -> Result<StepIoBody> {
    let compressed = B64
        .decode(z)
        .map_err(|e| anyhow!("step io is not base64: {e}"))?;
    let mut json = Vec::new();
    zstd::stream::read::Decoder::new(compressed.as_slice())?.read_to_end(&mut json)?;
    Ok(serde_json::from_slice(&json)?)
}
