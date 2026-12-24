// ===== File: db/repository/external_services.rs - rows of the external service list =====
//
// `external_services` is replicated configuration (`core.external_service`,
// the whole row as JSON) without a secret anywhere on it. The files a SOAP
// service is called by lie apart, in `external_service_files`: they may be
// megabytes and hardly anybody reads them. They travel with the row.
// `external_service_secrets` never goes through the ledger: it travels sealed
// for each recipient over `SharedSecretsSync`.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::OptionalExtension;

use super::*;

/// Resource type of the grants in `resource_permissions`.
pub const RESOURCE_TYPE: &str = "external_service";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExternalServiceRepoError {
    #[error("a service with this name already exists")]
    NameTaken,
    #[error("the service does not exist")]
    NotFound,
    /// The stored row is not at the `updated_at_ms` the caller read.
    #[error("the service was changed meanwhile")]
    Changed,
    #[error("the id belongs to a service of another organization")]
    IdTaken,
}

/// One row of `external_services`. There is deliberately no secret field.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DbExternalService {
    pub service_id: String,
    pub org_id: String,
    /// `rest` or `soap`; another kind of service gets its own value.
    pub kind: String,
    pub config_json: String,
    #[serde(default)]
    pub created_by: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// A service with its files, as it is written and as it travels to another
/// node. `None` means it has none, not that they are unknown.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ServiceWithFiles {
    #[serde(flatten)]
    pub service: DbExternalService,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<String>,
}

const COLUMNS: &str =
    "service_id, org_id, kind, config_json, created_by, created_at_ms, updated_at_ms";

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DbExternalService> {
    Ok(DbExternalService {
        service_id: row.get(0)?,
        org_id: row.get(1)?,
        kind: row.get(2)?,
        config_json: row.get(3)?,
        created_by: row.get(4)?,
        created_at_ms: row.get(5)?,
        updated_at_ms: row.get(6)?,
    })
}

/// A stored secret. `encrypted_value` is `None` for a cleared one, which keeps
/// its version so an older value from another node does not come back.
#[derive(Clone)]
pub struct DbExternalServiceSecret {
    pub service_id: String,
    pub name: String,
    /// Where the secret is sent to; a service that points elsewhere has none.
    pub place: String,
    pub encrypted_value: Option<String>,
    pub hlc: crate::sync::ledger::HybridLogicalTimestamp,
    pub updated_by: Option<String>,
}

/// What a save does with the stored secret of the service.
pub enum SecretChange {
    Keep,
    Set {
        name: &'static str,
        place: String,
        encrypted: String,
    },
    Clear,
}

pub struct Actor<'a> {
    pub user_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
}

fn capture_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &ServiceWithFiles,
    action: crate::sync::runtime::SqlWriteAction,
) -> Result<()> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "row_json".to_string(),
        field_string(&serde_json::to_string(row)?),
    );
    record_core_capture_for_org_tx(
        tx,
        crate::sync::core_registry::CoreSyncResourceKind::ExternalService,
        &row.service.org_id,
        row.service.service_id.clone(),
        action,
        fields,
        None,
    )?;
    Ok(())
}

/// Writes every row to the ledger again, after the ledger was emptied.
pub(super) fn reseed_tx(tx: &rusqlite::Transaction<'_>) -> Result<usize> {
    let rows = {
        let mut stmt = tx.prepare(&format!(
            "SELECT {COLUMNS} FROM external_services ORDER BY service_id"
        ))?;
        let rows = stmt
            .query_map([], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let count = rows.len();
    for service in rows {
        let row = ServiceWithFiles {
            files: files_conn(tx, &service.service_id)?,
            service,
        };
        capture_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Insert)?;
    }
    Ok(count)
}

pub fn list(pool: &DbPool, org_id: &str) -> Result<Vec<DbExternalService>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM external_services WHERE org_id = ?1 ORDER BY service_id"
    ))?;
    let rows = stmt
        .query_map([org_id], map_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn get(pool: &DbPool, org_id: &str, service_id: &str) -> Result<Option<DbExternalService>> {
    let conn = acquire_read(pool)?;
    get_conn(&conn, org_id, service_id)
}

pub(crate) fn get_conn(
    conn: &rusqlite::Connection,
    org_id: &str,
    service_id: &str,
) -> Result<Option<DbExternalService>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM external_services WHERE org_id = ?1 AND service_id = ?2"
            ),
            [org_id, service_id],
            map_row,
        )
        .optional()?)
}

/// The packed files that describe a SOAP service.
pub fn files(pool: &DbPool, service_id: &str) -> Result<Option<String>> {
    files_conn(&*acquire_read(pool)?, service_id)
}

fn files_conn(conn: &rusqlite::Connection, service_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT files FROM external_service_files WHERE service_id = ?1",
            [service_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// In any organization. An id brought from another server may be one of them.
fn id_exists(conn: &rusqlite::Connection, service_id: &str) -> Result<bool> {
    let mut stmt = conn.prepare("SELECT 1 FROM external_services WHERE service_id = ?1")?;
    Ok(stmt.exists([service_id])?)
}

/// Writes the service as it is given, with its files (a save and the ledger
/// materializer).
pub(crate) fn upsert_tx(tx: &rusqlite::Transaction<'_>, given: &ServiceWithFiles) -> Result<()> {
    let row = &given.service;
    tx.execute(
        &format!(
            "INSERT INTO external_services ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7) \
             ON CONFLICT(service_id) DO UPDATE SET kind = excluded.kind, \
             config_json = excluded.config_json, updated_at_ms = excluded.updated_at_ms"
        ),
        rusqlite::params![
            row.service_id,
            row.org_id,
            row.kind,
            row.config_json,
            row.created_by,
            row.created_at_ms,
            row.updated_at_ms,
        ],
    )?;
    match &given.files {
        Some(files) => tx.execute(
            "INSERT INTO external_service_files (service_id, files) VALUES (?1,?2) \
             ON CONFLICT(service_id) DO UPDATE SET files = excluded.files",
            [&row.service_id, files],
        )?,
        None => tx.execute(
            "DELETE FROM external_service_files WHERE service_id = ?1",
            [&row.service_id],
        )?,
    };
    Ok(())
}

/// Creates the row, or replaces its configuration while it still is at
/// `expected_updated_at_ms`. The secret and the audit entry commit with it.
/// `name_taken` looks at the other services of the organization.
pub fn save(
    pool: &DbPool,
    mut given: ServiceWithFiles,
    expected_updated_at_ms: Option<i64>,
    secret: SecretChange,
    audit_details: &str,
    actor: &Actor<'_>,
    name_taken: impl Fn(&DbExternalService) -> bool,
) -> Result<DbExternalService> {
    with_writer_tx(pool, |tx| {
        let row = &mut given.service;
        erasures::refuse_if_deleted_tx(tx, &row.org_id)?;
        let now = crate::bus::now_ms();
        let stored = get_conn(tx, &row.org_id, &row.service_id)?;
        let action = match (&stored, expected_updated_at_ms) {
            (None, None) if id_exists(tx, &row.service_id)? => {
                return Err(ExternalServiceRepoError::IdTaken.into())
            }
            (None, None) => {
                row.created_at_ms = now;
                row.updated_at_ms = now;
                row.created_by = actor.user_id.map(str::to_string);
                "external_service.create"
            }
            (Some(stored), Some(expected)) if stored.updated_at_ms == expected => {
                row.created_at_ms = stored.created_at_ms;
                row.created_by = stored.created_by.clone();
                row.updated_at_ms = now.max(stored.updated_at_ms + 1);
                "external_service.update"
            }
            (Some(_), _) => return Err(ExternalServiceRepoError::Changed.into()),
            (None, Some(_)) => return Err(ExternalServiceRepoError::NotFound.into()),
        };
        let taken = {
            let mut stmt = tx.prepare(&format!(
                "SELECT {COLUMNS} FROM external_services WHERE org_id = ?1 AND service_id <> ?2"
            ))?;
            let others = stmt
                .query_map([&row.org_id, &row.service_id], map_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            others.iter().any(&name_taken)
        };
        if taken {
            return Err(ExternalServiceRepoError::NameTaken.into());
        }
        upsert_tx(tx, &given)?;
        capture_tx(tx, &given, crate::sync::runtime::SqlWriteAction::Update)?;
        let row = &given.service;
        match &secret {
            SecretChange::Keep => {}
            SecretChange::Set {
                name,
                place,
                encrypted,
            } => {
                clear_secrets_tx(tx, &row.service_id, Some(name), actor)?;
                write_secret_tx(tx, &row.service_id, name, place, Some(encrypted), actor)?;
            }
            SecretChange::Clear => clear_secrets_tx(tx, &row.service_id, None, actor)?,
        }
        log_audit_tx(
            tx,
            actor.user_id,
            None,
            action,
            Some(&format!("{RESOURCE_TYPE}:{}", row.service_id)),
            Some(audit_details),
            None,
            actor.node_id,
        )?;
        Ok(row.clone())
    })
}

/// Clears every stored secret of the service but `keep`: a changed login
/// method must not leave the previous password behind.
fn clear_secrets_tx(
    tx: &rusqlite::Transaction<'_>,
    service_id: &str,
    keep: Option<&str>,
    actor: &Actor<'_>,
) -> Result<()> {
    let names: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT name FROM external_service_secrets \
             WHERE service_id = ?1 AND encrypted_value IS NOT NULL",
        )?;
        let names = stmt
            .query_map([service_id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        names
    };
    for name in names.iter().filter(|name| Some(name.as_str()) != keep) {
        write_secret_tx(tx, service_id, name, "", None, actor)?;
    }
    Ok(())
}

/// A write of this node is stamped above whatever version is held, so a
/// deliberate change is never lost to a peer with a clock ahead of this one.
fn write_secret_tx(
    tx: &rusqlite::Transaction<'_>,
    service_id: &str,
    name: &str,
    place: &str,
    encrypted: Option<&str>,
    actor: &Actor<'_>,
) -> Result<()> {
    let mut hlc = crate::sync::runtime::core_hlc_now();
    if let Some(held) = held_hlc(tx, service_id, name)? {
        if held >= hlc {
            hlc.wall_time_ms = held.wall_time_ms;
            hlc.logical = held.logical.saturating_add(1);
        }
    }
    upsert_secret(
        tx,
        &DbExternalServiceSecret {
            service_id: service_id.to_string(),
            name: name.to_string(),
            place: place.to_string(),
            encrypted_value: encrypted.map(str::to_string),
            hlc,
            updated_by: actor.user_id.map(str::to_string),
        },
    )
}

fn held_hlc(
    conn: &rusqlite::Connection,
    service_id: &str,
    name: &str,
) -> Result<Option<crate::sync::ledger::HybridLogicalTimestamp>> {
    Ok(conn
        .query_row(
            "SELECT hlc_wall_ms, hlc_logical, hlc_node FROM external_service_secrets \
             WHERE service_id = ?1 AND name = ?2",
            [service_id, name],
            |r| {
                Ok(crate::sync::ledger::HybridLogicalTimestamp {
                    wall_time_ms: r.get(0)?,
                    logical: r.get::<_, i64>(1)? as u32,
                    node_id: r.get(2)?,
                })
            },
        )
        .optional()?)
}

fn upsert_secret(conn: &rusqlite::Connection, secret: &DbExternalServiceSecret) -> Result<()> {
    conn.execute(
        "INSERT INTO external_service_secrets \
         (service_id, name, place, encrypted_value, hlc_wall_ms, hlc_logical, hlc_node, updated_by) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8) \
         ON CONFLICT(service_id, name) DO UPDATE SET \
         place = excluded.place, encrypted_value = excluded.encrypted_value, \
         hlc_wall_ms = excluded.hlc_wall_ms, hlc_logical = excluded.hlc_logical, \
         hlc_node = excluded.hlc_node, updated_by = excluded.updated_by",
        rusqlite::params![
            secret.service_id,
            secret.name,
            secret.place,
            secret.encrypted_value,
            secret.hlc.wall_time_ms,
            secret.hlc.logical as i64,
            secret.hlc.node_id,
            secret.updated_by,
        ],
    )?;
    Ok(())
}

/// Takes a secret from another node when it is newer than the held one and the
/// service is known here. Returns whether it was stored.
pub fn adopt_secret(pool: &DbPool, secret: &DbExternalServiceSecret) -> Result<bool> {
    with_writer_tx(pool, |tx| {
        let known: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM external_services WHERE service_id = ?1)",
            [&secret.service_id],
            |r| r.get(0),
        )?;
        let newer =
            held_hlc(tx, &secret.service_id, &secret.name)?.is_none_or(|held| held < secret.hlc);
        if known && newer {
            upsert_secret(tx, secret)?;
        }
        Ok(known && newer)
    })
}

fn map_secret(row: &rusqlite::Row<'_>) -> rusqlite::Result<DbExternalServiceSecret> {
    Ok(DbExternalServiceSecret {
        service_id: row.get(0)?,
        name: row.get(1)?,
        place: row.get(2)?,
        encrypted_value: row.get(3)?,
        hlc: crate::sync::ledger::HybridLogicalTimestamp {
            wall_time_ms: row.get(4)?,
            logical: row.get::<_, i64>(5)? as u32,
            node_id: row.get(6)?,
        },
        updated_by: row.get(7)?,
    })
}

const SECRET_COLUMNS: &str =
    "service_id, name, place, encrypted_value, hlc_wall_ms, hlc_logical, hlc_node, updated_by";

pub fn secret(
    pool: &DbPool,
    service_id: &str,
    name: &str,
) -> Result<Option<DbExternalServiceSecret>> {
    let conn = acquire_read(pool)?;
    Ok(conn
        .query_row(
            &format!(
                "SELECT {SECRET_COLUMNS} FROM external_service_secrets \
                 WHERE service_id = ?1 AND name = ?2"
            ),
            [service_id, name],
            map_secret,
        )
        .optional()?)
}

/// Every secret on this node, cleared ones included, for the sealed sync.
pub fn secrets_all(pool: &DbPool) -> Result<Vec<DbExternalServiceSecret>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {SECRET_COLUMNS} FROM external_service_secrets ORDER BY service_id, name"
    ))?;
    let rows = stmt
        .query_map([], map_secret)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Deletes the row, its secrets and the grants for it.
pub fn delete(pool: &DbPool, org_id: &str, service_id: &str, actor: &Actor<'_>) -> Result<bool> {
    with_writer_tx(pool, |tx| {
        let Some(service) = get_conn(tx, org_id, service_id)? else {
            return Ok(false);
        };
        let row = ServiceWithFiles {
            service,
            files: None,
        };
        remove_tx(tx, service_id)?;
        resource_permissions::delete_resource_tx(tx, RESOURCE_TYPE, service_id)?;
        capture_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Delete)?;
        log_audit_tx(
            tx,
            actor.user_id,
            None,
            "external_service.delete",
            Some(&format!("{RESOURCE_TYPE}:{service_id}")),
            None,
            None,
            actor.node_id,
        )?;
        Ok(true)
    })
}

/// Removes the row with its secrets, without a capture (the materializer and
/// the deletion of an organization). Its files go with it, by their key.
pub(crate) fn remove_tx(tx: &rusqlite::Transaction<'_>, service_id: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM external_service_secrets WHERE service_id = ?1",
        [service_id],
    )?;
    tx.execute(
        "DELETE FROM external_services WHERE service_id = ?1",
        [service_id],
    )?;
    Ok(())
}

/// Removes everything this node has of the services of a deleted organization,
/// without a capture.
pub(crate) fn remove_org_tx(tx: &rusqlite::Transaction<'_>, org_id: &str) -> Result<()> {
    const OF_ORG: &str = "IN (SELECT service_id FROM external_services WHERE org_id = ?1)";
    tx.execute(
        &format!("DELETE FROM external_service_secrets WHERE service_id {OF_ORG}"),
        [org_id],
    )?;
    tx.execute(
        &format!(
            "DELETE FROM resource_permissions \
             WHERE resource_type = '{RESOURCE_TYPE}' AND resource_id {OF_ORG}"
        ),
        [org_id],
    )?;
    tx.execute("DELETE FROM external_waits WHERE org_id = ?1", [org_id])?;
    tx.execute("DELETE FROM external_services WHERE org_id = ?1", [org_id])?;
    Ok(())
}
