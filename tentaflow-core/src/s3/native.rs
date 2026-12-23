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
//
//       The teardown removes only the files the instance writes into its
//       data directory (`DATA_DIR_FILES`); the platform then removes the
//       directory only when it is empty (`keeps_unknown_data`), so a volume
//       an administrator placed inside it survives the uninstall (review
//       S3-6-3 B5). New settings refuse such a path in the first place
//       (`super::check_volume_location`).
// =============================================================================

use std::path::PathBuf;

use anyhow::Result;

use crate::addon::native_apps::{DisableConsequence, NativeAppContext, TeardownEntry};
use crate::db::repository::s3 as repo;

/// Every file an instance writes into its data directory.
pub const DATA_DIR_FILES: &[&str] = &[
    "access_log.db",
    "access_log.db-wal",
    "access_log.db-shm",
    "access_log.db-journal",
    "token.key",
    "token.tmp",
];

pub fn native_init(ctx: &NativeAppContext) -> Result<()> {
    std::fs::create_dir_all(&ctx.data_dir)?;
    // The instance belongs to the organization it is installed in (owner
    // decision P16); recorded once, on install or on the first start of an
    // instance installed before it was.
    repo::s3_instance_org_record(ctx.db, ctx.addon_id, ctx.org_id)?;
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

/// Most buckets the question before a disable names; the rest is counted.
const NAMED_BUCKETS: usize = 20;

/// What disabling "Magazyn danych" takes away on this node: the programs that
/// use its buckets lose their files. Only the buckets of the asking
/// organization are named (owner decision P16); the store's own journal is
/// nobody's place for files.
pub fn native_disable_consequences(
    ctx: &NativeAppContext,
    viewer_org: &str,
) -> Result<Vec<DisableConsequence>> {
    let node = super::local_node_id();
    let serves = super::node_settings(ctx.db, ctx.addon_id, &node)?.is_some_and(|s| s.enabled);
    if !serves {
        // The app goes off on every node, so a node that keeps nothing still
        // has the question asked: the others answer it for themselves.
        let elsewhere = !repo::s3_hosts(ctx.db, ctx.addon_id)?.is_empty();
        return Ok(elsewhere
            .then(|| DisableConsequence {
                kind: "s3_no_files_here",
                effect: "kept",
                ..Default::default()
            })
            .into_iter()
            .collect());
    }
    let mut out = vec![DisableConsequence {
        kind: "s3_programs_cut_off",
        effect: "stops",
        ..Default::default()
    }];
    let journal = super::archive::archive_bucket(ctx.addon_id);
    let kept: Vec<_> = repo::s3_bucket_list(ctx.db, ctx.addon_id)?
        .into_iter()
        .filter(|b| b.home_node == node && !b.bucket.starts_with(&journal))
        .collect();
    let (own, others): (Vec<_>, Vec<_>) = kept.into_iter().partition(|b| b.org_id == viewer_org);
    let count = |n: usize| [("n".to_string(), n as i64)].into();
    if !own.is_empty() {
        let mut names: Vec<String> = own.iter().map(|b| b.bucket.clone()).collect();
        names.sort();
        let more = names.len() > NAMED_BUCKETS;
        names.truncate(NAMED_BUCKETS);
        names.extend(more.then(|| "…".to_string()));
        out.push(DisableConsequence {
            kind: "s3_buckets_stop",
            effect: "stops",
            count_vars: count(own.len()),
            names,
        });
    }
    if !others.is_empty() {
        out.push(DisableConsequence {
            kind: "s3_buckets_stop_other",
            effect: "stops",
            count_vars: count(others.len()),
            ..Default::default()
        });
    }
    Ok(out)
}

pub fn native_teardown_plan(ctx: &NativeAppContext) -> Result<Vec<TeardownEntry>> {
    let mut plan = vec![TeardownEntry {
        path: ctx.data_dir.clone(),
        kind: "data_dir",
        description: std::borrow::Cow::Borrowed(
            "instance data directory (access log, listing token key); anything else in it \
             is kept",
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
    for name in DATA_DIR_FILES {
        match std::fs::remove_file(ctx.data_dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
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
            public_url: None,
            durability: "strict".into(),
            access_log_retention_days: 30,
            access_log_archive_days: 365,
            enabled: true,
            index_db: None,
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
        assert!(removed[0].org_trusted);
        assert_eq!(removed[0].keys.len(), 2);

        // Another organization's administrator, and a platform administrator
        // (the organization is known), purge nothing (owner decision P17).
        for scope in [
            repo::RemovedScope {
                org_admin_of: Some("org-other"),
                platform_admin: true,
            },
            repo::RemovedScope {
                org_admin_of: None,
                platform_admin: true,
            },
        ] {
            assert_eq!(
                repo::s3_removed_instance_purge(&db, INSTANCE, scope, Some("u-admin"), None)
                    .unwrap(),
                None
            );
        }
        assert_eq!(keys(), 2);
        assert_eq!(
            repo::s3_removed_instance_purge(
                &db,
                INSTANCE,
                repo::RemovedScope {
                    org_admin_of: Some("org-lab"),
                    platform_admin: false,
                },
                Some("u-admin"),
                None
            )
            .unwrap(),
            Some(2)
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

    /// The switch of the app asks first and names the buckets the programs
    /// lose: those of the asking organization by name, others by number, the
    /// store's own journal not at all.
    #[test]
    fn a_disable_names_the_buckets_that_stop_being_available() {
        let db = db();
        let ctx = NativeAppContext {
            db: &db,
            addon_id: INSTANCE,
            org_id: "org-lab",
            data_dir: PathBuf::from("/nowhere"),
        };
        let kinds = || {
            native_disable_consequences(&ctx, "org-lab")
                .unwrap()
                .into_iter()
                .map(|c| (c.kind, c.count_vars.get("n").copied(), c.names))
                .collect::<Vec<_>>()
        };
        assert!(
            kinds().is_empty(),
            "a store that runs nowhere takes nothing"
        );
        let host = |node: &str, enabled: bool| {
            let mut s = super::super::default_settings("/srv/s3".into());
            s.enabled = enabled;
            let value = serde_json::to_string(&s).unwrap();
            let key = super::super::settings_key(node);
            crate::db::repository::upsert_addon_config_value(
                &db, INSTANCE, &key, &value, false, None,
            )
            .unwrap();
        };
        host("node-x", true);
        assert_eq!(kinds(), [("s3_no_files_here", None, vec![])]);

        let here = super::super::local_node_id();
        host(&here, true);
        let journal = super::super::archive::archive_bucket(INSTANCE);
        db.write()
            .unwrap()
            .execute_batch(
                "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) VALUES \
                 ('org-lab', 'org-lab', 'org-lab', ''), ('org-2', 'org-2', 'org-2', '')",
            )
            .unwrap();
        for (bucket, org, node) in [
            ("wyniki", "org-lab", here.as_str()),
            ("dicom", "org-lab", &here),
            ("obcy", "org-2", &here),
            ("dalej", "org-lab", "node-x"),
            (&journal, "org-lab", &here),
        ] {
            db.write()
                .unwrap()
                .execute(
                    "INSERT INTO s3_buckets (instance_id, bucket, bucket_id, org_id, owner_kind, \
                     owner_id, created_at, home_node, updated_at) \
                     VALUES (?1, ?2, ?2, ?3, 'user', 'u-1', 7, ?4, 7)",
                    rusqlite::params![INSTANCE, bucket, org, node],
                )
                .unwrap();
        }
        assert_eq!(
            kinds(),
            [
                ("s3_programs_cut_off", None, vec![]),
                (
                    "s3_buckets_stop",
                    Some(2),
                    vec!["dicom".to_string(), "wyniki".into()]
                ),
                ("s3_buckets_stop_other", Some(1), vec![]),
            ]
        );
        host(&here, false);
        assert_eq!(kinds(), [("s3_no_files_here", None, vec![])]);
    }
}

/// Review S3-6-3 B5: a volume in, at or around the instance data
/// directory, or in the data directory the instance has in another
/// organization (an uninstall removes those too), set before this build
/// refused such a path, through the whole lifecycle: the instance no longer
/// starts on it, the uninstall removes the instance's own files only, and
/// the volume with its buckets, legal holds included, reads back afterwards.
/// A volume on its own path is untouched and the empty data directory goes.
#[cfg(test)]
mod volume_location_tests {
    use super::*;
    use std::sync::Arc;
    use tentaflow_protocol::s3::S3NodeSettings;
    use tentaflow_s3::store::{Engine, EngineConfig};

    fn db() -> crate::db::DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn install(db: &crate::db::DbPool, addon_id: &str) {
        let manifest = crate::addon::lifecycle::rewrite_manifest_for_instance(
            include_str!("app-manifest.toml"),
            addon_id,
            repo::S3_PACKAGE_ID,
            &std::collections::BTreeMap::new(),
        )
        .unwrap();
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, name, version, package_id, package_version, \
                 runtime, is_enabled, manifest_json) \
                 VALUES (?1, 's3', '1.0.0', ?2, '1.0.0', 'native', 1, ?3)",
                rusqlite::params![addon_id, repo::S3_PACKAGE_ID, manifest],
            )
            .unwrap();
    }

    fn settings(volume: &std::path::Path) -> S3NodeSettings {
        S3NodeSettings {
            volume_path: volume.display().to_string(),
            bind: "127.0.0.1:0".into(),
            plain_bind: None,
            region: "us-east-1".into(),
            tls_cert_path: None,
            tls_key_path: None,
            public_url: None,
            durability: "strict".into(),
            access_log_retention_days: 30,
            access_log_archive_days: 365,
            enabled: true,
            index_db: None,
        }
    }

    fn engine(vol: &std::path::Path, registry: &std::path::Path, instance: &str) -> Arc<Engine> {
        let platform = tentaflow_s3::platform::StaticPlatform::new(
            [("ak".to_string(), "sk".to_string())],
            Some(registry.join("registry.json")),
        )
        .unwrap();
        // As `start_locked` does: the engine refuses a database behind a link,
        // and the temporary directory of macOS is one.
        let mut cfg = EngineConfig::new(super::super::resolve(vol).unwrap());
        cfg.ids = Some((instance.to_string(), super::super::local_node_id()));
        Engine::open(cfg, Arc::new(platform)).unwrap()
    }

    const RESULT: &[u8] = b"wynik badania";

    /// A bucket with one object under legal hold, as a running instance
    /// writes it.
    async fn write_result(vol: &std::path::Path, registry: &std::path::Path, instance: &str) {
        let e = engine(vol, registry, instance);
        e.create_bucket("wyniki", &Default::default(), true)
            .await
            .unwrap();
        let p = tentaflow_s3::store::engine::PutParams {
            content_length: Some(RESULT.len() as u64),
            content_md5: None,
            checksum: Default::default(),
            meta: Default::default(),
            cond: tentaflow_s3::store::meta::WriteCond::None,
            lock: tentaflow_s3::store::lock::LockRequest {
                retention: None,
                legal_hold: Some(true),
            },
            tags: Vec::new(),
            actor: None,
            sse: Default::default(),
        };
        let body: tentaflow_s3::store::io::BodyStream = Box::pin(futures::stream::iter(vec![Ok(
            bytes::Bytes::from_static(RESULT),
        )]));
        e.put_object("wyniki", "k", body, p).await.unwrap();
        e.close();
    }

    async fn read_result(
        vol: &std::path::Path,
        registry: &std::path::Path,
        instance: &str,
    ) -> Vec<u8> {
        use futures::StreamExt;
        let e = engine(vol, registry, instance);
        let mut o = e
            .get_object("wyniki", "k", Default::default())
            .await
            .unwrap_or_else(|err| panic!("{}: {err}", vol.display()));
        let mut got = Vec::new();
        let mut s = o.body.take().unwrap();
        while let Some(c) = s.next().await {
            got.extend_from_slice(&c.unwrap());
        }
        e.close();
        got
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_uninstall_never_removes_a_volume_in_the_data_directory() {
        let elsewhere = tempfile::tempdir().unwrap();
        for case in ["equal", "nested", "other_org", "separate"] {
            let db = db();
            let instance = format!("s3-b5{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
            install(&db, &instance);
            let data_dir = super::super::instance_data_dir(&instance).unwrap();
            std::fs::create_dir_all(&data_dir).unwrap();
            let other_org_dir = crate::paths::orgs_dir()
                .join("org-s3b5")
                .join("addons")
                .join(&instance);
            let vol = match case {
                "equal" => data_dir.clone(),
                "nested" => data_dir.join("volume"),
                "other_org" => other_org_dir.join("volume"),
                _ => elsewhere.path().join(&instance),
            };
            let registry = elsewhere.path().join(format!("{instance}-registry"));
            std::fs::create_dir_all(&registry).unwrap();
            // Settings stored before the location was checked.
            crate::db::repository::upsert_addon_config_value(
                &db,
                &instance,
                &super::super::settings_key(&super::super::local_node_id()),
                &serde_json::to_string(&settings(&vol)).unwrap(),
                false,
                None,
            )
            .unwrap();
            // What the instance wrote while it ran on that path.
            write_result(&vol, &registry, &instance).await;
            for f in ["access_log.db", "token.key"] {
                std::fs::write(data_dir.join(f), b"x").unwrap();
            }
            if case != "separate" {
                let err = super::super::start(&db, &instance, &data_dir).unwrap_err();
                assert!(format!("{err:#}").contains("overlaps"), "{case}: {err:#}");
            }

            crate::addon::lifecycle::uninstall_instance(&instance, &db).unwrap();

            for f in ["access_log.db", "token.key"] {
                assert!(!data_dir.join(f).exists(), "{case}: {f} left");
            }
            assert_eq!(
                data_dir.exists(),
                matches!(case, "equal" | "nested"),
                "{case}"
            );
            assert_eq!(other_org_dir.exists(), case == "other_org", "{case}");
            assert_eq!(
                read_result(&vol, &registry, &instance).await,
                RESULT,
                "{case}"
            );
            let _ = std::fs::remove_dir_all(&data_dir);
            let _ = std::fs::remove_dir_all(&other_org_dir);
        }
    }

    /// Review S3-6-3 B5, audit N22: new settings refuse a volume equal to,
    /// inside or around a directory the platform removes on its own, also
    /// through a symbolic link, and one overlapping another instance's
    /// volume on this node.
    #[test]
    fn settings_refuse_a_volume_the_platform_would_remove() {
        let db = db();
        let (a, b) = ("s3-0000b5aa", "s3-0000b5bb");
        install(&db, a);
        install(&db, b);
        let node = super::super::local_node_id();
        let data_dir = super::super::instance_data_dir(a).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        std::fs::create_dir_all(&data_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&data_dir, &link).unwrap();
        let set = |instance: &str, vol: &std::path::Path| {
            super::super::set_node_settings(&db, instance, &node, &settings(vol), "u-admin")
        };
        let err = set(a, &data_dir.join("../..")).unwrap_err();
        assert!(format!("{err:#}").contains("'..'"), "{err:#}");
        for vol in [
            data_dir.clone(),
            data_dir.join("volume"),
            crate::paths::tentaflow_home().to_path_buf(),
            crate::paths::orgs_dir().join("org-x/addons/s3-other/vol"),
            crate::addon::bundled::packages_root().join("s3/1.0.0/vol"),
            #[cfg(unix)]
            link.join("volume"),
        ] {
            let err = set(a, &vol).unwrap_err();
            assert!(format!("{err:#}").contains("overlaps"), "{vol:?}: {err:#}");
        }
        set(a, &tmp.path().join("vol-a")).unwrap();
        let err = set(b, &tmp.path().join("vol-a/inner")).unwrap_err();
        assert!(format!("{err:#}").contains(a), "{err:#}");
        set(b, &tmp.path().join("vol-b")).unwrap();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Review S3-8-1 R-5: the settings that make a node a host and their
    /// audit entry come together.
    #[test]
    fn an_interrupted_first_configuration_leaves_nothing_behind() {
        let db = db();
        let instance = "s3-0000b5dd";
        install(&db, instance);
        let node = super::super::local_node_id();
        let tmp = tempfile::tempdir().unwrap();
        let set = || {
            let s = settings(&tmp.path().join("vol"));
            super::super::set_node_settings(&db, instance, &node, &s, "u-admin")
        };
        let written = || -> (i64, i64) {
            let conn = db.read().unwrap();
            let count = |sql: &str| conn.query_row(sql, [], |r| r.get(0)).unwrap();
            (
                count("SELECT COUNT(*) FROM addon_config WHERE addon_id = 's3-0000b5dd'"),
                count("SELECT COUNT(*) FROM audit_log WHERE action LIKE 's3.instance.%'"),
            )
        };
        let before = written();
        db.write()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER interrupted BEFORE INSERT ON audit_log \
                 BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
            )
            .unwrap();
        set().unwrap_err();
        assert_eq!(written(), before);
        db.write()
            .unwrap()
            .execute_batch("DROP TRIGGER interrupted;")
            .unwrap();
        set().unwrap();
        assert_eq!(written(), (before.0 + 1, before.1 + 1));
    }

    /// A new host waits for the keys of the first one, so there is one set of
    /// them. It does not wait when it keeps buckets already (a restart while
    /// the first host is down), nor when it is the first itself: the earliest,
    /// then the smaller node id, of those still in the mesh.
    #[test]
    fn a_new_host_waits_for_the_keys_of_the_first_one() {
        let db = db();
        let instance = "s3-0000b5ee";
        install(&db, instance);
        let node = super::super::local_node_id();
        let tmp = tempfile::tempdir().unwrap();
        let s = settings(&tmp.path().join("vol"));
        let write = |sql: &str, args: &[&dyn rusqlite::ToSql]| {
            db.write().unwrap().execute(sql, args).unwrap();
        };
        let waits = || {
            super::super::waits_for_keys(&db, instance, &node)
                .unwrap()
                .map(|fault| fault.text)
                .unwrap_or_default()
        };
        super::super::set_node_settings(&db, instance, &node, &s, "u-admin").unwrap();
        assert_eq!(waits(), "", "the only host");
        for (other, since) in [("node-late", i64::MAX), ("node-a", 5), ("node-b", 5)] {
            write(
                "INSERT INTO addon_config (addon_id, key, value, is_secret) \
                 VALUES (?1, '__s3_node/' || ?2, json_object('host_since', ?3), 0)",
                &[&instance, &other, &since],
            );
            let first = if since == 5 { "node-a" } else { "" };
            assert!(waits().contains(first) && waits().is_empty() == first.is_empty());
        }
        // Saving the settings again does not make it a newer host.
        let since = || repo::s3_hosts(&db, instance).unwrap()[2].clone();
        let before = since();
        super::super::set_node_settings(&db, instance, &node, &s, "u-admin").unwrap();
        assert_eq!(
            (since(), before.0.as_str()),
            (before.clone(), node.as_str())
        );

        let data_dir = super::super::instance_data_dir(instance).unwrap();
        assert!(!super::super::start(&db, instance, &data_dir).unwrap());
        assert!(super::super::last_error(instance)
            .unwrap()
            .contains("node-a"));
        write(
            "INSERT INTO s3_instance_keys (instance_id, kind, key_id, encrypted_key, created_at) \
             VALUES (?1, 'kek', 'k', 'x', 1)",
            &[&instance],
        );
        assert_eq!(waits(), "", "the keys are here");
        write("DELETE FROM s3_instance_keys", &[]);
        write(
            "INSERT INTO s3_buckets (instance_id, bucket, bucket_id, org_id, owner_kind, \
             owner_id, created_at, home_node, updated_at) \
             VALUES (?1, 'mine', 'id-1', 'org-1', 'user', 'u-1', 7, ?2, 7)",
            &[&instance, &node],
        );
        assert_eq!(waits(), "", "it keeps a bucket");
        write("DELETE FROM s3_buckets", &[]);
        write("INSERT INTO revoked_nodes (node_id) VALUES ('node-a')", &[]);
        assert!(waits().contains("node-b"), "a removed node is no host");
        write("INSERT INTO revoked_nodes (node_id) VALUES ('node-b')", &[]);
        assert_eq!(waits(), "", "now it is the first");
    }

    /// Review S3-6-4 B5, the other direction: a storage category moving
    /// from `old` to `new` is refused when either path overlaps the volume
    /// an instance's settings name on this node, also through a link, and
    /// when `new` holds or lies in any volume tree, whatever the settings
    /// say. Links below `new` are not followed.
    #[test]
    fn a_category_move_never_carries_or_lands_in_a_volume() {
        let db = db();
        let instance = "s3-0000b5cc";
        install(&db, instance);
        let node = super::super::local_node_id();
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path();
        let vol = t.join("srv/volume");
        std::fs::create_dir_all(&vol).unwrap();
        super::super::set_node_settings(&db, instance, &node, &settings(&vol), "u-admin").unwrap();
        let check = |old: &std::path::Path, new: &std::path::Path| {
            super::super::check_category_move(&db, old, new)
        };
        let free = t.join("models");
        check(&free, &t.join("models-new")).unwrap();
        let mut settled = vec![
            (t.join("srv"), free.clone()),
            (free.clone(), t.join("srv")),
            (free.clone(), vol.join("models")),
        ];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(t.join("srv"), t.join("link")).unwrap();
            settled.push((free.clone(), t.join("link/volume/models")));
            settled.push((t.join("link"), free.clone()));
        }
        for (old, new) in settled {
            let err = check(&old, &new).unwrap_err();
            assert!(
                format!("{err:#}").contains(instance),
                "{old:?} -> {new:?}: {err:#}"
            );
        }

        let orphan = t.join("area/deep/orphan");
        std::fs::create_dir_all(orphan.join(".tfs3")).unwrap();
        for new in [t.join("area"), orphan.clone(), orphan.join("models")] {
            let err = check(&free, &new).unwrap_err();
            assert!(
                format!("{err:#}").contains("holds or lies in an S3 volume"),
                "{new:?}: {err:#}"
            );
        }
        #[cfg(unix)]
        {
            std::fs::create_dir_all(t.join("clean")).unwrap();
            std::os::unix::fs::symlink(t.join("area"), t.join("clean/to-area")).unwrap();
            check(&free, &t.join("clean")).unwrap();
        }
    }

    /// Review S3-6-4 B5, the layout it gives: A is the data directory of an
    /// installed WASM addon, a link outside the platform directories points
    /// to A/sub and the volume path is `<link>/../volume`, which the system
    /// resolves into A. Settings and the start refuse it before anything is
    /// written. A volume already in A from when such a path was admitted
    /// outlives A's uninstall after the settings moved elsewhere; the rest
    /// of A goes.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_volume_reaching_another_addon_through_a_link_is_refused_and_kept() {
        let db = db();
        let suffix = &uuid::Uuid::new_v4().simple().to_string()[..6];
        let instance = format!("s3-b5l{suffix}");
        let addon = format!("wasm-b5l{suffix}");
        install(&db, &instance);
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addons (addon_id, name, version, package_id, package_version, \
                 runtime, is_enabled, manifest_json) \
                 VALUES (?1, 'm', '1.0.0', 'm', '1.0.0', 'wasm', 1, ?2)",
                rusqlite::params![
                    addon,
                    "[addon]\nid = \"m\"\nname = \"M\"\nversion = \"1.0.0\"\n\
                     wasm_file = \"addon.wasm\"\n"
                ],
            )
            .unwrap();
        let a =
            crate::addon::fs_sandbox::addon_data_dir(crate::services::org::DEFAULT_ORG_ID, &addon)
                .unwrap();
        std::fs::create_dir_all(a.join("sub")).unwrap();
        std::fs::write(a.join("sub/state.json"), b"{}").unwrap();
        let srv = tempfile::tempdir().unwrap();
        let link = srv.path().join("link");
        std::os::unix::fs::symlink(a.join("sub"), &link).unwrap();
        let vol = link.join("../volume");
        let node = super::super::local_node_id();
        let data_dir = super::super::instance_data_dir(&instance).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let registry = srv.path().join("registry");
        std::fs::create_dir_all(&registry).unwrap();

        let err =
            super::super::set_node_settings(&db, &instance, &node, &settings(&vol), "u-admin")
                .unwrap_err();
        assert!(format!("{err:#}").contains("'..'"), "{err:#}");
        // Settings stored before the check, by an older version.
        let key = super::super::settings_key(&node);
        let store = |v: &std::path::Path| {
            crate::db::repository::upsert_addon_config_value(
                &db,
                &instance,
                &key,
                &serde_json::to_string(&settings(v)).unwrap(),
                false,
                None,
            )
            .unwrap()
        };
        store(&vol);
        let err = super::super::start(&db, &instance, &data_dir).unwrap_err();
        assert!(format!("{err:#}").contains("'..'"), "{err:#}");
        assert!(!a.join("volume").exists(), "the refused start wrote into A");
        // The same place written without `..`, through the link's target.
        let err = super::super::set_node_settings(
            &db,
            &instance,
            &node,
            &settings(&a.join("volume")),
            "u-admin",
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("overlaps"), "{err:#}");

        // The volume an older version let the instance write into A.
        write_result(&a.join("volume"), &registry, &instance).await;
        store(&srv.path().join("volume-new"));
        crate::addon::lifecycle::uninstall_instance(&addon, &db).unwrap();
        assert!(!a.join("sub").exists(), "the rest of A is removed");
        assert!(a.join("volume/.tfs3/format.json").is_file());
        assert_eq!(
            read_result(&a.join("volume"), &registry, &instance).await,
            RESULT
        );
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
