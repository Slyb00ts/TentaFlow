// ===== File: services/tentagraf/normalize.rs - one spelling per entity, fact and passage key =====
//
// Every element of a triple goes through `normalize` before it becomes an
// identity, and the retrieval side normalizes question entities with the same
// function (`tg_meta.normalization` names the version). Polish letters are
// kept: "łódź" and "lodz" stay distinct strings, and when they denote one
// thing the synonym edge joins them.

use std::collections::HashSet;

use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

/// Name of the procedure implemented by [`normalize`], stored in `tg_meta`.
pub const NORMALIZATION: &str = "nfkc_lower_alnum_v1";

/// Name of the fact text layout produced by [`fact_text`], stored in `tg_meta`.
pub const FACT_TEXT_FORMAT: &str = "spo_space_v1";

/// NFKC, full Unicode lowercase, every character that is neither alphanumeric
/// nor whitespace turned into a separator, runs of separators collapsed to one
/// space. `None` when nothing alphanumeric is left: an empty entity would be a
/// node joining everything.
///
/// NFKC comes first because PDF text often carries decomposed letters ("o" +
/// combining acute), and the composed and decomposed "ó" must be one string.
pub fn normalize(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut separator = false;
    for c in text.nfkc().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            if separator && !out.is_empty() {
                out.push(' ');
            }
            separator = false;
            out.push(c);
        } else {
            separator = true;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Number of alphanumeric characters (Unicode, not `[A-Za-z0-9]`): the
/// synonym query filter must work for text that is Polish or Cyrillic only.
pub fn alnum_count(norm: &str) -> usize {
    norm.chars().filter(|c| c.is_alphanumeric()).count()
}

/// 128-bit entity id over the normalized name.
pub fn entity_id(norm: &str) -> String {
    format!("e{}", hashed(&["entity", norm]))
}

/// 128-bit fact id over the normalized triple. The 0x1f separator keeps
/// ("a b", "c") and ("a", "b c") apart.
pub fn fact_id(subject: &str, predicate: &str, object: &str) -> String {
    format!("f{}", hashed(&["fact", subject, predicate, object]))
}

/// Text embedded for a fact: the normalized elements joined by single spaces.
/// It is a function of the fact identity only, never of the first spelling a
/// document happened to use.
pub fn fact_text(subject: &str, predicate: &str, object: &str) -> String {
    format!("{subject} {predicate} {object}")
}

/// SHA-256 hex of the exact fragment text sent to the model - the OpenIE cache key.
pub fn text_sha256(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// SQLite has no unsigned 64-bit integer; the dense `ref_id` is stored through
/// a lossless bit cast so the passage key stays equal to the vector key.
pub fn passage_key(ref_id: u64) -> i64 {
    ref_id as i64
}

/// Inverse of [`passage_key`].
pub fn ref_id_of(passage_key: i64) -> u64 {
    passage_key as u64
}

fn hashed(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            hasher.update([0x1f]);
        }
        hasher.update(part.as_bytes());
    }
    hex::encode(hasher.finalize())[..32].to_string()
}

/// Two words that differ only in their inflected ending. Anything holding a
/// digit must be identical ("30c" is not "30ca"), and at least four leading
/// characters must agree so short words never merge.
pub(crate) fn same_word(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.chars().any(char::is_numeric) || b.chars().any(char::is_numeric) {
        return false;
    }
    let (len_a, len_b) = (a.chars().count(), b.chars().count());
    let shared = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    len_a.min(len_b) >= 4 && shared >= len_a.max(len_b).saturating_sub(3).max(4)
}

/// The listed (NER) entity an inflected triple end stands for. A relation
/// written in a sentence carries the case of that sentence ("określa rentę
/// socjalną" for the listed "renta socjalna"); matching by exact id dropped two
/// thirds of the relations of a Polish legal text. Words must agree one by one
/// up to their ending, and two candidates mean no match. `None` also when the
/// end is listed verbatim.
pub fn listed_form(norm: &str, listed: &HashSet<String>) -> Option<String> {
    if listed.contains(norm) {
        return None;
    }
    let words: Vec<&str> = norm.split(' ').collect();
    let mut matches = listed.iter().filter(|candidate| {
        let other: Vec<&str> = candidate.split(' ').collect();
        other.len() == words.len() && words.iter().zip(&other).all(|(a, b)| same_word(a, b))
    });
    let found = matches.next()?;
    matches.next().is_none().then(|| found.clone())
}

/// Whether the normalized `phrase` occurs in the normalized `text` as a run
/// of whole words, each allowed a different inflected ending.
pub(crate) fn occurs_in(phrase: &str, text_words: &[&str]) -> bool {
    let words: Vec<&str> = phrase.split(' ').collect();
    if words.is_empty() || words.len() > text_words.len() {
        return false;
    }
    text_words
        .windows(words.len())
        .any(|window| window.iter().zip(&words).all(|(a, b)| same_word(a, b)))
}
