// ============ File: addon_index.rs - durable per-source knowledge work and reader classes ============

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};

use super::owner_cache::OwnerCache;
use crate::services::tentagraf;

/// The document catalog and the graph have one writer transaction. The vector
/// store has its own journal, so only a matching completion makes a hit visible.
pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(version <= 2, "unsupported knowledge database");
    if version == 2 {
        return Ok(());
    }
    if version == 0 {
        create_index(tx)?;
    } else {
        tx.execute_batch("ALTER TABLE kn_withdrawals RENAME TO kn_document_withdrawals")?;
    }
    tx.execute_batch(
        "CREATE TABLE kn_withdrawals (
            doc_id TEXT NOT NULL, owner TEXT NOT NULL, kind INTEGER NOT NULL,
            subject TEXT NOT NULL, stamp INTEGER NOT NULL, collection INTEGER NOT NULL,
            PRIMARY KEY(doc_id,owner,kind,subject,collection)
         ) WITHOUT ROWID;",
    )?;
    if version == 1 {
        tx.execute_batch(
            "INSERT INTO kn_withdrawals SELECT doc_id,owner,kind,subject,stamp,0 FROM kn_document_withdrawals;
             DROP TABLE kn_document_withdrawals;"
        )?;
    }
    tx.pragma_update(None, "user_version", 2)?;
    Ok(())
}

fn create_index(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE kn_scan (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), epoch INTEGER NOT NULL, active INTEGER NOT NULL
         );
         INSERT INTO kn_scan VALUES(1,0,0);
         CREATE TABLE kn_scan_changes (doc_id TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE kn_metadata (
            id INTEGER PRIMARY KEY REFERENCES kn_text_documents(id) ON DELETE CASCADE,
            version INTEGER NOT NULL, data BLOB NOT NULL, title TEXT NOT NULL, project TEXT
         );
         CREATE INDEX kn_metadata_by_project ON kn_metadata(project) WHERE project IS NOT NULL;
         CREATE TABLE kn_acl_classes (
            id INTEGER PRIMARY KEY AUTOINCREMENT, readers TEXT NOT NULL UNIQUE,
            change_seq INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE kn_access (
            id INTEGER PRIMARY KEY REFERENCES kn_text_documents(id) ON DELETE CASCADE,
            class INTEGER NOT NULL REFERENCES kn_acl_classes(id)
         );
         CREATE INDEX kn_access_class ON kn_access(class);
         CREATE TABLE kn_ready (
            id INTEGER PRIMARY KEY REFERENCES kn_text_documents(id) ON DELETE CASCADE,
            digest BLOB NOT NULL, class INTEGER NOT NULL, model TEXT NOT NULL,
            chunks INTEGER NOT NULL, graph INTEGER NOT NULL
         );
         CREATE TABLE kn_queue (
            doc_id TEXT PRIMARY KEY, first_ms INTEGER NOT NULL, due_ms INTEGER NOT NULL,
            attempts INTEGER NOT NULL DEFAULT 0, generation INTEGER NOT NULL DEFAULT 1,
            retired_owner TEXT
         ) WITHOUT ROWID;
         CREATE INDEX kn_queue_due ON kn_queue(due_ms);
         CREATE TABLE kn_model (singleton INTEGER PRIMARY KEY CHECK(singleton=1), target TEXT NOT NULL);
         CREATE VIEW source_files AS
            SELECT d.doc_id AS file_id, CASE WHEN r.digest=v.digest THEN 'ready' ELSE 'pending' END AS status
            FROM kn_text_documents d LEFT JOIN kn_ready r USING(id) JOIN kn_text_revisions v USING(id);
         CREATE TRIGGER kn_publish AFTER INSERT ON kn_ready BEGIN
            UPDATE kn_acl_classes SET change_seq=change_seq+1 WHERE id=NEW.class;
         END;
         CREATE TRIGGER kn_unpublish AFTER DELETE ON kn_ready BEGIN
            UPDATE kn_acl_classes SET change_seq=change_seq+1 WHERE id=OLD.class;
         END;
         CREATE TRIGGER kn_remove BEFORE DELETE ON kn_text_documents BEGIN
            INSERT INTO kn_queue(doc_id, first_ms, due_ms, retired_owner) VALUES(OLD.doc_id,0,0,OLD.owner)
            ON CONFLICT(doc_id) DO UPDATE SET first_ms=0, due_ms=0, attempts=0, generation=generation+1,
              retired_owner=excluded.retired_owner;
         END;
         CREATE TRIGGER kn_changed AFTER INSERT ON kn_text_revisions BEGIN
            INSERT INTO kn_queue(doc_id,first_ms,due_ms)
                SELECT doc_id, CAST(unixepoch('subsec')*1000 AS INTEGER), CAST(unixepoch('subsec')*1000 AS INTEGER)+20000
                FROM kn_text_documents WHERE id=NEW.id
            ON CONFLICT(doc_id) DO UPDATE SET
                due_ms=min(first_ms+120000,excluded.due_ms), attempts=0, generation=generation+1;
         END;
         CREATE TRIGGER kn_access_changed AFTER UPDATE OF class ON kn_access BEGIN
            UPDATE kn_acl_classes SET change_seq=change_seq+1 WHERE id IN (OLD.class,NEW.class);
            INSERT INTO kn_queue(doc_id,first_ms,due_ms) SELECT doc_id,0,0 FROM kn_text_documents WHERE id=NEW.id
            ON CONFLICT(doc_id) DO UPDATE SET due_ms=0, attempts=0, generation=generation+1;
         END;
         INSERT INTO kn_queue(doc_id,first_ms,due_ms) SELECT doc_id,0,0 FROM kn_text_documents;",
    )?;
    // The counterpart in project.db is pinned by migration V8. Only the
    // document FK differs, and the graph's read-only file view is shared.
    tx.execute_batch(&tentagraf::schema::SCHEMA_V1.replace(
        "REFERENCES source_files(file_id)",
        "REFERENCES kn_text_documents(doc_id)",
    ))?;
    let mut existing = tx.prepare("SELECT id FROM kn_text_documents")?;
    for id in existing.query_map([], |r| r.get(0))? {
        assign_class(tx, id?)?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn existing_withdrawals_keep_their_document_scope_after_migration() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(
        "PRAGMA user_version=1;
         CREATE TABLE kn_withdrawals (
             doc_id TEXT,owner TEXT,kind INTEGER,subject TEXT,stamp INTEGER,
             PRIMARY KEY(doc_id,owner,kind,subject)
         ) WITHOUT ROWID;
         INSERT INTO kn_withdrawals VALUES('d','a',1,'b',42);",
    )?;
    let tx = db.transaction()?;
    migrate(&tx)?;
    tx.commit()?;
    let stamp: i64 = db.query_row(
        "SELECT stamp FROM kn_withdrawals WHERE doc_id='d' AND owner='a' AND kind=1 AND subject='b' AND collection=0",
        [], |row| row.get(0)
    )?;
    assert_eq!(stamp, 42);
    Ok(())
}

pub(super) fn assign_class(tx: &Transaction<'_>, id: i64) -> Result<()> {
    // The class represents the whole set, including the owner. Canonical
    // JSON in SQLite avoids delimiter collisions in principal names.
    let readers = tx
        .prepare_cached(
            "SELECT json_group_array(principal) FROM (
             SELECT 'user:'||owner AS principal FROM kn_text_documents WHERE id=?1
             UNION SELECT principal FROM kn_text_readers WHERE id=?1 ORDER BY principal
         )",
        )?
        .query_row([id], |r| r.get::<_, String>(0))?;
    // AUTOINCREMENT + INSERT OR IGNORE would advance sqlite_sequence on
    // every unchanged scan, so look up the class under the writer first.
    let class = match tx
        .prepare_cached("SELECT id FROM kn_acl_classes WHERE readers=?1")?
        .query_row([&readers], |r| r.get::<_, i64>(0))
        .optional()?
    {
        Some(class) => class,
        None => tx
            .prepare_cached("INSERT INTO kn_acl_classes(readers) VALUES(?1) RETURNING id")?
            .query_row([&readers], |r| r.get(0))?,
    };
    tx.prepare_cached(
        "INSERT INTO kn_access VALUES(?1,?2)
         ON CONFLICT(id) DO UPDATE SET class=excluded.class WHERE class<>excluded.class",
    )?
    .execute(params![id, class])?;
    Ok(())
}

pub(crate) fn fragment_key(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

use super::scope::{AddonIngest, KnowledgeScope};
use crate::db::{repository, Db, DbPool};
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use crate::project_studio::{
    ingest::{EMBEDDINGS_ALIAS, VECTOR_NAMESPACE},
    rag_settings,
};
use crate::routing::router::Router;
use crate::services::runtime::{context::ExecutionContext, executor::IngestRequest};
use crate::services::vector::{
    backend::{Field, FieldValue},
    doc_vectors, NamespaceLocation, NamespaceManager, VectorError,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Dots are outside the alphabet of addon package and instance ids. The
/// instance prefix allows uninstall to find its indexes in every org.
pub(crate) fn scope_key(org: &str, addon: &str, source: &str, owner: Option<&str>) -> String {
    let identity = Sha256::new()
        .chain_update(org)
        .chain_update([0])
        .chain_update(source)
        .chain_update([0])
        .chain_update(owner.unwrap_or_default())
        .finalize();
    format!(
        "kn.{}.{}",
        &hex::encode(Sha256::digest(addon))[..24],
        hex::encode(identity)
    )
}

pub(crate) fn open_pool(dir: &Path) -> Result<DbPool> {
    let path = dir.join("knowledge.db");
    let writer = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    writer.busy_timeout(std::time::Duration::from_secs(5))?;
    writer.pragma_update(None, "foreign_keys", true)?;
    Ok(Arc::new(Db::with_read_pool(writer, &path)?))
}

pub(crate) struct SourceIndex {
    pub db: DbPool,
    pub dir: PathBuf,
    pub key: String,
    pub org: String,
    pub addon: String,
    pub source: String,
    pub owner: Option<String>,
}

struct Task {
    doc: String,
    generation: i64,
    content: Option<Content>,
    retired_owner: Option<String>,
}

struct Content {
    id: i64,
    class: i64,
    owner: String,
    body: String,
    digest: Vec<u8>,
    chunks: Option<u32>,
    applied_class: Option<i64>,
    extracted: bool,
}

impl SourceIndex {
    fn next(&self, model: Option<&str>) -> Result<Option<Task>> {
        let conn = self.db.read()?;
        let mut stmt = conn.prepare_cached(
            "SELECT q.doc_id,q.generation,d.id,a.class,d.owner,t.body,v.digest,
                CASE WHEN r.digest=v.digest AND r.model=?1 THEN r.chunks END,r.class,coalesce(r.graph,0),q.retired_owner
             FROM kn_queue q LEFT JOIN kn_text_documents d USING(doc_id)
             LEFT JOIN kn_access a ON a.id=d.id LEFT JOIN kn_text t ON t.rowid=d.id
             LEFT JOIN kn_text_revisions v ON v.id=d.id LEFT JOIN kn_ready r ON r.id=d.id
             WHERE q.due_ms<=?2 AND (d.id IS NULL OR ?1 IS NOT NULL)
             ORDER BY q.due_ms,q.doc_id LIMIT 1",
        )?;
        let now = chrono::Utc::now().timestamp_millis();
        Ok(stmt
            .query_row(params![model, now], |row| {
                let content = match row.get::<_, Option<i64>>(2)? {
                    None => None,
                    Some(id) => Some(Content {
                        id,
                        class: row.get(3)?,
                        owner: row.get(4)?,
                        body: row.get(5)?,
                        digest: row.get(6)?,
                        chunks: row.get(7)?,
                        applied_class: row.get(8)?,
                        extracted: row.get(9)?,
                    }),
                };
                Ok(Task {
                    doc: row.get(0)?,
                    generation: row.get(1)?,
                    content,
                    retired_owner: row.get(10)?,
                })
            })
            .optional()?)
    }

    fn set_model(&self, vectors: &NamespaceManager, model: &str) -> Result<()> {
        let previous: Option<String> = self
            .db
            .read()?
            .query_row("SELECT target FROM kn_model WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        if previous.as_deref() == Some(model) {
            return Ok(());
        }
        let mut writer = self.db.write()?;
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if previous.is_some() {
            vectors.delete_namespace(
                &self.org,
                &self.key,
                VECTOR_NAMESPACE,
                NamespaceLocation::Registered,
            )?;
            // Nothing in a previous embedding space can be paired with a
            // new query, even if both models have the same dimension.
            tx.execute_batch(
                "DELETE FROM kn_ready;
                 DELETE FROM tg_documents;
                 DELETE FROM tg_synonyms;
                 DELETE FROM tg_facts;
                 DELETE FROM tg_entities;
                 DELETE FROM tg_meta WHERE key IN ('embedding_alias','embedding_target_model','embedding_dim');
                 UPDATE tg_meta SET value=CAST(value AS INTEGER)+1 WHERE key='graph_version';
                 INSERT OR IGNORE INTO kn_queue(doc_id,first_ms,due_ms) SELECT doc_id,0,0 FROM kn_text_documents;
                 UPDATE kn_queue SET attempts=0, due_ms=0, generation=generation+1;",
            )?;
            tentagraf::release_write_memory(&self.key);
        }
        tx.execute("INSERT OR REPLACE INTO kn_model VALUES(1,?1)", [model])?;
        tx.commit()?;
        Ok(())
    }

    fn finish(
        &self,
        task: &Task,
        model: Option<&str>,
        chunks: u32,
        extracted: bool,
        retry: Option<i64>,
    ) -> Result<()> {
        let mut writer = self.db.write()?;
        let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM kn_queue WHERE doc_id=?1 AND generation=?2)",
            params![task.doc, task.generation],
            |r| r.get(0),
        )?;
        if !current {
            // An edit, revoke or move won the race with a model call. The
            // newer queue entry owns the next attempt and its due time.
            return Ok(());
        }
        if let Some(doc) = &task.content {
            tx.execute(
                "INSERT OR REPLACE INTO kn_ready(id,digest,class,model,chunks,graph) VALUES(?1,?2,?3,?4,?5,?6)",
                params![doc.id,doc.digest,doc.class,model,chunks,extracted],
            )?;
        }
        if let Some(after) = retry {
            tx.execute(
                "UPDATE kn_queue SET attempts=attempts+1,due_ms=max(?3,?1+min(3600000,15000<<min(attempts,8)))
                 WHERE doc_id=?2", params![chrono::Utc::now().timestamp_millis(),task.doc,after],
            )?;
        } else {
            tx.execute("DELETE FROM kn_queue WHERE doc_id=?1", [&task.doc])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn remove_vectors(&self, vectors: &NamespaceManager, doc: &str) -> Result<()> {
        match vectors.get(&self.org, &self.key, VECTOR_NAMESPACE) {
            Ok(backend) => {
                doc_vectors::delete_doc_vectors(&*backend, doc, None)?;
                vectors.update_count(&self.org, &self.key, VECTOR_NAMESPACE, backend.count())?;
            }
            Err(VectorError::NamespaceNotFound { .. }) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    fn owner_directory(&self, owner: &str) -> Result<PathBuf> {
        crate::addon::knowledge::source_directory(&self.org, &self.addon, &self.source, Some(owner))
    }

    fn unpublish(&self, doc: &Content) -> Result<()> {
        if doc.applied_class.is_some() {
            self.db
                .write()?
                .execute("DELETE FROM kn_ready WHERE id=?1", [doc.id])?;
        }
        Ok(())
    }

    fn reuse_chunks(
        &self,
        doc: &Content,
        extract: bool,
        patch: impl FnOnce(u32) -> Result<()>,
    ) -> Result<Option<u32>> {
        let chunks = doc.chunks.filter(|_| doc.extracted == extract);
        if chunks.is_some() && doc.applied_class == Some(doc.class) {
            return Ok(chunks);
        }
        // The vector journal can commit even when a newer generation wins
        // finish(). An A -> B -> A grant change must then replay the chunks.
        self.unpublish(doc)?;
        // A store without field updates, or a partial patch, needs full ingest.
        Ok(chunks.filter(|&count| patch(count).is_ok()))
    }

    fn update_class(
        &self,
        vectors: &NamespaceManager,
        doc: &str,
        chunks: u32,
        class: i64,
    ) -> Result<()> {
        let backend = vectors.get(&self.org, &self.key, VECTOR_NAMESPACE)?;
        let fields = [Field {
            name: "acl_class".into(),
            value: FieldValue::Int(class),
        }];
        for index in 0..chunks {
            backend.update_fields(doc_vectors::ref_id_for(doc, u64::from(index)), &fields)?;
        }
        Ok(())
    }

    async fn process(
        &self,
        core: &DbPool,
        router: &Router,
        vectors: &NamespaceManager,
        task: &Task,
        model: Option<&str>,
        moved: impl FnOnce(&str, &str) -> Result<bool>,
    ) -> Result<()> {
        let Some(doc) = &task.content else {
            self.remove_vectors(vectors, &task.doc)?;
            if let Some(owner) = &task.retired_owner {
                let dir = self.owner_directory(owner)?;
                if dir.join("reuse.db").try_exists()? {
                    let destination = moved(owner, &task.doc)?.then(|| {
                        scope_key(
                            &self.org,
                            &self.addon,
                            &self.source,
                            self.owner.is_none().then_some(owner.as_str()),
                        )
                    });
                    OwnerCache::retire(&dir, &task.doc, &self.key, destination.as_deref())?;
                }
            }
            let gate = tentagraf::write_gate(&self.key).await;
            {
                let mut writer = self.db.write()?;
                let tx = writer.transaction()?;
                tentagraf::sweep(&tx, &gate)?;
                tx.execute(
                    "DELETE FROM kn_acl_classes WHERE NOT EXISTS (SELECT 1 FROM kn_access a WHERE a.class=kn_acl_classes.id)", [],
                )?;
                tx.commit()?;
            }
            return self.finish(task, model, 0, false, None);
        };
        let model = model.ok_or_else(|| anyhow::anyhow!("no active embedding model"))?;
        if doc.body.trim().is_empty() {
            self.unpublish(doc)?;
            self.remove_vectors(vectors, &task.doc)?;
            tentagraf::withdraw(&self.db, &self.key, &task.doc).await?;
            OwnerCache::retire(
                &self.owner_directory(&doc.owner)?,
                &task.doc,
                &self.key,
                None,
            )?;
            return self.finish(task, Some(model), 0, false, None);
        }
        let allow_graph = graph_enabled(core, &self.org, &self.addon, &self.source, &doc.owner)?
            && doc.body.chars().take(80).count() >= 80
            && repository::resolve_model_alias(core, "rag-llm", None)?.is_some();
        let day = chrono::Utc::now().timestamp().div_euclid(86400);
        let at_limit = allow_graph
            && !doc.extracted
            && core.read()?.query_row(
                "SELECT EXISTS(SELECT 1 FROM knowledge_extraction_usage
             WHERE org_id=?1 AND owner=?2 AND day=?3 AND calls>=?4)",
                params![self.org, doc.owner, day, DAILY_EXTRACTION_LIMIT],
                |r| r.get::<_, bool>(0),
            )?;
        let tomorrow = (day + 1) * 86_400_000;
        let extract = allow_graph && !at_limit;
        if let Some(n) = self.reuse_chunks(doc, extract, |chunks| {
            self.update_class(vectors, &task.doc, chunks, doc.class)
        })? {
            return self.finish(
                task,
                Some(model),
                n,
                doc.extracted,
                at_limit.then_some(tomorrow),
            );
        }
        // Even at the daily limit, a move can replay previously extracted
        // fragments without calling a model. Only misses consume the quota.
        let exhausted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ingest = AddonIngest {
            cache: OwnerCache::open(&self.owner_directory(&doc.owner)?, &task.doc, &self.key)?,
            core: core.clone(),
            exhausted: exhausted.clone(),
            db: self.db.clone(),
            handle: format!("{}/{}", self.addon, self.source),
            doc_id: task.doc.clone(),
            class: doc.class,
            model: model.to_owned(),
            owner: doc.owner.clone(),
            graph: allow_graph,
        };
        let scope =
            KnowledgeScope::for_addon_ingest(&self.org, &self.key, self.dir.clone(), ingest);
        let flow = rag_settings::published_ingest_model(
            core,
            rag_settings::RagFlowKind::Ingest.factory_flow_id(),
        )
        .map_err(anyhow::Error::msg)?;
        let mut options = serde_json::Map::new();
        options.insert("doc_id".into(), task.doc.clone().into());
        options.insert("source_id".into(), self.source.clone().into());
        options.insert("path".into(), task.doc.clone().into());
        options.insert("tentagraf_enabled".into(), true.into());
        let request = IngestRequest {
            model: flow,
            document_bytes: doc.body.as_bytes().to_vec(),
            mime: "text/markdown".into(),
            options,
            knowledge: Some(Arc::new(scope)),
            cancel_token: None,
            flow_depth: 0,
        };
        let mut context =
            ExecutionContext::new(None, FlowOrigin::Addon, FlowActor::addon(&self.addon));
        context.org_id = Some(self.org.clone());
        let executor = router
            .executor()
            .ok_or_else(|| anyhow::anyhow!("model runtime unavailable"))?;
        let outcome = executor.execute_ingest(request, &mut context).await?;
        ensure!(outcome.chunks > 0, "no indexed fragments");
        ensure!(
            repository::model_alias_target(core, EMBEDDINGS_ALIAS)? == model,
            "embedding model changed"
        );
        if outcome.tentagraf_error.is_some() {
            tentagraf::withdraw(&self.db, &self.key, &task.doc).await?;
        }
        let limited = exhausted.load(std::sync::atomic::Ordering::Acquire);
        self.finish(
            task,
            Some(model),
            outcome.chunks,
            allow_graph && !limited && outcome.tentagraf_error.is_none(),
            if limited {
                Some(tomorrow)
            } else {
                outcome.tentagraf_error.is_some().then_some(0)
            },
        )
    }

    /// The caller serializes drainers of this physical store. A failed
    /// model never delays a text refresh or a synchronous share change.
    pub(crate) async fn drain_one(
        &self,
        core: &DbPool,
        router: &Router,
        moved: impl FnOnce(&str, &str) -> Result<bool>,
    ) -> Result<bool> {
        let vectors = crate::services::vector_namespace_manager(core);
        let alias = repository::resolve_model_alias(core, EMBEDDINGS_ALIAS, None)?;
        let model = alias
            .as_ref()
            .map(|a| a.target_model.as_str())
            .filter(|s| !s.is_empty());
        if let Some(name) = model {
            self.set_model(vectors, name)?;
        }
        let Some(task) = self.next(model)? else {
            return Ok(false);
        };
        if let Err(e) = self
            .process(core, router, vectors, &task, model, moved)
            .await
        {
            self.db.write()?.execute(
                "UPDATE kn_queue SET attempts=attempts+1, due_ms=?1+min(3600000,15000<<min(attempts,8))
                 WHERE doc_id=?2 AND generation=?3", params![chrono::Utc::now().timestamp_millis(),task.doc,task.generation],
            )?;
            return Err(e);
        }
        Ok(true)
    }
}

#[cfg(test)]
#[test]
fn reverting_readers_during_a_class_patch_cannot_publish_the_old_class() -> Result<()> {
    use super::addon_source::{AddonSource, Reader};
    let root = tempfile::tempdir()?;
    let org = "org";
    let addon = "notes-00000501";
    let mut source = AddonSource::open(
        Connection::open(root.path().join("knowledge.db"))?,
        org,
        addon,
        "notes",
        None,
    )?;
    source.publish("plan", "alice", "", "body", &[])?;
    let index = SourceIndex {
        db: open_pool(root.path())?,
        dir: root.path().into(),
        key: scope_key(org, addon, "notes", None),
        org: org.into(),
        addon: addon.into(),
        source: "notes".into(),
        owner: None,
    };
    let model = Some("model");
    index
        .db
        .write()?
        .execute("UPDATE kn_queue SET due_ms=0", [])?;
    let original = index.next(model)?.unwrap();
    index.finish(&original, model, 2, false, None)?;
    source.update_readers("plan", "alice", &[Reader::User("bob")])?;
    let patch = index.next(model)?.unwrap();
    let doc = patch.content.as_ref().unwrap();
    let chunks = index
        .reuse_chunks(doc, false, |_| source.update_readers("plan", "alice", &[]))?
        .unwrap();
    index.finish(&patch, model, chunks, false, None)?;
    let retry = index.next(model)?.unwrap().content.unwrap();
    assert_eq!(retry.class, original.content.unwrap().class);
    assert_eq!(retry.chunks, None);
    assert_eq!(retry.applied_class, None);
    Ok(())
}

fn graph_setting(org: &str, addon: &str, source: &str, owner: &str) -> String {
    format!(
        "knowledge.graph.{}",
        scope_key(org, addon, source, Some(owner))
    )
}

pub(crate) fn set_graph(
    core: &DbPool,
    org: &str,
    addon: &str,
    source: &str,
    owner: &str,
    enabled: bool,
) -> Result<()> {
    repository::set_setting(
        core,
        &graph_setting(org, addon, source, owner),
        if enabled { "1" } else { "0" },
    )?;
    Ok(())
}

pub(crate) fn graph_enabled(
    core: &DbPool,
    org: &str,
    addon: &str,
    source: &str,
    owner: &str,
) -> Result<bool> {
    Ok(
        repository::get_setting(core, &graph_setting(org, addon, source, owner))?.as_deref()
            != Some("0"),
    )
}

const DAILY_EXTRACTION_LIMIT: i64 = 200;

pub(crate) fn charge_extraction(org: &str, doc: &AddonIngest) -> Result<()> {
    // All personal and shared stores on this node consume the owner's one
    // budget. The atomic upsert also counts repairs and concurrent ingests.
    let day = chrono::Utc::now().timestamp().div_euclid(86400);
    let charged = doc.core.write()?.execute(
        "INSERT INTO knowledge_extraction_usage VALUES(?1,?2,?3,1)
         ON CONFLICT(org_id,owner) DO UPDATE SET
          calls=CASE WHEN day=excluded.day THEN calls+1 ELSE 1 END,day=excluded.day
          WHERE day<>excluded.day OR calls<?4",
        params![org, doc.owner, day, DAILY_EXTRACTION_LIMIT],
    )?;
    if charged == 0 {
        doc.exhausted
            .store(true, std::sync::atomic::Ordering::Release);
        anyhow::bail!("daily extraction quota reached");
    }
    Ok(())
}
