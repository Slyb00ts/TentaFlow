// ============ File: scan/layout.rs - Tables, forms and key-value pairs: which heading explains which value. ============

use super::{
    address::push_address,
    expression,
    fields::{before_prose, labelled_people, personal_heading, personal_value, HOME, PARTY, STAFF},
    names::BUSINESS,
    text::{particle, person, push_parts, Coverage},
    Span,
};
use regex::Regex;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::LazyLock;

pub(super) static CITIES: LazyLock<BTreeSet<&'static str>> =
    LazyLock::new(|| include_str!("../../data/pl-cities.txt").lines().collect());
pub(super) static POSTCODE: LazyLock<Regex> = LazyLock::new(|| expression(r"^\d{2}-\d{3}$"));
pub(super) static NOT_NAME: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:n/?a|brak(?: danych)?|nie (?:podano|przypisano|wskazano|wyznaczono|ustalono)|nieznan[yae]|nie dotyczy|wakat|vacat|razem|łącznie|ogółem|anonim(?:owy)?|bez podpisu|nieczytelny|usunięto|zastrzeżon[ey]|wymagan[eya]|opcjonaln[eya]|required|optional|null|none|undefined|string|true|false)$",
    )
});
pub(super) static TABLE_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:wymiar etatu|ważne (?:od|do)|stanowisko|dział|osoba kontaktowa|klient(?:ka)?|odbiorca|nadawca|zleceniodawca|zleceniobiorca|zgłaszający|przyjmujący|prowadzący|opiekun(?:ka)?|uczeń|kierowca|pojazd|trasa|najemca|właściciel(?:ka)?|lokal|czynsz|wpłata|pracownik|etat|nadgodziny|urlop|meldunek|dopisek|uwagi|lekarz|pacjent(?:ka)?|maszyna|towar|dostawca|wiek|funkcja|wydział|autor|recenzent|lokalizacja|obsada|brygada|wykonanie|przełożony|rodzic|nauczyciel|przedmiot|ocena|gabinet|dyżurny|ilość|jednostka|wartość|zamawiający|wykonawca|inwestor|obiekt|etap|referent|sprawa|adresat|uczestnik|miejsce|zastępca|kierownik|brygadzista|zawód|narodowość|obywatelstwo|powód|termin|godziny?|sala|plan|wynik|nip|regon|krs|miasto|miejscowość|ulica|kraj|kod(?: pocztowy)?|(?:nr|numer) (?:domu|lokalu|mieszkania|pokoju|telefonu|konta|umowy|faktury|sprawy|paczki)|data (?:ur\.|wydania|zgłoszenia|zatrudnienia|ustania|urodzenia|rozpoczęcia|zakończenia)|adres(?: e-mail| zamieszkania)?|e-mail|tel(?:efon)?|pesel|płeć|kwota|status|numer|lp|zmiana|podpis|imi(?:[ęe]|ona)|nazwisk[oa]|nr pracownika|imi(?:[ęe]|ona) i nazwisk[oa]|nazwisk[oa] i imi(?:[ęe]|ona)|(?:first|last|full|middle|given|family) name|surname)\.?$",
    )
});
static PEOPLE_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:imi(?:ę|ona)|nazwisk[oa]|(?:pracowni|pacjent|klient|student|ucze[nń]|uczenn|ubezpieczon|kierowc|opiekun|osob|uczestni|lokator|najemc|zleceniobiorc)\pL{0,5})\b",
    )
});
// Every value under such a heading should name a person, even a surname that is also a noun.
pub(super) static NAME_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:\pL+ )?(?:nazwisk[oa]|imi(?:[ęe]|ona)|surname|(?:first|last|full|middle|given|family|maiden) ?name)(?: i (?:nazwisk[oa]|imi(?:[ęe]|ona)))?(?: \pL+)?$",
    )
});
// Under such a heading stands a person, a company or the name of a thing.
pub(super) static PERSON_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:(?:(?:user|customer|client|contact|patient|employee) )?name|osoba(?: kontaktowa)?|klient(?:ka)?|odbiorca|nadawca|adresat(?:ka)?|kontakt|contact|person|customer|client|patient|employee)$",
    )
});
// Where somebody lives, as long as the same row names this person.
static ADDRESS_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:\pL+ )?(?:miasto|miejscowo(?:ść|sc)|ulica|adres|kod pocztowy|city|town|street|address|post ?code|zip(?: code)?)(?: (?:zamieszkania|zameldowania|domowy|korespondencyjny))?$",
    )
});
static TOWN_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:miasto|miejscowo(?:ść|sc)|city|town)(?: (?:pracowni|pacjent|klient|student|ucz(?:ni|enn)|uczestni|lokator|najemc)\pL{1,5})?$",
    )
});
static HOME_COLUMN: LazyLock<Regex> =
    LazyLock::new(|| expression(&format!(r"(?i)^(?:data i )?{HOME}\b")));
// What has a place of its own, so that a town beside it says nothing about the person.
static PLACED: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:kurs|szkoleni|warsztat|konferencj|spotkani|wydarzeni|spektakl|koncert|wykład|egzamin|oddział|fili|jednostk|placówk|obiekt|budow|magazyn|siedzib|trasa|szkoł)\pL{0,3}\b",
    )
});
pub(super) static ROLE_COLUMN: LazyLock<Regex> =
    LazyLock::new(|| expression(&format!("(?i)^(?:{PARTY}|{STAFF}|{JOB})$")));
// What else a record of a person holds beside the name and the numbers.
static PERSONAL_DETAIL: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:l\.?p\.?|wiek|płeć|e-?mail|stanowisko|funkcja|zaw[óo]d|etat|obywatelstwo|narodowość)$",
    )
});
static THING_COLUMN: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:dzia[łl]|wydzia[łl]|stanowisko|funkcja|zaw[óo]d|trasa|pojazd|maszyna|urządzenie|towar|produkt|materiał|marka|model|kolor)$",
    )
});
// "imie=Ewa", "\"city\": \"Konin\"", "<surname>Kłos": a key speaks for its value like a heading does.
static KEY: LazyLock<Regex> = LazyLock::new(|| {
    expression(r#"([\pL_][\pL\d_.\[\]-]{0,47})(?: ?=>? ?|["'] ?(?::|=>?) ?|(: ?|>))["']?"#)
});
// In a form such a word may also stand before a company: "Operator: ..."; above a column of a table
// that names machines or shifts it speaks of people.
pub(super) const JOB: &str = r"operator(?:ka)?|magazynier(?:ka)?|monter(?:ka)?|mechanik|serwisant(?:ka)?|dyspozytor(?:ka)?|koordynator(?:ka)?|konsultant(?:ka)?|asystent(?:ka)?|instruktor(?:ka)?|trener(?:ka)?|wychowaw(?:ca|czyni)|sprzedaw(?:ca|czyni)|zawodni(?:k|czka)|użytkowni(?:k|czka)|rodzic|dziecko";
// A form may hold several fields in one line, with nothing but spaces between its columns.
pub(super) static GAP: LazyLock<Regex> = LazyLock::new(|| expression(r" {2,}"));

// "Nr ewidencyjny" may belong to a machine, unless the same block of the form names a person.
fn forms(text: &str) -> Vec<Cell<'_>> {
    let mut found: Vec<Cell> = vec![];
    let mut block = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let line = line.trim_end();
        if line.is_empty() {
            block = at;
        } else if let Some((label, value)) = line.split_once(':') {
            found.push(Cell {
                heading: label.trim().into(),
                row: block,
                people: false,
                closed: None,
                start: start + line.len() - value.trim_start().len(),
                end: start + line.len(),
            });
        }
    }
    for block in found.chunk_by_mut(|a, b| a.row == b.row) {
        let people = block.iter().any(|c| PEOPLE_COLUMN.is_match(&c.heading));
        block.iter_mut().for_each(|cell| cell.people = people);
    }
    found
}

/// What the lines of the text say about their own values, read once for all the rules.
pub(super) struct Layout<'a> {
    pub(super) cells: Vec<Cell<'a>>,
    pub(super) forms: Vec<Cell<'a>>,
    pub(super) things: Vec<(usize, usize)>,
    pub(super) people: Vec<(usize, usize)>,
}

impl<'a> Layout<'a> {
    pub(super) fn of(text: &'a str) -> Self {
        let cells = cells(text);
        Self {
            things: things(text, &cells),
            people: labelled_people(text),
            forms: forms(text),
            cells,
        }
    }
}

pub(super) struct Cell<'a> {
    pub(super) heading: Cow<'a, str>,
    // Where the line of the cell starts.
    row: usize,
    // The table lists people, so its numbers are theirs.
    pub(super) people: bool,
    // Behind a key written for a program: where the program ends the value. It needs no capital.
    pub(super) closed: Option<usize>,
    pub(super) start: usize,
    pub(super) end: usize,
}

// "Nazwisko klienta" and "Imię dziecka" are headings as much as "Nazwisko".
pub(super) fn heading(cell: &str) -> bool {
    let qualified = || {
        cell.starts_with(char::is_uppercase)
            && cell.match_indices(' ').any(|(at, _)| {
                TABLE_COLUMN.is_match(&cell[..at])
                    && cell[at + 1..]
                        .split(' ')
                        .all(|w| w.starts_with(char::is_lowercase) && !particle(w))
            })
    };
    cell.len() <= 96
        && (TABLE_COLUMN.is_match(cell)
            || THING_COLUMN.is_match(cell)
            || personal_heading(cell).is_some()
            || qualified()
            || (cell.contains([',', '/']) && headings(cell).into_iter().all(heading)))
}

// "Nazwisko, imię" stands above the values of two columns.
fn headings(cell: &str) -> Vec<&str> {
    let parts = cell.split([',', '/']).map(|part| {
        let inner = part.rsplit('(').next().unwrap_or(part);
        inner.trim_matches([' ', ')'])
    });
    let parts: Vec<_> = parts.collect();
    if parts.len() > 1 {
        parts
    } else {
        vec![cell]
    }
}

// "klient_nazwisko", "firstName" and "adres[miasto]" in ordinary words.
fn key_words(key: &str) -> String {
    let mut words = String::with_capacity(key.len());
    let mut small = false;
    for c in key.chars() {
        if !c.is_alphanumeric() || (small && c.is_uppercase()) {
            words.push(' ');
        }
        small = c.is_lowercase();
        words.extend(c.to_lowercase().filter(|c| c.is_alphanumeric()));
    }
    words.trim().to_owned()
}

// The values of one line that a program has written with their keys.
fn pairs(line: &str, start: usize, record: usize) -> Vec<Cell<'_>> {
    let joined = line.contains(['&', '|', ';']);
    let keys: Vec<_> = KEY
        .captures_iter(line)
        .filter_map(|c| Some((c.get(0)?, c.get(1)?, c.get(2).map_or("=", |m| m.as_str()))))
        .filter(|(whole, _, mark)| match *mark {
            "=" => true,
            ">" => line[..whole.start()].ends_with('<'),
            _ => joined,
        })
        .collect();
    let mut found = vec![];
    for (i, (whole, key, _)) in keys.iter().enumerate() {
        let until = keys
            .get(i + 1)
            .map_or(line.len(), |(next, ..)| next.start());
        let value = &line[whole.end()..until];
        let quote = whole.as_str().chars().next_back();
        let end = match quote.filter(|c| matches!(c, '"' | '\'')) {
            Some(quote) => value.find(quote),
            None => value.find(['&', ';', '|', '\t', '<', '>', '"', '}', ')']),
        };
        let heading = key_words(key.as_str());
        let from = start + whole.end();
        // "adres: Leśna 2; Konin | tel: ...": without a key of its own the rest may belong here too.
        let rest = &value[end.unwrap_or(value.len())..];
        let open = rest.starts_with([';', '|', '\t']) && rest.contains(char::is_alphanumeric);
        let closed = from
            + if open {
                value.len()
            } else {
                value.len() - rest.len()
            };
        let value = &value[..value.len() - rest.len()];
        let mut items = if ADDRESS_COLUMN.is_match(&heading) {
            vec![(0, value.len())]
        } else {
            row(value, Some(','))
        };
        // Without a mark of its end the value may go over into a sentence.
        if end.is_none() {
            items.truncate(1);
        }
        found.extend(items.into_iter().map(|(at, to)| {
            let item = &value[at..to];
            let item = end.map_or_else(|| before_prose(item, true), |_| item);
            let item = item.trim_end_matches([' ', ',', '.', '?']);
            Cell {
                heading: heading.clone().into(),
                row: record,
                people: false,
                closed: Some(closed),
                start: from + at,
                end: from + at + item.len(),
            }
        }));
    }
    found
}

fn names_people(heading: &str) -> bool {
    PEOPLE_COLUMN.is_match(heading) || NAME_COLUMN.is_match(heading)
}

// What separates the columns of a table. Many printed tables have nothing but wide gaps.
const COLUMN_MARKS: [Option<char>; 5] = [Some('\t'), Some('|'), Some(';'), Some(','), None];

// The places of the values of one line. Wide gaps leave no trace of an empty cell.
fn row(line: &str, mark: Option<char>) -> Vec<(usize, usize)> {
    let mut found = vec![];
    if let Some(mark) = mark {
        let mut at = 0;
        for cell in line.split(mark) {
            let start = at + cell.len() - cell.trim_start().len();
            found.push((start, start + cell.trim().len()));
            at += cell.len() + mark.len_utf8();
        }
    } else {
        let end = line.trim_end().len();
        let mut at = line.len() - line.trim_start().len();
        let gaps = GAP
            .find_iter(&line[..end])
            .map(|gap| (gap.start(), gap.end()));
        for (until, next) in gaps.chain([(end, end)]) {
            if at < until {
                found.push((at, until));
            }
            at = at.max(next);
        }
    }
    found
}

struct Table<'a> {
    pub(super) mark: Option<char>,
    pub(super) people: bool,
    header: &'a str,
    columns: Vec<(usize, usize)>,
}

impl<'a> Table<'a> {
    pub(super) fn of(line: &'a str) -> Option<Self> {
        if line.len() > 1024 || line.contains(|c: char| c.is_ascii_digit()) {
            return None;
        }
        COLUMN_MARKS.into_iter().find_map(|mark| {
            let columns = row(line, mark);
            if columns.len() < 2 {
                return None;
            }
            let names = || {
                columns
                    .iter()
                    .flat_map(|&(start, end)| headings(&line[start..end]))
            };
            let people =
                names().any(names_people) && names().any(|h| personal_heading(h).is_some());
            let named = names().any(|h| NAME_COLUMN.is_match(h) || ROLE_COLUMN.is_match(h))
                // Commas join the words of a sentence too, so there two headings must be known.
                && ((mark != Some(',') && columns.len() > 2)
                    || names()
                        .filter(|h| heading(h) || ROLE_COLUMN.is_match(h))
                        .count()
                        > 1)
                && names().all(|h| h.split(' ').count() < 5);
            // Such a table names no person, but it does tell what its own words mean.
            let explained = mark != Some(',')
                && names().any(|h| THING_COLUMN.is_match(h))
                && names().filter(|h| heading(h)).count() > 1;
            (people || named || explained).then_some(Self {
                mark,
                people,
                header: line,
                columns,
            })
        })
    }

    // The heading above a value: with an empty cell in the line only its position tells.
    fn above(&self, line: &str, values: &[(usize, usize)], index: usize) -> &'a str {
        let place = |line: &str, (start, end): (usize, usize)| {
            let left = line[..start].chars().count();
            (left, left + line[start..end].chars().count())
        };
        let same = self.columns.len() == values.len();
        let (start, end) = if same {
            self.columns[index]
        } else {
            let (left, right) = place(line, values[index]);
            *self
                .columns
                .iter()
                .min_by_key(|&&heading| {
                    let (start, end) = place(self.header, heading);
                    left.abs_diff(start).min(right.abs_diff(end))
                })
                .expect("a table has headings")
        };
        &self.header[start..end]
    }
}

// A heading speaks for every value below it, while the model may see only a row of bare values.
pub(super) fn cells(text: &str) -> Vec<Cell<'_>> {
    let mut found = vec![];
    let mut table: Option<Table> = None;
    let mut block = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(known) = &table {
            let values = row(line, known.mark);
            let whole = values.len() == known.columns.len();
            let partial = known.mark.is_none() && (2..known.columns.len()).contains(&values.len());
            // A ruled line under the headings, not a value.
            if line.len() > 2 && line.chars().all(|c| "-=_+|: ".contains(c)) {
                continue;
            }
            if (whole || partial) && !values.iter().all(|&(from, to)| heading(&line[from..to])) {
                for (i, &(from, to)) in values.iter().enumerate().filter(|(_, v)| v.0 < v.1) {
                    let names = headings(known.above(line, &values, i));
                    let mut parts = row(&line[from..to], Some(','));
                    if parts.len() != names.len() {
                        parts = vec![(0, to - from)];
                    }
                    found.extend(names.iter().zip(parts).map(|(&name, part)| Cell {
                        heading: name.into(),
                        row: start,
                        people: known.people,
                        closed: None,
                        start: start + from + part.0,
                        end: start + from + part.1,
                    }));
                }
                continue;
            }
        }
        table = Table::of(line);
        // Lines of one key each describe the same record; a line of several is a record itself.
        let mut record = pairs(line, start, block.unwrap_or(start));
        let ends: BTreeSet<_> = record.iter().map(|cell| cell.closed).collect();
        if ends.len() > 1 {
            record.iter_mut().for_each(|cell| cell.row = start);
        }
        block = block.or(Some(start)).filter(|_| ends.len() == 1);
        found.extend(record);
    }
    let people: BTreeSet<_> = found
        .iter()
        .filter(|cell| {
            names_people(&cell.heading)
                || (cell.closed.is_some() && PERSON_COLUMN.is_match(&cell.heading))
        })
        .map(|cell| cell.row)
        .collect();
    for cell in found.iter_mut().filter(|cell| cell.closed.is_some()) {
        cell.people = people.contains(&cell.row);
    }
    found.retain(|cell| cell.start < cell.end);
    found
}

// Words that a table itself explains: its own headings, and one word under "Dział" or "Marka".
fn things(text: &str, cells: &[Cell]) -> Vec<(usize, usize)> {
    let mut found: Vec<_> = cells
        .iter()
        .filter(|c| THING_COLUMN.is_match(&c.heading))
        .map(|c| (c.start, c.end))
        .filter(|&(start, end)| {
            let value = &text[start..end];
            // A route is a chain of towns.
            let mut stops = value.split(['-', '–', ',']).map(str::trim);
            !value.contains(' ') || stops.all(|stop| CITIES.contains(stop))
        })
        .collect();
    let mut at = 0;
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        for mark in COLUMN_MARKS {
            let cells = row(line, mark);
            if cells.len() < 2 {
                continue;
            }
            let value = |&(start, end): &(usize, usize)| &line[start..end];
            let names = || cells.iter().flat_map(|cell| headings(value(cell)));
            let known = names().filter(|name| heading(name)).count();
            if known < 2 {
                continue;
            }
            // "Nazwisko;Premia" above a row of values; "Imię;Ewa;Nazwisko;Kłos" is not a header.
            let named = names().any(|name| NAME_COLUMN.is_match(name));
            let header = named
                && lines.peek().is_some_and(|next| {
                    let values = row(next, mark);
                    values.len() == cells.len()
                        && !values
                            .iter()
                            .any(|&(start, end)| heading(&next[start..end]))
                });
            let explained = cells.iter().filter(|cell| header || heading(value(cell)));
            found.extend(explained.map(|&(start, end)| (at + start, at + end)));
        }
        at += line.len();
    }
    found
}

pub(super) fn columns(text: &str, cells: &[Cell], spans: &mut Vec<Span>) {
    for cell in cells.iter().filter(|cell| cell.people) {
        let value = &text[cell.start..cell.end];
        if let Some((kind, _)) =
            personal_heading(&cell.heading).filter(|&k| personal_value(k, value))
        {
            push_parts(text, cell.start, cell.end, kind, spans);
        }
    }
}

// The address in the same row as a name is where this person lives. A town alone may also be the place
// of a shop or of a course, unless its heading or a program keeps it with the person.
pub(super) fn homes(text: &str, cells: &[Cell], spans: &mut Vec<Span>) {
    let people = Coverage::new(spans.iter().filter(|s| person(&s.category)));
    let named: BTreeSet<_> = cells
        .iter()
        .filter(|cell| people.overlaps(cell.start, cell.end))
        .map(|cell| cell.row)
        .collect();
    let address = |cell: &&Cell| {
        ADDRESS_COLUMN.is_match(&cell.heading)
            || (cell.heading.eq_ignore_ascii_case("kod")
                && POSTCODE.is_match(&text[cell.start..cell.end]))
    };
    let addresses: BTreeSet<_> = cells
        .iter()
        .filter(address)
        .filter(|cell| cell.closed.is_some() || !TOWN_COLUMN.is_match(&cell.heading))
        .map(|cell| cell.row)
        .collect();
    let lives = |cell: &&Cell| {
        HOME_COLUMN.is_match(&cell.heading)
            || (address(cell) && named.contains(&cell.row) && addresses.contains(&cell.row))
    };
    for cell in cells.iter().filter(lives) {
        let value = &text[cell.start..cell.end];
        if NOT_NAME.is_match(value) {
            continue;
        }
        let bare = cell.closed.is_some() && value.chars().all(|c| c.is_lowercase() || c == ' ');
        let push = if bare { push_parts } else { push_address };
        push(text, cell.start, cell.end, "POSTAL_ADDRESS", spans);
    }
}

// A record that holds nothing but the data of a person does not say whose town it names: of the person,
// of the workplace or of a course. Only a reader can tell.
pub(super) fn undecided_town(text: &str, layout: &Layout, spans: &[Span]) -> bool {
    let people = Coverage::new(spans.iter().filter(|s| person(&s.category)));
    let known = Coverage::new(spans.iter());
    let named = |start, end| people.overlaps(start, end);
    let own = |start, end| known.overlaps(start, end) && !named(start, end);
    let town = |start: usize, end: usize| {
        let value = &text[start..end];
        value.starts_with(char::is_uppercase)
            && !NOT_NAME.is_match(value)
            && !known.overlaps(start, end)
    };
    let about = |heading: &str| {
        TOWN_COLUMN.is_match(heading)
            || PERSONAL_DETAIL.is_match(heading)
            || PERSON_COLUMN.is_match(heading)
            || ROLE_COLUMN.is_match(heading)
            || names_people(heading)
            || personal_heading(heading).is_some()
    };
    let record = |row: &[Cell]| {
        row.iter()
            .any(|c| TOWN_COLUMN.is_match(&c.heading) && town(c.start, c.end))
            && row.iter().any(|c| named(c.start, c.end))
            && (row.iter().any(|c| own(c.start, c.end)) || row.iter().all(|c| about(&c.heading)))
            && !row
                .iter()
                .any(|c| PLACED.is_match(&c.heading) || BUSINESS.is_match(&c.heading))
    };
    let explained: BTreeSet<_> = layout.cells.iter().map(|c| c.row).collect();
    let mut at = 0;
    let mut bare = text.split_inclusive('\n').map(|line| {
        let start = at;
        at += line.len();
        (start, line)
    });
    [&layout.cells, &layout.forms]
        .into_iter()
        .any(|cells| cells.chunk_by(|a, b| a.row == b.row).any(record))
        || bare.any(|(start, line)| {
            !explained.contains(&start)
                && COLUMN_MARKS
                    .iter()
                    .filter(|mark| **mark != Some(','))
                    .any(|&mark| {
                        let values = row(line, mark);
                        let any = |rule: &dyn Fn(usize, usize) -> bool| {
                            values
                                .iter()
                                .any(|&(from, to)| rule(start + from, start + to))
                        };
                        values.len() > 2
                            && !any(&|from, to| heading(&text[from..to]))
                            && any(&named)
                            && any(&own)
                            && any(&|from, to| CITIES.contains(&text[from..to]) && town(from, to))
                    })
        })
}
