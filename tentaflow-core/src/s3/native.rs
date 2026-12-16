// =============================================================================
// File: s3/native.rs - lifecycle hooks of the "Magazyn danych" native app.
//
//       `on_enable` runs at boot for every enabled instance and on every
//       reconcile, so it is idempotent: it starts the instance only on a node
//       with settings for it and restarts it only when they changed.
//       Teardown removes the instance's rows (buckets, keys with their service
//       API keys and ACL rows, secrets, instance keys) and the data dir; the
//       volume is left in place for the administrator to remove.
//
//       Owner decision P9 (audit finding B1): the teardown REFUSES while this
//       node's volume still holds object data of the instance (a version that
//       is not a delete marker, an upload in progress, or a data file).
//       Removing the instance keys then would leave every SSE-S3 object
//       unreadable, and locked objects are never bypassed. Each node
//       publishes what its teardown would refuse, so an uninstall started on
//       another node is refused before it replicates. The way out is to
//       delete the objects (after their retention), or to keep the data: export
//       the key bundle (`KeyBundleExportRequest`) and import it where the
//       volume goes.
// =============================================================================

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::addon::native_apps::{NativeAppContext, PublishedBlock, TeardownEntry};
use crate::db::repository::s3 as repo;

/// What a volume still holds of an instance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VolumeData {
    /// Bucket databases with at least one version or upload, or that could
    /// not be read (counted as holding data).
    pub buckets: u64,
    /// Versions that are not delete markers.
    pub versions: u64,
    /// Multipart uploads in progress.
    pub uploads: u64,
    /// A data file exists (object data, upload parts).
    pub files: bool,
}

impl VolumeData {
    pub fn holds_data(&self) -> bool {
        self.versions > 0 || self.uploads > 0 || self.files || self.buckets > 0
    }
}

fn any_file(dir: &Path, depth: usize) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    for e in rd.flatten() {
        match e.file_type() {
            Ok(t) if t.is_file() => return true,
            Ok(t) if t.is_dir() && depth < 6 => {
                if any_file(&e.path(), depth + 1) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Reads what the volume at `volume` holds: the bucket databases
/// (`.tfs3/meta/*.db`, read only) and the data directories
/// (`data/`, `.tfs3/tmp/mpu/`). An unreadable bucket database counts as
/// holding data: the refusal errs on the side of the data.
pub fn volume_data(volume: &Path) -> VolumeData {
    let mut out = VolumeData::default();
    let meta = volume.join(".tfs3").join("meta");
    if let Ok(rd) = std::fs::read_dir(&meta) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("db") {
                continue;
            }
            let counts = (|| -> rusqlite::Result<(i64, i64)> {
                let c = rusqlite::Connection::open_with_flags(
                    &p,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                c.busy_timeout(std::time::Duration::from_secs(5))?;
                let v: i64 = c.query_row(
                    "SELECT COUNT(*) FROM versions WHERE is_delete_marker = 0",
                    [],
                    |r| r.get(0),
                )?;
                let u: i64 = c.query_row("SELECT COUNT(*) FROM uploads", [], |r| r.get(0))?;
                Ok((v, u))
            })();
            match counts {
                Ok((0, 0)) => {}
                Ok((v, u)) => {
                    out.buckets += 1;
                    out.versions += v.max(0) as u64;
                    out.uploads += u.max(0) as u64;
                }
                Err(e) => {
                    tracing::warn!(
                        "s3 teardown check: {} unreadable ({e}), counted as data",
                        p.display()
                    );
                    out.buckets += 1;
                }
            }
        }
    }
    out.files = any_file(&volume.join("data"), 0)
        || any_file(&volume.join(".tfs3").join("tmp").join("mpu"), 0);
    out
}

/// This node's volume for the instance and what it holds; `None` when the
/// node has no settings (no volume) for it.
fn local_volume_data(ctx: &NativeAppContext) -> Result<Option<(PathBuf, VolumeData)>> {
    let Some(settings) = super::node_settings(ctx.db, ctx.addon_id, &super::local_node_id())?
    else {
        return Ok(None);
    };
    let volume = PathBuf::from(settings.volume_path);
    let data = volume_data(&volume);
    Ok(Some((volume, data)))
}

/// The plan entry that makes this node's teardown refuse, if any.
fn teardown_blocker(volume: &Path, data: &VolumeData) -> Option<TeardownEntry> {
    if !data.holds_data() {
        return None;
    }
    let mut count_vars = std::collections::BTreeMap::new();
    count_vars.insert("buckets".to_string(), data.buckets as i64);
    count_vars.insert("versions".to_string(), data.versions as i64);
    count_vars.insert("uploads".to_string(), data.uploads as i64);
    Some(TeardownEntry {
        path: volume.to_path_buf(),
        kind: "s3_volume_data",
        description: format!(
            "the S3 volume still holds object data ({} versions, {} uploads in {} buckets) -              delete the objects first, or export the key bundle and keep the volume",
            data.versions, data.uploads, data.buckets
        )
        .into(),
        removed: false,
        blocks: true,
        count_vars,
    })
}

/// Publishes what this node's teardown would refuse (the platform's
/// `record_teardown_blocks`), so an uninstall started on another node is
/// refused before it replicates.
pub fn publish_teardown_blocks(db: &crate::db::DbPool, addon_id: &str, volume: Option<&Path>) {
    let blocks: Vec<PublishedBlock> = volume
        .and_then(|v| teardown_blocker(v, &volume_data(v)))
        .into_iter()
        .map(|e| PublishedBlock {
            kind: e.kind.to_string(),
            count_vars: e.count_vars,
        })
        .collect();
    crate::addon::native_apps::record_teardown_blocks(db, addon_id, &blocks);
}

/// How often a running instance publishes its teardown blockers.
pub const PUBLISH_BLOCKS_EVERY: std::time::Duration = std::time::Duration::from_secs(600);

/// Publishes the blockers now and every [`PUBLISH_BLOCKS_EVERY`].
pub fn spawn_teardown_publisher(
    db: crate::db::DbPool,
    addon_id: String,
    volume: PathBuf,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let (db2, id2, v2) = (db.clone(), addon_id.clone(), volume.clone());
            let _ =
                tokio::task::spawn_blocking(move || publish_teardown_blocks(&db2, &id2, Some(&v2)))
                    .await;
            tokio::time::sleep(PUBLISH_BLOCKS_EVERY).await;
        }
    })
}

pub fn native_init(ctx: &NativeAppContext) -> Result<()> {
    std::fs::create_dir_all(&ctx.data_dir)?;
    Ok(())
}

pub fn native_on_enable(ctx: &NativeAppContext) -> Result<()> {
    native_init(ctx)?;
    super::start(ctx.db, ctx.addon_id, &ctx.data_dir)?;
    if let Ok(found) = local_volume_data(ctx) {
        publish_teardown_blocks(
            ctx.db,
            ctx.addon_id,
            found.as_ref().map(|(v, _)| v.as_path()),
        );
    }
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
    if let Some((volume, data)) = local_volume_data(ctx)? {
        plan.push(TeardownEntry {
            path: volume.clone(),
            kind: "s3_volume",
            description: std::borrow::Cow::Borrowed(
                "S3 volume with the objects of this instance (left in place)",
            ),
            removed: false,
            ..Default::default()
        });
        plan.extend(teardown_blocker(&volume, &data));
        publish_teardown_blocks(ctx.db, ctx.addon_id, Some(&volume));
    } else {
        publish_teardown_blocks(ctx.db, ctx.addon_id, None);
    }
    Ok(plan)
}

pub fn native_teardown(ctx: &NativeAppContext) -> Result<()> {
    // Before anything is stopped or removed: the instance keys stay as long
    // as the volume holds data they protect (P9).
    if let Some((volume, data)) = local_volume_data(ctx)? {
        if let Some(block) = teardown_blocker(&volume, &data) {
            publish_teardown_blocks(ctx.db, ctx.addon_id, Some(&volume));
            anyhow::bail!("refusal:s3_volume_data - {}", block.description);
        }
    }
    super::stop(ctx.addon_id);
    let node = super::local_node_id();
    let (buckets, keys) = repo::s3_instance_purge(ctx.db, ctx.addon_id, None, Some(&node))?;
    tracing::info!(
        "s3 instance {}: teardown removed {buckets} bucket rows and {keys} keys",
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

    /// A bucket database as the engine makes it, with `versions` live
    /// versions and `markers` delete markers.
    fn bucket_db(volume: &Path, name: &str, versions: i64, markers: i64) {
        let meta = volume.join(".tfs3/meta");
        std::fs::create_dir_all(&meta).unwrap();
        let c = rusqlite::Connection::open(meta.join(format!("{name}.db"))).unwrap();
        c.execute_batch(
            "CREATE TABLE versions (key TEXT, seq INTEGER, is_delete_marker INTEGER NOT NULL);
             CREATE TABLE uploads (upload_id TEXT);",
        )
        .unwrap();
        for i in 0..versions {
            c.execute("INSERT INTO versions VALUES ('k', ?1, 0)", [i])
                .unwrap();
        }
        for i in 0..markers {
            c.execute("INSERT INTO versions VALUES ('m', ?1, 1)", [i])
                .unwrap();
        }
    }

    /// B1 / P9: a teardown refuses while the volume holds object data and
    /// keeps the instance keys; on an empty volume it removes them. The
    /// refusal is published for the other nodes.
    #[test]
    fn teardown_refuses_while_the_volume_holds_data_and_keeps_the_keys() {
        let db = db();
        let dir = tempfile::tempdir().unwrap();
        let volume = dir.path().join("vol");
        let settings = S3NodeSettings {
            volume_path: volume.display().to_string(),
            bind: "127.0.0.1:0".into(),
            plain_bind: None,
            region: "us-east-1".into(),
            tls_cert_path: None,
            tls_key_path: None,
            durability: "strict".into(),
            access_log_retention_days: 30,
            access_log_archive_days: 365,
        };
        crate::db::repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            &super::super::settings_key(&super::super::local_node_id()),
            &serde_json::to_string(&settings).unwrap(),
            false,
            None,
        )
        .unwrap();
        let cipher = crate::crypto::SettingsCipher::new(&[5u8; 32]);
        super::super::security::create_first(&db, &cipher, INSTANCE, "kek").unwrap();
        let ctx = NativeAppContext {
            db: &db,
            addon_id: INSTANCE,
            org_id: "org-default",
            data_dir: dir.path().join("data-dir"),
        };
        let keys = || {
            repo::s3_instance_key_list(&db, Some(INSTANCE))
                .unwrap()
                .len()
        };

        // Only delete markers and an empty bucket: no data.
        bucket_db(&volume, "b-empty", 0, 2);
        assert_eq!(volume_data(&volume), VolumeData::default());
        // One live version: refused, keys kept, the refusal published.
        bucket_db(&volume, "b-data", 1, 0);
        let plan = native_teardown_plan(&ctx).unwrap();
        assert!(plan.iter().any(|e| e.blocks && e.kind == "s3_volume_data"));
        let err = native_teardown(&ctx).unwrap_err().to_string();
        assert!(err.starts_with("refusal:s3_volume_data"), "{err}");
        assert_eq!(keys(), 1);
        let published = crate::addon::native_apps::published_teardown_blocks(&db, INSTANCE);
        assert!(published
            .values()
            .any(|b| b.iter().any(|x| x.kind == "s3_volume_data")));

        // A data file alone (a bucket database lost) also refuses.
        std::fs::remove_file(volume.join(".tfs3/meta/b-data.db")).unwrap();
        let part = volume.join("data/abcd/ab/cd/abcdef");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, b"x").unwrap();
        assert!(native_teardown(&ctx).is_err());
        assert_eq!(keys(), 1);

        // An unreadable bucket database counts as data.
        std::fs::remove_file(&part).unwrap();
        std::fs::write(volume.join(".tfs3/meta/b-broken.db"), b"not sqlite").unwrap();
        assert!(volume_data(&volume).holds_data());
        std::fs::remove_file(volume.join(".tfs3/meta/b-broken.db")).unwrap();

        // Nothing left: the teardown runs and removes the keys; nothing is
        // published as blocking any more.
        assert!(!volume_data(&volume).holds_data());
        native_teardown(&ctx).unwrap();
        assert_eq!(keys(), 0);
    }
}
