// =============================================================================
// File: segmenter.rs - turns the meeting's audio chunks into speech segments,
//       one speaker per segment where the page can tell who is talking.
//
// Settings (measured, do not tweak without measuring again):
//   - 16 kHz mono i16, chunks of ~250 ms
//   - hard cap 15 s per segment (Whisper's sweet spot)
//   - 1 s before speech and the full VAD pause to preserve word boundaries
//   - minimum 1 s: shorter fragments make Whisper invent text; a fragment is
//     held for the next speech of the same person, and dropped when nobody
//     continues it within 2.5 s
//   - SNR >= 10 dB, below that it is noise
//
// Teams mixes every remote voice into one track, so the segmenter also cuts
// where the browser reports a hand-off from one speaker to another; without
// that one segment carried two people and got one name.
// =============================================================================

use std::collections::HashMap;

use crate::audio::{CapturedChunk, ChunkSpeaker};
use crate::audio_ring::PrepadRing;
use crate::vad::{VadDetector, VadResult};

pub const SAMPLE_RATE: usize = 16_000;
const MAX_SPEECH_SAMPLES: usize = 15 * SAMPLE_RATE;
const MIN_SEGMENT_SAMPLES: usize = SAMPLE_RATE;
const PREPAD_SAMPLES: usize = SAMPLE_RATE;
const POSTPAD_SAMPLES: usize = SAMPLE_RATE / 4;
const HELD_FRAGMENT_TTL_SAMPLES: usize = SAMPLE_RATE * 5 / 2;
const MIN_SNR_DB: f32 = 10.0;
/// Tracker samples (80 ms apart) a new name needs inside one chunk before it
/// counts as a hand-off rather than a stray sample.
const HANDOFF_MIN_TICKS: u32 = 2;

/// One utterance ready for Core.
pub struct Segment {
    pub transcript: Option<crate::nemotron::Transcript>,
    pub samples: Vec<i16>,
    /// Speakers heard during the segment, most heard first.
    pub speakers: Vec<ChunkSpeaker>,
    pub snr_db: f32,
}

pub struct Segmenter {
    decoder: Option<crate::nemotron::Decoder>,
    vad: VadDetector,
    prepad: PrepadRing<PREPAD_SAMPLES>,
    speech: Vec<i16>,
    speaker_ticks: HashMap<String, u32>,
    collecting_tail: bool,
    tail_samples: usize,
    /// Silence after a held (too short) fragment.
    held_silence_samples: usize,
}

impl Segmenter {
    pub fn new(vad: VadDetector, decoder: Option<crate::nemotron::Decoder>) -> Self {
        Self {
            vad,
            decoder,
            prepad: PrepadRing::new(),
            speech: Vec::with_capacity(MAX_SPEECH_SAMPLES),
            speaker_ticks: HashMap::new(),
            collecting_tail: false,
            tail_samples: 0,
            held_silence_samples: 0,
        }
    }

    pub fn reset(&mut self) {
        self.vad.reset();
        self.prepad = PrepadRing::new();
        self.clear_segment();
    }

    /// Someone is speaking right now: a segment is being collected (speech or
    /// its tail), not merely held after it went quiet.
    pub fn hearing_speech(&self) -> bool {
        !self.speech.is_empty() && self.held_silence_samples == 0
    }

    /// Feeds one chunk; returns the segments it completed (a hand-off can end
    /// one segment and the cap the next within the same call).
    pub fn push(&mut self, chunk: CapturedChunk) -> Vec<Segment> {
        let mut out = Vec::new();
        let vad_result = self.vad.process_chunk(&chunk.samples);
        match vad_result {
            VadResult::Speech => {
                if self.is_handoff(&chunk.speakers) {
                    self.finish_into(&mut out);
                    // The audio before this chunk belongs to the previous
                    // speaker, so the new segment starts without prepad.
                    self.clear_segment();
                } else if self.speech.is_empty() {
                    self.prepad.drain_into(&mut self.speech);
                }
                self.append(&chunk);
                self.collecting_tail = false;
                self.tail_samples = 0;
                self.held_silence_samples = 0;
                if self.speech.len() >= MAX_SPEECH_SAMPLES {
                    self.finish_into(&mut out);
                }
            }
            VadResult::Pause => {
                if !self.speech.is_empty() {
                    self.speech.extend_from_slice(&chunk.samples);
                }
            }
            VadResult::Transition => {
                // The chunk may still hold the end of a word.
                self.append(&chunk);
                self.collecting_tail = true;
                self.tail_samples = chunk.samples.len();
            }
            VadResult::Silence => {
                let mut consumed = 0;
                if self.collecting_tail {
                    let take = POSTPAD_SAMPLES
                        .saturating_sub(self.tail_samples)
                        .min(chunk.samples.len());
                    self.speech.extend_from_slice(&chunk.samples[..take]);
                    consumed = take;
                    self.tail_samples += take;
                    if self.tail_samples >= POSTPAD_SAMPLES {
                        self.collecting_tail = false;
                        self.finish_into(&mut out);
                    }
                } else if !self.speech.is_empty() {
                    self.held_silence_samples += chunk.samples.len();
                    if self.held_silence_samples >= HELD_FRAGMENT_TTL_SAMPLES {
                        tracing::debug!(
                            samples = self.speech.len(),
                            "held fragment expired without continuation"
                        );
                        self.clear_segment();
                    }
                }
                // Silero can first detect the request after a soft wake word.
                // Keep only unassigned samples so a previous invocation cannot
                // authorize a reply to the next speaker.
                if self.speech.is_empty() {
                    self.prepad.extend_from_slice(&chunk.samples[consumed..]);
                }
            }
        }
        if let Some(decoder) = &mut self.decoder {
            decoder.feed(&self.speech, false);
        }
        out
    }

    fn append(&mut self, chunk: &CapturedChunk) {
        self.speech.extend_from_slice(&chunk.samples);
        for s in &chunk.speakers {
            *self.speaker_ticks.entry(s.name.clone()).or_insert(0) += s.ticks;
        }
    }

    /// A hand-off is a chunk whose leading voice is someone the segment has
    /// not heard so far while its current speaker is no longer heard at all.
    /// A chunk naming both (overlap, or the outline's hold) is not one yet.
    fn is_handoff(&self, chunk_speakers: &[ChunkSpeaker]) -> bool {
        if self.speech.len() < MIN_SEGMENT_SAMPLES {
            return false;
        }
        let Some(current) = self.dominant() else {
            return false;
        };
        let Some(lead) = chunk_speakers.first() else {
            return false;
        };
        lead.ticks >= HANDOFF_MIN_TICKS
            && lead.name != current
            && !chunk_speakers.iter().any(|s| s.name == current)
    }

    fn dominant(&self) -> Option<&str> {
        self.speaker_ticks
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(name, _)| name.as_str())
    }

    /// Emits the current segment if it passes the gates. A too-short one is
    /// held for continuation, a noisy one is dropped.
    pub fn finish_into(&mut self, out: &mut Vec<Segment>) {
        if self.speech.is_empty() {
            return;
        }
        if self.speech.len() < MIN_SEGMENT_SAMPLES {
            self.collecting_tail = false;
            self.tail_samples = 0;
            return;
        }
        let snr_db = snr_db_from_i16(&self.speech);
        if snr_db < MIN_SNR_DB {
            tracing::info!(
                snr_db,
                samples = self.speech.len(),
                "Segment odrzucony - za niski SNR"
            );
            self.clear_segment();
            return;
        }
        let mut speakers: Vec<ChunkSpeaker> = self
            .speaker_ticks
            .drain()
            .map(|(name, ticks)| ChunkSpeaker { name, ticks })
            .collect();
        speakers.sort_by(|a, b| b.ticks.cmp(&a.ticks).then_with(|| a.name.cmp(&b.name)));
        out.push(Segment {
            transcript: self.decoder.as_mut().and_then(|d| d.feed(&self.speech, true)),
            samples: std::mem::take(&mut self.speech),
            speakers,
            snr_db,
        });
        self.clear_segment();
    }

    fn clear_segment(&mut self) {
        if let Some(decoder) = &mut self.decoder {
            decoder.reset();
        }
        self.speech.clear();
        self.speaker_ticks.clear();
        self.collecting_tail = false;
        self.tail_samples = 0;
        self.held_silence_samples = 0;
    }
}

/// SNR proxy in dB: p90 over p10 of 100 ms frame RMS.
fn snr_db_from_i16(pcm: &[i16]) -> f32 {
    let frame = SAMPLE_RATE / 10;
    let n = pcm.len() / frame;
    if n < 4 {
        return 0.0;
    }
    let mut rms: Vec<f32> = (0..n)
        .map(|i| {
            let s = &pcm[i * frame..(i + 1) * frame];
            let ss: f64 = s.iter().map(|x| (*x as f64).powi(2)).sum();
            ((ss / frame as f64).sqrt()) as f32
        })
        .collect();
    rms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p10 = rms[n / 10].max(1.0);
    let p90 = rms[(n * 9) / 10];
    20.0 * (p90 / p10).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_voice_detection_keeps_quiet_onset_without_replaying_previous_turn() {
        let mut segmenter = Segmenter::new(VadDetector::new(None, 250, 750, 100.0).unwrap(), None);
        let mut segments = Vec::new();
        for level in [1200, 1200, 0, 0, 0, 0, 70, 60, 50, 1300, 1300, 0, 0, 0, 0] {
            segments.extend(segmenter.push(CapturedChunk {
                samples: vec![level; SAMPLE_RATE / 4],
                speakers: Vec::new(),
            }));
        }
        assert_eq!(segments.len(), 2);
        let second = &segments[1].samples;
        assert_eq!(second[SAMPLE_RATE / 4], 70);
        assert_eq!(second[SAMPLE_RATE], 1300);
        assert!(!second.contains(&1200));
    }

    #[test]
    fn short_pause_keeps_wake_word_and_request_together() {
        let mut segmenter = Segmenter::new(VadDetector::new(None, 250, 750, 100.0).unwrap(), None);
        let mut segments = Vec::new();
        for level in [0, 1200, 1200, 50, 0, 1300, 1300, 0, 0, 0, 0] {
            segments.extend(segmenter.push(CapturedChunk {
                samples: vec![level; SAMPLE_RATE / 4],
                speakers: Vec::new(),
            }));
        }
        assert_eq!(segments.len(), 1);
        let pcm = &segments[0].samples;
        assert_eq!(pcm[3 * SAMPLE_RATE / 4], 50);
        assert_eq!(pcm[5 * SAMPLE_RATE / 4], 1300);
    }
}
