// =============================================================================
// File: s3/native.rs - lifecycle hooks of the "Magazyn danych" native app.
//
//       `on_enable` runs at boot for every enabled instance and on every
//       reconcile, so it is idempotent: it starts the instance only on a node
//       with settings for it and restarts it only when they changed.
//
//       Owner decision P13: an uninstall never deletes the instance keys, on
//       any node. The teardown removes the registrations (buckets, access
//       keys with their service API keys and ACL rows, secrets) and the data
//       dir; the volume is left in place, and the instance keys stay on every
//       node that held them as "keys of a removed instance" until an
//       administrator exports them (`S3RemovedInstanceKeysExportRequest`) and
//       purges them with a typed confirmation (`S3RemovedInstanceKeysPurge-
//       Request`). Nothing is decided from what a volume seems to hold, so an
//       unmounted volume, a changed path or a write racing the uninstall can
//       no longer cost the keys (audit S3-6-2 N1, N12; review B2, B3, W4).
// =============================================================================

use std::path::PathBuf;

use anyhow::Result;

use crate::addon::native_apps::{NativeAppContext, TeardownEntry};
use crate::db::repository::s3 as repo;

pub fn native_init(ctx: &NativeAppContext) -> Result<()> {
    std::fs::create_dir_all(&ctx.data_dir)?;
    Ok(())
}

pub fn native_on_enable(ctx: &NativeAppContext) -> Result<()> {
    native_init(ctx)?;
    super::start(ctx.db, ctx.addon_id, &ctx.data_dir)?;
    Ok(())
}

pub fn native_on_disable(ctx: &NativeAppContext) {
    super::stop(ctx.addon_id);
}

pub fn native_teardown_plan(ctx: &NativeAppContext) -> Result<Vec<TeardownEntry>> {
    let mut plan = vec![TeardownEntry {
        path: ctx.data_dir.clone(),
        kind: "data_dir",
        description: std::borrow::Cow::Borrowed(
            "instance data directory (access log, listing token key)",
        ),
        removed: true,
        ..Default::default()
    }];
    if let Some(settings) = super::node_settings(ctx.db, ctx.addon_id, &super::local_node_id())? {
        plan.push(TeardownEntry {
            path: PathBuf::from(settings.volume_path),
            kind: "s3_volume",
            description: std::borrow::Cow::Borrowed(
                "S3 volume with the objects of this instance (left in place)",
            ),
            removed: false,
            ..Default::default()
        });
    }
    plan.push(TeardownEntry {
        path: PathBuf::new(),
        kind: "s3_instance_keys",
        description: std::borrow::Cow::Borrowed(
            "encryption keys of the instance, kept on every node as keys of a removed \
             instance until an administrator exports and purges them",
        ),
        removed: false,
        ..Default::default()
    });
    Ok(plan)
}

pub fn native_teardown(ctx: &NativeAppContext) -> Result<()> {
    super::stop(ctx.addon_id);
    let node = super::local_node_id();
    let (buckets, keys) =
        repo::s3_instance_purge(ctx.db, ctx.addon_id, ctx.org_id, None, Some(&node))?;
    tracing::info!(
        "s3 instance {}: teardown removed {buckets} bucket rows and {keys} access keys; \
         the instance keys stay as keys of a removed instance",
        ctx.addon_id
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::s3::S3NodeSettings;

    const INSTANCE: &str = "s3-0000bbbb";

    fn db() -> crate::db::DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        std::sync::Arc::new(crate::db::Db::from_connection(conn))
    }

    /// Owner decision P13 (audit S3-6-2 N1, review B2): a teardown never
    /// deletes the instance keys - not on the node where the administrator
    /// clicked, not on a node the removal reached by sync (whose settings
    /// row is already gone), not with an unmounted or changed volume. They
    /// stay as keys of a removed instance of the organization, and the plan
    /// says so; a purge by hand removes them with its audit entry.
    #[test]
    fn teardown_keeps_the_instance_keys_on_every_path() {
        let db = db();
        let dir = tempfile::tempdir().unwrap();
        let cipher = crate::crypto::SettingsCipher::new(&[5u8; 32]);
        super::super::security::create_first(&db, &cipher, INSTANCE, "kek").unwrap();
        super::super::security::create_first(&db, &cipher, INSTANCE, "sts").unwrap();
        let ctx = NativeAppContext {
            db: &db,
            addon_id: INSTANCE,
            org_id: "org-lab",
            data_dir: dir.path().join("data-dir"),
        };
        let keys = || {
            repo::s3_instance_key_list(&db, Some(INSTANCE))
                .unwrap()
                .len()
        };
        // A node whose settings point at a volume that is not mounted.
        let settings = S3NodeSettings {
            volume_path: dir.path().join("not-mounted").display().to_string(),
            bind: "127.0.0.1:0".into(),
            plain_bind: None,
            region: "us-east-1".into(),
            tls_cert_path: None,
            tls_key_path: None,
            durability: "strict".into(),
            access_log_retention_days: 30,
            access_log_archive_days: 365,
        };
        let settings_key = super::super::settings_key(&super::super::local_node_id());
        crate::db::repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            &settings_key,
            &serde_json::to_string(&settings).unwrap(),
            false,
            None,
        )
        .unwrap();
        let plan = native_teardown_plan(&ctx).unwrap();
        assert!(plan.iter().all(|e| !e.blocks));
        assert!(plan
            .iter()
            .any(|e| e.kind == "s3_instance_keys" && !e.removed));
        assert!(plan.iter().any(|e| e.kind == "s3_volume" && !e.removed));
        native_teardown(&ctx).unwrap();
        assert_eq!(keys(), 2);
        // The replicated path: the materializer removed the settings row
        // before the hook runs; the hook runs again.
        crate::db::repository::delete_addon_config_value(&db, INSTANCE, &settings_key).unwrap();
        native_teardown(&ctx).unwrap();
        assert_eq!(keys(), 2);

        let removed = repo::s3_removed_instance_list(&db).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].instance_id, INSTANCE);
        assert_eq!(removed[0].org_id.as_deref(), Some("org-lab"));
        assert_eq!(removed[0].keys.len(), 2);

        assert_eq!(
            repo::s3_removed_instance_purge(&db, INSTANCE, Some("u-admin"), None).unwrap(),
            2
        );
        assert_eq!(keys(), 0);
        assert!(repo::s3_removed_instance_list(&db).unwrap().is_empty());
        let conn = db.read().unwrap();
        let audited: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE action = 's3.removed_instance.keys_purge'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(audited, 1);
    }
}
