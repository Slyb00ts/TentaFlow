// ============ File: scan/names.rs - The shape of a name and the evidence of the model for it. ============

use super::{
    expression,
    fields::{
        form_label, is_country, label_start, ABBREVIATED, COUNTRY_OR_NAME, COUNTRY_TAIL, ITEM,
        LABEL_WORD, LISTED, OF_COUNTRY, PARTY, PUBLIC_BODY,
    },
    layout::{heading, CITIES, NOT_NAME},
    text::{particle, person, previous_line, Coverage},
    things::{COURTESY, RANK},
    Span, Word,
};
use anyhow::{ensure, Result};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use zeroize::Zeroizing;

pub(super) static PERSON: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^[\pL\pM'’ʼ‐‑–.-]+(?:[ \t]+[\pL\pM'’ʼ‐‑–.-]+){0,9}$"));
pub(super) static ORGANIZATION: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:firma|spółka|sp\.|s\.a\.|spółdzielni(?:a|ę|ą)?|bank(?:u)?|biur[oa]|dział(?:u)?|urząd|urzędu|zespół|zespołu|infolinia|administracja|sekretariat|miejskie|fundacj(?:a|i|ę|ą)|stowarzyszeni(?:e|a|u|em)|uczelni(?:a|ę|ą)?|uniwersytet(?:u|owi|em)?|ltd|inc|llc|gmbh|support|obsługi|wydział|departament|centrum|kancelaria)\b",
    )
});
pub(super) static BUSINESS: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:hurtowni|komis|sklep|market|hotel|aptek|restauracj|zakład|ubezpieczyciel|towarzystw|przedsiębiorstw|wspólnot|związ|klub|instytut|agencj|zarząd|komisj|komitet|fabryk|serwis|salon|szpital|przychodni|firm|producent|dostawc)\pL{0,4}\b",
    )
});
static LEGAL_FORM: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b(?:sp\.|s\.a\.|spółka|ltd|inc|llc|gmbh)"));
static SPECIALTY: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)^(?:ds\.?|do spraw|w zakresie|specjalista ds\.?)\s+"));
// "Do" and "Tu" are common Vietnamese surnames, so only the small words are prepositions here.
pub(super) static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)^(?:(?:(?-i:tu|od|do|dla)|(?:niżej )?podpisan[yaei]|{PARTY}|{COURTESY}|{RANK}|{ABBREVIATED}|szanown\pL{{1,3}}|(?:mr|mrs|ms|miss|herrn?|frau|monsieur|madame|mme|mlle|señora?|senhora?|signora?|sig|пан|пані)\.?|dr|mgr|pozdrawiam|podpis|operator|osoba zgłaszająca|nazywam się|klient|kontakt|imię|nazwisko|(?:za)?dzwonił[aoy]?|(?:na)?pisał[aoy]?|podpisał[aoy]?|zgłosił[aoy]?|odebrał[aoy]?|potwierdził[aoy]?|zatwierdził[aoy]?|wystawił[aoy]?|sporządził[aoy]?|przyjął|przyjęła|prowadzi|zastępuje|dane|urlop|wniosek|skarga|sprawa|umowa|raport|podanie|zwolnienie|nieobecność|wypowiedzenie|rozmowa|spotkanie|wizyta|notatka|prośba|oświadczenie|zeznania|pełnomocnictwo|badania|wyniki|teczka|profil|laptop|paczka|(?:umowa|sprawa|wniosek|raport|notatka|teczka|paczka)[ \t]+(?:nr\.?[ \t]*)?\d[\d/.-]*)[ \t:]+(?:[–-][ \t]+)?)+",
    ))
});
pub(super) static ARTIFACT: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:wersja|wersji|instrukcja|nr|numer|identyfikator|produkt|kod|partia|części|dział|biuro|moduł|załącznik|suma kontrolna|podpis nieczytelny|zakres|osoba upoważniona)\b",
    )
});
// "Lee Ha-eun / 이하은", "w hangulu 이하은": the same name again in its own writing. Georgian has no
// capitals and its letters count as small ones.
static OWN_WRITING: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"^\p{Latin}(?:[ ,:;/(\[–-]|[\p{Ll}&&\p{Latin}]+\.?){2,9}?([[\p{Lu}\p{Lo}\p{Georgian}]&&[^\p{Latin}]][\pL\pM]*(?:[ ·・-][[\p{Lu}\p{Lo}\p{Georgian}]&&[^\p{Latin}]][\pL\pM]*){0,4})",
    )
});
// What stands between two columns or two pairs of a key and a value, but never inside a name.
static SEAM: LazyLock<Regex> = LazyLock::new(|| expression(r" {2,}| *[=&|<>{}\[\]]+ *"));
// "Obywatel Ukrainy Petro Bondarenko": the country speaks of the citizenship.
static CITIZEN: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)\bobywatel(?:a|owi|em|e|i|ami|om|ka|ki|ce|kę|ką|stw(?:o|a|em))? +$")
});
pub(super) static BRAND_NOUN: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b(?:mark[aięą]|marce) +$"));
pub(super) static PUBLIC_NAME: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:lotnisk|rond|stadion|muzeum|szpital|przychodni|osiedl|kampani|lini|dworz?ec|dworca)\pL{0,4}$",
    )
});
pub(super) static NAME_WORD: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^(?:[dl]['’ʼ])?[\p{Lu}\p{Lt}\p{Lo}][\pL\pM'’ʼ‐‑.-]*$"));

// "Bank" is a surname as well: only a leading noun or a legal form names an organization for sure.
pub(super) fn organization(value: &str) -> bool {
    LEGAL_FORM.is_match(value)
        || PUBLIC_BODY.is_match(value)
        || ORGANIZATION.find(value).is_some_and(|m| m.start() == 0)
}

pub(super) fn name_shaped(value: &str) -> bool {
    value
        .split_whitespace()
        .all(|word| NAME_WORD.is_match(word) || particle(word))
}

pub(super) fn may_be_name(value: &str) -> bool {
    PERSON.is_match(value)
        && !NOT_NAME.is_match(value)
        && !ORGANIZATION.is_match(value)
        && !ARTIFACT.is_match(value)
        && !value.split('\t').any(|cell| form_label(cell.trim()))
        && !SPECIALTY.is_match(value)
        && !value.to_lowercase().starts_with("brak ")
        && value.chars().any(char::is_alphabetic)
}

pub(super) fn surname_shaped(value: &str) -> bool {
    value.chars().nth(1).is_some()
        && name_shaped(value)
        && may_be_name(value)
        && !organization(value)
        && !BUSINESS.is_match(value)
}

// The words of a person span that may belong to a name: without the other columns of the line,
// without a country and without whatever separates them.
fn name_parts(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let whole = &text[start..end];
    let gaps = SEAM.find_iter(whole).map(|gap| (gap.start(), gap.end()));
    let mut parts = vec![];
    let mut at = 0;
    for (until, next) in gaps.chain([(whole.len(), whole.len())]) {
        parts.push((start + at, start + until));
        at = next;
    }
    let several = parts.len() > 1;
    let capital = whole.starts_with(char::is_uppercase);
    parts.retain(|&(from, to)| {
        let part = &text[from..to];
        // "Ewa Kłos = 5 dni" gives a person a value, "opiekun=" is a key.
        let key = text[to..].trim_start_matches(' ').starts_with('=')
            && (part.starts_with(char::is_lowercase) || heading(part));
        !part.is_empty()
            && !key
            && !(several
                && (heading(part)
                    || form_label(part)
                    || (from > start && text[to..].trim_start_matches(' ').starts_with(':'))
                    || is_country(part)
                    || (capital && from > start && part.starts_with(char::is_lowercase))))
    });
    for (from, to) in &mut parts {
        if CITIZEN.is_match(previous_line(text, *from)) {
            *from += OF_COUNTRY
                .find(&text[*from..*to])
                .map_or(0, |country| country.len());
        }
        let value = &text[*from..*to];
        let country = COUNTRY_TAIL.find(value).or_else(|| {
            // "Polska" is a surname too, unless the lines around end with a country as well.
            COUNTRY_OR_NAME.find(value).filter(|country| {
                value[..country.start()].contains(' ') && {
                    let above = text[..*from].trim_end_matches(' ').strip_suffix('\n');
                    let below = text[*to..].split_once('\n').map(|(_, rest)| rest);
                    above.is_some_and(|t| is_country(t.lines().next_back().unwrap_or_default()))
                        || below.is_some_and(|t| is_country(t.lines().next().unwrap_or_default()))
                }
            })
        });
        *to = *from + country.map_or(value.len(), |country| country.start());
    }
    // "Nowak Jan Data urodzenia:": the model may take the label for a part of the name.
    if let Some((from, to)) = parts.last_mut().filter(|(_, to)| *to == end) {
        let tail = &text[end..text.floor_char_boundary(text.len().min(end + 40))];
        if let Some((rest, _)) = tail.split_once(':').filter(|(rest, _)| {
            !rest.contains(|c: char| !c.is_alphanumeric() && !matches!(c, ' ' | '.' | '-'))
        }) {
            let label = label_start(text[*from..end + rest.len()].trim_end());
            *to = label.map_or(*to, |at| *to.min(&mut (*from + at)));
        }
        *to = *from + text[*from..*to].trim_end().len();
    }
    parts.retain(|(from, to)| from < to);
    parts
}

pub(super) fn names_only(text: &str, spans: &mut Vec<Span>) {
    let (people, others): (Vec<_>, Vec<_>) =
        spans.drain(..).partition(|span| person(&span.category));
    *spans = others;
    for Span {
        start,
        end,
        category,
    } in people
    {
        let parts = name_parts(text, start, end);
        spans.extend(parts.into_iter().map(|(start, end)| Span {
            start,
            end,
            category: category.clone(),
        }));
    }
}

// The class with the highest score misses names whose evidence is split between many classes.
// A run of name-shaped words needs only a clear lead of the person class over the other named things.
pub(super) const WORD_EVIDENCE: f32 = 0.04;
const RUN_EVIDENCE: f32 = 0.12;
const SINGLE_EVIDENCE: f32 = 0.15;
// Every sentence starts with a capital, so one there needs stronger support.
pub(super) const OPENING_EVIDENCE: f32 = 0.25;
const ISOLATED_EVIDENCE: f32 = 0.2;
const FAINT_EVIDENCE: f32 = 0.35;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Support {
    Certain,
    // The rest is decided by reading the words once more outside their sentence.
    // Faint: the model sees a person, but with so little evidence that it may be a product.
    Faint,
    Likely,
    Doubtful,
}

pub(super) struct Run {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) support: Support,
}

pub(super) struct Isolated {
    pub(super) person: f32,
    pub(super) weakest: f32,
    pub(super) rival: f32,
    pub(super) other: f32,
}

pub(super) fn certain(alone: &Isolated) -> bool {
    alone.weakest >= ISOLATED_EVIDENCE && alone.person >= 2.0 * alone.rival
}

pub(super) fn base_form(value: &str, endings: &[(&str, &str)]) -> Option<Zeroizing<String>> {
    let mut base = Zeroizing::new(String::with_capacity(value.len() + 8));
    for word in value.split(' ') {
        if !base.is_empty() {
            base.push(' ');
        }
        let ending = endings
            .iter()
            .filter(|_| !particle(word))
            .find_map(|(old, new)| Some((word.strip_suffix(old)?, *new)));
        match ending.map(|(stem, new)| (stem.trim_end_matches(['\'', '’', 'ʼ']), new)) {
            Some((stem, new)) if stem.chars().nth(1).is_some() => {
                base.push_str(stem);
                base.push_str(new);
            }
            // A foreign or a feminine surname may stay as it is next to a declined first name.
            _ => base.push_str(word),
        }
    }
    (*base != value).then_some(base)
}

// Names in other alphabets are recognized far more often after an English label.
pub(super) fn isolated_label(value: &str) -> &'static str {
    let foreign = value
        .chars()
        .any(|c| c.is_alphabetic() && !c.is_ascii() && !"ąćęłńóśźżĄĆĘŁŃÓŚŹŻ".contains(c));
    if foreign {
        "Name: "
    } else {
        "Uczestnik: "
    }
}

pub(super) fn opens_sentence(text: &str, at: usize) -> bool {
    text[..at]
        .trim_end_matches([' ', '\t', '„', '"', '(', '-', '–', '•', '*'])
        .chars()
        .next_back()
        .is_none_or(|c| matches!(c, '.' | '!' | '?' | '\n' | '\r' | '|' | ';' | ':'))
}

// Capitalized words that follow words[at] within the same name.
pub(super) fn name_after(text: &str, words: &[Word], at: usize) -> usize {
    words[at..]
        .windows(2)
        .take_while(|w| {
            text[w[0].end..w[1].start] == *" " && {
                let next = &text[w[1].start..w[1].end];
                NAME_WORD.is_match(next) && w[1].person >= WORD_EVIDENCE
            }
        })
        .count()
}

// The line and the form of the list item that opens with these words: "Haddad, " or "Haddad 5 dni, ".
pub(super) fn list_item(text: &str, start: usize, end: usize) -> Option<(usize, bool)> {
    let line = previous_line(text, start);
    let before = line.trim_end();
    if !before.is_empty() && !before.ends_with([',', ';', ':']) {
        return None;
    }
    let after = text[end..].trim_start_matches(' ');
    let counted = match after.chars().next() {
        Some(c) if c.is_ascii_digit() => true,
        None | Some(',' | ';' | '.' | '\r' | '\n') => false,
        _ => return None,
    };
    Some((start - line.len(), counted))
}

// The items of every list of three or more, when each is one word: "Ptak, Nwosu i Wilk",
// "Haddad 5 dni, Tehrani 3 dni, Bello 1 dzień", or the same items each in a line of its own.
pub(super) fn lists(text: &str) -> Vec<Vec<(usize, usize)>> {
    let mut found = vec![];
    let mut at = 0;
    let mut below = vec![];
    for line in text.split_inclusive('\n').chain([""]) {
        let item = ITEM.captures(line).and_then(|c| c.get(1));
        let word = item.map(|m| (m.start(), m.as_str().trim_end_matches([' ', ',', ';', '.'])));
        if let Some((start, word)) = word.filter(|(_, word)| NAME_WORD.is_match(word)) {
            below.push((at + start, at + start + word.len()));
        } else {
            let items = std::mem::take(&mut below);
            found.extend((items.len() > 2).then_some(items));
        }
        at += line.len();
    }
    at = 0;
    for line in text.split_inclusive(['\n', ';', ':', '|', '\t']) {
        let gaps = LISTED.find_iter(line).map(|m| (m.start(), m.end()));
        let mut items = vec![];
        let mut from = 0;
        for (end, next) in gaps.chain([(line.len(), line.len())]) {
            let item = line[from..end].trim_start();
            let item = &item[PREFIX.find(item).map_or(0, |titles| titles.end())..];
            let mut words = item.split(' ');
            let word = words.next().unwrap_or_default();
            let word = word.trim_end_matches(|c: char| !c.is_alphanumeric());
            let alone = words
                .next()
                .is_none_or(|w| w.starts_with(|c: char| !c.is_alphabetic()) || w.is_empty());
            if alone && NAME_WORD.is_match(word) {
                let start = at + end - item.len();
                items.push((start, start + word.len()));
            }
            from = next;
        }
        if items.len() > 2 {
            found.push(items);
        }
        at += line.len();
    }
    found
}

pub(super) fn mean_person(words: &[Word]) -> f32 {
    words.iter().map(|w| w.person).sum::<f32>() / words.len().max(1) as f32
}

// "Jan Kowalski odebrał": a weak uncapitalized word after a full name is not its third part.
pub(super) fn tails(text: &str, words: &[Word]) -> Vec<usize> {
    let mut found = vec![];
    for i in 2..words.len() {
        let [first, second] = [&words[i - 2], &words[i - 1]];
        let full = text[first.end..second.start] == *" "
            && [first, second]
                .iter()
                .all(|w| NAME_WORD.is_match(&text[w.start..w.end]));
        if !full {
            continue;
        }
        let limit = 0.6 * mean_person(&words[i - 2..i]);
        found.extend(
            words[i - 1..]
                .windows(2)
                .take_while(|w| {
                    let value = &text[w[1].start..w[1].end];
                    text[w[0].end..w[1].start] == *" "
                        && value.starts_with(char::is_lowercase)
                        && !particle(value)
                        && w[1].person < limit
                })
                .map(|w| w[1].start),
        );
    }
    found
}

// In these scripts one word is a whole name.
static UNSPACED_NAME: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^[\p{Han}\p{Hangul}\p{Hiragana}\p{Katakana}]{2,}$"));

pub(super) fn name_runs(text: &str, words: &[Word], opening: impl Fn(usize) -> bool) -> Vec<Run> {
    let mut found = vec![];
    let mut at = 0;
    while at < words.len() {
        let first = at;
        let mut last = None;
        while let Some(word) = words.get(at) {
            let value = &text[word.start..word.end];
            if at > first {
                let gap = &text[words[at - 1].end..word.start];
                let initial = words[at - 1].end - words[at - 1].start <= 2 && gap == ". ";
                if !(initial || gap == " ") {
                    break;
                }
            }
            let supported = word.person >= WORD_EVIDENCE && word.other <= 12.0 * word.person;
            if supported && NAME_WORD.is_match(value) {
                last = Some(at);
            } else if last.is_none() || !supported || !particle(value) {
                break;
            }
            at += 1;
        }
        let Some(last) = last else {
            at = first + 1;
            continue;
        };
        at = last + 1;
        let run = &words[first..=last];
        match names_between_headings(text, run, &opening) {
            Some(names) => found.extend(names),
            None => found.extend(name_run(text, run, &opening)),
        }
    }
    found
}

// A form flattened to one line leaves no sign between its headings and the names: "Przekazujący
// Anna Lis Przyjmujący Jan Kos". A heading is an ordinary word beside a strong name. The run is
// taken apart only when every part is a certain, whole name: "Paweł Pytanie" is one person, and a
// name with little evidence stays with the neighbours that support it.
fn names_between_headings(
    text: &str,
    run: &[Word],
    opening: &impl Fn(usize) -> bool,
) -> Option<Vec<Run>> {
    let ordinary =
        |w: &Word| w.other >= 3.0 * w.person && text[w.start..w.end].chars().nth(1).is_some();
    let strong = |at: Option<usize>, word: &Word| {
        at.and_then(|at| run.get(at))
            .is_some_and(|w| w.person >= 4.0 * word.person)
    };
    let mut names = vec![];
    let mut from = 0;
    for at in 0..=run.len() {
        let heading = run.get(at).is_some_and(|w| {
            ordinary(w) && (strong(at.checked_sub(1), w) || strong(Some(at + 1), w))
        });
        if at < run.len() && !heading {
            continue;
        }
        let part = &run[from..at];
        from = at + 1;
        if part.len() == run.len() {
            return None;
        }
        if part.iter().all(ordinary) {
            continue;
        }
        let name = name_run(text, part, opening)?;
        let value = &text[name.start..name.end];
        if name.support != Support::Certain
            || !(value.contains(' ') || UNSPACED_NAME.is_match(value))
        {
            return None;
        }
        names.push(name);
    }
    Some(names)
}

fn name_run(text: &str, mut run: &[Word], opening: &impl Fn(usize) -> bool) -> Option<Run> {
    while let [lead, rest @ ..] = run {
        let mean = rest.iter().map(|w| w.person).sum::<f32>() / rest.len().max(1) as f32;
        let letter =
            text[lead.start..lead.end].chars().count() == 1 && !text[lead.end..].starts_with('.');
        // Only the first word of a sentence has a capital without being a name.
        let noun = 2.0 * lead.person < mean && opening(lead.start);
        if rest.is_empty() || !(letter || noun || lead.role > 2.0 * lead.person) {
            break;
        }
        run = rest;
    }
    while let [rest @ .., tail] = run {
        if rest.is_empty() || tail.role <= 2.0 * tail.person {
            break;
        }
        run = rest;
    }
    if PUBLIC_NAME.is_match(&text[run[0].start..run[0].end]) {
        return None;
    }
    let size = run.len() as f32;
    let person = run.iter().map(|w| w.person).sum::<f32>() / size;
    let rival = run.iter().map(|w| w.rival).sum::<f32>() / size;
    let other = run.iter().map(|w| w.other).sum::<f32>() / size;
    let start = run[0].start;
    let certain = person >= rival
        && other <= 4.0 * person
        && match run.len() {
            1 if opening(start) => person >= OPENING_EVIDENCE,
            1 => person >= SINGLE_EVIDENCE,
            _ => {
                (person >= RUN_EVIDENCE && 2.0 * person >= 3.0 * rival)
                    || (person >= 2.0 * WORD_EVIDENCE && 4.0 * person >= 3.0 * other)
            }
        };
    // A lone letter after a noun numbers a hall or an annex.
    let words = run
        .iter()
        .filter(|w| text[w.start..w.end].chars().count() > 1)
        .count();
    (certain || (words > 1 && 2.0 * person >= rival)).then(|| Run {
        start,
        end: run[run.len() - 1].end,
        support: if certain {
            Support::Certain
        } else if person >= rival {
            Support::Likely
        } else {
            Support::Doubtful
        },
    })
}

static CAPITALIZED: LazyLock<Regex> = LazyLock::new(|| expression(r"\p{Lu}[\pL\pM'’ʼ‐‑-]+"));

// Full names can recur without a label, including before the first signed occurrence.
// A single word of such a name may be a common noun as well, so it counts only where it stands for
// somebody: not where a sentence about a thing opens with it, nor inside the name of a company.
pub(super) fn repeated_people(text: &str, things: &Coverage, spans: &mut Vec<Span>) -> Result<()> {
    let names: BTreeSet<_> = spans
        .iter()
        .filter(|s| person(&s.category))
        .map(|s| &text[s.start..s.end])
        .filter(|s| {
            s.len() <= 256
                && s.split_whitespace()
                    .filter(|w| w.chars().any(char::is_alphabetic))
                    .take(2)
                    .count()
                    == 2
                && PERSON.is_match(s)
        })
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    ensure!(
        names.iter().map(|n| n.len()).sum::<usize>() <= 1_048_576,
        "name vocabulary too large"
    );
    let single: BTreeSet<_> = names
        .iter()
        .filter(|name| name.split_whitespace().count() <= 3)
        .flat_map(|name| name.split_whitespace())
        .filter(|word| word.chars().nth(2).is_some() && word.contains(char::is_lowercase))
        .filter(|word| surname_shaped(word) && !heading(word) && !CITIES.contains(word))
        .collect();
    let search = aho_corasick::AhoCorasick::builder()
        .match_kind(aho_corasick::MatchKind::LeftmostLongest)
        .build(names)?;
    let covered = Coverage::new(spans.iter());
    let stands_for_somebody = |start: usize, end: usize| {
        let after = &text[end..];
        let next = after.strip_prefix(' ');
        let next = next.map(|rest| rest.split(|c: char| !c.is_alphabetic()).next());
        let next = next.flatten().unwrap_or_default();
        let owner = previous_line(text, start).split_whitespace().next_back();
        !things.contains(start, end)
            && !(next.starts_with(char::is_uppercase) && !single.contains(next))
            && !(next.starts_with(char::is_lowercase) && opens_sentence(text, start))
            && !(after.starts_with(':') && LABEL_WORD.is_match(&text[start..end]))
            && !owner.is_some_and(|word| ORGANIZATION.is_match(word) || BUSINESS.is_match(word))
            && !BRAND_NOUN.is_match(previous_line(text, start))
    };
    let words = CAPITALIZED.find_iter(text).filter(|word| {
        single.contains(word.as_str()) && stands_for_somebody(word.start(), word.end())
    });
    let words = words.map(|word| (word.start(), word.end()));
    let hits = search.find_iter(text).map(|hit| (hit.start(), hit.end()));
    for (start, end) in hits.chain(words) {
        if covered.contains(start, end)
            || text[..start]
                .chars()
                .next_back()
                .is_some_and(name_continuation)
            || text[end..].chars().next().is_some_and(name_continuation)
        {
            continue;
        }
        spans.push(Span {
            start,
            end,
            category: "PERSON_NAME".to_owned(),
        });
    }
    Ok(())
}

pub(super) fn second_spellings(text: &str, spans: &mut Vec<Span>) {
    let found: Vec<_> = spans
        .iter()
        .filter(|s| person(&s.category))
        .map(|s| text.floor_char_boundary(s.end - 1))
        .filter_map(|last| Some((last, OWN_WRITING.captures(&text[last..])?.get(1)?)))
        // "Jan Kot z firmy 삼성" speaks of somebody else's name.
        .filter(|(last, name)| {
            !text[*last..last + name.start()]
                .split(' ')
                .any(|word| ORGANIZATION.is_match(word) || BUSINESS.is_match(word))
        })
        .map(|(last, name)| Span::person(last + name.start(), last + name.end()))
        .collect();
    spans.extend(found);
}

fn name_continuation(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            c,
            '_' | '-' | '‐' | '‑' | '\'' | '’' | 'ʼ' | '\u{300}'..='\u{36f}'
        )
}

pub(super) struct Candidates(pub(super) BTreeMap<(usize, usize), Support>);

impl Candidates {
    pub(super) fn new() -> Self {
        Self(BTreeMap::new())
    }

    // Two readings may support the same words; the better one counts.
    pub(super) fn add(&mut self, start: usize, end: usize, support: Support) {
        let known = self.0.entry((start, end)).or_insert(support);
        *known = support.min(*known);
    }

    pub(super) fn certain(&self) -> Coverage {
        let certain: Vec<_> = self
            .0
            .iter()
            .filter(|(_, support)| **support == Support::Certain)
            .map(|(&(start, end), _)| Span::person(start, end))
            .collect();
        Coverage::new(certain.iter())
    }
}

pub(super) fn strength(words: &[Word], start: usize, end: usize) -> Support {
    let first = words.partition_point(|w| w.start < start);
    let last = words.partition_point(|w| w.end <= end);
    if mean_person(&words[first..last.max(first)]) < FAINT_EVIDENCE {
        Support::Faint
    } else {
        Support::Certain
    }
}
