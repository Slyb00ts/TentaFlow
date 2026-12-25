// =============================================================================
// File: tentaflow-console-web/src/sounds.rs
// Purpose: The two sounds of the door, made of waves like in the program before
//          (js/lib/sfx.js), with the same two settings kept in the browser.
// =============================================================================

use std::cell::OnceCell;

use tentaflow_console::place::Sound;
use wasm_bindgen::JsValue;
use web_sys::{AudioContext, AudioContextState, AudioNode, AudioParam, BiquadFilterType, GainNode, OscillatorType, Storage};

const VOLUME: f32 = 0.6;
const QUIET: f32 = 0.0001;

/// Made with the first sound: a browser counts and limits them.
#[derive(Default)]
pub struct Sounds(OnceCell<Option<(AudioContext, GainNode)>>);

impl Sounds {
    pub fn play(&self, sound: Sound, kept: Option<Storage>) {
        let kept = |name: &str| kept.as_ref().and_then(|own| own.get_item(name).ok().flatten());
        if kept("tf-sfx-enabled").as_deref() == Some("0") {
            return;
        }
        let volume = kept("tf-sfx-volume").and_then(|says| says.parse().ok()).filter(|own| (0.0..=1.0).contains(own)).unwrap_or(VOLUME);
        let Some((context, all)) = self.0.get_or_init(|| begin().ok()) else { return };
        all.gain().set_value(volume);
        if context.state() == AudioContextState::Suspended {
            // It stays silent until somebody touches the page; that is no failure.
            let _ = context.resume().map(|later| wasm_bindgen_futures::spawn_local(async move { drop(wasm_bindgen_futures::JsFuture::from(later).await) }));
        }
        // A browser without one of the waves plays none; nothing else depends on it.
        let _ = match sound {
            Sound::In => comes_in(context, all),
            Sound::Refused => refused(context, all),
        };
    }
}

fn begin() -> Result<(AudioContext, GainNode), JsValue> {
    let context = AudioContext::new()?;
    let all = context.create_gain()?;
    all.connect_with_audio_node(&context.destination())?;
    Ok((context, all))
}

/// Gets loud in `rises` seconds and quiet again in `falls`.
fn swell(context: &AudioContext, at: f64, rises: f64, falls: f64, peak: f32) -> Result<AudioNode, JsValue> {
    let own = context.create_gain()?;
    let gain = own.gain();
    gain.set_value_at_time(QUIET, at)?;
    gain.linear_ramp_to_value_at_time(peak, at + rises)?;
    gain.exponential_ramp_to_value_at_time(QUIET, at + rises + falls)?;
    Ok(own.into())
}

fn slides(param: &AudioParam, from: f32, to: f32, at: f64, over: f64) -> Result<(), JsValue> {
    param.set_value_at_time(from, at)?;
    param.exponential_ramp_to_value_at_time(to, at + over)?;
    Ok(())
}

fn through(from: &AudioNode, by: &[&AudioNode]) -> Result<(), JsValue> {
    by.iter().try_fold(from.clone(), |from, to| from.connect_with_audio_node(to)).map(drop)
}

fn comes_in(context: &AudioContext, all: &GainNode) -> Result<(), JsValue> {
    let at = context.current_time() + 0.002;

    let rate = context.sample_rate();
    let long = (rate * 0.7) as u32;
    let mut hiss: Vec<f32> = (0..long).map(|_| (js_sys::Math::random() * 2.0 - 1.0) as f32).collect();
    let buffer = context.create_buffer(1, long, rate)?;
    buffer.copy_to_channel(&mut hiss, 0)?;
    let noise = context.create_buffer_source()?;
    noise.set_buffer(Some(&buffer));
    let filter = context.create_biquad_filter()?;
    filter.set_type(BiquadFilterType::Lowpass);
    slides(&filter.frequency(), 200.0, 8000.0, at, 0.6)?;
    through(&noise, &[&filter, &swell(context, at, 0.08, 0.6, 0.18)?, all])?;
    noise.start_with_when(at)?;
    #[allow(deprecated)]
    noise.stop_with_when(at + 0.75)?;

    let sweep = context.create_oscillator()?;
    slides(&sweep.frequency(), 200.0, 1200.0, at, 0.8)?;
    through(&sweep, &[&swell(context, at, 0.05, 0.85, 0.22)?, all])?;
    sweep.start_with_when(at)?;
    sweep.stop_with_when(at + 0.95)?;

    // C5, E5, G5, one after another.
    for (place, tone) in [523.25, 659.25, 783.99].into_iter().enumerate() {
        let at = at + place as f64 * 0.1;
        let bell = context.create_oscillator()?;
        bell.frequency().set_value(tone);
        through(&bell, &[&swell(context, at, 0.05, 0.5, 0.12)?, all])?;
        bell.start_with_when(at)?;
        bell.stop_with_when(at + 0.6)?;
    }
    Ok(())
}

fn refused(context: &AudioContext, all: &GainNode) -> Result<(), JsValue> {
    let at = context.current_time() + 0.002;
    let filter = context.create_biquad_filter()?;
    filter.set_type(BiquadFilterType::Lowpass);
    filter.frequency().set_value(800.0);
    filter.q().set_value(6.0);
    let beats = context.create_gain()?;
    let gain = beats.gain();
    gain.set_value_at_time(QUIET, at)?;
    for beat in [0.0, 0.14, 0.28] {
        gain.linear_ramp_to_value_at_time(0.22, at + beat + 0.01)?;
        gain.linear_ramp_to_value_at_time(0.22, at + beat + 0.07)?;
        gain.linear_ramp_to_value_at_time(QUIET, at + beat + 0.1)?;
    }
    through(&beats, &[&filter, all])?;
    // Two that are nearly the same growl together.
    for tone in [150.0, 155.0] {
        let saw = context.create_oscillator()?;
        saw.set_type(OscillatorType::Sawtooth);
        saw.frequency().set_value(tone);
        through(&saw, &[&beats])?;
        saw.start_with_when(at)?;
        saw.stop_with_when(at + 0.45)?;
    }
    Ok(())
}
