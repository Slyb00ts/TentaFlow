// ============ File: scan/text.rs - Positions, sentences and plain readings of a text. ============

use super::{contacts::NEIGHBOURHOOD, expression, Span};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use zeroize::Zeroizing;

static SIGNATURE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r#"(?i)\b(?:tu|nazywam się|mówi|pisze|pozdrawiam(?: serdecznie)?|z poważaniem|przedstawiam się|imię i nazwisko|wnioskodawca|podpis|nazwisku|nazwiskiem)[ \t]*[:,–-]?[ \t\r\n]+([^\n\r:;,.!?@<>„”()|]{2,100})"#,
    )
});
// "Nikt o nazwisku Kłos już tu nie mieszka": where the sentence goes on after the name.
static AFTER_NAME: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?:^|[ \t])(?:(?:już|tu|tutaj|tam)[ \t]+){0,2}(?:nie|nigdy|nikt|nikogo)\b|[ \t](?:(?:już|tu|tutaj|tam)[ \t]+){0,2}(?:już|jeszcze|też|także|również|się|jest|są|był[aoy]?|mieszka|pracuje|przebywa)\b",
    )
});
// "Osoba o nazwisku Kłos zgłosiła się": a name with a capital does not go on with a small word.
static REFLEXIVE: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^\p{Lu}[^\r\n]*?([ \t]\p{Ll}+[ \t]+się)\b"));
// Written small, these words join names far more often than they are one.
pub(super) static FUNCTION_WORD: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?:^|\s)(ze?|na|we?|i|oraz|ani|albo|lub|nie|jest|jako|przez|przy|pod|po|dla|od)\b")
});
// "NOWAK-MAJ, ANNA": written small, the model knows these words.
static CAPITALS: LazyLock<Regex> =
    LazyLock::new(|| expression(r"\b\p{Lu}{2,}(?:(?:-|,? )\p{Lu}{2,})+\b"));
static ABBREVIATION: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b(?:tel|wewn?|kom|godz|pok|lok|ust|woj|red)\.$"));
static TITLE: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b(?:prof|inż|mgr|hab|lek|med|adw|mec|rad|red|mrs|miss)$"));

pub(super) fn particle(word: &str) -> bool {
    matches!(
        word,
        "de" | "la"
            | "las"
            | "los"
            | "del"
            | "della"
            | "di"
            | "da"
            | "do"
            | "das"
            | "dos"
            | "du"
            | "van"
            | "der"
            | "den"
            | "von"
            | "zu"
            | "af"
            | "av"
            | "ter"
            | "ten"
            | "le"
            | "ibn"
            | "bin"
            | "bint"
            | "ben"
            | "al"
            | "el"
            | "’t"
            | "'t"
    )
}

pub(super) fn person(kind: &str) -> bool {
    matches!(kind, "PERSON_NAME" | "PERSON_ALIAS")
}

pub(super) fn previous_line(text: &str, index: usize) -> &str {
    let start = text.floor_char_boundary(index.saturating_sub(256));
    text[start..index]
        .rsplit(['\r', '\n', '|', ';'])
        .next()
        .unwrap_or("")
}

pub(super) fn push_parts(text: &str, start: usize, end: usize, kind: &str, out: &mut Vec<Span>) {
    let mut at = start;
    for chunk in text[start..end].split(['\t', '\n', '\r']) {
        let value = chunk.trim_matches([' ', '„', '«', '“', '”', '"', '<', '>']);
        if !value.is_empty() {
            let index = at + chunk.find(value).unwrap_or_default();
            out.push(Span {
                start: index,
                end: index + value.len(),
                category: kind.to_owned(),
            });
        }
        at += chunk.len() + 1;
    }
}

pub(super) struct Coverage(pub(super) Vec<(usize, usize)>);

impl Coverage {
    pub(super) fn new<'a>(spans: impl Iterator<Item = &'a Span>) -> Self {
        Self::of(spans.map(|s| (s.start, s.end)).collect())
    }

    pub(super) fn of(mut segments: Vec<(usize, usize)>) -> Self {
        segments.sort_unstable();
        let mut furthest = 0;
        for (_, end) in &mut segments {
            furthest = furthest.max(*end);
            *end = furthest;
        }
        Self(segments)
    }

    pub(super) fn overlaps(&self, start: usize, end: usize) -> bool {
        let i = self.0.partition_point(|(left, _)| *left < end);
        i != 0 && self.0[i - 1].1 > start
    }

    pub(super) fn contains(&self, start: usize, end: usize) -> bool {
        let i = self.0.partition_point(|(left, _)| *left <= start);
        i != 0 && self.0[i - 1].1 >= end
    }
}

// Latin letters that Polish does not have, each after the plain letter it is built on.
const FOREIGN_LETTERS: [&str; 20] = [
    "aáàâãäåāăǎạảấầẩẫậắằẳẵặ",
    "cçčĉċ",
    "dđďðḍ",
    "eéèêëēĕėěẹẻẽếềểễệə",
    "gğģĝġǧ",
    "hĥħḥ",
    "iíìîïĩīĭįıỉị",
    "jĵ",
    "kķḳ",
    "lļľĺ",
    "nñņňṇŋ",
    "oòôõöøōŏőơọỏốồổỗộớờởỡợ",
    "rřŕŗ",
    "sšşșŝṣ",
    "tťţțŧṭþ",
    "uúùûüũūŭůűųưụủứừửữự",
    "wŵẁẃẅ",
    "yýÿŷỳỵỷỹ",
    "zžẓ",
    "Iİ",
];

pub(super) fn plain_letter(c: char) -> Option<char> {
    if c.is_ascii() {
        return None;
    }
    let find = |c: char| {
        FOREIGN_LETTERS.iter().find_map(|group| {
            let mut letters = group.chars();
            let plain = letters.next()?;
            letters.any(|letter| letter == c).then_some(plain)
        })
    };
    find(c).or_else(|| {
        let mut small = c.to_lowercase();
        let (Some(letter), None) = (small.next(), small.next()) else {
            return None;
        };
        find(letter).map(|plain| plain.to_ascii_uppercase())
    })
}

// Normalization may change even the byte length of a single letter. Map boundaries back to the original.
pub(super) fn reading(text: &str, plain: bool) -> Option<(Zeroizing<String>, Vec<(usize, usize)>)> {
    let mut ranges = SIGNATURE
        .captures_iter(text)
        .filter_map(|c| c.get(1))
        // "Podpisać tu i oddać": no name opens with a conjunction.
        .filter(|m| {
            let first = m.as_str().split_whitespace().next();
            !matches!(first, Some("i" | "oraz" | "ani" | "albo" | "lub"))
        })
        .map(|m| {
            let rest = AFTER_NAME.find(m.as_str());
            let verb = REFLEXIVE.captures(m.as_str()).and_then(|c| c.get(1));
            let end = rest.into_iter().chain(verb).map(|rest| rest.start()).min();
            m.start()..end.map_or(m.end(), |end| m.start() + end)
        })
        .peekable();
    let capitals = Coverage::of(
        CAPITALS
            .find_iter(text)
            // A line of nothing but capitals is a title more often than a name, and two letters
            // are an abbreviation.
            .filter(|m| {
                let long = |word: &str| word.chars().nth(2).is_some();
                let after = text[m.end()..].trim_start_matches(' ');
                let alone = previous_line(text, m.start()).trim().is_empty()
                    && (after.is_empty() || after.starts_with(['\r', '\n']));
                m.as_str().contains(['-', ',']) || (!alone && m.as_str().split(' ').all(long))
            })
            .map(|m| (m.start(), m.end()))
            .collect(),
    );
    let mut view = Zeroizing::new(String::with_capacity(text.len()));
    let mut offsets = vec![];
    let mut initial = true;
    let small: BTreeSet<_> = FUNCTION_WORD
        .captures_iter(text)
        .filter_map(|c| c.get(1))
        .map(|m| m.start())
        .collect();
    for (start, c) in text.char_indices() {
        while ranges.peek().is_some_and(|r| r.end <= start) {
            ranges.next();
        }
        let in_name = ranges.peek().is_some_and(|r| r.start <= start);
        let mut letter = c;
        if in_name && initial && c.is_lowercase() && !small.contains(&start) {
            let mut upper = c.to_uppercase();
            if let (Some(one), None) = (upper.next(), upper.next()) {
                letter = one;
            }
        }
        if !initial && c.is_uppercase() && capitals.contains(start, start + c.len_utf8()) {
            let mut lower = c.to_lowercase();
            if let (Some(one), None) = (lower.next(), lower.next()) {
                letter = one;
            }
        }
        initial = c.is_whitespace() || matches!(c, '-' | '\'' | '’');
        if matches!(c, '\t' | '\n' | '\r') {
            letter = ' ';
        }
        if plain {
            letter = plain_letter(letter).unwrap_or(letter);
        }
        if letter.len_utf8() != c.len_utf8() {
            offsets.push((view.len() + letter.len_utf8(), start + c.len_utf8()));
        }
        view.push(letter);
    }
    (view.as_str() != text).then_some((view, offsets))
}

// The rules and the model know one space. Whatever else an editor may put there, a hard, a thin or a
// figure space, a mark without a width or a break of a page, is one of these to them.
pub(super) fn plain_spaces(text: &str) -> Option<(Zeroizing<String>, Vec<(usize, usize)>)> {
    let mut view = Zeroizing::new(String::with_capacity(text.len()));
    let mut offsets = vec![];
    for (start, c) in text.char_indices() {
        let plain = match c {
            '\t' | '\n' | '\r' | ' ' => Some(c),
            '\u{ad}' | '\u{feff}' | '\u{200b}'..='\u{200f}' => None,
            '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' => None,
            '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => Some('\n'),
            _ if c.is_whitespace() => Some(' '),
            _ => Some(c),
        };
        view.extend(plain);
        if plain.map_or(0, char::len_utf8) != c.len_utf8() {
            offsets.push((view.len(), start + c.len_utf8()));
        }
    }
    (view.as_str() != text).then_some((view, offsets))
}

pub(super) fn boundary(offsets: &[(usize, usize)], i: usize) -> usize {
    let j = offsets.partition_point(|(view, _)| *view <= i);
    if j == 0 {
        return i;
    }
    let (a, b) = offsets[j - 1];
    b + (i - a)
}

// The end of the first sentence, unless its full stop only closes an initial or a title.
pub(super) fn sentence_end(value: &str) -> Option<usize> {
    value.match_indices(". ").map(|(at, _)| at).find(|&at| {
        let word = value[..at].rsplit(' ').next().unwrap_or_default();
        word.chars().count() > 2
            && word
                .to_lowercase()
                .contains(['a', 'e', 'i', 'o', 'u', 'y', 'ą', 'ę', 'ó'])
            && !TITLE.is_match(word)
            && value[at + 2..].starts_with(char::is_uppercase)
    })
}

// A replacement must never leave the rest of a hyphenated or inflected name next to its marker.
pub(super) fn whole_word(text: &str, mut start: usize, mut end: usize) -> (usize, usize) {
    let cased =
        |c: char| c.is_lowercase() || c.is_uppercase() || matches!(c, '\u{300}'..='\u{36f}');
    let joint = |c: char| matches!(c, '-' | '‐' | '‑' | '\'' | '’' | 'ʼ');
    if text[..end]
        .chars()
        .next_back()
        .is_some_and(|c| cased(c) || joint(c))
    {
        let tail = &text[end..];
        let mut pending = 0;
        let mut length = 0;
        for c in tail.chars() {
            if cased(c) {
                pending += c.len_utf8();
                length = pending;
            } else if joint(c) && pending == length {
                pending += c.len_utf8();
            } else {
                break;
            }
        }
        end += length;
    }
    if text[start..].chars().next().is_some_and(cased) {
        let mut pending = 0;
        let mut length = 0;
        for c in text[..start].chars().rev() {
            if cased(c) {
                pending += c.len_utf8();
                length = pending;
            } else if joint(c) && pending == length {
                pending += c.len_utf8();
            } else {
                break;
            }
        }
        start -= length;
    }
    (start, end)
}

// The sentence around a range, or its line when no sentence ends there.
pub(super) fn sentence_around(text: &str, start: usize, end: usize) -> (usize, usize) {
    let closes = |at: usize| {
        text[at + 1..].starts_with(' ')
            && text[at + 1..]
                .trim_start_matches(' ')
                .starts_with(char::is_uppercase)
            && !ABBREVIATION.is_match(&text[text.floor_char_boundary(at.saturating_sub(16))..=at])
    };
    let marks = ['.', '!', '?'];
    let first = text.ceil_char_boundary(start.saturating_sub(NEIGHBOURHOOD));
    let last = text.floor_char_boundary(text.len().min(end + NEIGHBOURHOOD));
    let left = text[first..start]
        .rfind(['\n', '\r'])
        .map_or(first, |at| first + at + 1);
    let right = text[end..last]
        .find(['\n', '\r'])
        .map_or(last, |at| end + at);
    let from = text[left..start]
        .rmatch_indices(marks)
        .map(|(at, _)| left + at)
        .find(|&at| closes(at));
    let to = text[end..right]
        .match_indices(marks)
        .map(|(at, _)| end + at)
        .find(|&at| closes(at));
    (from.map_or(left, |at| at + 1), to.unwrap_or(right))
}
