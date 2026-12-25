// ============ File: policy.rs - Organisation-owned disclosure policy and explicit model artifact bindings. ============

use super::{json, now, records, replication, required, Actor, Error, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use tentaflow_protocol::compliance::{DataResult, ModelPin, PurposeDefault, ReleaseProfile};

#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    enforcement: String,
    models: Vec<ModelPin>,
    releases: Vec<ReleaseProfile>,
    purposes: Vec<PurposeDefault>,
    revision: i64,
    actor: String,
    at: String,
}

pub(crate) fn current(conn: &Connection, org: &str) -> Result<(String, i64)> {
    let policy = conn
        .query_row(
            "SELECT enforcement,revision FROM compliance_data_policy WHERE org_id=?1",
            params![org],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(policy.unwrap_or_else(|| ("local".into(), 0)))
}

/// Whether Core itself looks for personal data in what a model is given and in what it answers. It
/// does so where an administrator chose a policy that promises it. Everywhere else that is up to a
/// flow, which has blocks for it.
pub(crate) fn examines(mode: &str, local: bool) -> bool {
    mode == "strict" || (mode == "protected" && !local)
}

/// Chooses `mode` for the default organization, as an administrator does.
#[cfg(test)]
pub(crate) fn choose(db: &crate::db::DbPool, mode: &str) {
    db.write()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO compliance_data_policy(org_id,enforcement,revision,actor_id,changed_at)
             VALUES(?1,?2,1,'admin','2026-01-01T00:00:00Z')",
            [crate::services::org::DEFAULT_ORG_ID, mode],
        )
        .unwrap();
}

fn read_model(r: &rusqlite::Row<'_>) -> rusqlite::Result<ModelPin> {
    Ok(ModelPin {
        service_id: r.get(0)?,
        model_id: r.get(1)?,
        model_version: r.get(2)?,
        source: r.get(3)?,
    })
}

pub(crate) fn authorize_install(
    db: &crate::db::DbPool,
    org: &super::OrgContext,
    node: &str,
) -> Result<()> {
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    Actor::load(&conn, org, node)?.require("compliance.policy.manage")
}

pub(crate) fn pin(
    conn: &Connection,
    org: &str,
    service: &str,
    model: &str,
) -> Result<Option<ModelPin>> {
    Ok(conn
        .query_row(
            "SELECT service_id,model_id,model_version,source FROM compliance_model_versions
         WHERE org_id=?1 AND service_id=?2 AND model_id=?3",
            params![org, service, model],
            read_model,
        )
        .optional()?)
}

pub(super) fn get(conn: &Connection, actor: &Actor) -> Result<DataResult> {
    actor.require("compliance.policy.manage")?;
    let (enforcement, revision) = current(conn, actor.org)?;
    let mut statement = conn.prepare(
        "SELECT service_id,model_id,model_version,source FROM compliance_model_versions
         WHERE org_id=?1 ORDER BY service_id,model_id",
    )?;
    let models = statement
        .query_map(params![actor.org], read_model)?
        .collect::<rusqlite::Result<_>>()?;
    let mut statement = conn.prepare(
        "SELECT profile FROM compliance_releases WHERE org_id=?1 ORDER BY destination,scope,target",
    )?;
    let releases = statement
        .query_map(params![actor.org], |r| r.get::<_, String>(0))?
        .map(|r| Ok(serde_json::from_str(&r?)?))
        .collect::<Result<Vec<ReleaseProfile>>>()?;
    let mut statement = conn.prepare(
        "SELECT origin,operation,purpose,activity_id,external_ref FROM compliance_default_purposes
         WHERE org_id=?1 ORDER BY origin,operation",
    )?;
    let purposes: Vec<PurposeDefault> = statement
        .query_map(params![actor.org], read_purpose)?
        .collect::<rusqlite::Result<_>>()?;
    let detector = crate::compliance::privacy::installed_detector();
    let activities = purposes
        .iter()
        .filter_map(|rule| rule.activity_id.clone())
        .collect();
    let datasets = if actor.require("compliance.catalog.read").is_ok() {
        let ids: Vec<&str> = releases
            .iter()
            .filter(|rule| rule.destination == "training")
            .map(|rule| rule.scope.as_str())
            .collect();
        let mut statement = conn.prepare(
            "SELECT native_id,name FROM data_assets WHERE org_id=?1 AND kind='ml_dataset'
             AND native_id IN (SELECT value FROM json_each(?2)) ORDER BY native_id",
        )?;
        let names = statement
            .query_map(params![actor.org, json(&ids)?], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        names
    } else {
        vec![]
    };
    Ok(DataResult::Policy {
        services: services(conn, actor.org)?,
        datasets,
        activities: super::activities(conn, actor, activities)?,
        revision,
        enforcement,
        models,
        detector,
        releases,
        purposes,
    })
}

/// `(service_id, name, address)` of the external services a consent can name.
fn services(conn: &Connection, org: &str) -> Result<Vec<(String, String, String)>> {
    let mut statement = conn.prepare(
        "SELECT service_id,json_extract(config_json,'$.name'),json_extract(config_json,'$.base_url')
         FROM external_services WHERE org_id=?1 ORDER BY 2 COLLATE NOCASE",
    )?;
    let services = statement
        .query_map(params![org], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(services)
}

pub(crate) fn release(
    conn: &Connection,
    org: &str,
    destination: &str,
    scope: &str,
    target: &str,
) -> Result<Option<(i64, ReleaseProfile)>> {
    let row = conn
        .query_row(
            "SELECT revision,profile FROM compliance_releases WHERE org_id=?1 AND destination=?2
        AND scope=?3 AND target=?4",
            params![org, destination, scope, target],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    row.map(|(revision, json)| {
        let rule: ReleaseProfile = serde_json::from_str(&json)?;
        if rule.destination != destination
            || rule.scope != scope
            || rule.target != target
            || !rule.enabled
        {
            return Err(Error::Denied);
        }
        Ok((revision, rule))
    })
    .transpose()
}

fn read_purpose(row: &rusqlite::Row<'_>) -> rusqlite::Result<PurposeDefault> {
    Ok(PurposeDefault {
        origin: row.get(0)?,
        operation: row.get(1)?,
        purpose: row.get(2)?,
        activity_id: row.get(3)?,
        external_ref: row.get(4)?,
    })
}

pub(super) fn purpose(
    conn: &Connection,
    org: &str,
    origin: &str,
    operation: &str,
) -> Result<Option<(i64, PurposeDefault)>> {
    Ok(conn.query_row(
        "SELECT p.origin,p.operation,p.purpose,p.activity_id,p.external_ref,p.revision
           FROM compliance_default_purposes p
          WHERE p.org_id=?1 AND p.origin=?2 AND p.operation=?3
          AND (p.external_ref IS NOT NULL OR EXISTS (SELECT 1 FROM compliance_processing_activities a
             WHERE a.org_id=p.org_id AND a.activity_id=p.activity_id AND a.status='active'))",
        params![org,origin,operation], |row| Ok((row.get(5)?,read_purpose(row)?))).optional()?)
}

fn validate_change(c: &Change) -> Result<()> {
    if c.purposes.len() > 256 {
        return Err(Error::Invalid("purpose count"));
    }
    let mut pairs = BTreeSet::new();
    for rule in &c.purposes {
        if !pairs.insert((&rule.origin, &rule.operation))
            || crate::flow_engine::dispatcher::FlowOrigin::parse(&rule.origin).is_none()
            || matches!(rule.operation.as_str(), "privacy.input" | "privacy.output")
            || rule.activity_id.is_some() == rule.external_ref.is_some()
        {
            return Err(Error::Invalid("purpose rule"));
        }
        required(&rule.operation, 128, "operation")?;
        required(&rule.purpose, 4096, "purpose")?;
        let reference = rule
            .activity_id
            .as_ref()
            .or(rule.external_ref.as_ref())
            .ok_or(Error::Invalid("activity reference"))?;
        required(reference, 384, "activity reference")?;
    }
    if c.releases.len() > 256 {
        return Err(Error::Invalid("release count"));
    }
    let mut destinations = BTreeSet::new();
    for rule in &c.releases {
        let supported = match rule.destination.as_str() {
            "training" => matches!(rule.format.as_str(), "csv" | "jsonl"),
            "bus" => matches!(rule.format.as_str(), "text" | "json" | "xml" | "hl7v2"),
            "external_service" => matches!(rule.format.as_str(), "text" | "json"),
            _ => false,
        };
        if !supported || !destinations.insert((&rule.destination, &rule.scope, &rule.target)) {
            return Err(Error::Invalid("release target"));
        }
        required(&rule.scope, 256, "scope")?;
        // The target of a service is its whole address.
        let longest = if rule.destination == "external_service" {
            2000
        } else {
            512
        };
        required(&rule.target, longest, "target")?;
        required(&rule.recipient, 512, "recipient")?;
        required(&rule.purpose, 1024, "purpose")?;
        required(&rule.risk_assessment, 4096, "risk assessment")?;
        let fields = crate::compliance::privacy::records::Fields::new(
            &rule.private_fields,
            &rule.public_fields,
        )?;
        if (rule.format == "text") != (fields.private.is_empty() && fields.public.is_empty()) {
            return Err(Error::Invalid("release schema"));
        }
        if rule.format == "hl7v2" {
            let codec = crate::bus::payload_format::PayloadFormat::Hl7V2.codec();
            for pointer in fields.private.iter().chain(&fields.public) {
                codec
                    .validate_field_name(&pointer[1..])
                    .map_err(|_| Error::Invalid("HL7 field"))?;
            }
        }
    }

    if !matches!(c.enforcement.as_str(), "local" | "protected" | "strict") || c.models.len() > 1000
    {
        return Err(Error::Invalid("policy"));
    }
    let mut keys = BTreeSet::new();
    for m in &c.models {
        required(&m.service_id, 256, "service")?;
        required(&m.model_id, 512, "model")?;
        required(&m.model_version, 256, "model version")?;
        if !keys.insert((&m.service_id, &m.model_id)) {
            return Err(Error::Invalid("duplicate model"));
        }
        let v = m.model_version.as_str();
        let valid = match m.source.as_str() {
            "sha256" => v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()),
            "revision" => v.len() == 40 && v.bytes().all(|c| c.is_ascii_hexdigit()),
            "provider" => {
                v.trim() == v
                    && v != m.model_id
                    && !matches!(
                        v.to_ascii_lowercase().as_str(),
                        "main"
                            | "master"
                            | "latest"
                            | "default"
                            | "auto"
                            | "unknown"
                            | "unversioned"
                    )
            }
            _ => false,
        };
        if !valid {
            return Err(Error::Invalid("version proof"));
        }
    }
    Ok(())
}

pub(super) fn set(
    tx: &Transaction,
    actor: &Actor,
    revision: i64,
    enforcement: &str,
    models: Vec<ModelPin>,
    releases: Vec<ReleaseProfile>,
    purposes: Vec<PurposeDefault>,
) -> Result<DataResult> {
    actor.require("compliance.policy.manage")?;
    if current(tx, actor.org)?.1 != revision {
        return Err(Error::Conflict);
    }
    if !purposes.is_empty() {
        actor.require("compliance.jobs.write")?;
        let mut stored = tx.prepare(
            "SELECT EXISTS(SELECT 1 FROM compliance_default_purposes
             WHERE org_id=?1 AND origin=?2 AND operation=?3 AND activity_id=?4)",
        )?;
        for rule in &purposes {
            let Some(activity) = rule.activity_id.as_deref() else {
                continue;
            };
            actor.require("compliance.activities.read")?;
            let kept: bool = stored.query_row(
                params![actor.org, rule.origin, rule.operation, activity],
                |r| r.get(0),
            )?;
            if !kept && !records::ready(tx, actor.org, activity)? {
                return Err(Error::Invalid("activity entry"));
            }
        }
    }
    // A consent is given for a service as it is now. One that was given before
    // stays as it is, also when its service has moved since: it only stops working.
    let known = services(tx, actor.org)?;
    for rule in releases
        .iter()
        .filter(|r| r.destination == "external_service")
    {
        let listed = known
            .iter()
            .any(|(id, _, address)| (id, address) == (&rule.scope, &rule.target));
        if !listed && !held(tx, actor.org, rule)? {
            return Err(Error::Invalid("external service address"));
        }
    }
    let change = Change {
        enforcement: enforcement.to_owned(),
        models,
        releases,
        purposes,
        revision: revision + 1,
        actor: actor.id.into(),
        at: now(),
    };
    replication::write(
        tx,
        actor.org,
        Some(actor.id),
        replication::Change::Policy(change),
    )?;
    Ok(DataResult::Saved {
        id: actor.org.into(),
        revision: revision + 1,
    })
}

/// Whether the policy already holds a rule for this destination.
fn held(tx: &Transaction, org: &str, rule: &ReleaseProfile) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM compliance_releases
         WHERE org_id=?1 AND destination=?2 AND scope=?3 AND target=?4)",
        params![org, rule.destination, rule.scope, rule.target],
        |r| r.get(0),
    )?)
}

pub(super) fn apply(tx: &Transaction, org: &str, c: &Change) -> Result<()> {
    validate_change(c)?;
    // Removing a rule could inadvertently turn a protected topic into an ordinary topic.
    let mut old =
        tx.prepare("SELECT destination,scope,target FROM compliance_releases WHERE org_id=?1")?;
    let mut rows = old.query(params![org])?;
    while let Some(row) = rows.next()? {
        let key = (
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        );
        if !c
            .releases
            .iter()
            .any(|r| (&r.destination, &r.scope, &r.target) == (&key.0, &key.1, &key.2))
        {
            return Err(Error::Invalid("disable existing profile explicitly"));
        }
    }
    drop(rows);
    drop(old);
    if current(tx, org)?.1.checked_add(1) != Some(c.revision) {
        return Err(Error::Conflict);
    }
    tx.execute(
        "INSERT INTO compliance_data_policy (org_id,enforcement,revision,actor_id,changed_at)
         VALUES (?1,?2,?3,?4,?5) ON CONFLICT(org_id) DO UPDATE SET enforcement=?2,revision=?3,actor_id=?4,changed_at=?5",
        params![org,c.enforcement,c.revision,c.actor,c.at])?;
    tx.execute(
        "DELETE FROM compliance_model_versions WHERE org_id=?1",
        params![org],
    )?;
    tx.execute(
        "DELETE FROM compliance_default_purposes WHERE org_id=?1",
        params![org],
    )?;
    for p in &c.purposes {
        tx.execute("INSERT INTO compliance_default_purposes(org_id,origin,operation,purpose,activity_id,external_ref,revision)
            VALUES (?1,?2,?3,?4,?5,?6,?7)",params![org,p.origin,p.operation,p.purpose,p.activity_id,p.external_ref,c.revision])?;
    }
    let mut insert=tx.prepare(
        "INSERT INTO compliance_model_versions(org_id,service_id,model_id,model_version,source,actor_id,updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7)")?;
    for rule in &c.releases {
        tx.execute("INSERT INTO compliance_releases(org_id,destination,scope,target,profile,revision,actor_id,updated_at)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
            ON CONFLICT(org_id,destination,scope,target) DO UPDATE SET profile=?5,revision=?6,actor_id=?7,updated_at=?8",
            params![org,rule.destination,rule.scope,rule.target,super::json(rule)?,c.revision,c.actor,c.at])?;
    }
    for m in &c.models {
        insert.execute(params![
            org,
            m.service_id,
            m.model_id,
            m.model_version,
            m.source,
            c.actor,
            c.at
        ])?;
    }
    Ok(())
}
