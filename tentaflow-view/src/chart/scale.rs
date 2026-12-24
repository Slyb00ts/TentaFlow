// =============================================================================
// File: tentaflow-view/src/chart/scale.rs
// Purpose: Round numbers and round moments for the edge of a chart.
// =============================================================================

use crate::data::{Field, FieldKind, Value};
use crate::locale::Locale;

const SECOND: f64 = 1e3;
const MINUTE: f64 = 60.0 * SECOND;
const HOUR: f64 = 60.0 * MINUTE;
const DAY: f64 = 24.0 * HOUR;
/// Steps a clock is read with.
const LENGTHS: [f64; 22] = [
    1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, SECOND, 2.0 * SECOND, 5.0 * SECOND, 10.0 * SECOND, 15.0 * SECOND, 30.0 * SECOND, MINUTE, 2.0 * MINUTE, 5.0 * MINUTE, 10.0 * MINUTE, 15.0 * MINUTE,
    30.0 * MINUTE, HOUR,
];
const HOURS: [f64; 5] = [HOUR, 2.0 * HOUR, 3.0 * HOUR, 6.0 * HOUR, 12.0 * HOUR];
const DAYS: [i64; 5] = [1, 2, 5, 7, 14];
const MONTHS: [i64; 6] = [1, 2, 3, 6, 12, 60];

/// The next round number: 1, 2, 2.5, 5 and their tens.
fn round_up(step: f64) -> f64 {
    let ten = 10f64.powf(step.log10().floor());
    let share = step / ten;
    ten * [1.0, 2.0, 2.5, 5.0].into_iter().find(|round| share <= round + 1e-9).unwrap_or(10.0)
}

fn round_length(step: f64) -> f64 {
    LENGTHS.into_iter().chain(HOURS).find(|round| step <= round + 1e-9).unwrap_or_else(|| round_up(step / DAY) * DAY)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub from: f64,
    pub to: f64,
    pub step: f64,
}

impl Scale {
    /// Round ends around the values, at most `steps` steps between them.
    pub fn around(field: &Field, least: f64, most: f64, steps: usize) -> Scale {
        let (least, most) = if least < most { (least, most) } else { (least.min(0.0), if most > 0.0 { most } else { least.min(0.0) + 1.0 }) };
        let wide = (most - least) / steps.max(1) as f64;
        let mut step = if field.kind == FieldKind::Length { round_length(wide) } else { round_up(wide) };
        // Half of a patient is not a mark on a scale.
        if matches!(&field.kind, FieldKind::Number { decimals: 0, .. }) {
            step = step.max(1.0).ceil();
        }
        Scale { from: (least / step + 1e-9).floor() * step, to: (most / step - 1e-9).ceil() * step, step }
    }

    pub fn marks(&self) -> Vec<f64> {
        let count = ((self.to - self.from) / self.step).round() as usize;
        (0..=count).map(|at| self.from + at as f64 * self.step).collect()
    }

    /// 0 at the lower end, 1 at the upper one.
    pub fn share(&self, value: f64) -> f64 {
        (value - self.from) / (self.to - self.from)
    }
}

/// A number beside its line. All of one scale are said one way.
pub fn mark(locale: &Locale, field: &Field, scale: &Scale, value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let FieldKind::Number { .. } = field.kind else { return locale.show(field, &Value::Number(value)).to_string() };
    let most = scale.to.abs().max(scale.from.abs());
    let (size, unit) = [(1e9, "short.billion"), (1e6, "short.million"), (1e3, "short.thousand")].into_iter().find(|(size, _)| most >= *size && most >= 1e4).unwrap_or((1.0, ""));
    let (value, step) = (value / size, scale.step / size);
    let decimals = (0..3).find(|digits| { let whole = step * 10f64.powi(*digits); (whole - whole.round()).abs() < 1e-6 }).unwrap_or(3);
    let says = locale.number(value, decimals as usize);
    if unit.is_empty() { says } else { format!("{says}\u{a0}{}", locale.t(unit)) }
}

/// Round moments between two ends, not more than `most`, with their names: hours
/// of a day, days of a month, months.
pub fn moments(locale: &Locale, from: f64, to: f64, most: usize) -> Vec<(f64, String)> {
    if to <= from || most == 0 {
        return Vec::new();
    }
    let step = (to - from) / most as f64;
    let first = locale.day_of(from as i64);
    if step <= 12.0 * HOUR {
        let step = round_length(step);
        // Counted from the midnight of the person, so the hours are round for them.
        let mut found = Vec::new();
        let mut day = first;
        loop {
            let midnight = locale.midnight(day) as f64;
            if midnight > to || found.len() > 200 {
                return found;
            }
            let next = locale.midnight(day + 1) as f64;
            let mut at = midnight;
            while at < next - 1.0 {
                if at >= from && at <= to {
                    let name = if at == midnight && to - from > 6.0 * HOUR { locale.short_day(day) } else { clock(locale, at, step) };
                    found.push((at, name));
                }
                at += step;
            }
            day += 1;
        }
    }
    let last = locale.day_of(to as i64);
    if let Some(step) = DAYS.into_iter().find(|days| (*days as f64) * DAY >= step - 1.0) {
        // Weeks begin on a Monday.
        let begin = if step % 7 == 0 { first + (4 - first).rem_euclid(7) } else { first };
        return (begin..=last).step_by(step as usize).map(|day| (locale.midnight(day) as f64, locale.short_day(day))).filter(|(at, _)| *at >= from && *at <= to).collect();
    }
    let step = MONTHS.into_iter().find(|months| (*months as f64) * 30.4 * DAY >= step - DAY).unwrap_or(120);
    let month = locale.month(from as i64);
    (month..=locale.month(to as i64))
        .filter(|month| month % step == 0)
        .map(|month| (locale.midnight(locale.first_of(month)) as f64, locale.short_month(month)))
        .filter(|(at, _)| *at >= from && *at <= to)
        .collect()
}

fn clock(locale: &Locale, at: f64, step: f64) -> String {
    let says = locale.day_and_clock(at as i64).1;
    if step >= MINUTE { says } else { format!("{says}:{:02}", (at / SECOND).rem_euclid(60.0) as u32) }
}

/// Round steps back from the present: `30 s`, `1 min 0 s`.
pub fn ago(window: f64, most: usize) -> Vec<f64> {
    let step = round_length(window / most.max(1) as f64);
    (0..).map(|at| at as f64 * step).take_while(|back| *back <= window + 1.0).collect()
}
