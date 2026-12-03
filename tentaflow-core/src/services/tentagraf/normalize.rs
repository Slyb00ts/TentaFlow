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

/// Words that open a reference to a part of a legal or structured document:
/// "art. 3", "ust. 1", "§ 5" (written as "paragraf", see [`provision_norm`]),
/// "rozdział 2", "załącznik nr 1". Polish inflected forms are listed, not
/// stemmed: a prefix rule would take "działanie" for "dział".
const PROVISION_MARKERS: &[&str] = &[
    "art",
    "artykuł",
    "artykułu",
    "artykule",
    "artykuły",
    "artykułów",
    "ust",
    "ustęp",
    "ustępu",
    "ustępie",
    "ustępy",
    "pkt",
    "punkt",
    "punktu",
    "punkcie",
    "punkty",
    "lit",
    "litera",
    "litery",
    "literze",
    "paragraf",
    "paragrafu",
    "paragrafie",
    "rozdział",
    "rozdziału",
    "rozdziale",
    "dział",
    "działu",
    "dziale",
    "załącznik",
    "załącznika",
    "załączniku",
];

/// Words that may stand next to numbers in a literal value without making it
/// a name: units, currencies, magnitudes, months (nominative and genitive),
/// time spans and the connectives of a date or a range. "%" does not survive
/// normalization, so "20 %" is the bare number "20".
const LITERAL_WORDS: &[&str] = &[
    // Dates.
    "r",
    "rok",
    "roku",
    "lat",
    "lata",
    "latach",
    "dzień",
    "dnia",
    "dniu",
    "dni",
    "tydzień",
    "tygodnia",
    "tygodnie",
    "tygodni",
    "miesiąc",
    "miesiąca",
    "miesiące",
    "miesięcy",
    "kwartał",
    "kwartału",
    "godz",
    "godzina",
    "godziny",
    "godzin",
    "min",
    "minut",
    "styczeń",
    "stycznia",
    "luty",
    "lutego",
    "marzec",
    "marca",
    "kwiecień",
    "kwietnia",
    "maj",
    "maja",
    "czerwiec",
    "czerwca",
    "lipiec",
    "lipca",
    "sierpień",
    "sierpnia",
    "wrzesień",
    "września",
    "październik",
    "października",
    "listopad",
    "listopada",
    "grudzień",
    "grudnia",
    // Amounts and rates.
    "zł",
    "złoty",
    "złote",
    "złotych",
    "gr",
    "groszy",
    "pln",
    "eur",
    "euro",
    "usd",
    "chf",
    "gbp",
    "tys",
    "tysiąc",
    "tysiące",
    "tysięcy",
    "mln",
    "milion",
    "miliony",
    "milionów",
    "mld",
    "miliard",
    "miliardy",
    "miliardów",
    "proc",
    "procent",
    "procenta",
    "procentów",
    "kg",
    "km",
    "cm",
    "mm",
    "ha",
    "kwh",
    // References and connectives.
    "nr",
    "poz",
    "z",
    "od",
    "do",
    "i",
    "lub",
    "oraz",
    "na",
];

fn has_digit(word: &str) -> bool {
    word.chars().any(char::is_numeric)
}

fn is_provision_marker(word: &str) -> bool {
    PROVISION_MARKERS.contains(&word)
}

/// The number or label a provision marker points at: "3", "30c", "1a", a
/// roman chapter number ("iv") or a single letter ("lit. a").
fn is_provision_label(word: &str) -> bool {
    has_digit(word)
        || word.chars().count() == 1
        || (word.chars().count() <= 6 && word.chars().all(|c| "ivxlc".contains(c)))
}

/// A normalized entity that begins with a provision reference: a marker
/// followed by its label, optionally through "nr" ("art 3 ustawy o pcc",
/// "paragraf 5 regulaminu", "załącznik nr 1").
pub fn starts_with_provision(norm: &str) -> bool {
    let mut words = norm.split(' ');
    if !words.next().is_some_and(is_provision_marker) {
        return false;
    }
    match words.next() {
        Some("nr") => words.next().is_some_and(is_provision_label),
        Some(label) => is_provision_label(label),
        None => false,
    }
}

/// A normalized entity that is ONLY a provision reference, naming no document:
/// "art 3", "art 3 ust 1 pkt 2 lit a", "paragraf 5", "załącznik nr 1". Such
/// a reference means a different thing in every document that contains it.
pub fn is_bare_provision(norm: &str) -> bool {
    starts_with_provision(norm)
        && norm
            .split(' ')
            .all(|w| is_provision_marker(w) || w == "nr" || is_provision_label(w))
}

/// Normalized form of an entity that starts with a provision reference, with
/// "§" spelled as the word "paragraf": [`normalize`] drops the sign, and "§ 5"
/// would become the bare number "5". `None` when `text` does not start with a
/// provision reference (the caller keeps [`normalize`]).
pub fn provision_norm(text: &str) -> Option<String> {
    let spelled = normalize(&text.replace('§', " paragraf "))?;
    starts_with_provision(&spelled).then_some(spelled)
}

/// A literal value rather than a name: a number, date, amount, rate, time
/// span or bare provision reference ("9637 zł", "14 dni", "25 lipca 1895",
/// "20 %", "art 3 ust 1"). It holds at least one number and nothing but
/// numbers, single letters, provision markers and [`LITERAL_WORDS`].
/// Literals take part in synonym linking only by exact equality (one entity
/// id): their embeddings are close for unrelated values ("20 %" and "2 %").
pub fn is_literal(norm: &str) -> bool {
    let mut any_number = false;
    for word in norm.split(' ') {
        if has_digit(word) {
            any_number = true;
        } else if !(word.chars().count() == 1
            || LITERAL_WORDS.contains(&word)
            || is_provision_marker(word))
        {
            return false;
        }
    }
    any_number
}

/// The numbers of a normalized entity, in order, joined by single spaces
/// ("ustawa z dnia 28 lipca 1983 r" -> "28 1983"); empty when it holds none.
pub fn number_signature(norm: &str) -> String {
    norm.split(' ')
        .filter(|w| has_digit(w))
        .collect::<Vec<_>>()
        .join(" ")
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
