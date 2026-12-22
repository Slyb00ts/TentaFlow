// ============ File: scan/mod.rs - Combine exact form fields with local inference while preserving original byte boundaries. ============

mod address;
mod contacts;
mod fields;
mod layout;
mod names;
mod second;
mod text;
mod things;

use super::{decode, Reader, Span, Word};
use address::{address_tails, push_address};
use anyhow::{ensure, Result};
use contacts::{extensions, public_units, shared_lines, whole_groups, whole_number};
use fields::{fields, sensitive};
use layout::{homes, undecided_town, Cell, Layout, CITIES};
use names::{
    may_be_name, name_runs, name_shaped, names_only, opens_sentence, repeated_people,
    second_spellings, strength, tails, Candidates, Support, NAME_WORD, PUBLIC_NAME,
};
use regex::Regex;
use second::SecondReading;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use text::{boundary, person, plain_letter, plain_spaces, reading, whole_word, Coverage};
use things::{contextual, ADDRESS_WORD};

impl Span {
    fn person(start: usize, end: usize) -> Self {
        Self {
            start,
            end,
            category: "PERSON_NAME".to_owned(),
        }
    }
}

pub const PROFILE: &str = "pl-documents-2026-12.10";

#[derive(Clone, Default)]
pub struct Scan {
    pub(crate) spans: Vec<Span>,
    pub(crate) review: Option<&'static str>,
    pub(crate) fingerprint: [u8; 32],
}

impl Scan {
    pub fn field(text: &str, category: &str) -> Self {
        let spans = if text.is_empty() {
            vec![]
        } else {
            vec![Span {
                start: 0,
                end: text.len(),
                category: category.to_owned(),
            }]
        };
        Self {
            spans,
            review: None,
            fingerprint: fingerprint(text),
        }
    }

    pub fn categories(&self) -> BTreeSet<&str> {
        self.spans.iter().map(|s| s.category.as_str()).collect()
    }
    pub fn ranges(&self) -> &[Span] {
        &self.spans
    }
    pub fn review_reason(&self) -> Option<&'static str> {
        self.review
    }
}

fn expression(pattern: &str) -> Regex {
    Regex::new(pattern).expect("invalid data protection rule")
}

// A capital may recur inside one name, and a Polish ending may follow an apostrophe.
static INFLECTED: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"\b(?i:dla|dotyczy|od|podpisu|wniosek|zaświadczenie dla|pana|pani|panem|panią|imieniu|udziałem)\s+(\p{Lu}[\p{Ll}\pM]*(?:['’ʼ‐‑-]?\p{Lu}?[\p{Ll}\pM]+)+ (?:(?:de(?: la)?|von|van(?: de[nr])?|da|du|das|do|dos|del|di|ibn|bin|al) )?(?:d['’ʼ])?\p{Lu}[\p{Ll}\pM]*(?:['’ʼ‐‑-]?\p{Lu}?[\p{Ll}\pM]+)+)",
    )
});
// "Noura bin Rashid al-Falasi": the word between the names of a child and of a father names nothing else.
static CHILD_OF: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"\b(\p{Lu}[\pL\pM'’ʼ‐‑-]+ (?:bin|bint|binti|ibn|ben)(?: (?:(?:bin|bint|binti|ibn|al|el) )?(?:\p{Ll}{2,3}-)?\p{Lu}[\pL\pM'’ʼ‐‑-]+){1,3})",
    )
});
static PERSON_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^\s+(?:de|de la|di|van|van der|von|du|del|della|bin|al|da|dos|e|el|ibn|bint|y)\s+$",
    )
});

fn combine(text: &str, layout: &Layout, scan: &mut Scan) -> Result<Vec<(usize, usize)>> {
    let mut labelled = Scan::default();
    std::mem::swap(&mut labelled.spans, &mut scan.spans);
    // The model does not see where a program ends a value.
    let closed = |cell: &Cell| Some((cell.start, cell.closed?));
    let values: Vec<_> = layout.cells.iter().filter_map(closed).collect();
    for span in &mut labelled.spans {
        let next = values.partition_point(|&(start, _)| start <= span.start);
        if let Some(&(_, end)) = values[..next].last().filter(|&&(_, end)| span.start < end) {
            span.end = span.end.min(end);
        }
    }
    names_only(text, &mut labelled.spans);
    let models = labelled.spans.len();
    let uncertain = fields(text, layout, &mut labelled);
    let mut ruled = labelled.spans.split_off(models);
    names_only(text, &mut ruled);
    labelled.spans.append(&mut ruled);
    let things = Coverage::of(layout.things.clone());
    repeated_people(text, &things, &mut labelled.spans)?;
    second_spellings(text, &mut labelled.spans);
    homes(text, &layout.cells, &mut labelled.spans);
    whole_groups(text, &mut labelled.spans);
    extensions(text, &mut labelled.spans);
    address_tails(text, &mut labelled.spans);
    let mut streets: Vec<_> = labelled.spans[models..]
        .iter()
        .filter(|s| s.category == "POSTAL_ADDRESS")
        .map(|s| (s.start, s.end))
        .collect();
    streets.sort_unstable();
    streets.dedup_by(|next, last| {
        let inside = next.0 < last.1;
        last.1 = last.1.max(if inside { next.1 } else { 0 });
        inside
    });
    let address = Coverage(streets.clone());
    for span in labelled.spans.iter_mut().filter(|s| person(&s.category)) {
        (span.start, span.end) = whole_word(text, span.start, span.end);
        // "Ben-Ami's shift": the English ending is not a part of the name.
        let name = &text[span.start..span.end];
        span.end -= name.len() - name.trim_end_matches("'s").trim_end_matches("’s").len();
    }
    for span in labelled
        .spans
        .iter_mut()
        .filter(|s| s.category == "PHONE_NUMBER")
    {
        (span.start, span.end) = whole_number(text, span.start, span.end);
    }
    // The rule knows the street to the byte, but only the model may have seen the town before it.
    let mut index = 0;
    let mut beyond = vec![];
    labelled.spans.retain(|s| {
        let model = index < models;
        index += 1;
        if !model || s.category != "POSTAL_ADDRESS" || !address.overlaps(s.start, s.end) {
            return true;
        }
        let mut at = s.start;
        for &(start, end) in &streets[streets.partition_point(|r| r.1 <= s.start)..] {
            if start >= s.end {
                break;
            }
            if at < start {
                push_address(text, at, start, &s.category, &mut beyond);
            }
            at = at.max(end);
        }
        if at < s.end {
            push_address(text, at, s.end, &s.category, &mut beyond);
        }
        false
    });
    labelled.spans.extend(beyond.into_iter().filter(|s| {
        let value = &text[s.start..s.end];
        CITIES.contains(value)
            || (value.contains(|c: char| c.is_ascii_digit())
                && (value.starts_with(|c: char| c.is_ascii_digit())
                    || value.contains(char::is_uppercase)
                    || ADDRESS_WORD.is_match(value)))
    }));
    public_units(text, &mut labelled.spans);
    shared_lines(text, &mut labelled.spans);
    if scan.review == Some("sensitive_context") {
        let known = |s: &&Span| person(&s.category) || s.category == "PHONE_NUMBER";
        let names = Coverage::new(labelled.spans.iter().filter(known));
        let mut ambiguous = labelled
            .spans
            .iter()
            .filter(|s| sensitive(&s.category))
            .peekable();
        if ambiguous.peek().is_some() && ambiguous.all(|s| names.contains(s.start, s.end)) {
            scan.review = None;
        }
    }
    if let Some(reason) = labelled.review {
        scan.review.get_or_insert(reason);
    }
    if labelled.spans.iter().any(|s| s.category == "AUTH_SECRET") {
        scan.review = Some("secret");
    }
    labelled
        .spans
        .sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
    for span in labelled.spans {
        if let Some(last) = scan.spans.last_mut() {
            if span.start < last.end {
                last.end = last.end.max(span.end);
                continue;
            }
            if person(&span.category) && person(&last.category) {
                let join = &text[last.end..span.start];
                if !join.contains(['\t', '\n', '\r']) && PERSON_SEPARATOR.is_match(join) {
                    last.end = span.end;
                    continue;
                }
            }
        }
        scan.spans.push(span);
    }
    if undecided_town(text, layout, &scan.spans) {
        scan.review.get_or_insert("uncertain_identity_field");
    }
    // Several rules may find the same value, so only the joined ranges count.
    ensure!(scan.spans.len() <= 65_536, "too many privacy ranges");
    Ok(uncertain)
}

pub(crate) fn fingerprint(text: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes()).into()
}

impl Reader<'_> {
    pub fn scan(&mut self, text: &str) -> Result<Scan> {
        let mut scan = match plain_spaces(text) {
            None => self.scan_plain(text)?,
            Some((view, offsets)) => {
                let mut scan = self.scan_plain(&view)?;
                for span in &mut scan.spans {
                    // A mark without a width behind the last letter is not a part of the value.
                    let last = view.floor_char_boundary(span.end - 1);
                    let width = |c: char| c.len_utf8();
                    let at = boundary(&offsets, last);
                    span.end = at + text[at..].chars().next().map_or(0, width);
                    span.start = boundary(&offsets, span.start);
                }
                scan
            }
        };
        scan.fingerprint = fingerprint(text);
        Ok(scan)
    }

    fn scan_plain(&mut self, text: &str) -> Result<Scan> {
        let mut scan = Scan::default();
        if text
            .chars()
            .any(|c| (c.is_control() && !c.is_whitespace()) || c == '\u{fffd}')
        {
            scan.review = Some("unreadable_text");
            return Ok(scan);
        }
        if !text.chars().any(char::is_alphanumeric) {
            return Ok(scan);
        }
        let mut candidates = Candidates::new();
        let mut words = self.classify(text)?;
        let classes = &self.detector.classes;
        let mut second = SecondReading {
            left: 32 + words.len() / 8,
            reader: self,
        };
        let mut ordinary = second.opening_nouns(text, &mut words)?;
        ordinary.extend(tails(text, &words));
        words
            .iter_mut()
            .filter(|w| ordinary.contains(&w.start))
            .for_each(Word::dismiss);
        for hit in decode(text, &words, classes) {
            let value = &text[hit.start..hit.end];
            if person(&hit.category) {
                candidates.add(hit.start, hit.end, strength(&words, hit.start, hit.end));
            } else if hit.category == "POSTAL_ADDRESS"
                && value.contains(' ')
                && name_shaped(value)
                && !CITIES.contains(value)
                && !PUBLIC_NAME.is_match(value.split(' ').next().unwrap_or(value))
            {
                // An address without a number may be a foreign name: "u Ji-hoon Park".
                candidates.add(hit.start, hit.end, Support::Doubtful);
            } else {
                contextual(text, &hit, &mut scan);
            }
        }
        for run in name_runs(text, &words, |at| opens_sentence(text, at)) {
            candidates.add(
                run.start,
                run.end,
                run.support.max(strength(&words, run.start, run.end)),
            );
        }
        // The model often misses a rare letter such as "Ț", yet knows the same name without the mark.
        let known = candidates.certain();
        let foreign = words.iter().any(|w| {
            let value = &text[w.start..w.end];
            value.chars().any(|c| plain_letter(c).is_some())
                && NAME_WORD.is_match(value)
                && !known.contains(w.start, w.end)
        });
        if let Some((copy, map)) = reading(text, foreign) {
            let mut words = second.reader.classify(&copy)?;
            words
                .iter_mut()
                .filter(|w| ordinary.contains(&boundary(&map, w.start)))
                .for_each(Word::dismiss);
            let hits = decode(&copy, &words, classes)
                .into_iter()
                .filter(|hit| person(&hit.category))
                .map(|hit| (hit.start, hit.end, Support::Certain));
            let runs = name_runs(&copy, &words, |at| opens_sentence(text, boundary(&map, at)))
                .into_iter()
                .map(|run| (run.start, run.end, run.support));
            for (start, end, support) in hits.chain(runs) {
                // Only the words around a small one have changed here, and a name is not written so.
                let small = copy[start..end].starts_with(char::is_lowercase);
                let support = if small {
                    Support::Doubtful
                } else {
                    support.max(strength(&words, start, end))
                };
                let (start, end) = (boundary(&map, start), boundary(&map, end));
                let value = text
                    .get(start..end)
                    .ok_or_else(|| anyhow::anyhow!("invalid normalized range"))?;
                // Without its marks a town or a brand may look like a name too, so ask once more.
                let changed = foreign && value.chars().any(|c| plain_letter(c).is_some());
                if !value.contains(['\n', '\r', '\t', ':']) {
                    let doubt = if changed { Support::Likely } else { support };
                    candidates.add(start, end, support.max(doubt));
                }
            }
        }
        // A preposition such as "dla" before the words speaks for a person as well.
        let inflected = INFLECTED.captures_iter(text);
        for name in inflected
            .chain(CHILD_OF.captures_iter(text))
            .filter_map(|c| c.get(1))
        {
            if may_be_name(name.as_str()) {
                candidates.add(name.start(), name.end(), Support::Likely);
            }
        }
        let layout = Layout::of(text);
        for &(start, end) in &layout.people {
            if !name_shaped(&text[start..end]) {
                candidates.add(start, end, Support::Doubtful);
            }
        }
        let unresolved = second.reconsider(text, &layout, candidates, &mut scan)?;
        let uncertain = combine(text, &layout, &mut scan)?;
        scan.spans = second.join_surnames(text, std::mem::take(&mut scan.spans))?;
        let known = Coverage::new(scan.spans.iter());
        if unresolved
            .iter()
            .any(|&(start, end)| !known.overlaps(start, end))
        {
            scan.review.get_or_insert("uncertain_identity_field");
        }
        for (start, end) in uncertain {
            if !second.names_thing(&text[start..end])? {
                scan.review.get_or_insert("uncertain_identity_field");
                break;
            }
        }
        Ok(scan)
    }
}

#[cfg(test)]
mod tests;
