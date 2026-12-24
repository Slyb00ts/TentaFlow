// ===== File: services/takeout/buckets.rs - the step that takes one bucket of the S3 store with all its versions =====
//
// Files are read through the engine of the store, which opens those it keeps
// encrypted and holds off the removal of a file while it is read.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::Result;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tentaflow_s3::store::engine::GetParams;
use tentaflow_s3::store::list::{VersionEntry, VersionParams, VersionRow};
use tentaflow_s3::store::Engine;
use tentaflow_s3::Error;
use tokio::runtime::Handle;

use super::files::{list, original, Original};
use super::names;
use super::run::{Pace, Rest, Run};
use super::state::Lost;
use super::tables::Group;

const PAGE: usize = 1000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub instance: String,
    pub bucket: String,
    /// Folder of the bucket inside `files`.
    pub under: String,
    /// Files whose names begin so stay: they hold secrets.
    pub without: Option<String>,
}

impl Source {
    pub fn place(&self) -> String {
        format!("{}/{}", Group::Files.folder(), self.under)
    }
}

pub fn take(run: &mut Run, step: i64, source: &Source) -> Result<Value> {
    let place = source.place();
    let mut note = json!({
        "folder": place,
        "about": format!("Files of the bucket {}", source.bucket),
    });
    let Some(store) = run.started(|| crate::s3::running(&source.instance))? else {
        run.state.miss(step, &place, Lost::NotRunning)?;
        return Ok(note);
    };
    if source.without.is_some() {
        fresh_words(run);
    }
    let engine = store.engine.clone();
    let mut pace = run.pace(Rest::Long, None);
    let mut after = (None, None);
    loop {
        let params = VersionParams {
            key_marker: after.0,
            max_keys: PAGE,
            ..VersionParams::default()
        };
        let listed =
            run.runtime
                .block_on(engine.list_object_versions(&source.bucket, params, after.1));
        let page = match listed {
            Ok((_, page)) => page,
            Err(e) => {
                tracing::warn!(bucket = source.bucket, "takeout: {e}");
                run.state.miss(step, &place, Lost::Unreadable)?;
                break;
            }
        };
        for entry in page.entries {
            if let VersionEntry::Version(version) = entry {
                let stays = source.without.as_deref();
                if stays.is_some_and(|start| version.key.starts_with(start)) {
                    continue;
                }
                one(run, &mut pace, step, source, &place, &engine, version)?;
            }
        }
        if !page.truncated {
            break;
        }
        after = (page.next_key_marker, page.next_version_id_marker);
    }
    note["files"] = list(run, step, Group::Files, &place)?.into();
    Ok(note)
}

/// The list of tables in words is written with the daily copy; the tables
/// made since then are in it only when it is written now. Without the programs
/// it stays as the last copy wrote it.
fn fresh_words(run: &Run) {
    let Some(tables) = crate::tables::running() else {
        return;
    };
    if let Err(t) = run.runtime.block_on(tables.write_words()) {
        tracing::warn!("takeout: the list of tables is the one of the last copy: {t}");
    }
}

/// Bytes of all versions.
pub fn measure(source: &Source, runtime: &Handle) -> Result<u64> {
    let Some(store) = crate::s3::running(&source.instance) else {
        return Ok(0);
    };
    let usage = store.engine.bucket_usage(&source.bucket);
    Ok(runtime.block_on(usage)?.0)
}

fn one(
    run: &mut Run,
    pace: &mut Pace,
    step: i64,
    of: &Source,
    place: &str,
    engine: &Arc<Engine>,
    version: VersionRow,
) -> Result<()> {
    let source = format!("{place}/{} {}", version.key, version.version_id);
    if run.state.has(&source)? {
        return Ok(());
    }
    let mut about = json!({
        "bucket": of.bucket,
        "name": version.key,
        "version": version.version_id,
        "current": version.is_latest,
        "modified": moment(version.last_modified_ms),
    });
    if version.is_delete_marker {
        about["deleted"] = true.into();
        return run.state.mark(step, &source, &about);
    }
    let params = GetParams {
        version_id: Some(version.version_id.clone()),
        ..GetParams::default()
    };
    let got = run
        .runtime
        .block_on(engine.get_object(&of.bucket, &version.key, params.clone()));
    let mut got = match got {
        Ok(got) => got,
        Err(e) => {
            // Asking about a file takes the key only where the program that
            // sent the file keeps it.
            let asked = run
                .runtime
                .block_on(engine.head_object(&of.bucket, &version.key, params));
            let why = match (&e, asked) {
                (Error::NoSuchKey | Error::NoSuchVersion | Error::NoSuchBucket, _) => Lost::Gone,
                (_, Err(Error::InvalidRequest(_))) => Lost::KeyOfSender,
                _ => {
                    tracing::warn!(bucket = of.bucket, key = version.key, "takeout: {e}");
                    Lost::Unreadable
                }
            };
            return run.state.miss(step, &source, why);
        }
    };
    let record = &got.record;
    about["etag"] = record.etag.as_str().into();
    about["headers"] = serde_json::to_value(&record.meta)?;
    if !record.tags.is_empty() {
        about["tags"] = serde_json::to_value(&record.tags)?;
    }
    if let Some(kept) = record.retention {
        about["kept_until"] = moment(kept.until_ms).into();
        about["kept_mode"] = kept.mode.as_str().into();
    }
    if record.legal_hold {
        about["legal_hold"] = true.into();
    }
    let inside = if version.is_latest {
        names::path(place, version.key.as_bytes())
    } else {
        // Every older version of a file lies in a folder with its name.
        let ending = match Path::new(&version.key).extension() {
            Some(ending) => format!(".{}", ending.to_string_lossy()),
            None => String::new(),
        };
        let name = format!("{}/{}{ending}", version.key, version.version_id);
        names::path(&format!("{place}{OLDER}"), name.as_bytes())
    };
    let modified = u64::try_from(record.last_modified_ms)
        .ok()
        .map(|ms| SystemTime::UNIX_EPOCH + Duration::from_millis(ms));
    let runtime = run.runtime.clone();
    let mut body = got.body.take();
    original(
        run,
        pace,
        step,
        Original {
            group: Group::Files,
            source: &source,
            wanted: inside,
            modified,
            about,
        },
        &mut || match &mut body {
            Some(body) => runtime
                .block_on(body.next())
                .transpose()
                .map(|piece: Option<bytes::Bytes>| piece.map(|piece| piece.to_vec())),
            None => io::Result::Ok(None),
        },
    )?;
    Ok(())
}

/// Beside the folder of a bucket, the one with earlier versions of its files.
const OLDER: &str = " (older versions)";

fn moment(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
