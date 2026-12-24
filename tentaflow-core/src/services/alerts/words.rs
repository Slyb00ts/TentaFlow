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
        _ => params.get(name).cloned(),
    })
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
    subject.chars().take(SUBJECT_MAX).collect()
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
