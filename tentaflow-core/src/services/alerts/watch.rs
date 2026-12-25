// =============================================================================
// File: services/alerts/watch.rs - looks at every part of the program for trouble
//
// Each part has a function that says what is wrong there now. One that fails says
// nothing about its part, and what was known of it stays: a database that is busy
// for a moment must not tell people that everything is fine again.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use super::{store, words, Found, Kind, Watcher};
use crate::db::{repository, DbPool};
use crate::services::data_watch;
use crate::services::mail::outbox;
use crate::services_repo::services::{self, ServiceStatus};
use crate::sla::breach::{self, BreachKind};

/// A disk is full from here; one that was is not until it is well below.
const FULL_PERCENT: f64 = 90.0;
const FREE_AGAIN_PERCENT: f64 = 87.0;
/// So many failed attempts to sign in are no mistake any more. The log has an
/// entry at least every quarter of an hour while they go on, so the time looked
/// at is longer (`audit::repeats`).
const GUESSES: i64 = 10;
const GUESSES_WITHIN: &str = "-20 minutes";
const CERTIFICATE_DAYS: i64 = 14;
const DAY_MS: i64 = 86_400_000;
/// A failure from before this is no news. One that was told of lasts until a run ends well.
const RUNS_SINCE: &str = "-7 days";
const DATA_SINCE_MS: i64 = 7 * DAY_MS;
/// A server that was busy or restarted starts a little later; more than this is late.
const LATE_MS: i64 = 5 * 60_000;

/// What a look at the node says.
#[derive(Default)]
pub struct Seen {
    pub found: Vec<Found>,
    /// What could not be looked at.
    pub unknown: HashSet<Kind>,
    pub audit_seen: Option<i64>,
}

impl Seen {
    fn take(&mut self, kinds: &[Kind], found: Result<Vec<Found>>) {
        match found {
            Ok(found) => self.found.extend(found),
            Err(e) => {
                tracing::warn!(
                    "alerts: {} could not be looked at: {e:#}",
                    kinds[0].as_str()
                );
                self.unknown.extend(kinds);
            }
        }
    }
}

/// `open`: the keys of what is known to be wrong.
pub fn all(watcher: &Watcher, open: &HashSet<String>, now_ms: i64) -> Seen {
    use Kind::*;
    let db = &watcher.db;
    let mut seen = Seen::default();
    seen.take(&[ServiceDown, ServiceWeak], running_services(db));
    seen.take(
        &[
            SlaSlow,
            SlaErrors,
            SlaTimeouts,
            SlaCallsWarn,
            SlaCallsLimit,
            SlaFull,
        ],
        limits(db),
    );
    seen.take(&[NodeLost], lost_nodes(watcher));
    seen.take(&[CertificateEnds], certificate(now_ms));
    seen.take(&[DiskFull], Ok(full_disks(open)));
    seen.take(&[StorageDown], storage(db));
    seen.take(&[DiskTrouble], disks(db));
    seen.take(&[FlowFailed], flows(db, open));
    seen.take(&[DataOdd], odd_data(db, open, now_ms));
    seen.take(
        &[ScheduleFailed, ScheduleSkipped, ScheduleLate],
        schedules(watcher, open),
    );
    seen.take(&[ProcessStuck], processes(db));
    seen.take(&[MailStuck], letters(db, now_ms));
    seen.take(&[GuessingAccount, GuessingAddress], guessing(db, open));
    match events(db) {
        Ok((found, last)) => {
            seen.found.extend(found);
            seen.audit_seen = last;
        }
        Err(e) => tracing::warn!("alerts: the log of events could not be read: {e:#}"),
    }
    seen
}

fn running_services(db: &DbPool) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    for service in services::list_all(&*db.read()?)? {
        // A paused one was stopped by a person.
        let kind = match service.status {
            _ if service.paused => continue,
            ServiceStatus::Failed | ServiceStatus::Interrupted => Kind::ServiceDown,
            ServiceStatus::Degraded => Kind::ServiceWeak,
            _ => continue,
        };
        let said = service.health_last_err.or(service.progress_message);
        let params = [
            ("name", service.display_name),
            ("detail", words::detail(said.as_deref().unwrap_or_default())),
        ];
        found.push(Found::new(kind, service.id.to_string(), &params));
    }
    Ok(found)
}

/// Services and flows outside the limits an administrator gave them.
fn limits(db: &DbPool) -> Result<Vec<Found>> {
    let breaches = breach::open_breaches(db)?;
    let conn = db.read()?;
    let mut names = conn.prepare_cached("SELECT name FROM flows WHERE id = ?1")?;
    let mut found = Vec::new();
    for breach in breaches {
        let kind = match breach.kind {
            BreachKind::Latency => Kind::SlaSlow,
            BreachKind::Errors => Kind::SlaErrors,
            BreachKind::Timeouts => Kind::SlaTimeouts,
            BreachKind::CallsWarn => Kind::SlaCallsWarn,
            BreachKind::CallsLimit => Kind::SlaCallsLimit,
            BreachKind::ConcurrencySaturated => Kind::SlaFull,
        };
        let name: Option<String> = names
            .query_row([&breach.target_id], |row| row.get(0))
            .optional()?;
        let limit = breach
            .call_limit
            .map(|limit| limit as f64)
            .unwrap_or(breach.threshold);
        let params = [
            ("name", name.unwrap_or_else(|| breach.target_id.clone())),
            ("value", format!("{:.0}", breach.peak_value)),
            ("limit", format!("{limit:.0}")),
        ];
        let subject = format!("{}:{}", breach.org_id, breach.target_id);
        found.push(Found::new(kind, subject, &params));
    }
    Ok(found)
}

/// Told by the node with the lowest id among those that see each other, so one
/// lost node is one letter. A phone comes and goes and is nobody's trouble.
fn lost_nodes(watcher: &Watcher) -> Result<Vec<Found>> {
    let here = |id: &str| {
        let peer = watcher.peers.get(id);
        peer.is_some_and(|peer| {
            peer.quic_connected || ["connected", "reachable"].contains(&peer.status.as_str())
        })
    };
    let nodes = repository::list_trusted_nodes(&watcher.db)?;
    let others = nodes.iter().filter(|node| node.node_id != watcher.node_id);
    let (present, lost): (Vec<_>, Vec<_>) = others.partition(|node| here(&node.node_id));
    if present.iter().any(|node| node.node_id < watcher.node_id) {
        return Ok(Vec::new());
    }
    let is_phone = |id: &str| {
        let peer = watcher.peers.get(id);
        peer.is_some_and(|peer| ["android", "ios"].contains(&peer.platform.as_str()))
    };
    Ok(lost
        .iter()
        .filter(|node| !is_phone(&node.node_id))
        .map(|node| {
            let name = if node.hostname.is_empty() {
                node.node_id.chars().take(12).collect()
            } else {
                node.hostname.clone()
            };
            Found::new(Kind::NodeLost, &node.node_id, &[("name", name)])
        })
        .collect())
}

/// The certificate an administrator put in. The program renews its own by itself.
fn certificate(now_ms: i64) -> Result<Vec<Found>> {
    let certificate = crate::api::tls_store::node().describe()?;
    let ends = certificate.not_after_ms;
    if certificate.automatic || ends - now_ms > CERTIFICATE_DAYS * DAY_MS {
        return Ok(Vec::new());
    }
    let params = [("date_ms", ends.to_string())];
    Ok(vec![Found::new(Kind::CertificateEnds, "console", &params)])
}

/// Every disk the program keeps something on, once.
fn full_disks(open: &HashSet<String>) -> Vec<Found> {
    let mut places = vec![crate::paths::tentaflow_home().to_path_buf()];
    let categories = crate::paths::ALL_STORAGE_CATEGORIES;
    places.extend(categories.map(crate::paths::category_dir));
    let mut known = BTreeSet::new();
    let mut found = Vec::new();
    for place in places {
        let Some((total, free)) = crate::services::storage_admin::disk_space(&place) else {
            continue;
        };
        if total == 0 || !known.insert(disk_of(&place)) {
            continue;
        }
        let place = place.to_string_lossy().to_string();
        let percent = (total.saturating_sub(free)) as f64 / total as f64 * 100.0;
        if let Some(full) = full_disk(open, &place, percent, free) {
            found.push(full);
        }
    }
    found
}

fn full_disk(open: &HashSet<String>, place: &str, percent: f64, free: u64) -> Option<Found> {
    let params = [
        ("name", place.to_string()),
        ("percent", format!("{:.0}", percent.floor())),
        ("free", words::size(free)),
    ];
    let full = Found::new(Kind::DiskFull, place, &params);
    let limit = if open.contains(&full.key()) {
        FREE_AGAIN_PERCENT
    } else {
        FULL_PERCENT
    };
    (percent >= limit).then_some(full)
}

/// What tells two disks apart.
#[cfg(unix)]
fn disk_of(place: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    // A folder that is not there yet will be on the disk of the nearest one above it.
    let there = place
        .ancestors()
        .find_map(|path| std::fs::metadata(path).ok());
    there
        .map(|metadata| metadata.dev().to_string())
        .unwrap_or_default()
}

#[cfg(not(unix))]
fn disk_of(place: &Path) -> String {
    let first = place.components().next();
    first
        .map(|part| part.as_os_str().to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Storages that should run here and do not.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn storage(db: &DbPool) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    for instance in repository::s3::s3_installed_instances(db)? {
        let Some(problem) = crate::s3::last_error(&instance) else {
            continue;
        };
        if crate::s3::running(&instance).is_none() {
            let params = [
                ("name", storage_name(db, &instance)?),
                ("detail", words::detail(&problem)),
            ];
            found.push(Found::new(Kind::StorageDown, instance, &params));
        }
    }
    Ok(found)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn storage(_: &DbPool) -> Result<Vec<Found>> {
    Ok(Vec::new())
}

fn storage_name(db: &DbPool, instance: &str) -> Result<String> {
    let sql = "SELECT COALESCE(NULLIF(display_name, ''), name) FROM addons WHERE addon_id = ?1";
    let name = db
        .read()?
        .query_row(sql, [instance], |row| row.get(0))
        .optional()?;
    Ok(name.unwrap_or_else(|| instance.to_string()))
}

/// What the module of disks and shares is alarmed by.
fn disks(db: &DbPool) -> Result<Vec<Found>> {
    use crate::tentanas;
    let Some((addon, true)) = repository::get_package_instance(db, tentanas::PACKAGE_ID)? else {
        return Ok(Vec::new());
    };
    let pool = tentanas::open_db(db, crate::services::org::DEFAULT_ORG_ID, &addon)?;
    let alerts = tentanas::db::list_alerts(&pool, true)?;
    Ok(alerts
        .into_iter()
        .filter(|alert| ["warning", "critical"].contains(&alert.severity.as_str()))
        .map(|alert| {
            let params = [
                ("name", words::detail(&alert.title)),
                ("detail", words::detail(&alert.detail)),
            ];
            Found::new(Kind::DiskTrouble, alert.alert_id, &params)
        })
        .collect())
}

/// Flows whose last run failed. Who talks to a flow on a screen saw it fail and
/// needs no letter.
fn flows(db: &DbPool, open: &HashSet<String>) -> Result<Vec<Found>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare_cached(
        "SELECT f.id, f.name, e.started_at >= datetime('now', ?1) FROM flows f \
         JOIN flow_executions e ON e.id = ( \
             SELECT MAX(r.id) FROM flow_executions r \
             WHERE r.flow_id = f.id AND r.parent_execution_id IS NULL \
               AND r.status IN ('completed', 'success', 'error') \
               AND COALESCE(r.origin, '') NOT IN ('chat', 'dashboard', 'code_studio')) \
         WHERE e.status = 'error'",
    )?;
    let found = stmt.query_map([RUNS_SINCE], |row| {
        let (id, name): (String, String) = (row.get(0)?, row.get(1)?);
        Ok((
            Found::new(Kind::FlowFailed, id, &[("name", name)]),
            row.get(2)?,
        ))
    })?;
    news(found.collect::<rusqlite::Result<_>>()?, open)
}

/// Flows whose last run brought data that is not as usual.
fn odd_data(db: &DbPool, open: &HashSet<String>, now_ms: i64) -> Result<Vec<Found>> {
    let found = data_watch::store::odd(db)?.into_iter().map(|odd| {
        let params = [
            ("name", odd.flow),
            ("remarks", serde_json::to_string(&odd.remarks)?),
        ];
        let subject = format!("{}/{}", odd.flow_id, odd.node_id);
        let recent = now_ms - odd.at_ms < DATA_SINCE_MS;
        Ok((Found::new(Kind::DataOdd, subject, &params), recent))
    });
    news(found.collect::<Result<_>>()?, open)
}

/// What is recent, and what is not but was told of and has not changed since.
fn news(found: Vec<(Found, bool)>, open: &HashSet<String>) -> Result<Vec<Found>> {
    Ok(found
        .into_iter()
        .filter(|(found, recent)| *recent || open.contains(&found.key()))
        .map(|(found, _)| found)
        .collect())
}

/// Schedules of this server whose last start failed, was left out or came late. A flow
/// that started and ended with an error is told of by `flows`. Nobody planned the jobs
/// the program makes for itself.
fn schedules(watcher: &Watcher, open: &HashSet<String>) -> Result<Vec<Found>> {
    let conn = watcher.db.read()?;
    let mut stmt = conn.prepare_cached(
        "SELECT j.id, j.name, j.schedule_kind, r.status, r.scheduled_for, \
                COALESCE(r.started_at, r.scheduled_for), \
                j.target_type = 'flow' AND EXISTS ( \
                    SELECT 1 FROM flow_executions e \
                    WHERE e.flow_id = j.target_action_id AND e.status = 'error' \
                      AND e.started_at >= datetime(r.started_at)), \
                datetime(r.scheduled_for) >= datetime('now', ?2) \
         FROM scheduled_jobs j \
         JOIN scheduled_runs r ON r.rowid = ( \
             SELECT MAX(x.rowid) FROM scheduled_runs x \
             WHERE x.job_id = j.id AND x.status <> 'running') \
         WHERE j.node_id = ?1 AND COALESCE(j.created_by_user_id, '') <> ?3 \
           AND (j.enabled = 1 OR j.schedule_kind = 'once')",
    )?;
    let system = crate::scheduler::store::SYSTEM;
    let mut rows = stmt.query(params![watcher.node_id, RUNS_SINCE, system])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let (id, name, rule, status): (String, String, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
        let (planned, started) = (instant(row.get(4)?)?, instant(row.get(5)?)?);
        let (flow_told, recent): (bool, bool) = (row.get(6)?, row.get(7)?);
        let params = [
            ("name", name),
            ("planned_ms", planned.to_string()),
            ("started_ms", started.to_string()),
        ];
        let mut is = |kind: Kind| found.push((Found::new(kind, &id, &params), recent));
        match status.as_str() {
            "skipped" => is(Kind::ScheduleSkipped),
            "failed" if flow_told => {}
            "failed" | "timeout" | "interrupted" => is(Kind::ScheduleFailed),
            _ => {}
        }
        // What starts every so often has started again by the time anybody reads of it.
        if rule != "interval" && started - planned > LATE_MS {
            is(Kind::ScheduleLate);
        }
    }
    news(found, open)
}

fn instant(text: String) -> Result<i64> {
    Ok(chrono::DateTime::parse_from_rfc3339(&text)?.timestamp_millis())
}

/// Processes with cases that wait for somebody to repair them.
fn processes(db: &DbPool) -> Result<Vec<Found>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare_cached(
        "SELECT d.definition_id, d.name, COUNT(DISTINCT i.instance_id) \
         FROM bpmn_incidents x \
         JOIN bpmn_instances i ON i.instance_id = x.instance_id \
         JOIN bpmn_definitions d ON d.definition_id = i.definition_id \
         WHERE x.resolved_at_ms IS NULL AND i.status = 'incident' \
         GROUP BY d.definition_id",
    )?;
    let found = stmt.query_map([], |row| {
        let (id, name, count): (String, String, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let params = [("name", name), ("count", count.to_string())];
        Ok(Found::new(Kind::ProcessStuck, id, &params))
    })?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

/// Letters of flows and processes the mail server does not take.
fn letters(db: &DbPool, now_ms: i64) -> Result<Vec<Found>> {
    let stuck = outbox::stuck(db, now_ms)?;
    let found = stuck.map(|(count, said)| {
        let params = [
            ("count", count.to_string()),
            ("detail", words::detail(&said)),
        ];
        Found::new(Kind::MailStuck, "flows", &params)
    });
    Ok(found.into_iter().collect())
}

/// Accounts and addresses somebody tries passwords or keys on. The log has one
/// entry for many attempts alike, with their number (`audit::repeats`).
fn guessing(db: &DbPool, open: &HashSet<String>) -> Result<Vec<Found>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare_cached(
        "SELECT COALESCE(ip_address, ''), \
                CASE WHEN action IN ('user.login_failed', 'sso.login_refused') \
                          AND resource_type = 'user' \
                     THEN COALESCE(json_extract(details, '$.name'), '') ELSE '' END, \
                SUM(COALESCE(json_extract(details, '$.count'), 1)) \
         FROM audit_log \
         WHERE timestamp >= datetime('now', ?1) \
           AND action IN ('user.login_failed', 'sso.login_refused', 'apikey.refused', \
                          's3.login_failed') \
         GROUP BY 1, 2",
    )?;
    let rows = stmt.query_map([GUESSES_WITHIN], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    let rows: Vec<(String, String, i64)> = rows.collect::<rusqlite::Result<_>>()?;
    // What was told of is over when nobody tries any more.
    let is_guessing = |kind: Kind, name: &str, count: i64| {
        count >= GUESSES || open.contains(&Found::new(kind, name, &[]).key())
    };
    let mut accounts: BTreeMap<&str, i64> = BTreeMap::new();
    for (_, account, count) in rows.iter().filter(|(_, account, _)| !account.is_empty()) {
        *accounts.entry(account).or_default() += count;
    }
    accounts.retain(|name, count| is_guessing(Kind::GuessingAccount, name, *count));
    // What is told as an attempt on an account is not told again as its address.
    let mut addresses: BTreeMap<&str, i64> = BTreeMap::new();
    for (address, account, count) in &rows {
        if !address.is_empty() && !accounts.contains_key(account.as_str()) {
            *addresses.entry(address).or_default() += count;
        }
    }
    addresses.retain(|name, count| is_guessing(Kind::GuessingAddress, name, *count));
    let as_found = |kind: Kind| {
        move |(name, count): (&str, i64)| {
            Found::new(
                kind,
                name,
                &[("name", name.to_string()), ("count", count.to_string())],
            )
        }
    };
    let mut found: Vec<Found> = accounts
        .into_iter()
        .map(as_found(Kind::GuessingAccount))
        .collect();
    found.extend(addresses.into_iter().map(as_found(Kind::GuessingAddress)));
    Ok(found)
}

/// What the log of events got since the last look that an administrator should
/// know of, and how far it was read.
fn events(db: &DbPool) -> Result<(Vec<Found>, Option<i64>)> {
    let after = store::audit_seen(db)?;
    let conn = db.read()?;
    let last: i64 = conn.query_row("SELECT COALESCE(MAX(id), 0) FROM audit_log", [], |row| {
        row.get(0)
    })?;
    if last <= after {
        return Ok((Vec::new(), None));
    }
    let mut stmt = conn.prepare_cached(
        "SELECT a.id, a.action, COALESCE(a.details, '{}'), COALESCE(u.username, 'system'), \
                COALESCE(a.addon_id, '') \
         FROM audit_log a LEFT JOIN user_accounts u ON u.id = a.user_id \
         WHERE a.id > ?1 AND a.id <= ?2 \
           AND a.action IN ('iam.user.create', 'iam.user.role', 'iam.user.second_factor_clear', \
                            'takeout.start', 's3.quota.threshold')",
    )?;
    let rows = stmt.query_map(params![after, last], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (id, action, details, by, module): (i64, String, String, String, String) = row?;
        let details: serde_json::Value = serde_json::from_str(&details).unwrap_or_default();
        let said = |name: &str| details[name].as_str().unwrap_or_default().to_string();
        let event = match action.as_str() {
            "iam.user.create" | "iam.user.role" => {
                let role = details["role"].as_str().or(details["role"]["to"].as_str());
                if role != Some(crate::auth::ready_roles::ADMINISTRATOR.key) {
                    continue;
                }
                let params = [("name", said("username")), ("by", by)];
                Found::new(Kind::NewAdministrator, id.to_string(), &params)
            }
            "iam.user.second_factor_clear" => {
                let params = [("name", said("username")), ("by", by)];
                Found::new(Kind::CodeTakenOff, id.to_string(), &params)
            }
            "takeout.start" => {
                let params = [("name", said("folder")), ("by", by)];
                Found::new(Kind::DataTakenOut, id.to_string(), &params)
            }
            _ => {
                let bucket = said("scope")
                    .strip_prefix("bucket:")
                    .unwrap_or_default()
                    .to_string();
                let percent = details["percent"].to_string();
                let params = [
                    ("name", bucket),
                    ("storage", storage_name(db, &module)?),
                    ("percent", percent),
                ];
                Found::new(Kind::StorageQuota, id.to_string(), &params)
            }
        };
        found.push(event);
    }
    Ok((found, Some(last)))
}
