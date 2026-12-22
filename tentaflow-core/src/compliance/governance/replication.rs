// ============ File: replication.rs - Replicate typed, atomic revisions and defer dependent rows received out of order. ============

use super::{catalog, id, jobs, json, policy, records, Error, Result};
use crate::db::repository::record_core_capture_for_org_tx;
use crate::sync::{
    core_registry::CoreSyncResourceKind, ledger::FieldValue, runtime::SqlWriteAction,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tentaflow_protocol::compliance::AssetAssessment;

#[derive(Serialize, Deserialize)]
pub(super) enum Change {
    Asset(catalog::Snapshot),
    RemoveAsset {
        asset: String,
        version: String,
        at: String,
    },
    Assessment {
        asset: String,
        assessment: AssetAssessment,
    },
    Record(records::Change),
    Job(jobs::Change),
    Privacy(jobs::PrivacyChange),
    Policy(policy::Change),
}

fn apply(tx: &Transaction, org: &str, change: &Change) -> Result<()> {
    match change {
        Change::Asset(s) => catalog::apply_asset(tx, org, s),
        Change::RemoveAsset { asset, version, at } => {
            catalog::apply_removal(tx, org, asset, version, at)
        }
        Change::Assessment { asset, assessment } => {
            catalog::apply_assessment(tx, org, asset, assessment)
        }
        Change::Record(c) => records::apply(tx, org, c),
        Change::Job(c) => jobs::apply(tx, org, c),
        Change::Privacy(c) => jobs::apply_privacy(tx, org, c),
        Change::Policy(c) => policy::apply(tx, org, c),
    }
}

fn capture(
    tx: &Transaction,
    org: &str,
    key: String,
    body: String,
    actor: Option<&str>,
) -> Result<()> {
    let fields = BTreeMap::from([("body".into(), FieldValue::String(body))]);
    record_core_capture_for_org_tx(
        tx,
        CoreSyncResourceKind::ComplianceChange,
        org,
        key,
        SqlWriteAction::Insert,
        fields,
        actor.map(str::to_owned),
    )?;
    Ok(())
}

pub(super) fn write(
    tx: &Transaction,
    org: &str,
    actor: Option<&str>,
    change: Change,
) -> Result<()> {
    apply(tx, org, &change)?;
    let key = id();
    let body = json(&change)?;
    tx.execute(
        "INSERT INTO compliance_changes(change_id,org_id,body,applied) VALUES (?1,?2,?3,1)",
        params![key, org, body],
    )?;
    capture(tx, org, key, body, actor)
}

pub(crate) fn baseline(tx: &Transaction) -> Result<usize> {
    let mut stmt = tx.prepare(
        "SELECT change_id,org_id,body FROM compliance_changes
        WHERE applied=1 ORDER BY change_id",
    )?;
    let mut rows = stmt.query([])?;
    let mut n = 0;
    while let Some(row) = rows.next()? {
        capture(
            tx,
            &row.get::<_, String>(1)?,
            row.get(0)?,
            row.get(2)?,
            None,
        )?;
        n += 1;
    }
    Ok(n)
}

pub(super) fn incomplete(conn: &Connection, org: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM compliance_changes WHERE org_id=?1 AND applied=0)",
        params![org],
        |r| r.get(0),
    )?)
}

fn dependency(error: &Error) -> bool {
    matches!(error, Error::Missing | Error::Conflict)
        || matches!(error, Error::Db(rusqlite::Error::SqliteFailure(code,_))
                    if code.extended_code==rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
}

pub(crate) fn reconcile(tx: &Transaction, org: &str) -> Result<usize> {
    let mut applied = 0;
    loop {
        let start = applied;
        let mut stmt = tx.prepare(
            "SELECT change_id,body FROM compliance_changes
            WHERE org_id=?1 AND applied=0 ORDER BY change_id",
        )?;
        let mut rows = stmt.query(params![org])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let change: Change = serde_json::from_str(&row.get::<_, String>(1)?)?;
            // A missing relationship may surface only after the parent has been written.
            tx.execute_batch("SAVEPOINT apply_governance")?;
            match apply(tx, org, &change) {
                Ok(()) => {
                    tx.execute(
                        "UPDATE compliance_changes SET applied=1 WHERE org_id=?1 AND change_id=?2",
                        params![org, key],
                    )?;
                    tx.execute_batch("RELEASE apply_governance")?;
                    applied += 1;
                }
                Err(e) => {
                    tx.execute_batch("ROLLBACK TO apply_governance; RELEASE apply_governance")?;
                    if !dependency(&e) {
                        return Err(e);
                    }
                }
            }
        }
        if applied == start {
            return Ok(applied);
        }
    }
}

pub(crate) fn receive(tx: &Transaction, org: &str, key: &str, body: &str) -> Result<usize> {
    let existing: Option<(String, String)> = tx
        .query_row(
            "SELECT org_id,body FROM compliance_changes WHERE change_id=?1",
            params![key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((owner, raw)) = existing {
        if owner != org || raw != body {
            return Err(Error::Denied);
        }
    } else {
        tx.execute(
            "INSERT INTO compliance_changes(change_id,org_id,body,applied) VALUES (?1,?2,?3,0)",
            params![key, org, body],
        )?;
    }
    reconcile(tx, org)
}
