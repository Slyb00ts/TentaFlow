// ============ File: speakers.rs - Name the one speaker of a stretch of speech where Teams' own signals prove it. ============
//
// Teams mixes every voice into one track and gives two signals about it: which
// numbered sources are in the mix right now, and whose tile is lit as speaking.
// A source is exact in time but has no name. A light has the name, but it comes
// on late and stays on over the words of whoever speaks next, and somebody
// without a tile never lights one. So a light only teaches whose a source is,
// from a stretch where that source was the only voice, and the source then names
// the speech. Overlapping speech, a change of speaker, a gap in the signals and
// a call that reports no sources all leave the speech without a name.

use std::collections::HashMap;

/// A tile is dark at the latest this long after its participant went quiet.
const LIGHT_HOLD_MS: u64 = 1_500;
/// How long a source stays reported after its last sound (`CSRC_FRESH_MS` in
/// `browser_inject.js`). Ticks further apart may have missed a voice.
const SOURCE_FRESH_MS: u64 = 350;
/// The ticks `SOURCE_FRESH_MS` takes: at either end of a segment the neighbour's
/// source still shows, or already does.
const EDGE_TICKS: usize = 5;
/// Ticks in a row that must show the same name for a source.
const NAME_TICKS: u32 = 3;

/// One look at the page. The page looks every 80 ms.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Tick {
    /// Milliseconds on the page's clock.
    pub at: u64,
    pub sources: Vec<u32>,
    /// Names on the lit tiles; empty for a tile whose name is not readable.
    pub lit: Vec<String>,
}

/// What the signals of this call have shown so far.
#[derive(Default)]
pub struct Speakers {
    /// The name Teams showed for a source, and in how many ticks in a row.
    names: HashMap<u32, (String, u32)>,
    /// The only source heard lately, and since when there has been no other.
    alone: Option<(u32, u64)>,
    last_at: u64,
}

impl Speakers {
    /// Learns whose a source is from the moments that leave no doubt: it has
    /// been the only voice for longer than another speaker's light can stay on,
    /// and one tile is lit. A different name starts the proof from nothing.
    pub fn observe(&mut self, tick: &Tick) {
        if tick.at < self.last_at {
            // The page was loaded again, with a new clock and new sources.
            *self = Self::default();
        }
        if tick.at - self.last_at > SOURCE_FRESH_MS {
            self.alone = None;
        }
        self.last_at = tick.at;
        if tick.sources.is_empty() {
            return;
        }
        let [source] = tick.sources[..] else {
            self.alone = None;
            return;
        };
        let since = match self.alone {
            Some((known, since)) if known == source => since,
            _ => tick.at,
        };
        self.alone = Some((source, since));
        let [name] = &tick.lit[..] else {
            return;
        };
        if name.is_empty() || tick.at - since < LIGHT_HOLD_MS {
            return;
        }
        match self.names.get_mut(&source) {
            Some((known, ticks)) if known == name => *ticks = ticks.saturating_add(1),
            _ => {
                self.names.insert(source, (name.clone(), 1));
            }
        }
    }

    /// The name of the one participant who spoke, given the ticks of every
    /// chunk with speech in it.
    pub fn speaker(&self, speech: &[Vec<Tick>]) -> Option<String> {
        let ticks: Vec<&Tick> = speech.iter().flatten().collect();
        let mut alone: HashMap<u32, usize> = HashMap::new();
        for tick in &ticks {
            if let [source] = tick.sources[..] {
                *alone.entry(source).or_default() += 1;
            }
        }
        let (source, own) = alone
            .into_iter()
            .find(|(_, count)| count * 2 > ticks.len())?;
        let other = |tick: &Tick| tick.sources.iter().any(|s| *s != source);
        let tail = ticks.len().saturating_sub(EDGE_TICKS);
        let overlapped = (EDGE_TICKS..tail).any(|i| other(ticks[i]));
        // A source shows for longer than it sounds, so a remark can be shorter
        // than the words of the next speaker at the end of the segment.
        let next = ticks[tail..].iter().filter(|tick| other(tick)).count();
        let outweighed = next > 0 && own <= next + EDGE_TICKS;
        if overlapped || outweighed || !throughout(speech, source) {
            return None;
        }
        self.names
            .get(&source)
            .filter(|(_, ticks)| *ticks >= NAME_TICKS)
            .map(|(name, _)| name.clone())
    }
}

/// The sources heard in a chunk, with the ticks of each, the most present first.
pub fn voices(ticks: &[Tick]) -> Vec<(u32, usize)> {
    let mut voices: Vec<(u32, usize)> = Vec::new();
    for source in ticks.iter().flat_map(|tick| &tick.sources) {
        match voices.iter_mut().find(|(known, _)| known == source) {
            Some((_, count)) => *count += 1,
            None => voices.push((*source, 1)),
        }
    }
    voices.sort_by(|a, b| b.1.cmp(&a.1));
    voices
}

/// Whether the source was heard throughout the speech. A single chunk may go
/// without: the first can hold little but silence, and a busy page skips a look
/// now and then.
fn throughout(speech: &[Vec<Tick>], source: u32) -> bool {
    let missing = |chunk: &Vec<Tick>| !chunk.iter().any(|tick| tick.sources.contains(&source));
    !speech.windows(2).any(|pair| pair.iter().all(missing))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds the call with stretches of (milliseconds, sources, lit names) and
    /// returns the ticks of the last `speech` of them, a list per 250 ms chunk.
    fn heard(
        speakers: &mut Speakers,
        stretches: &[(u64, &[u32], &[&str])],
        speech: usize,
    ) -> Vec<Vec<Tick>> {
        let mut at = speakers.last_at;
        let mut chunks: Vec<Vec<Tick>> = Vec::new();
        for (i, (length, sources, lit)) in stretches.iter().enumerate() {
            let end = at + length;
            if i == stretches.len() - speech {
                chunks.clear();
            }
            while at < end {
                at += 80;
                let tick = Tick {
                    at,
                    sources: sources.to_vec(),
                    lit: lit.iter().map(|name| name.to_string()).collect(),
                };
                speakers.observe(&tick);
                if chunks.last().is_none_or(|chunk| chunk.len() == 3) {
                    chunks.push(Vec::new());
                }
                chunks.last_mut().unwrap().push(tick);
            }
        }
        chunks
    }

    /// A call in which Teams has shown that source 1 is Ala and source 2 is Jan.
    fn introduced() -> Speakers {
        let mut speakers = Speakers::default();
        heard(
            &mut speakers,
            &[
                (3000, &[1], &["Ala"]),
                (2000, &[], &[]),
                (3000, &[2], &["Jan"]),
                (2000, &[], &[]),
            ],
            1,
        );
        speakers
    }

    #[test]
    fn one_voice_throughout_the_speech_is_named() {
        let mut call = introduced();
        // The light is still dark, and the previous speaker's one still on.
        let speech = heard(&mut call, &[(400, &[1], &["Jan"]), (500, &[1], &[])], 2);
        assert_eq!(call.speaker(&speech).as_deref(), Some("Ala"));
        let turn = [(300, &[1, 2][..], &["Jan"][..]), (2000, &[1], &["Ala"])];
        let speech = heard(&mut call, &turn, 2);
        assert_eq!(call.speaker(&speech).as_deref(), Some("Ala"));
    }

    #[test]
    fn doubt_leaves_the_speech_without_a_name() {
        let doubtful: [&[(u64, &[u32], &[&str])]; 5] = [
            // Two at once, and a short remark into somebody's speech.
            &[(3000, &[1, 2], &["Ala", "Jan"])],
            &[
                (1500, &[1], &["Ala"]),
                (400, &[1, 2], &["Ala"]),
                (1500, &[1], &["Ala"]),
            ],
            // A change of speaker.
            &[(1500, &[1], &["Ala"]), (1500, &[2], &["Jan"])],
            // A word, and the next speaker right behind it.
            &[(480, &[1], &["Ala"]), (400, &[1, 2], &["Ala"])],
            // A voice Teams never showed a name for.
            &[(1000, &[3], &["Jan"]), (1000, &[3], &[])],
        ];
        for stretches in doubtful {
            let mut call = introduced();
            let speech = heard(&mut call, stretches, stretches.len());
            assert_eq!(call.speaker(&speech), None, "{stretches:?}");
        }
        let mut call = introduced();
        let mut speech = heard(&mut call, &[(2000, &[1], &["Ala"])], 1);
        speech[3].clear();
        speech[4].clear();
        assert_eq!(call.speaker(&speech), None);
        assert_eq!(call.speaker(&[]), None);
    }

    #[test]
    fn a_source_loses_its_name_when_teams_shows_another() {
        let mut call = introduced();
        let speech = heard(
            &mut call,
            &[(1600, &[1], &["Ala"]), (160, &[1], &["Ewa"])],
            2,
        );
        assert_eq!(call.speaker(&speech), None);
        let speech = heard(&mut call, &[(2000, &[1], &["Ewa"])], 1);
        assert_eq!(call.speaker(&speech).as_deref(), Some("Ewa"));
    }

    #[test]
    fn a_light_without_a_source_never_names_the_speech() {
        // What the page shows is the same whether Ala said all of it or somebody
        // else spoke under a light she left on, before her or in between.
        let lights: [&[(u64, &[u32], &[&str])]; 3] = [
            &[(4000, &[], &["Ala"])],
            &[(480, &[], &[]), (2000, &[], &["Ala"])],
            &[
                (480, &[], &["Jan"]),
                (400, &[], &["Jan", "Ala"]),
                (2000, &[], &["Ala"]),
            ],
        ];
        for stretches in lights {
            // In a call that never reported sources, and in one that stopped.
            for mut call in [Speakers::default(), introduced()] {
                heard(&mut call, &[(20_000, &[], &[])], 1);
                let speech = heard(&mut call, stretches, stretches.len());
                assert_eq!(call.speaker(&speech), None, "{stretches:?}");
            }
        }
    }
}
