// =============================================================================
// File: db/repository/ready_roles.rs - the ready roles in the tables of rights
//
// Migration 255 writes the groups and the organization roles of
// `auth::ready_roles`; a role is given and taken here, and here a module brings
// what it lets each role do.
// =============================================================================

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{params, Connection, Transaction};
use serde_json::{json, Value};

use super::access_changes::By;
use super::previous_access::{self, exists, Rows};
use crate::addon::AddonDeclaredPermission;
use crate::auth::ready_roles::{self, ReadyRole, AUDITOR_GROUP, NO_ROLE};
use crate::db::DbPool;
use crate::services::org::{repo as org_repo, DEFAULT_ORG_ID};
use crate::sync::core_registry::CoreSyncResourceKind as Kind;
use crate::sync::ledger::FieldValue;
use crate::sync::runtime::SqlWriteAction;

/// Modules that let every signed-in person in until migration 255.
const LET_EVERYBODY_IN: &str = "'benchmark-studio', 'code-studio', 'meeting-bot', 'ml-studio', \
     'projekty', 'tentanas', 'tentaquant', 'tentavm'";

/// Migration 255. Every node writes the same rows; they are older than any
/// change a person makes, and a node not updated yet gets them from this one.
pub(crate) fn create(conn: &Connection) -> Result<()> {
    let mut rows = Rows::oldest(conn)?;
    let mut org_role = |id: &str, name: &str, permissions: &[&str]| -> Result<()> {
        let permissions = serde_json::to_string(permissions)?;
        let added = conn.execute(
            "INSERT OR IGNORE INTO roles (role_id, name, permissions_json, created_at) \
             VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
            params![id, name, permissions],
        )?;
        if added == 0 {
            return Ok(());
        }
        let fields = BTreeMap::from([
            ("name".into(), FieldValue::String(name.into())),
            ("permissions_json".into(), FieldValue::String(permissions)),
        ]);
        rows.capture(Kind::Role, id, SqlWriteAction::Insert, fields)
    };
    org_role(NO_ROLE, "member", &["org.read"])?;
    for (role, _) in ready_roles::groups() {
        let org = &role.org_role;
        org_role(org.id, org.name, org.permissions)?;
    }
    for (_, group) in ready_roles::groups() {
        if !exists(conn, "SELECT 1 FROM user_groups WHERE id = ?1", group.id)? {
            rows.group(group.id, group.name, group.description)?;
        }
        for (kind, id) in group.opens {
            rows.open(kind, id, "group", group.id)?;
        }
    }
    keep_modules_open(conn)
}

/// These modules let a person in when they were not told otherwise. From now on
/// they let a role in, so the people from before keep it by their group. A
/// default an administrator has set stays: they meant everybody.
fn keep_modules_open(conn: &Connection) -> Result<()> {
    let everybody = previous_access::GROUP_ID;
    if !exists(conn, "SELECT 1 FROM user_groups WHERE id = ?1", everybody)? {
        return Ok(());
    }
    let seeded = format!(
        "FROM addon_permission_defaults WHERE grant_mode = 'allow' AND updated_by IS NULL \
         AND permission_id NOT LIKE 'local.%' \
         AND addon_id IN (SELECT addon_id FROM addons WHERE package_id IN ({LET_EVERYBODY_IN}))"
    );
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO addon_permissions \
             (addon_id, subject_type, subject_id, permission_id, granted, grant_mode) \
             SELECT addon_id, 'group', ?1, permission_id, 1, 'allow' {seeded}"
        ),
        [everybody],
    )?;
    conn.execute(&format!("DELETE {seeded}"), [])?;
    Ok(())
}

/// What a module lets each role do, as its manifest says, and nothing of it for
/// the auditor. An entry that is there already stays, whoever wrote it. Every
/// node does this for itself, so nothing here replicates: a node that joins late
/// must not write over what an administrator has changed since.
pub fn seed_module(
    pool: &DbPool,
    addon_id: &str,
    declared: &[AddonDeclaredPermission],
) -> Result<()> {
    super::with_writer_tx(pool, |tx| {
        let mut added = 0;
        for permission in declared {
            for (role, group) in ready_roles::groups() {
                let mode = if group.id == AUDITOR_GROUP {
                    "deny"
                } else if permission.roles.iter().any(|key| key == role.key) {
                    "allow"
                } else {
                    continue;
                };
                added += tx.execute(
                    "INSERT OR IGNORE INTO addon_permissions \
                     (addon_id, subject_type, subject_id, permission_id, granted, grant_mode) \
                     SELECT ?1, 'group', id, ?3, ?4 = 'allow', ?4 FROM user_groups WHERE id = ?2",
                    params![addon_id, group.id, permission.id, mode],
                )?;
            }
        }
        // The catalog also has rights no manifest declares: the use of the tools of
        // a module by agents, and what it does on the computer of a person.
        added += tx.execute(
            "INSERT OR IGNORE INTO addon_permissions \
             (addon_id, subject_type, subject_id, permission_id, granted, grant_mode) \
             SELECT c.addon_id, 'group', g.id, c.permission_id, 0, 'deny' \
             FROM addon_permission_catalog c JOIN user_groups g ON g.id = ?2 \
             WHERE c.addon_id = ?1",
            [addon_id, AUDITOR_GROUP],
        )?;
        if added > 0 {
            super::bump_every_sync_permission_epoch_with_conn(tx)?;
        }
        Ok(())
    })
}

/// The groups of an account that a role stands for or replaces: those of the
/// ready roles and the access from before the roles.
fn replaced_groups(tx: &Transaction<'_>, user_id: &str) -> Result<Vec<String>> {
    let mut held = tx.prepare_cached("SELECT group_id FROM group_members WHERE user_id = ?1")?;
    let held = held
        .query_map([user_id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(held
        .into_iter()
        .filter(|id| ready_roles::by_group(id).is_some() || id == previous_access::GROUP_ID)
        .collect())
}

/// The role of an account as the audit log names it: the key of its ready role,
/// what an account from before the roles was, `None` for no role.
pub(super) fn named_tx(tx: &Transaction<'_>, user_id: &str) -> Result<Option<String>> {
    let (role, is_admin): (String, bool) = tx.query_row(
        "SELECT COALESCE(role, 'user'), is_admin FROM user_accounts WHERE id = ?1",
        [user_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let ready = ready_roles::of(&role, is_admin, &replaced_groups(tx, user_id)?);
    Ok(match ready {
        Some(ready) => Some(ready.key.to_string()),
        None => Some(role).filter(|role| role != "user"),
    })
}

/// Gives an account a ready role instead of the one it has. The account keeps
/// its other groups and the exceptions written for it; the access from before
/// the roles goes. Returns what the entry in the audit log says, `None` when the
/// account had exactly this role.
pub(super) fn give_tx(
    tx: &Transaction<'_>,
    by: &By<'_>,
    user_id: &str,
    role: &'static ReadyRole,
) -> Result<Option<Value>> {
    let (account_role, is_admin): (Option<String>, bool) = tx.query_row(
        "SELECT role, is_admin FROM user_accounts WHERE id = ?1",
        [user_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let account_role = account_role.unwrap_or_else(|| "user".into());
    let before = replaced_groups(tx, user_id)?;
    let of_role = role.group.as_ref().map(|group| group.id);
    let kept = before.len() == usize::from(of_role.is_some())
        && before.iter().all(|id| Some(id.as_str()) == of_role);
    let named = named_tx(tx, user_id)?;
    let org_changed = org_repo::put_membership_role_tx(
        tx,
        DEFAULT_ORG_ID,
        user_id,
        role.org_role.id,
        by.user_id,
    )?;
    if kept && account_role == role.account_role && !org_changed {
        return Ok(None);
    }
    if account_role != role.account_role || is_admin != (role.account_role == "admin") {
        super::set_user_role_tx(tx, user_id, role.account_role)?;
    }
    for group in before.iter().filter(|id| Some(id.as_str()) != of_role) {
        super::remove_user_from_group_tx(tx, group, user_id)?;
    }
    if let Some(group) = of_role.filter(|id| !before.iter().any(|held| held == id)) {
        super::add_user_to_group_tx(tx, group, user_id)?;
    }
    let mut details = json!({ "role": { "from": named, "to": role.key } });
    if before.iter().any(|id| id == previous_access::GROUP_ID) {
        details["previous_access_ended"] = true.into();
    }
    Ok(Some(details))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::ready_roles::ANALYST_GROUP;
    use crate::db::repository::{self, list_permission_matrix};

    fn names(db: &DbPool, query: &str) -> Vec<String> {
        let conn = db.read().unwrap();
        let mut stmt = conn.prepare(query).unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    #[test]
    fn a_new_installation_has_the_roles_and_gives_none_away() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let groups = names(&db, "SELECT id FROM user_groups ORDER BY id");
        for (_, group) in ready_roles::groups() {
            assert!(groups.iter().any(|id| id == group.id), "{}", group.name);
        }
        assert!(!groups.iter().any(|id| id == previous_access::GROUP_ID));
        // The first administrator is in the group of administrators, which is
        // not one of a ready role.
        let held = names(&db, "SELECT group_id FROM group_members");
        assert!(held.iter().all(|id| ready_roles::by_group(id).is_none()));
        // The auditor is let into nothing.
        assert!(names(
            &db,
            &format!("SELECT resource_type FROM resource_permissions WHERE subject_id = '{AUDITOR_GROUP}'")
        )
        .is_empty());
    }

    /// A module that let everybody in lets in the people from before and the
    /// roles its manifest names. A default an administrator has set stays, and
    /// a second run changes nothing.
    #[test]
    fn a_module_open_to_everybody_stays_open_to_those_from_before() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let ada = repository::create_user_account(&db, "ada", "hash", "Ada", "").unwrap();
        db.write()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO addons (addon_id, name, version, package_id) VALUES
                     ('ml-1', 'ML', '1', 'ml-studio'), ('own-1', 'Own', '1', 'own');
                 INSERT INTO addon_permission_defaults
                     (addon_id, permission_id, grant_mode, updated_by) VALUES
                     ('ml-1', 'mlstudio.read', 'allow', NULL),
                     ('ml-1', 'mlstudio.write', 'allow', '{ada}'),
                     ('own-1', 'storage.read', 'allow', NULL);"
            ))
            .unwrap();
        let state = || {
            let entries = "SELECT addon_id || ' ' || permission_id || ' ' || subject_id || ' ' || \
                                  grant_mode FROM addon_permissions ORDER BY 1";
            let defaults =
                "SELECT addon_id || ' ' || permission_id FROM addon_permission_defaults \
                            ORDER BY 1";
            (names(&db, entries), names(&db, defaults))
        };
        let migrate = || {
            let conn = db.write().unwrap();
            let tx = conn.unchecked_transaction().unwrap();
            previous_access::keep(&tx).unwrap();
            create(&tx).unwrap();
            tx.commit().unwrap();
        };
        migrate();
        let everybody = previous_access::GROUP_ID;
        let after = (
            vec![format!("ml-1 mlstudio.read {everybody} allow")],
            vec![
                "ml-1 mlstudio.write".to_string(),
                "own-1 storage.read".to_string(),
            ],
        );
        assert_eq!(state(), after);
        migrate();
        assert_eq!(state(), after);
    }

    #[test]
    fn a_module_lets_its_roles_in_and_keeps_the_auditor_out() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, name, version) VALUES ('m-1', 'M', '1')",
                [],
            )
            .unwrap();
        // The use of its tools by agents, which the manifest does not declare.
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addon_permission_catalog (addon_id, permission_id) VALUES ('m-1', 'llm')",
                [],
            )
            .unwrap();
        let declared: Vec<AddonDeclaredPermission> = crate::addon::lifecycle::parse_manifest_toml(
            include_str!("../../ml_studio/app-manifest.toml"),
        )
        .unwrap()
        .declared_permissions;
        let modes = |group: &str| -> Vec<String> {
            let (rows, _) = list_permission_matrix(&db, "m-1").unwrap();
            let mut rows: Vec<_> = rows
                .into_iter()
                .filter(|row| row.subject_id == group)
                .map(|row| format!("{} {}", row.permission_id, row.grant_mode))
                .collect();
            rows.sort();
            rows
        };
        seed_module(&db, "m-1", &declared).unwrap();
        assert_eq!(
            modes(ANALYST_GROUP),
            ["mlstudio.read allow", "mlstudio.write allow"]
        );
        assert_eq!(
            modes(AUDITOR_GROUP),
            ["llm deny", "mlstudio.read deny", "mlstudio.write deny"]
        );

        // What an administrator has set since is not written over.
        for (permission, mode) in [("mlstudio.read", "deny"), ("mlstudio.write", "inherit")] {
            repository::upsert_permission(
                &db,
                "m-1",
                "group",
                ANALYST_GROUP,
                permission,
                mode,
                None,
            )
            .unwrap();
        }
        seed_module(&db, "m-1", &declared).unwrap();
        assert_eq!(
            modes(ANALYST_GROUP),
            ["mlstudio.read deny", "mlstudio.write inherit"]
        );
    }
}
