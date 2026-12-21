// ============ File: tempo.rs - Pitch-preserving overlap-add for 48 kHz mono VoxCPM2 speech. ============

// A 20 ms synthesis hop consumes 17 ms of speech. Anchoring each search to
// this clock prevents pitch-period alignment errors from accumulating.
const HOP: usize = 960;
const STEP: usize = 816;
const SEARCH: usize = 384;

#[derive(Default)]
pub(super) struct SpeechTempo {
    samples: Vec<f32>,
    overlap: Vec<f32>,
    next: usize,
    received: usize,
    emitted: usize,
}

impl SpeechTempo {
    fn alignment(&self) -> usize {
        if self.overlap.is_empty() {
            return 0;
        }
        let score = |start: usize, stride: usize| {
            let mut dot = 0.0;
            let mut power = 1.0;
            for j in (0..HOP).step_by(stride) {
                let v = self.samples[start + j];
                dot += self.overlap[j] * v;
                power += v * v + self.overlap[j] * self.overlap[j];
            }
            dot / power
        };
        let mut best = self.next;
        let mut peak = score(best, 8);
        for i in (self.next - SEARCH..=self.next + SEARCH).step_by(4) {
            let value = score(i, 8);
            if value > peak {
                best = i;
                peak = value;
            }
        }
        peak = score(best, 1);
        let coarse = best;
        for i in coarse.saturating_sub(3)..=(coarse + 3).min(self.next + SEARCH) {
            let value = score(i, 1);
            if value > peak {
                best = i;
                peak = value;
            }
        }
        best
    }

    pub(super) fn process(&mut self, pcm: &[u8], end: bool) -> Vec<u8> {
        self.samples.extend(
            pcm.chunks_exact(2)
                .map(|p| i16::from_le_bytes([p[0], p[1]]) as f32),
        );
        self.received += pcm.len() / 2;
        let target = self.received * HOP / STEP;
        if end {
            self.samples
                .resize(self.samples.len() + 2 * HOP + SEARCH, 0.0);
        }
        let mut out = Vec::new();
        while self.next + SEARCH + 2 * HOP <= self.samples.len() && self.emitted < target {
            let start = self.alignment();
            let count = HOP.min(target - self.emitted);
            for j in 0..count {
                let mut sample = self.samples[start + j];
                if !self.overlap.is_empty() {
                    let t = j as f32 / HOP as f32;
                    let fade = t * t * (3.0 - 2.0 * t);
                    sample = self.overlap[j] + fade * (sample - self.overlap[j]);
                }
                out.extend_from_slice(&(sample.round() as i16).to_le_bytes());
            }
            self.overlap.clear();
            self.overlap
                .extend_from_slice(&self.samples[start + HOP..start + 2 * HOP]);
            self.emitted += count;
            self.next += STEP;
        }
        let consumed = self.next.saturating_sub(SEARCH);
        self.samples.drain(..consumed);
        self.next -= consumed;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_tempo_preserves_pitch_across_packet_boundaries() {
        let input: Vec<u8> = (0..40800)
            .flat_map(|i| {
                (((i as f32 * std::f32::consts::TAU / 240.0).sin() * 12000.0) as i16).to_le_bytes()
            })
            .collect();
        let mut tempo = SpeechTempo::default();
        let mut output = Vec::new();
        for packet in input.chunks(1366) {
            output.extend(tempo.process(packet, false));
        }
        output.extend(tempo.process(&[], true));
        assert_eq!(output.len(), 48000 * 2);
        assert_eq!(output, SpeechTempo::default().process(&input, true));
        let samples: Vec<_> = output
            .chunks_exact(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect();
        let periods = samples.windows(2).filter(|w| w[0] <= 0 && w[1] > 0).count();
        assert!((198..=201).contains(&periods));
    }
}
