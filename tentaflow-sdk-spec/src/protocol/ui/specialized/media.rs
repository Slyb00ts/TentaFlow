// =============================================================================
// File: protocol/ui/specialized/media.rs - VideoStream/LiveCameraTile/Audio (catalog §8)
// =============================================================================

use super::super::super::value::Value;
use super::super::bind::{BindRef, StatePath};
use super::super::component::{Component, FieldMap};
use super::super::inline::AspectRatio;
use super::super::tokens::{
    AudioCaptureMode, AudioCaptureVariant, AudioControls, AudioVariant, ImageFit, VideoControls,
};
use super::super::typed_field::{
    decode_from_value, encode_to_value, ensure_no_duplicate_keys, ensure_tag, missing_field,
    unknown_field, IntoComponentError,
};
use crate::protocol::ui::handler::ActionLane;

#[inline]
fn component(tag: u16, id: impl Into<String>, fields: Vec<(u8, Value)>) -> Component {
    Component {
        tag,
        id: id.into(),
        fields: FieldMap(fields),
        handlers: None,
        bind: None,
        a11y: None,
        visibility: None,
        test_id: None,
    }
}

// -----------------------------------------------------------------------------
// 0x0604 - VideoStream
// -----------------------------------------------------------------------------

/// MSE-based fMP4 video player (catalog §8 0x0604).
#[derive(Debug, Clone, PartialEq)]
pub struct VideoStream {
    pub stream_id: BindRef,
    pub width_px: Option<u16>,
    pub aspect_ratio: AspectRatio,
    pub controls: VideoControls,
    pub autoplay: bool,
    pub muted: bool,
    pub object_fit: ImageFit,
    pub poster_ref: Option<String>,
}

impl VideoStream {
    pub const TAG: u16 = 0x0604;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(8);
        e.push((0, encode_to_value(&self.stream_id)?));
        if let Some(v) = &self.width_px {
            e.push((1, encode_to_value(v)?));
        }
        e.push((2, encode_to_value(&self.aspect_ratio)?));
        e.push((3, encode_to_value(&self.controls)?));
        e.push((4, encode_to_value(&self.autoplay)?));
        e.push((5, encode_to_value(&self.muted)?));
        e.push((6, encode_to_value(&self.object_fit)?));
        if let Some(v) = &self.poster_ref {
            e.push((7, encode_to_value(v)?));
        }
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "VideoStream")?;
        ensure_no_duplicate_keys("VideoStream", &c.fields.0)?;
        let mut stream_id = None;
        let mut width_px = None;
        let mut aspect_ratio = None;
        let mut controls = None;
        let mut autoplay = None;
        let mut muted = None;
        let mut object_fit = None;
        let mut poster_ref = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => stream_id = Some(decode_from_value(v)?),
                1 => width_px = Some(decode_from_value(v)?),
                2 => aspect_ratio = Some(decode_from_value(v)?),
                3 => controls = Some(decode_from_value(v)?),
                4 => autoplay = Some(decode_from_value(v)?),
                5 => muted = Some(decode_from_value(v)?),
                6 => object_fit = Some(decode_from_value(v)?),
                7 => poster_ref = Some(decode_from_value(v)?),
                other => return Err(unknown_field("VideoStream", *other)),
            }
        }
        Ok(VideoStream {
            stream_id: stream_id.ok_or_else(|| missing_field("VideoStream", "stream_id"))?,
            width_px,
            aspect_ratio: aspect_ratio
                .ok_or_else(|| missing_field("VideoStream", "aspect_ratio"))?,
            controls: controls.ok_or_else(|| missing_field("VideoStream", "controls"))?,
            autoplay: autoplay.ok_or_else(|| missing_field("VideoStream", "autoplay"))?,
            muted: muted.ok_or_else(|| missing_field("VideoStream", "muted"))?,
            object_fit: object_fit.ok_or_else(|| missing_field("VideoStream", "object_fit"))?,
            poster_ref,
        })
    }
}

// -----------------------------------------------------------------------------
// 0x0605 - LiveCameraTile
// -----------------------------------------------------------------------------

/// Specialised live camera tile (catalog §8 0x0605).
#[derive(Debug, Clone, PartialEq)]
pub struct LiveCameraTile {
    pub stream_id: BindRef,
    pub camera_label: BindRef,
    pub status: BindRef,
    pub fps: Option<BindRef>,
    pub show_overlay: bool,
    pub show_fullscreen_button: bool,
    pub aspect_ratio: AspectRatio,
}

impl LiveCameraTile {
    pub const TAG: u16 = 0x0605;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(7);
        e.push((0, encode_to_value(&self.stream_id)?));
        e.push((1, encode_to_value(&self.camera_label)?));
        e.push((2, encode_to_value(&self.status)?));
        if let Some(v) = &self.fps {
            e.push((3, encode_to_value(v)?));
        }
        e.push((4, encode_to_value(&self.show_overlay)?));
        e.push((5, encode_to_value(&self.show_fullscreen_button)?));
        e.push((6, encode_to_value(&self.aspect_ratio)?));
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "LiveCameraTile")?;
        ensure_no_duplicate_keys("LiveCameraTile", &c.fields.0)?;
        let mut stream_id = None;
        let mut camera_label = None;
        let mut status = None;
        let mut fps = None;
        let mut show_overlay = None;
        let mut show_fullscreen_button = None;
        let mut aspect_ratio = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => stream_id = Some(decode_from_value(v)?),
                1 => camera_label = Some(decode_from_value(v)?),
                2 => status = Some(decode_from_value(v)?),
                3 => fps = Some(decode_from_value(v)?),
                4 => show_overlay = Some(decode_from_value(v)?),
                5 => show_fullscreen_button = Some(decode_from_value(v)?),
                6 => aspect_ratio = Some(decode_from_value(v)?),
                other => return Err(unknown_field("LiveCameraTile", *other)),
            }
        }
        Ok(LiveCameraTile {
            stream_id: stream_id.ok_or_else(|| missing_field("LiveCameraTile", "stream_id"))?,
            camera_label: camera_label
                .ok_or_else(|| missing_field("LiveCameraTile", "camera_label"))?,
            status: status.ok_or_else(|| missing_field("LiveCameraTile", "status"))?,
            fps,
            show_overlay: show_overlay
                .ok_or_else(|| missing_field("LiveCameraTile", "show_overlay"))?,
            show_fullscreen_button: show_fullscreen_button
                .ok_or_else(|| missing_field("LiveCameraTile", "show_fullscreen_button"))?,
            aspect_ratio: aspect_ratio
                .ok_or_else(|| missing_field("LiveCameraTile", "aspect_ratio"))?,
        })
    }
}

// -----------------------------------------------------------------------------
// 0x0609 - Audio
// -----------------------------------------------------------------------------

/// Audio player (catalog §8 0x0609).
#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    pub src_ref: BindRef,
    pub controls: AudioControls,
    pub autoplay: bool,
    pub r#loop: bool,
    pub variant: AudioVariant,
}

impl Audio {
    pub const TAG: u16 = 0x0609;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(5);
        e.push((0, encode_to_value(&self.src_ref)?));
        e.push((1, encode_to_value(&self.controls)?));
        e.push((2, encode_to_value(&self.autoplay)?));
        e.push((3, encode_to_value(&self.r#loop)?));
        e.push((4, encode_to_value(&self.variant)?));
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "Audio")?;
        ensure_no_duplicate_keys("Audio", &c.fields.0)?;
        let mut src_ref = None;
        let mut controls = None;
        let mut autoplay = None;
        let mut r#loop = None;
        let mut variant = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => src_ref = Some(decode_from_value(v)?),
                1 => controls = Some(decode_from_value(v)?),
                2 => autoplay = Some(decode_from_value(v)?),
                3 => r#loop = Some(decode_from_value(v)?),
                4 => variant = Some(decode_from_value(v)?),
                other => return Err(unknown_field("Audio", *other)),
            }
        }
        Ok(Audio {
            src_ref: src_ref.ok_or_else(|| missing_field("Audio", "src_ref"))?,
            controls: controls.ok_or_else(|| missing_field("Audio", "controls"))?,
            autoplay: autoplay.ok_or_else(|| missing_field("Audio", "autoplay"))?,
            r#loop: r#loop.ok_or_else(|| missing_field("Audio", "loop"))?,
            variant: variant.ok_or_else(|| missing_field("Audio", "variant"))?,
        })
    }
}

// -----------------------------------------------------------------------------
// 0x0612 - AudioCapture
// -----------------------------------------------------------------------------

/// Microphone capture control (catalog §8 0x0612). Records the user's voice in
/// the browser (push-to-talk or VAD end-of-utterance detection), uploads the
/// finished WAV utterance through the addon document-upload channel and emits
/// `action_id` with `{doc_ref, mime, sample_rate, duration_ms, size, seq,
/// language_hint?}` params. `seq` is a monotonic per-mount utterance counter
/// (deliveries are also serialized renderer-side); addons drop `seq <= last`
/// to stay immune to reordering. Audio bytes never travel inside the action
/// event. The host refuses audio uploads for addons without the
/// `audio.capture` permission, so the component is fail-closed end-to-end.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioCapture {
    /// Backend action invoked with the utterance reference params.
    pub action_id: String,
    /// `push_to_talk` (hold the button) or `vad` (continuous listen with
    /// silence-based end-of-utterance detection).
    pub mode: AudioCaptureMode,
    /// VAD: silence duration ending an utterance. Default 800 ms.
    pub silence_ms: Option<u16>,
    /// VAD: minimum speech duration to count as an utterance. Default 200 ms.
    pub min_speech_ms: Option<u16>,
    /// Optional ISO-639-1 hint forwarded in the action params (for STT).
    pub language_hint: Option<String>,
    /// Optional state path the renderer keeps updated with a `recording` bool
    /// so other components can react to capture state.
    pub recording_path: Option<StatePath>,
    /// Reactive disabled flag.
    pub disabled: Option<BindRef>,
    /// VAD only: two-way bound bool controlling the listening state. The addon
    /// sets it to pause/resume capture programmatically (dock „Pauza"/„Wznów"
    /// buttons); the renderer writes it back when the user toggles the mic
    /// button, so the path always reflects whether the mic is armed.
    pub active_path: Option<StatePath>,
    /// Layout variant. Default `standalone`.
    pub variant: Option<AudioCaptureVariant>,
    /// Lane the host runs `action_id` on. Absent = serial and not
    /// written, like a handler's lane.
    pub lane: Option<ActionLane>,
}

impl AudioCapture {
    pub const TAG: u16 = 0x0612;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(10);
        e.push((0, encode_to_value(&self.action_id)?));
        e.push((1, encode_to_value(&self.mode)?));
        if let Some(v) = &self.silence_ms {
            e.push((2, encode_to_value(v)?));
        }
        if let Some(v) = &self.min_speech_ms {
            e.push((3, encode_to_value(v)?));
        }
        if let Some(v) = &self.language_hint {
            e.push((4, encode_to_value(v)?));
        }
        if let Some(v) = &self.recording_path {
            e.push((5, encode_to_value(v)?));
        }
        if let Some(v) = &self.disabled {
            e.push((6, encode_to_value(v)?));
        }
        if let Some(v) = &self.active_path {
            e.push((7, encode_to_value(v)?));
        }
        if let Some(v) = &self.variant {
            e.push((8, encode_to_value(v)?));
        }
        if let Some(v) = &self.lane {
            e.push((9, encode_to_value(v)?));
        }
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "AudioCapture")?;
        ensure_no_duplicate_keys("AudioCapture", &c.fields.0)?;
        let mut action_id = None;
        let mut mode = None;
        let mut silence_ms = None;
        let mut min_speech_ms = None;
        let mut language_hint = None;
        let mut recording_path = None;
        let mut disabled = None;
        let mut active_path = None;
        let mut variant = None;
        let mut lane = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => action_id = Some(decode_from_value(v)?),
                1 => mode = Some(decode_from_value(v)?),
                2 => silence_ms = Some(decode_from_value(v)?),
                3 => min_speech_ms = Some(decode_from_value(v)?),
                4 => language_hint = Some(decode_from_value(v)?),
                5 => recording_path = Some(decode_from_value(v)?),
                6 => disabled = Some(decode_from_value(v)?),
                7 => active_path = Some(decode_from_value(v)?),
                8 => variant = Some(decode_from_value(v)?),
                9 => lane = Some(decode_from_value(v)?),
                other => return Err(unknown_field("AudioCapture", *other)),
            }
        }
        Ok(AudioCapture {
            action_id: action_id.ok_or_else(|| missing_field("AudioCapture", "action_id"))?,
            mode: mode.ok_or_else(|| missing_field("AudioCapture", "mode"))?,
            silence_ms,
            min_speech_ms,
            language_hint,
            recording_path,
            disabled,
            active_path,
            variant,
            lane,
        })
    }
}
