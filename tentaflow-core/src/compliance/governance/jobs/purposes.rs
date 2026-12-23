// ============ File: purposes.rs - Settle what a task was for from its recorded operations, in whatever order they arrive. ============

use super::super::Result;
use super::execution::{Evidence, Trace};
use rusqlite::{params, OptionalExtension, Transaction};
use tentaflow_protocol::compliance::PurposeDefault;

/// An approved rule under the policy revision it comes from.
type Rule = (i64, PurposeDefault);

/// Stands in `purpose_revision` for a gap that rules left open because they name different
/// purposes. A policy starts at revision 1.
const RULES_DIFFER: i64 = 0;

const CONVERSION: u8 = 3;

/// How much a kind of operation says about why its task ran. A kind not named here is taken for
/// the work itself: an unknown helper then shows as an open purpose, never as a wrong one.
fn weight(kind: &str) -> u8 {
    match kind {
        // Checks that Core puts around another call.
        "privacy.input" | "privacy.output" => 0,
        "detect"
        | "pseudonymize"
        | "anonymize"
        | "bus.anonymize"
        | "external_service.anonymize" => 1,
        // Finding and preparing what another call reads.
        "embeddings" | "rerank" | "ocr" | "knowledge.graph" | "document.summary"
        | "speech.activity" | "speech.speaker" => 2,
        "speech.transcription"
        | "speech.synthesis"
        | "document.parse"
        | "document.infer"
        | "vision.ocr" => CONVERSION,
        _ => 4,
    }
}

fn basis(rule: &PurposeDefault) -> (&str, Option<&str>, Option<&str>) {
    (
        rule.purpose.as_str(),
        rule.activity_id.as_deref(),
        rule.external_ref.as_deref(),
    )
}

/// The rule that held when `attempt` began. The policy table knows only what is approved now and
/// on this node, so it is read from the change that recorded the attempt.
fn approved(tx: &Transaction, org: &str, attempt: &str) -> Result<Option<Rule>> {
    // The change is numbered right after its attempt, so the walk ends within a few rows. The
    // plus keeps SQLite from trading that walk for the queue index of the whole organization.
    let rule: Option<Option<String>> = tx
        .query_row(
            "SELECT json_extract(body,'$.Job.Prepare.purpose') FROM compliance_changes
             WHERE change_id>?2 AND +org_id=?1 AND json_extract(body,'$.Job.Prepare.attempt')=?2
             ORDER BY change_id LIMIT 1",
            params![org, attempt],
            |r| r.get(0),
        )
        .optional()?;
    Ok(rule
        .flatten()
        .map(|rule| serde_json::from_str(&rule))
        .transpose()?)
}

/// Accounts for an attempt that has just been stored. Only the first attempt of each kind
/// decides, so the many calls of a long task do not read it over and over.
pub(super) fn record(
    tx: &Transaction,
    trace: &Trace,
    evidence: &Evidence,
    attempt: &str,
    at: &str,
    rule: Option<&Rule>,
) -> Result<()> {
    let repeated: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM ml_job_operations o JOIN ml_job_attempts a
           ON a.org_id=o.org_id AND a.task_id=o.task_id AND a.operation_id=o.operation_id
         WHERE o.org_id=?1 AND o.task_id=?2 AND o.kind=?3
           AND a.started_at||' '||a.attempt_id < ?4||' '||?5)",
        params![trace.org, trace.task_id, evidence.kind, at, attempt],
        |r| r.get(0),
    )?;
    if repeated {
        return Ok(());
    }
    settle(tx, &trace.org, &trace.task_id, Some((attempt, rule)))
}

/// Derives the operation and the default purpose of a task from everything recorded of it, so
/// every node ends with the same answer. `fresh` is the attempt whose change is not in the
/// ledger yet. A purpose someone has confirmed or corrected is never written over.
pub(super) fn settle(
    tx: &Transaction,
    org: &str,
    task: &str,
    fresh: Option<(&str, Option<&Rule>)>,
) -> Result<()> {
    // SQLite takes the bare `attempt_id` from the row that holds the minimum.
    let mut statement = tx.prepare(
        "SELECT o.kind,a.attempt_id,min(a.started_at||' '||a.attempt_id) AS began
         FROM ml_job_operations o JOIN ml_job_attempts a
           ON a.org_id=o.org_id AND a.task_id=o.task_id AND a.operation_id=o.operation_id
         WHERE o.org_id=?1 AND o.task_id=?2 GROUP BY o.kind ORDER BY began",
    )?;
    let kinds = statement
        .query_map(params![org, task], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    // The last of equal maxima is returned, which in reverse is the operation that came first.
    let Some((main, began)) = kinds.iter().rev().max_by_key(|(kind, _)| weight(kind)) else {
        return Ok(());
    };
    let rule_of = |attempt: &str| match fresh {
        Some((id, rule)) if id == attempt => Ok(rule.cloned()),
        _ => approved(tx, org, attempt),
    };
    let chosen = rule_of(began)?;
    let mut differ = false;
    if let Some((_, rule)) = &chosen {
        let least = weight(main).min(CONVERSION);
        for (kind, attempt) in &kinds {
            if kind != main && weight(kind) >= least {
                differ |= rule_of(attempt)?.is_some_and(|(_, other)| basis(&other) != basis(rule));
            }
        }
    }
    let (revision, (purpose, activity, external)) = match &chosen {
        Some((revision, rule)) if !differ => (Some(*revision), basis(rule)),
        Some(_) => (Some(RULES_DIFFER), ("", None, None)),
        None => (None, ("", None, None)),
    };
    tx.execute(
        "UPDATE ml_jobs SET operation=?3,
           purpose=CASE WHEN revision=0 THEN ?4 ELSE purpose END,
           activity_id=CASE WHEN revision=0 THEN ?5 ELSE activity_id END,
           external_ref=CASE WHEN revision=0 THEN ?6 ELSE external_ref END,
           purpose_revision=CASE WHEN revision=0
             OR (purpose=?4 AND activity_id IS ?5 AND external_ref IS ?6) THEN ?7 END
         WHERE org_id=?1 AND task_id=?2",
        params![org, task, main, purpose, activity, external, revision],
    )?;
    Ok(())
}
