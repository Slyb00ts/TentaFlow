// ============ File: scan/address.rs - The parts of a postal address. ============

use super::{
    contacts::describes_unit,
    expression,
    fields::{country_form, PLACE, POSTCODES},
    layout::POSTCODE,
    names::PUBLIC_NAME,
    text::push_parts,
    Span,
};
use regex::Regex;
use std::sync::LazyLock;

static ADDRESS_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)^(?:zam\.|zamieszkał\pL*|zameldowan\pL*|mieszka\pL{0,2}|meldunek|adres)[ :]+")
});
static COUNTRY: LazyLock<Regex> = LazyLock::new(|| expression(r"(?i)^(?:polska|poland)$"));
// A room or a staircase says nothing on its own, but next to a street number it completes the address.
static ADDRESS_TAIL: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:,? *\b((?:kl\.|klatka) *(?:\d{1,2}|\pL)\b))?(?:,? *\b(piętro *\d{1,2}))?,? *\b((?:m|lok|mieszk|pok)(?:\.|ani[ea]|alu?|ój|oju)? *(?:nr )?\d+[a-z]?)\b",
    )
});
// "Przy ul. Polnej 7 w Otwocku".
static TOWN_AFTER_STREET: LazyLock<Regex> =
    LazyLock::new(|| expression(&format!(r"^,? we? ({PLACE})")));

// A street, a postal code and a town are values of their own; whatever joins them stays untouched.
pub(super) fn push_address(text: &str, start: usize, end: usize, kind: &str, out: &mut Vec<Span>) {
    let mut part = |from: usize, to: usize| {
        let label = ADDRESS_LABEL
            .find(&text[from..to])
            .map_or(0, |label| label.len());
        let value = text[from + label..to].trim();
        // Without a number only a capital tells a town from "third floor".
        if !COUNTRY.is_match(value)
            && (value.contains(|c: char| c.is_ascii_digit())
                || value.starts_with(char::is_uppercase))
        {
            push_parts(text, from + label, to, kind, out);
        }
    };
    let mut at = start;
    for piece in text[start..end].split([',', ';']) {
        let code = POSTCODES.find_iter(piece).find(|code| {
            piece[..code.start()]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace)
                && piece[code.end()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace)
        });
        let (from, until) = code.map_or((0, 0), |code| (code.start(), code.end()));
        part(at, at + from);
        part(at + from, at + until);
        part(at + until, at + piece.len());
        at += piece.len() + 1;
    }
}

pub(super) fn address_tails(text: &str, spans: &mut Vec<Span>) {
    let found: Vec<_> = spans
        .iter()
        .filter(|s| s.category == "POSTAL_ADDRESS" && !POSTCODE.is_match(&text[s.start..s.end]))
        .filter(|s| text[s.start..s.end].contains(|c: char| c.is_ascii_digit()))
        .flat_map(|s| {
            let rest = &text[s.end..];
            let town = TOWN_AFTER_STREET.captures(rest).filter(|town| {
                let place = town[1].split(' ').next().unwrap_or_default();
                !describes_unit(place) && !PUBLIC_NAME.is_match(place) && !country_form(&town[1])
            });
            [ADDRESS_TAIL.captures(rest), town].map(|tail| Some((s.end, tail?)))
        })
        .flatten()
        .flat_map(|(end, tail)| {
            let parts: Vec<_> = tail.iter().skip(1).flatten().collect();
            parts.into_iter().map(move |m| Span {
                start: end + m.start(),
                end: end + m.end(),
                category: "POSTAL_ADDRESS".to_owned(),
            })
        })
        .collect();
    spans.extend(found);
}
