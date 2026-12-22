// ============ File: measure.rs - Measure whole-message protection from local annotations without exporting text. ============

use anyhow::{anyhow, ensure, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::ExitCode;
use tentaflow_privacy::{
    markers, Detector, MarkerScope, Mode, ProtectedText, Reader, MASK, PROFILE, REVISION,
};
use zeroize::Zeroizing;

#[derive(Default)]
struct Counts {
    total: u64,
    positive: u64,
    review: u64,
    blocked: u64,
    missed: u64,
    outside: u64,
    mismatch: u64,
    complete: u64,
    correct: u64,
    pending_positive: u64,
}

fn annotated(text: &str, data: &Value) -> Result<Vec<bool>> {
    let offsets: Vec<_> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    let mut expected = vec![false; text.len()];
    let mut cursor = 0;
    for span in data.as_array().ok_or_else(|| anyhow!("missing spans"))? {
        let span = span.as_array().ok_or_else(|| anyhow!("invalid span"))?;
        ensure!(matches!(span.len(), 2 | 3), "invalid span");
        let index = |part: &Value| {
            part.as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| offsets.get(i))
                .copied()
                .ok_or_else(|| anyhow!("invalid index"))
        };
        let start = index(&span[0])?;
        let end = index(&span[1])?;
        ensure!(
            cursor <= start && start < end && !text[start..end].trim().is_empty(),
            "invalid boundaries"
        );
        expected[start..end].fill(true);
        cursor = end;
    }
    Ok(expected)
}

#[derive(Default)]
struct Verdict {
    missed: bool,
    outside: bool,
    mismatch: bool,
}

impl Verdict {
    fn check(
        &mut self,
        text: &str,
        expected: &[bool],
        output: &ProtectedText,
        mode: Mode,
    ) -> Result<()> {
        let mut covered = vec![false; text.len()];
        let mut values = BTreeMap::new();
        let mut cursor = 0;
        let mut tail = output.text.as_str();
        for change in &output.replacements {
            ensure!(
                cursor <= change.start
                    && change.start < change.end
                    && change.end <= text.len()
                    && text.is_char_boundary(change.start)
                    && text.is_char_boundary(change.end),
                "invalid returned offset"
            );
            let marker = change.marker.as_str();
            let original = &text[change.start..change.end];
            match mode {
                Mode::Pseudonymize => {
                    ensure!(
                        markers(marker).next() == Some(marker) && !text.contains(marker),
                        "invalid marker"
                    );
                    if let Some(previous) = values.insert(marker, original) {
                        ensure!(previous == original, "inconsistent assignment");
                    }
                }
                Mode::Anonymize => ensure!(marker == MASK, "unexpected mask"),
            }
            // Compare every untouched byte, including whitespace, combining marks and line endings.
            tail = tail
                .strip_prefix(&text[cursor..change.start])
                .and_then(|rest| rest.strip_prefix(marker))
                .ok_or_else(|| anyhow!("unexpected edit"))?;
            covered[change.start..change.end].fill(true);
            cursor = change.end;
        }
        ensure!(tail == &text[cursor..], "unexpected suffix");
        self.missed |= text
            .char_indices()
            .any(|(i, ch)| expected[i] && !covered[i] && !ch.is_whitespace());
        self.outside |= covered
            .iter()
            .zip(expected)
            .any(|(changed, allowed)| *changed && !allowed);
        Ok(())
    }
}

impl Counts {
    fn observe(&mut self, reader: &mut Reader<'_>, record: &Value) -> Result<()> {
        let text = record["text"]
            .as_str()
            .ok_or_else(|| anyhow!("missing text"))?;
        ensure!(!text.is_empty(), "empty message");
        let expected = annotated(text, &record["spans"])?;
        let positive = expected.iter().any(|flag| *flag);
        self.total += 1;
        self.positive += u64::from(positive);
        let scan = match reader.scan(text) {
            Ok(scan) if scan.review_reason().is_none() => scan,
            Ok(_) => {
                self.review += 1;
                self.pending_positive += u64::from(positive);
                return Ok(());
            }
            Err(_) => {
                self.blocked += 1;
                self.pending_positive += u64::from(positive);
                return Ok(());
            }
        };
        let scope = MarkerScope::new()?;
        let mut verdict = Verdict::default();
        for mode in [Mode::Pseudonymize, Mode::Anonymize] {
            let protected = scan.transform(text, mode, &scope)?;
            verdict.mismatch |= verdict.check(text, &expected, &protected, mode).is_err();
        }
        self.missed += u64::from(verdict.missed);
        self.outside += u64::from(verdict.outside);
        self.mismatch += u64::from(verdict.mismatch);
        let complete = !verdict.missed && !verdict.mismatch;
        self.complete += u64::from(positive && complete);
        self.correct += u64::from(complete && !verdict.outside);
        Ok(())
    }

    fn report(self) -> ExitCode {
        let failures = self.positive - self.complete;
        let unchanged = self.outside == 0 && self.mismatch == 0;
        let passed = self.positive > 0 && failures <= self.positive / 200 && unchanged;
        let coverage =
            (self.positive > 0).then(|| 100.0 * self.complete as f64 / self.positive as f64);
        println!(
            "{}",
            json!({
                "profile": PROFILE, "revision": REVISION, "modes": ["pseudonymize","anonymize"],
                "total": self.total,"positive": self.positive,"negative": self.total-self.positive,
                "auto": self.total-self.blocked-self.review,"review":self.review,"blocked":self.blocked,
                "positive_not_automatic": self.pending_positive,
                "negative_not_automatic": self.blocked+self.review-self.pending_positive,
                "complete_auto_positive":self.complete,"correct_auto":self.correct,"failures":failures,
                "allowed_failures":self.positive/200, "coverage_percent":coverage,
                "actual_mismatch":self.mismatch,"missed":self.missed,"outside_pii":self.outside,
                "integrity_pass":unchanged,"observed_threshold_pass":passed,
            })
        );
        if passed {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

fn main() -> Result<ExitCode> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ensure!(
        args.len() == 3,
        "expected MODEL_DIRECTORY ONNXRUNTIME_LIBRARY ANNOTATIONS_JSONL"
    );
    let file = std::fs::File::open(&args[2])?;
    let mut lines = BufReader::new(file);
    let detector = Detector::load(Path::new(&args[0]), Path::new(&args[1]))?;
    let mut reader = detector.reader();
    let mut counts = Counts::default();
    const LINE_LIMIT: u64 = 16 * 1024 * 1024;
    loop {
        let mut line = Zeroizing::new(String::new());
        let bytes = lines.by_ref().take(LINE_LIMIT + 1).read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        let index = counts.total + 1;
        ensure!(
            bytes as u64 <= LINE_LIMIT,
            "record {index} exceeds annotation size limit"
        );
        let data: Value =
            serde_json::from_str(&line).map_err(|_| anyhow!("invalid JSON at record {index}"))?;
        counts
            .observe(&mut reader, &data)
            .map_err(|_| anyhow!("invalid record or transformation at record {index}"))?;
    }
    ensure!(counts.total > 0, "empty dataset");
    Ok(counts.report())
}
