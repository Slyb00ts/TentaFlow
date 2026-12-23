// =============================================================================
// File: db/repository/previous_access.rs - who keeps the access everybody had
//
// Until migration 256 a model, an alias, a flow or a topic nobody wrote an
// entry for was open to everybody; now it is closed. The access people had by
// that is written down here as entries an administrator sees and takes away: a
// group with an entry for every model, alias, flow and topic, and every account
// there was as its member. A new installation has no such group.
//
// The nodes of a fleet are updated one after another, so this runs once on each
// of them against rows another node may have written already:
//   * the group has one id everywhere, and every node writes the same rows;
//   * they are stamped with the oldest time there is, so a removal made on an
//     updated node wins over this step on a node updated later, whichever of
//     the two is seen first;
//   * a node the group reached before its update adds only the accounts last
//     written on that node itself: the other nodes answer for theirs, and an
//     account made under the new rules gets nothing here.
// =============================================================================

use super::resource_permissions::EVERY;
use super::{
    group_changed_fields, group_member_changed_fields, group_member_resource_id, log_audit_conn,
    resource_permission_changed_fields, resource_permission_resource_id,
};
use crate::sync::core_capture::{record_core_write_capture, CoreWriteCapture};
use crate::sync::core_materializer::{
    local_stamp, stored_resource_version, write_resource_version,
};
use crate::sync::core_registry::{descriptor_for_kind, CoreSyncResourceKind as Kind};
use crate::sync::ledger::{FieldValue, HybridLogicalTimestamp};
use crate::sync::runtime::SqlWriteAction;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::BTreeMap;

pub use crate::auth::ready_roles::PREVIOUS_ACCESS_GROUP as GROUP_ID;
const NAME: &str = "Dotychczasowy dostęp";
const DESCRIPTION: &str = "Wszystkie modele, aliasy, przepływy i topiki, jak przed \
     wprowadzeniem uprawnień wpisywanych wprost. Osobę, która dostała rolę, można stąd usunąć.";

/// The kinds of resources that were open without an entry.
const WERE_OPEN: [&str; 4] = ["model", "alias", "flow", "topic"];

/// Writes rows that replicate, unless somebody has taken them away already.
pub(super) struct Rows<'a> {
    conn: &'a Connection,
    stamp: HybridLogicalTimestamp,
    written: i64,
}

impl<'a> Rows<'a> {
    /// Rows older than anything a person has changed.
    pub(super) fn oldest(conn: &'a Connection) -> Result<Self> {
        Ok(Self {
            conn,
            stamp: HybridLogicalTimestamp {
                wall_time_ms: 1,
                logical: 0,
                node_id: local_stamp(conn)?.node_id,
            },
            written: 0,
        })
    }

    /// Whether this row was removed: its last change is known, the row is not.
    /// Asked about a row that is not there.
    pub(super) fn removed(&self, kind: Kind, id: &str) -> Result<bool> {
        let version =
            stored_resource_version(self.conn, descriptor_for_kind(kind).resource_type, id)?;
        Ok(version.is_some())
    }

    pub(super) fn capture(
        &mut self,
        kind: Kind,
        id: &str,
        action: SqlWriteAction,
        fields: BTreeMap<String, FieldValue>,
    ) -> Result<()> {
        write_resource_version(
            self.conn,
            descriptor_for_kind(kind).resource_type,
            id,
            &self.stamp,
        )?;
        let mut capture = CoreWriteCapture::new(
            kind,
            crate::services::org::DEFAULT_ORG_ID,
            id,
            action,
            fields,
            None,
            self.stamp.clone(),
            crate::sync::runtime::core_epoch(),
        );
        // The journal goes out by this time: the group before its members.
        capture.created_at_ms += self.written;
        self.written += 1;
        record_core_write_capture(self.conn, &capture)
    }

    /// A group with a number of its own, under another name when a group is
    /// called that already.
    pub(super) fn group(&mut self, id: &str, name: &str, description: &str) -> Result<()> {
        let taken = exists(self.conn, "SELECT 1 FROM user_groups WHERE name = ?1", name)?;
        let name = if taken {
            format!("{name} ({id})")
        } else {
            name.to_string()
        };
        self.conn.execute(
            "INSERT INTO user_groups (id, name, description) VALUES (?1, ?2, ?3)",
            params![id, name, description],
        )?;
        self.capture(
            Kind::UserGroup,
            id,
            SqlWriteAction::Insert,
            group_changed_fields(Some(&name), Some(description)),
        )
    }

    /// An entry that allows `subject` the resource `id` of `kind`, [`EVERY`] for
    /// every one.
    pub(super) fn open(
        &mut self,
        kind: &str,
        id: &str,
        subject_type: &str,
        subject_id: &str,
    ) -> Result<()> {
        let entry = resource_permission_resource_id(kind, id, subject_type, subject_id);
        if self.removed(Kind::ResourcePermission, &entry)? {
            return Ok(());
        }
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO resource_permissions \
             (resource_type, resource_id, subject_type, subject_id, action, access_level) \
             VALUES (?1, ?2, ?3, ?4, '*', 'allow')",
            params![kind, id, subject_type, subject_id],
        )?;
        if added == 0 {
            return Ok(());
        }
        self.capture(
            Kind::ResourcePermission,
            &entry,
            SqlWriteAction::Update,
            resource_permission_changed_fields(
                kind,
                id,
                subject_type,
                subject_id,
                "*",
                Some("allow"),
            ),
        )
    }
}

pub(super) fn exists(conn: &Connection, query: &str, id: &str) -> Result<bool> {
    Ok(conn.query_row(&format!("SELECT EXISTS({query})"), [id], |row| row.get(0))?)
}

fn ids(conn: &Connection, query: &str) -> Result<Vec<String>> {
    let rows = conn
        .prepare(query)?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Migration 256.
pub(crate) fn keep(conn: &Connection) -> Result<()> {
    let accounts = ids(conn, "SELECT id FROM user_accounts ORDER BY id")?;
    if accounts.is_empty() {
        return Ok(());
    }
    let mut rows = Rows::oldest(conn)?;
    let own_node = rows.stamp.node_id.clone();

    let arrived = exists(conn, "SELECT 1 FROM user_groups WHERE id = ?1", GROUP_ID)?;
    if !arrived {
        if rows.removed(Kind::UserGroup, GROUP_ID)? {
            return Ok(());
        }
        rows.group(GROUP_ID, NAME, DESCRIPTION)?;
        for kind in WERE_OPEN {
            rows.open(kind, EVERY, "group", GROUP_ID)?;
        }
    }

    // An addon is no member of a group. Its own permission to use the bus
    // stays in front of these entries.
    for addon in ids(
        conn,
        "SELECT DISTINCT a.addon_id FROM addons a \
         JOIN addon_permission_catalog p ON p.addon_id = a.addon_id \
         WHERE p.permission_id IN ('bus.publish', 'bus.subscribe') ORDER BY a.addon_id",
    )? {
        rows.open("topic", EVERY, "addon", &addon)?;
    }

    let account_type = descriptor_for_kind(Kind::UserAccount).resource_type;
    let mut members = 0;
    for account in &accounts {
        if arrived
            && stored_resource_version(conn, account_type, account)?
                .is_some_and(|version| version.node_id != own_node)
        {
            continue;
        }
        let id = group_member_resource_id(GROUP_ID, account);
        if rows.removed(Kind::GroupMember, &id)? {
            continue;
        }
        let added = conn.execute(
            "INSERT OR IGNORE INTO group_members (group_id, user_id) VALUES (?1, ?2)",
            params![GROUP_ID, account],
        )?;
        if added == 0 {
            continue;
        }
        rows.capture(
            Kind::GroupMember,
            &id,
            SqlWriteAction::Insert,
            group_member_changed_fields(GROUP_ID, account),
        )?;
        members += 1;
    }

    // People a provider lets in without naming a group had the same access.
    // The table does not replicate, so every node does this for its own.
    let providers = conn.execute(
        "UPDATE sso_providers SET default_group_id = ?1 WHERE default_group_id IS NULL",
        [GROUP_ID],
    )?;
    if rows.written == 0 && providers == 0 {
        return Ok(());
    }
    let details = serde_json::json!({
        "name": NAME,
        "description": DESCRIPTION,
        "members": members,
        "sso_providers": providers,
        "migration": 253,
    });
    log_audit_conn(
        conn,
        None,
        None,
        if arrived {
            "iam.group.update"
        } else {
            "iam.group.create"
        },
        Some(&format!("group:{GROUP_ID}")),
        Some(&details.to_string()),
        None,
        Some(&own_node),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, repository, DbPool};

    fn migrate(db: &DbPool) {
        let conn = db.write().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        keep(&tx).unwrap();
        tx.commit().unwrap();
    }

    fn count(db: &DbPool, query: &str) -> i64 {
        let conn = db.read().unwrap();
        conn.query_row(query, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn a_new_installation_has_no_group_of_the_previous_access() {
        let db = db::init(std::path::Path::new(":memory:")).unwrap();
        assert!(count(&db, "SELECT COUNT(*) FROM user_accounts") > 0);
        assert!(repository::list_groups(&db)
            .unwrap()
            .iter()
            .all(|group| group.id != GROUP_ID));
    }

    /// People, addons and identity providers of an existing installation keep
    /// what they had, as entries; a second run changes nothing, and nobody
    /// comes back who was taken out.
    #[test]
    fn an_existing_installation_keeps_its_access_as_entries() {
        let db = db::init(std::path::Path::new(":memory:")).unwrap();
        let ada = repository::create_user_account(&db, "ada", "hash", "Ada", "").unwrap();
        db.write()
            .unwrap()
            .execute_batch(
                "INSERT INTO addons (addon_id, name, version)
                     VALUES ('feeder', 'Feeder', '1'), ('notes', 'Notes', '1');
                 INSERT INTO addon_permission_catalog (addon_id, permission_id)
                     VALUES ('feeder', 'bus.publish'), ('feeder', 'bus.subscribe'),
                            ('notes', 'storage.read');
                 INSERT INTO user_groups (id, name) VALUES ('g-own', 'Own');
                 INSERT INTO sso_providers
                     (name, provider_type, client_id, client_secret_encrypted, discovery_url,
                      default_group_id)
                     VALUES ('one', 'oidc', 'c', 'x', 'https://one.example', NULL),
                            ('two', 'oidc', 'c', 'x', 'https://two.example', 'g-own');",
            )
            .unwrap();
        let may = |what: &str| {
            let conn = db.read().unwrap();
            crate::auth::acl::may_use_model(&conn, &ada, what).unwrap()
        };
        assert!(!may("any-model"));

        migrate(&db);
        assert!(may("any-model"));
        let entries = || -> Vec<String> {
            let conn = db.read().unwrap();
            let mut entries = conn
                .prepare(
                    "SELECT resource_type || ' ' || resource_id || ' ' || subject_type || ' ' || \
                            subject_id || ' ' || access_level FROM resource_permissions ORDER BY 1",
                )
                .unwrap();
            let rows = entries.query_map([], |row| row.get(0)).unwrap();
            let all: Vec<String> = rows.collect::<rusqlite::Result<_>>().unwrap();
            // The groups of the ready roles come with entries of their own.
            all.into_iter()
                .filter(|entry| !entry.contains("group") || entry.contains(GROUP_ID))
                .collect()
        };
        let written = entries();
        assert_eq!(
            written,
            [
                format!("alias * group {GROUP_ID} allow"),
                format!("flow * group {GROUP_ID} allow"),
                format!("model * group {GROUP_ID} allow"),
                "topic * addon feeder allow".to_string(),
                format!("topic * group {GROUP_ID} allow"),
            ]
        );
        let provider = |name: &str| {
            repository::list_sso_providers(&db)
                .unwrap()
                .into_iter()
                .find(|provider| provider.name == name)
                .unwrap()
                .default_group_id
        };
        assert_eq!(provider("one").as_deref(), Some(GROUP_ID));
        assert_eq!(provider("two").as_deref(), Some("g-own"));

        repository::remove_user_from_group(&db, GROUP_ID, &ada).unwrap();
        migrate(&db);
        assert!(!may("any-model"));
        assert_eq!(entries(), written);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM audit_log WHERE action GLOB 'iam.group.*'"
            ),
            1,
            "one entry says it happened"
        );
    }
}
