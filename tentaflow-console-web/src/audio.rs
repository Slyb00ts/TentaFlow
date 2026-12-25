// =============================================================================
// File: tentaflow-console-web/src/audio.rs
// Purpose: The microphone and the loudspeaker of a conversation by voice, given by
//          a browser. Both are free again when it is dropped.
// =============================================================================

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use futures_channel::{mpsc, oneshot};
use js_sys::{ArrayBuffer, Float32Array, Promise, Uint8Array};
use tentaflow_console::place::{Audio, Deaf, Later};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{AudioBuffer, AudioBufferSourceNode, AudioContext, AudioContextState, AudioWorkletNode, GainNode, MediaDevices, MediaStream, MediaStreamConstraints, MediaStreamTrack, MediaTrackConstraints, MessageEvent, Window};

use crate::browser::{beside, part};

/// Samples in a second, where a browser does not say.
const RATE: f64 = 48_000.0;

type Heard = mpsc::UnboundedReceiver<Vec<f32>>;

pub struct Sounds(Rc<Own>);

struct Own {
    window: Window,
    /// `None` where the browser makes no sound. What it plays goes through one
    /// place, where it gets silent.
    out: Option<(AudioContext, GainNode)>,
    /// What is played or waits for its time, and when it is over.
    plays: RefCell<Vec<(f64, AudioBufferSourceNode)>>,
    stream: OnceCell<MediaStream>,
    ear: OnceCell<(AudioWorkletNode, Closure<dyn FnMut(MessageEvent)>)>,
}

impl Sounds {
    pub fn new(window: Window) -> Sounds {
        let out = AudioContext::new().and_then(|context| {
            let all = context.create_gain()?;
            all.connect_with_audio_node(&context.destination())?;
            Ok((context, all))
        });
        Sounds(Rc::new(Own { window, out: out.ok(), plays: RefCell::default(), stream: OnceCell::new(), ear: OnceCell::new() }))
    }
}

impl Own {
    fn context(&self) -> Option<&AudioContext> {
        self.out.as_ref().map(|out| &out.0)
    }

    /// The browser is asked at once, as long as the press that began it counts:
    /// for sound first, for its question about the microphone uses the press up.
    fn asks(&self) -> Result<(Option<Promise>, Promise), Deaf> {
        if !self.window.is_secure_context() {
            return Err(Deaf::Unsafe);
        }
        let devices: MediaDevices = part(&self.window.navigator(), "mediaDevices").ok_or(Deaf::Unknown)?.unchecked_into();
        let context = self.context().filter(|own| part(own, "audioWorklet").is_some()).ok_or(Deaf::Unable)?;
        let wakes = (context.state() == AudioContextState::Suspended).then(|| context.resume()).transpose().map_err(|_| Deaf::Broken)?;
        let track = MediaTrackConstraints::new();
        track.set_echo_cancellation(&JsValue::TRUE);
        track.set_noise_suppression(&JsValue::TRUE);
        track.set_auto_gain_control(&JsValue::TRUE);
        track.set_channel_count(&JsValue::from_f64(1.0));
        let wants = MediaStreamConstraints::new();
        wants.set_audio(&track);
        Ok((wakes, devices.get_user_media_with_constraints(&wants).map_err(|why| deaf(&why))?))
    }

    async fn opens(&self, wakes: Option<Promise>, stream: Promise) -> Result<Heard, Deaf> {
        let context = self.context().ok_or(Deaf::Unable)?;
        let stream: MediaStream = JsFuture::from(stream).await.map_err(|why| deaf(&why))?.unchecked_into();
        // Kept before anything else can fail: whoever is gone turns it off.
        let stream = self.stream.get_or_init(|| stream);
        if let Some(wakes) = wakes {
            JsFuture::from(wakes).await.map_err(|_| Deaf::Broken)?;
        }
        let ear = self.ear(context).await.map_err(|_| Deaf::Unloaded)?;
        let (to, from) = mpsc::unbounded();
        let hears = Closure::<dyn FnMut(MessageEvent)>::new(move |heard: MessageEvent| {
            let _ = to.unbounded_send(heard.data().unchecked_into::<Float32Array>().to_vec());
        });
        ear.port().map_err(|_| Deaf::Broken)?.set_onmessage(Some(hears.as_ref().unchecked_ref()));
        let connects = || -> Result<(), JsValue> {
            context.create_media_stream_source(stream)?.connect_with_audio_node(&ear)?;
            // It says nothing itself; only what leads to the loudspeaker goes on.
            ear.connect_with_audio_node(&context.destination())?;
            Ok(())
        };
        connects().map_err(|_| Deaf::Broken)?;
        let _ = self.ear.set((ear, hears));
        Ok(from)
    }

    async fn ear(&self, context: &AudioContext) -> Result<AudioWorkletNode, JsValue> {
        // A file of the program, not one made here: a page may be told to run no
        // other scripts.
        JsFuture::from(context.audio_worklet()?.add_module(&beside("ear.js")?)?).await?;
        AudioWorkletNode::new(context, "ear")
    }

    fn tracks(&self) -> impl Iterator<Item = MediaStreamTrack> {
        self.stream.get().map(MediaStream::get_tracks).unwrap_or_default().into_iter().map(JsCast::unchecked_into)
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        self.tracks().for_each(|own| own.stop());
        if let Some(port) = self.ear.get().and_then(|(ear, _)| ear.port().ok()) {
            port.set_onmessage(None);
        }
        // With it goes everything that was connected to it.
        if let Some(closes) = self.context().and_then(|own| own.close().ok()) {
            spawn_local(async move { drop(JsFuture::from(closes).await) });
        }
    }
}

fn deaf(why: &JsValue) -> Deaf {
    match part(why, "name").and_then(|own| own.as_string()).as_deref() {
        Some("NotAllowedError") => Deaf::Refused,
        Some("NotFoundError") => Deaf::Missing,
        Some("NotReadableError") => Deaf::Taken,
        Some("SecurityError") => Deaf::Unsafe,
        Some("NotSupportedError") => Deaf::Unable,
        _ => Deaf::Broken,
    }
}

impl Audio for Sounds {
    fn now(&self) -> f64 {
        self.0.context().map_or(0.0, |own| own.current_time())
    }

    fn rate(&self) -> f64 {
        self.0.context().map_or(RATE, |own| f64::from(own.sample_rate()))
    }

    fn microphone(&self) -> Later<Result<Heard, Deaf>> {
        let asked = self.0.asks();
        let (to, from) = oneshot::channel();
        // It is waited for even when nobody wants it any more: a microphone that
        // is given then has to be turned off.
        let own = self.0.clone();
        spawn_local(async move {
            let heard = match asked {
                Ok((wakes, stream)) => own.opens(wakes, stream).await,
                Err(why) => Err(why),
            };
            let _ = to.send(heard);
        });
        Box::pin(async move { from.await.unwrap_or(Err(Deaf::Broken)) })
    }

    fn hears(&self, on: bool) {
        self.0.tracks().for_each(|own| own.set_enabled(on));
    }

    fn plays(&self, samples: &[f32], rate: u32, at: f64) {
        let Some((context, all)) = &self.0.out else { return };
        let begins = || -> Result<AudioBufferSourceNode, JsValue> {
            let buffer = context.create_buffer(1, samples.len() as u32, rate as f32)?;
            buffer.copy_to_channel(samples, 0)?;
            let source = context.create_buffer_source()?;
            source.set_buffer(Some(&buffer));
            source.connect_with_audio_node(all)?;
            source.start_with_when(at)?;
            Ok(source)
        };
        let now = context.current_time();
        let mut plays = self.0.plays.borrow_mut();
        plays.retain(|(until, _)| *until > now);
        // One a browser cannot play stays silent for as long as it lasts.
        plays.extend(begins().ok().map(|source| (at + samples.len() as f64 / f64::from(rate), source)));
    }

    #[expect(deprecated, reason = "web-sys has this `stop` only here")]
    fn hush(&self) {
        for (_, source) in self.0.plays.take() {
            let _ = source.stop();
        }
    }

    fn loud(&self, on: bool) {
        if let Some((_, all)) = &self.0.out {
            all.gain().set_value(f32::from(u8::from(on)));
        }
    }

    fn reads(&self, file: Vec<u8>) -> Later<Option<(Vec<f32>, u32)>> {
        let reads = self.0.context().and_then(|own| own.decode_audio_data(&whole(&file)).ok());
        Box::pin(async move {
            let own: AudioBuffer = JsFuture::from(reads?).await.ok()?.unchecked_into();
            Some((own.get_channel_data(0).ok()?, own.sample_rate() as u32))
        })
    }
}

fn whole(file: &[u8]) -> ArrayBuffer {
    Uint8Array::from(file).buffer()
}
