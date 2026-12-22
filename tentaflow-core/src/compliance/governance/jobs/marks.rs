// ============ File: marks.rs - Raise the mark of tasks whose data was found personal only after a call had begun. ============

use super::super::{catalog::UNRULED, Result};
use crate::db::repository::set_setting_tx;
use rusqlite::{params, Connection, OptionalExtension, Params, Transaction};
use std::sync::LazyLock;
use tentaflow_protocol::compliance::TaskRow;

/// Every input `i` of a call beside each assessment `d` that found personal data in exactly the
/// version the call was given. The call knew the assessment `h` it pinned, and the two are weighed
/// as the catalogue weighs them (`catalog::STANDING`): a person outweighs every detector whenever
/// they decided, a finding outweighs an exclusion that did not rule its category out, and among
/// equals the later one counts. Only these two rows decide, so every node reaches the same mark in
/// whatever order the changes arrive. An exclusion made afterwards leaves the mark as it is: that
/// is for a person to correct.
static FOUND: LazyLock<String> = LazyLock::new(|| {
    format!(
        "ml_job_inputs i
    JOIN data_assessments d ON d.org_id=i.org_id AND d.asset_id=i.asset_id AND d.version_id=i.version_id
    LEFT JOIN data_assessments h ON h.org_id=i.org_id AND h.assessment_id=i.assessment_id
    WHERE i.org_id=?1 AND d.status IN ('detected','confirmed') AND (h.assessment_id IS NULL
      OR CASE WHEN d.status='detected' AND h.status='excluded' THEN {UNRULED}
              WHEN d.status='detected' OR h.status IN ('confirmed','excluded')
                THEN (d.created_at,d.assessment_id)>=(h.created_at,h.assessment_id)
              ELSE 1 END)"
    )
});

/// Set once the tasks stored before marks followed later assessments were compared with them.
const COMPARED: &str = "compliance_task_marks_compared";

/// Marks the tasks whose inputs `which` selects. A mark is only ever raised, and one that a
/// person decided stays as it is. What each call knew remains with its attempt and its inputs.
fn raise(tx: &Transaction, which: &str, args: impl Params) -> Result<usize> {
    Ok(tx.execute(
        &format!(
            "UPDATE ml_jobs SET personal='yes',personal_source='metadata'
             WHERE org_id=?1 AND personal<>'yes' AND personal_source<>'manual'
               AND task_id IN (SELECT i.task_id FROM {} AND {which})",
            *FOUND
        ),
        args,
    )?)
}

/// After the inputs of an attempt were stored: their data may have been assessed since the call
/// chose them, and on another node the assessment may have arrived first.
pub(super) fn follow_attempt(tx: &Transaction, org: &str, task: &str, attempt: &str) -> Result<()> {
    raise(
        tx,
        "i.task_id=?2 AND i.attempt_id=?3",
        params![org, task, attempt],
    )?;
    Ok(())
}

/// After an assessment of a version was stored.
pub(in crate::compliance::governance) fn follow_version(
    tx: &Transaction,
    org: &str,
    asset: &str,
    version: &str,
) -> Result<()> {
    raise(
        tx,
        "i.asset_id=?2 AND i.version_id=?3",
        params![org, asset, version],
    )?;
    Ok(())
}

/// Brings the tasks stored earlier in line, once on each node. Nothing is sent to the others:
/// they hold the same evidence and come to the same marks.
pub(super) fn compare_stored(tx: &Transaction) -> Result<()> {
    let compared = tx
        .query_row(
            "SELECT 1 FROM settings WHERE key=?1",
            [COMPARED],
            |_| Ok(()),
        )
        .optional()?;
    if compared.is_some() {
        return Ok(());
    }
    let organizations = tx
        .prepare("SELECT org_id FROM organizations")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    let mut raised = 0;
    for org in organizations {
        raised += raise(tx, "1", params![org])?;
    }
    set_setting_tx(tx, COMPARED, "1")?;
    if raised > 0 {
        tracing::info!(
            raised,
            "stored tasks marked by later assessments of their data"
        );
    }
    Ok(())
}

/// For a mark that none of the calls of a task accounts for: the mark they left, and when the
/// first assessment that raised it was made.
pub(in crate::compliance::governance) fn raised(
    conn: &Connection,
    org: &str,
    row: &TaskRow,
) -> Result<Option<(String, String)>> {
    if row.privacy.personal != "yes" || row.personal_source != "metadata" {
        return Ok(None);
    }
    let (left, at): (String, Option<String>) = conn.query_row(
        &format!(
            "SELECT CASE WHEN max(a.personal='yes') THEN 'yes'
                         WHEN max(a.personal='unknown') THEN 'unknown' ELSE 'no' END,
                    (SELECT min(d.created_at) FROM {} AND i.task_id=?2)
             FROM ml_job_attempts a WHERE a.org_id=?1 AND a.task_id=?2",
            *FOUND
        ),
        params![org, row.task_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(at.filter(|_| left != "yes").map(|at| (left, at)))
}
