// ============ File: datasets.rs - Discover persisted ML Studio blobs without rehashing unchanged multi-gigabyte inputs. ============

use super::{
    catalog, commit, DbPool, Error, FlowActor, FlowOrigin, Intake, Result, Work, MAX_SOURCE_BYTES,
};
use crate::compliance::governance::training;
use crate::ml_studio::{self, models::Dataset};
use rusqlite::{params, OptionalExtension};
use std::collections::BTreeSet;

struct Stored {
    dataset: Dataset,
    org: String,
    revision: i64,
    hash: Option<String>,
    length: usize,
}

fn inventory(pool: &DbPool) -> Result<Vec<Stored>> {
    let conn = pool.read().map_err(|_| Error::Unavailable)?;
    let mut stmt=conn.prepare(
        "SELECT d.dataset_id,d.project_id,d.name,d.kind,d.row_count,d.column_count,'{}',d.created_at,
         p.org_id,d.content_revision,d.content_digest,coalesce(length(d.raw_data),0)
         FROM datasets d JOIN projects p ON p.project_id=d.project_id ORDER BY d.created_at,d.dataset_id")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Stored {
                dataset: ml_studio::repository::read_dataset(r)?,
                org: r.get(8)?,
                revision: r.get(9)?,
                hash: r.get(10)?,
                length: r.get::<_, u32>(11)? as usize,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

impl Stored {
    fn fingerprint(&self, pool: &DbPool) -> Result<String> {
        if let Some(hash) = &self.hash {
            return Ok(hash.clone());
        }
        let hash = {
            let conn = pool.read().map_err(|_| Error::Unavailable)?;
            let tx = conn.unchecked_transaction()?;
            let rowid: i64 = tx
                .query_row(
                    "SELECT rowid FROM datasets WHERE dataset_id=?1 AND content_revision=?2",
                    params![self.dataset.dataset_id, self.revision],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::Conflict)?;
            if self.length == 0 {
                crate::compliance::governance::digest(&[])
            } else {
                let blob =
                    tx.blob_open(rusqlite::MAIN_DB, c"datasets", c"raw_data", rowid, true)?;
                crate::hub::model_store::sha256_from(blob)?
            }
        };
        let conn = pool.write().map_err(|_| Error::Unavailable)?;
        if conn.execute(
            "UPDATE datasets SET content_digest=?1 WHERE dataset_id=?2 AND content_revision=?3",
            params![hash, self.dataset.dataset_id, self.revision],
        )? != 1
        {
            return Err(Error::Conflict);
        }
        Ok(hash)
    }

    fn offer(&self, db: &DbPool, pool: &DbPool, node: &str, intake: &Intake) -> Result<()> {
        // A COCO location names a mutable external tree. The trainer pins its actual files at launch.
        if self.dataset.kind == "coco_path" {
            return Ok(());
        }
        let hash = self.fingerprint(pool)?;
        let input =
            training::register_digest(db, node, &self.org, &self.dataset, self.length, &hash)?;
        let mime = match self.dataset.kind.as_str() {
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "csv" => "text/csv",
            "jsonl" => "application/x-ndjson",
            _ => "application/octet-stream",
        };
        let (pool, length, revision) = (pool.clone(), self.length, self.revision);
        let dataset = self.dataset.dataset_id.clone();
        intake.offer(Work {
            org: self.org.clone(),
            origin: FlowOrigin::Dashboard,
            actor: FlowActor::system_component("catalog.ml_studio"),
            input,
            mime: mime.into(),
            load: Box::new(move || {
                if length > MAX_SOURCE_BYTES {
                    return Err(Error::Review("file_size_limit"));
                }
                let conn = pool.read().map_err(|_| Error::Unavailable)?;
                conn.query_row(
                    "SELECT coalesce(raw_data,x'') FROM datasets
                     WHERE dataset_id=?1 AND content_revision=?2",
                    params![dataset, revision],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::Conflict)
            }),
        })
    }
}

pub(super) fn reconcile(db: &DbPool, node: &str, intake: &Intake) -> Result<()> {
    let pool = ml_studio::db::pool()?;
    let known = {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        let mut stmt=conn.prepare("SELECT a.org_id,a.native_id,a.asset_id,a.current_version FROM data_assets a
            JOIN data_versions v ON v.org_id=a.org_id AND v.asset_id=a.asset_id AND v.version_id=a.current_version
            WHERE a.kind='ml_dataset' AND a.removed_at IS NULL AND json_extract(v.manifest,'$.node')=?1")?;
        let rows = stmt
            .query_map(params![node], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let mut seen = BTreeSet::new();
    for row in inventory(&pool)? {
        seen.insert((row.org.clone(), row.dataset.dataset_id.clone()));
        if let Err(error) = row.offer(db, &pool, node, intake) {
            tracing::warn!(dataset=%row.dataset.dataset_id,%error,"dataset classification deferred");
        }
    }
    for (org, native, asset, version) in known {
        if !seen.contains(&(org.clone(), native)) {
            commit(db, |tx| catalog::remove(tx, &org, &asset, &version))?;
        }
    }
    Ok(())
}
