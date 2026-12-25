// =============================================================================
// File: services/alerts/words.rs - alerts said in the language of who reads them
//
// The console shows the same sentences the letters have, so they are here and not
// among the texts of the console. An alert has a sentence for the beginning and,
// unless it is an event, one for the end.
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use super::store::Line;
use super::Kind;
use crate::db::DbPool;
use crate::services::data_watch::{measure, Remark};

type Texts = HashMap<String, serde_json::Value>;

static WORDS: LazyLock<HashMap<&str, Texts>> = LazyLock::new(|| {
    [
        ("pl", include_str!("words/pl.json")),
        ("en", include_str!("words/en.json")),
        ("de", include_str!("words/de.json")),
        ("fr", include_str!("words/fr.json")),
        ("es", include_str!("words/es.json")),
    ]
    .into_iter()
    .map(|(language, json)| {
        (
            language,
            serde_json::from_str(json).expect("checked by a test"),
        )
    })
    .collect()
});

/// More than so many things in one letter nobody reads.
const LINES: usize = 40;
const SUBJECT_MAX: usize = 150;

fn texts(language: &str) -> &'static Texts {
    WORDS.get(language).unwrap_or(&WORDS["en"])
}

fn text(language: &str, key: &str) -> &'static str {
    texts(language)
        .get(key)
        .and_then(|text| text.as_str())
        .unwrap_or_default()
}

/// `{name}` in the text becomes the value. A value is never read for names itself.
pub fn filled(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len() + 40);
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let Some((name, tail)) = after.split_once('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        out.push_str(value(name).as_deref().unwrap_or("?"));
        rest = tail;
    }
    out + rest
}

/// How the time is written, and in which zone.
#[derive(Clone, Copy)]
pub struct Clock(chrono_tz::Tz);

impl Clock {
    /// The zone of the organization, which people set in the console.
    pub fn of(db: &DbPool) -> Self {
        let org = crate::services::org::DEFAULT_ORG_ID;
        let zone = crate::project_studio::service::settings::timezone(db, org)
            .and_then(|name| crate::project_studio::schedules::parse_timezone(&name));
        Self::in_zone(zone.unwrap_or(chrono_tz::Tz::UTC))
    }

    pub fn in_zone(zone: chrono_tz::Tz) -> Self {
        Self(zone)
    }

    fn at(self, ms: i64) -> chrono::DateTime<chrono_tz::Tz> {
        chrono::DateTime::from_timestamp_millis(ms)
            .unwrap_or_default()
            .with_timezone(&self.0)
    }

    fn day(self, language: &str, ms: i64) -> String {
        let format = match language {
            "pl" | "de" => "%d.%m.%Y",
            "fr" | "es" => "%d/%m/%Y",
            _ => "%Y-%m-%d",
        };
        self.at(ms).format(format).to_string()
    }

    pub fn time(self, language: &str, ms: i64) -> String {
        format!(
            "{}, {}",
            self.day(language, ms),
            self.at(ms).format("%H:%M")
        )
    }
}

/// The sentence about an alert: that it began, or that it is over.
pub fn sentence(
    language: &str,
    kind: Kind,
    params: &BTreeMap<String, String>,
    of_the_end: bool,
    clock: Clock,
) -> String {
    let key = match kind {
        Kind::StorageQuota if !params.contains_key("name") => "storage_quota_all",
        _ => kind.as_str(),
    };
    let both = texts(language).get(key).and_then(|texts| texts.as_array());
    let text = both
        .and_then(|both| both.get(usize::from(of_the_end)).or(both.first()))
        .and_then(|text| text.as_str())
        .unwrap_or_default();
    filled(text, |name| match name {
        "date" => {
            let ms = params.get("date_ms")?.parse().ok()?;
            Some(clock.day(language, ms))
        }
        "planned" | "started" => {
            let ms = params.get(&format!("{name}_ms"))?.parse().ok()?;
            Some(clock.time(language, ms))
        }
        "what" => {
            let found: Vec<Remark> = serde_json::from_str(params.get("remarks")?).ok()?;
            Some(remarks(language, &found))
        }
        _ => params.get(name).cloned(),
    })
}

/// What was odd in the data of a flow, a sentence for each thing.
pub fn remarks(language: &str, found: &[Remark]) -> String {
    let said: Vec<_> = found.iter().map(|one| remark(language, one)).collect();
    said.join(" ")
}

fn remark(language: &str, remark: &Remark) -> String {
    let count = |n: u64| grouped(language, n);
    let kind = |kind: measure::Kind| text(language, &format!("kind_{}", kind.as_str())).to_string();
    let none = String::new;
    // The name of the sentence, then `is`, what it is compared with, and the column.
    let (key, is, other, column) = match remark {
        Remark::RowsFew { is, limit } => ("rows_few", count(*is), count(*limit), none()),
        Remark::RowsMany { is, limit } => ("rows_many", count(*is), count(*limit), none()),
        Remark::RowsOdd { is, usual } => ("rows_odd", count(*is), count(*usual), none()),
        Remark::SizeOdd { is, usual } => ("size_odd", bytes(*is), bytes(*usual), none()),
        Remark::TimeLong { is_ms, limit_ms } => {
            ("time_long", lasted(*is_ms), lasted(*limit_ms), none())
        }
        Remark::TimeOdd { is_ms, usual_ms } => {
            ("time_odd", lasted(*is_ms), lasted(*usual_ms), none())
        }
        Remark::ColumnGone { column } => ("column_gone", none(), none(), column.clone()),
        Remark::ColumnNew { column } => ("column_new", none(), none(), column.clone()),
        Remark::ColumnKind { column, was, is } => {
            ("column_kind", kind(*is), kind(*was), column.clone())
        }
        Remark::RowsEmpty { is } => ("rows_empty", count(*is), none(), none()),
        Remark::FieldsEmpty { column, is, usual } => {
            ("fields_empty", count(*is), count(*usual), column.clone())
        }
    };
    filled(text(language, &format!("remark_{key}")), |name| {
        Some(match name {
            "is" => is.clone(),
            "column" => column.clone(),
            _ => other.clone(),
        })
    })
}

/// `12400` as `12 400`, `12,400` or `12.400`.
fn grouped(language: &str, n: u64) -> String {
    let mark = match language {
        "en" => ',',
        "de" | "es" => '.',
        _ => '\u{a0}',
    };
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + 8);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(mark);
        }
        out.push(digit);
    }
    out
}

fn lasted(ms: u64) -> String {
    match ms {
        0..=119_999 => format!("{} s", ms.div_ceil(1000)),
        120_000..=7_199_999 => format!("{} min", ms / 60_000),
        _ => format!("{} h {} min", ms / 3_600_000, ms / 60_000 % 60),
    }
}

fn bytes(n: u64) -> String {
    match n {
        0..=9_999 => format!("{n} B"),
        10_000..=9_999_999 => format!("{} kB", n / 1000),
        10_000_000..=9_999_999_999 => format!("{} MB", n / 1_000_000),
        _ => size(n),
    }
}

/// The name people know this server by.
pub fn node_name() -> String {
    crate::mesh::node_info_collector::local_hostname()
}

/// The subject and the text of a letter.
pub struct Said {
    pub subject: String,
    pub text: String,
}

fn subject(language: &str, key: &str, node: &str, what: &str) -> String {
    let what = what.trim_end_matches('.');
    let subject = filled(text(language, key), |name| match name {
        "node" => Some(node.to_string()),
        _ => Some(what.to_string()),
    });
    shortened(subject)
}

/// A subject too long for a list of letters ends with a whole sentence, or with
/// a whole word when even the first sentence does not fit.
fn shortened(subject: String) -> String {
    let Some((end, _)) = subject.char_indices().nth(SUBJECT_MAX) else {
        return subject;
    };
    let head = &subject[..end];
    match (head.rfind(". "), head.rfind(' ')) {
        (Some(sentence), _) => head[..sentence].to_string(),
        (None, Some(word)) => format!("{}…", &head[..word]),
        (None, None) => head.to_string(),
    }
}

pub fn letter(language: &str, node: &str, lines: &[Line], clock: Clock) -> Said {
    let say = |line: &Line| sentence(language, line.kind, &line.params, line.of_the_end, clock);
    let one = |key: &str, value: &str| filled(text(language, key), |_| Some(value.to_string()));
    let subject = match lines {
        [line] => subject(language, "subject", node, &say(line)),
        _ => subject(language, "subject_many", node, &lines.len().to_string()),
    };
    let mut parts = vec![one("node", node)];
    for line in lines.iter().take(LINES) {
        let at = line
            .ended_at_ms
            .filter(|_| line.of_the_end)
            .unwrap_or(line.began_at_ms);
        let mut part = format!("{}\n{}", clock.time(language, at), say(line));
        if let Some(detail) = line.params.get("detail").filter(|_| !line.of_the_end) {
            part.push('\n');
            part.push_str(&one("detail", detail));
        }
        parts.push(part);
    }
    if lines.len() > LINES {
        parts.push(one("more", &(lines.len() - LINES).to_string()));
    }
    parts.push(format!("-- \n{}", text(language, "footer")));
    Said {
        subject,
        text: parts.join("\n\n") + "\n",
    }
}

pub fn trial(language: &str, node: &str) -> Said {
    Said {
        subject: subject(language, "trial_subject", node, ""),
        text: format!(
            "{}\n\n-- \n{}\n",
            text(language, "trial"),
            text(language, "footer")
        ),
    }
}

/// How much, for people.
pub fn size(bytes: u64) -> String {
    let gib = bytes as f64 / (1u64 << 30) as f64;
    if gib >= 1024.0 {
        format!("{:.1} TB", gib / 1024.0)
    } else if gib >= 10.0 {
        format!("{gib:.0} GB")
    } else {
        format!("{gib:.1} GB")
    }
}

/// The first line of what a program said, short enough for a letter.
pub fn detail(said: &str) -> String {
    let line = said.trim().lines().next().unwrap_or_default();
    line.chars().filter(|c| !c.is_control()).take(300).collect()
}

#[cfg(test)]
pub(super) fn all_texts() -> &'static HashMap<&'static str, Texts> {
    &WORDS
}
