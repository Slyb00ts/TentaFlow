// ============ File: services/org/repo.rs - DB layer for org/role/membership ============
//
// Pure CRUD over the three multi-tenant tables seeded by migration v32:
//   * organizations          - tenant root, one row per tenant
//   * roles                  - five preseed roles + future custom roles
//   * org_memberships        - many-to-many (user, org) → role assignment
//
// Timestamps are UTC ISO-8601 ("YYYY-MM-DDTHH:MM:SSZ"). Org IDs and role IDs
// are UUIDv4 strings minted at create time; the `org-default` row is the
// single hard-coded id (matches `DEFAULT_ORG_ID` in mod.rs) so migration
// backfills can target it.

use rusqlite::{params, OptionalExtension};
use std::collections::BTreeMap;

use super::error::{OrgError, Result};
use super::{Organization, Role, BUILT_IN_ROLE_IDS};
use crate::compliance::governance::REGISTER_PERMISSIONS;
use crate::db::DbPool;
use crate::sync::resource_id::org_membership_resource_id;

/// The membership column, and the field of its replicated row, that replaces
/// what the role gives out of `REGISTER_PERMISSIONS`. NULL leaves it to the role;
/// an operation without the field says nothing about these rights.
pub(crate) const COMPLIANCE_PERMISSIONS: &str = "compliance_permissions_json";

fn map_db<E: std::fmt::Display>(e: E) -> OrgError {
    OrgError::DbError(e.to_string())
}

fn now_utc() -> String {
    // SQLite's `datetime('now')` returns "YYYY-MM-DD HH:MM:SS"; we use
    // chrono-free formatting via the std `SystemTime` epoch so callers get a
    // proper ISO-8601 with explicit `Z` suffix. Sub-second precision is not
    // useful for org row creation - drop it deliberately.
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem / 60) % 60, rem % 60);
    let (y, mo, d) = days_to_ymd(days as i64);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, mo, d, h, m, s)
}

fn field_string(value: &str) -> crate::sync::ledger::FieldValue {
    crate::sync::ledger::FieldValue::String(value.to_string())
}

fn field_optional_string(value: Option<&str>) -> crate::sync::ledger::FieldValue {
    value
        .map(|v| crate::sync::ledger::FieldValue::String(v.to_string()))
        .unwrap_or(crate::sync::ledger::FieldValue::Null)
}

fn organization_changed_fields(
    name: Option<&str>,
    slug: Option<&str>,
    contact_email: Option<Option<&str>>,
    dpo_contact: Option<Option<&str>>,
    retention_policy_json: Option<Option<&str>>,
    status: Option<&str>,
) -> BTreeMap<String, crate::sync::ledger::FieldValue> {
    let mut fields = BTreeMap::new();
    if let Some(value) = name {
        fields.insert("name".to_string(), field_string(value));
    }
    if let Some(value) = slug {
        fields.insert("slug".to_string(), field_string(value));
    }
    if let Some(value) = contact_email {
        fields.insert("contact_email".to_string(), field_optional_string(value));
    }
    if let Some(value) = dpo_contact {
        fields.insert("dpo_contact".to_string(), field_optional_string(value));
    }
    if let Some(value) = retention_policy_json {
        fields.insert(
            "retention_policy_json".to_string(),
            field_optional_string(value),
        );
    }
    if let Some(value) = status {
        fields.insert("status".to_string(), field_string(value));
    }
    fields
}

fn org_membership_changed_fields(
    org_id: &str,
    user_id: &str,
    role_id: Option<&str>,
    granted_by: Option<&str>,
) -> BTreeMap<String, crate::sync::ledger::FieldValue> {
    let mut fields = BTreeMap::new();
    fields.insert("org_id".to_string(), field_string(org_id));
    fields.insert("user_id".to_string(), field_string(user_id));
    if let Some(value) = role_id {
        fields.insert("role_id".to_string(), field_string(value));
    }
    if let Some(value) = granted_by {
        fields.insert("granted_by".to_string(), field_string(value));
    }
    fields
}

fn record_core_capture_tx(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    kind: crate::sync::core_registry::CoreSyncResourceKind,
    resource_id: impl Into<String>,
    action: crate::sync::runtime::SqlWriteAction,
    changed_fields: BTreeMap<String, crate::sync::ledger::FieldValue>,
    actor_user_id: Option<String>,
) -> Result<()> {
    crate::db::repository::record_core_capture_for_org_tx(
        tx,
        kind,
        org_id,
        resource_id,
        action,
        changed_fields,
        actor_user_id,
    )
    .map(|_| ())
    .map_err(map_db)
}

/// Captures a write of a membership for the other nodes. One that decides the
/// member's own compliance rights - sets them, or ends the membership they
/// belong to - takes its place in their order too, which is apart from the row's.
fn record_membership_capture_tx(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    user_id: &str,
    action: crate::sync::runtime::SqlWriteAction,
    fields: BTreeMap<String, crate::sync::ledger::FieldValue>,
    actor_user_id: Option<String>,
) -> Result<()> {
    use crate::sync::core_materializer::{
        write_resource_version, COMPLIANCE_VERSION_RESOURCE_TYPE,
    };
    let id = org_membership_resource_id(org_id, user_id);
    let decides_rights = action == crate::sync::runtime::SqlWriteAction::Delete
        || fields.contains_key(COMPLIANCE_PERMISSIONS);
    let hlc = crate::db::repository::record_core_capture_for_org_tx(
        tx,
        crate::sync::core_registry::CoreSyncResourceKind::OrgMembership,
        org_id,
        id.as_str(),
        action,
        fields,
        actor_user_id,
    )
    .map_err(map_db)?;
    if decides_rights {
        write_resource_version(tx, COMPLIANCE_VERSION_RESOURCE_TYPE, &id, &hlc).map_err(map_db)?;
    }
    crate::db::repository::bump_sync_permission_epoch_with_conn(tx, org_id).map_err(map_db)?;
    Ok(())
}

// Civil-from-days (Howard Hinnant). Computes (year, month, day) from days
// since 1970-01-01. Mirrors the chrono-free helper used elsewhere in the
// codebase to keep this module independent of the chrono / time crate.
fn days_to_ymd(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i32 + (era * 400) as i32;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

pub fn create_organization(
    pool: &DbPool,
    name: &str,
    slug: &str,
    contact_email: Option<&str>,
    dpo_contact: Option<&str>,
    retention_policy_json: Option<&str>,
    _created_by_user_id: Option<&str>,
) -> Result<Organization> {
    let mut conn = pool.write().map_err(|e| OrgError::DbError(e.to_string()))?;
    let tx = conn.transaction().map_err(map_db)?;
    let org_id = uuid::Uuid::new_v4().to_string();
    let created_at = now_utc();

    let res = tx.execute(
        "INSERT INTO organizations (org_id, name, slug, contact_email, dpo_contact, \
            retention_policy_json, status, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7)",
        params![
            org_id,
            name,
            slug,
            contact_email,
            dpo_contact,
            retention_policy_json,
            created_at,
        ],
    );
    match res {
        Ok(_) => {
            crate::compliance::repository::ensure_org_defaults(&tx, &org_id).map_err(map_db)?;
            crate::db::repository::capture_seeded_compliance_defaults(&tx, &org_id)
                .map_err(map_db)?;
            let mut fields = organization_changed_fields(
                Some(name),
                Some(slug),
                Some(contact_email),
                Some(dpo_contact),
                Some(retention_policy_json),
                Some("active"),
            );
            // Every node writes down the time it was made here, not when it arrived.
            fields.insert("created_at".to_string(), field_string(&created_at));
            record_core_capture_tx(
                &tx,
                &org_id,
                crate::sync::core_registry::CoreSyncResourceKind::Organization,
                org_id.clone(),
                crate::sync::runtime::SqlWriteAction::Insert,
                fields,
                _created_by_user_id.map(|id| id.to_string()),
            )?;
            tx.commit().map_err(map_db)?;
            Ok(Organization {
                org_id,
                name: name.to_string(),
                slug: slug.to_string(),
                contact_email: contact_email.map(String::from),
                dpo_contact: dpo_contact.map(String::from),
                retention_policy_json: retention_policy_json.map(String::from),
                status: "active".to_string(),
                created_at,
            })
        }
        Err(rusqlite::Error::SqliteFailure(ref err, ref msg))
            if err.code == rusqlite::ErrorCode::ConstraintViolation
                && msg
                    .as_deref()
                    .map(|m| m.contains("organizations.slug"))
                    .unwrap_or(false) =>
        {
            Err(OrgError::SlugConflict(slug.to_string()))
        }
        Err(e) => Err(map_db(e)),
    }
}

pub fn get_organization(pool: &DbPool, org_id: &str) -> Result<Option<Organization>> {
    let conn = pool.read().map_err(|e| OrgError::DbError(e.to_string()))?;
    conn.query_row(
        "SELECT org_id, name, slug, contact_email, dpo_contact, retention_policy_json, \
                status, created_at \
         FROM organizations WHERE org_id = ?1",
        params![org_id],
        |row| {
            Ok(Organization {
                org_id: row.get(0)?,
                name: row.get(1)?,
                slug: row.get(2)?,
                contact_email: row.get(3)?,
                dpo_contact: row.get(4)?,
                retention_policy_json: row.get(5)?,
                status: row.get(6)?,
                created_at: row.get(7)?,
            })
        },
    )
    .optional()
    .map_err(map_db)
}

pub fn list_organizations(pool: &DbPool, status_filter: Option<&str>) -> Result<Vec<Organization>> {
    let conn = pool.read().map_err(|e| OrgError::DbError(e.to_string()))?;
    let (sql, has_filter) = match status_filter {
        Some(_) => (
            "SELECT org_id, name, slug, contact_email, dpo_contact, retention_policy_json, \
                    status, created_at \
             FROM organizations WHERE status = ?1 ORDER BY created_at ASC, org_id ASC",
            true,
        ),
        None => (
            "SELECT org_id, name, slug, contact_email, dpo_contact, retention_policy_json, \
                    status, created_at \
             FROM organizations ORDER BY created_at ASC, org_id ASC",
            false,
        ),
    };
    let mut stmt = conn.prepare(sql).map_err(map_db)?;
    let mapper = |row: &rusqlite::Row<'_>| {
        Ok(Organization {
            org_id: row.get(0)?,
            name: row.get(1)?,
            slug: row.get(2)?,
            contact_email: row.get(3)?,
            dpo_contact: row.get(4)?,
            retention_policy_json: row.get(5)?,
            status: row.get(6)?,
            created_at: row.get(7)?,
        })
    };
    let iter = if has_filter {
        stmt.query_map(params![status_filter.unwrap()], mapper)
            .map_err(map_db)?
            .collect::<std::result::Result<Vec<_>, _>>()
    } else {
        stmt.query_map([], mapper)
            .map_err(map_db)?
            .collect::<std::result::Result<Vec<_>, _>>()
    };
    iter.map_err(map_db)
}

/// `Ok(false)` for an organization that does not exist or is deleted: a deletion
/// is final.
pub fn update_organization(pool: &DbPool, org_id: &str, patch: &OrgPatch) -> Result<bool> {
    if patch.status.as_deref() == Some("deleted") {
        return Err(OrgError::DeletedByEdit);
    }
    let mut conn = pool.write().map_err(|e| OrgError::DbError(e.to_string()))?;
    let tx = conn.transaction().map_err(map_db)?;

    let mut sets: Vec<String> = Vec::new();
    let mut binds: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(name) = &patch.name {
        sets.push(format!("name = ?{}", binds.len() + 1));
        binds.push(Box::new(name.clone()));
    }
    if let Some(email_patch) = &patch.contact_email {
        sets.push(format!("contact_email = ?{}", binds.len() + 1));
        binds.push(Box::new(email_patch.clone()));
    }
    if let Some(dpo_patch) = &patch.dpo_contact {
        sets.push(format!("dpo_contact = ?{}", binds.len() + 1));
        binds.push(Box::new(dpo_patch.clone()));
    }
    if let Some(rp) = &patch.retention_policy_json {
        sets.push(format!("retention_policy_json = ?{}", binds.len() + 1));
        binds.push(Box::new(rp.clone()));
    }
    if let Some(status) = &patch.status {
        sets.push(format!("status = ?{}", binds.len() + 1));
        binds.push(Box::new(status.clone()));
    }

    if sets.is_empty() {
        // Nothing to update - verify the row exists so callers can distinguish
        // "not found" from "no-op".
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM organizations WHERE org_id = ?1 AND status != 'deleted'",
                params![org_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_db)?;
        return Ok(exists.is_some());
    }

    let sql = format!(
        "UPDATE organizations SET {} WHERE org_id = ?{} AND status != 'deleted'",
        sets.join(", "),
        binds.len() + 1
    );
    binds.push(Box::new(org_id.to_string()));
    let params_dyn: Vec<&dyn rusqlite::ToSql> = binds
        .iter()
        .map(|b| b.as_ref() as &dyn rusqlite::ToSql)
        .collect();
    let n = tx
        .execute(&sql, rusqlite::params_from_iter(params_dyn.iter().copied()))
        .map_err(map_db)?;
    if n > 0 {
        record_core_capture_tx(
            &tx,
            org_id,
            crate::sync::core_registry::CoreSyncResourceKind::Organization,
            org_id.to_string(),
            crate::sync::runtime::SqlWriteAction::Update,
            organization_changed_fields(
                patch.name.as_deref(),
                None,
                patch.contact_email.as_ref().map(|v| v.as_deref()),
                patch.dpo_contact.as_ref().map(|v| v.as_deref()),
                patch.retention_policy_json.as_ref().map(|v| v.as_deref()),
                patch.status.as_deref(),
            ),
            None,
        )?;
    }
    tx.commit().map_err(map_db)?;
    Ok(n > 0)
}

/// Why an organization cannot be deleted yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrgDeletionBlocker {
    /// The one every node starts with; what the nodes keep for themselves is
    /// recorded under it.
    DefaultOrganization,
    /// An S3 instance installed for it. Its buckets and keys never go as a side
    /// effect: removing the instance has rules of its own (a volume with data is
    /// refused), and the administrator goes through them.
    S3Instance { instance_id: String, name: String },
    /// Buckets or access keys recorded for it in an instance of another
    /// organization.
    S3Data { instance_id: String },
    /// Encryption keys of a removed S3 instance of it, kept until somebody
    /// exports and deletes them.
    S3KeptKeys { instance_id: String },
    /// The shared history of the traffic statistics of every organization is
    /// written through a bridge of this one.
    StatisticsBridge { bridge_id: String, name: String },
}

impl std::fmt::Display for OrgDeletionBlocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DefaultOrganization => write!(f, "the default organization cannot be deleted"),
            Self::S3Instance { instance_id, name } => write!(
                f,
                "the S3 instance '{name}' ({instance_id}) belongs to it: remove the instance first"
            ),
            Self::S3Data { instance_id } => write!(
                f,
                "the S3 instance {instance_id} has buckets or access keys of it: delete them first"
            ),
            Self::S3KeptKeys { instance_id } => write!(
                f,
                "the keys of its removed S3 instance {instance_id} are kept: export and delete them first"
            ),
            Self::StatisticsBridge { name, .. } => write!(
                f,
                "the traffic statistics are written through its bridge '{name}': choose another one first"
            ),
        }
    }
}

/// What stands in the way of deleting `org_id`, as far as this node knows. Keys
/// of a removed S3 instance are local to a node, so the preview asks the others
/// too (`dispatch::organizations`).
pub fn organization_deletion_blockers(
    pool: &DbPool,
    org_id: &str,
) -> Result<Vec<OrgDeletionBlocker>> {
    let conn = pool.read().map_err(|e| OrgError::DbError(e.to_string()))?;
    deletion_blockers(&conn, org_id).map_err(map_db)
}

fn deletion_blockers(
    conn: &rusqlite::Connection,
    org_id: &str,
) -> rusqlite::Result<Vec<OrgDeletionBlocker>> {
    use crate::db::repository::s3::{S3_ORG_KEY, S3_PACKAGE_ID};
    let mut blockers = Vec::new();
    if org_id == super::DEFAULT_ORG_ID {
        blockers.push(OrgDeletionBlocker::DefaultOrganization);
    }
    let installed: Vec<(String, String)> = conn
        .prepare(
            "SELECT a.addon_id, COALESCE(NULLIF(a.display_name, ''), a.name) FROM addons a \
             WHERE a.package_id = ?1 AND COALESCE( \
                 (SELECT value FROM addon_config c WHERE c.addon_id = a.addon_id AND c.key = ?2), \
                 ?3) = ?4 ORDER BY a.addon_id",
        )?
        .query_map(
            params![S3_PACKAGE_ID, S3_ORG_KEY, super::DEFAULT_ORG_ID, org_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let holding: Vec<String> = conn
        .prepare(
            "SELECT instance_id FROM s3_buckets WHERE org_id = ?1 \
             UNION SELECT instance_id FROM s3_access_keys WHERE org_id = ?1 ORDER BY 1",
        )?
        .query_map(params![org_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    blockers.extend(
        holding
            .into_iter()
            .filter(|id| !installed.iter().any(|(own, _)| own == id))
            .map(|instance_id| OrgDeletionBlocker::S3Data { instance_id }),
    );
    blockers.extend(
        installed
            .into_iter()
            .map(|(instance_id, name)| OrgDeletionBlocker::S3Instance { instance_id, name }),
    );
    let kept: Vec<String> = conn
        .prepare(
            "SELECT r.instance_id FROM s3_removed_instances r WHERE r.org_id = ?1 \
             AND EXISTS (SELECT 1 FROM s3_instance_keys k WHERE k.instance_id = r.instance_id) \
             AND NOT EXISTS (SELECT 1 FROM addons a WHERE a.addon_id = r.instance_id) \
             ORDER BY r.instance_id",
        )?
        .query_map(params![org_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    blockers.extend(
        kept.into_iter()
            .map(|instance_id| OrgDeletionBlocker::S3KeptKeys { instance_id }),
    );
    let statistics: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![crate::metrics::traffic::settings::PG_BRIDGE_KEY],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(chosen) = statistics
        .and_then(|raw| crate::metrics::traffic::PgBridgeRef::parse(&raw))
        .filter(|chosen| chosen.org_id == org_id)
    {
        let name: Option<String> = conn
            .query_row(
                "SELECT name FROM bus_bridges \
                 WHERE instance_id = ?1 AND org_id = ?2 AND bridge_id = ?3",
                params![chosen.instance_id, chosen.org_id, chosen.bridge_id],
                |r| r.get(0),
            )
            .optional()?;
        blockers.push(OrgDeletionBlocker::StatisticsBridge {
            name: name.unwrap_or_else(|| chosen.bridge_id.clone()),
            bridge_id: chosen.bridge_id,
        });
    }
    Ok(blockers)
}

/// Deletes an organization for good. The status and the record of what this node
/// has to clear (`erasures::org_erasure_begin_tx`) commit together; from then on
/// the bus refuses it, and the erasure worker of every node removes its data
/// (`services::org::erasure`) - here too when this ran outside the server (the
/// command line). `Ok(false)`: not found or already deleted.
pub fn delete_organization(
    pool: &DbPool,
    org_id: &str,
    requested_by: Option<&str>,
) -> Result<bool> {
    use crate::db::repository::erasures;
    let mut conn = pool.write().map_err(|e| OrgError::DbError(e.to_string()))?;
    let tx = conn.transaction().map_err(map_db)?;
    let blockers = deletion_blockers(&tx, org_id).map_err(map_db)?;
    if !blockers.is_empty() {
        return Err(OrgError::DeletionBlocked(blockers));
    }
    let n = tx
        .execute(
            "UPDATE organizations SET status = 'deleted' WHERE org_id = ?1 AND status != 'deleted'",
            params![org_id],
        )
        .map_err(map_db)?;
    if n == 0 {
        return Ok(false);
    }
    let request = erasures::OrgErasureRequest::new(requested_by);
    let mut fields = organization_changed_fields(None, None, None, None, None, Some("deleted"));
    fields.insert(
        erasures::REQUEST_FIELD.to_string(),
        field_string(&serde_json::to_string(&request).map_err(map_db)?),
    );
    record_core_capture_tx(
        &tx,
        org_id,
        crate::sync::core_registry::CoreSyncResourceKind::Organization,
        org_id.to_string(),
        crate::sync::runtime::SqlWriteAction::Update,
        fields,
        requested_by.map(str::to_string),
    )?;
    erasures::org_erasure_begin_tx(&tx, org_id, &request).map_err(map_db)?;
    crate::services::org_structure::purge_org_structure_tx(&tx, org_id).map_err(map_db)?;
    crate::db::repository::log_audit_tx(
        &tx,
        requested_by,
        None,
        "org.deleted",
        Some(org_id),
        Some(&format!("request={}", request.request_id)),
        None,
        Some(&request.requested_on_node)
            .filter(|node| !node.is_empty())
            .map(String::as_str),
    )
    .map_err(map_db)?;
    tx.commit().map_err(map_db)?;
    drop(conn);
    super::erasure::organization_deleted(org_id);
    Ok(true)
}

/// Records that the administrator of a database removed the rows of a deleted
/// organization from it. Replicated, so every node stops waiting for it.
/// `Ok(false)`: no such database is waiting. `waits_elsewhere`: another node said
/// that it waits for this one, which need not have written there itself.
///
/// The caller has asked every node whether it stopped writing: a row written after
/// the script ran would stay, and nobody looks again.
pub fn confirm_database_cleared(
    pool: &DbPool,
    org_id: &str,
    target_id: &str,
    confirmed_by: &str,
    waits_elsewhere: bool,
) -> Result<bool> {
    use crate::db::repository::erasures;
    let Some(erasure) = erasures::org_erasure_get(pool, org_id).map_err(map_db)? else {
        return Ok(false);
    };
    let confirmed = erasures::DatabaseConfirmation {
        target_id: target_id.to_string(),
        confirmed_by: confirmed_by.to_string(),
        confirmed_at_ms: crate::bus::now_ms(),
    };
    let mut conn = pool.write().map_err(|e| OrgError::DbError(e.to_string()))?;
    let tx = conn.transaction().map_err(map_db)?;
    let waited =
        erasures::org_erasure_database_confirm_tx(&tx, org_id, &confirmed).map_err(map_db)?;
    if !waited && !waits_elsewhere {
        return Ok(false);
    }
    // With the status and the request: a node this reaches before the deletion
    // itself starts its own clearing from it.
    let mut fields = organization_changed_fields(None, None, None, None, None, Some("deleted"));
    for (field, json) in [
        (
            erasures::REQUEST_FIELD,
            serde_json::to_string(&erasure.request),
        ),
        (
            erasures::CONFIRMATION_FIELD,
            serde_json::to_string(&confirmed),
        ),
    ] {
        fields.insert(field.to_string(), field_string(&json.map_err(map_db)?));
    }
    record_core_capture_tx(
        &tx,
        org_id,
        crate::sync::core_registry::CoreSyncResourceKind::Organization,
        org_id.to_string(),
        crate::sync::runtime::SqlWriteAction::Update,
        fields,
        Some(confirmed_by.to_string()),
    )?;
    crate::db::repository::log_audit_tx(
        &tx,
        Some(confirmed_by),
        None,
        "bus.org.database_cleared",
        Some(org_id),
        Some(&format!(
            "request={} database={target_id}",
            erasure.request.request_id
        )),
        None,
        None,
    )
    .map_err(map_db)?;
    tx.commit().map_err(map_db)?;
    drop(conn);
    crate::bus::erasure::wake();
    Ok(true)
}

/// Ends what this node has cached about a user's rights in an organization. Call
/// it with the writer released: the next check reads the database again. The gate
/// cache goes as a whole, it has no index by user or organization.
pub(crate) fn membership_changed(org_id: &str, user_id: &str) {
    crate::services::rbac::PermissionMatrix::global().invalidate(user_id, org_id);
    crate::services::policy::GateCheckCache::global().invalidate_all();
}

/// Gives a user a role in an organization inside the caller's transaction, with
/// the capture that takes it to the other nodes. False when there already is a
/// membership, which is left as it is.
pub(crate) fn add_membership_tx(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    user_id: &str,
    role_id: &str,
    granted_by: &str,
) -> Result<bool> {
    let added = tx
        .execute(
            "INSERT OR IGNORE INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![org_id, user_id, role_id, now_utc(), granted_by],
        )
        .map_err(map_db)?;
    if added == 0 {
        return Ok(false);
    }
    record_membership_capture_tx(
        tx,
        org_id,
        user_id,
        crate::sync::runtime::SqlWriteAction::Insert,
        org_membership_changed_fields(org_id, user_id, Some(role_id), Some(granted_by)),
        None,
    )?;
    Ok(true)
}

/// Replaces the compliance rights of a membership; `None` gives them back to the
/// role. False when there is no membership. The capture states the whole row: a
/// node that has not seen the membership yet, or saw it end before this write,
/// must come out with the same one.
pub(crate) fn set_compliance_permissions_tx(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    user_id: &str,
    permissions: Option<&[String]>,
    changed_by: &str,
) -> Result<bool> {
    let stored = permissions
        .map(serde_json::to_string)
        .transpose()
        .map_err(map_db)?;
    let row: Option<(String, String)> = tx
        .query_row(
            "UPDATE org_memberships SET compliance_permissions_json = ?3 \
             WHERE org_id = ?1 AND user_id = ?2 RETURNING role_id, granted_by",
            params![org_id, user_id, stored],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(map_db)?;
    let Some((role_id, granted_by)) = row else {
        return Ok(false);
    };
    let mut fields =
        org_membership_changed_fields(org_id, user_id, Some(&role_id), Some(&granted_by));
    fields.insert(
        COMPLIANCE_PERMISSIONS.to_string(),
        field_optional_string(stored.as_deref()),
    );
    record_membership_capture_tx(
        tx,
        org_id,
        user_id,
        crate::sync::runtime::SqlWriteAction::Insert,
        fields,
        Some(changed_by.to_string()),
    )?;
    Ok(true)
}

fn remove_membership_tx(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    user_id: &str,
) -> Result<bool> {
    let removed = tx
        .execute(
            "DELETE FROM org_memberships WHERE org_id = ?1 AND user_id = ?2",
            params![org_id, user_id],
        )
        .map_err(map_db)?;
    if removed == 0 {
        return Ok(false);
    }
    record_membership_capture_tx(
        tx,
        org_id,
        user_id,
        crate::sync::runtime::SqlWriteAction::Delete,
        org_membership_changed_fields(org_id, user_id, None, None),
        None,
    )?;
    Ok(true)
}

/// Removes every membership of an account that is being deleted and answers with
/// the organizations it left; the caller passes each to [`membership_changed`]
/// after the commit.
pub(crate) fn remove_account_memberships_tx(
    tx: &rusqlite::Transaction<'_>,
    user_id: &str,
) -> Result<Vec<String>> {
    let orgs: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT org_id FROM org_memberships WHERE user_id = ?1")
            .map_err(map_db)?;
        let rows = stmt
            .query_map([user_id], |row| row.get(0))
            .map_err(map_db)?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(map_db)?
    };
    for org_id in &orgs {
        remove_membership_tx(tx, org_id, user_id)?;
    }
    Ok(orgs)
}

pub fn add_membership(
    pool: &DbPool,
    org_id: &str,
    user_id: &str,
    role_id: &str,
    granted_by: &str,
) -> Result<bool> {
    let mut conn = pool.write().map_err(|e| OrgError::DbError(e.to_string()))?;
    let tx = conn.transaction().map_err(map_db)?;
    // Validate the foreign references before INSERT so we can surface
    // structured errors instead of bare FK constraint failures.
    let org_exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM organizations WHERE org_id = ?1 AND status != 'deleted'",
            params![org_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db)?;
    if org_exists.is_none() {
        return Err(OrgError::NotFound(org_id.to_string()));
    }
    let role_exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM roles WHERE role_id = ?1",
            params![role_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db)?;
    if role_exists.is_none() {
        return Err(OrgError::RoleNotFound(role_id.to_string()));
    }

    let added = add_membership_tx(&tx, org_id, user_id, role_id, granted_by)?;
    if added {
        let to = Some(role_id);
        log_membership_tx(
            &tx,
            Some(granted_by),
            "org.member.add",
            org_id,
            user_id,
            None,
            to,
        )?;
    }
    tx.commit().map_err(map_db)?;
    drop(conn);
    if added {
        membership_changed(org_id, user_id);
    }
    Ok(added)
}

/// Gives a member another role. `Ok(false)`: not a member, or that role already.
/// Compliance rights set for the member stay as they are, here and on the other
/// nodes: a new role must not give back what an administrator took away.
pub fn set_membership_role(
    pool: &DbPool,
    org_id: &str,
    user_id: &str,
    role_id: &str,
    granted_by: &str,
) -> Result<bool> {
    let mut conn = pool.write().map_err(|e| OrgError::DbError(e.to_string()))?;
    let tx = conn.transaction().map_err(map_db)?;
    crate::db::repository::erasures::refuse_if_deleted_tx(&tx, org_id).map_err(map_db)?;
    let before = member_role_id(&tx, org_id, user_id)?;
    if !change_role_tx(&tx, org_id, user_id, role_id, granted_by)? {
        return Ok(false);
    }
    log_membership_tx(
        &tx,
        Some(granted_by),
        "org.member.role",
        org_id,
        user_id,
        before.as_deref(),
        Some(role_id),
    )?;
    tx.commit().map_err(map_db)?;
    drop(conn);
    membership_changed(org_id, user_id);
    Ok(true)
}

/// False when there is no such member, or the member has that role already.
fn change_role_tx(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    user_id: &str,
    role_id: &str,
    granted_by: &str,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE org_memberships SET role_id = ?3, granted_by = ?4 \
             WHERE org_id = ?1 AND user_id = ?2 AND role_id <> ?3",
            params![org_id, user_id, role_id, granted_by],
        )
        .map_err(map_db)?;
    if changed == 0 {
        return Ok(false);
    }
    record_membership_capture_tx(
        tx,
        org_id,
        user_id,
        crate::sync::runtime::SqlWriteAction::Update,
        org_membership_changed_fields(org_id, user_id, Some(role_id), Some(granted_by)),
        None,
    )?;
    Ok(true)
}

/// Gives somebody a role in an organization, a member or not, inside the
/// caller's transaction. False when they had that role. The caller writes the
/// audit entry and says [`membership_changed`] once it has committed.
pub(crate) fn put_membership_role_tx(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    user_id: &str,
    role_id: &str,
    granted_by: Option<&str>,
) -> Result<bool> {
    let granted_by = granted_by.unwrap_or("system");
    Ok(add_membership_tx(tx, org_id, user_id, role_id, granted_by)?
        || change_role_tx(tx, org_id, user_id, role_id, granted_by)?)
}

/// The role a member has, `None` for somebody who is no member.
fn member_role_id(
    tx: &rusqlite::Transaction<'_>,
    org_id: &str,
    user_id: &str,
) -> Result<Option<String>> {
    tx.query_row(
        "SELECT role_id FROM org_memberships WHERE org_id = ?1 AND user_id = ?2",
        params![org_id, user_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(map_db)
}

/// The audit entry of a membership that began, changed or ended, in the
/// transaction that changes it.
fn log_membership_tx(
    tx: &rusqlite::Transaction<'_>,
    by: Option<&str>,
    action: &str,
    org_id: &str,
    user_id: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<()> {
    let name = |role_id: Option<&str>| match role_id {
        None => Ok(None),
        Some(id) => tx
            .query_row("SELECT name FROM roles WHERE role_id = ?1", [id], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(map_db),
    };
    let username: Option<String> = tx
        .query_row(
            "SELECT username FROM user_accounts WHERE id = ?1",
            [user_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_db)?;
    crate::db::repository::log_audit_tx(
        tx,
        by,
        None,
        action,
        Some(&format!("user:{user_id}")),
        Some(
            &serde_json::json!({
                "username": username,
                "organization": org_id,
                "role": { "from": name(from)?, "to": name(to)? },
            })
            .to_string(),
        ),
        None,
        crate::sync::runtime::local_node_id().as_deref(),
    )
    .map_err(map_db)
}

pub fn remove_membership(
    pool: &DbPool,
    org_id: &str,
    user_id: &str,
    removed_by: Option<&str>,
) -> Result<bool> {
    let mut conn = pool.write().map_err(|e| OrgError::DbError(e.to_string()))?;
    let tx = conn.transaction().map_err(map_db)?;
    let before = member_role_id(&tx, org_id, user_id)?;
    let removed = remove_membership_tx(&tx, org_id, user_id)?;
    if removed {
        let from = before.as_deref();
        log_membership_tx(
            &tx,
            removed_by,
            "org.member.remove",
            org_id,
            user_id,
            from,
            None,
        )?;
        // Someone who left the organization no longer holds its positions.
        crate::services::org_structure::end_user_assignments_tx(&tx, org_id, user_id, None)
            .map_err(map_db)?;
    }
    tx.commit().map_err(map_db)?;
    drop(conn);
    if removed {
        membership_changed(org_id, user_id);
    }
    Ok(removed)
}

/// The organizations `user_id` can act in. A deleted one gives nobody a context.
pub fn list_memberships_for_user(
    pool: &DbPool,
    user_id: &str,
) -> Result<Vec<(Organization, Role)>> {
    let conn = pool.read().map_err(|e| OrgError::DbError(e.to_string()))?;
    let mut stmt = conn
        .prepare(
            "SELECT o.org_id, o.name, o.slug, o.contact_email, o.dpo_contact, \
                    o.retention_policy_json, o.status, o.created_at, \
                    r.role_id, r.name, r.permissions_json, m.compliance_permissions_json \
             FROM org_memberships m \
             JOIN organizations o ON o.org_id = m.org_id \
             JOIN roles r ON r.role_id = m.role_id \
             WHERE m.user_id = ?1 AND o.status != 'deleted' \
             ORDER BY o.created_at ASC, o.org_id ASC",
        )
        .map_err(map_db)?;
    let rows = stmt
        .query_map(params![user_id], |row| {
            let org = Organization {
                org_id: row.get(0)?,
                name: row.get(1)?,
                slug: row.get(2)?,
                contact_email: row.get(3)?,
                dpo_contact: row.get(4)?,
                retention_policy_json: row.get(5)?,
                status: row.get(6)?,
                created_at: row.get(7)?,
            };
            let role_id: String = row.get(8)?;
            let role_name: String = row.get(9)?;
            let perms_json: String = row.get(10)?;
            let compliance: Option<String> = row.get(11)?;
            Ok((org, role_id, role_name, perms_json, compliance))
        })
        .map_err(map_db)?;
    let mut out = Vec::new();
    for r in rows {
        let (org, role_id, role_name, perms_json, compliance) = r.map_err(map_db)?;
        let permissions = member_permissions(&perms_json, compliance.as_deref())?;
        out.push((
            org,
            Role {
                role_id,
                name: role_name,
                permissions,
            },
        ));
    }
    Ok(out)
}

pub fn list_memberships_for_org(pool: &DbPool, org_id: &str) -> Result<Vec<(String, Role)>> {
    let conn = pool.read().map_err(|e| OrgError::DbError(e.to_string()))?;
    let mut stmt = conn
        .prepare(
            "SELECT m.user_id, r.role_id, r.name, r.permissions_json, \
                    m.compliance_permissions_json \
             FROM org_memberships m \
             JOIN roles r ON r.role_id = m.role_id \
             WHERE m.org_id = ?1 \
             ORDER BY m.granted_at ASC, m.user_id ASC",
        )
        .map_err(map_db)?;
    let rows = stmt
        .query_map(params![org_id], |row| {
            let user_id: String = row.get(0)?;
            let role_id: String = row.get(1)?;
            let role_name: String = row.get(2)?;
            let perms_json: String = row.get(3)?;
            let compliance: Option<String> = row.get(4)?;
            Ok((user_id, role_id, role_name, perms_json, compliance))
        })
        .map_err(map_db)?;
    let mut out = Vec::new();
    for r in rows {
        let (user_id, role_id, role_name, perms_json, compliance) = r.map_err(map_db)?;
        let permissions = member_permissions(&perms_json, compliance.as_deref())?;
        out.push((
            user_id,
            Role {
                role_id,
                name: role_name,
                permissions,
            },
        ));
    }
    Ok(out)
}

pub fn get_user_role_in_org(pool: &DbPool, user_id: &str, org_id: &str) -> Result<Option<Role>> {
    let conn = pool.read().map_err(|e| OrgError::DbError(e.to_string()))?;
    let row = conn
        .query_row(
            "SELECT r.role_id, r.name, r.permissions_json, m.compliance_permissions_json \
             FROM org_memberships m \
             JOIN roles r ON r.role_id = m.role_id \
             WHERE m.user_id = ?1 AND m.org_id = ?2",
            params![user_id, org_id],
            |row| {
                let role_id: String = row.get(0)?;
                let name: String = row.get(1)?;
                let perms_json: String = row.get(2)?;
                let compliance: Option<String> = row.get(3)?;
                Ok((role_id, name, perms_json, compliance))
            },
        )
        .optional()
        .map_err(map_db)?;
    match row {
        Some((role_id, name, perms_json, compliance)) => Ok(Some(Role {
            role_id,
            name,
            permissions: member_permissions(&perms_json, compliance.as_deref())?,
        })),
        None => Ok(None),
    }
}

/// Stores a role as another node states it, in an operation or in a baseline. A
/// built-in role this node has keeps its own permissions (`BUILT_IN_ROLE_IDS`).
pub(crate) fn store_replicated_role(
    tx: &rusqlite::Transaction<'_>,
    role_id: &str,
    name: &str,
    permissions_json: &str,
) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT INTO roles (role_id, name, permissions_json, created_at) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(role_id) DO UPDATE SET name = excluded.name, \
            permissions_json = CASE WHEN ?5 THEN roles.permissions_json \
                                    ELSE excluded.permissions_json END",
        params![
            role_id,
            name,
            permissions_json,
            now_utc(),
            BUILT_IN_ROLE_IDS.contains(&role_id)
        ],
    )
}

pub fn list_roles(pool: &DbPool) -> Result<Vec<Role>> {
    let conn = pool.read().map_err(|e| OrgError::DbError(e.to_string()))?;
    let mut stmt = conn
        .prepare("SELECT role_id, name, permissions_json FROM roles ORDER BY name ASC")
        .map_err(map_db)?;
    let rows = stmt
        .query_map([], |row| {
            let role_id: String = row.get(0)?;
            let name: String = row.get(1)?;
            let perms_json: String = row.get(2)?;
            Ok((role_id, name, perms_json))
        })
        .map_err(map_db)?;
    let mut out = Vec::new();
    for r in rows {
        let (role_id, name, perms_json) = r.map_err(map_db)?;
        out.push(Role {
            role_id,
            name,
            permissions: parse_permissions(&perms_json)?,
        });
    }
    Ok(out)
}

fn parse_permissions(perms_json: &str) -> Result<Vec<String>> {
    serde_json::from_str::<Vec<String>>(perms_json)
        .map_err(|e| OrgError::DbError(format!("invalid permissions_json: {}", e)))
}

/// What a member may do: the role, with its compliance rights replaced by the
/// ones set for this membership. Everything else always comes from the role, so
/// a stored or replicated row cannot carry a right of another kind.
pub(crate) fn member_permissions(role: &str, compliance: Option<&str>) -> Result<Vec<String>> {
    let mut permissions = parse_permissions(role)?;
    if let Some(own) = compliance {
        let own = parse_permissions(own)?;
        permissions.retain(|p| !REGISTER_PERMISSIONS.contains(&p.as_str()));
        permissions.extend(
            REGISTER_PERMISSIONS
                .iter()
                .filter(|known| own.iter().any(|p| p == *known))
                .map(|known| known.to_string()),
        );
    }
    Ok(permissions)
}

// Re-export the public patch type under the documented name. We define the
// struct here (rather than in mod.rs) so the repository layer owns the
// physical column mapping; mod.rs re-exports for callers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OrgPatch {
    pub name: Option<String>,
    pub contact_email: Option<Option<String>>,
    pub dpo_contact: Option<Option<String>>,
    pub retention_policy_json: Option<Option<String>>,
    pub status: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::DbPool;
    use tempfile::TempDir;

    fn open_pool() -> (TempDir, DbPool) {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("org_test.db");
        let pool = crate::db::init(&path).expect("init DB");
        (dir, pool)
    }

    fn org(pool: &DbPool, name: &str) -> String {
        create_organization(pool, name, &name.to_lowercase(), None, None, None, None)
            .unwrap()
            .org_id
    }

    fn sql(pool: &DbPool, statement: &str, params: &[&dyn rusqlite::ToSql]) {
        pool.write().unwrap().execute(statement, params).unwrap();
    }

    /// Refused as `expected`, and nothing about the organization changed.
    fn assert_refused(pool: &DbPool, org_id: &str, expected: &[OrgDeletionBlocker]) {
        match delete_organization(pool, org_id, None) {
            Err(OrgError::DeletionBlocked(found)) => assert_eq!(found, expected),
            other => panic!("not refused: {other:?}"),
        }
        assert_eq!(
            get_organization(pool, org_id).unwrap().unwrap().status,
            "active"
        );
        assert!(
            crate::db::repository::erasures::org_erasure_get(pool, org_id)
                .unwrap()
                .is_none()
        );
    }

    /// Buckets and keys never go as a side effect of deleting an organization:
    /// the administrator removes the instance of S3 first, by its own rules.
    #[test]
    fn an_organization_with_anything_of_s3_is_not_deleted() {
        let (_d, pool) = open_pool();
        let (hospital, other) = (org(&pool, "Szpital"), org(&pool, "Inna"));
        sql(
            &pool,
            "INSERT INTO addons (addon_id, package_id, name, version, display_name) \
             VALUES ('s3-00000001', 's3', 's3', '0.0.0', 'Obrazy DICOM')",
            &[],
        );
        sql(
            &pool,
            "INSERT INTO addon_config (addon_id, key, value) VALUES ('s3-00000001', ?1, ?2)",
            &[&crate::db::repository::s3::S3_ORG_KEY, &hospital],
        );
        let instance = OrgDeletionBlocker::S3Instance {
            instance_id: "s3-00000001".to_string(),
            name: "Obrazy DICOM".to_string(),
        };
        assert_refused(&pool, &hospital, &[instance]);

        // Uninstalled, with its encryption keys kept.
        sql(
            &pool,
            "DELETE FROM addons WHERE addon_id = 's3-00000001'",
            &[],
        );
        sql(
            &pool,
            "INSERT INTO s3_removed_instances (instance_id, org_id, removed_at) \
             VALUES ('s3-00000001', ?1, 1)",
            &[&hospital],
        );
        sql(
            &pool,
            "INSERT INTO s3_instance_keys (instance_id, kind, key_id, encrypted_key, created_at) \
             VALUES ('s3-00000001', 'kek', 'k1', 'sealed', 1)",
            &[],
        );
        let kept = OrgDeletionBlocker::S3KeptKeys {
            instance_id: "s3-00000001".to_string(),
        };
        assert_refused(&pool, &hospital, &[kept]);

        // Nothing of S3 is of the other one, and none of it goes with it.
        assert!(delete_organization(&pool, &other, None).unwrap());
        let keys: i64 = pool
            .read()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM s3_instance_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(keys, 1);

        sql(&pool, "DELETE FROM s3_instance_keys", &[]);
        assert!(delete_organization(&pool, &hospital, None).unwrap());
    }

    #[test]
    fn the_default_organization_and_the_one_with_the_statistics_bridge_stay() {
        let (_d, pool) = open_pool();
        let hospital = org(&pool, "Szpital");
        assert_refused(
            &pool,
            super::super::DEFAULT_ORG_ID,
            &[OrgDeletionBlocker::DefaultOrganization],
        );
        let bridge = crate::metrics::traffic::PgBridgeRef {
            instance_id: "tentabus-00000001".to_string(),
            org_id: hospital.clone(),
            bridge_id: "b-1".to_string(),
        };
        crate::db::repository::set_setting(
            &pool,
            crate::metrics::traffic::settings::PG_BRIDGE_KEY,
            &bridge.to_json(),
        )
        .unwrap();
        match organization_deletion_blockers(&pool, &hospital)
            .unwrap()
            .as_slice()
        {
            [OrgDeletionBlocker::StatisticsBridge { bridge_id, .. }] => {
                assert_eq!(bridge_id, "b-1")
            }
            other => panic!("{other:?}"),
        }
        assert!(delete_organization(&pool, &hospital, None).is_err());
    }

    #[test]
    fn a_deleted_organization_is_out_of_use_for_good() {
        let (_d, pool) = open_pool();
        let hospital = org(&pool, "Szpital");
        let user = crate::db::repository::create_user_account(
            &pool,
            "anna",
            "hash",
            "Anna",
            "anna@example.test",
        )
        .unwrap();
        let role = list_roles(&pool).unwrap().remove(0).role_id;
        add_membership(&pool, &hospital, &user, &role, "test").unwrap();
        let edit = |status: &str| OrgPatch {
            status: Some(status.to_string()),
            ..Default::default()
        };
        assert!(
            matches!(
                update_organization(&pool, &hospital, &edit("deleted")),
                Err(OrgError::DeletedByEdit)
            ),
            "deleting has its own way in"
        );

        assert!(delete_organization(&pool, &hospital, None).unwrap());
        assert!(!delete_organization(&pool, &hospital, None).unwrap());
        assert!(!update_organization(&pool, &hospital, &edit("active")).unwrap());
        assert!(add_membership(&pool, &hospital, &user, &role, "test").is_err());
        assert!(list_memberships_for_user(&pool, &user)
            .unwrap()
            .iter()
            .all(|(org, _)| org.org_id != hospital));
    }

    #[test]
    fn add_membership_bumps_sync_permission_epoch() {
        let (_d, pool) = open_pool();
        let org = create_organization(&pool, "Org3", "org3", None, None, None, None).unwrap();
        let role = list_roles(&pool)
            .unwrap()
            .into_iter()
            .find(|r| r.name == "org_viewer")
            .unwrap();
        let before = crate::db::repository::get_sync_permission_epoch(&pool, &org.org_id).unwrap();
        assert!(add_membership(&pool, &org.org_id, "user-3", &role.role_id, "admin").unwrap());
        let after = crate::db::repository::get_sync_permission_epoch(&pool, &org.org_id).unwrap();

        assert!(after > before);
    }
}
