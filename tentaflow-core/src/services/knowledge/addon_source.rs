// ============ File: addon_source.rs - Core-owned text search over ACL-scoped addon documents ============

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};

use sha2::{Digest, Sha256};
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeCheck, KnowledgeDocument, KnowledgeEvidence, KnowledgeFetchInput,
    KnowledgeFetchOutput, KnowledgeGrantInput, KnowledgeManifestInput, KnowledgeManifestOutput,
    KnowledgeWithdrawal,
};

use crate::addon::{fs_sandbox, host_functions};
use crate::db::{repository, DbPool};
use crate::project_studio::knowledge::{access_denied, MAX_TOP_K};

#[derive(minicbor::Encode, minicbor::Decode)]
#[cbor(map)]
pub(crate) struct SignedGrant {
    #[n(0)]
    issuer: String,
    #[cbor(n(1), with = "minicbor::bytes")]
    signature: Vec<u8>,
}

pub(crate) struct GrantScope<'a> {
    pub org: &'a str,
    pub addon: &'a str,
    pub owner: &'a str,
    pub identity: &'a crate::mesh::security::MeshSecurity,
}

impl GrantScope<'_> {
    fn message(&self, input: &KnowledgeGrantInput) -> Result<Vec<u8>> {
        Ok(minicbor::to_vec((
            "tentaflow/knowledge/share",
            self.org,
            self.addon,
            self.owner,
            input,
        ))?)
    }

    pub(crate) fn sign(&self, input: &KnowledgeGrantInput) -> Result<SignedGrant> {
        Ok(SignedGrant {
            issuer: self.identity.ed25519_public_key_hex(),
            signature: self.identity.sign(&self.message(input)?),
        })
    }

    pub(crate) fn valid(
        &self,
        source: &str,
        id: &str,
        row: &KnowledgeEvidence,
        issued_by: Option<&str>,
    ) -> Result<bool> {
        let Ok(proof) = host_functions::cbor_io::decode_cbor_exact::<SignedGrant>(&row.grant)
        else {
            return Ok(false);
        };
        if issued_by.is_some_and(|node| node != proof.issuer) {
            return Ok(false);
        }
        let message = self.message(&KnowledgeGrantInput {
            source: source.into(),
            doc_id: row.collection_id.as_deref().unwrap_or(id).to_owned(),
            collection: row.collection_id.is_some(),
            subject_kind: row.subject_kind,
            subject_id: row.subject_id.clone(),
            stamp_ms: row.stamp_ms,
        })?;
        let local = proof.issuer == self.identity.ed25519_public_key_hex();
        if !local && !self.identity.is_trusted(&proof.issuer) {
            return Ok(false);
        }
        // A folder signs one proof for many documents. Cache only the
        // signature check, never trust, membership or a withdrawal decision.
        static VERIFIED: std::sync::LazyLock<parking_lot::Mutex<lru::LruCache<[u8; 32], ()>>> =
            std::sync::LazyLock::new(|| {
                parking_lot::Mutex::new(lru::LruCache::new(
                    std::num::NonZeroUsize::new(65536).expect("positive proof capacity"),
                ))
            });
        let key: [u8; 32] = Sha256::new()
            .chain_update([u8::from(local)])
            .chain_update((message.len() as u64).to_be_bytes())
            .chain_update(&message)
            .chain_update(&row.grant)
            .finalize()
            .into();
        if VERIFIED.lock().get(&key).is_some() {
            return Ok(true);
        }
        let valid = if local {
            ed25519_dalek::Signature::from_slice(&proof.signature).is_ok_and(|sig| {
                self.identity
                    .signing_key()
                    .verifying_key()
                    .verify_strict(&message, &sig)
                    .is_ok()
            })
        } else {
            self.identity
                .verify(&proof.issuer, &message, &proof.signature)
                .unwrap_or(false)
        };
        if valid {
            VERIFIED.lock().put(key, ());
        }
        Ok(valid)
    }

    pub(crate) fn allows(
        &self,
        conn: &Connection,
        source: &str,
        id: &str,
        grants: &[KnowledgeEvidence],
        user: &str,
        principals: &[String],
    ) -> Result<bool> {
        Ok(self.owner == user
            || self
                .readers(conn, source, id, grants)?
                .into_iter()
                .any(|reader| principals.contains(&reader.principal())))
    }

    fn readers<'a>(
        &self,
        conn: &Connection,
        source: &str,
        id: &str,
        grants: &'a [KnowledgeEvidence],
    ) -> Result<Vec<Reader<'a>>> {
        let mut readers = Vec::new();
        for row in grants {
            if self.valid(source, id, row, None)?
                && !conn
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM kn_withdrawals WHERE doc_id=?1 AND owner=?2
                 AND kind=?3 AND subject=?4 AND stamp>=?5 AND collection=?6)",
                    )?
                    .query_row(
                        params![
                            row.collection_id.as_deref().unwrap_or(id),
                            self.owner,
                            row.subject_kind,
                            row.subject_id,
                            row.stamp_ms,
                            row.collection_id.is_some()
                        ],
                        |r| r.get::<_, bool>(0),
                    )?
            {
                match row.subject_kind {
                    1 => readers.push(Reader::User(&row.subject_id)),
                    2 => readers.push(Reader::Group(&row.subject_id)),
                    3 if row.subject_id.is_empty() => readers.push(Reader::Organization),
                    4 => readers.push(Reader::Project(&row.subject_id)),
                    _ => {}
                }
            }
        }
        Ok(readers)
    }
}

/// A reader validated by Core. These values never deserialize from guest data.
#[derive(Clone, Copy)]
pub enum Reader<'a> {
    User(&'a str),
    Group(&'a str),
    Organization,
    Project(&'a str),
}

impl Reader<'_> {
    fn principal(self) -> String {
        match self {
            Reader::User(user) => format!("user:{user}"),
            Reader::Group(group) => format!("group:{group}"),
            Reader::Organization => "org".into(),
            Reader::Project(id) => format!("project:{id}"),
        }
    }
}

#[derive(Default)]
pub(crate) struct CheckedPage {
    pub allowed: HashSet<String>,
    pub stale: Vec<String>,
    pub missing_by_owner: HashMap<String, Vec<String>>,
}

/// One physical database belongs to exactly one scope, including the owner
/// of a private store. The caller supplies a dedicated Core connection.
pub struct AddonSource {
    pub(crate) conn: Connection,
    org: String,
    addon: String,
    source: String,
    owner: Option<String>,
}

impl AddonSource {
    // Also invalidate in-flight work when toggling back to the last
    // completed state. Its older generation must not finish the new job.
    pub(crate) fn replan(&self, user: &str, enabled: bool) -> Result<()> {
        ensure!(
            self.owner.as_deref().is_none_or(|id| id == user),
            "wrong owner"
        );
        self.conn.execute(
            "INSERT INTO kn_queue(doc_id,first_ms,due_ms)
                SELECT d.doc_id,0,0 FROM kn_text_documents d LEFT JOIN kn_ready r USING(id)
                WHERE d.owner=?1 AND (r.graph IS NULL OR r.graph<>?2
                    OR EXISTS(SELECT 1 FROM kn_queue q WHERE q.doc_id=d.doc_id))
             ON CONFLICT(doc_id) DO UPDATE SET first_ms=0,due_ms=0,attempts=0,generation=generation+1",
            params![user,enabled],
        )?;
        Ok(())
    }

    pub fn open(
        mut conn: Connection,
        org: &str,
        addon: &str,
        source: &str,
        private_owner: Option<&str>,
    ) -> Result<Self> {
        for id in [org, addon, source] {
            fs_sandbox::validate_addon_id(id).map_err(|_| access_denied())?;
        }
        ensure!(private_owner != Some(""), "empty knowledge owner");
        let readonly = conn.is_readonly("main")?;
        if !readonly {
            conn.pragma_update(None, "foreign_keys", true)?;
            conn.pragma_update(None, "journal_mode", "WAL")?;
        }
        let tx = conn.transaction()?;
        let identity = params![org, addon, source, private_owner];
        if !readonly {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS kn_identity(
                singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                org TEXT NOT NULL, addon TEXT NOT NULL, source TEXT NOT NULL, owner TEXT
             );",
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO kn_identity VALUES(1,?1,?2,?3,?4)",
                identity,
            )?;
        }
        if !tx.query_row(
            "SELECT org=?1 AND addon=?2 AND source=?3 AND owner IS ?4 FROM kn_identity WHERE singleton=1",
            identity, |row| row.get::<_, bool>(0),
        )? {
            return Err(access_denied());
        }
        if !readonly {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS kn_text_documents(
                id INTEGER PRIMARY KEY, doc_id TEXT UNIQUE NOT NULL, owner TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS kn_text_revisions(
                id INTEGER PRIMARY KEY, digest BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS kn_text_readers(
                id INTEGER NOT NULL, principal TEXT NOT NULL, PRIMARY KEY(id,principal)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS kn_documents_by_owner ON kn_text_documents(owner);
             CREATE INDEX IF NOT EXISTS kn_documents_by_reader ON kn_text_readers(principal,id);
             CREATE VIRTUAL TABLE IF NOT EXISTS kn_text USING fts5(
                title, body, tokenize='unicode61 remove_diacritics 2'
             );",
            )?;
            super::addon_index::migrate(&tx)?;
        }
        tx.commit()?;
        Ok(Self {
            conn,
            org: org.into(),
            addon: addon.into(),
            source: source.into(),
            owner: private_owner.map(str::to_owned),
        })
    }

    /// Core publishes the complete set of approved readers with the text.
    /// No guest-provided ACL or partial patch reaches this boundary.
    pub fn publish(
        &mut self,
        doc: &str,
        owner: &str,
        title: &str,
        body: &str,
        approved: &[Reader<'_>],
    ) -> Result<()> {
        ensure!(
            !doc.is_empty() && !owner.is_empty(),
            "empty document identity"
        );
        if let Some(personal) = &self.owner {
            if personal != owner || !approved.is_empty() {
                return Err(access_denied());
            }
        }
        let tx = self.conn.transaction()?;
        Self::write_document(
            &tx,
            doc,
            owner,
            title,
            body,
            approved,
            Self::digest(title, body),
        )?;
        tx.commit()?;
        Ok(())
    }

    fn digest(title: &str, body: &str) -> [u8; 32] {
        Sha256::new()
            .chain_update((title.len() as u64).to_be_bytes())
            .chain_update(title.as_bytes())
            .chain_update(body.as_bytes())
            .finalize()
            .into()
    }

    fn write_document(
        tx: &rusqlite::Transaction<'_>,
        doc: &str,
        owner: &str,
        title: &str,
        body: &str,
        approved: &[Reader<'_>],
        digest: [u8; 32],
    ) -> Result<()> {
        let id: i64 = tx.query_row(
            "INSERT INTO kn_text_documents(doc_id,owner) VALUES(?1,?2)
             ON CONFLICT(doc_id) DO UPDATE SET owner=excluded.owner RETURNING id",
            params![doc, owner],
            |row| row.get(0),
        )?;
        Self::replace_readers(tx, id, approved)?;
        tx.execute("DELETE FROM kn_text WHERE rowid=?1", [id])?;
        tx.execute(
            "INSERT INTO kn_text(rowid,title,body) VALUES(?1,?2,?3)",
            params![id, title, body],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO kn_text_revisions(id,digest) VALUES(?1,?2)",
            params![id, digest],
        )?;
        Ok(())
    }

    /// Reconcile grants without rewriting content or touching the FTS index.
    pub fn update_readers(
        &mut self,
        doc: &str,
        owner: &str,
        approved: &[Reader<'_>],
    ) -> Result<()> {
        if self.owner.is_some() {
            return Err(access_denied());
        }
        let tx = self.conn.transaction()?;
        let id = tx
            .query_row(
                "SELECT id FROM kn_text_documents WHERE doc_id=?1 AND owner=?2",
                params![doc, owner],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .ok_or_else(access_denied)?;
        Self::replace_readers(&tx, id, approved)?;
        tx.commit()?;
        Ok(())
    }

    fn replace_readers(
        tx: &rusqlite::Transaction<'_>,
        id: i64,
        approved: &[Reader<'_>],
    ) -> Result<()> {
        let principals =
            serde_json::to_string(&approved.iter().map(|r| r.principal()).collect::<Vec<_>>())?;
        tx.prepare_cached(
            "DELETE FROM kn_text_readers WHERE id=?1
             AND principal NOT IN (SELECT value FROM json_each(?2))",
        )?
        .execute(params![id, principals])?;
        if !approved.is_empty() {
            tx.prepare_cached(
                "INSERT OR IGNORE INTO kn_text_readers SELECT ?1,value FROM json_each(?2)",
            )?
            .execute(params![id, principals])?;
        }
        super::addon_index::assign_class(tx, id)
    }

    pub fn remove(&mut self, doc: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        Self::delete_document(&tx, doc)?;
        tx.commit()?;
        Ok(())
    }

    fn delete_document(tx: &rusqlite::Transaction<'_>, doc: &str) -> Result<bool> {
        let id = tx
            .query_row(
                "DELETE FROM kn_text_documents WHERE doc_id=?1 RETURNING id",
                [doc],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        if let Some(id) = id {
            tx.execute("DELETE FROM kn_text WHERE rowid=?1", [id])?;
            tx.execute("DELETE FROM kn_text_readers WHERE id=?1", [id])?;
            tx.execute("DELETE FROM kn_text_revisions WHERE id=?1", [id])?;
        }
        Ok(id.is_some())
    }

    fn record_withdrawals(
        tx: &Connection,
        ids: &[String],
        withdrawals: &[KnowledgeWithdrawal],
    ) -> Result<()> {
        for row in withdrawals {
            ensure!(
                ids.contains(&row.doc_id)
                    && row
                        .collection_id
                        .as_ref()
                        .is_none_or(|id| !id.is_empty() && id.len() <= 256 && !id.contains('\0'))
                    && !row.owner.is_empty()
                    && row.owner.len() <= 256
                    && row.subject_id.len() <= 256
                    && (1..=4).contains(&row.subject_kind),
                "unexpected knowledge withdrawal"
            );
            tx.prepare_cached(
                "INSERT INTO kn_withdrawals VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(doc_id,owner,kind,subject,collection) DO UPDATE SET stamp=excluded.stamp
                 WHERE stamp<excluded.stamp",
            )?
            .execute(params![
                row.collection_id.as_deref().unwrap_or(&row.doc_id),
                row.owner,
                row.subject_kind,
                row.subject_id,
                row.stamp_ms,
                row.collection_id.is_some()
            ])?;
        }
        Ok(())
    }

    fn ingest(
        tx: &rusqlite::Transaction<'_>,
        source: &str,
        owner: &str,
        scope: Option<&GrantScope<'_>>,
        doc: &KnowledgeDocument,
        digest: [u8; 32],
    ) -> Result<usize> {
        let (owner, readers) = match scope {
            Some(scope) => {
                let bound = GrantScope {
                    owner: &doc.owner,
                    ..*scope
                };
                (
                    doc.owner.as_str(),
                    bound.readers(tx, source, &doc.doc_id, &doc.grants)?,
                )
            }
            None => {
                ensure!(
                    doc.owner == owner && doc.grants.is_empty(),
                    "wrong private document scope"
                );
                (owner, Vec::new())
            }
        };
        let data = minicbor::to_vec(&doc.metadata)?;
        ensure!(
            data.len() <= 2 * 1024 * 1024,
            "knowledge metadata exceeds limit"
        );
        if let Some(id) = Self::current(tx, &doc.doc_id, &digest)? {
            let before = tx.total_changes();
            if scope.is_some() {
                tx.prepare_cached(
                    "UPDATE kn_text_documents SET owner=?1 WHERE id=?2 AND owner<>?1",
                )?
                .execute(params![owner, id])?;
                Self::replace_readers(tx, id, &readers)?;
            }
            Self::write_metadata(tx, id, doc, &data)?;
            return Ok(usize::from(tx.total_changes() != before));
        }
        Self::write_document(
            tx,
            &doc.doc_id,
            owner,
            &doc.title,
            &doc.body,
            &readers,
            digest,
        )?;
        let id = Self::current(tx, &doc.doc_id, &digest)?.ok_or_else(access_denied)?;
        Self::write_metadata(tx, id, doc, &data)?;
        Ok(1)
    }

    fn write_metadata(
        tx: &Connection,
        id: i64,
        doc: &KnowledgeDocument,
        data: &[u8],
    ) -> Result<()> {
        let project = doc.metadata.project.as_ref().map(|p| p.subject_id.as_str());
        tx.prepare_cached(
            "INSERT INTO kn_metadata(id,version,data,title,project) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(id) DO UPDATE SET version=excluded.version,data=excluded.data,
             title=excluded.title,project=excluded.project
             WHERE version<>excluded.version OR data<>excluded.data OR title<>excluded.title",
        )?
        .execute(params![id, doc.metadata.version, data, doc.title, project])?;
        Ok(())
    }

    pub(crate) fn apply_changes(
        &mut self,
        scope: Option<&GrantScope<'_>>,
        ids: &std::collections::BTreeSet<String>,
        mut fetch: impl FnMut(&KnowledgeFetchInput) -> Result<KnowledgeFetchOutput>,
    ) -> Result<usize> {
        let owner = match (self.owner.as_deref(), scope) {
            (Some(owner), None) => owner,
            (None, Some(scope)) if scope.org == self.org && scope.addon == self.addon => {
                scope.owner
            }
            _ => return Err(access_denied()),
        };
        let mut changed = 0;
        for batch in ids.iter().cloned().collect::<Vec<_>>().chunks(4) {
            let input = KnowledgeFetchInput {
                source: self.source.clone(),
                owner: owner.to_owned(),
                shared: scope.is_some(),
                doc_ids: batch.to_vec(),
            };
            // Never hold the writer while entering a guest. Re-read after a
            // concurrent commit so an older fetch cannot undo an acknowledged revoke.
            for attempt in 0..=5 {
                let version: i64 = self
                    .conn
                    .pragma_query_value(None, "data_version", |r| r.get(0))?;
                let reply = fetch(&input)?;
                let mut fetched = std::collections::BTreeMap::new();
                for doc in &reply.documents {
                    ensure!(
                        batch.contains(&doc.doc_id) && fetched.insert(&doc.doc_id, doc).is_none(),
                        "unexpected knowledge document"
                    );
                }
                let tx = self
                    .conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let current: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;
                if current != version {
                    ensure!(attempt < 5, "concurrent knowledge changes");
                    continue;
                }
                Self::record_withdrawals(&tx, &input.doc_ids, &reply.withdrawals)?;
                for key in batch {
                    tx.prepare_cached(
                        "INSERT OR IGNORE INTO kn_scan_changes SELECT ?1 FROM kn_scan WHERE active=1",
                    )?.execute([key])?;
                    if let Some(doc) = fetched.get(key) {
                        let digest = Self::digest(&doc.title, &doc.body);
                        changed += Self::ingest(&tx, &self.source, owner, scope, doc, digest)?;
                    } else {
                        changed += usize::from(Self::delete_document(&tx, key)?);
                    }
                }
                tx.commit()?;
                break;
            }
        }
        Ok(changed)
    }

    fn current(tx: &Connection, key: &str, digest: &[u8]) -> Result<Option<i64>> {
        Ok(tx
            .prepare_cached(
                "SELECT d.id FROM kn_text_documents d JOIN kn_text_revisions r ON r.id=d.id
             WHERE d.doc_id=?1 AND r.digest=?2",
            )?
            .query_row(params![key, digest], |r| r.get(0))
            .optional()?)
    }

    pub(crate) fn refresh_scope(
        &self,
        db: &DbPool,
        user: &str,
    ) -> Result<(String, String, String, bool)> {
        self.require_access(db, user)?;
        Ok((
            self.org.clone(),
            self.addon.clone(),
            self.source.clone(),
            self.owner.is_none(),
        ))
    }

    /// Each page commits atomically. Only a completed scan may remove unseen
    /// documents. A direct edit during the scan always wins, even behind its cursor.
    pub(crate) fn reconcile(
        &mut self,
        scope: Option<&GrantScope<'_>>,
        mut manifest: impl FnMut(&KnowledgeManifestInput) -> Result<KnowledgeManifestOutput>,
        mut fetch: impl FnMut(&KnowledgeFetchInput) -> Result<KnowledgeFetchOutput>,
    ) -> Result<usize> {
        let owner = match (self.owner.as_deref(), scope) {
            (Some(owner), None) => owner,
            (None, Some(scope)) if scope.org == self.org && scope.addon == self.addon => {
                scope.owner
            }
            _ => return Err(access_denied()),
        };
        let mut page = KnowledgeManifestInput {
            source: self.source.clone(),
            owner: owner.to_owned(),
            shared: scope.is_some(),
            after: None,
            limit: 128,
        };
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS temp.kn_seen;
             CREATE TEMP TABLE kn_seen(doc_id TEXT PRIMARY KEY) WITHOUT ROWID;
             DELETE FROM kn_scan_changes;",
        )?;
        let epoch: i64 = tx.query_row(
            "UPDATE kn_scan SET epoch=epoch+1,active=1 RETURNING epoch",
            [],
            |r| r.get(0),
        )?;
        tx.commit()?;
        let mut changed = 0;
        let mut scanned = 0;
        let mut retries = 0;
        'pages: loop {
            let docs = manifest(&page)?.documents;
            let count = docs.len();
            ensure!(
                count <= page.limit as usize && scanned + count <= 1_000_000,
                "knowledge manifest exceeds limit"
            );
            let mut pending = Vec::new();
            let mut after = page.after.as_ref();
            for rev in &docs {
                let key = &rev.doc_id;
                ensure!(
                    !key.is_empty()
                        && key.len() <= 256
                        && !key.contains('\0')
                        && after.is_none_or(|last| key > last)
                        && rev.version >= 0,
                    "invalid knowledge revision"
                );
                after = Some(key);
                if !self.conn.prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM kn_text_documents d JOIN kn_metadata m USING(id)
                     WHERE d.doc_id=?1 AND m.version=?2)",
                )?.query_row(params![key,rev.version], |r|r.get::<_,bool>(0))? {
                    pending.push(rev);
                }
            }
            let mut fetched = Vec::with_capacity(pending.len());
            let mut withdrawals = Vec::new();
            // Leave room for proof data alongside the document bodies.
            for batch in pending.chunks(if scope.is_some() { 4 } else { 8 }) {
                let mut reply = fetch(&KnowledgeFetchInput {
                    source: self.source.clone(),
                    owner: owner.to_owned(),
                    shared: scope.is_some(),
                    doc_ids: batch.iter().map(|rev| rev.doc_id.clone()).collect(),
                })?;
                withdrawals.extend(reply.withdrawals);
                reply
                    .documents
                    .sort_unstable_by(|a, b| a.doc_id.cmp(&b.doc_id));
                ensure!(
                    reply.documents.len() <= batch.len(),
                    "unexpected knowledge document"
                );
                if reply.documents.len() != batch.len() {
                    retries += 1;
                    ensure!(
                        retries <= 3,
                        "knowledge document changed scope during fetch"
                    );
                    continue 'pages;
                }
                for (rev, doc) in batch.iter().zip(reply.documents) {
                    ensure!(doc.doc_id == rev.doc_id, "unexpected knowledge document");
                    let digest = Self::digest(&doc.title, &doc.body);
                    if doc.metadata.version != rev.version {
                        retries += 1;
                        ensure!(retries <= 3, "knowledge revision changed during fetch");
                        continue 'pages;
                    }
                    fetched.push((doc, digest));
                }
            }
            let tx = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            ensure!(
                tx.query_row("SELECT epoch=?1 AND active FROM kn_scan", [epoch], |r| r
                    .get::<_, bool>(
                    0
                ))?,
                "knowledge scan superseded"
            );
            if count == 0 {
                tx.execute_batch(
                    "CREATE TEMP TABLE kn_removed(id INTEGER PRIMARY KEY);
                     INSERT INTO kn_removed SELECT id FROM kn_text_documents
                       WHERE doc_id NOT IN kn_seen AND doc_id NOT IN kn_scan_changes;
                     DELETE FROM kn_text WHERE rowid IN kn_removed;
                     DELETE FROM kn_text_readers WHERE id IN kn_removed;
                     DELETE FROM kn_text_revisions WHERE id IN kn_removed;",
                )?;
                changed +=
                    tx.execute("DELETE FROM kn_text_documents WHERE id IN kn_removed", [])?;
                tx.execute_batch(
                    "DROP TABLE kn_removed; DROP TABLE kn_seen;
                    DELETE FROM kn_scan_changes; UPDATE kn_scan SET active=0;",
                )?;
                tx.commit()?;
                break;
            }
            for rev in &docs {
                tx.prepare_cached("INSERT INTO kn_seen VALUES(?1)")?
                    .execute([&rev.doc_id])?;
            }
            if !withdrawals.is_empty() {
                let ids = docs.iter().map(|r| r.doc_id.clone()).collect::<Vec<_>>();
                Self::record_withdrawals(&tx, &ids, &withdrawals)?;
            }
            for (doc, digest) in fetched {
                if !tx
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM kn_scan_changes WHERE doc_id=?1)")?
                    .query_row([&doc.doc_id], |r| r.get::<_, bool>(0))?
                {
                    changed += Self::ingest(&tx, &self.source, owner, scope, &doc, digest)?;
                }
            }
            tx.commit()?;
            scanned += count;
            retries = 0;
            page.after = after.cloned();
        }
        Ok(changed)
    }

    /// Recheck owner, materialization version and signed grants in one guest
    /// read per page. A scope change cannot re-bind cached content to a new
    /// owner, even if it happens between the SQL read and this call.
    /// Return the IDs missing or out of date so a phrase read can repair
    /// the index even if its change notification was lost.
    pub(crate) fn check_page(
        &self,
        identity: Option<&crate::mesh::security::MeshSecurity>,
        user: &str,
        principals: &[String],
        page: &[(String, String, i64)],
        mut check: impl FnMut(&KnowledgeFetchInput) -> Result<Vec<KnowledgeCheck>>,
    ) -> Result<CheckedPage> {
        let mut checked = CheckedPage::default();
        for batch in page.chunks(128) {
            let input = KnowledgeFetchInput {
                source: self.source.clone(),
                owner: user.into(),
                shared: self.owner.is_none(),
                doc_ids: batch.iter().map(|(id, _, _)| id.clone()).collect(),
            };
            let rows = check(&input)?;
            ensure!(rows.len() <= batch.len(), "unexpected knowledge reply");
            let mut expected = batch
                .iter()
                .map(|(id, owner, version)| (id.as_str(), (owner, *version)))
                .collect::<HashMap<_, _>>();
            for row in rows {
                let (owner, version) = expected
                    .remove(row.doc_id.as_str())
                    .ok_or_else(access_denied)?;
                if row.owner != *owner || row.version != version {
                    checked.stale.push(row.doc_id);
                    continue;
                }
                let valid = if self.owner.is_some() {
                    row.owner == user && row.grants.is_empty()
                } else {
                    GrantScope {
                        org: &self.org,
                        addon: &self.addon,
                        owner: &row.owner,
                        identity: identity.ok_or_else(access_denied)?,
                    }
                    .allows(
                        &self.conn,
                        &self.source,
                        &row.doc_id,
                        &row.grants,
                        user,
                        principals,
                    )?
                };
                if valid {
                    ensure!(
                        checked.allowed.insert(row.doc_id),
                        "duplicate knowledge document"
                    );
                }
            }
            for (id, (owner, _)) in expected {
                checked.stale.push(id.to_owned());
                checked
                    .missing_by_owner
                    .entry(owner.clone())
                    .or_default()
                    .push(id.to_owned());
            }
        }
        Ok(checked)
    }

    pub(super) fn require_access(&self, db: &DbPool, user: &str) -> Result<()> {
        if self.owner.as_deref().is_some_and(|id| id != user)
            || repository::get_addon_enabled(db, &self.addon)? != Some(true)
            || !repository::is_active_org_member(db, &self.org, user)?
            || !repository::is_addon_visible_to_user(db, &self.addon, user)?
        {
            return Err(access_denied());
        }
        Ok(())
    }

    pub(crate) fn personal_principals(db: &DbPool, org: &str, user: &str) -> Result<Vec<String>> {
        ensure!(
            repository::is_active_org_member(db, org, user)?,
            "inactive knowledge principal"
        );
        let mut principals = vec![format!("user:{user}"), "org".into()];
        principals.extend(
            repository::get_user_groups(db, user)?
                .into_iter()
                .map(|g| format!("group:{}", g.id)),
        );
        Ok(principals)
    }

    pub(crate) fn search(
        &self,
        db: &DbPool,
        user: &str,
        principals: &[String],
        phrase: &str,
        limit: u32,
        mut current: impl FnMut(&[(String, String, i64)]) -> Result<HashSet<String>>,
    ) -> Result<Vec<String>> {
        self.require_access(db, user)?;
        ensure!(
            (1..=MAX_TOP_K).contains(&u64::from(limit)),
            "invalid result limit"
        );
        ensure!(
            !phrase.trim().is_empty() && !phrase.contains('\0'),
            "invalid phrase"
        );
        // A replicated revoke can precede the service tick. Recheck ranked
        // candidates against the source before counting them towards top K.
        let mut stmt = self.conn.prepare_cached(
            "SELECT d.doc_id,d.owner,coalesce(m.version,-1) FROM kn_text
             JOIN kn_text_documents d ON d.id=kn_text.rowid
             LEFT JOIN kn_metadata m ON m.id=d.id
             WHERE kn_text MATCH ?1 AND (d.owner=?2 OR EXISTS (
                 SELECT 1 FROM kn_text_readers r WHERE r.id=d.id
                 AND r.principal IN (SELECT value FROM json_each(?3))
             )) AND d.doc_id NOT IN (SELECT value FROM json_each(?5))
             ORDER BY bm25(kn_text),d.doc_id LIMIT ?4",
        )?;
        let literal = format!("\"{}\"", phrase.replace('"', "\"\""));
        let acl = serde_json::to_string(&principals)?;
        let mut hits = Vec::new();
        let page_size = limit.max(32);
        let mut checked = Vec::new();
        loop {
            // Release the SQLite snapshot before WASM. A concurrent delete can
            // shift the next page, so exclude visited IDs instead of offsetting.
            let excluded = serde_json::to_string(&checked)?;
            let page = stmt
                .query_map(params![literal, user, acl, page_size, excluded], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let count = page.len();
            let allowed = current(&page)?;
            for (id, _, _) in page {
                checked.push(id.clone());
                if allowed.contains(&id) {
                    hits.push(id);
                    if hits.len() == limit as usize {
                        return Ok(hits);
                    }
                }
            }
            if count < page_size as usize || checked.len() >= 4 * page_size as usize {
                return Ok(hits);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::org::DEFAULT_ORG_ID;
    use std::path::Path;

    #[test]
    fn manifest_requires_explicit_source_and_read_permission() -> Result<()> {
        use crate::addon::lifecycle::parse_manifest_toml;
        let mut notes: toml::Value =
            toml::from_str(include_str!("../../../addons/notes/manifest.toml"))?;
        let root = notes.as_table_mut().unwrap();
        root.remove("knowledge_source");
        root.get_mut("permission")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .retain(|permission| permission["id"].as_str() != Some("knowledge.read"));
        let notes = toml::to_string(&notes)?;
        let permission = r#"
[[permission]]
id = "knowledge.read"
display_name = "Knowledge"
"#;
        let declaration = r#"
[[knowledge_source]]
id = "notes"
"#;
        assert!(parse_manifest_toml(&format!("{notes}{declaration}")).is_err());
        let declared = format!("{notes}{permission}{declaration}");
        let manifest = parse_manifest_toml(&declared)?;
        assert_eq!(manifest.knowledge_sources, ["notes"]);
        assert!(parse_manifest_toml(&format!("{declared}{declaration}")).is_err());
        let invalid = declaration.replace("notes", "../notes");
        assert!(parse_manifest_toml(&format!("{notes}{permission}{invalid}")).is_err());
        Ok(())
    }

    #[test]
    fn shared_refresh_rechecks_signed_reader_even_when_body_is_unchanged() -> Result<()> {
        use tentaflow_sdk_spec::protocol::knowledge::KnowledgeEvidence;
        let db = crate::db::init(Path::new(":memory:"))?;
        let identity = crate::mesh::security::MeshSecurity::new(
            db,
            std::sync::Arc::new(crate::crypto::SettingsCipher::new(&[8; 32])),
        )?;
        let scope = GrantScope {
            org: DEFAULT_ORG_ID,
            addon: "notes-00000501",
            owner: "alice",
            identity: &identity,
        };
        let mut store = AddonSource::open(
            Connection::open_in_memory()?,
            scope.org,
            scope.addon,
            "notes",
            None,
        )?;
        let input = KnowledgeGrantInput {
            collection: false,
            source: "notes".into(),
            doc_id: "one".into(),
            subject_kind: 1,
            subject_id: "bob".into(),
            stamp_ms: 123,
        };
        let mut doc = KnowledgeDocument {
            metadata: Default::default(),
            doc_id: input.doc_id.clone(),
            owner: scope.owner.into(),
            title: String::new(),
            body: "report".into(),
            grants: vec![KnowledgeEvidence {
                collection_id: None,
                subject_kind: 1,
                subject_id: input.subject_id.clone(),
                stamp_ms: input.stamp_ms,
                grant: minicbor::to_vec(scope.sign(&input)?)?,
            }],
        };
        let ids = [input.doc_id].into();
        let refresh = |store: &mut AddonSource, doc: &KnowledgeDocument| {
            store.apply_changes(Some(&scope), &ids, |_| {
                Ok(KnowledgeFetchOutput {
                    withdrawals: vec![],
                    documents: vec![doc.clone()],
                })
            })
        };
        assert_eq!(refresh(&mut store, &doc)?, 1);
        assert_eq!(
            store
                .conn
                .query_row("SELECT principal FROM kn_text_readers", [], |r| r
                    .get::<_, String>(0))?,
            "user:bob"
        );
        let before = store.conn.total_changes();
        assert_eq!(refresh(&mut store, &doc)?, 0);
        assert_eq!(store.conn.total_changes(), before);
        let bob = [Reader::User("bob").principal()];
        assert!(scope.allows(&store.conn, "notes", &doc.doc_id, &doc.grants, "bob", &bob)?);
        let mut revoked = doc.clone();
        revoked.grants.clear();
        assert!(!scope.allows(
            &store.conn,
            "notes",
            &revoked.doc_id,
            &revoked.grants,
            "bob",
            &bob
        )?);
        doc.grants[0].subject_id = "carol".into();
        assert_eq!(refresh(&mut store, &doc)?, 1);
        assert!(!scope.allows(&store.conn, "notes", &doc.doc_id, &doc.grants, "bob", &bob)?);
        assert!(scope.allows(&store.conn, "notes", &doc.doc_id, &doc.grants, "alice", &[])?);
        assert_eq!(
            store
                .conn
                .query_row("SELECT count(*) FROM kn_text_readers", [], |r| r
                    .get::<_, i64>(0))?,
            0
        );
        assert_eq!(
            store
                .conn
                .query_row("SELECT count(*) FROM kn_text", [], |r| r.get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    #[test]
    fn concurrent_revoke_wins_over_pending_page_and_replayed_evidence() -> Result<()> {
        use tentaflow_sdk_spec::protocol::knowledge::{KnowledgeEvidence, KnowledgeRevision};
        let identity = crate::mesh::security::MeshSecurity::new(
            crate::db::init(Path::new(":memory:"))?,
            std::sync::Arc::new(crate::crypto::SettingsCipher::new(&[8; 32])),
        )?;
        let scope = GrantScope {
            org: DEFAULT_ORG_ID,
            addon: "notes-00000501",
            owner: "alice",
            identity: &identity,
        };
        let root = tempfile::tempdir()?;
        let open = || {
            let conn = Connection::open(root.path().join("knowledge.db"))?;
            conn.busy_timeout(std::time::Duration::from_millis(100))?;
            AddonSource::open(conn, scope.org, scope.addon, "notes", None)
        };
        let mut scan = open()?;
        let mut writer = open()?;
        let signed = |id: &str, stamp| -> Result<KnowledgeDocument> {
            let grant = KnowledgeGrantInput {
                collection: false,
                source: "notes".into(),
                doc_id: id.into(),
                subject_kind: 3,
                subject_id: String::new(),
                stamp_ms: stamp,
            };
            Ok(KnowledgeDocument {
                metadata: Default::default(),
                doc_id: id.into(),
                owner: "alice".into(),
                title: String::new(),
                body: "report".into(),
                grants: vec![KnowledgeEvidence {
                    collection_id: None,
                    subject_kind: 3,
                    subject_id: String::new(),
                    stamp_ms: stamp,
                    grant: minicbor::to_vec(scope.sign(&grant)?)?,
                }],
            })
        };
        let publish = |store: &mut AddonSource, id: &str, stamp| {
            store.apply_changes(Some(&scope), &[id.to_owned()].into(), |_| {
                Ok(KnowledgeFetchOutput {
                    documents: vec![signed(id, stamp)?],
                    withdrawals: vec![],
                })
            })
        };
        publish(&mut scan, "z", 1)?;
        scan.reconcile(
            Some(&scope),
            |input| {
                let documents = input
                    .after
                    .is_none()
                    .then(|| KnowledgeRevision {
                        version: 1,
                        doc_id: "z".into(),
                    })
                    .into_iter()
                    .collect();
                Ok(KnowledgeManifestOutput { documents })
            },
            |_| {
                writer.apply_changes(Some(&scope), &["z".to_owned()].into(), |_| {
                    Ok(KnowledgeFetchOutput {
                        documents: vec![],
                        withdrawals: vec![KnowledgeWithdrawal {
                            doc_id: "z".into(),
                            collection_id: None,
                            owner: "alice".into(),
                            subject_kind: 3,
                            subject_id: String::new(),
                            stamp_ms: 2,
                        }],
                    })
                })?;
                publish(&mut writer, "a", 1)?;
                let mut stale = signed("z", 1)?;
                stale.metadata.version = 1;
                Ok(KnowledgeFetchOutput {
                    documents: vec![stale],
                    withdrawals: vec![],
                })
            },
        )?;
        let visible = || {
            scan.conn.query_row(
                "SELECT group_concat(doc_id) FROM (SELECT d.doc_id FROM kn_text_documents d
             JOIN kn_text_readers r USING(id) WHERE r.principal='org' ORDER BY d.doc_id)",
                [],
                |r| r.get::<_, String>(0),
            )
        };
        assert_eq!(visible()?, "a");
        publish(&mut writer, "z", 1)?;
        assert_eq!(visible()?, "a");
        publish(&mut writer, "z", 3)?;
        assert_eq!(visible()?, "a,z");

        // A withdrawal learned through a single child covers its siblings
        // too. A direct grant with the same id belongs to a different scope.
        let evidence = |stamp| -> Result<KnowledgeEvidence> {
            let input = KnowledgeGrantInput {
                collection: true,
                source: "notes".into(),
                doc_id: "a".into(),
                subject_kind: 3,
                subject_id: String::new(),
                stamp_ms: stamp,
            };
            Ok(KnowledgeEvidence {
                collection_id: Some("a".into()),
                subject_kind: 3,
                subject_id: String::new(),
                stamp_ms: stamp,
                grant: minicbor::to_vec(scope.sign(&input)?)?,
            })
        };
        let row = KnowledgeWithdrawal {
            doc_id: "z".into(),
            collection_id: Some("a".into()),
            owner: "alice".into(),
            subject_kind: 3,
            subject_id: String::new(),
            stamp_ms: 10,
        };
        let changes = std::slice::from_ref(&row);
        assert!(AddonSource::record_withdrawals(&writer.conn, &["other".into()], changes).is_err());
        AddonSource::record_withdrawals(&writer.conn, &["z".into()], changes)?;
        assert!(scope
            .readers(&scan.conn, "notes", "sibling", &[evidence(9)?])?
            .is_empty());
        assert_eq!(
            scope
                .readers(&scan.conn, "notes", "sibling", &[evidence(11)?])?
                .len(),
            1
        );
        assert_eq!(
            scope
                .readers(&scan.conn, "notes", "a", &signed("a", 1)?.grants)?
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn visibility_precedes_ranking_and_follows_revocation() -> Result<()> {
        let db = crate::db::init(Path::new(":memory:"))?;
        let addon = "notes-00000501";
        repository::register_addon(&db, addon, "Notes", "1.0", "{}", "linux")?;
        repository::set_addon_enabled(&db, addon, true)?;
        let group = repository::create_group(&db, "N5-readers", "")?;
        let user = repository::create_user_account_with_rights(
            &db,
            &repository::NewUserAccount {
                username: "n5-reader",
                password_hash: "hash",
                display_name: "Reader",
                email: "reader@example.org",
                role: "user",
            },
            std::slice::from_ref(&group),
        )?;
        let mut source = AddonSource::open(
            Connection::open_in_memory()?,
            DEFAULT_ORG_ID,
            addon,
            "notes",
            None,
        )?;
        let search = |src: &AddonSource| {
            src.search(
                &db,
                &user,
                &AddonSource::personal_principals(&db, DEFAULT_ORG_ID, &user)?,
                "źródło",
                1,
                |rows| Ok(rows.iter().map(|r| r.0.clone()).collect()),
            )
        };
        source.publish("a", "other", "", "źródło", &[Reader::User("third")])?;
        source.publish("b", "other", "", "źródło", &[Reader::Group(&group)])?;
        assert_eq!(search(&source)?, ["b"]);
        repository::remove_user_from_group(&db, &group, &user)?;
        assert!(search(&source)?.is_empty());
        source.update_readers("b", "other", &[Reader::User(&user)])?;
        assert_eq!(search(&source)?, ["b"]);
        assert!(source.update_readers("b", &user, &[]).is_err());
        source.update_readers("b", "other", &[])?;
        assert!(search(&source)?.is_empty());
        source.publish("c", "other", "", "źródło", &[Reader::Organization])?;
        assert_eq!(search(&source)?, ["c"]);
        for i in 0..32 {
            source.publish(
                &format!("c{i}"),
                "other",
                "",
                "źródło",
                &[Reader::User(&user)],
            )?;
        }
        source.publish("e", "other", "", "źródło", &[Reader::User(&user)])?;
        assert_eq!(
            source.search(
                &db,
                &user,
                &AddonSource::personal_principals(&db, DEFAULT_ORG_ID, &user)?,
                "źródło",
                1,
                |rows| Ok(rows
                    .iter()
                    .filter(|r| !r.0.starts_with('c'))
                    .map(|r| r.0.clone())
                    .collect())
            )?,
            ["e"]
        );
        for i in 0..32 {
            source.remove(&format!("c{i}"))?;
        }
        source.remove("e")?;
        source.remove("c")?;
        assert!(search(&source)?.is_empty());
        source.publish("d", &user, "", "źródło", &[])?;
        assert_eq!(search(&source)?, ["d"]);
        repository::set_addon_enabled(&db, addon, false)?;
        assert!(search(&source).is_err());
        Ok(())
    }

    #[test]
    fn private_refresh_skips_unchanged_text_and_rolls_back_a_torn_scan() -> Result<()> {
        use tentaflow_sdk_spec::protocol::knowledge::{KnowledgeDocument, KnowledgeRevision};
        let mut source = AddonSource::open(
            Connection::open_in_memory()?,
            DEFAULT_ORG_ID,
            "notes-00000501",
            "notes",
            Some("alice"),
        )?;
        source.publish("old", "alice", "", "old", &[])?;
        let page = |input: &KnowledgeManifestInput| {
            if input.after.is_some() {
                return Ok(KnowledgeManifestOutput { documents: vec![] });
            }
            Ok(KnowledgeManifestOutput {
                documents: ["a", "b"]
                    .into_iter()
                    .map(|id| KnowledgeRevision {
                        version: 0,
                        doc_id: id.into(),
                    })
                    .collect(),
            })
        };
        let fetch = |input: &KnowledgeFetchInput| -> Result<KnowledgeFetchOutput> {
            assert_eq!(input.doc_ids, ["a", "b"]);
            Ok(KnowledgeFetchOutput {
                withdrawals: vec![],
                documents: input
                    .doc_ids
                    .iter()
                    .rev()
                    .map(|id| KnowledgeDocument {
                        metadata: Default::default(),
                        doc_id: id.clone(),
                        title: String::new(),
                        body: id.clone(),
                        grants: vec![],
                        owner: input.owner.clone(),
                    })
                    .collect(),
            })
        };
        assert!(source
            .reconcile(None, page, |input| {
                let mut reply = fetch(input)?;
                reply.documents[0].metadata.version += 1;
                Ok(reply)
            })
            .is_err());
        assert_eq!(
            source.conn.query_row(
                "SELECT group_concat(doc_id) FROM kn_text_documents",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "old"
        );
        assert_eq!(source.reconcile(None, page, fetch)?, 3);
        assert_eq!(
            source.reconcile(None, page, |_| panic!("unchanged document fetched"))?,
            0
        );
        assert_eq!(
            source.conn.query_row(
                "SELECT count(*) FROM kn_text WHERE kn_text MATCH 'old'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        Ok(())
    }

    #[test]
    fn changing_graph_while_reopening_invalidates_inflight_extraction() -> Result<()> {
        let path = tempfile::tempdir()?;
        let open = || {
            AddonSource::open(
                Connection::open(path.path().join("knowledge.db"))?,
                DEFAULT_ORG_ID,
                "notes-00000501",
                "notes",
                Some("alice"),
            )
        };
        let mut source = open()?;
        source.publish("plan", "alice", "", "body", &[])?;
        source.conn.execute_batch(
            "INSERT INTO kn_ready SELECT id, X'01', 1, 'model', 1, 0 FROM kn_text_documents;
             DELETE FROM kn_queue;",
        )?;
        drop(source);
        let source = open()?;
        source.replan("alice", true)?;
        let generation = || {
            source.conn.query_row(
                "SELECT generation FROM kn_queue WHERE doc_id='plan'",
                [],
                |r| r.get::<_, i64>(0),
            )
        };
        let started = generation()?;
        source.replan("alice", false)?;
        assert!(generation()? > started);
        Ok(())
    }

    #[test]
    fn private_store_cannot_be_rebound_or_shared() -> Result<()> {
        let root = tempfile::tempdir()?;
        let file = root.path().join("knowledge.db");
        let open = |owner| {
            AddonSource::open(
                Connection::open(&file)?,
                DEFAULT_ORG_ID,
                "notes-00000501",
                "notes",
                owner,
            )
        };
        let mut source = open(Some("alice"))?;
        assert!(source.publish("a", "bob", "", "text", &[]).is_err());
        assert!(source
            .publish("a", "alice", "", "text", &[Reader::Organization])
            .is_err());
        source.publish("a", "alice", "", "text", &[])?;
        drop(source);
        assert!(open(None).is_err());
        assert!(open(Some("bob")).is_err());
        assert!(open(Some("alice")).is_ok());
        Ok(())
    }
}
