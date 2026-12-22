// ============ File: scan/contacts.rs - Whole telephone numbers, their extensions and the lines of public units. ============

use super::{
    expression,
    fields::PUBLIC_BODY,
    layout::heading,
    names::{surname_shaped, BUSINESS, ORGANIZATION},
    text::{person, previous_line, sentence_around, Coverage},
    things::{internal_reference, DIMENSION, EXTENSION_LABEL, LIVES, MEASURED, QUANTITY, WORKER},
    Span,
};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use zeroize::Zeroizing;

pub(super) static PERSONAL_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:mnie|mną|mi\b|mój|moj\pL{1,3}|pan(?:a|u|i|ią|em)?\b|prywatn|osobist|domow|komórk|kom\.|imieni|nazwisk|osob|pracowni|pacjent(?:a|em|owi|k\pL{1,2})?\b|klient(?:em|owi|k\pL{1,2})?\b|ubezpieczon|student|uczni|uczennic|kierow|dyrektor|prezes|sekretar[zk]|asysten|koordynator|specjalist|konsultan|opieku|brygadzist|dyspozytor(?:a|em|owi|k\pL{1,2})?\b|(?:od|za)?dzwonił|(?:od|za)dzwoni|rozmawia|odebrał|prosi[łlć]?\b|mam[aąęy]\b|mąż|męża|żon|syn|córk|brat|siostr|ojc|matk)",
    )
});
// A hotline and a switchboard serve everybody, as long as nothing in the sentence points at a person.
const SWITCHBOARD: &str = r"infolini(?:a|i|ę|ą|e|o)|hotlin(?:e|ia|ii|ię|ią)|call[ -]?cent(?:er|re|rum)|central(?:a|i|ę|ą|ka|ki|kę)";
// The desks that answer for a whole institution, whoever is on duty there.
const FRONT_DESK: &str = r"sekretaria(?:t|tu|towi|tem|cie)|recepcj[aięą]|rejestracj[aięą]|portierni[aęą]?|dyspozytorni[aęą]?|dziekana(?:t|tu|towi|tem|cie)|help ?desk(?:u|iem)?|kancelari[aięą] (?:ogóln|główn)\pL{1,3}|biur(?:o|a|em|ze) (?:obsługi|podawcz\pL{1,3})|punk(?:t|tu|tem|cie) (?:obsługi|informacyjn\pL{1,3})|ochron[ayęą]|lini[aięą] ogóln\pL{1,3}|numer(?:u|em|ze)? ogóln\pL{1,3}|ogóln\pL{1,3} numer(?:u|em|ze)?";
static SHARED_LINE: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)\b(?:{SWITCHBOARD}|({FRONT_DESK}))\b((?: *[,:(–-]? +\pL[\pL-]*\.?){{0,7}}) *[:,(–-]? *((?:\+|\(|\b)\d(?:[ ()./-]{{0,2}}\d){{6,14}})\b"
    ))
});
static SHARED_UNIT: LazyLock<Regex> =
    LazyLock::new(|| expression(&format!(r"(?i)\b(?:{SWITCHBOARD}|{FRONT_DESK})\b")));
// The units of public bodies. A shop or an office may carry the name of its owner and stand at the
// owner's home, so their addresses are not released. The number of a registration belongs to a visit.
const PUBLIC_UNIT: &str = r"urz(?:ąd|ęd)\pL{0,4}|(?:wy|od)?dzia(?:ł|le)\pL{0,3}|departamen(?:t|cie)\pL{0,3}|refera(?:t|cie)\pL{0,3}|starostw\pL{1,3}|ministerstw\pL{1,3}|kuratori(?:um|ów)|sąd\pL{0,3}|prokuratur\pL{1,2}|komend\pL{1,2}|komisaria(?:t|cie)\pL{0,3}|inspektora(?:t|cie)\pL{0,3}|szk(?:oł|ół|ol)\pL{0,2}|przedszkol\pL{1,3}|szpital\pL{0,3}|przychodni\pL{0,2}|uczelni\pL{0,2}|uniwersyte(?:t|cie)\pL{0,3}|politechni\pL{1,2}|bibliote\pL{1,3}|sekretaria(?:t|cie)\pL{0,3}|dziekana(?:t|cie)\pL{0,3}|recepcj\pL{1,2}";
// "Faks wydziału komunikacji:", "Urząd Miejski, Rynek 5, tel.": from the start of a sentence to a value,
// only a public unit, its name and the labels of what is before and after it.
static UNIT_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    let label = r"(?:adres|siedzib|faks|fax|telefon|numer|e-?mail|mail|skrzynk|poczt|korespondencj|kontakt|ogóln|elektroniczn|stacjonarn|główn|centraln)\pL{0,4}|(?:tel|nr)\.?|pok(?:ój|oju|\.)? \d{1,4}\pL?|do|w|we|to|jest";
    let place = r"na|przy|pod|(?:mieści|znajduje) się|ma siedzibę";
    let before = format!(r"(?:\b(?:{label})[ \t,:()–-]+)*");
    let after = format!(r"(?:\b(?:{label}|{place})(?:[ \t,:()–-]+|$))*");
    let name = r"(?-i:(?: (?:i|w|we|ds\.|do|spraw|nr|\d{1,3}|\p{Lu}[\pL.-]*)){0,8})(?:((?: \p{Ll}+){1,3}):)?";
    // In a letterhead the next lines carry the values alone; a label there opens a field of a form.
    let below = r"(?:\n[ \t,:()–-]*(?-i:(?:tel\.?|faks|fax)[ \t,:()–-]*)*)";
    expression(&format!(
        r"(?i)(?:^|[\n;|]|[.!?] )[ \t]*{before}(?:{PUBLIC_UNIT}){name}[ \t,:()–-]*(?:{after}|{below}+)$"
    ))
});
static CONJUGATED: LazyLock<Regex> = LazyLock::new(|| expression(r"(?:ł[ao]?|li|[au]j[eą])\b"));
// "Numer rejestracji 22 418 30 08" is the number of a visit, not the telephone of the desk.
static NUMBER_OF: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b(?:nr|numer(?:u|em|ze)?|kod|id)\.? +$"));
// "Po połączeniu z centralą wybierz wew. 4": what a switchboard asks everybody to do.
static MENU: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)\b(?:wyb(?:ierz|ier|ra)|naci(?:śni|ska)|wciśni)\pL*[^.;:\d]{0,40}$")
});
// "Wew. 2 - reklamacje": the purpose of a line, written small.
static PURPOSE: LazyLock<Regex> = LazyLock::new(|| expression(r"^ *[:–-] *\p{Ll}{3,}"));
static WRITER: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b(?:mnie|mną|mój|moj(?:a|e|ą|ego|ej|emu|im))\b"));
static LINE_WORD: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:(?:tel|nr)\.?|telefon\pL{0,6}|numer\pL{0,3}|pod|to|jest|ma|dla|na|w|i|oraz|it|hr|bhp|(?:całodobow|bezpłatn|płatn|ogóln|ogólnopolsk|krajow|zagraniczn|czynn|główn|wspóln|medyczn|techniczn|kryzysow|konsumenck|bankow|miejsk|szpitaln|stacjonarn|informacyjn|obsług|serwis|producen|urzęd|przewoźni|ubezpieczyciel|automatyczn|wydział|oddział|szkoł|uczelni|klini[kc]|poradni|spółdzielni|budyn|kontakt)\pL{0,4}|(?:klient|pacjent|pasażer|abonent|mieszkań)(?:a|ów|om|ców|com)?)$",
    )
});
static INNER_SIZE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)(?:\b(?:średnic|śr\.|wymiar|rozmiar|szerokoś|długoś|wysokoś|głębokoś|gruboś|promie[nń]|gwint|temperatur|ciśnieni|powierzchni|pojemnoś|objętoś|tulej|rur|profil|ścian|drzwi|okn|gniazd|fi\b)|ø)[^.;]*(?:wewn?\. *)?$",
    )
});
// "Wew. 45" says enough by itself; the full word needs a clause of its own, unlike "audyt wewnętrzny 2026".
static BARE_EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?im)(?:\bwewn?\b\.?|(?:^|[,;:(|\t]|\b(?:o|pod|na|z|a|i)) *wewnętrzn(?:y|ego|ym)\b)[ :]{1,3}(?:(?:to|jest|teraz|do|dla|mnie|mną|nas|niego|niej|nich|pana|pani|mój)[ :]{1,3}){0,4}(?:(?:nr|numer)\.? ?)?(\d{1,6})\b",
    )
});
// "Pani doktor ma wewnętrzny 19", "numer wewnętrzny kierownika zmiany: 74", "mój wewnętrzny od wczoraj
// to 227": somebody has the extension, and words may stand before its number.
static ANNOUNCED_EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    let called = r"(?:tel(?:efon(?:u|em)?)?\.?|nr\.?|numer(?:u|em|ze)?)";
    let held = r"(?:mam|masz|ma|mają|(?:miał|dostał|otrzymał)(?:[aoy]?|[ae]?[mś])|dostanie|otrzyma|mój|swój|nasz|jego|jej|ich)(?: (?:teraz|już|też|nadal|obecnie|nowy|inny|własny|osobny))*";
    let link = r"(?: *:|,? (?:to|jest|brzmi|(?-i:zmieni)\p{Ll}+(?: się)? na))";
    expression(&format!(
        r"(?im)(?:\b(?:{called}|{held}) +wew(?:n?\b\.?|nętrzn(?:y|ego|ym)\b)(?:[,:]|(?:,? \pL+\.?){{0,8}}?{link})?|(?:^|[,;:(|\t]|\. ) *wewnętrzny (?:do|dla)(?:,? \pL+\.?){{1,6}}?{link}) +(?:(?:nr|numer)\.? )?(\d{{1,6}})\b"
    ))
});
static FOLLOWER: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"^(?: *[:–-]| (?:ma|na|pod|to|teraz)){0,3} +(\d{1,6})(?: *(?:[,;.)\r\n]|$)| (?:a|i|oraz|lub)\b)",
    )
});
// "Telefon wewnętrzny recepcji: 100": the unit stands between the label and the number.
static UNIT_EXTENSION: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\bwew(?:n?\b\.?|nętrzn(?:y|ego|ym)\b)([^.;\d]*)$"));
static PHONE_SHAPE: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^(?:\+|\()?\d(?:[ ()./-]{0,2}\d){6,14}\)?$"));
// "Wew." is an extension next to a number or a person, and an inner dimension next to a part.
static EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(\)?[\s,;:/(–-]{0,4}\b(?:tel\.? ?)?(?:wew(?:n|nętrzn\pL{1,3})?\b\.?|(w\.|ext\b\.?|extension|durchwahl|dw\b\.?|poste|apparat))[ :]{0,3}(?:nr\.? ?)?)(\d{1,6})\b",
    )
});
static DOCUMENT_TAIL: LazyLock<Regex> = LazyLock::new(|| expression(r"^[/.,-]\d"));
static LABELLED_EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"\b(?i:tel(?:efon(?:u|em)?)?\.?|nr\.?|numer(?:u|em|ze)?) +(?i:wew(?:n|nętrzn\pL{1,3})?\b)\.?(?:[ :]|(?i:(?:do|dla|pana?|panu|pani|panią) \p{Ll}+|nr|to|jest|teraz|do|dla|pana?|pani|panią)\b\.?|\p{Lu}[\pL\pM'’ʼ‐‑-]*)*[ :](\d{1,6})\b",
    )
});
pub(super) static PHONE_GROUPS: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"\+\d{1,3}(?:[ .-]?\(?\d{1,4}\)?){2,5}\b|\b\d{3}[ -]\d{3}[ -]\d{3}\b|\(?\b\d{2}\)?[ -]\d{3}[ -]\d{2}[ -]\d{2}\b",
    )
});
static NUMBER_BEFORE: LazyLock<Regex> = LazyLock::new(|| expression(r"\d[ .,-]?$"));
static NUMBER_AFTER: LazyLock<Regex> = LazyLock::new(|| expression(r"^[ .,-]?\d"));

// "(22) 555 70 11" is one number: the bracket opened just before it belongs to it, a closing one after it does not.
pub(super) fn whole_number(text: &str, start: usize, end: usize) -> (usize, usize) {
    let value = &text[start..end];
    match (value.find('('), value.find(')')) {
        (Some(0), None) => (start + 1, end),
        (open, Some(close)) if open.is_none_or(|open| close < open) => {
            if close + 1 == value.len() {
                (start, end - 1)
            } else if text[..start].ends_with('(') {
                (start - 1, end)
            } else {
                (start, end)
            }
        }
        _ => (start, end),
    }
}

// The model may mark only some groups of a telephone number; the rest would give the number away.
pub(super) fn whole_groups(text: &str, spans: &mut Vec<Span>) {
    let known = Coverage::new(
        spans
            .iter()
            .filter(|s| matches!(s.category.as_str(), "PHONE_NUMBER" | "PERSON_IDENTIFIER")),
    );
    let found: Vec<_> = PHONE_GROUPS
        .find_iter(text)
        .filter(|m| {
            known.overlaps(m.start(), m.end())
                && !known.contains(m.start(), m.end())
                // Behind a country code the number has any length, so only its missing start counts.
                && !(m.as_str().starts_with('+') && known.overlaps(m.start(), m.start() + 1))
                && !NUMBER_BEFORE.is_match(previous_line(text, m.start()))
                && !NUMBER_AFTER.is_match(&text[m.end()..])
        })
        .map(|m| Span {
            start: m.start(),
            end: m.end(),
            category: "PHONE_NUMBER".to_owned(),
        })
        .collect();
    spans.extend(found);
}

// Whether the number behind a label such as "wew." is an extension, not a size or a reference.
pub(super) fn is_extension(text: &str, start: usize, end: usize) -> bool {
    let before = previous_line(text, start);
    let after = text[end..].lines().next().unwrap_or_default();
    !QUANTITY.is_match(after)
        && !MEASURED.is_match(after)
        && !DIMENSION.is_match(after)
        && !DOCUMENT_TAIL.is_match(after)
        && !INNER_SIZE.is_match(before)
        && !internal_reference(before)
}

// A document may consist of a single endless line, and every number in it asks for its surroundings.
pub(super) const NEIGHBOURHOOD: usize = 2_048;

// A number that differs only by the code of the country is the same number.
fn subscriber(value: &str) -> u64 {
    let digits = value.bytes().filter(u8::is_ascii_digit);
    digits.fold(0, |n, digit| {
        (n * 10 + u64::from(digit - b'0')) % 1_000_000_000
    })
}

// A desk may use the private telephone of one person, so only fixed lines count as shared. Which
// numbers are mobile is known for Poland alone.
pub(super) fn fixed_line(value: &str) -> bool {
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    let national = digits.trim_start_matches('0');
    let national = match national.strip_prefix("48") {
        Some(rest) if rest.len() == 9 => rest,
        _ => national,
    };
    national.len() == 9
        && !matches!(
            subscriber(national) / 10_000_000,
            45 | 50 | 51 | 53 | 57 | 60 | 66 | 69 | 72 | 73 | 78 | 79 | 88
        )
}

// Whether nobody stands close enough to own a shared number: neither a known person, nor the writer,
// nor a line or a sentence that is nothing but a name, such as a signature.
fn nobody_near(text: &str, start: usize, end: usize, people: &Coverage) -> bool {
    let filled = |line: &&str| !line.trim().is_empty();
    let above = text[..start].split_inclusive('\n').rev();
    let below = text[end..].split_inclusive('\n');
    let from = above
        .scan(0, |lines, line| {
            *lines += usize::from(filled(&line));
            (*lines <= 13).then_some(line.len())
        })
        .sum::<usize>();
    let to = below
        .scan(0, |lines, line| {
            *lines += usize::from(filled(&line));
            (*lines <= 5).then_some(line.len())
        })
        .sum::<usize>();
    let from = text.ceil_char_boundary((start - from).max(start.saturating_sub(NEIGHBOURHOOD)));
    let to = text.floor_char_boundary((end + to).min(end + NEIGHBOURHOOD));
    let near = &text[from..to];
    !people.overlaps(from, to)
        && !WRITER.is_match(near)
        && !near
            .split(['\n', '\r', '.', '!', '?'])
            .any(|part| surname_shaped(part.trim_matches([' ', '\t', ',', '-', '–'])))
}

// Whether a sentence about a shared number speaks of no person. A name that nothing else has found
// still shows by its capital inside the sentence, or by standing between the marks. An announcement of
// a shared number is short, and a longer sentence proves nothing.
fn names_nobody(sentence: &str) -> bool {
    const ANNOUNCEMENT: usize = 512;
    if sentence.len() > ANNOUNCEMENT {
        return false;
    }
    let mut opening = true;
    let strange = sentence.split_inclusive(' ').any(|part| {
        let word = part.trim_matches(|c: char| !c.is_alphanumeric());
        let alone = !part.ends_with(|c: char| c.is_whitespace())
            || part.trim_end().ends_with([',', ';', ':', ')', '-', '–']);
        let first = opening && !word.is_empty();
        opening &= word.is_empty();
        word.starts_with(char::is_uppercase)
            && (!first || alone)
            && !describes_unit(word)
            && !heading(word)
    });
    // "Główna księgowa: centrala ..., wew. 15": the switchboard is only the way to its owner.
    let led = SHARED_UNIT
        .find(sentence)
        .map_or("", |unit| &sentence[..unit.start()]);
    let led = led.trim_end();
    let mark = led.chars().next_back();
    let owner = led.trim_end_matches([':', ',', '-', '–', '(', ' ']);
    let owned = match mark {
        Some(':') => !describes_unit(owner),
        Some(',' | '-' | '–' | '(') => {
            owner.split_whitespace().nth(2).is_none() && !describes_unit(owner)
        }
        _ => false,
    };
    !strange && !owned && !PERSONAL_SUBJECT.is_match(sentence) && !WORKER.is_match(sentence)
}

// Whether every word between a shared unit and its number only describes the unit.
pub(super) fn describes_unit(gap: &str) -> bool {
    gap.split(|c: char| c.is_whitespace() || c.is_ascii_digit() || ",:;()/+–-".contains(c))
        .filter(|word| !word.is_empty())
        .all(|word| {
            LINE_WORD.is_match(word)
                || SHARED_UNIT.is_match(word)
                || ORGANIZATION.is_match(word)
                || PUBLIC_BODY.is_match(word)
                || BUSINESS.is_match(word)
        })
}

// An extension belongs to everybody when a shared unit announces it and nobody else may own it.
fn shared_extension(text: &str, start: usize, end: usize, people: &Coverage) -> bool {
    let (from, to) = sentence_around(text, start, end);
    let before = &text[from..start];
    let nobody = || names_nobody(&text[from..to]) && nobody_near(text, start, end, people);
    let Some(label) = EXTENSION_LABEL.find(before) else {
        let unit = UNIT_EXTENSION.captures(before).and_then(|c| c.get(1));
        let unit = unit.map_or("", |unit| unit.as_str());
        return SHARED_UNIT.is_match(unit) && describes_unit(unit) && nobody();
    };
    let before = &before[..label.start()];
    let announced = SHARED_UNIT
        .find_iter(before)
        .last()
        .is_some_and(|unit| describes_unit(&before[unit.end()..]));
    let offered = || {
        let line = previous_line(text, from + before.len());
        let opens = line.trim_end().is_empty() || line.trim_end().ends_with([',', ';', '(']);
        let near = &text[text.floor_char_boundary(start.saturating_sub(NEIGHBOURHOOD))..start];
        (MENU.is_match(before) || (opens && PURPOSE.is_match(&text[end..to])))
            && SHARED_UNIT.is_match(near)
    };
    (announced || offered()) && nobody()
}

// The numbers of hotlines, switchboards and front desks, unless the same text gives them as the
// number of a person.
pub(super) fn shared_lines(text: &str, spans: &mut Vec<Span>) {
    let people = Coverage::new(spans.iter().filter(|s| person(&s.category)));
    let phone =
        |s: &Span| s.category == "PHONE_NUMBER" || PHONE_SHAPE.is_match(&text[s.start..s.end]);
    let mut shared = vec![];
    for line in SHARED_LINE.captures_iter(text) {
        let (Some(noun), Some(gap), Some(number)) = (line.get(0), line.get(2), line.get(3)) else {
            continue;
        };
        let (from, to) = sentence_around(text, noun.start(), number.end());
        if !describes_unit(gap.as_str())
            || people.overlaps(from, to)
            || PERSONAL_SUBJECT.is_match(&text[from..to])
        {
            continue;
        }
        let impersonal =
            names_nobody(&text[from..to]) && nobody_near(text, noun.start(), number.end(), &people);
        if line.get(1).is_some()
            && (!impersonal
                || !fixed_line(number.as_str())
                || NUMBER_OF.is_match(&text[from..noun.start()]))
        {
            continue;
        }
        let extension = EXTENSION
            .captures(&text[number.end()..])
            .and_then(|c| c.get(3))
            .filter(|_| impersonal);
        let end = number.end() + extension.map_or(0, |m| m.end());
        shared.push((number.start(), end, subscriber(number.as_str())));
    }
    let inner: Vec<_> = spans
        .iter()
        .filter(|s| s.end - s.start <= 6 && phone(s))
        .filter(|s| shared_extension(text, s.start, s.end, &people))
        .map(|s| (s.start, s.end, subscriber(&text[s.start..s.end])))
        .collect();
    shared.extend(inner);
    if shared.is_empty() {
        return;
    }
    let lines = Coverage::of(shared.iter().map(|&(start, end, _)| (start, end)).collect());
    let personal: BTreeSet<_> = spans
        .iter()
        .filter(|s| phone(s) && !lines.overlaps(s.start, s.end))
        .map(|s| subscriber(&text[s.start..s.end]))
        .collect();
    let released = shared
        .into_iter()
        .filter(|(_, _, number)| !personal.contains(number))
        .map(|(start, end, _)| (start, end));
    let released = Coverage::of(released.collect());
    // The model may split the number, and a few digits of it identify nobody.
    let piece = |s: &Span| {
        let digits = text[s.start..s.end].bytes().filter(u8::is_ascii_digit);
        digits.count() < 7
    };
    spans.retain(|s| !released.contains(s.start, s.end) || !(phone(s) || piece(s)));
}

// Whether both words begin alike once the marks of the Polish letters are gone: "budzet", "Budżetu".
fn same_stem(a: &str, b: &str) -> bool {
    let plain = |word: &str| -> Vec<char> {
        let small = word.chars().flat_map(char::to_lowercase);
        let plain = small.map(|c| match c {
            'ą' => 'a',
            'ć' => 'c',
            'ę' => 'e',
            'ł' => 'l',
            'ń' => 'n',
            'ó' => 'o',
            'ś' => 's',
            'ź' | 'ż' => 'z',
            c => c,
        });
        plain.collect()
    };
    let (a, b) = (plain(a), plain(b));
    let alike = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    alike >= 4.max(a.len().saturating_sub(2))
}

// The address, the mailbox and the telephones of a public unit, where nothing points at a person.
pub(super) fn public_units(text: &str, spans: &mut Vec<Span>) {
    const REACH: usize = 512;
    let people = Coverage::new(spans.iter().filter(|s| person(&s.category)));
    // What a reader still sees without the values, each at its place.
    let mut visible = Zeroizing::new(text.as_bytes().to_vec());
    for span in spans.iter() {
        let value = visible[span.start..span.end].iter_mut();
        value.filter(|c| **c != b'\n').for_each(|c| *c = b' ');
    }
    let Ok(visible) = std::str::from_utf8(&visible) else {
        return;
    };
    let public = |s: &Span| {
        let value = &text[s.start..s.end];
        let from = text.ceil_char_boundary(s.start.saturating_sub(REACH));
        let Some(led) = UNIT_VALUE.captures_at(&visible[..s.start], from) else {
            return false;
        };
        let suits = match s.category.as_str() {
            "EMAIL_ADDRESS" => {
                let first = value.split(|c: char| !c.is_alphabetic()).next();
                let words = led[0].split([' ', ':', '\n']);
                words
                    .into_iter()
                    .any(|word| same_stem(first.unwrap_or_default(), word))
            }
            "POSTAL_ADDRESS" | "GEO_LOCATION" => true,
            "PHONE_NUMBER" => fixed_line(value),
            _ => false,
        };
        let (_, to) = sentence_around(text, s.start, s.end);
        // "Szkoła podaje: ...": a small word after the unit may also be a verb.
        let named = led
            .get(1)
            .is_none_or(|name| !CONJUGATED.is_match(name.as_str()));
        suits
            && named
            && names_nobody(&visible[s.end..to])
            && !LIVES.is_match(visible[s.end..to].trim_end_matches(['.', '!', '?']))
            && !PERSONAL_SUBJECT.is_match(&led[0])
            && nobody_near(text, s.start, s.end, &people)
    };
    let known = |s: &Span| match s.category.as_str() {
        "PHONE_NUMBER" => subscriber(&text[s.start..s.end]).to_string(),
        _ => text[s.start..s.end].to_lowercase(),
    };
    let (released, kept): (Vec<_>, Vec<_>) = spans.drain(..).partition(public);
    // Elsewhere the same value may be somebody's.
    let personal: BTreeSet<_> = kept.iter().map(known).collect();
    let personal = released
        .into_iter()
        .filter(|s| personal.contains(&known(s)));
    *spans = kept
        .into_iter()
        .chain(personal.collect::<Vec<_>>())
        .collect();
}

// "Kłos ma wew. 540, a Sowa 541": the label is said once, and the next person follows with a number of
// the same length.
fn followers(text: &str, spans: &[Span], known: &[(usize, usize)]) -> Vec<(usize, usize)> {
    const REACH: usize = 160;
    let short = |s: &&Span| s.category == "PHONE_NUMBER" && s.end - s.start <= 6;
    let mut known = known.to_vec();
    known.extend(spans.iter().filter(short).map(|s| (s.start, s.end)));
    known.sort_unstable();
    let mut next: Vec<_> = spans
        .iter()
        .filter(|s| person(&s.category))
        .filter_map(|s| {
            let number = FOLLOWER.captures(&text[s.end..])?.get(1)?;
            Some((s.end + number.start(), s.end + number.end()))
        })
        .collect();
    next.sort_unstable();
    let mut found: Vec<(usize, usize)> = vec![];
    for (start, end) in next {
        let before = known.partition_point(|&(from, _)| from < start);
        let labelled = before.checked_sub(1).map(|at| known[at]);
        let same = labelled
            .max(found.last().copied())
            .is_some_and(|(from, to)| {
                to <= start
                    && start - to <= REACH
                    && to - from == end - start
                    && !text[to..start].contains(['\n', '\r', '!', '?'])
                    && !text[to..start].contains(". ")
            });
        if same {
            found.push((start, end));
        }
    }
    found
}

pub(super) fn extensions(text: &str, spans: &mut Vec<Span>) {
    let listed = spans.iter().filter_map(|s| {
        // "Numer służbowy: 22 555 70 11" may count as the identifier of an employee.
        let phone = s.category == "PHONE_NUMBER"
            || (!person(&s.category) && PHONE_SHAPE.is_match(&text[s.start..s.end]));
        if !phone && !person(&s.category) && s.category != "EMAIL_ADDRESS" {
            return None;
        }
        let found = EXTENSION.captures(&text[s.end..])?;
        // The short labels mean an extension only after a number.
        let value = found.get(3).filter(|_| phone || found.get(2).is_none())?;
        Some((s.end + value.start(), s.end + value.end()))
    });
    let labelled = LABELLED_EXTENSION
        .captures_iter(text)
        .filter_map(|c| c.get(1))
        .map(|m| (m.start(), m.end()));
    let bare = BARE_EXTENSION
        .captures_iter(text)
        .filter_map(|c| c.get(1))
        .map(|m| (m.start(), m.end()));
    let announced = ANNOUNCED_EXTENSION
        .captures_iter(text)
        .filter_map(|c| c.get(1))
        .map(|m| (m.start(), m.end()));
    // Most labels satisfy several of these rules, and the check is the expensive part.
    let candidates: BTreeSet<_> = listed
        .chain(labelled)
        .chain(bare)
        .chain(announced)
        .collect();
    let mut found: Vec<_> = candidates
        .into_iter()
        .filter(|&(start, end)| is_extension(text, start, end))
        .collect();
    let next = followers(text, spans, &found);
    found.extend(next);
    let found: Vec<_> = found
        .into_iter()
        .map(|(start, end)| Span {
            start,
            end,
            category: "PHONE_NUMBER".to_owned(),
        })
        .collect();
    spans.extend(found);
}
