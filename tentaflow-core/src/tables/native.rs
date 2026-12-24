// =============================================================================
// File: tables/native.rs - lifecycle hooks of the "Tabele i zapytania" app.
//
//       Disabling ends the programs after a copy of the list of tables;
//       enabling starts them where they worked. An uninstall leaves the
//       bucket: the files are the organization's data, and a new installation
//       finds the tables again in the copies beside them.
// =============================================================================

use std::borrow::Cow;
use std::path::PathBuf;

use anyhow::{anyhow, Result};

use super::repo;
use crate::addon::native_apps::{DisableConsequence, NativeAppContext, TeardownEntry};

pub fn native_init(ctx: &NativeAppContext) -> Result<()> {
    std::fs::create_dir_all(&ctx.data_dir)?;
    Ok(())
}

pub fn native_on_enable(ctx: &NativeAppContext) -> Result<()> {
    native_init(ctx)?;
    super::apply(ctx.db, ctx.addon_id, &ctx.data_dir)
}

pub fn native_on_disable(_ctx: &NativeAppContext) {
    super::end();
}

pub fn native_disable_consequences(
    ctx: &NativeAppContext,
    _viewer_org: &str,
) -> Result<Vec<DisableConsequence>> {
    let on = repo::tables_settings(ctx.db)?.is_some_and(|s| s.on);
    let said = |kind, effect| DisableConsequence {
        kind,
        effect,
        ..Default::default()
    };
    Ok(if on {
        vec![
            said("tables_queries_stop", "stops"),
            said("tables_files_kept", "kept"),
        ]
    } else {
        Vec::new()
    })
}

pub fn native_teardown_plan(ctx: &NativeAppContext) -> Result<Vec<TeardownEntry>> {
    let mut plan = vec![TeardownEntry {
        path: ctx.data_dir.clone(),
        kind: "data_dir",
        description: Cow::Borrowed("instance data directory (the list of tables)"),
        removed: true,
        ..Default::default()
    }];
    if let Some(settings) = repo::tables_settings(ctx.db)? {
        plan.push(TeardownEntry {
            path: PathBuf::from(settings.bucket),
            kind: "tables_bucket",
            description: Cow::Borrowed(
                "bucket with the files of the tables and the copies of their list (left in place)",
            ),
            removed: false,
            ..Default::default()
        });
    }
    Ok(plan)
}

pub fn native_teardown(ctx: &NativeAppContext) -> Result<()> {
    // The platform removes the database of the list next, so the programs
    // have to be gone and the last copy made.
    let handle = tokio::runtime::Handle::try_current().map_err(|_| anyhow!("no tokio runtime"))?;
    crate::dispatch::run_sync_handler(|| handle.block_on(super::gone(&ctx.data_dir)))?;
    if let Some(settings) = repo::tables_settings(ctx.db)? {
        let node = crate::s3::local_node_id();
        for key in &settings.keys {
            super::store_repo::s3_key_delete(ctx.db, key, None, Some(&node))?;
        }
    }
    Ok(())
}
