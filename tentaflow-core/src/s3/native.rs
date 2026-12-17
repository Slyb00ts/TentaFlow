// =============================================================================
// File: s3/native.rs - lifecycle hooks of the "Magazyn danych" native app.
//
//       `on_enable` runs at boot for every enabled instance and on every
//       reconcile, so it is idempotent: it starts the instance only on a node
//       with settings for it and restarts it only when they changed.
//       Teardown removes the instance's rows (buckets, keys with their service
//       API keys and ACL rows, secrets) and the data dir; the volume with the
//       objects is left in place for the administrator to remove.
// =============================================================================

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
            path: settings.volume_path.into(),
            kind: "s3_volume",
            description: std::borrow::Cow::Borrowed(
                "S3 volume with the objects of this instance (left in place)",
            ),
            removed: false,
            ..Default::default()
        });
    }
    Ok(plan)
}

pub fn native_teardown(ctx: &NativeAppContext) -> Result<()> {
    super::stop(ctx.addon_id);
    let node = super::local_node_id();
    let (buckets, keys) = repo::s3_instance_purge(ctx.db, ctx.addon_id, None, Some(&node))?;
    tracing::info!(
        "s3 instance {}: teardown removed {buckets} bucket rows and {keys} keys",
        ctx.addon_id
    );
    Ok(())
}
