// ============ File: catalog.rs - Identify immutable data versions independently from file location and subsequent reviews. ============

use super::{
    commit, id,
    jobs::{self, Trace},
    json, material, now, page, replication, required, validate, Actor, Error, Result,
};
use crate::compliance::privacy::detector;
use crate::db::DbPool;
use chrono::{DateTime, SecondsFormat, TimeDelta};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::LazyLock;
use tentaflow_protocol::compliance::{
    AssetAssessment, AssetRow, AssetVersion, DataFilter, DataResult, TaskInput,
};
use uuid::Uuid;

pub(crate) struct Source<'a> {
    pub kind: &'a str,
    pub namespace: &'a str,
    pub native_id: &'a str,
    pub name: &'a str,
    pub owner: Option<&'a str>,
    pub source_version: &'a str,
    pub digest: &'a str,
    pub manifest: &'a serde_json::Value,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Snapshot {
    asset_id: String,
    kind: String,
    namespace: String,
    native_id: String,
    name: String,
    owner: Option<String>,
    version: String,
    source_version: String,
    digest: String,
    manifest: String,
    at: String,
}

/// The finding `d` names a category which the exclusion `h` did not rule out.
pub(super) const UNRULED: &str = "EXISTS(SELECT 1 FROM json_each(d.categories) f
    WHERE f.value NOT IN (SELECT r.value FROM json_each(h.categories) r))";

/// The assessment that counts for the version `v`. Every choice of a current assessment goes
/// through this expression, so the lists, the reading lanes, the evidence of a call and a training
/// cannot disagree. The bytes of a version never change, so its assessments are weighed by who made
/// them and what they say, and by their time only among equals:
/// 1. The latest decision of a person outweighs every automatic result, whenever that one was made
///    and whenever it arrived here.
/// 2. An exclusion gives way to a finding of a category it did not rule out. Time is no argument
///    here: a node without a connection may have found it earlier, and the person never saw it.
/// 3. A version no person has decided about stands at its newest result, so that a newer detector
///    can correct an older one.
/// It reads stored rows alone, so nodes that hold the same rows agree, in whatever order they came.
static STANDING: LazyLock<String> = LazyLock::new(|| {
    let same = |row: &str| {
        format!(
            "{row}.org_id=v.org_id AND {row}.asset_id=v.asset_id AND {row}.version_id=v.version_id"
        )
    };
    let (decision, finding, result) = (same("h"), same("d"), same("s"));
    format!(
        "COALESCE((SELECT CASE h.status WHEN 'excluded' THEN COALESCE(
             (SELECT d.assessment_id FROM data_assessments d
              WHERE {finding} AND d.status='detected' AND {UNRULED}
              ORDER BY d.created_at DESC,d.assessment_id DESC LIMIT 1),h.assessment_id)
           ELSE h.assessment_id END
           FROM data_assessments h WHERE {decision} AND h.status IN ('confirmed','excluded')
           ORDER BY h.created_at DESC,h.assessment_id DESC LIMIT 1),
         (SELECT s.assessment_id FROM data_assessments s WHERE {result}
          ORDER BY s.created_at DESC,s.assessment_id DESC LIMIT 1))"
    )
});

/// Only a person confirms or excludes. A missing detector proves nothing: a node without one
/// records that as well.
fn by_person(status: &str) -> bool {
    matches!(status, "confirmed" | "excluded")
}

fn stable_id(parts: &[&str]) -> Result<String> {
    Ok(Uuid::new_v5(&Uuid::NAMESPACE_OID, json(&parts)?.as_bytes()).to_string())
}

pub(crate) fn asset_id(org: &str, kind: &str, namespace: &str, native_id: &str) -> Result<String> {
    stable_id(&["TentaFlow.DataAsset", org, kind, namespace, native_id])
}

fn is_current(
    conn: &Connection,
    org: &str,
    asset: &str,
    version: &str,
    source: &Source<'_>,
) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM data_assets WHERE org_id=?1 AND asset_id=?2
         AND current_version=?3 AND name=?4 AND owner_id IS ?5 AND removed_at IS NULL)",
        params![org, asset, version, source.name, source.owner],
        |row| row.get(0),
    )?)
}

/// The input for `source` when the catalogue already shows exactly this version of it.
pub(super) fn current(db: &DbPool, org: &str, source: &Source<'_>) -> Result<Option<TaskInput>> {
    let asset = asset_id(org, source.kind, source.namespace, source.native_id)?;
    let version = stable_id(&[&asset, source.source_version, source.digest])?;
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    is_current(&conn, org, &asset, &version, source)?
        .then(|| input(&conn, org, &asset, &version, ""))
        .transpose()
}

pub(crate) fn register(db: &DbPool, org: &str, source: Source<'_>) -> Result<TaskInput> {
    // A reconciler sees the same immutable bytes every sweep. Do not take a durable writer for a read.
    match current(db, org, &source)? {
        Some(known) => Ok(known),
        None => commit(db, |tx| register_in(tx, org, source)),
    }
}

pub(crate) fn register_in(tx: &Transaction, org: &str, source: Source<'_>) -> Result<TaskInput> {
    required(source.kind, 64, "kind")?;
    required(source.native_id, 2048, "native id")?;
    required(source.name, 2048, "name")?;
    required(source.source_version, 1024, "source version")?;
    validate(source.namespace, 1024, "namespace")?;
    if source.digest.len() != 64 || !source.digest.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Invalid("source digest"));
    }
    let asset = asset_id(org, source.kind, source.namespace, source.native_id)?;
    let version = stable_id(&[&asset, source.source_version, source.digest])?;
    let current = is_current(tx, org, &asset, &version, &source)?;
    if !current {
        let manifest = json(source.manifest)?;
        validate(&manifest, 512 * 1024, "manifest")?;
        let snapshot = Snapshot {
            asset_id: asset.clone(),
            kind: source.kind.into(),
            namespace: source.namespace.into(),
            native_id: source.native_id.into(),
            name: source.name.into(),
            owner: source.owner.map(str::to_owned),
            version: version.clone(),
            source_version: source.source_version.into(),
            digest: source.digest.into(),
            manifest,
            at: now(),
        };
        // Source ownership is not the identity of the worker that discovered the asset.
        replication::write(tx, org, None, replication::Change::Asset(snapshot))?;
    }
    input(tx, org, &asset, &version, "")
}

pub(super) fn apply_asset(tx: &Transaction, org: &str, s: &Snapshot) -> Result<()> {
    if s.asset_id != asset_id(org, &s.kind, &s.namespace, &s.native_id)?
        || s.version != stable_id(&[&s.asset_id, &s.source_version, &s.digest])?
    {
        return Err(Error::Invalid("asset identity"));
    }
    tx.execute(
        "INSERT INTO data_assets (org_id,asset_id,kind,namespace_id,native_id,name,owner_id,current_version,created_at,updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)
         ON CONFLICT(org_id,asset_id) DO UPDATE SET name=?6,owner_id=?7,current_version=?8,
         updated_at=?9,removed_at=NULL WHERE updated_at<?9 OR (updated_at=?9 AND current_version<?8)",
        params![org,s.asset_id,s.kind,s.namespace,s.native_id,s.name,s.owner,s.version,s.at])?;
    tx.execute(
        "INSERT INTO data_versions (org_id,asset_id,version_id,source_version,digest,manifest,created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(org_id,asset_id,version_id) DO NOTHING",
        params![org,s.asset_id,s.version,s.source_version,s.digest,s.manifest,s.at])?;
    Ok(())
}

pub(crate) fn input(
    conn: &Connection,
    org: &str,
    asset: &str,
    version: &str,
    selection: &str,
) -> Result<TaskInput> {
    validate(selection, 4096, "selection")?;
    let assessment_id = conn
        .query_row(
            &format!(
                "SELECT {} FROM data_versions v
                 WHERE v.org_id=?1 AND v.asset_id=?2 AND v.version_id=?3",
                *STANDING
            ),
            params![org, asset, version],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Missing)?;
    Ok(TaskInput {
        asset_id: asset.to_owned(),
        version_id: version.to_owned(),
        assessment_id,
        selection: selection.into(),
    })
}

pub(crate) fn remove(tx: &Transaction, org: &str, asset: &str, version: &str) -> Result<()> {
    replication::write(
        tx,
        org,
        None,
        replication::Change::RemoveAsset {
            asset: asset.into(),
            version: version.into(),
            at: now(),
        },
    )
}

pub(super) fn apply_removal(
    tx: &Transaction,
    org: &str,
    asset: &str,
    version: &str,
    at: &str,
) -> Result<()> {
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM data_versions WHERE org_id=?1 AND asset_id=?2 AND version_id=?3)",
        params![org,asset,version],|r|r.get::<_,bool>(0))? { return Err(Error::Missing); }
    tx.execute(
        "UPDATE data_assets SET removed_at=?4, updated_at=?4
         WHERE org_id=?1 AND asset_id=?2 AND current_version=?3 AND updated_at<=?4",
        params![org, asset, version, at],
    )?;
    Ok(())
}

/// The latest decision a person made about this version, even where a finding outweighs it now.
pub(super) fn ruling(conn: &Connection, org: &str, input: &TaskInput) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT status FROM data_assessments WHERE org_id=?1 AND asset_id=?2 AND version_id=?3
               AND status IN ('confirmed','excluded')
             ORDER BY created_at DESC,assessment_id DESC LIMIT 1",
            params![org, input.asset_id, input.version_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Every category any assessment of this version names, whether found or ruled out.
fn named(conn: &Connection, org: &str, input: &TaskInput) -> Result<BTreeSet<String>> {
    let mut statement = conn.prepare(
        "SELECT DISTINCT c.value FROM data_assessments a, json_each(a.categories) c
         WHERE a.org_id=?1 AND a.asset_id=?2 AND a.version_id=?3",
    )?;
    let names =
        statement.query_map(params![org, input.asset_id, input.version_id], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

/// The time of an assessment made with the stored ones in view: after all of them, also where the
/// clock of this node runs behind the one that stamped them.
fn following(conn: &Connection, org: &str, input: &TaskInput, at: String) -> Result<String> {
    let latest: Option<String> = conn.query_row(
        "SELECT max(created_at) FROM data_assessments
         WHERE org_id=?1 AND asset_id=?2 AND version_id=?3",
        params![org, input.asset_id, input.version_id],
        |r| r.get(0),
    )?;
    let Some(latest) = latest.filter(|latest| *latest >= at) else {
        return Ok(at);
    };
    let latest = DateTime::parse_from_rfc3339(&latest)
        .map_err(|_| Error::Invalid("assessment time"))?
        .to_utc();
    Ok((latest + TimeDelta::microseconds(1)).to_rfc3339_opts(SecondsFormat::Micros, true))
}

/// Stores an assessment made in view of the one `input` names. After a person has decided, an
/// automatic result is stored only when it names a category nobody has named in this version yet:
/// anything else would not count, and the same check would leave another copy each time.
pub(crate) fn assess(
    tx: &Transaction,
    org: &str,
    input: &TaskInput,
    mut assessment: AssetAssessment,
    actor_user_id: Option<&str>,
) -> Result<()> {
    if assessment.version_id != input.version_id
        || self::input(tx, org, &input.asset_id, &input.version_id, "")?.assessment_id
            != input.assessment_id
    {
        return Err(Error::Conflict);
    }
    if !by_person(&assessment.status) {
        if let Some(ruling) = ruling(tx, org, input)? {
            let known = named(tx, org, input)?;
            if ruling == "confirmed"
                || assessment.status != "detected"
                || assessment.categories.iter().all(|c| known.contains(c))
            {
                return Ok(());
            }
        }
    }
    assessment.created_at = following(tx, org, input, assessment.created_at)?;
    replication::write(
        tx,
        org,
        actor_user_id,
        replication::Change::Assessment {
            asset: input.asset_id.clone(),
            assessment,
        },
    )
}

/// What the detector found in the content of one version.
pub(crate) struct Scan {
    pub categories: BTreeSet<String>,
    pub review: Option<&'static str>,
    /// The content was read to its end.
    pub whole: bool,
    /// Shown in the catalogue for a whole and for an incomplete reading.
    pub reasons: [&'static str; 2],
}

/// Turns a scan into the decision about its version. The content is the same every time, so a
/// weaker result never replaces a stronger one and a repeated scan adds no copy of the decision.
pub(crate) fn record_scan(
    db: &DbPool,
    trace: &Trace,
    source: &TaskInput,
    scan: Scan,
) -> Result<()> {
    let Scan {
        categories,
        review,
        whole,
        reasons: [scanned, incomplete],
    } = scan;
    let extent = if whole { scanned } else { incomplete };
    let (status, reason) = match review {
        _ if !categories.is_empty() => ("detected", extent),
        Some(reason) => ("uncertain", reason),
        None if whole => ("not_detected", extent),
        None => ("partial", extent),
    };
    let detector = detector();
    commit(db, |tx| {
        // Read under the writer lock: a person may have decided during the check.
        let basis = input(tx, &trace.org, &source.asset_id, &source.version_id, "")?;
        if let Some(known) = &basis.assessment_id {
            let (known_status, known_reason, known_detector, known_categories): (
                String,
                String,
                Option<String>,
                String,
            ) = tx.query_row(
                "SELECT status,reason,detector,categories FROM data_assessments
                 WHERE org_id=?1 AND assessment_id=?2",
                [&trace.org, known],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let same = known_detector.as_deref() == Some(detector.as_str());
            let settled = match status {
                "detected" => {
                    same && known_status == "detected"
                        && (!whole || known_reason == scanned)
                        && categories.is_subset(&serde_json::from_str(&known_categories)?)
                }
                "not_detected" => {
                    same && matches!(known_status.as_str(), "detected" | "not_detected")
                }
                // A check that failed said nothing about the content.
                _ => known_status != "failed",
            };
            if settled {
                return Ok(());
            }
        }
        let decision = AssetAssessment {
            assessment_id: id(),
            version_id: source.version_id.clone(),
            status: status.into(),
            categories: categories.into_iter().collect(),
            reason: reason.into(),
            detector: Some(detector),
            task_id: Some(trace.task_id.clone()),
            actor_id: trace.actor_id.clone(),
            created_at: now(),
        };
        assess(
            tx,
            &trace.org,
            &basis,
            decision,
            trace.actor_user_id.as_deref(),
        )
    })
}

pub(super) fn apply_assessment(
    tx: &Transaction,
    org: &str,
    asset: &str,
    a: &AssetAssessment,
) -> Result<()> {
    tx.execute("INSERT INTO data_assessments
        (org_id,asset_id,version_id,assessment_id,status,categories,reason,detector,task_id,actor_id,created_at)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![org,asset,a.version_id,a.assessment_id,a.status,json(&a.categories)?,a.reason,a.detector,a.task_id,a.actor_id,a.created_at])?;
    // A call may have begun before its data was assessed.
    if matches!(a.status.as_str(), "detected" | "confirmed") {
        jobs::follow_version(tx, org, asset, &a.version_id)?;
    }
    Ok(())
}

pub(super) fn review(
    tx: &Transaction,
    actor: &Actor,
    asset: &str,
    version: &str,
    assessment: &str,
    shown: &[String],
    personal: bool,
    reason: &str,
) -> Result<DataResult> {
    actor.require("compliance.catalog.read")?;
    actor.require("compliance.catalog.review")?;
    required(reason, 2048, "review reason")?;
    let current = tx
        .query_row(
            "SELECT current_version FROM data_assets
        WHERE org_id=?1 AND asset_id=?2 AND removed_at IS NULL",
            params![actor.org, asset],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .ok_or(Error::Missing)?;
    if current != version {
        return Err(Error::Conflict);
    }
    let basis = input(tx, actor.org, asset, version, "")?;
    let known = named(tx, actor.org, &basis)?;
    // A finding that does not count now may still have arrived after the reviewer opened the
    // version. An exclusion would rule out what they never saw.
    if basis.assessment_id.as_deref().unwrap_or("") != assessment
        || !known.iter().eq(shown.iter().collect::<BTreeSet<_>>())
    {
        return Err(Error::Conflict);
    }
    let decision = AssetAssessment {
        assessment_id: id(),
        version_id: version.into(),
        status: if personal { "confirmed" } else { "excluded" }.into(),
        categories: if personal {
            vec![]
        } else {
            known.into_iter().collect()
        },
        reason: reason.into(),
        detector: None,
        task_id: None,
        actor_id: actor.id.into(),
        created_at: now(),
    };
    assess(tx, actor.org, &basis, decision, Some(actor.id))?;
    let revision = tx.query_row(
        "SELECT count(*) FROM data_assessments WHERE org_id=?1 AND asset_id=?2 AND version_id=?3",
        params![actor.org, asset, version],
        |r| r.get(0),
    )?;
    Ok(DataResult::Saved {
        id: asset.into(),
        revision,
    })
}

/// Place of the version `v` in the history of its asset, counted from 1.
pub(super) const VERSION_NUMBER: &str = "(SELECT count(*) FROM data_versions n
    WHERE n.org_id=v.org_id AND n.asset_id=v.asset_id
      AND (n.created_at,n.version_id)<=(v.created_at,v.version_id))";

/// Every asset at its current version, beside the assessment that counts for that version.
static CURRENT: LazyLock<String> = LazyLock::new(|| {
    format!(
        " FROM data_assets a JOIN data_versions v ON v.org_id=a.org_id AND v.asset_id=a.asset_id
           AND v.version_id=a.current_version
           LEFT JOIN data_assessments c ON c.org_id=a.org_id AND c.assessment_id={}",
        *STANDING
    )
});

fn rows(conn: &Connection, selection: &str, args: impl rusqlite::Params) -> Result<Vec<AssetRow>> {
    // An exclusion keeps the categories it ruled out, and those are not in the data.
    let mut statement=conn.prepare(&format!("SELECT a.asset_id,a.kind,a.namespace_id,a.native_id,a.name,a.owner_id,
              v.version_id,v.source_version,COALESCE(c.status,'pending'),
              CASE c.status WHEN 'excluded' THEN '[]' ELSE COALESCE(c.categories,'[]') END,a.removed_at,a.updated_at,
              {VERSION_NUMBER}
              {} {selection}",*CURRENT))?;
    let mut cursor = statement.query(args)?;
    let mut rows = Vec::new();
    while let Some(r) = cursor.next()? {
        rows.push(AssetRow {
            asset_id: r.get(0)?,
            kind: r.get(1)?,
            namespace_id: r.get(2)?,
            native_id: r.get(3)?,
            name: r.get(4)?,
            owner_id: r.get(5)?,
            version_id: r.get(6)?,
            source_version: r.get(7)?,
            status: r.get(8)?,
            categories: serde_json::from_str(&r.get::<_, String>(9)?)?,
            removed_at: r.get(10)?,
            updated_at: r.get(11)?,
            version_number: r.get(12)?,
        });
    }
    Ok(rows)
}

/// The assets of the named items of one source, for a list that shows those items.
/// An item the catalogue has not seen yet is absent from the answer.
pub(super) fn sources(
    conn: &Connection,
    actor: &Actor,
    kind: &str,
    namespace_id: &str,
    native_ids: &[String],
) -> Result<DataResult> {
    actor.require("compliance.catalog.read")?;
    required(kind, 256, "kind")?;
    required(namespace_id, 1024, "source")?;
    if native_ids.len() > 512 || native_ids.iter().any(|id| id.len() > 2048) {
        return Err(Error::Invalid("linked assets"));
    }
    let rows = rows(
        conn,
        "WHERE a.org_id=?1 AND a.kind=?2 AND a.namespace_id=?3
         AND a.native_id IN (SELECT value FROM json_each(?4))",
        params![actor.org, kind, namespace_id, json(&native_ids)?],
    )?;
    Ok(DataResult::Assets {
        total: rows.len() as u64,
        rows,
        incomplete: replication::incomplete(conn, actor.org)?,
    })
}

pub(super) fn list(conn: &Connection, actor: &Actor, filter: &DataFilter) -> Result<DataResult> {
    actor.require("compliance.catalog.read")?;
    let (limit, offset) = page(filter)?;
    let query="WHERE a.org_id=?1 AND (?2='' OR a.kind=?2)
           AND (?3='' OR instr(lower(a.name),lower(?3)) OR instr(lower(a.asset_id),lower(?3)))
           AND (?4='' OR a.asset_id=?4) AND (?5='' OR COALESCE(c.status,'pending')=?5)
           AND (?6=0 OR (a.removed_at IS NULL AND (c.status IS NULL OR c.status IN ('pending','unreadable','partial','uncertain','failed') OR (c.status='detected' AND c.reason NOT IN ('full_text','input_scanned','material_scanned')))))";
    let args = params![
        actor.org,
        filter.kind,
        filter.query,
        filter.asset_id,
        filter.status,
        filter.missing
    ];
    let total = conn.query_row(&format!("SELECT count(*){} {query}", *CURRENT), args, |r| {
        r.get::<_, i64>(0)
    })? as u64;
    Ok(DataResult::Assets {
        rows: rows(
            conn,
            &format!("{query} ORDER BY a.updated_at DESC,a.asset_id LIMIT {limit} OFFSET {offset}"),
            args,
        )?,
        total,
        incomplete: replication::incomplete(conn, actor.org)?,
    })
}

pub(super) fn detail(
    conn: &Connection,
    actor: &Actor,
    asset_id: &str,
    version_id: &str,
    offset: u32,
) -> Result<DataResult> {
    required(asset_id, 256, "asset id")?;
    validate(version_id, 256, "version id")?;
    let DataResult::Assets { mut rows, .. } = list(
        conn,
        actor,
        &DataFilter {
            asset_id: asset_id.into(),
            ..Default::default()
        },
    )?
    else {
        return Err(Error::Missing);
    };
    let asset = rows.pop().ok_or(Error::Missing)?;
    let total = conn.query_row(
        "SELECT count(*) FROM data_versions WHERE org_id=?1 AND asset_id=?2",
        params![actor.org, asset_id],
        |r| r.get::<_, i64>(0),
    )? as u64;
    let mut stmt = conn.prepare(&format!(
        "SELECT v.version_id,v.source_version,v.digest,v.created_at,{VERSION_NUMBER},{},{}
         FROM data_versions v WHERE v.org_id=?1 AND v.asset_id=?2
         ORDER BY ?4 IN (v.version_id,v.source_version) DESC,v.created_at DESC,v.version_id DESC
         LIMIT 20 OFFSET ?3",
        material::STATED,
        *STANDING
    ))?;
    let mut cursor = stmt.query(params![actor.org, asset_id, offset, version_id])?;
    let mut decisions=conn.prepare(
        "SELECT assessment_id,version_id,status,categories,reason,detector,task_id,actor_id,created_at
         FROM data_assessments WHERE org_id=?1 AND asset_id=?2 AND version_id=?3
         ORDER BY assessment_id=?4 DESC,created_at DESC,assessment_id DESC")?;
    let mut versions = vec![];
    let mut accounts: std::collections::BTreeSet<_> = asset.owner_id.iter().cloned().collect();
    while let Some(v) = cursor.next()? {
        let version_id: String = v.get(0)?;
        let standing: Option<String> = v.get(6)?;
        let mut history = decisions.query(params![actor.org, asset_id, version_id, standing])?;
        let mut assessments = vec![];
        while let Some(r) = history.next()? {
            let actor_id: String = r.get(7)?;
            accounts.insert(actor_id.clone());
            assessments.push(AssetAssessment {
                assessment_id: r.get(0)?,
                version_id: r.get(1)?,
                status: r.get(2)?,
                categories: serde_json::from_str(&r.get::<_, String>(3)?)?,
                reason: r.get(4)?,
                detector: r.get(5)?,
                task_id: if actor.has("compliance.jobs.read") {
                    r.get(6)?
                } else {
                    None
                },
                actor_id,
                created_at: r.get(8)?,
            });
        }
        versions.push(AssetVersion {
            version_id,
            source_version: v.get(1)?,
            digest: v.get(2)?,
            created_at: v.get(3)?,
            version_number: v.get(4)?,
            assessments,
            extent: material::extent(&v.get::<_, String>(5)?),
        });
    }
    Ok(DataResult::Asset {
        asset,
        versions,
        people: super::people(conn, actor, accounts)?,
        total,
    })
}
