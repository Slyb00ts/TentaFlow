// ===== File: fhir/primitive.rs - how single values are written =====

use std::cmp::Ordering;

use super::definitions::{Definitions, Structure};
use super::json::is_a_number;
use super::narrative;
use super::references::is_absolute;

/// Whether a text is a value of a primitive type.
pub(super) fn is_written_well(kind: &Structure, text: &str) -> bool {
    match &*kind.name {
        "xhtml" => return narrative::is_a_div(text),
        "base64Binary" => return is_base64(text),
        "decimal" => return is_a_number(text),
        _ => {}
    }
    if text
        .chars()
        .any(|c| c < ' ' && !matches!(c, '\t' | '\r' | '\n'))
    {
        return false;
    }
    if !kind.form.as_ref().is_none_or(|form| form.is_match(text)) {
        return false;
    }
    match &*kind.name {
        "integer" => text.parse::<i32>().is_ok(),
        "positiveInt" | "unsignedInt" => text.parse::<u32>().is_ok_and(|n| n <= i32::MAX as u32),
        "date" | "dateTime" | "instant" => is_a_day(text),
        // Resources limit a text to a megabyte.
        "string" | "markdown" => text.len() <= 1024 * 1024,
        // A canonical address names the same thing everywhere, so it cannot depend on
        // where it stands, unless it leads inside the resource.
        "canonical" => (is_absolute(text) || text.starts_with('#')) && is_a_whole_name(text),
        "uri" | "url" => is_a_whole_name(text),
        _ => true,
    }
}

/// An address that says it is a UUID or an OID is written as those types say.
fn is_a_whole_name(text: &str) -> bool {
    let as_type = |name: &str| {
        let form = Definitions::r4()
            .of(name)
            .and_then(|kind| kind.form.as_ref());
        form.is_none_or(|form| form.is_match(text))
    };
    if text.starts_with("urn:uuid:") {
        as_type("uuid")
    } else if text.starts_with("urn:oid:") {
        as_type("oid")
    } else {
        true
    }
}

fn is_base64(text: &str) -> bool {
    let (mut signs, mut ends) = (0, 0);
    for byte in text.bytes() {
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => {}
            b'=' => ends += 1,
            _ if ends > 0 => return false,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => signs += 1,
            _ => return false,
        }
    }
    signs > 0 && ends <= 2 && (signs + ends) % 4 == 0
}

/// Whether the day exists in the calendar; the pattern has already judged the form.
fn is_a_day(text: &str) -> bool {
    let mut parts = text
        .get(..10)
        .unwrap_or(text)
        .split('-')
        .map(str::parse::<u32>);
    let (Some(Ok(year)), Some(Ok(month)), Some(Ok(day))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return true;
    };
    day <= days_in(year, month)
}

fn days_in(year: u32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Compares numbers as people do, without turning them into binary fractions. Nothing
/// when one of them is not a number.
pub(super) fn compare_numbers(left: &str, right: &str) -> Option<Ordering> {
    let (left, right) = (Digits::of(left)?, Digits::of(right)?);
    if left.is_negative != right.is_negative {
        return Some(if left.is_negative {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    let sizes = left
        .point
        .cmp(&right.point)
        .then_with(|| left.digits.cmp(&right.digits));
    let order = match (left.digits.is_empty(), right.digits.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => sizes,
    };
    Some(if left.is_negative {
        order.reverse()
    } else {
        order
    })
}

/// 0.DIGITS times ten to the power of `point`, without zeros at either end.
struct Digits {
    is_negative: bool,
    digits: String,
    point: i64,
}

impl Digits {
    fn of(text: &str) -> Option<Self> {
        if !is_a_number(text) {
            return None;
        }
        let (number, power) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
        let power: i64 = power.parse().ok()?;
        let plain = number.strip_prefix('-').unwrap_or(number);
        let (whole, part) = plain.split_once('.').unwrap_or((plain, ""));
        let all = format!("{whole}{part}");
        let leading = all.len() - all.trim_start_matches('0').len();
        let digits = all.trim_matches('0').to_owned();
        Some(Self {
            is_negative: number.starts_with('-') && !digits.is_empty(),
            point: (whole.len() as i64)
                .checked_add(power)?
                .checked_sub(leading as i64)?,
            digits,
        })
    }
}

/// Compares dates and times. Nothing when one says less than the other needs, as 2024
/// against 2024-05.
pub(super) fn compare_moments(left: &str, right: &str) -> Option<Ordering> {
    let (left, right) = (Moment::of(left)?, Moment::of(right)?);
    if left.has_zone != right.has_zone && left.parts.len() > 3 && right.parts.len() > 3 {
        return None;
    }
    let same = left.parts.len().min(right.parts.len());
    match left.parts[..same].cmp(&right.parts[..same]) {
        Ordering::Equal if left.parts.len() != right.parts.len() => None,
        order => Some(order),
    }
}

/// Year, month, day, hour, minute, and thousandths of a second; at UTC when the zone is
/// known.
struct Moment {
    parts: Vec<i64>,
    has_zone: bool,
}

impl Moment {
    fn of(text: &str) -> Option<Self> {
        let (day, time) = match text.split_once('T') {
            Some((day, time)) => (day, time),
            None if text.contains(':') => ("", text),
            None => (text, ""),
        };
        let mut parts = Vec::new();
        for part in day.split('-').filter(|part| !part.is_empty()) {
            parts.push(part.parse().ok()?);
        }
        let zone = time.find(['Z', '+', '-']);
        let (clock, zone) = time.split_at(zone.unwrap_or(time.len()));
        for (at, part) in clock.split(':').filter(|part| !part.is_empty()).enumerate() {
            parts.push(match part.split_once('.') {
                _ if at < 2 => part.parse().ok()?,
                None => part.parse::<i64>().ok()? * 1000,
                Some((seconds, rest)) => {
                    let thousandths: String = format!("{rest}000").chars().take(3).collect();
                    seconds.parse::<i64>().ok()? * 1000 + thousandths.parse::<i64>().ok()?
                }
            });
        }
        if let Some((hours, minutes)) = zone.get(1..).and_then(|zone| zone.split_once(':')) {
            let shift = hours.parse::<i64>().ok()? * 60 + minutes.parse::<i64>().ok()?;
            let shift = if zone.starts_with('-') { -shift } else { shift };
            shift_by(&mut parts, -shift);
        }
        Some(Self {
            parts,
            has_zone: !zone.is_empty(),
        })
    }
}

fn shift_by(parts: &mut [i64], minutes: i64) {
    let [year, month, day, hour, minute, ..] = parts else {
        return;
    };
    let total = *hour * 60 + *minute + minutes;
    (*hour, *minute) = (total.rem_euclid(24 * 60) / 60, total.rem_euclid(60));
    *day += total.div_euclid(24 * 60);
    if *day < 1 {
        *month -= 1;
        if *month < 1 {
            (*year, *month) = (*year - 1, 12);
        }
        *day = i64::from(days_in(*year as u32, *month as u32));
    } else if *day > i64::from(days_in(*year as u32, *month as u32)) {
        (*month, *day) = (*month + 1, 1);
        if *month > 12 {
            (*year, *month) = (*year + 1, 1);
        }
    }
}
