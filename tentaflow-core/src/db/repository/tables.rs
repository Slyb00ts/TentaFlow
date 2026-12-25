// =============================================================================
// File: db/repository/tables.rs - where "Tabele i zapytania" works and what it
//       holds in the store.
//
//       The settings go to every node with the app's configuration, so any of
//       them knows which bucket and which keys belong to the tables. The
//       passwords of the programs stay in `addon_secrets` of the node they
//       run on.
// =============================================================================

use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use tentaflow_protocol::tables::TablesLimits;

use super::s3::DbS3Bucket;
use super::{acquire_read, log_audit_tx, upsert_addon_config_value_tx, with_writer_tx};
use crate::db::DbPool;

/// `[addon].id` in `tables/app-manifest.toml`.
pub const TABLES_PACKAGE_ID: &str = "tables";
/// Owns the bucket of the tables in the store. No key has this identity.
pub const TABLES_OWNER: &str = "key:tentaflow-tables";
/// The folder of that bucket with the copies of the list of tables. They hold
/// the secrets of the programs.
pub const TABLES_COPIES: &str = "kopie-spisu";

const SETTINGS_KEY: &str = "__tables";
const SECRETS_KEY: &str = "programs";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesSettings {
    /// The organization the tables belong to.
    pub org_id: String,
    /// The node the programs run on, the one that keeps the bucket.
    pub node_id: String,
    pub store_instance: String,
    pub bucket: String,
    pub bucket_id: String,
    /// Ids of the programs' keys to the store.
    pub keys: Vec<String>,
    pub on: bool,
    #[serde(default)]
    pub limits: TablesLimits,
}

/// The settings of the app, if it was ever turned on. It has one instance.
pub fn tables_settings(pool: &DbPool) -> Result<Option<TablesSettings>> {
    let conn = acquire_read(pool)?;
    let text: Option<String> = conn
        .prepare_cached(
            "SELECT c.value FROM addon_config c JOIN addons a ON a.addon_id = c.addon_id \
             WHERE a.package_id = ?1 AND c.key = ?2",
        )?
        .query_row(rusqlite::params![TABLES_PACKAGE_ID, SETTINGS_KEY], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(text.map(|t| serde_json::from_str(&t)).transpose()?)
}

/// The instance of the app, when it is installed. It has one.
pub fn tables_instance(pool: &DbPool) -> Result<Option<String>> {
    let conn = acquire_read(pool)?;
    let id = conn
        .prepare_cached("SELECT addon_id FROM addons WHERE package_id = ?1 ORDER BY addon_id")?
        .query_row([TABLES_PACKAGE_ID], |r| r.get(0))
        .optional()?;
    Ok(id)
}

/// Saves the settings with an audit entry named `action`. `secrets`: the
/// sealed secrets of the programs, when they are new.
pub fn tables_settings_set(
    pool: &DbPool,
    instance_id: &str,
    settings: &TablesSettings,
    secrets: Option<&str>,
    action: &str,
    actor_user_id: &str,
) -> Result<()> {
    let value = serde_json::to_string(settings)?;
    with_writer_tx(pool, |tx| {
        upsert_addon_config_value_tx(
            tx,
            instance_id,
            SETTINGS_KEY,
            &value,
            false,
            Some(actor_user_id),
        )?;
        if let Some(sealed) = secrets {
            // No user: the table's unique key does not see two rows of nobody.
            tx.execute(
                "DELETE FROM addon_secrets WHERE addon_id = ?1 AND user_id IS NULL AND key = ?2",
                rusqlite::params![instance_id, SECRETS_KEY],
            )?;
            tx.execute(
                "INSERT INTO addon_secrets (addon_id, key, value_encrypted) VALUES (?1, ?2, ?3)",
                rusqlite::params![instance_id, SECRETS_KEY, sealed],
            )?;
        }
        log_audit_tx(
            tx,
            Some(actor_user_id),
            Some(instance_id),
            action,
            Some(&format!("s3_bucket:{}", settings.bucket)),
            Some(&value),
            None,
            Some(&settings.node_id),
        )
    })
}

/// The sealed secrets of the programs.
pub fn tables_secrets(pool: &DbPool, instance_id: &str) -> Result<Option<String>> {
    super::get_addon_secret(pool, instance_id, None, SECRETS_KEY)
}

/// The settings, when `bucket` keeps the tables of an installed app. Its
/// files are then for the programs' own keys only: whoever reached them
/// another way would go around the rights to the tables.
pub fn tables_in(pool: &DbPool, bucket: &DbS3Bucket) -> Result<Option<TablesSettings>> {
    if bucket.owner_subject() != TABLES_OWNER {
        return Ok(None);
    }
    let here = |s: &TablesSettings| {
        s.store_instance == bucket.instance_id && s.bucket_id == bucket.bucket_id
    };
    Ok(tables_settings(pool)?.filter(here))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_secrets_take_the_place_of_the_old() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let settings = TablesSettings {
            org_id: "org-1".into(),
            node_id: "node-1".into(),
            store_instance: "s3-1".into(),
            bucket: "tables".into(),
            bucket_id: "b-1".into(),
            keys: vec!["TF1".into()],
            on: true,
            limits: TablesLimits::default(),
        };
        for sealed in ["first", "second"] {
            let done = tables_settings_set(&db, "tables", &settings, Some(sealed), "t", "u-1");
            done.unwrap();
            let kept = tables_secrets(&db, "tables").unwrap();
            assert_eq!(kept.as_deref(), Some(sealed));
        }
    }
}
