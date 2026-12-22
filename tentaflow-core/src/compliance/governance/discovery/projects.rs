// ============ File: projects.rs - Reconcile source files and live attachments with their own immutable catalogue revisions. ============

use super::{
    lanes, Error, FlowActor, FlowOrigin, Intake, Result, TaskInput, Work, MAX_SOURCE_BYTES,
};
use crate::compliance::governance::{
    catalog::{self, Source},
    commit,
};
use crate::db::DbPool;
use crate::project_studio::{db, project_db, repository};
use rusqlite::params;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Project {
    org: String,
    key: String,
    root: PathBuf,
    owner: String,
}

struct File {
    key: String,
    source: Option<String>,
    name: String,
    digest: String,
    size: i64,
    mime: String,
}

impl File {
    fn kind(&self) -> &'static str {
        if self.source.is_some() {
            "project_file"
        } else {
            "project_attachment"
        }
    }

    fn register(&self, db: &DbPool, project: &Project, node: &str) -> Result<TaskInput> {
        let manifest =
            serde_json::json!({"source":self.source,"size":self.size,"mime":self.mime,"node":node});
        catalog::register(
            db,
            &project.org,
            Source {
                kind: self.kind(),
                namespace: &project.key,
                native_id: &self.key,
                name: Path::new(&self.name)
                    .file_name()
                    .and_then(|v| v.to_str())
                    .unwrap_or(if self.source.is_some() {
                        "Plik bez nazwy"
                    } else {
                        "Załącznik bez nazwy"
                    }),
                owner: Some(&project.owner),
                source_version: &self.digest,
                digest: &self.digest,
                manifest: &manifest,
            },
        )
    }

    fn load(&self, root: &Path) -> Result<Vec<u8>> {
        if self.digest.len() != 64 || !self.digest.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::Review("invalid_source_digest"));
        }
        let folder = root.join("files");
        let path = folder.join(&self.digest);
        if !folder.symlink_metadata()?.is_dir() || !path.symlink_metadata()?.is_file() {
            return Err(Error::Review("invalid_blob"));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&path)?
            .take((MAX_SOURCE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

fn projects() -> Result<Vec<Project>> {
    let db = db::pool()?;
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    let mut query = conn.prepare(
        "SELECT org_id,project_id,dir_path,owner_user_id FROM projects ORDER BY project_id",
    )?;
    let projects = query
        .query_map([], |r| {
            Ok(Project {
                org: r.get(0)?,
                key: r.get(1)?,
                root: PathBuf::from(r.get::<_, String>(2)?),
                owner: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(projects)
}

fn files(pool: &DbPool) -> Result<Vec<File>> {
    let conn = pool.read().map_err(|_| Error::Unavailable)?;
    let mut query=conn.prepare(
        "WITH links AS (
        SELECT attachments_json AS refs FROM tasks UNION ALL SELECT attachments_json FROM test_cases
        UNION ALL SELECT attachments_json FROM test_run_items UNION ALL SELECT attachments_json FROM test_run_steps
        ), attachments AS (
        SELECT json_extract(v.value,'$.sha256') AS sha256, json_extract(v.value,'$.name') AS name,
          json_extract(v.value,'$.size_bytes') AS bytes,json_extract(v.value,'$.mime') AS mime
        FROM links,json_each(links.refs) v)
        SELECT f.file_id,f.source_id,f.path,f.sha256,f.size_bytes,f.mime
          FROM source_files f JOIN sources s ON f.source_id=s.source_id WHERE s.kind<>'url'
        UNION ALL SELECT sha256,NULL,COALESCE(min(name),''),sha256,COALESCE(max(bytes),0),COALESCE(min(mime),'')
          FROM attachments WHERE sha256 IS NOT NULL GROUP BY sha256")?;
    let rows = query
        .query_map([], |r| {
            Ok(File {
                key: r.get(0)?,
                source: r.get(1)?,
                name: r.get(2)?,
                digest: r.get(3)?,
                size: r.get(4)?,
                mime: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn sync_project(
    db: &DbPool,
    node: &str,
    project: &Project,
    intake: &Intake,
    seen: &mut BTreeSet<(String, String)>,
) -> Result<()> {
    let pool = project_db::open(&project.key)?;
    let inventory = files(&pool)?;
    for file in inventory {
        let asset = catalog::asset_id(&project.org, file.kind(), &project.key, &file.key)?;
        seen.insert((project.org.clone(), asset));
        if file.digest.len() != 64 || !file.digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let input = file.register(db, project, node)?;
        let (key, root) = (project.key.clone(), project.root.clone());
        intake.offer(Work {
            org: project.org.clone(),
            origin: FlowOrigin::Project,
            actor: FlowActor::system_component("catalog.project_files"),
            input,
            mime: file.mime.clone(),
            load: Box::new(move || {
                if let Some(source) = &file.source {
                    let current = repository::get_source_file(&project_db::open(&key)?, &file.key)?;
                    if !current.is_some_and(|r| r.sha256 == file.digest && &r.source_id == source) {
                        return Err(Error::Conflict);
                    }
                }
                file.load(&root)
            }),
        })?;
    }
    Ok(())
}

fn reconcile(db: &DbPool, node: &str, intake: &Intake) -> Result<()> {
    let projects = projects()?;
    // Only the node which supplied a version can mark it removed. A failed scan is never a deletion.
    let known = {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        let mut q=conn.prepare(
            "SELECT a.org_id,a.namespace_id,a.asset_id,a.current_version FROM data_assets a JOIN data_versions v
            ON a.org_id=v.org_id AND a.asset_id=v.asset_id AND a.current_version=v.version_id
            WHERE a.kind IN ('project_file','project_attachment') AND a.removed_at IS NULL
            AND json_extract(v.manifest,'$.node')=?1")?;
        let rows = q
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
    let mut unavailable = BTreeSet::new();
    for project in projects {
        if let Err(error) = sync_project(db, node, &project, intake, &mut seen) {
            tracing::warn!(project=%project.key,%error,"catalogue reconciliation deferred");
            unavailable.insert((project.org, project.key));
        }
    }
    for (org, project, asset, version) in known {
        if unavailable.contains(&(org.clone(), project))
            || seen.contains(&(org.clone(), asset.clone()))
        {
            continue;
        }
        commit(db, |tx| catalog::remove(tx, &org, &asset, &version))?;
    }
    Ok(())
}

pub(crate) struct IngestFile<'a> {
    pub project: &'a str,
    pub source: &'a str,
    pub file: &'a str,
    pub job: &'a str,
    pub org: &'a str,
    pub node: &'a str,
}

impl IngestFile<'_> {
    pub(crate) fn resolve(
        &self,
        db: &DbPool,
        pool: &DbPool,
        digest: &str,
        url: bool,
    ) -> Result<(FlowActor, TaskInput)> {
        let record = repository::get_project(self.org, self.project)?.ok_or(Error::Missing)?;
        let job = repository::get_ingest_job(pool, self.job)?.ok_or(Error::Missing)?;
        let source = repository::get_source_file(pool, self.file)?.ok_or(Error::Missing)?;
        if source.source_id != self.source || (!url && digest != source.sha256) {
            return Err(Error::Conflict);
        }
        let actor = FlowActor::user(job.started_by);
        let input = if url {
            let page = repository::get_source(pool, self.source)?.ok_or(Error::Missing)?;
            // An address may carry a token or a person in its path, so only its host is a name.
            let host = url::Url::parse(&page.name)
                .ok()
                .and_then(|address| address.host_str().map(str::to_owned));
            catalog::register(
                db,
                self.org,
                Source {
                    kind: "project_url",
                    namespace: self.project,
                    native_id: self.file,
                    name: host.as_deref().unwrap_or(&page.name),
                    owner: Some(&record.owner_user_id),
                    source_version: digest,
                    digest,
                    manifest: &serde_json::json!({"node":self.node,"source":self.source,"representation":"retrieved_chunks"}),
                },
            )?
        } else {
            File {
                key: source.file_id,
                source: Some(source.source_id),
                name: source.path,
                digest: source.sha256,
                size: source.size_bytes as i64,
                mime: source.mime,
            }
            .register(
                db,
                &Project {
                    org: self.org.into(),
                    key: self.project.into(),
                    root: record.dir_path.into(),
                    owner: record.owner_user_id,
                },
                self.node,
            )?
        };
        if !url {
            super::request(db, self.org, &input, &job.started_at)?;
        }
        Ok((actor, input))
    }
}

pub(super) async fn monitor(db: DbPool, node: String) {
    loop {
        let store = db.clone();
        let host = node.clone();
        match tokio::task::spawn_blocking(move || {
            let intake = Intake::open()?;
            let folders = reconcile(&store, &host, &intake);
            let datasets = super::datasets::reconcile(&store, &host, &intake);
            folders
                .and(datasets)
                .and(crate::ml_studio::speech::reconcile(&store, &host))
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error,"catalogue refresh unavailable"),
            Err(_) => tracing::error!("catalogue refresh interrupted"),
        }
        lanes::report_stalled();
        tokio::select! {
            _=super::CHANGES.notified()=>tokio::time::sleep(Duration::from_millis(300)).await,
            _=tokio::time::sleep(Duration::from_secs(120))=>{}
        }
    }
}
