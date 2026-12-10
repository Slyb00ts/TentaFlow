// ===== File: lexical.rs - word-level (BM25) sparse vectors for hybrid search =====
//
// Dense embeddings rank near-identical passages by topic, which is exactly what
// fails on text whose answer hangs on a literal: an article number, an amount,
// a rate in a table. A sparse vector over the passage's own words lets the
// backend find "12% minus kwota zmniejszająca podatek 3600 zł" by those words.
//
// The backend stores sparse vectors but keeps no corpus statistics, so the
// inverse document frequency is taken over the passages written TOGETHER (one
// document) and baked into the stored weights; a query then carries plain
// term weights. A term common to the whole document ("ustawy", "art") weighs
// little, a term two passages share weighs a lot - the property BM25 is used
// for - without a side table that a delete would have to keep in step.

use super::backend::SparseVector;
use std::collections::HashMap;

const K1: f32 = 1.2;
const B: f32 = 0.75;
/// Letters kept of a long word for its second, ending-free term: Polish
/// inflects the ending ("podatku", "podatkiem"), and a question rarely repeats
/// the case the passage used.
const STEM_CHARS: usize = 5;
/// Weight of the ending-free term relative to the exact word.
const STEM_WEIGHT: f32 = 0.5;

/// Weight a term of a passage's context line never falls below. Those terms
/// name the document and stand in every passage of it, so the per-document
/// IDF takes them to zero - and they are what tells two documents apart when
/// a question names one ("ustawa z 9 czerwca 2022 r.").
const CONTEXT_TERM_WEIGHT: f32 = 0.5;

/// Sparse vectors for the passages of one document, in order.
pub fn encode_passages(texts: &[&str]) -> Vec<SparseVector> {
    let counted: Vec<HashMap<u32, f32>> = texts.iter().map(|text| term_counts(text)).collect();
    let passages = counted.len() as f32;
    let mut containing: HashMap<u32, f32> = HashMap::new();
    for counts in &counted {
        for term in counts.keys() {
            *containing.entry(*term).or_default() += 1.0;
        }
    }
    let lengths: Vec<f32> = counted.iter().map(|c| c.values().sum()).collect();
    let average = (lengths.iter().sum::<f32>() / passages.max(1.0)).max(1.0);

    counted
        .iter()
        .zip(&lengths)
        .zip(texts)
        .map(|((counts, length), text)| {
            let context = crate::services::document::outline::context_of(text)
                .map(term_counts)
                .unwrap_or_default();
            let weighted = counts.iter().map(|(term, count)| {
                let df = containing[term];
                let idf = (1.0 + (passages - df + 0.5) / (df + 0.5)).ln();
                let tf = count * (K1 + 1.0) / (count + K1 * (1.0 - B + B * length / average));
                let floor = context.get(term).map_or(0.0, |count| CONTEXT_TERM_WEIGHT * count.min(1.0));
                (*term, (tf * idf).max(floor))
            });
            sorted(weighted.collect())
        })
        .collect()
}

/// The sparse vector of a question. Repeating a word in a question does not
/// make it more important, so every term counts at most once.
pub fn encode_query(text: &str) -> SparseVector {
    sorted(
        term_counts(text)
            .into_iter()
            .map(|(term, count)| (term, count.min(1.0)))
            .collect(),
    )
}

fn sorted(mut terms: Vec<(u32, f32)>) -> SparseVector {
    terms.retain(|(_, weight)| *weight > 0.0);
    terms.sort_by_key(|(term, _)| *term);
    SparseVector {
        indices: terms.iter().map(|(term, _)| *term).collect(),
        values: terms.iter().map(|(_, weight)| *weight).collect(),
    }
}

/// Occurrences per term. A word of more than `STEM_CHARS` letters also counts,
/// at `STEM_WEIGHT`, under its first letters; anything holding a digit stays
/// whole, because "30c" and "30ca" are different provisions.
fn term_counts(text: &str) -> HashMap<u32, f32> {
    let mut counts: HashMap<u32, f32> = HashMap::new();
    for word in words(text) {
        *counts.entry(term_id(&word)).or_default() += 1.0;
        let letters = word.chars().count();
        if letters > STEM_CHARS && !word.chars().any(|c| c.is_ascii_digit()) {
            let stem: String = word.chars().take(STEM_CHARS).collect();
            *counts.entry(term_id(&format!("{stem}*"))).or_default() += STEM_WEIGHT;
        }
    }
    counts
}

/// Lowercased words with Polish letters folded to ASCII, so "składka" in a
/// passage meets "skladka" typed without diacritics. A decimal comma or point
/// between digits stays inside the word ("4,9", "3.5"); one-letter words carry
/// no signal and are dropped unless they are a digit.
fn words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut word = String::new();
    for (i, c) in chars.iter().enumerate() {
        let inside_number = matches!(c, ',' | '.')
            && i > 0
            && chars[i - 1].is_ascii_digit()
            && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
        if c.is_alphanumeric() || inside_number {
            for lower in c.to_lowercase() {
                word.push(fold(lower));
            }
        } else if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out.retain(|w| w.chars().count() > 1 || w.chars().all(|c| c.is_ascii_digit()));
    out
}

fn fold(c: char) -> char {
    match c {
        'ą' => 'a',
        'ć' => 'c',
        'ę' => 'e',
        'ł' => 'l',
        'ń' => 'n',
        'ó' => 'o',
        'ś' => 's',
        'ź' | 'ż' => 'z',
        other => other,
    }
}

/// FNV-1a over the term: the backend addresses sparse dimensions by `u32`, and
/// a rare collision only lends one term a little of another's weight.
fn term_id(term: &str) -> u32 {
    let mut hash: u32 = 0x811c9dc5;
    for byte in term.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(query: &SparseVector, passage: &SparseVector) -> f32 {
        query
            .indices
            .iter()
            .zip(&query.values)
            .filter_map(|(term, weight)| {
                let at = passage.indices.binary_search(term).ok()?;
                Some(weight * passage.values[at])
            })
            .sum()
    }

    #[test]
    fn inflected_and_unaccented_words_still_meet() {
        let stored = encode_passages(&["Składka zdrowotna wynosi 4,9% podstawy.", "Inny tekst."]);
        assert!(score(&encode_query("jaka jest wysokosc skladki zdrowotnej"), &stored[0]) > 0.0);
        assert!(score(&encode_query("4,9"), &stored[0]) > 0.0);
        assert_eq!(score(&encode_query("skladki"), &stored[1]), 0.0);
    }
}
