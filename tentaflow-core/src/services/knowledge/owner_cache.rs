// ============ File: owner_cache.rs - Reuse the owner's model results across changes in readership ============

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::sync::Arc;

use super::addon_index::fragment_key;
use crate::db::{Db, DbPool};
use crate::services::tentagraf::{normalize::text_sha256, schema::OPENIE_CACHE};

/// Only the ingest worker gets this connection. The cache has no search
/// surface and its directory includes the organization, instance, source and
/// owner. Neither reader grants nor graph edges travel with a cache hit.
#[derive(Clone, Debug)]
pub(crate) struct OwnerCache {
    pub db: DbPool,
    doc: String,
    generation: i64,
}

fn connect(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(conn)
}

impl OwnerCache {
    pub fn open(dir: &Path, doc: &str, store: &str) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut conn = connect(&dir.join("reuse.db"))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? == 0 {
            tx.execute_batch(
                "CREATE TABLE source_files (
                    file_id TEXT PRIMARY KEY, store TEXT NOT NULL, generation INTEGER NOT NULL
                 ) WITHOUT ROWID;
                 CREATE TABLE kn_embed_cache (
                    digest BLOB NOT NULL, model TEXT NOT NULL, vector BLOB NOT NULL,
                    PRIMARY KEY(digest,model)
                 ) WITHOUT ROWID;
                 CREATE TABLE kn_chunk_keys (
                    doc_id TEXT NOT NULL REFERENCES source_files(file_id) ON DELETE CASCADE,
                    graph INTEGER NOT NULL, digest BLOB NOT NULL, model TEXT NOT NULL, generation INTEGER NOT NULL,
                    PRIMARY KEY(doc_id,graph,digest,model)
                 ) WITHOUT ROWID;
                 CREATE INDEX kn_chunk_digest ON kn_chunk_keys(digest,model);
                 CREATE TABLE kn_extraction_keys (
                    doc_id TEXT NOT NULL REFERENCES source_files(file_id) ON DELETE CASCADE,
                    digest TEXT NOT NULL, extractor_id TEXT NOT NULL, generation INTEGER NOT NULL,
                    PRIMARY KEY(doc_id,digest,extractor_id)
                 ) WITHOUT ROWID;
                 CREATE INDEX kn_extraction_digest ON kn_extraction_keys(digest,extractor_id);
                 PRAGMA user_version=1;",
            )?;
            tx.execute_batch(OPENIE_CACHE)?;
            tx.execute_batch(
                "CREATE TRIGGER kn_forget_vector AFTER DELETE ON kn_chunk_keys BEGIN
                   DELETE FROM kn_embed_cache WHERE digest=OLD.digest AND model=OLD.model
                     AND NOT EXISTS(SELECT 1 FROM kn_chunk_keys WHERE digest=OLD.digest AND model=OLD.model);
                 END;
                 CREATE TRIGGER kn_forget_extraction AFTER DELETE ON kn_extraction_keys BEGIN
                   DELETE FROM tg_openie_cache WHERE text_sha256=OLD.digest AND extractor_id=OLD.extractor_id
                     AND NOT EXISTS(SELECT 1 FROM kn_extraction_keys WHERE digest=OLD.digest AND extractor_id=OLD.extractor_id);
                 END;
                 CREATE TRIGGER kn_drop_late_answer AFTER INSERT ON tg_openie_cache
                 WHEN NOT EXISTS(SELECT 1 FROM kn_extraction_keys WHERE digest=NEW.text_sha256 AND extractor_id=NEW.extractor_id)
                 BEGIN
                   DELETE FROM tg_openie_cache WHERE text_sha256=NEW.text_sha256 AND extractor_id=NEW.extractor_id;
                 END;",
            )?;
        }
        let generation = tx.query_row(
            "INSERT INTO source_files VALUES(?1,?2,random())
             ON CONFLICT(file_id) DO UPDATE SET store=excluded.store,generation=excluded.generation
             RETURNING generation",
            params![doc, store],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(Self {
            db: Arc::new(Db::from_connection(conn)),
            doc: doc.to_owned(),
            generation,
        })
    }

    fn check(&self, conn: &Connection) -> Result<()> {
        ensure!(
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM source_files WHERE file_id=?1 AND generation=?2)",
                params![self.doc, self.generation],
                |r| r.get::<_, bool>(0)
            )?,
            "knowledge document changed store"
        );
        Ok(())
    }

    pub fn retire(dir: &Path, doc: &str, store: &str, destination: Option<&str>) -> Result<()> {
        let path = dir.join("reuse.db");
        if !path.try_exists()? {
            return Ok(());
        }
        let mut conn = connect(&path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(destination) = destination {
            // A destination can start before its predecessor drains the
            // deletion. Its new lease must win in either completion order.
            tx.execute(
                "UPDATE source_files SET generation=random(),store=?3 WHERE file_id=?1 AND store=?2",
                params![doc, store, destination],
            )?;
        } else {
            tx.execute(
                "DELETE FROM source_files WHERE file_id=?1 AND store=?2",
                params![doc, store],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn track_extractions(&self, texts: &[String], extractor: &str) -> Result<()> {
        let mut writer = self.db.write()?;
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.check(&tx)?;
        for text in texts {
            tx.prepare_cached(
                "INSERT INTO kn_extraction_keys VALUES(?1,?2,?3,?4)
                 ON CONFLICT(doc_id,digest,extractor_id) DO UPDATE SET generation=excluded.generation",
            )?.execute(params![self.doc, text_sha256(text), extractor,self.generation])?;
        }
        tx.execute(
            "DELETE FROM kn_extraction_keys WHERE doc_id=?1 AND generation<>?2",
            params![self.doc, self.generation],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn embeddings(&self, model: &str, texts: &[String]) -> Result<Vec<Option<Vec<f32>>>> {
        let conn = self.db.read()?;
        let mut stmt =
            conn.prepare_cached("SELECT vector FROM kn_embed_cache WHERE digest=?1 AND model=?2")?;
        texts
            .iter()
            .map(|text| {
                let bytes = stmt
                    .query_row(params![fragment_key(text), model], |r| {
                        r.get::<_, Vec<u8>>(0)
                    })
                    .optional()?;
                bytes
                    .map(|bytes| {
                        ensure!(
                            !bytes.is_empty() && bytes.len() % 4 == 0,
                            "invalid embedding cache"
                        );
                        let vector: Vec<_> = bytes
                            .chunks_exact(4)
                            .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
                            .collect();
                        ensure!(
                            vector.iter().all(|v| v.is_finite()),
                            "invalid cached vector"
                        );
                        Ok(vector)
                    })
                    .transpose()
            })
            .collect()
    }

    fn remember(
        &self,
        graph: bool,
        model: &str,
        vectors: impl IntoIterator<Item = ([u8; 32], Vec<u8>)>,
    ) -> Result<()> {
        let mut writer = self.db.write()?;
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.check(&tx)?;
        for (digest, bytes) in vectors {
            tx.prepare_cached(
                "INSERT INTO kn_chunk_keys VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(doc_id,graph,digest,model) DO UPDATE SET generation=excluded.generation",
            )?.execute(params![self.doc, graph, digest, model,self.generation])?;
            tx.prepare_cached("INSERT OR IGNORE INTO kn_embed_cache VALUES(?1,?2,?3)")?
                .execute(params![digest, model, bytes])?;
        }
        tx.execute(
            "DELETE FROM kn_chunk_keys WHERE doc_id=?1 AND graph=?2 AND generation<>?3",
            params![self.doc, graph, self.generation],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remember_chunks(
        &self,
        model: &str,
        texts: &[String],
        vectors: &[Vec<f32>],
    ) -> Result<()> {
        ensure!(texts.len() == vectors.len(), "embedding count mismatch");
        self.remember(
            false,
            model,
            texts.iter().zip(vectors).map(|(text, vector)| {
                (
                    fragment_key(text),
                    vector.iter().flat_map(|x| x.to_le_bytes()).collect(),
                )
            }),
        )
    }

    /// The graph may have reused an entity already supported by another
    /// author's document. Only retain vectors with support in this document.
    pub fn remember_graph(&self, conn: &Connection, model: &str, extract: bool) -> Result<()> {
        let mut stmt = conn.prepare(
            "WITH passages AS (SELECT passage_id FROM tg_passages WHERE doc_id=?1)
             SELECT e.norm,e.embedding FROM tg_entities e WHERE e.entity_id IN
               (SELECT entity_id FROM tg_passage_entities WHERE passage_id IN passages)
             UNION ALL
             SELECT f.text,f.embedding FROM tg_facts f WHERE f.fact_id IN
               (SELECT fact_id FROM tg_fact_passages WHERE passage_id IN passages)",
        )?;
        let vectors = stmt
            .query_map([&self.doc], |r| {
                Ok((
                    fragment_key(&r.get::<_, String>(0)?),
                    r.get::<_, Vec<u8>>(1)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        self.remember(true, model, vectors)?;
        if !extract {
            self.track_extractions(&[], "")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::tentagraf::openie::{read_cache, write_cache, Extraction, OpenIeState};

    #[test]
    fn moves_reuse_only_the_owners_results_and_last_reference_erases_them() -> Result<()> {
        let home = tempfile::tempdir()?;
        let owner = home.path().join("alice");
        let text = vec!["The Atlas team meets in Gdańsk.".to_string()];
        let hash = text_sha256(&text[0]);
        let vectors = vec![vec![0.4f32, 0.3]];
        let cache = OwnerCache::open(&owner, "a", "personal")?;
        cache.remember_chunks("model-a", &text, &vectors)?;
        cache.track_extractions(&text, "extractor-a")?;
        let extraction = Extraction {
            state: OpenIeState::Ok,
            entities: vec!["Atlas".into(), "Gdańsk".into()],
            triples: vec![["Atlas".into(), "meets in".into(), "Gdańsk".into()]],
        };
        assert!(write_cache(
            &*cache.db.write()?,
            "a",
            &hash,
            "extractor-a",
            &extraction
        )?);
        OwnerCache::retire(&owner, "a", "personal", Some("shared"))?;
        assert!(cache.remember_chunks("other", &text, &vectors).is_err());
        drop(cache);
        let shared = OwnerCache::open(&owner, "a", "shared")?;
        assert_eq!(
            shared.embeddings("model-a", &text)?,
            [Some(vectors[0].clone())]
        );
        assert_eq!(shared.embeddings("model-b", &text)?, [None]);
        assert_eq!(
            read_cache(&*shared.db.read()?, &hash, "extractor-a")?,
            Some(extraction.clone())
        );
        assert!(read_cache(&*shared.db.read()?, &hash, "extractor-b")?.is_none());
        let other = OwnerCache::open(&home.path().join("bob"), "a", "shared")?;
        assert_eq!(other.embeddings("model-a", &text)?, [None]);
        assert!(read_cache(&*other.db.read()?, &hash, "extractor-a")?.is_none());

        // The last share can be revoked while the old worker is still
        // returning. Its cleanup must not remove the destination's data.
        let personal = OwnerCache::open(&owner, "a", "personal")?;
        OwnerCache::retire(&owner, "a", "shared", None)?;
        personal.track_extractions(&text, "extractor-a")?;
        assert_eq!(
            personal.embeddings("model-a", &text)?,
            [Some(vectors[0].clone())]
        );
        let second = OwnerCache::open(&owner, "b", "personal")?;
        second.track_extractions(&text, "extractor-a")?;
        second.remember_chunks("model-a", &text, &vectors)?;
        OwnerCache::retire(&owner, "a", "personal", None)?;
        assert_eq!(
            second.embeddings("model-a", &text)?,
            [Some(vectors[0].clone())]
        );
        assert_eq!(
            read_cache(&*second.db.read()?, &hash, "extractor-a")?,
            Some(extraction)
        );
        OwnerCache::retire(&owner, "b", "personal", None)?;
        assert_eq!(second.embeddings("model-a", &text)?, [None]);
        assert!(read_cache(&*second.db.read()?, &hash, "extractor-a")?.is_none());
        Ok(())
    }
}
