// ===== File: hl7v2/check.rs - a message against its version of the standard =====
//
// Checks the order of segments, required and repeated values, how values of the plain
// types are written and the codes of the tables HL7 itself defines. Codes of a table
// left to hospitals are theirs, so they are not checked. Segments that begin with `Z`
// belong to one system and may stand anywhere.

use super::definitions::{Definitions, Element, ValueKind};
use super::problem::{Problem, Rule};
use super::{Message, HEADER};

/// Enough for a person to see what is wrong; a broken message would name each field.
const MOST_PROBLEMS: usize = 100;
/// The standard's way to say "delete what you have".
const NOTHING: &str = "\"\"";
const ANY_SEGMENT: &str = "ANYHL7SEGMENT";

/// What is wrong with the message, at most the first hundred things.
pub fn check(message: &Message) -> Vec<Problem> {
    let Some(definitions) = Definitions::of(&message.text("MSH-12")) else {
        return vec![Problem::new("MSH-12", Rule::Version)];
    };
    let mut found = Found(Vec::new());
    let (code, event) = (message.text("MSH-9.1"), message.text("MSH-9.2"));
    let named = message.text("MSH-9.3");
    let structure = match definitions.messages.get(&named) {
        Some(structure) => Some(structure),
        None => definitions
            .structure(&code, &event)
            .and_then(|name| definitions.messages.get(name)),
    };
    match structure {
        Some(structure) => check_order(message, structure, &mut found),
        None => found.add("MSH-9", Rule::Structure),
    }
    let values = Values {
        message,
        definitions,
    };
    values.check(&mut found);
    found.0
}

struct Found(Vec<Problem>);

impl Found {
    fn add(&mut self, place: impl Into<String>, rule: Rule) {
        if self.0.len() < MOST_PROBLEMS {
            self.0.push(Problem::new(place, rule));
        }
    }
}

/// `OBX` or `OBX[2]`: the first one is what a place without a number means.
fn numbered(name: &str, number: usize) -> String {
    match number {
        1 => name.to_string(),
        number => format!("{name}[{number}]"),
    }
}

// --- the order of segments ---------------------------------------------------------

struct Order<'a> {
    /// Names of the segments with their number among those of the same name.
    segments: Vec<(&'a str, usize)>,
    at: usize,
    /// From the outside in: the group being read, when it may stand again, and what comes
    /// after it.
    after: Vec<(Option<&'a Element>, &'a [Element])>,
    found: &'a mut Found,
}

fn check_order(message: &Message, structure: &[Element], found: &mut Found) {
    let mut segments: Vec<(&str, usize)> = Vec::new();
    for (name, _) in message
        .segments()
        .filter(|(name, _)| !name.starts_with('Z'))
    {
        let before = segments.iter().rev().find(|(other, _)| *other == name);
        segments.push((name, before.map_or(1, |(_, number)| number + 1)));
    }
    let mut order = Order {
        segments,
        at: 0,
        after: Vec::new(),
        found,
    };
    order.sequence(structure);
    while order.next().is_some() {
        order.skip();
    }
}

fn holds(elements: &[Element], name: &str) -> bool {
    elements.iter().any(|element| {
        element.name == name || holds(&element.group, name) || holds(&element.one_of, name)
    })
}

/// Whether the element can begin with the segment.
fn begins_with(element: &Element, name: &str) -> bool {
    if element.is_a_segment() {
        return element.name == name || element.name == ANY_SEGMENT;
    }
    let mut group = element.group.iter();
    let required = group.position(|inner| inner.min > 0);
    let first = &element.group[..required.map_or(element.group.len(), |at| at + 1)];
    let mut first = first.iter().chain(&element.one_of);
    first.any(|inner| begins_with(inner, name))
}

/// The segment whose absence says that the whole group is absent.
fn first_required(element: &Element) -> &str {
    let mut required = element.group.iter().filter(|inner| inner.min > 0);
    match required.next().or(element.one_of.first()) {
        Some(inner) => first_required(inner),
        None => &element.name,
    }
}

impl<'a> Order<'a> {
    fn next(&self) -> Option<&'a str> {
        self.segments.get(self.at).map(|(name, _)| *name)
    }

    fn skip(&mut self) {
        let (name, number) = self.segments[self.at];
        let before = self.at.checked_sub(1).map(|at| self.segments[at].0);
        let rule = match before == Some(name) {
            true => Rule::SegmentRepeats,
            false => Rule::SegmentOutOfPlace,
        };
        self.found.add(numbered(name, number), rule);
        self.at += 1;
    }

    /// Passes over segments that can stand neither here nor anywhere later.
    fn skip_strangers(&mut self, from_here: &'a [Element]) {
        while let Some(name) = self.next() {
            let mut later = self.after.iter().copied().chain([(None, from_here)]);
            let can_follow = later.any(|(again, elements)| {
                again.is_some_and(|group| begins_with(group, name))
                    || holds(elements, name)
                    || holds(elements, ANY_SEGMENT)
            });
            if can_follow {
                return;
            }
            self.skip();
        }
    }

    fn sequence(&mut self, elements: &'a [Element]) {
        for (at, element) in elements.iter().enumerate() {
            self.skip_strangers(&elements[at..]);
            let mut times = 0;
            while element.max.is_none_or(|most| times < most)
                && self.next().is_some_and(|name| {
                    // A required group is read even when its own beginning is what is missing.
                    begins_with(element, name)
                        || (times < element.min && holds(&element.group, name))
                })
            {
                let repeats = element.max.is_none_or(|most| times + 1 < most);
                self.after
                    .push((repeats.then_some(element), &elements[at + 1..]));
                self.one(element);
                self.after.pop();
                times += 1;
            }
            if times < element.min {
                self.found
                    .add(first_required(element), Rule::SegmentMissing);
            }
        }
    }

    fn one(&mut self, element: &'a Element) {
        if element.is_a_segment() {
            self.at += 1;
        } else if element.one_of.is_empty() {
            self.sequence(&element.group);
        } else if let Some(name) = self.next() {
            let mut choices = element.one_of.iter().enumerate();
            let chosen = choices.find(|(_, choice)| begins_with(choice, name));
            if let Some((at, _)) = chosen {
                self.sequence(&element.one_of[at..=at]);
            }
        }
    }
}

// --- the values --------------------------------------------------------------------

struct Values<'a> {
    message: &'a Message,
    definitions: &'static Definitions,
}

impl Values<'_> {
    fn check(&self, found: &mut Found) {
        let mut numbers = std::collections::HashMap::new();
        for (name, fields) in self.message.segments() {
            let number: &mut usize = numbers.entry(name).or_default();
            *number += 1;
            let Some(kinds) = self.definitions.segments.get(name) else {
                continue;
            };
            let place = numbered(name, *number);
            let set_here = if name == HEADER { 2 } else { 0 };
            for (at, kind) in kinds.iter().enumerate().skip(set_here) {
                let field = fields.get(at).map_or("", String::as_str);
                self.field(kind, field, fields, &format!("{place}-{}", at + 1), found);
            }
            let mut beyond = fields.iter().enumerate().skip(kinds.len());
            if let Some((at, _)) = beyond.find(|(_, field)| !field.is_empty()) {
                found.add(format!("{place}-{}", at + 1), Rule::ValueUnknown);
            }
        }
    }

    fn field(
        &self,
        kind: &ValueKind,
        field: &str,
        segment: &[String],
        place: &str,
        found: &mut Found,
    ) {
        if field.is_empty() {
            if kind.min > 0 {
                found.add(place, Rule::ValueMissing);
            }
            return;
        }
        if kind.max == Some(0) {
            return found.add(place, Rule::ValueWithdrawn);
        }
        let repetitions = field.split(self.message.separators().repetition);
        if kind
            .max
            .is_some_and(|most| repetitions.clone().count() > most)
        {
            found.add(place, Rule::ValueRepeats);
        }
        // Only a result says itself, in OBX-2, what type it is of.
        let own = match kind.kind.as_str() {
            "varies" if place.starts_with("OBX") => segment.get(1).map_or("", String::as_str),
            other => other,
        };
        for (at, value) in repetitions
            .enumerate()
            .filter(|(_, value)| !value.is_empty())
        {
            let place = match at {
                0 => place.to_string(),
                at => format!("{place}[{}]", at + 1),
            };
            self.value(own, kind.table.as_deref(), value, 0, &place, found);
        }
    }

    /// A value of a type; `depth` says how many signs that cut it are already used.
    fn value(
        &self,
        kind: &str,
        table: Option<&str>,
        value: &str,
        depth: usize,
        place: &str,
        found: &mut Found,
    ) {
        if value == NOTHING {
            return;
        }
        let separators = self.message.separators();
        let signs = [Some(separators.component), separators.subcomponent];
        let sign = signs.get(depth).copied().flatten();
        let mut parts = value.split(|letter| Some(letter) == sign);
        let Some(kinds) = self.definitions.types.get(kind) else {
            let text = parts.next().unwrap_or_default();
            let first = text
                .split(|letter| Some(letter) == separators.subcomponent)
                .next();
            if parts.any(|part| !part.is_empty()) {
                found.add(place, Rule::ValueUnknown);
            }
            return self.plain(kind, table, first.unwrap_or_default(), place, found);
        };
        if sign.is_none() {
            // Nothing cuts a part of a part of a part: only its first one can be here.
            if let Some(first) = kinds.first() {
                self.value(
                    &first.kind,
                    first.table.as_deref(),
                    value,
                    depth,
                    place,
                    found,
                );
            }
            return;
        }
        for (at, part_kind) in kinds.iter().enumerate() {
            let part = parts.next().unwrap_or_default();
            let place = format!("{place}.{}", at + 1);
            if !part.is_empty() {
                let table = part_kind.table.as_deref();
                self.value(&part_kind.kind, table, part, depth + 1, &place, found);
            } else if part_kind.min > 0 {
                found.add(place, Rule::ValueMissing);
            }
        }
        if parts.any(|part| !part.is_empty()) {
            found.add(place, Rule::ValueUnknown);
        }
    }

    fn plain(&self, kind: &str, table: Option<&str>, text: &str, place: &str, found: &mut Found) {
        let is_well_written = match kind {
            "SI" => text.len() <= 4 && is_digits(text),
            "NM" => is_a_number(text),
            "DT" => is_a_date(text),
            "TM" => is_a_time(text),
            "DTM" => is_a_moment(text),
            _ => true,
        };
        if !text.is_empty() && !is_well_written {
            found.add(place, Rule::Format);
        }
        let codes = table
            .filter(|_| kind == "ID")
            .and_then(|table| self.definitions.tables.get(table));
        if codes
            .is_some_and(|codes| !text.is_empty() && !codes.iter().any(|code| is_code(code, text)))
        {
            found.add(place, Rule::Code);
        }
    }
}

/// Some codes stand for many: `HL7nnnn` is the number of a table, `99zzz` a name a
/// hospital gave its own system.
fn is_code(code: &str, text: &str) -> bool {
    if let Some(begins) = code.strip_suffix("nnnn") {
        return text.strip_prefix(begins).is_some_and(is_digits);
    }
    let begins = code.strip_suffix("zzz").or(code.strip_suffix("xxx"));
    code == text || begins.is_some_and(|begins| text.starts_with(begins))
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_a_number(text: &str) -> bool {
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let digits = |text: &str| text.is_empty() || is_digits(text);
    digits(whole) && digits(part) && !(whole.is_empty() && part.is_empty())
}

/// Pairs of digits with the highest and the lowest each may be.
fn is_in(text: &str, limits: &[(u32, u32)]) -> bool {
    let is_even = text.len() % 2 == 0 && text.len() / 2 <= limits.len();
    is_even
        && is_digits(text)
        && limits.iter().enumerate().all(|(at, (least, most))| {
            let pair = text.get(at * 2..at * 2 + 2);
            let number = pair.and_then(|pair| pair.parse::<u32>().ok());
            number.is_none_or(|number| (*least..=*most).contains(&number))
        })
}

fn is_a_date(text: &str) -> bool {
    let Some((year, rest)) = text.split_at_checked(4) else {
        return false;
    };
    let number = |text: Option<&str>| text.and_then(|text| text.parse::<u32>().ok());
    if !is_digits(year) || !(rest.is_empty() || is_in(rest, &[(1, 12), (1, 31)])) {
        return false;
    }
    let Some(day) = number(rest.get(2..4)) else {
        return true;
    };
    let year = number(Some(year)).unwrap_or_default();
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let longest = match number(rest.get(..2)) {
        Some(2) if is_leap => 29,
        Some(2) => 28,
        Some(4 | 6 | 9 | 11) => 30,
        _ => 31,
    };
    day <= longest
}

/// `HH[MM[SS[.S[S[S[S]]]]]]`, the zone after it.
fn is_a_time(text: &str) -> bool {
    let (text, zone) = match text.find(['+', '-']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let (text, part) = match text.split_once('.') {
        Some((text, part)) => (text, Some(part)),
        None => (text, None),
    };
    let is_part = |part: &str| text.len() == 6 && part.len() <= 4 && is_digits(part);
    let is_zone = |zone: &str| zone.len() == 4 && is_in(zone, &[(0, 14), (0, 59)]);
    is_in(text, &[(0, 23), (0, 59), (0, 59)])
        && part.is_none_or(is_part)
        && zone.is_none_or(is_zone)
}

fn is_a_moment(text: &str) -> bool {
    let zone = text.find(['+', '-']).unwrap_or(text.len());
    if zone <= 8 {
        let is_zone = |zone: &str| zone.len() == 4 && is_in(zone, &[(0, 14), (0, 59)]);
        return is_a_date(&text[..zone]) && (zone == text.len() || is_zone(&text[zone + 1..]));
    }
    text.is_char_boundary(8) && is_a_date(&text[..8]) && is_a_time(&text[8..])
}
