// ============ File: records.rs - Atomic register updates, explicit link visibility and optimistic concurrency. ============

use super::{id, json, now, page, replication, required, revision, validate, Actor, Error, Result};
use chrono::DateTime;
use rusqlite::{params, Connection, Transaction};
use serde::{Deserialize, Serialize};
use tentaflow_protocol::compliance::{
    DataFilter, DataResult, MemberLabel, RegisterEntry, RegisterKind, RegisterRow,
};

fn registry(kind: RegisterKind) -> (&'static str, &'static str) {
    match kind {
        RegisterKind::Activity => ("activity", "compliance_activity_assets"),
        RegisterKind::Breach => ("breach", "compliance_breach_assets"),
    }
}

/// Whether the entry `r` lacks something the register asks for on save
/// (`validate_entry`), as an SQL condition. Links are judged only where told to:
/// a reader without the right to them must not learn that there are none.
fn unfinished(kind: RegisterKind, with_links: bool) -> String {
    let mut lacks = vec![
        "trim(r.description)=''".to_owned(),
        "NOT EXISTS (SELECT 1 FROM org_memberships m JOIN user_accounts u ON u.id=m.user_id
              WHERE m.org_id=r.org_id AND m.user_id=r.owner_user_id AND u.is_active=1)"
            .to_owned(),
    ];
    if with_links {
        lacks.push(format!(
            "NOT EXISTS (SELECT 1 FROM {} l WHERE l.org_id=r.org_id AND l.entry_id=r.entry_id)",
            registry(kind).1
        ));
    }
    if kind == RegisterKind::Breach {
        lacks.push("trim(COALESCE(json_extract(r.details_json,'$.source'),''))=''".to_owned());
    }
    format!("({})", lacks.join(" OR "))
}

/// Whether a rule or a task may newly name this activity: it is in force and
/// nothing the register asks for is missing. A reference made earlier stays,
/// whatever became of the entry since.
pub(super) fn ready(conn: &Connection, org: &str, activity: &str) -> Result<bool> {
    Ok(conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM compliance_register r WHERE r.org_id=?1 AND r.kind='activity'
             AND r.entry_id=?2 AND r.status='active' AND NOT {})",
            unfinished(RegisterKind::Activity, true)
        ),
        params![org, activity],
        |r| r.get(0),
    )?)
}

fn read(
    conn: &Connection,
    actor: &Actor,
    kind: RegisterKind,
    filter: &DataFilter,
    entry_id: &str,
) -> Result<(Vec<RegisterRow>, u64)> {
    actor.register(kind, "read")?;
    let (limit, offset) = page(filter)?;
    let (tag, links) = registry(kind);
    let include_links = actor.has("compliance.links.read");
    if !filter.asset_id.is_empty() && !include_links {
        return Err(Error::Denied);
    }
    // Drafts are unfinished by nature and entries put away need nothing more.
    let missing = if filter.missing {
        format!(
            " AND r.status NOT IN ('draft','retired','closed') AND {}",
            unfinished(kind, include_links)
        )
    } else {
        String::new()
    };
    let clauses = format!(
        " FROM compliance_register r WHERE r.org_id=?1 AND r.kind=?2
          AND (?3='' OR r.status=?3) AND (?4='' OR r.owner_user_id=?4)
          AND (?5='' OR instr(lower(r.title),lower(?5)) OR instr(lower(r.entry_id),lower(?5))
                      OR instr(lower(r.description),lower(?5)))
          AND (?6='' OR EXISTS (SELECT 1 FROM {links} l WHERE l.org_id=r.org_id
               AND l.entry_id=r.entry_id AND l.asset_id=?6))
          AND (?7='' OR r.entry_id=?7){missing}"
    );
    let args = params![
        actor.org,
        tag,
        filter.status,
        filter.actor_id,
        filter.query,
        filter.asset_id,
        entry_id
    ];
    let total = conn.query_row(&format!("SELECT count(*){clauses}"), args, |r| {
        r.get::<_, i64>(0)
    })? as u64;
    let mut statement = conn.prepare(&format!(
        "SELECT r.entry_id,r.revision,r.title,r.description,r.status,r.owner_user_id,r.details_json,
         r.created_at,r.updated_at,r.custodian_node {clauses}
         ORDER BY r.updated_at DESC,r.entry_id LIMIT {limit} OFFSET {offset}"))?;
    let mut assets = conn.prepare(&format!(
        "SELECT asset_id FROM {links} WHERE org_id=?1 AND entry_id=?2 ORDER BY asset_id"
    ))?;
    let mut owner = conn.prepare(
        "SELECT u.id,COALESCE(NULLIF(u.display_name,''),u.username),u.is_active
         FROM user_accounts u JOIN org_memberships m ON m.user_id=u.id
         WHERE m.org_id=?1 AND u.id=?2",
    )?;
    let mut cursor = statement.query(args)?;
    let mut rows = vec![];
    while let Some(row) = cursor.next()? {
        let entry_id: String = row.get(0)?;
        let owner_id: Option<String> = row.get(5)?;
        let assigned = if let Some(user) = &owner_id {
            use rusqlite::OptionalExtension;
            Some(
                owner
                    .query_row(params![actor.org, user], super::read_member)
                    .optional()?
                    .unwrap_or_else(|| MemberLabel {
                        id: user.clone(),
                        name: String::new(),
                        active: false,
                    }),
            )
        } else {
            None
        };
        let asset_ids = if include_links {
            assets
                .query_map(params![actor.org, entry_id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        } else {
            vec![]
        };
        let node: Option<String> = row.get(9)?;
        rows.push(RegisterRow {
            entry: RegisterEntry {
                entry_id,
                kind,
                revision: row.get(1)?,
                title: row.get(2)?,
                description: row.get(3)?,
                status: row.get(4)?,
                owner_id,
                asset_ids,
                details: serde_json::from_str(&row.get::<_, String>(6)?)?,
            },
            owner: assigned,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
            writable_here: node.as_deref().is_none_or(|n| n == actor.node)
                && actor.register(kind, "write").is_ok(),
        });
    }
    Ok((rows, total))
}

pub(super) fn list(
    conn: &Connection,
    actor: &Actor,
    kind: RegisterKind,
    filter: &DataFilter,
) -> Result<DataResult> {
    let (rows, total) = read(conn, actor, kind, filter, "")?;
    Ok(DataResult::Records {
        rows,
        total,
        incomplete: replication::incomplete(conn, actor.org)?,
    })
}

fn one(
    conn: &Connection,
    actor: &Actor,
    kind: RegisterKind,
    entry_id: &str,
) -> Result<RegisterRow> {
    required(entry_id, 256, "entry id")?;
    read(conn, actor, kind, &DataFilter::default(), entry_id)?
        .0
        .pop()
        .ok_or(Error::Missing)
}

pub(super) fn detail(
    conn: &Connection,
    actor: &Actor,
    kind: RegisterKind,
    entry_id: &str,
    offset: u32,
) -> Result<DataResult> {
    let row = one(conn, actor, kind, entry_id)?;
    let mut stmt = conn.prepare(
        "SELECT revision,actor_id,actor_name,changed_at,reason,before_json,after_json
         FROM compliance_record_history WHERE org_id=?1 AND kind=?2 AND entry_id=?3
         ORDER BY revision DESC LIMIT 20 OFFSET ?4",
    )?;
    let mut cursor = stmt.query(params![actor.org, registry(kind).0, entry_id, offset])?;
    let mut history = Vec::new();
    while let Some(item) = cursor.next()? {
        history.push(revision(item, actor.has("compliance.links.read"))?);
    }
    let owners = history
        .iter()
        .flat_map(|entry| &entry.fields)
        .filter(|change| change.field == "owner_id")
        .flat_map(|change| [change.before.clone(), change.after.clone()])
        .collect();
    Ok(DataResult::Record {
        total: row.entry.revision as u64,
        people: super::people(conn, actor, owners)?,
        row,
        history,
    })
}

fn validate_entry(
    conn: &Connection,
    actor: &Actor,
    entry: &RegisterEntry,
    reason: &str,
) -> Result<()> {
    required(&entry.title, 384, "title")?;
    validate(&entry.description, 8192, "description")?;
    validate(reason, 2048, "reason")?;
    if json(&entry.details)?.len() > 20_480 {
        return Err(Error::Invalid("details"));
    }
    let d = &entry.details;
    let valid = match entry.kind {
        RegisterKind::Activity => {
            if [
                &d.source,
                &d.detected_at,
                &d.severity,
                &d.impact,
                &d.measures,
                &d.dpa_notified_at,
                &d.subjects_notified_at,
            ]
            .iter()
            .any(|v| !v.is_empty())
            {
                return Err(Error::Invalid("activity fields"));
            }
            matches!(entry.status.as_str(), "draft" | "active" | "retired")
        }
        RegisterKind::Breach => {
            if [
                &d.legal_basis,
                &d.categories,
                &d.subjects,
                &d.recipients,
                &d.transfers,
                &d.erasure,
                &d.safeguards,
            ]
            .iter()
            .any(|v| !v.is_empty())
            {
                return Err(Error::Invalid("breach fields"));
            }
            required(&d.source, 1024, "report source")?;
            if !matches!(d.severity.as_str(), "low" | "medium" | "high" | "critical") {
                return Err(Error::Invalid("severity"));
            }
            let detected = DateTime::parse_from_rfc3339(&d.detected_at)
                .map_err(|_| Error::Invalid("detection time"))?;
            for value in [&d.dpa_notified_at, &d.subjects_notified_at] {
                if !value.is_empty()
                    && DateTime::parse_from_rfc3339(value)
                        .map_err(|_| Error::Invalid("notification time"))?
                        < detected
                {
                    return Err(Error::Invalid("notification time"));
                }
            }
            matches!(
                entry.status.as_str(),
                "open" | "investigating" | "notified" | "closed"
            )
        }
    };
    if !valid {
        return Err(Error::Invalid("status"));
    }
    if matches!(entry.status.as_str(), "closed" | "retired") {
        required(reason, 2048, "reason")?;
    }
    if entry.status != "draft" {
        required(&entry.description, 8192, "description")?;
        if entry.owner_id.is_none() {
            return Err(Error::Invalid("owner"));
        }
    }
    if let Some(owner) = &entry.owner_id {
        let valid: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM org_memberships m JOIN user_accounts u ON u.id=m.user_id
             WHERE m.org_id=?1 AND m.user_id=?2 AND u.is_active=1)",
            params![actor.org, owner],
            |r| r.get(0),
        )?;
        if !valid {
            return Err(Error::Invalid("owner"));
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    node: String,
    actor_id: String,
    actor_name: String,
    at: String,
    reason: String,
    old: Option<RegisterEntry>,
    entry: RegisterEntry,
}

pub(super) fn save(
    tx: &Transaction,
    actor: &Actor,
    mut entry: RegisterEntry,
    reason: String,
) -> Result<DataResult> {
    let (tag, links) = registry(entry.kind);
    actor.register(entry.kind, "read")?;
    actor.register(entry.kind, "write")?;
    if entry.asset_ids.len() > 512 {
        return Err(Error::Invalid("too many assets"));
    }
    entry.asset_ids.sort();
    entry.asset_ids.dedup();
    let old = if entry.entry_id.is_empty() {
        if entry.revision != 0 {
            return Err(Error::Conflict);
        }
        entry.entry_id = id();
        None
    } else {
        let mut previous = one(tx, actor, entry.kind, &entry.entry_id)?;
        if !previous.writable_here {
            return Err(Error::WrongNode);
        }
        if previous.entry.revision != entry.revision {
            return Err(Error::Conflict);
        }
        if !actor.has("compliance.links.read") {
            let mut query = tx.prepare(&format!(
                "SELECT asset_id FROM {links} WHERE org_id=?1 AND entry_id=?2 ORDER BY asset_id"
            ))?;
            previous.entry.asset_ids = query
                .query_map(params![actor.org, entry.entry_id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
        }
        Some(previous.entry)
    };
    let prior = old
        .as_ref()
        .map(|e| e.asset_ids.as_slice())
        .unwrap_or_default();
    if !actor.has("compliance.links.read") {
        if !entry.asset_ids.is_empty() {
            return Err(Error::Denied);
        }
        entry.asset_ids = prior.to_vec();
    } else if entry.asset_ids != prior {
        actor.require("compliance.catalog.read")?;
        for asset in entry.asset_ids.iter().filter(|v| !prior.contains(v)) {
            let found:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM data_assets WHERE org_id=?1 AND asset_id=?2 AND removed_at IS NULL)",
                params![actor.org,asset],|r|r.get(0))?;
            if !found {
                return Err(Error::Invalid("linked assets"));
            }
        }
    }
    validate_entry(tx, actor, &entry, &reason)?;
    if entry.status != "draft" && entry.asset_ids.is_empty() {
        if actor.has("compliance.links.read") {
            return Err(Error::Invalid("linked assets"));
        }
        // The links are hidden from this actor, so the refusal names no cause. An
        // entry that already stood like this may still be improved or put away.
        if old.as_ref().is_none_or(|e| {
            e.status == "draft" || (entry.status == "active" && e.status != "active")
        }) {
            return Err(Error::Invalid("unfinished entry"));
        }
    }
    if old.as_ref() == Some(&entry) {
        return Err(Error::Invalid("unchanged record"));
    }
    entry.revision += 1;
    let answer = DataResult::Saved {
        id: entry.entry_id.clone(),
        revision: entry.revision,
    };
    let change = Change {
        node: actor.node.to_owned(),
        actor_id: actor.id.to_owned(),
        actor_name: actor.name.clone(),
        at: now(),
        reason,
        old,
        entry,
    };
    replication::write(
        tx,
        actor.org,
        Some(actor.id),
        replication::Change::Record(change),
    )?;
    tracing::debug!(register = tag, "register revision saved");
    Ok(answer)
}

pub(super) fn apply(tx: &Transaction, org: &str, change: &Change) -> Result<()> {
    let e = &change.entry;
    let (tag, links) = registry(e.kind);
    let d = &e.details;
    let previous = e
        .revision
        .checked_sub(1)
        .ok_or(Error::Invalid("revision"))?;
    let current = tx.query_row(
        "SELECT COALESCE(max(revision),-1) FROM compliance_register
         WHERE org_id=?1 AND kind=?2 AND entry_id=?3",
        params![org, tag, e.entry_id],
        |r| r.get::<_, i64>(0),
    )?;
    if current != if change.old.is_some() { previous } else { -1 } {
        return Err(Error::Conflict);
    }
    let affected=match e.kind {
        RegisterKind::Activity => tx.execute(
            "INSERT INTO compliance_processing_activities
            (org_id,activity_id,slug,name_translations,purpose_translations,status,owner_user_id,details_json,revision,custodian_node,created_at)
            VALUES (?1,?2,?2,json_object('pl',?3),json_object('pl',?4),?5,?6,?7,?8,?9,?10)
            ON CONFLICT(activity_id) DO UPDATE SET
            name_translations=json_set(name_translations,'$.pl',?3),purpose_translations=json_set(purpose_translations,'$.pl',?4),
            status=?5,owner_user_id=?6,details_json=?7,revision=?8,custodian_node=?9
            WHERE org_id=?1 AND revision=?8-1 AND (custodian_node IS NULL OR custodian_node=?9)",
            params![org,e.entry_id,e.title,e.description,e.status,e.owner_id,json(d)?,e.revision,change.node,change.at])?,
        RegisterKind::Breach => tx.execute(
            "INSERT INTO compliance_breach_incidents
            (org_id,breach_id,title_translations,summary_translations,status,owner_user_id,details_json,revision,
            custodian_node,created_at,created_by_user_id,severity,detected_at,dpa_notified_at,subjects_notified_at)
            VALUES (?1,?2,json_object('pl',?3),json_object('pl',?4),?5,?6,?7,?8,?9,?10,?11,?12,?13,NULLIF(?14,''),NULLIF(?15,''))
            ON CONFLICT(breach_id) DO UPDATE SET
            title_translations=json_set(title_translations,'$.pl',?3),summary_translations=json_set(summary_translations,'$.pl',?4),
            status=?5,owner_user_id=?6,details_json=?7,revision=?8,custodian_node=?9,severity=?12,detected_at=?13,
            dpa_notified_at=NULLIF(?14,''),subjects_notified_at=NULLIF(?15,'')
            WHERE org_id=?1 AND revision=?8-1 AND (custodian_node IS NULL OR custodian_node=?9)",
            params![org,e.entry_id,e.title,e.description,e.status,e.owner_id,json(d)?,e.revision,change.node,change.at,
                    change.actor_id,d.severity,d.detected_at,d.dpa_notified_at,d.subjects_notified_at])?,
    };
    if affected != 1 {
        return Err(Error::Conflict);
    }
    tx.execute(
        &format!("DELETE FROM {links} WHERE org_id=?1 AND entry_id=?2"),
        params![org, e.entry_id],
    )?;
    let mut stmt = tx.prepare(&format!(
        "INSERT INTO {links}(org_id,entry_id,asset_id) VALUES (?1,?2,?3)"
    ))?;
    for asset_id in &e.asset_ids {
        stmt.execute(params![org, e.entry_id, asset_id])?;
    }
    tx.execute(
        "INSERT INTO compliance_record_history (org_id,kind,entry_id,revision,actor_id,actor_name,changed_at,reason,before_json,after_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![org,tag,e.entry_id,e.revision,change.actor_id,change.actor_name,change.at,change.reason,
                change.old.as_ref().map(json).transpose()?,json(e)?])?;
    Ok(())
}
