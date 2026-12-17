// =============================================================================
// File: addon/host_functions/directory.rs
// Read-only directory views for addons: users, groups, roles and the calling
// instance's organization. Backs sharing UIs (pick a person / group / org)
// without exposing credentials, SSO subjects or role permission lists.
//
// All five host functions:
//   * require the "directory.read" permission (fail-closed, audit per outcome,
//     the audit row going through the durable `events::addon_audit_outbox`);
//   * take the scope from the instance's AddonState (org_id, defaulting to
//     `org-default` for system/boot starts, same convention as sql.rs /
//     vector.rs) - never from the guest;
//   * return CBOR structs from `tentaflow-sdk-spec::directory`.
//
// `directory_user_v1` is the per-action lookup: an addon resolving the acting
// user (display name + group ids for its ACL) or an author's name reads ONE
// entry through two indexed queries instead of copying the whole org catalog
// into the guest on every click. It is deliberately not cached - group
// membership is an ACL input, and nothing announces a change to
// `user_accounts` / `group_members` / `org_memberships`, so a cached entry
// could keep a removed member reading what the group shares.
//
// Org membership is materialized in `org_memberships` - the startup seed
// guarantees every active `user_accounts` row has a membership row in
// `org-default` (see db/seed.rs), so a plain JOIN is the correct scoping.
// =============================================================================

use std::collections::HashMap;

use tentaflow_sdk_spec::{
    DirectoryGroupOut, DirectoryGroupsOutput, DirectoryOrgOutput, DirectoryRoleOut,
    DirectoryRolesOutput, DirectoryUserOut, DirectoryUsersOutput,
};

use super::abi_helpers::PayloadKind;
use super::cbor_io::write_cbor_capped;
use super::{
    audit_via_outbox, check_permission, get_memory, read_guest_string, AddonState, WasmCaller,
};
use crate::addon::errors::AbiError;
use crate::audit::RiskClass;
use crate::db::DbPool;

/// Required permission for all directory host functions. Risk class B -
/// read-only access to ordinary personal data (names, e-mail addresses).
pub const PERM_DIRECTORY_READ: &str = "directory.read";

/// Upper bound on a user id passed by the guest. Ids are UUIDs; the bound only
/// keeps a hostile guest from making the host copy an arbitrary buffer.
const MAX_USER_ID_BYTES: usize = 256;

// ---------------------------------------------------------------------------
// ABI shells
// ---------------------------------------------------------------------------

pub fn directory_users_v1(
    mut caller: WasmCaller<'_, AddonState>,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    if !check_permission(caller.data(), PERM_DIRECTORY_READ, None) {
        audit_directory(
            caller.data(),
            "directory.users",
            None,
            "denied",
            Some("missing_permission"),
        );
        return AbiError::Permission.as_i32();
    }
    let org_id = caller_org_id(caller.data());
    let out = match list_org_users(&caller.data().db, &org_id) {
        Ok(v) => v,
        Err(e) => {
            audit_directory(
                caller.data(),
                "directory.users",
                None,
                "error",
                Some("db_error"),
            );
            return e.as_i32();
        }
    };
    audit_directory(caller.data(), "directory.users", None, "ok", None);
    write_cbor_capped(
        &memory,
        &mut caller,
        &out,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

/// One active member of the caller's org, by user id. `NotFound` when the id
/// is not an active member of that org - the same answer for "no such user"
/// and "another org's user", so the call reveals nothing outside the org.
pub fn directory_user_v1(
    mut caller: WasmCaller<'_, AddonState>,
    user_id_ptr: i32,
    user_id_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    if !check_permission(caller.data(), PERM_DIRECTORY_READ, None) {
        audit_directory(
            caller.data(),
            "directory.user",
            None,
            "denied",
            Some("missing_permission"),
        );
        return AbiError::Permission.as_i32();
    }
    if user_id_len < 0 || user_id_len as usize > MAX_USER_ID_BYTES {
        audit_directory(
            caller.data(),
            "directory.user",
            None,
            "error",
            Some("user_id_too_long"),
        );
        return AbiError::PayloadTooLarge.as_i32();
    }
    let user_id = match read_guest_string(&memory, &caller, user_id_ptr, user_id_len) {
        Some(s) => s.to_string(),
        None => {
            audit_directory(
                caller.data(),
                "directory.user",
                None,
                "error",
                Some("user_id_not_utf8"),
            );
            return AbiError::Operation.as_i32();
        }
    };
    let org_id = caller_org_id(caller.data());
    let out = match get_org_user(&caller.data().db, &org_id, &user_id) {
        Ok(v) => v,
        Err(e) => {
            let reason = if e == AbiError::NotFound {
                "user_not_found"
            } else {
                "db_error"
            };
            audit_directory(
                caller.data(),
                "directory.user",
                Some(&user_id),
                "error",
                Some(reason),
            );
            return e.as_i32();
        }
    };
    audit_directory(caller.data(), "directory.user", Some(&user_id), "ok", None);
    write_cbor_capped(
        &memory,
        &mut caller,
        &out,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

pub fn directory_groups_v1(
    mut caller: WasmCaller<'_, AddonState>,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    if !check_permission(caller.data(), PERM_DIRECTORY_READ, None) {
        audit_directory(
            caller.data(),
            "directory.groups",
            None,
            "denied",
            Some("missing_permission"),
        );
        return AbiError::Permission.as_i32();
    }
    let org_id = caller_org_id(caller.data());
    let out = match list_org_groups(&caller.data().db, &org_id) {
        Ok(v) => v,
        Err(e) => {
            audit_directory(
                caller.data(),
                "directory.groups",
                None,
                "error",
                Some("db_error"),
            );
            return e.as_i32();
        }
    };
    audit_directory(caller.data(), "directory.groups", None, "ok", None);
    write_cbor_capped(
        &memory,
        &mut caller,
        &out,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

pub fn directory_roles_v1(
    mut caller: WasmCaller<'_, AddonState>,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    if !check_permission(caller.data(), PERM_DIRECTORY_READ, None) {
        audit_directory(
            caller.data(),
            "directory.roles",
            None,
            "denied",
            Some("missing_permission"),
        );
        return AbiError::Permission.as_i32();
    }
    let out = match list_roles(&caller.data().db) {
        Ok(v) => v,
        Err(e) => {
            audit_directory(
                caller.data(),
                "directory.roles",
                None,
                "error",
                Some("db_error"),
            );
            return e.as_i32();
        }
    };
    audit_directory(caller.data(), "directory.roles", None, "ok", None);
    write_cbor_capped(
        &memory,
        &mut caller,
        &out,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

pub fn directory_org_v1(
    mut caller: WasmCaller<'_, AddonState>,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    if !check_permission(caller.data(), PERM_DIRECTORY_READ, None) {
        audit_directory(
            caller.data(),
            "directory.org",
            None,
            "denied",
            Some("missing_permission"),
        );
        return AbiError::Permission.as_i32();
    }
    let org_id = caller_org_id(caller.data());
    let out = match get_org(&caller.data().db, &org_id) {
        Ok(v) => v,
        Err(e) => {
            let reason = if e == AbiError::NotFound {
                "org_not_found"
            } else {
                "db_error"
            };
            audit_directory(caller.data(), "directory.org", None, "error", Some(reason));
            return e.as_i32();
        }
    };
    audit_directory(caller.data(), "directory.org", None, "ok", None);
    write_cbor_capped(
        &memory,
        &mut caller,
        &out,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

// ---------------------------------------------------------------------------
// Query layer (shared with the integration tests via `test_api`)
// ---------------------------------------------------------------------------

/// Org scope for the call - `None` means a system/boot instance, which the
/// whole host-fn layer treats as `org-default` (same rule as sql.rs et al.).
fn caller_org_id(state: &AddonState) -> String {
    state
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string())
}

/// Active members of `org_id` with their group IDs. Credential columns
/// (`password_hash`, `sso_*`) are never selected.
fn list_org_users(db: &DbPool, org_id: &str) -> Result<DirectoryUsersOutput, AbiError> {
    let conn = db.read().map_err(|_| AbiError::Operation)?;

    // One pass over group_members for the whole org instead of a per-user
    // subquery - the users list is the hot shape for share pickers.
    let mut groups_by_user: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT gm.user_id, gm.group_id FROM group_members gm \
                 JOIN user_accounts u ON u.id = gm.user_id AND u.is_active = 1 \
                 JOIN org_memberships m ON m.user_id = u.id AND m.org_id = ?1 \
                 ORDER BY gm.group_id",
            )
            .map_err(|_| AbiError::Operation)?;
        let rows = stmt
            .query_map(rusqlite::params![org_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| AbiError::Operation)?;
        for row in rows {
            let (user_id, group_id) = row.map_err(|_| AbiError::Operation)?;
            groups_by_user.entry(user_id).or_default().push(group_id);
        }
    }

    let mut stmt = conn
        .prepare(
            "SELECT u.id, u.username, u.display_name, u.email, u.role FROM user_accounts u \
             JOIN org_memberships m ON m.user_id = u.id \
             WHERE m.org_id = ?1 AND u.is_active = 1 \
             ORDER BY u.username",
        )
        .map_err(|_| AbiError::Operation)?;
    let rows = stmt
        .query_map(rusqlite::params![org_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(|_| AbiError::Operation)?;

    let mut users = Vec::new();
    for row in rows {
        let (id, username, display_name, email, role) = row.map_err(|_| AbiError::Operation)?;
        let groups = groups_by_user.remove(&id).unwrap_or_default();
        users.push(DirectoryUserOut {
            id,
            username,
            display_name,
            email,
            groups,
            is_active: true,
            role,
        });
    }
    Ok(DirectoryUsersOutput { users })
}

/// One active member of `org_id` with their group ids - the single-entry form
/// of `list_org_users`, same columns and the same active-member rule.
fn get_org_user(db: &DbPool, org_id: &str, user_id: &str) -> Result<DirectoryUserOut, AbiError> {
    let conn = db.read().map_err(|_| AbiError::Operation)?;
    let (id, username, display_name, email, role) = conn
        .query_row(
            "SELECT u.id, u.username, u.display_name, u.email, u.role FROM user_accounts u \
             JOIN org_memberships m ON m.user_id = u.id \
             WHERE u.id = ?1 AND m.org_id = ?2 AND u.is_active = 1",
            rusqlite::params![user_id, org_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => AbiError::NotFound,
            _ => AbiError::Operation,
        })?;
    let mut stmt = conn
        .prepare_cached("SELECT group_id FROM group_members WHERE user_id = ?1 ORDER BY group_id")
        .map_err(|_| AbiError::Operation)?;
    let groups = stmt
        .query_map(rusqlite::params![user_id], |row| row.get::<_, String>(0))
        .map_err(|_| AbiError::Operation)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| AbiError::Operation)?;
    Ok(DirectoryUserOut {
        id,
        username,
        display_name,
        email,
        groups,
        is_active: true,
        role,
    })
}

/// Groups visible to `org_id` (`repository::list_org_groups` - scoped by
/// the org's active members, the only org link a platform-global group has).
fn list_org_groups(db: &DbPool, org_id: &str) -> Result<DirectoryGroupsOutput, AbiError> {
    let groups = crate::db::repository::list_org_groups(db, org_id)
        .map_err(|_| AbiError::Operation)?
        .into_iter()
        .map(|g| DirectoryGroupOut {
            id: g.id,
            name: g.name,
            description: g.description,
            member_count: g.member_count.max(0) as u64,
        })
        .collect();
    Ok(DirectoryGroupsOutput { groups })
}

/// All RBAC roles (preseed + custom). Permission lists stay host-side.
fn list_roles(db: &DbPool) -> Result<DirectoryRolesOutput, AbiError> {
    let conn = db.read().map_err(|_| AbiError::Operation)?;
    let mut stmt = conn
        .prepare("SELECT role_id, name FROM roles ORDER BY name")
        .map_err(|_| AbiError::Operation)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DirectoryRoleOut {
                role_id: row.get(0)?,
                name: row.get(1)?,
            })
        })
        .map_err(|_| AbiError::Operation)?;
    let roles = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| AbiError::Operation)?;
    Ok(DirectoryRolesOutput { roles })
}

/// The calling instance's organization row. `NotFound` when the org row does
/// not exist (never fabricated).
fn get_org(db: &DbPool, org_id: &str) -> Result<DirectoryOrgOutput, AbiError> {
    let conn = db.read().map_err(|_| AbiError::Operation)?;
    conn.query_row(
        "SELECT org_id, name, slug FROM organizations WHERE org_id = ?1",
        rusqlite::params![org_id],
        |row| {
            Ok(DirectoryOrgOutput {
                org_id: row.get(0)?,
                name: row.get(1)?,
                slug: row.get(2)?,
            })
        },
    )
    .map_err(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => AbiError::NotFound,
        _ => AbiError::Operation,
    })
}

/// Directory audit rows go through the durable outbox like SQL ones: a
/// directory lookup is on the per-click path of addons resolving the acting
/// user. `resource_id` is the looked-up user id for `directory.user`.
fn audit_directory(
    state: &AddonState,
    action: &str,
    resource_id: Option<&str>,
    result: &str,
    reason: Option<&str>,
) {
    audit_via_outbox(
        state,
        action,
        Some("directory"),
        resource_id,
        RiskClass::B,
        result,
        reason,
    );
}

// =============================================================================
// Public test surface - invoked from `tests/directory_host_functions.rs`
// =============================================================================

/// Re-exports the query layer under stable names so integration tests can
/// drive org scoping + shapes without standing up a WASM Store. Compiled out
/// of production builds - the raw queries bypass `check_permission` + audit,
/// so they must not be reachable outside `test-support` (the test target sets
/// `required-features = ["test-support"]` in Cargo.toml).
#[cfg(any(test, feature = "test-support"))]
pub mod test_api {
    use super::*;

    #[doc(hidden)]
    pub fn users(db: &DbPool, org_id: &str) -> Result<DirectoryUsersOutput, AbiError> {
        list_org_users(db, org_id)
    }

    #[doc(hidden)]
    pub fn user(db: &DbPool, org_id: &str, user_id: &str) -> Result<DirectoryUserOut, AbiError> {
        get_org_user(db, org_id, user_id)
    }

    #[doc(hidden)]
    pub fn groups(db: &DbPool, org_id: &str) -> Result<DirectoryGroupsOutput, AbiError> {
        list_org_groups(db, org_id)
    }

    #[doc(hidden)]
    pub fn roles(db: &DbPool) -> Result<DirectoryRolesOutput, AbiError> {
        list_roles(db)
    }

    #[doc(hidden)]
    pub fn org(db: &DbPool, org_id: &str) -> Result<DirectoryOrgOutput, AbiError> {
        get_org(db, org_id)
    }
}
