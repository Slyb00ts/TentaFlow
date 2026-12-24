// ============ File: project_studio/service/confirmation.rs - the letter that tells the reporter their report was accepted ============
//
// Every new report has one. The history of the report says to which address the
// letter goes, or why nobody gets one. The letter waits in the queue of the node
// like those of the flows and goes to the same domains only.

use std::collections::HashMap;
use std::sync::LazyLock;

use anyhow::Result;
use tentaflow_protocol::project_studio::service::ServiceSource;

use super::store::{self, word, Entry, Report};
use super::Refusal;
use crate::db::{repository, DbPool};
use crate::project_studio::models::ProjectRecord;
use crate::project_studio::schedules::parse_timezone;
use crate::services::alerts::words::{filled, Clock};
use crate::services::mail::{self, outbox};

static WORDS: LazyLock<HashMap<String, HashMap<String, String>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("confirmation.json")).expect("checked by a test")
});

/// Whoever reports in the program is written to at the address of the account.
/// Somebody who called may have given none.
pub fn check_address(source: ServiceSource, typed: &str) -> Result<(), Refusal> {
    let typed = typed.trim();
    match source {
        ServiceSource::Program | ServiceSource::Own => Ok(()),
        ServiceSource::Phone if typed.is_empty() => Ok(()),
        _ if typed.is_empty() => Err(Refusal::invalid("service_reporter_email_missing")),
        _ if mail::is_address(typed) => Ok(()),
        _ => Err(Refusal::invalid("service_reporter_email")),
    }
}

/// The subject and the text.
fn letter(
    language: &str,
    project: &ProjectRecord,
    report: &Report,
    clock: Clock,
) -> (String, String) {
    let words = WORDS.get(language).unwrap_or(&WORDS["en"]);
    let category = report.category.map_or_else(|| "none".to_string(), word);
    let said = |key: &str| {
        filled(&words[key], |name| {
            Some(match name {
                "no" => report.report_no.to_string(),
                "title" => report.title.clone(),
                "project" => project.name.clone(),
                "category" => words[&category].clone(),
                "arrived" => clock.time(language, report.arrived_ms),
                "reaction" => clock.time(language, report.deadlines.reaction.due_ms),
                "repair" => clock.time(language, report.deadlines.repair.due_ms),
                _ => return None,
            })
        })
    };
    (said("subject"), said("text"))
}

/// What the history says: the kind of the entry and its text.
type Outcome = (&'static str, String);

fn leave(
    core_db: &DbPool,
    project: &ProjectRecord,
    timezone: &str,
    report: &Report,
    typed: &str,
    now_ms: i64,
) -> Result<Outcome> {
    let address = match report.source {
        ServiceSource::Program | ServiceSource::Own => {
            repository::get_user_email_by_id(core_db, &report.author_id)?.unwrap_or_default()
        }
        ServiceSource::Email | ServiceSource::Phone => typed.trim().to_string(),
    };
    if !mail::is_address(&address) {
        return Ok(("no_confirmation_address", String::new()));
    }
    let Some(server) = mail::server(core_db)? else {
        return Ok(("no_confirmation_server", String::new()));
    };
    if !server.may_flows_write_to(&address) {
        return Ok(("no_confirmation_domain", address));
    }
    let language = repository::get_user_preferred_language(core_db, &report.author_id)?;
    let clock = Clock::in_zone(parse_timezone(timezone)?);
    let (subject, text) = letter(language.as_deref().unwrap_or("pl"), project, report, clock);
    let letters = outbox::Letters {
        to: std::slice::from_ref(&address),
        subject: &subject,
        text: &text,
        origin: &project.name,
        file: None,
    };
    Ok(match outbox::leave(core_db, &letters, now_ms)? {
        true => ("confirmation", address),
        false => ("no_confirmation_full", String::new()),
    })
}

/// Leaves the letter and writes in the history what became of it. The report
/// itself is saved, so a letter that cannot be left does not take it back.
pub fn send(
    core_db: &DbPool,
    project: &ProjectRecord,
    pool: &DbPool,
    timezone: &str,
    report: &Report,
    typed: &str,
    now_ms: i64,
) {
    let write = || {
        let (kind, text) = leave(core_db, project, timezone, report, typed, now_ms)?;
        let entry = Entry {
            at_ms: now_ms,
            kind: kind.into(),
            text,
            ..Entry::default()
        };
        store::add_entry_on(&*pool.write()?, report, &entry)
    };
    if let Err(error) = write() {
        let project_id = &project.project_id;
        tracing::warn!(project_id, "a service report was not confirmed: {error:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_says_everything_with_the_same_names() {
        let names = |text: &str| {
            let mut names: Vec<_> = text
                .split('{')
                .skip(1)
                .map(|rest| rest.split_once('}').unwrap().0.to_string())
                .collect();
            names.sort();
            names
        };
        let polish = &WORDS["pl"];
        for language in repository::SUPPORTED_USER_LANGUAGES {
            let words = &WORDS[*language];
            assert_eq!(words.len(), polish.len(), "{language}");
            for (key, text) in words {
                assert_eq!(names(text), names(&polish[key]), "{language}: {key}");
            }
        }
    }

    #[test]
    fn somebody_who_wrote_has_an_address_and_somebody_who_called_may_have_none() {
        let refused = |source, typed: &str| check_address(source, typed).err().map(|r| r.code);
        let missing = "service_reporter_email_missing";
        assert_eq!(refused(ServiceSource::Email, " "), Some(missing));
        for source in [ServiceSource::Email, ServiceSource::Phone] {
            let wrong = refused(source, "jan");
            assert_eq!(wrong, Some("service_reporter_email"));
            assert_eq!(refused(source, " jan@szpital.pl "), None);
        }
        assert_eq!(refused(ServiceSource::Phone, ""), None);
        assert_eq!(refused(ServiceSource::Program, ""), None);
    }
}
