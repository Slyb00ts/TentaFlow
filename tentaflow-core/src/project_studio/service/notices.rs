// ============ File: project_studio/service/notices.rs - who is told what about a service report ============
//
// `link_json` carries the facts and the dashboard builds the sentence from
// them, in the language of the reader.

use anyhow::Result;
use serde_json::json;
use tentaflow_protocol::project_studio::service::ServiceStep;

use super::store::{self, Report};
use super::Side;
use crate::db::DbPool;
use crate::project_studio::models::ProjectRecord;
use crate::project_studio::{notifications, repository};

/// Somebody with a side in the service reports of a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub user_id: String,
    pub side: Side,
    pub project_admin: bool,
}

/// Whoever repairs the report, or the whole side while nobody does.
fn hears_as_contractor(person: &Person, people: &[Person], report: &Report) -> bool {
    let repairer = people
        .iter()
        .find(|person| person.side.contractor && person.user_id == report.repairer_id);
    person.side.contractor && repairer.map_or(true, |repairer| repairer == person)
}

fn label(report: &Report) -> String {
    format!("nr {} „{}”", report.report_no, report.title)
}

/// Tells about the warnings and overruns nobody was told about yet. A crash in
/// the middle repeats the round, and the id of a notification keeps it single.
pub(super) fn announce_marks(project: &ProjectRecord, pool: &DbPool) -> Result<()> {
    let marks = store::unannounced(pool)?;
    if marks.is_empty() {
        return Ok(());
    }
    let people = repository::service_people(&project.project_id)?;
    for mark in marks {
        let report = store::read_on(&*pool.read()?, &mark.report_id)?;
        let (kind, title) = if mark.overrun {
            ("service_overrun", "Minął termin zgłoszenia")
        } else {
            ("service_warning", "Zbliża się termin zgłoszenia")
        };
        let link = json!({
            "project_id": project.project_id,
            "report_id": report.report_id,
            "report_no": report.report_no,
            "report_title": report.title,
            "target": mark.target,
            "due_ms": mark.due_ms,
        })
        .to_string();
        for person in &people {
            let hears = hears_as_contractor(person, &people, &report)
                || (mark.overrun && person.project_admin);
            if hears {
                notifications::notify_once(
                    &format!(
                        "{kind}:{}:{}:{}",
                        project.project_id, mark.mark_id, person.user_id
                    ),
                    &project.org_id,
                    &person.user_id,
                    &project.project_id,
                    kind,
                    title,
                    &label(&report),
                    &link,
                )?;
            }
        }
        store::set_announced(pool, mark.mark_id)?;
    }
    Ok(())
}

/// Tells the other side what has just happened. The change itself is saved, so
/// a notice that cannot be written is only logged.
pub fn announce_step(
    project: &ProjectRecord,
    report: &Report,
    step: ServiceStep,
    side: Side,
    actor_id: &str,
    now_ms: i64,
) {
    use ServiceStep as S;
    let by_customer = match step {
        S::Category | S::Accept | S::Reject | S::Withdraw => true,
        S::Answer | S::Comment => side.customer,
        // Who repairs is the contractor's own matter.
        S::TakeOver => return,
        _ => false,
    };
    let title = "Zmiana w zgłoszeniu";
    tell(
        project,
        report,
        "service_step",
        title,
        store::word(step),
        by_customer,
        actor_id,
        now_ms,
    );
}

pub fn announce_new(
    project: &ProjectRecord,
    report: &Report,
    side: Side,
    actor_id: &str,
    now_ms: i64,
) {
    let title = "Nowe zgłoszenie";
    let step = "created".to_string();
    tell(
        project,
        report,
        "service_new",
        title,
        step,
        side.customer,
        actor_id,
        now_ms,
    );
}

#[allow(clippy::too_many_arguments)]
fn tell(
    project: &ProjectRecord,
    report: &Report,
    kind: &str,
    title: &str,
    step: String,
    by_customer: bool,
    actor_id: &str,
    now_ms: i64,
) {
    let people = match repository::service_people(&project.project_id) {
        Ok(people) => people,
        Err(error) => {
            let project_id = &project.project_id;
            tracing::warn!(
                project_id,
                "service notices found nobody to tell: {error:#}"
            );
            return;
        }
    };
    let link = json!({
        "project_id": project.project_id,
        "report_id": report.report_id,
        "report_no": report.report_no,
        "report_title": report.title,
        "step": step,
        "at_ms": now_ms,
    })
    .to_string();
    for person in people.iter().filter(|person| person.user_id != actor_id) {
        let hears = if by_customer {
            hears_as_contractor(person, &people, report)
        } else {
            person.side.customer
        };
        if hears {
            notifications::notify(
                &project.org_id,
                &person.user_id,
                &project.project_id,
                kind,
                title,
                &label(report),
                &link,
            );
        }
    }
}
