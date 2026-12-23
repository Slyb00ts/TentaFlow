// ============ File: governance/mod.rs - Scope catalogue, register and model evidence operations to the active membership. ============

mod access;
pub(crate) mod attachments;
pub(crate) mod catalog;
pub(crate) mod discovery;
pub(crate) mod excerpts;
mod exports;
pub(crate) mod jobs;
pub(crate) mod material;
pub(crate) mod passages;
pub(crate) mod places;
pub(crate) mod policy;
mod records;
pub(crate) mod replication;
pub(crate) mod training;

use std::collections::HashSet;

use chrono::{SecondsFormat, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Serialize;
use serde_json::Value;
use tentaflow_protocol::compliance::{
    DataAction, DataDifference, DataFilter, DataResult, DataRevision, MemberLabel, RegisterKind,
};
use tentaflow_protocol::{ProtocolError, ProtocolErrorCode};

use crate::db::DbPool;
use crate::services::org::repo::{member_permissions, membership_changed};
use crate::services::rbac::OrgContext;

pub(crate) const REGISTER_PERMISSIONS: &[&str] = &[
    "compliance.catalog.read",
    "compliance.catalog.review",
    "compliance.links.read",
    "compliance.activities.read",
    "compliance.activities.write",
    "compliance.activities.export",
    "compliance.breaches.read",
    "compliance.breaches.write",
    "compliance.breaches.export",
    "compliance.jobs.read",
    "compliance.jobs.write",
    "compliance.jobs.correct",
    "compliance.jobs.export",
];

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("not authorized")]
    Denied,
    #[error("privacy review required ({0})")]
    Review(&'static str),
    #[error("resource not found")]
    Missing,
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("the resource changed on the server")]
    Conflict,
    #[error("changes must be made on the owning node")]
    WrongNode,
    #[error("required evidence is unavailable")]
    Unavailable,
    #[error("database operation failed")]
    Db(#[from] rusqlite::Error),
    #[error("invalid stored record")]
    Json(#[from] serde_json::Error),
    #[error("compliance storage failed")]
    Storage(#[from] anyhow::Error),
    #[error("file operation failed")]
    Io(#[from] std::io::Error),
    #[error("export encoding failed")]
    Csv(#[from] csv::Error),
}

impl From<Error> for ProtocolError {
    fn from(error: Error) -> Self {
        let code = match error {
            Error::Denied | Error::Review(_) => ProtocolErrorCode::PolicyDenied,
            Error::Missing => ProtocolErrorCode::NotFound,
            Error::Invalid(_) => ProtocolErrorCode::BadRequest,
            Error::Conflict | Error::WrongNode => ProtocolErrorCode::Conflict,
            Error::Unavailable => ProtocolErrorCode::NotAvailable,
            _ => ProtocolErrorCode::Internal,
        };
        ProtocolError::new(code, error.to_string())
    }
}

pub(crate) type Result<T> = std::result::Result<T, Error>;

struct Actor<'a> {
    org: &'a str,
    id: &'a str,
    name: String,
    node: &'a str,
    permissions: HashSet<String>,
}

impl<'a> Actor<'a> {
    fn load(conn: &Connection, org: &'a OrgContext, node: &'a str) -> Result<Self> {
        // Re-read inside the same snapshot as the operation, including each export page.
        let (name, role, own): (String, String, Option<String>) = conn
            .query_row(
                "SELECT COALESCE(NULLIF(u.display_name,''),u.username),r.permissions_json,
                    m.compliance_permissions_json
             FROM org_memberships m JOIN roles r ON r.role_id=m.role_id
             JOIN organizations o ON o.org_id=m.org_id
             JOIN user_accounts u ON u.id=m.user_id
             WHERE m.org_id=?1 AND m.user_id=?2 AND m.role_id=?3
             AND o.status='active' AND u.is_active=1",
                params![org.org_id, org.user_id, org.role_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::Denied)?;
        let mut current: HashSet<String> = member_permissions(&role, own.as_deref())
            .map_err(anyhow::Error::from)?
            .into_iter()
            .collect();
        current.retain(|p| org.has(p));
        Ok(Self {
            org: &org.org_id,
            id: &org.user_id,
            name,
            node,
            permissions: current,
        })
    }

    fn has(&self, permission: &str) -> bool {
        self.permissions.contains(permission)
    }

    fn require(&self, permission: &str) -> Result<()> {
        self.has(permission).then_some(()).ok_or(Error::Denied)
    }

    fn register(&self, kind: RegisterKind, operation: &str) -> Result<()> {
        let section = match kind {
            RegisterKind::Activity => "activities",
            RegisterKind::Breach => "breaches",
        };
        self.require(&format!("compliance.{section}.{operation}"))
    }
}

pub(crate) fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

pub(crate) fn id() -> String {
    uuid::Uuid::now_v7().to_string()
}

fn validate(value: &str, max: usize, field: &'static str) -> Result<()> {
    if value.len() > max || value.contains('\0') {
        return Err(Error::Invalid(field));
    }
    Ok(())
}

fn required(value: &str, max: usize, field: &'static str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(Error::Invalid(field));
    }
    validate(value, max, field)
}

fn page(filter: &DataFilter) -> Result<(u32, u32)> {
    validate(&filter.query, 512, "search")?;
    for text in [
        &filter.actor_id,
        &filter.asset_id,
        &filter.version_id,
        &filter.model_id,
        &filter.model_version,
        &filter.personal,
        &filter.status,
        &filter.kind,
    ] {
        validate(text, 1024, "filter")?;
    }
    Ok((
        if filter.limit == 0 {
            40
        } else {
            filter.limit.min(100)
        },
        filter.offset,
    ))
}

fn read_member(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemberLabel> {
    Ok(MemberLabel {
        id: row.get(0)?,
        name: row.get(1)?,
        active: row.get(2)?,
    })
}

fn members(conn: &Connection, actor: &Actor, query: &str) -> Result<DataResult> {
    if ![RegisterKind::Activity, RegisterKind::Breach]
        .into_iter()
        .any(|k| actor.register(k, "read").is_ok() && actor.register(k, "write").is_ok())
    {
        return Err(Error::Denied);
    }
    validate(query, 512, "search")?;
    let mut stmt = conn.prepare(
        "SELECT u.id,COALESCE(NULLIF(u.display_name,''),u.username),u.is_active
         FROM user_accounts u JOIN org_memberships m ON m.user_id=u.id
         WHERE m.org_id=?1 AND u.is_active=1 AND
         (instr(lower(u.username),lower(?2)) OR instr(lower(u.display_name),lower(?2)) OR u.id=?2)
         ORDER BY 2,1 LIMIT 100",
    )?;
    let rows = stmt
        .query_map(params![actor.org, query], read_member)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(DataResult::Members { rows })
}

/// Names for account ids the answer already carries. Only members of the
/// reader's organization are named, so an id from elsewhere stays an id.
fn people(
    conn: &Connection,
    actor: &Actor,
    ids: std::collections::BTreeSet<String>,
) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT u.id,COALESCE(NULLIF(u.display_name,''),u.username)
         FROM user_accounts u JOIN org_memberships m ON m.user_id=u.id
         WHERE m.org_id=?1 AND u.id IN (SELECT value FROM json_each(?2)) ORDER BY u.id",
    )?;
    let names = stmt
        .query_map(params![actor.org, json(&ids)?], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

/// Titles of the processing activities an answer refers to, for a reader who may
/// open them. Anyone else learns only that a reference exists.
fn activities(
    conn: &Connection,
    actor: &Actor,
    ids: std::collections::BTreeSet<String>,
) -> Result<Vec<(String, String)>> {
    if actor.register(RegisterKind::Activity, "read").is_err() {
        return Ok(vec![]);
    }
    let mut stmt = conn.prepare(
        "SELECT entry_id,title FROM compliance_register WHERE org_id=?1 AND kind='activity'
         AND entry_id IN (SELECT value FROM json_each(?2)) ORDER BY entry_id",
    )?;
    let titles = stmt
        .query_map(params![actor.org, json(&ids)?], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(titles)
}

fn values(document: &str) -> Result<std::collections::BTreeMap<String, String>> {
    let Value::Object(mut object) = serde_json::from_str(document)? else {
        return Err(Error::Invalid("history"));
    };
    if let Some(Value::Object(details)) = object.remove("details") {
        object.extend(details);
    }
    let mut fields = std::collections::BTreeMap::new();
    for (key, value) in object {
        if matches!(key.as_str(), "revision" | "kind" | "entry_id") {
            continue;
        }
        fields.insert(
            key,
            match value {
                Value::Null => String::new(),
                Value::String(s) => s,
                Value::Array(values) => values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" | "),
                value => value.to_string(),
            },
        );
    }
    Ok(fields)
}

fn revision(row: &rusqlite::Row<'_>, links: bool) -> Result<DataRevision> {
    let old: Option<String> = row.get(5)?;
    let mut before = values(old.as_deref().unwrap_or("{}"))?;
    let mut after = values(&row.get::<_, String>(6)?)?;
    let keys = before
        .keys()
        .chain(after.keys())
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let mut fields = vec![];
    for key in keys {
        if key == "asset_ids" && !links {
            continue;
        }
        let a = before.remove(&key).unwrap_or_default();
        let b = after.remove(&key).unwrap_or_default();
        if a != b {
            fields.push(DataDifference {
                field: key,
                before: a,
                after: b,
            });
        }
    }
    Ok(DataRevision {
        revision: row.get(0)?,
        actor_id: row.get(1)?,
        actor_name: row.get(2)?,
        changed_at: row.get(3)?,
        reason: row.get(4)?,
        fields,
    })
}

pub(crate) fn digest(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(data))
}

fn json(value: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

pub(crate) fn commit<T>(
    db: &DbPool,
    work: impl FnOnce(&Transaction<'_>) -> Result<T>,
) -> Result<T> {
    let mut conn = db.write().map_err(|_| Error::Unavailable)?;
    let initial: i64 = conn.pragma_query_value(None, "synchronous", |row| row.get(0))?;
    if initial < 2 {
        conn.pragma_update(None, "synchronous", "FULL")?;
    }
    let outcome = (|| {
        let tx = conn.transaction()?;
        let data = work(&tx)?;
        tx.commit()?;
        Ok(data)
    })();
    if initial < 2 {
        conn.pragma_update(None, "synchronous", initial)?;
    }
    outcome
}

pub(crate) fn execute(
    db: &DbPool,
    scope: &OrgContext,
    node: &str,
    action: DataAction,
) -> Result<DataResult> {
    use DataAction::*;
    match action {
        SaveRecord { entry, reason } => commit(db, |tx| {
            records::save(tx, &Actor::load(tx, scope, node)?, entry, reason)
        }),
        ReviewAsset {
            asset_id,
            version_id,
            assessment_id,
            shown,
            personal,
            reason,
        } => commit(db, |tx| {
            catalog::review(
                tx,
                &Actor::load(tx, scope, node)?,
                &asset_id,
                &version_id,
                &assessment_id,
                &shown,
                personal,
                &reason,
            )
        }),
        UpdateTask {
            task_id,
            revision,
            shown,
            privacy,
            reason,
        } => commit(db, |tx| {
            jobs::edit(
                tx,
                &Actor::load(tx, scope, node)?,
                &task_id,
                revision,
                &shown,
                privacy,
                &reason,
            )
        }),
        SetPolicy {
            revision,
            enforcement,
            models,
            releases,
            purposes,
        } => commit(db, |tx| {
            policy::set(
                tx,
                &Actor::load(tx, scope, node)?,
                revision,
                &enforcement,
                models,
                releases,
                purposes,
            )
        }),
        SetMemberAccess {
            user_id,
            previous,
            permissions,
        } => {
            let access = commit(db, |tx| {
                access::set(
                    tx,
                    &Actor::load(tx, scope, node)?,
                    &user_id,
                    &previous,
                    permissions.as_deref(),
                )
            })?;
            membership_changed(&scope.org_id, &user_id);
            Ok(access)
        }
        Export { kind, filter } => exports::start(db, scope, node, &kind, filter),
        Download { ticket } => exports::download(db, scope, node, &ticket),
        other => {
            let conn = db.read().map_err(|_| Error::Unavailable)?;
            let tx = conn.unchecked_transaction()?;
            let actor = Actor::load(&tx, scope, node)?;
            let result = match other {
                RunLabels { run_ids } => jobs::labels(&tx, &actor, &run_ids),
                SourceAssets {
                    kind,
                    namespace_id,
                    native_ids,
                } => catalog::sources(&tx, &actor, &kind, &namespace_id, &native_ids),
                TaskChoices { field, query } => jobs::choices(&tx, &actor, &field, &query),
                ListMembers { query } => members(&tx, &actor, &query),
                ListAssets(filter) => catalog::list(&tx, &actor, &filter),
                GetAsset {
                    asset_id,
                    version_id,
                    offset,
                } => catalog::detail(&tx, &actor, &asset_id, &version_id, offset),
                ListRecords { kind, filter } => records::list(&tx, &actor, kind, &filter),
                GetRecord {
                    kind,
                    entry_id,
                    offset,
                } => records::detail(&tx, &actor, kind, &entry_id, offset),
                ListTasks(filter) => jobs::list(&tx, &actor, &filter),
                GetTask { task_id, offset } => jobs::detail(&tx, &actor, &task_id, offset),
                Policy | InstallDetector => policy::get(&tx, &actor),
                MemberAccess { user_id } => access::get(&tx, &actor, &user_id),
                _ => Err(Error::Invalid("action")),
            }?;
            tx.commit()?;
            Ok(result)
        }
    }
}

#[cfg(test)]
mod tests;
