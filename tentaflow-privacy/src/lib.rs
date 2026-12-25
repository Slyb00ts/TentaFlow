// ============ File: lib.rs - Run the pinned local classifier and return ranges into the unchanged UTF-8 input. ============

pub mod structured;
mod transform;
pub use transform::{
    exact_markers, markers, restore_visible, restore_visible_from, MarkerScope, Mode,
    ProtectedText, Replacement, MASK,
};
mod scan;
mod turns;
use anyhow::{bail, ensure, Context, Result};
use ort::{session::Session, value::Tensor};
use regex::Regex;
pub use scan::{Scan, PROFILE};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;
use tokenizers::{Encoding, PostProcessor, Tokenizer, TruncationDirection};
use turns::{Share, Turns};

pub const REPOSITORY: &str = "bardsai/eu-pii-anonimization-multilang-v2";
pub const REVISION: &str = "07a9a69b0d75c551f5f9450b290f864bfc7dfb51";
pub const FILES: [(&str, &str); 3] = [
    (
        "config.json",
        "94805ed3a9b851a0a5c49d85c4e2dada1fe57d84838cfca8cddfca5aa53acffa",
    ),
    (
        "tokenizer.json",
        "609d8f4c067cd3950f88594c5a802616cea245823836ef5848ee4fc40aab5b6f",
    ),
    (
        "onnx/model_quantized.onnx",
        "1ee975af537a3ae507769703c03fc83880cce7e2706bc6d2dc1fd9db861acfa1",
    ),
];

fn verified(root: &Path, (name, digest): (&str, &str)) -> Result<Vec<u8>> {
    let path = root.join(name);
    ensure!(
        path.metadata()?.len() <= 320 * 1024 * 1024,
        "oversized PII model file"
    );
    let bytes = std::fs::read(path)?;
    ensure!(
        hex::encode(Sha256::digest(&bytes)) == digest,
        "PII model integrity failure for {name}"
    );
    Ok(bytes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub category: String,
}

/// Class distribution of one visible word, averaged over its tokens in every window that saw it.
#[derive(Clone)]
pub(crate) struct Word {
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// Mass of the person classes. It can be far above every other class while "outside" still leads.
    pub(crate) person: f32,
    /// Strongest class that names something other than a person.
    pub(crate) rival: f32,
    /// Mass of a role or a title.
    pub(crate) role: f32,
    /// Mass of ordinary text.
    pub(crate) other: f32,
    scores: Vec<f32>,
    begins: bool,
}

impl Word {
    fn new(start: usize, end: usize, scores: Vec<f32>, begins: bool, classes: &[String]) -> Self {
        let (mut person, mut rival, mut role, mut other) = (0., 0., 0., 0.);
        for (class, &p) in classes.iter().zip(&scores) {
            match class.as_str() {
                "PERSON_NAME" | "PERSON_ALIAS" => person += p,
                "ORGANIZATION_NAME" | "LOCATION" | "POSTAL_ADDRESS" | "PROPER_NAME"
                | "DOCUMENT_REFERENCE" => rival = p.max(rival),
                "PERSON_ROLE_OR_TITLE" => {
                    role = p;
                    rival = p.max(rival);
                }
                "O" => other = p,
                _ => {}
            }
        }
        Self {
            start,
            end,
            person,
            rival,
            role,
            other,
            scores,
            begins,
        }
    }

    /// Takes over the evidence of another reading of the same word when it shows a person better.
    pub(crate) fn improve(&mut self, other: &Word) {
        if other.person > self.person {
            let (start, end) = (self.start, self.end);
            *self = Self {
                start,
                end,
                ..other.clone()
            };
        }
    }

    /// Reads the word as ordinary text after its context has shown that it is no part of a name.
    pub(crate) fn dismiss(&mut self) {
        (self.person, self.rival, self.role, self.other) = (0., 0., 0., 1.);
        self.scores.fill(0.);
        // Ordinary text is always the last class.
        if let Some(outside) = self.scores.last_mut() {
            *outside = 1.;
        }
    }
}

pub struct Detector {
    tokenizer: Tokenizer,
    session: Turns<Session>,
    inputs: Vec<String>,
    groups: Vec<(usize, bool)>,
    classes: Vec<String>,
}

/// One caller of the shared model. Everyone who reads at the same time gets as much of its time.
pub struct Reader<'a> {
    detector: &'a Detector,
    session: Share<'a, Session>,
}

static WORDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[^,;|\s"<>()\[\]{}*^]+"#).expect("word expression"));

// "Asante/kadry" is a person and a department, so every word beside the slash has its own meaning.
static PAIR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\pL\pM'’ʼ-]{2,}(?:/[\pL\pM'’ʼ-]{2,})+$").expect("word expression")
});

// Truncation set on the tokenizer itself stops reading soon after the first window, so the rest of a long
// text would never reach the model. Encode all of it first and split it here.
fn windows(tokenizer: &Tokenizer, text: &str) -> Result<Encoding> {
    const LENGTH: usize = 512;
    const SHARED: usize = 128;
    let failed = |_| anyhow::anyhow!("PII tokenization failed");
    let mut encoded = tokenizer.encode(text, false).map_err(failed)?;
    let special = tokenizer
        .get_post_processor()
        .map_or(0, |p| p.added_tokens(false));
    ensure!(special + SHARED < LENGTH, "invalid tokenizer window");
    encoded.truncate(LENGTH - special, SHARED, TruncationDirection::Right);
    tokenizer.post_process(encoded, None, true).map_err(failed)
}

/// Where the visible part of a token begins, or nothing for a token of white space alone.
fn visible(text: &str, (start, end): (usize, usize)) -> Result<Option<usize>> {
    if start >= end {
        return Ok(None);
    }
    let piece = text
        .get(start..end)
        .context("invalid UTF-8 token offsets")?;
    let start = end - piece.trim_start().len();
    Ok((start < end).then_some(start))
}

/// Whether a window has no visible token. A range that does not fit the text is not one of those.
fn blank(text: &str, offsets: &[(usize, usize)]) -> bool {
    offsets
        .iter()
        .all(|&range| matches!(visible(text, range), Ok(None)))
}

impl Detector {
    pub fn load(root: &Path, library: &Path) -> Result<Self> {
        // Both weights and tokenizer are deserialized from the verified bytes, never by reopening the path.
        let config: serde_json::Value = serde_json::from_slice(&verified(root, FILES[0])?)?;
        let labels: BTreeMap<String, String> = serde_json::from_value(config["id2label"].clone())?;
        let mut classes: Vec<String> = labels
            .values()
            .filter_map(|s| s.split_once('-').map(|(_, x)| x.to_owned()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        classes.push("O".into());
        let mut groups = Vec::new();
        for n in 0..labels.len() {
            let label = labels
                .get(&n.to_string())
                .context("incomplete label table")?;
            let class = label.split_once('-').map_or(label.as_str(), |(_, v)| v);
            let k = classes
                .iter()
                .position(|v| v == class)
                .context("unknown label")?;
            groups.push((k, label.starts_with("B-") || label.starts_with("S-")));
        }
        let mut tokenizer = Tokenizer::from_bytes(verified(root, FILES[1])?)
            .map_err(|_| anyhow::anyhow!("could not load the PII tokenizer"))?;
        tokenizer.with_padding(None);
        tokenizer
            .with_truncation(None)
            .map_err(|_| anyhow::anyhow!("invalid tokenizer window"))?;
        ort::init_from(library)?.commit();
        let mut builder = Session::builder()?
            .with_intra_threads(4)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let session = builder.commit_from_memory(&verified(root, FILES[2])?)?;
        let inputs: Vec<_> = session
            .inputs()
            .iter()
            .map(|i| i.name().to_owned())
            .collect();
        ensure!(
            inputs.iter().all(|name| matches!(
                name.as_str(),
                "input_ids" | "attention_mask" | "token_type_ids"
            )),
            "unsupported PII model inputs"
        );
        Ok(Self {
            tokenizer,
            session: Turns::new(session),
            inputs,
            groups,
            classes,
        })
    }

    pub fn reader(&self) -> Reader<'_> {
        Reader {
            detector: self,
            session: self.session.share(),
        }
    }
}

impl Reader<'_> {
    pub(crate) fn classify(&mut self, text: &str) -> Result<Vec<Word>> {
        let Detector {
            tokenizer,
            inputs,
            groups,
            classes,
            ..
        } = self.detector;
        ensure!(
            text.len() <= 1024 * 1024,
            "text must be partitioned before classification"
        );
        if text.trim().is_empty() {
            return Ok(vec![]);
        }
        let encoded = windows(tokenizer, text)?;
        let mut words = Vec::new();
        for m in WORDS.find_iter(text) {
            let raw = m.as_str();
            let trimmed = raw.trim_start_matches(['\'', '«', '„', '“', '”']);
            let start = m.end() - trimmed.len();
            let end = start
                + trimmed
                    .trim_end_matches(['\'', '»', '“', '”', '.', ',', ';', ':', '!', '?'])
                    .len();
            let word = &text[start..end];
            let pair = PAIR.is_match(word);
            let mut at = start;
            for part in word.split(|c| c == '/' && pair) {
                if !part.is_empty() {
                    words.push((
                        at,
                        at + part.len(),
                        vec![0_f32; classes.len()],
                        usize::MAX,
                        0_f32,
                        0_u32,
                    ));
                }
                at += part.len() + 1;
            }
        }
        let mut visited = 0;
        for batch in std::iter::once(&encoded).chain(encoded.get_overflowing().iter()) {
            // Converted documents hold long gaps, and nothing below reads what the model says of one.
            if blank(text, batch.get_offsets()) {
                continue;
            }
            let n = batch.len();
            let mut tensors = Vec::new();
            for name in inputs {
                let data = match name.as_str() {
                    "input_ids" => batch.get_ids(),
                    "attention_mask" => batch.get_attention_mask(),
                    "token_type_ids" => batch.get_type_ids(),
                    _ => bail!("unexpected classifier input"),
                };
                let tensor = Tensor::<i64>::from_array((
                    [1, n],
                    data.iter().map(|&v| i64::from(v)).collect::<Vec<_>>(),
                ))?;
                tensors.push((name.as_str(), tensor));
            }
            let width = groups.len();
            // The model is held for one window only: others may read between any two of them.
            let logits = self.session.run(|session| {
                let output = session.run(tensors)?;
                let (shape, logits) = output[0].try_extract_tensor::<f32>()?;
                ensure!(
                    **shape == [1, n as i64, width as i64],
                    "invalid PII classifier result"
                );
                Ok(logits.to_vec())
            })?;
            ensure!(
                logits.iter().all(|x| x.is_finite()),
                "invalid PII classifier result"
            );
            for (&range, scores) in batch.get_offsets().iter().zip(logits.chunks_exact(width)) {
                let Some(start) = visible(text, range)? else {
                    continue;
                };
                visited += 1;
                let index = words.partition_point(|w| w.1 <= start);
                let Some((a, _, sums, first, boundary, count)) = words.get_mut(index) else {
                    continue;
                };
                if start < *a {
                    continue;
                }
                let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let z = scores.iter().map(|s| (s - max).exp()).sum::<f32>();
                if start < *first {
                    *first = start;
                    *count = 0;
                    *boundary = 0.;
                }
                if start == *first {
                    *count += 1;
                }
                for (score, &(class, begin)) in scores.iter().zip(groups) {
                    let p = (score - max).exp() / z;
                    sums[class] += p;
                    if begin && *first == start {
                        *boundary += p;
                    }
                }
            }
        }
        ensure!(
            visited != 0 || !text.chars().any(char::is_alphanumeric),
            "empty PII classifier result"
        );
        Ok(words
            .into_iter()
            .filter(|w| w.5 != 0)
            .map(|(start, end, mut scores, _, boundary, count)| {
                let total: f32 = scores.iter().sum();
                scores.iter_mut().for_each(|p| *p /= total);
                let begins = 2. * boundary >= count as f32;
                Word::new(start, end, scores, begins, classes)
            })
            .collect())
    }
}

pub(crate) fn decode(text: &str, words: &[Word], classes: &[String]) -> Vec<Span> {
    let mut hits: Vec<Span> = vec![];
    for Word {
        start,
        end,
        scores,
        begins,
        ..
    } in words
    {
        let (start, end) = (*start, *end);
        let mut label = 0;
        for k in 1..scores.len() {
            if scores[k] > scores[label] {
                label = k;
            }
        }
        let kind = &classes[label];
        if kind == "O" {
            continue;
        }
        if let Some(last) = hits.last_mut() {
            if kind == &last.category
                && !begins
                && text[last.end..start]
                    .trim_matches([' ', ',', '-', '/', '.', '(', ')'])
                    .is_empty()
            {
                last.end = end;
                continue;
            }
        }
        hits.push(Span {
            start,
            end,
            category: kind.clone(),
        });
    }
    hits.retain(|span| {
        let part = &text[span.start..span.end];
        let digits = part.chars().filter(char::is_ascii_digit).count();
        match span.category.as_str() {
            "PERSON_IDENTIFIER"
            | "BANK_ACCOUNT_IDENTIFIER"
            | "PAYMENT_CARD"
            | "ACCOUNT_IDENTIFIER"
            | "DOCUMENT_IDENTIFIER"
            | "VEHICLE_IDENTIFIER" => digits >= 2,
            "PHONE_NUMBER" => digits >= 5,
            "IDENTIFYING_LINK" => part.contains('/') || part.contains('.'),
            _ => true,
        }
    });
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_reach_the_end_of_a_long_text() {
        let definition = r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],
            "normalizer":null,"pre_tokenizer":{"type":"Whitespace"},"post_processor":null,
            "decoder":null,"model":{"type":"WordLevel","vocab":{"[UNK]":0},"unk_token":"[UNK]"}}"#;
        let tokenizer = Tokenizer::from_bytes(definition).unwrap();
        let text = "Kowalski ".repeat(3000);
        let encoded = windows(&tokenizer, &text).unwrap();
        let mut read = 0;
        for window in std::iter::once(&encoded).chain(encoded.get_overflowing()) {
            assert!(window.len() <= 512);
            let offsets = window.get_offsets();
            assert!(offsets[0].0 <= read, "a gap between two windows");
            read = offsets[offsets.len() - 1].1;
        }
        assert_eq!(read, text.trim_end().len());
    }

    #[test]
    fn only_windows_of_white_space_skip_the_model() {
        // One token for every character, white space included.
        let definition = r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],
            "normalizer":null,"pre_tokenizer":{"type":"Split","pattern":{"Regex":"[\\s\\S]"},
            "behavior":"Isolated","invert":false},"post_processor":null,
            "decoder":null,"model":{"type":"WordLevel","vocab":{"[UNK]":0},"unk_token":"[UNK]"}}"#;
        let tokenizer = Tokenizer::from_bytes(definition).unwrap();
        let gap = " \u{a0}\t\n".repeat(400);
        let text = format!("Anna{gap}|{gap}Nowak");
        let encoded = windows(&tokenizer, &text).unwrap();
        let mut skipped = 0;
        for window in std::iter::once(&encoded).chain(encoded.get_overflowing()) {
            let offsets = window.get_offsets();
            let covered = &text[offsets[0].0..offsets[offsets.len() - 1].1];
            assert_eq!(blank(&text, offsets), covered.trim().is_empty());
            skipped += usize::from(blank(&text, offsets));
        }
        assert!(skipped > 0);
        // The first range cuts a letter in half, and only a window that is read refuses it.
        assert!(!blank("ą ", &[(1, 2), (2, 3)]));
    }
}
