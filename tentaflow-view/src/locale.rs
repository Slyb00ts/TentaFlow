// =============================================================================
// File: tentaflow-view/src/locale.rs
// Purpose: The language of the person: words of the controls, numbers, sizes,
//          times, and the order of the alphabet.
// =============================================================================

use std::collections::HashMap;
use std::rc::Rc;

use crate::data::{Field, FieldKind, Taken, Unwanted, Value, Wants};
use crate::node::Str;

const WORDS: [(&str, &str); 5] = [
    ("pl", include_str!("../words/pl.txt")),
    ("en", include_str!("../words/en.txt")),
    ("de", include_str!("../words/de.txt")),
    ("fr", include_str!("../words/fr.txt")),
    ("es", include_str!("../words/es.txt")),
];

/// Minutes to add to UTC at a moment, given by the place the control lives in.
type Clock = Rc<dyn Fn(i64) -> i32>;
/// The present moment, given the same way.
type Now = Rc<dyn Fn() -> i64>;

/// The languages there are words in: the code, the flag, and the name as the people
/// who speak it say it.
pub const LANGUAGES: [(&str, &str, &str); 5] = [("pl", "🇵🇱", "Polski"), ("en", "🇬🇧", "English"), ("fr", "🇫🇷", "Français"), ("es", "🇪🇸", "Español"), ("de", "🇩🇪", "Deutsch")];

#[derive(Clone)]
pub struct Locale {
    pub language: &'static str,
    words: Rc<HashMap<&'static str, &'static str>>,
    clock: Clock,
    now: Option<Now>,
}

impl Default for Locale {
    fn default() -> Self {
        Locale::new("pl")
    }
}

impl Locale {
    /// A language without words falls back to English.
    pub fn new(language: &str) -> Locale {
        let (language, words) = WORDS.iter().find(|(name, _)| *name == language).unwrap_or(&WORDS[1]);
        let words = words.lines().filter_map(|line| line.split_once(" = ")).collect();
        Locale { language, words: Rc::new(words), clock: Rc::new(|_| 0), now: None }
    }

    /// The same clock and other words. What `knows` added is to be added again.
    pub fn speaks(&self, language: &str) -> Locale {
        Locale { clock: self.clock.clone(), now: self.now.clone(), ..Locale::new(language) }
    }

    /// More words, of whoever builds with the controls: for every language its
    /// text, a word in a line, `key = words`. English stands in for a language
    /// that is not there.
    pub fn knows(mut self, words: &[(&str, &'static str)]) -> Locale {
        let own = words.iter().find(|(language, _)| *language == self.language).or_else(|| words.iter().find(|(language, _)| *language == "en"));
        if let Some((_, text)) = own {
            Rc::make_mut(&mut self.words).extend(text.lines().filter_map(|line| line.split_once(" = ")));
        }
        self
    }

    pub fn clock(mut self, minutes: impl Fn(i64) -> i32 + 'static) -> Locale {
        self.clock = Rc::new(minutes);
        self
    }

    pub fn now(mut self, now: impl Fn() -> i64 + 'static) -> Locale {
        self.now = Some(Rc::new(now));
        self
    }

    pub fn t(&self, key: &'static str) -> &'static str {
        self.words.get(key).copied().unwrap_or(key)
    }

    /// Words under a name that comes from outside; `None` when nobody wrote any.
    pub fn find(&self, key: &str) -> Option<&'static str> {
        self.words.get(key).copied()
    }

    /// Puts the values in the place of `{}`, one after another.
    pub fn with(&self, key: &'static str, values: &[&str]) -> String {
        let mut says = String::new();
        let mut values = values.iter();
        for (at, part) in self.t(key).split("{}").enumerate() {
            if at > 0 {
                says.push_str(values.next().unwrap_or(&""));
            }
            says.push_str(part);
        }
        says
    }

    /// A number with its noun. The forms stand in one line: `wiersz|wiersze|wierszy`.
    pub fn count(&self, key: &'static str, n: usize) -> String {
        self.count_of(self.t(key), n)
    }

    /// The same with the forms given by the owner of the data.
    pub fn count_of(&self, forms: &str, n: usize) -> String {
        let forms: Vec<&str> = forms.split('|').collect();
        let form = match self.language {
            "pl" => match (n, n % 10, n % 100) {
                (1, ..) => 0,
                (_, 2..=4, tens) if !(12..=14).contains(&tens) => 1,
                _ => 2,
            },
            "fr" => usize::from(n > 1),
            _ => usize::from(n != 1),
        };
        format!("{}\u{a0}{}", self.number(n as f64, 0), forms.get(form).or(forms.last()).copied().unwrap_or(""))
    }

    pub fn number(&self, number: f64, decimals: usize) -> String {
        let (group, point) = match self.language {
            "en" => (",", "."),
            "de" | "es" => (".", ","),
            _ => ("\u{a0}", ","),
        };
        let text = format!("{:.*}", decimals, number.abs());
        let (whole, rest) = text.split_once('.').unwrap_or((&text, ""));
        let mut says = String::new();
        if number < 0.0 && text.bytes().any(|digit| digit != b'0' && digit != b'.') {
            says.push('\u{2212}');
        }
        // Four digits alone are not split in Polish and Spanish.
        let split = whole.len() > 4 || !matches!(self.language, "pl" | "es");
        for (at, digit) in whole.chars().enumerate() {
            if at > 0 && split && (whole.len() - at) % 3 == 0 {
                says.push_str(group);
            }
            says.push(digit);
        }
        if !rest.is_empty() {
            says.push_str(point);
            says.push_str(rest);
        }
        says
    }

    /// `12 418`, `1,2 mln`: for places where the exact number does not fit.
    pub fn about(&self, number: f64) -> String {
        for (size, key) in [(1e9, "short.billion"), (1e6, "short.million")] {
            if number.abs() >= size {
                let part = number / size;
                return format!("{}\u{a0}{}", self.number(part, if part < 10.0 { 2 } else { 1 }), self.t(key));
            }
        }
        self.number(number, if number.fract() == 0.0 { 0 } else { 1 })
    }

    pub fn bytes(&self, bytes: f64) -> String {
        let (mut left, mut unit) = (bytes, 0);
        while left >= 1000.0 && unit < 5 {
            left /= 1000.0;
            unit += 1;
        }
        let decimals = usize::from(unit > 0 && left < 100.0 && (left * 10.0).round() % 10.0 != 0.0);
        format!("{}\u{a0}{}", self.number(left, decimals), ["B", "kB", "MB", "GB", "TB", "PB"][unit])
    }

    pub fn length(&self, ms: f64) -> String {
        if ms < 1000.0 {
            return format!("{}\u{a0}ms", self.number(ms, 0));
        }
        let seconds = ms / 1000.0;
        if seconds < 60.0 {
            return format!("{}\u{a0}s", self.number(seconds, usize::from(seconds < 10.0 && (seconds * 10.0).round() % 10.0 != 0.0)));
        }
        let minutes = (seconds / 60.0).floor();
        if minutes < 60.0 {
            let left = (seconds - minutes * 60.0).round().min(59.0);
            return if left > 0.0 { format!("{minutes}\u{a0}min {left}\u{a0}s") } else { format!("{minutes}\u{a0}min") };
        }
        let hours = (minutes / 60.0).floor();
        let left = minutes - hours * 60.0;
        if left > 0.0 { format!("{hours}\u{a0}h {left}\u{a0}min") } else { format!("{hours}\u{a0}h") }
    }

    /// `2026-12-24` and `13:58`.
    pub fn day_and_clock(&self, ms: i64) -> (String, String) {
        let local = ms + i64::from((self.clock)(ms)) * 60_000;
        let (days, rest) = (local.div_euclid(86_400_000), local.rem_euclid(86_400_000) / 60_000);
        let (year, month, day) = civil(days);
        (format!("{year:04}-{month:02}-{day:02}"), format!("{:02}:{:02}", rest / 60, rest % 60))
    }

    /// The hour, as close as the `step` between two of them needs: `13:52`,
    /// `13:52:08`, `13:52:08,250`.
    pub fn hour(&self, ms: f64, step: f64) -> String {
        let ms = ms.round();
        let says = self.day_and_clock(ms as i64).1;
        let seconds = (ms / 1e3).rem_euclid(60.0);
        if step >= 60e3 {
            says
        } else if step >= 1e3 {
            format!("{says}:{:02}", seconds as u32)
        } else {
            format!("{says}:{:0>6}", self.number(seconds, 3))
        }
    }

    pub fn time(&self, ms: i64, clock: bool) -> String {
        let (day, hour) = self.day_and_clock(ms);
        if clock {
            format!("{day} {hour}")
        } else {
            day
        }
    }

    /// The short way for a place without room: `dziś 13:58`, `24 gru 13:58`,
    /// `13 mar 2025`.
    pub fn when(&self, ms: i64, clock: bool) -> String {
        let Some(now) = &self.now else { return self.time(ms, clock) };
        let day_of = |ms: i64| (ms + i64::from((self.clock)(ms)) * 60_000).div_euclid(86_400_000);
        let (day, today) = (day_of(ms), day_of(now()));
        let hour = if clock { format!(" {}", self.day_and_clock(ms).1) } else { String::new() };
        match today - day {
            0 => return format!("{}{hour}", self.t("today")),
            1 => return format!("{}{hour}", self.t("yesterday")),
            -1 => return format!("{}{hour}", self.t("tomorrow")),
            _ => {}
        }
        let year = civil(day).0;
        let short = self.short_day(day);
        if year == civil(today).0 { format!("{short}{hour}") } else { format!("{short} {year}") }
    }

    /// Months since the year 0 at this moment, and their name back.
    pub fn month(&self, ms: i64) -> i64 {
        let local = ms + i64::from((self.clock)(ms)) * 60_000;
        let (year, month, _) = civil(local.div_euclid(86_400_000));
        year * 12 + month - 1
    }

    pub fn month_name(&self, month: i64) -> Str {
        let names: Vec<&str> = self.t("months").split('|').collect();
        format!("{} {}", names.get(month.rem_euclid(12) as usize).copied().unwrap_or(""), month.div_euclid(12)).into()
    }

    /// `2026-12-24` or `2026-12-24 13:58` as a person types it.
    pub fn read_time(&self, text: &str) -> Option<i64> {
        let mut parts = text.trim().splitn(2, [' ', 'T']);
        let mut day = parts.next()?.splitn(3, ['-', '.', '/']).map(|part| part.parse::<i64>().ok());
        let (a, month, c) = (day.next()??, day.next()??, day.next()??);
        let (year, day) = if a > 31 { (a, c) } else { (c, a) };
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1000..=9999).contains(&year) {
            return None;
        }
        let minutes = match parts.next() {
            Some(clock) => {
                let (hours, minutes) = clock.trim().split_once(':')?;
                let (hours, minutes): (i64, i64) = (hours.parse().ok()?, minutes.get(..2)?.parse().ok()?);
                if hours > 23 || minutes > 59 {
                    return None;
                }
                hours * 60 + minutes
            }
            None => 0,
        };
        let days = days_of(year, month, day);
        if civil(days) != (year, month, day) {
            return None;
        }
        let local = days * 86_400_000 + minutes * 60_000;
        Some(local - i64::from((self.clock)(local)) * 60_000)
    }

    /// A number as a person types it, in any of the usual ways.
    pub fn read_number(&self, text: &str) -> Option<f64> {
        let text: String = text.chars().filter(|c| !c.is_whitespace() && *c != '\u{a0}').collect();
        let text = text.replace('\u{2212}', "-");
        let text = match (text.rfind(','), text.rfind('.')) {
            (Some(comma), Some(point)) if comma > point => text.replace('.', "").replace(',', "."),
            (Some(_), Some(_)) => text.replace(',', ""),
            (Some(_), None) => text.replace(',', "."),
            _ => text,
        };
        text.parse::<f64>().ok().filter(|number| number.is_finite())
    }

    /// `allow` and its brothers in words.
    pub fn right(&self, right: &str) -> &'static str {
        self.t(match right {
            "allow" => "right.allow",
            "deny" => "right.deny",
            "read" => "right.read",
            "write" => "right.write",
            "delete" => "right.delete",
            _ => "right.none",
        })
    }

    /// The value as it stands in a row.
    pub fn show(&self, field: &Field, value: &Value) -> Str {
        match (value.real(), &field.kind) {
            (Value::Missing | Value::Inherited { .. }, _) => "".into(),
            (_, FieldKind::Secret) => "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}".into(),
            (Value::Text(right), FieldKind::Right(_)) => self.right(right).into(),
            (Value::Bool(yes), _) => self.t(if *yes { "yes" } else { "no" }).into(),
            (Value::Number(n), FieldKind::Length) => self.length(*n).into(),
            (Value::Number(n), FieldKind::Bytes) => self.bytes(*n).into(),
            (Value::Number(n), FieldKind::Number { unit, .. }) if unit.contains('|') => self.count_of(unit, n.max(0.0) as usize).into(),
            (Value::Number(n), FieldKind::Number { decimals, unit }) if !unit.is_empty() => {
                format!("{}\u{a0}{unit}", self.number(*n, usize::from(*decimals))).into()
            }
            (Value::Number(n), FieldKind::Number { decimals, .. }) => self.number(*n, usize::from(*decimals)).into(),
            (Value::Number(n), _) => self.number(*n, 0).into(),
            (Value::Time(ms), kind) => self.time(*ms, !matches!(kind, FieldKind::Time { clock: false })).into(),
            (Value::Text(text), _) => field.choice(text).map_or_else(|| text.clone(), |choice| choice.label.clone()),
            (Value::Many(tags), _) => tags.join(", ").into(),
            (Value::File(file), _) => file.name.clone(),
        }
    }

    /// A number in a sentence: `12 mGy`, not `12,0 mGy`.
    pub fn said(&self, field: &Field, number: f64, unit: bool) -> String {
        match &field.kind {
            FieldKind::Number { decimals, unit: own } => {
                let needed = (0..usize::from(*decimals)).find(|digits| (number * 10f64.powi(*digits as i32)).fract().abs() < 1e-9);
                let says = self.number(number, needed.unwrap_or(usize::from(*decimals)));
                if unit && !own.is_empty() && !own.contains('|') { format!("{says}\u{a0}{own}") } else { says }
            }
            _ => self.show(field, &Value::Number(number)).to_string(),
        }
    }

    /// The value in a column whose head has the unit.
    pub fn bare(&self, field: &Field, value: &Value) -> Str {
        match (value, &field.kind) {
            (Value::Number(n), FieldKind::Number { decimals, .. }) => self.number(*n, usize::from(*decimals)).into(),
            _ => self.show(field, value),
        }
    }

    fn digits(&self, number: f64, decimals: usize) -> String {
        format!("{number:.decimals$}").replace('.', if self.language == "en" { "." } else { "," })
    }

    /// The value for a cell of a spreadsheet: a number it can count with, and
    /// nothing that would begin another cell.
    pub fn cell(&self, field: &Field, value: &Value) -> String {
        match (value, &field.kind) {
            (Value::Missing, _) => String::new(),
            (Value::Number(n), FieldKind::Number { decimals, .. }) => self.digits(*n, usize::from(*decimals)),
            _ => self.show(field, value).chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect(),
        }
    }

    /// The value in a list, where times are said the short way.
    pub fn brief(&self, field: &Field, value: &Value) -> Str {
        match (value, &field.kind) {
            (Value::Time(ms), kind) => self.when(*ms, !matches!(kind, FieldKind::Time { clock: false })).into(),
            _ => self.show(field, value),
        }
    }

    /// The value as it stands in a field a person types into.
    pub fn typed(&self, field: &Field, value: &Value) -> String {
        match (value, &field.kind) {
            (Value::Number(n), FieldKind::Number { decimals, .. }) => {
                // A space is the one sign between thousands that is read back in every language.
                let says = self.digits(*n, usize::from(*decimals));
                let whole = says.find(['.', ',']).unwrap_or(says.len());
                let first = usize::from(says.starts_with('-'));
                let split = whole - first > 4;
                says.char_indices().fold(String::with_capacity(says.len() + 4), |mut all, (at, digit)| {
                    if split && at > first && at < whole && (whole - at) % 3 == 0 {
                        all.push('\u{a0}');
                    }
                    all.push(digit);
                    all
                })
            }
            (Value::Number(n), FieldKind::Bytes) => self.in_units(*n, &BYTES, &["B", "kB", "MB", "GB", "TB", "PB"]),
            (Value::Number(n), FieldKind::Length) => self.in_parts(*n),
            (Value::Number(n), _) => n.to_string(),
            (Value::Text(text), _) => text.to_string(),
            _ => self.show(field, value).to_string(),
        }
    }

    /// A length of time the way it is said: `1 h 30 min`, not `1,5 h`.
    fn in_parts(&self, ms: f64) -> String {
        if ms < 1000.0 {
            return format!("{ms} ms");
        }
        let mut left = ms;
        let mut says = Vec::new();
        for (name, size) in [("d", 86.4e6), ("h", 3.6e6), ("min", 60e3)] {
            let many = (left / size).floor();
            if many > 0.0 {
                says.push(format!("{many} {name}"));
                left -= many * size;
            }
        }
        if left > 0.0 {
            let seconds = (left / 1000.0).to_string();
            says.push(format!("{} s", if self.language == "en" { seconds } else { seconds.replace('.', ",") }));
        }
        says.join(" ")
    }

    /// The number in the biggest unit that keeps it whole, so typing it back gives
    /// the same.
    fn in_units(&self, number: f64, units: &[(&str, f64)], names: &[&str]) -> String {
        let fits = |size: f64| number >= size && (number / size * 1000.0).fract() == 0.0;
        let best = units.iter().zip(names).filter(|((_, size), _)| fits(*size)).max_by(|a, b| a.0 .1.total_cmp(&b.0 .1));
        let ((_, size), name) = best.unwrap_or_else(|| {
            let least = units.iter().zip(names).min_by(|a, b| a.0 .1.total_cmp(&b.0 .1));
            least.expect("a unit")
        });
        let says = (number / size).to_string();
        format!("{} {name}", if self.language == "en" { says } else { says.replace('.', ",") })
    }

    /// The other way round. `Err` says why not, as `refused` takes it.
    pub fn read(&self, field: &Field, text: &str) -> Result<Value, &'static str> {
        let text = text.trim();
        if text.is_empty() {
            return if field.required { Err("required") } else { Ok(Value::Missing) };
        }
        let value = match &field.kind {
            FieldKind::Number { .. } => Value::Number(self.read_number(text).ok_or("number")?),
            FieldKind::Bytes => Value::Number(self.read_units(text, &BYTES).ok_or("bytes")?),
            FieldKind::Length => Value::Number(self.read_units(text, &LENGTHS).ok_or("length")?),
            FieldKind::Time { .. } => Value::Time(self.read_time(text).ok_or("time")?),
            FieldKind::Bool => Value::Bool(matches!(text, "1" | "true") || text == self.t("yes")),
            FieldKind::Tags => Value::Many(text.split(',').map(|tag| Str::from(tag.trim())).filter(|tag| !tag.is_empty()).collect()),
            _ => Value::Text(text.into()),
        };
        self.fits(field, &value).map(|()| value)
    }

    /// Whether the field takes the value, before anybody else is asked.
    pub fn fits(&self, field: &Field, value: &Value) -> Result<(), &'static str> {
        if value.is_missing() {
            return if field.required { Err("required") } else { Ok(()) };
        }
        match (field.range, value.number()) {
            (Some((from, to)), Some(number)) if number < from || number > to => Err("range"),
            _ => Ok(()),
        }
    }

    /// Which files are taken, in words: `CSV lub Parquet, do 2 GB`.
    pub fn wants(&self, wants: &Wants) -> String {
        let mut ends: Vec<String> = wants.ends.iter().filter(|end| &***end != "jpeg").map(|end| match &**end {
            "webp" => "WebP".into(),
            "parquet" => "Parquet".into(),
            end => end.to_uppercase(),
        }).collect();
        let last = ends.pop().unwrap_or_default();
        let kinds = if ends.is_empty() { last } else { format!("{} {} {last}", ends.join(", "), self.t("or")) };
        match wants.most.map(|most| self.with("files.upto", &[&self.bytes(most)])) {
            Some(most) if kinds.is_empty() => { let mut letters = most.chars(); letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect()) }
            Some(most) => format!("{kinds}, {most}"),
            None => kinds,
        }
    }

    /// Why a file is not taken.
    pub fn unwanted(&self, why: Unwanted, wants: &Wants, file: &Taken) -> String {
        match why {
            Unwanted::Folder => self.t("files.folder").into(),
            Unwanted::Kind => self.with("files.kind", &[&self.wants(&Wants { most: None, ..wants.clone() })]),
            Unwanted::Size => self.with("files.size", &[&self.bytes(file.size), &self.bytes(wants.most.unwrap_or(0.0))]),
        }
    }

    /// Why a value or a change was refused. A sentence of a server stays as it is.
    pub fn refused(&self, field: Option<&Field>, why: &str) -> Str {
        let says = match why {
            "required" => "refused.required",
            "number" => "refused.number",
            "bytes" => "refused.bytes",
            "length" => "refused.length",
            "time" => "refused.time",
            "gone" => "refused.gone",
            "fixed" => "refused.fixed",
            "range" => {
                let ends = field.and_then(|field| field.range.map(|(from, to)| (self.said(field, from, false), self.said(field, to, true))));
                return ends.map_or_else(|| why.into(), |(from, to)| self.with("refused.range", &[&from, &to]).into());
            }
            _ => return why.into(),
        };
        self.t(says).into()
    }

    /// `2 TB`, `1 min 30 s`: numbers with their units, added up. A number alone
    /// is in the first unit.
    fn read_units(&self, text: &str, units: &[(&str, f64)]) -> Option<f64> {
        let mut sum = 0.0;
        let mut rest = text.trim();
        while !rest.is_empty() {
            let unit_at = rest.find(char::is_alphabetic).unwrap_or(rest.len());
            let number = self.read_number(&rest[..unit_at])?;
            let after = &rest[unit_at..];
            let end = after.find(|c: char| !c.is_alphabetic()).unwrap_or(after.len());
            let name = after[..end].to_lowercase();
            let size = if name.is_empty() { units[0].1 } else { units.iter().find(|(own, _)| *own == name)?.1 };
            sum += number * size;
            rest = after[end..].trim_start();
        }
        Some(sum)
    }

    /// The days a calendar shows for a month (counted from the year 0): six weeks
    /// from a Monday, each as days since 1970, and whether it is in the month.
    pub fn weeks(&self, month: i64) -> Vec<(i64, bool)> {
        let first = days_of(month.div_euclid(12), month.rem_euclid(12) + 1, 1);
        // The first of January 1970 was a Thursday.
        let from = first - (first + 3).rem_euclid(7);
        (from..from + 42).map(|day| (day, { let (year, own, _) = civil(day); year * 12 + own - 1 == month })).collect()
    }

    /// The day of the month, and the whole date as it is typed.
    pub fn date(&self, day: i64) -> (i64, String) {
        let (year, month, date) = civil(day);
        (date, format!("{year:04}-{month:02}-{date:02}"))
    }

    /// Days since 1970 in the time of the person.
    pub fn day_of(&self, ms: i64) -> i64 {
        (ms + i64::from((self.clock)(ms)) * 60_000).div_euclid(86_400_000)
    }

    /// The moment the day begins for the person.
    pub fn midnight(&self, day: i64) -> i64 {
        self.moment(day, 0)
    }

    /// The minute of the day on the clock of the person.
    pub fn minute_of(&self, ms: i64) -> i64 {
        (ms + i64::from((self.clock)(ms)) * 60_000).rem_euclid(86_400_000) / 60_000
    }

    /// The moment the clock of the person shows this minute of the day.
    pub fn moment(&self, day: i64, minute: i64) -> i64 {
        let local = day * 86_400_000 + minute * 60_000;
        let guess = local - i64::from((self.clock)(local)) * 60_000;
        // On the day the clocks change the first guess can be an hour off.
        local - i64::from((self.clock)(guess)) * 60_000
    }

    /// 0 is Monday.
    pub fn weekday(&self, day: i64) -> usize {
        // The first of January 1970 was a Thursday.
        (day + 3).rem_euclid(7) as usize
    }

    /// `czw`.
    pub fn weekday_name(&self, day: i64) -> &'static str {
        self.t("weekdays").split('|').nth(self.weekday(day)).unwrap_or("")
    }

    /// The week of the year as it is counted in Europe: the one with the first
    /// Thursday is the first.
    pub fn week_of(&self, day: i64) -> i64 {
        let thursday = day - self.weekday(day) as i64 + 3;
        let (year, _, _) = civil(thursday);
        (thursday - days_of(year, 1, 1)) / 7 + 1
    }

    /// `czwartek, 24 grudnia`.
    pub fn long_day(&self, day: i64) -> String {
        let name = self.t("weekdays.long").split('|').nth(self.weekday(day)).unwrap_or("");
        format!("{name}, {}", self.day_and_month(day))
    }

    /// `24 grudnia`.
    pub fn day_and_month(&self, day: i64) -> String {
        let (_, month, date) = civil(day);
        self.t("long.day").replace("{d}", &date.to_string()).replace("{m}", self.month_of(month))
    }

    fn month_of(&self, month: i64) -> &'static str {
        self.t("months.of").split('|').nth(month as usize - 1).unwrap_or("")
    }

    /// `21–27 grudnia 2026`, or `28 gru – 3 sty 2027`.
    pub fn days(&self, first: i64, last: i64) -> String {
        let ((_, month, a), (year, until, b)) = (civil(first), civil(last));
        if month == until {
            self.t("days").replace("{a}", &a.to_string()).replace("{b}", &b.to_string()).replace("{m}", self.month_of(month)).replace("{y}", &year.to_string())
        } else {
            format!("{} {year}", self.days_short(first, last))
        }
    }

    /// The same without the year.
    pub fn days_short(&self, first: i64, last: i64) -> String {
        let ((_, month, a), (_, until, b)) = (civil(first), civil(last));
        if month == until {
            self.t("days.short").replace("{a}", &a.to_string()).replace("{b}", &b.to_string()).replace("{m}", self.month_of(month))
        } else {
            format!("{} – {}", self.short_day(first), self.short_day(last))
        }
    }

    pub fn year_of(&self, day: i64) -> i64 {
        civil(day).0
    }

    /// `24 gru`.
    pub fn short_day(&self, day: i64) -> String {
        let (_, month, date) = civil(day);
        self.t("short.day").replace("{d}", &date.to_string()).replace("{m}", self.months_short(month))
    }

    /// `24.12`, for a narrow column.
    pub fn date_in_digits(&self, day: i64) -> String {
        let (_, month, date) = civil(day);
        format!("{date:02}.{month:02}")
    }

    /// `gru`, and in January the year: a row of months says once which one it is.
    pub fn short_month(&self, month: i64) -> String {
        match month.rem_euclid(12) {
            0 => month.div_euclid(12).to_string(),
            own => self.months_short(own + 1).to_owned(),
        }
    }

    fn months_short(&self, month: i64) -> &'static str {
        self.t("months.short").split('|').nth(month as usize - 1).unwrap_or("")
    }

    /// The first day of a month counted from the year 0.
    pub fn first_of(&self, month: i64) -> i64 {
        days_of(month.div_euclid(12), month.rem_euclid(12) + 1, 1)
    }

    pub fn present(&self) -> Option<i64> {
        self.now.as_ref().map(|now| now())
    }
}

const BYTES: [(&str, f64); 6] = [("b", 1.0), ("kb", 1e3), ("mb", 1e6), ("gb", 1e9), ("tb", 1e12), ("pb", 1e15)];
const LENGTHS: [(&str, f64); 5] = [("s", 1e3), ("ms", 1.0), ("min", 60e3), ("h", 3.6e6), ("d", 86.4e6)];

/// Days since 1970 to a date and back (Howard Hinnant's algorithms).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, doy - (153 * mp + 2) / 5 + 1)
}

fn days_of(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The letter without its accent, and how far after the plain letter it stands.
fn letter(c: char) -> (char, u8) {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'å' => ('a', 1),
        'ä' => ('a', 2),
        'ą' => ('a', 3),
        'ç' | 'č' => ('c', 1),
        'ć' => ('c', 2),
        'è' | 'é' | 'ê' | 'ë' => ('e', 1),
        'ę' => ('e', 2),
        'ì' | 'í' | 'î' | 'ï' => ('i', 1),
        'ł' => ('l', 1),
        'ñ' | 'ń' => ('n', 1),
        'ò' | 'ô' | 'õ' | 'ö' => ('o', 1),
        'ó' => ('o', 2),
        'ś' | 'š' => ('s', 1),
        'ù' | 'ú' | 'û' | 'ü' => ('u', 1),
        'ý' | 'ÿ' => ('y', 1),
        'ź' | 'ž' => ('z', 1),
        'ż' => ('z', 2),
        other => (other, 0),
    }
}

/// Lower case without accents: `Łódź` is found by `lodz`.
pub fn plain(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).map(|c| letter(c).0).collect()
}

/// Bytes whose order is the order of the alphabet: ł after l, and numbers by
/// their size, so `badanie 9` comes before `badanie 10`.
pub fn sort_key(text: &str) -> Vec<u8> {
    let mut key = Vec::with_capacity(text.len() * 2);
    let mut chars = text.chars().flat_map(char::to_lowercase).peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut digits = String::from(c);
            while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                digits.push(digit);
            }
            let digits = digits.trim_start_matches('0');
            key.extend([b'0', digits.len().min(255) as u8]);
            key.extend(digits.bytes());
        } else {
            let (base, after) = letter(c);
            let mut buffer = [0; 4];
            key.extend(base.encode_utf8(&mut buffer).bytes());
            key.push(after);
        }
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_nouns_follow_the_language() {
        let pl = Locale::new("pl");
        assert_eq!(pl.number(12418.5, 1), "12\u{a0}418,5");
        assert_eq!(pl.number(1284.0, 0), "1284");
        assert_eq!(pl.number(-0.04, 1), "0,0");
        assert_eq!(Locale::new("en").number(1284.0, 0), "1,284");
        assert_eq!(pl.count("rows", 1), "1\u{a0}wiersz");
        assert_eq!(pl.count("rows", 3), "3\u{a0}wiersze");
        assert_eq!(pl.count("rows", 12), "12\u{a0}wierszy");
        assert_eq!(pl.count("rows", 22), "22\u{a0}wiersze");
        assert_eq!(pl.about(2_130_000.0), "2,13\u{a0}mln");
        assert_eq!(pl.length(62_400.0), "1\u{a0}min 2\u{a0}s");
    }

    #[test]
    fn an_hour_is_as_close_as_the_step_needs() {
        let pl = Locale::new("pl");
        let at = 1_798_117_088_250.0;
        let clock = pl.hour(at, 60e3);
        assert_eq!((clock.len(), &clock[2..3]), (5, ":"));
        assert_eq!(pl.hour(at, 5e3), format!("{clock}:08"));
        assert_eq!(pl.hour(at, 50.0), format!("{clock}:08,250"));
        assert_eq!(pl.hour(at - 0.4, 50.0), format!("{clock}:08,250"), "no more than a thousandth");
    }

    #[test]
    fn a_long_number_in_a_field_is_split_and_read_back() {
        let field = |decimals| Field::new("n", "Liczba", FieldKind::Number { decimals, unit: "".into() });
        for language in ["pl", "en", "de", "fr", "es"] {
            let own = Locale::new(language);
            for (number, decimals) in [(40_000.0, 0), (1_234_567.5, 1), (-250_000.0, 0), (600.0, 0), (-1234.0, 0)] {
                let says = own.typed(&field(decimals), &Value::Number(number));
                assert_eq!(own.read(&field(decimals), &says), Ok(Value::Number(number)), "{language}: {says}");
            }
        }
        let pl = Locale::new("pl");
        assert_eq!(pl.typed(&field(0), &Value::Number(40_000.0)), "40\u{a0}000");
        assert_eq!(pl.typed(&field(1), &Value::Number(-123_456.5)), "-123\u{a0}456,5");
        assert_eq!(pl.cell(&field(0), &Value::Number(40_000.0)), "40000");
    }

    #[test]
    fn a_time_survives_being_typed() {
        let pl = Locale::new("pl").clock(|_| 60);
        let ms = pl.read_time("2026-12-24 13:58").expect("a time");
        assert_eq!(pl.time(ms, true), "2026-12-24 13:58");
        assert_eq!(pl.read_time("24.12.2026"), pl.read_time("2026-12-24"));
        assert_eq!(pl.read_time("2026-02-30"), None);
        assert_eq!(pl.read_time("2026-12-24 25:00"), None);
    }

    #[test]
    fn a_number_is_read_the_way_it_is_written() {
        let pl = Locale::new("pl");
        for (text, number) in [("12,5", 12.5), ("1 284", 1284.0), ("1.284,5", 1284.5), ("1,284.5", 1284.5), ("\u{2212}3", -3.0)] {
            assert_eq!(pl.read_number(text), Some(number), "{text}");
        }
        assert_eq!(pl.read_number("dużo"), None);
    }

    #[test]
    fn the_alphabet_is_polish_and_numbers_go_by_size() {
        let mut words = ["łódź", "lampa", "Ląd", "badanie 10", "badanie 9", "żaba", "zamek", "Lis"];
        words.sort_by_key(|word| sort_key(word));
        assert_eq!(words, ["badanie 9", "badanie 10", "lampa", "Ląd", "Lis", "łódź", "zamek", "żaba"]);
    }

    #[test]
    fn every_language_has_the_same_words() {
        let keys = |words: &'static str| {
            let mut keys: Vec<&str> = words.lines().filter_map(|line| line.split_once(" = ")).map(|(key, _)| key).collect();
            keys.sort_unstable();
            assert!(keys.windows(2).all(|two| two[0] != two[1]), "one name for two words: {:?}", keys.windows(2).find(|two| two[0] == two[1]));
            keys
        };
        for (language, words) in WORDS {
            assert_eq!(keys(words), keys(WORDS[0].1), "{language}");
        }
    }
}
