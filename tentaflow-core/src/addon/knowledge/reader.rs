// ============ File: reader.rs - Live grants and a scoped SQLite snapshot for a knowledge query ============

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeCheck, KnowledgeFetchInput, KnowledgeFilter, KnowledgeMetadata,
};

use super::{addon_index, AddonSource, Scope};
use crate::addon::{host_functions::cbor_io::decode_cbor_exact, AddonManager};
use crate::collab::authority::{KnowledgePeer, Remote};
use crate::db::repository;
use crate::project_studio::{
    self,
    knowledge::{access_denied, MAX_SEARCHED_SOURCES},
    models::ProjectRecord,
};
use crate::services::knowledge::{addon_source::GrantScope, project_vector_scope};
use crate::services::tentagraf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Viewer {
    pub(super) peer: Option<KnowledgePeer>,
    pub org: String,
    pub addon: String,
    pub source: String,
    pub user: String,
}

/// A membership change or disabled permission invalidates the entire view,
/// including a generation already streaming from the model.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Grants {
    pub principals: Vec<String>,
    pub projects: BTreeMap<String, String>,
    /// A Studio gateway can look up links it issued for its own project.
    /// This does not add a principal capable of reading any document.
    pub link_origin: Option<(String, String)>,
    pub role: String,
    pub embeddings: Option<String>,
    pub generation: Option<String>,
}

impl Grants {
    pub(super) fn into_permissions(mut self) -> Self {
        self.embeddings = None;
        self.generation = None;
        self
    }

    pub(super) fn require_membership(&self, project: Option<&str>) -> Result<()> {
        if project.is_some_and(|id| !self.projects.contains_key(id)) {
            return Err(access_denied());
        }
        Ok(())
    }

    pub(super) fn include_link(&mut self, project: &str, peer: &str) {
        if !self.projects.contains_key(project) {
            self.link_origin = Some((project.into(), peer.into()));
        }
    }

    fn issuer(&self, project: &str) -> Option<&str> {
        self.link_origin
            .as_ref()
            .filter(|(id, _)| id == project)
            .map(|(_, node)| node.as_str())
    }
}

impl Viewer {
    pub(super) fn remote(&self, manager: &AddonManager) -> Result<Option<Remote>> {
        use crate::addon::host_functions::sql::StorageAuthority;
        match super::project::source_location(manager, self)? {
            StorageAuthority::Local => Ok(None),
            StorageAuthority::Unknown => Err(access_denied()),
            StorageAuthority::Remote(node, mesh) => {
                Ok(Some(Remote::new(manager.db.clone(), node, mesh)?))
            }
        }
    }

    pub(super) fn on_authority(peer: KnowledgePeer, source: String) -> Self {
        let (org, addon, user) = peer.identity();
        Self {
            org: org.into(),
            addon: addon.into(),
            user: user.into(),
            source,
            peer: Some(peer),
        }
    }

    pub(super) fn allowed_on_peer(&self, id: &str) -> Result<bool> {
        match &self.peer {
            Some(peer) => peer.allows(id),
            None => Ok(true),
        }
    }

    pub(super) fn available(
        manager: &AddonManager,
        org: &str,
        user: &str,
        federate: bool,
    ) -> Result<Vec<(Self, Grants)>> {
        let mut sources = Vec::new();
        for row in repository::list_addons(&manager.db)?
            .into_iter()
            .filter(|a| a.is_enabled)
        {
            let Ok(manifest) = crate::addon::lifecycle::parse_manifest_toml(&row.manifest_json)
            else {
                continue;
            };
            for source in manifest.knowledge_sources {
                let viewer = Self {
                    peer: None,
                    org: org.to_owned(),
                    user: user.to_owned(),
                    addon: row.addon_id.clone(),
                    source,
                };
                if let Ok(grants) = viewer.permissions(manager, federate) {
                    sources.push((viewer, grants));
                }
            }
        }
        Ok(sources)
    }

    /// Project and tool requests also work before the user opens a panel.
    pub(super) fn prepare(&self, manager: &AddonManager) -> Result<()> {
        let runtime = tokio::runtime::Handle::try_current()?;
        for shared in [false, true] {
            let scope = self.scope(shared);
            let work = scope.activate(&runtime, true);
            scope.refresh_pending(manager, &work, &self.user)?;
        }
        Ok(())
    }

    pub(super) fn handle(&self) -> crate::services::knowledge::KnowledgeHandle {
        crate::services::knowledge::KnowledgeHandle::AddonSource(format!(
            "{}/{}",
            self.addon, self.source
        ))
    }

    /// Check only the documents a run actually read. The addon returns
    /// authoritative metadata without transmitting any document bodies.
    pub(super) fn visible(
        &self,
        manager: &AddonManager,
        grants: &Grants,
        ids: &BTreeSet<String>,
        linked: Option<&str>,
    ) -> Result<BTreeMap<String, (String, i64)>> {
        use tentaflow_sdk_spec::protocol::knowledge::KnowledgeFetchInput;
        if linked.is_some_and(|id| !grants.projects.contains_key(id) && grants.issuer(id).is_none())
        {
            return Ok(BTreeMap::new());
        }
        let _guard = super::STORAGE.try_read().ok_or_else(access_denied)?;
        ensure!(
            !crate::addon::storage_sql::addon_storage_frozen(),
            "storage moving"
        );
        let mut allowed = BTreeMap::new();
        let mut shared_store = None;
        let identity =
            crate::sync::runtime::knowledge_identity(&manager.db).ok_or_else(access_denied)?;
        for shared in [false, true] {
            let keys = ids
                .iter()
                .filter(|id| !allowed.contains_key(*id))
                .cloned()
                .collect::<Vec<_>>();
            for page in keys.chunks(128) {
                let input = KnowledgeFetchInput {
                    source: self.source.clone(),
                    owner: self.user.clone(),
                    shared,
                    doc_ids: page.to_vec(),
                };
                for doc in manager.check_knowledge(&self.addon, &self.org, &self.user, &input)? {
                    ensure!(page.contains(&doc.doc_id), "unrequested document");
                    if !self.allowed_on_peer(&doc.doc_id)? {
                        continue;
                    }
                    let scope = GrantScope {
                        org: &self.org,
                        addon: &self.addon,
                        owner: &doc.owner,
                        identity,
                    };
                    if let Some(project) = linked {
                        let Some(link) = &doc.project else { continue };
                        if link.subject_kind != 5
                            || link.collection_id.is_some()
                            || link.subject_id != project
                            || !scope.valid(
                                &self.source,
                                &doc.doc_id,
                                link,
                                grants.issuer(project),
                            )?
                        {
                            continue;
                        }
                    }
                    if doc.owner != self.user {
                        if !shared {
                            continue;
                        }
                        if shared_store.is_none() {
                            shared_store = Some(AddonSource::open(
                                self.scope(true).read_db()?,
                                &self.org,
                                &self.addon,
                                &self.source,
                                None,
                            )?);
                        }
                        if !scope.allows(
                            &shared_store.as_ref().ok_or_else(access_denied)?.conn,
                            &self.source,
                            &doc.doc_id,
                            &doc.grants,
                            &self.user,
                            &grants.principals,
                        )? {
                            continue;
                        }
                    }
                    ensure!(
                        allowed
                            .insert(doc.doc_id, (doc.owner, doc.version))
                            .is_none(),
                        "duplicate knowledge document"
                    );
                }
            }
        }
        Ok(allowed)
    }

    pub(super) fn scope(&self, shared: bool) -> Scope {
        Scope {
            org: self.org.clone(),
            addon: self.addon.clone(),
            source: self.source.clone(),
            owner: (!shared).then(|| self.user.clone()),
        }
    }

    /// Rechecking a saved or streaming answer only needs the reader's
    /// rights. A model going offline cannot revoke access to an existing text.
    pub(super) fn permissions(&self, manager: &AddonManager, federate: bool) -> Result<Grants> {
        if let Some(peer) = &self.peer {
            peer.authorize()?;
        }
        let db = &manager.db;
        let manifest = manager.load_addon_manifest(&self.addon)?;
        let permitted = |key: &str| {
            manifest.declared_permissions.iter().any(|p| p.id == key)
                && manager
                    .permission_checker()
                    .check(&self.addon, &self.user, key, None)
                    .is_granted()
        };
        let projects_read = permitted("projects.read");
        if manifest.addon_id != self.addon
            || !manifest.knowledge_sources.contains(&self.source)
            || repository::get_addon_enabled(db, &self.addon)? != Some(true)
            || !repository::is_addon_visible_to_user(db, &self.addon, &self.user)?
            || !repository::is_active_org_member(db, &self.org, &self.user)?
            || !permitted("knowledge.read")
            || (federate && (!permitted("knowledge.federate") || !projects_read))
        {
            return Err(access_denied());
        }
        let (mut role, is_admin) =
            repository::get_user_role(db, &self.user)?.ok_or_else(access_denied)?;
        if is_admin {
            role = "admin".into();
        }
        let projects: BTreeMap<_, _> = if projects_read && project_studio::db::pool().is_ok() {
            project_studio::knowledge::readable_projects(&self.org, &self.user)?
                .into_iter()
                .filter(|p| {
                    self.peer
                        .as_ref()
                        .is_none_or(|peer| peer.project(&p.project_id))
                })
                .map(|p| (p.project_id, p.name))
                .collect()
        } else {
            BTreeMap::new()
        };
        let mut principals = AddonSource::personal_principals(db, &self.org, &self.user)?;
        principals.extend(projects.keys().map(|id| format!("project:{id}")));
        principals.sort();
        let mut grants = Grants {
            principals,
            projects,
            link_origin: None,
            role,
            embeddings: None,
            generation: None,
        };
        if let Some((project, node)) = self.peer.as_ref().and_then(KnowledgePeer::link) {
            grants.include_link(project, node);
        }
        Ok(grants)
    }

    pub(super) fn grants(&self, manager: &AddonManager, federate: bool) -> Result<Grants> {
        let mut grants = self.permissions(manager, federate)?;
        let router = manager.router.read().clone();
        if let Some(router) = router {
            let alias = |name: &str| {
                super::query::model(&router, &manager.db, &self.user, &grants.role, name)
            };
            grants.embeddings = alias(project_studio::ingest::EMBEDDINGS_ALIAS);
            grants.generation = alias("rag-llm");
        }
        Ok(grants)
    }

    pub(super) fn key(&self) -> String {
        addon_index::scope_key(&self.org, &self.addon, &self.source, Some(&self.user))
    }
}

pub(super) struct Document {
    pub store: usize,
    pub version: i64,
    pub owner: String,
    pub title: String,
    pub metadata: KnowledgeMetadata,
    pub class: i64,
    pub ready: bool,
    pub shared: bool,
    /// Only a published extraction contributes graph rows. Text-only and
    /// dense-only publications have no bearing on the view's topology.
    pub graph_seq: Option<i64>,
}

impl Document {
    pub fn matches(&self, filter: &KnowledgeFilter) -> bool {
        let m = &self.metadata;
        (!filter.shared || self.shared)
            && (!filter.has_image || m.has_image)
            && (filter.authors.is_empty() || filter.authors.contains(&self.owner))
            && filter.from_ms.is_none_or(|t| m.updated_ms >= t)
            && filter.to_ms.is_none_or(|t| m.updated_ms <= t)
            && (filter.tags.is_empty() || filter.tags.iter().all(|t| m.tags.contains(t)))
            && (filter.folders.is_empty()
                || m.folder_id
                    .as_ref()
                    .is_some_and(|id| filter.folders.contains(id)))
            && (filter.projects.is_empty()
                || m.project
                    .as_ref()
                    .is_some_and(|p| filter.projects.contains(&p.subject_id)))
    }
}

pub(super) struct Store {
    pub shared: bool,
    pub key: String,
    pub conn: Connection,
    pub classes: BTreeSet<i64>,
    /// At least one included ACL class also contains excluded documents.
    pub restricted: bool,
    pub project: Option<ProjectRecord>,
    pub dimension: Option<usize>,
    pub graph_source: (String, Option<i64>),
}

/// Install views only on a fresh, read-only connection. No pooled project
/// connection can ever retain the previous viewer's visibility restriction.
fn restrict(conn: &Connection, ids: &[&str]) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE visible_docs(doc_id TEXT PRIMARY KEY, graph INTEGER NOT NULL) WITHOUT ROWID;",
    )?;
    if !ids.is_empty() {
        conn.execute(
            "INSERT INTO visible_docs
             SELECT d.doc_id, r.graph FROM json_each(?1) j
             JOIN main.kn_text_documents d ON d.doc_id=j.value JOIN main.kn_ready r ON r.id=d.id",
            [serde_json::to_string(ids)?],
        )?;
    }
    // A dense vector can be ready before extraction succeeds. Derive every
    // graph projection from the permitted passages, including the support
    // used for pair counts. The first spelling in tg_entities may be from a
    // private passage. Pick a literal spelling only from visible text, or
    // use the normalized entity when SQLite's lower() cannot match it.
    // Materialize short labels so GROUP BY never sorts copies of whole
    // passages. Group before joining facts to avoid quadratic hub scans.
    // CROSS JOIN starts at the permitted side. Leave the support join free
    // to use its fact_id index when counting mentions of a known fact.
    conn.execute_batch(
        "CREATE TEMP VIEW tg_passages AS
             SELECT p.* FROM main.tg_passages p
             WHERE p.doc_id IN (SELECT doc_id FROM visible_docs WHERE graph=1);
         CREATE TEMP VIEW tg_passage_entities AS
             SELECT pe.* FROM tg_passages p CROSS JOIN main.tg_passage_entities pe USING(passage_id);
         CREATE TEMP VIEW tg_fact_passages AS
             SELECT fp.* FROM tg_passages p JOIN main.tg_fact_passages fp USING(passage_id);
         CREATE TEMP VIEW tg_entities AS
             WITH mentions AS MATERIALIZED (
               SELECT pe.entity_id, substr(p.text,
                 nullif(instr(lower(p.text),original.norm),0),length(original.norm)) AS literal
               FROM tg_passages p CROSS JOIN main.tg_passage_entities pe USING(passage_id)
               CROSS JOIN main.tg_entities original USING(entity_id)
             ), names AS (
               SELECT entity_id,min(literal) AS literal FROM mentions GROUP BY entity_id
             )
             SELECT e.entity_id,e.norm,coalesce(names.literal,e.norm) AS display_name,e.embedding
             FROM names JOIN main.tg_entities e USING(entity_id);
         CREATE TEMP VIEW tg_facts AS
             SELECT f.* FROM (SELECT DISTINCT fact_id FROM tg_fact_passages) known
             CROSS JOIN main.tg_facts f USING(fact_id)
             WHERE f.subject_id IN (SELECT entity_id FROM tg_passage_entities)
               AND f.object_id IN (SELECT entity_id FROM tg_passage_entities);
         CREATE TEMP VIEW tg_synonyms AS
             WITH known AS MATERIALIZED (SELECT DISTINCT entity_id FROM tg_passage_entities)
             SELECT s.* FROM known a JOIN main.tg_synonyms s ON s.entity_a=a.entity_id
             JOIN known b ON s.entity_b=b.entity_id;",
    )?;
    Ok(())
}

struct NoteRead<'a> {
    viewer: &'a Viewer,
    grants: &'a Grants,
    identity: Option<&'a crate::mesh::security::MeshSecurity>,
    filter: &'a KnowledgeFilter,
    literal: Option<&'a str>,
    selection: &'a [String],
}

pub(super) struct ReadSet {
    pub stores: Vec<Store>,
    pub documents: BTreeMap<String, Document>,
    pub authors: HashMap<String, String>,
    pub revision: String,
    pub pending: bool,
}

impl ReadSet {
    pub fn open(
        manager: &AddonManager,
        viewer: &Viewer,
        grants: &Grants,
        filter: &KnowledgeFilter,
        federate: bool,
        literal: Option<&str>,
        selection: &[String],
    ) -> Result<Self> {
        let db = &manager.db;
        let authors = repository::list_org_user_names(db, &viewer.org)?
            .into_iter()
            .map(|(id, name, login)| (id, if name.trim().is_empty() { login } else { name }))
            .collect();
        Self::read(
            NoteRead {
                viewer,
                grants,
                identity: crate::sync::runtime::knowledge_identity(db),
                filter,
                literal,
                selection,
            },
            authors,
            federate,
            Scope::read_db,
            |input| manager.check_knowledge(&viewer.addon, &viewer.org, &viewer.user, input),
        )
    }

    fn read(
        request: NoteRead<'_>,
        authors: HashMap<String, String>,
        federate: bool,
        open: impl Fn(&Scope) -> Result<Connection>,
        mut check: impl FnMut(&KnowledgeFetchInput) -> Result<Vec<KnowledgeCheck>>,
    ) -> Result<Self> {
        let NoteRead {
            viewer,
            grants,
            identity,
            filter,
            literal,
            selection,
        } = request;
        let mut stores = Vec::new();
        let mut documents = BTreeMap::new();
        let mut revision = Sha256::new();
        if let Some(model) = &grants.embeddings {
            revision.update((model.len() as u64).to_le_bytes());
            revision.update(model.as_bytes());
        }
        let mut pending = false;
        for shared in [false, true] {
            let scope = viewer.scope(shared);
            let store = AddonSource::open(
                open(&scope)?,
                &viewer.org,
                &viewer.addon,
                &viewer.source,
                scope.owner.as_deref(),
            )?;
            store.conn.execute_batch("BEGIN")?;
            let candidates = {
                // Restrict the input to the canonical check, never the check itself.
                // A rare literal query should not inspect every document in an org.
                let mut sql=String::from(
                    "SELECT d.doc_id,d.owner,m.version
                     FROM kn_text_documents d JOIN kn_metadata m USING(id)
                     JOIN kn_access a USING(id)
                     WHERE d.id IN (SELECT id FROM kn_text_documents WHERE owner=?1
                         UNION SELECT id FROM kn_text_readers WHERE principal IN (SELECT value FROM json_each(?2)))");
                let mut args = vec![
                    viewer.user.clone(),
                    serde_json::to_string(&grants.principals)?,
                ];
                // The caller selected documents from the catalog. Constrain
                // all retrieval paths, including the graph's fact filter,
                // before ranking or exposing any candidate to a model.
                if !selection.is_empty() {
                    sql.push_str(" AND d.doc_id IN (SELECT value FROM json_each(?))");
                    args.push(serde_json::to_string(selection)?);
                }
                if let Some(phrase) = literal {
                    if phrase.is_empty() {
                        sql.push_str(" AND 0");
                    } else {
                        sql.push_str(
                            " AND d.id IN (SELECT rowid FROM kn_text WHERE kn_text MATCH ?)",
                        );
                        args.push(phrase.to_owned());
                    }
                }
                if !filter.projects.is_empty() {
                    sql.push_str(" AND d.id IN (SELECT id FROM kn_metadata WHERE project IN (SELECT value FROM json_each(?)))");
                    args.push(serde_json::to_string(&filter.projects)?);
                }
                sql.push_str(" ORDER BY d.doc_id");
                let mut stmt = store.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let allowed = store
                .check_page(
                    identity,
                    &viewer.user,
                    &grants.principals,
                    &candidates,
                    &mut check,
                )?
                .allowed;
            let candidate_count = candidates.len();
            let store_id = stores.len();
            let mut classes = BTreeSet::new();
            let mut ready_count = 0;
            let mut graph_ready = false;
            let key = addon_index::scope_key(
                &viewer.org,
                &viewer.addon,
                &viewer.source,
                scope.owner.as_deref(),
            );
            revision.update(key.as_bytes());
            let conn = store.conn;
            {
                let mut stmt = conn.prepare(
                    "SELECT m.title,m.data,a.class,
                        coalesce(r.digest=v.digest AND r.class=a.class AND r.model=?2,0),
                        c.change_seq,coalesce(r.graph,0)
                     FROM kn_text_documents d JOIN kn_metadata m USING(id)
                     JOIN kn_access a USING(id) JOIN kn_acl_classes c ON c.id=a.class
                     JOIN kn_text_revisions v ON v.id=d.id
                     LEFT JOIN kn_ready r ON r.id=d.id WHERE d.doc_id=?1",
                )?;
                for (id, owner, version) in candidates {
                    if !allowed.contains(&id) || !viewer.allowed_on_peer(&id)? {
                        continue;
                    }
                    let (title, bytes, class, ready, seq, graph): (
                        String,
                        Vec<u8>,
                        i64,
                        bool,
                        i64,
                        bool,
                    ) = stmt.query_row(params![id, grants.embeddings], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    })?;
                    let mut metadata: KnowledgeMetadata =
                        decode_cbor_exact(&bytes).map_err(|_| access_denied())?;
                    if owner != viewer.user {
                        metadata.folder_id = None;
                        metadata.folder = None;
                    }
                    if let Some(link) = &metadata.project {
                        let scope = GrantScope {
                            org: &viewer.org,
                            addon: &viewer.addon,
                            owner: &owner,
                            identity: identity.ok_or_else(access_denied)?,
                        };
                        if link.subject_kind != 5
                            || link.collection_id.is_some()
                            || (grants.issuer(&link.subject_id).is_none()
                                && !grants.projects.contains_key(&link.subject_id))
                            || !scope.valid(
                                &viewer.source,
                                &id,
                                link,
                                grants.issuer(&link.subject_id),
                            )?
                        {
                            metadata.project = None;
                        }
                    }
                    let doc = Document {
                        store: store_id,
                        version,
                        owner,
                        title,
                        metadata,
                        class,
                        ready,
                        shared,
                        graph_seq: (ready && graph).then_some(seq),
                    };
                    if (filter.mine && doc.owner != viewer.user) || !doc.matches(filter) {
                        continue;
                    }
                    if ready {
                        classes.insert(class);
                        ready_count += 1;
                        graph_ready |= graph;
                    } else {
                        pending |= grants.embeddings.is_some();
                    }
                    revision.update((id.len() as u64).to_le_bytes());
                    revision.update(id.as_bytes());
                    revision.update(version.to_le_bytes());
                    revision.update(class.to_le_bytes());
                    revision.update(seq.to_le_bytes());
                    revision.update([u8::from(ready), u8::from(ready && graph)]);
                    ensure!(documents.insert(id, doc).is_none(), super::SnapshotChanged);
                }
            }
            let (dimension, graph_source) = graph_status(&conn, grants, &mut revision, false)?;
            let dimension = dimension.filter(|_| graph_ready);
            // The ACL class alone is sufficient on the normal unfiltered
            // path. Without a visible extraction, only the subset test
            // needs document IDs. Borrow those from the authorized rows.
            let subset = !classes.is_empty()
                && (!selection.is_empty()
                    || literal.is_some()
                    || !filter.projects.is_empty()
                    || ready_count != candidate_count);
            let mut ids = Vec::new();
            if dimension.is_some() || subset {
                ids.reserve(ready_count);
                ids.extend(documents.iter().filter_map(|(id, doc)| {
                    (doc.store == store_id && doc.ready).then_some(id.as_str())
                }));
            }
            restrict(&conn, &ids)?;
            let restricted = subset
                && conn.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM kn_access a JOIN kn_text_documents d USING(id)
                        WHERE a.class IN (SELECT value FROM json_each(?1))
                        AND NOT EXISTS (SELECT 1 FROM visible_docs v WHERE v.doc_id=d.doc_id)
                    )",
                    [serde_json::to_string(&classes)?],
                    |row| row.get::<_, bool>(0),
                )?;
            stores.push(Store {
                shared,
                key,
                conn,
                classes,
                restricted,
                project: None,
                dimension,
                graph_source,
            });
        }
        // A project file has no note author, folder, tag, image flag or share
        // timestamp. It cannot satisfy a predicate on any of those fields.
        if federate
            && !filter.mine
            && !filter.shared
            && !filter.has_image
            && filter.tags.is_empty()
            && filter.authors.is_empty()
            && filter.folders.is_empty()
            && filter.from_ms.is_none()
            && filter.to_ms.is_none()
        {
            for id in grants
                .projects
                .keys()
                .filter(|id| filter.projects.is_empty() || filter.projects.contains(id))
                .take(MAX_SEARCHED_SOURCES.saturating_sub(stores.len()))
            {
                let project =
                    project_studio::knowledge::require_member(&viewer.org, id, &viewer.user)?;
                let conn = Connection::open_with_flags(
                    Path::new(&project.dir_path).join("project.db"),
                    OpenFlags::SQLITE_OPEN_READ_ONLY,
                )?;
                conn.execute_batch("BEGIN")?;
                let (dimension, graph_source) = graph_status(&conn, grants, &mut revision, true)?;
                let key = project_vector_scope(id);
                revision.update(key.as_bytes());
                stores.push(Store {
                    shared: false,
                    key,
                    conn,
                    classes: BTreeSet::new(),
                    restricted: false,
                    project: Some(project),
                    dimension,
                    graph_source,
                });
            }
        }
        Ok(Self {
            stores,
            documents,
            authors,
            revision: hex::encode(revision.finalize()),
            pending,
        })
    }

    /// Resolve titles and old names only among documents the reader can see.
    pub fn links(&self) -> BTreeSet<(&str, &str)> {
        let mut titles: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut aliases: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, d) in &self.documents {
            if !d.metadata.title_norm.is_empty() {
                titles.entry(&d.metadata.title_norm).or_default().push(id);
            }
            for alias in &d.metadata.aliases {
                aliases.entry(alias).or_default().push(id);
            }
        }
        let mut links = BTreeSet::new();
        for (id, d) in &self.documents {
            let (src, owner) = (id.as_str(), &d.owner);
            for name in &d.metadata.targets {
                if let Some(matches) = titles
                    .get(name.as_str())
                    .or_else(|| aliases.get(name.as_str()))
                {
                    let mut same = matches
                        .iter()
                        .copied()
                        .filter(|&t| self.documents[t].owner == *owner);
                    let dest = match (same.next(), same.next(), matches.as_slice()) {
                        (Some(t), None, _) => Some(t),
                        (_, _, [t]) => Some(*t),
                        _ => None,
                    };
                    if let Some(t) = dest.filter(|&t| t != src) {
                        links.insert((src, t));
                    }
                }
            }
            for t in &d.metadata.links {
                if t != src && self.documents.contains_key(t) {
                    links.insert((src, t.as_str()));
                }
            }
        }
        links
    }

    pub(super) fn graph_links(&self) -> Vec<(String, String)> {
        let path = |id: &str| format!("{}\0{}", self.stores[self.documents[id].store].key, id);
        self.links()
            .into_iter()
            .map(|(a, b)| (path(a), path(b)))
            .collect()
    }
}

fn graph_status(
    conn: &Connection,
    grants: &Grants,
    revision: &mut Sha256,
    project: bool,
) -> Result<(Option<usize>, (String, Option<i64>))> {
    let meta = tentagraf::index_meta(conn)?;
    revision.update(meta.store_id.as_bytes());
    if project {
        revision.update(meta.graph_version.to_le_bytes());
    }
    let dimension = match &grants.embeddings {
        None => None,
        Some(target) => {
            let result = if project && tentagraf::any_file_without_graph(conn)? {
                Err(tentagraf::retrieve::SkipReason::Incomplete)
            } else {
                meta.search_dimension(target)
            };
            match result {
                Ok(dim) => dim,
                Err(reason) => {
                    tracing::debug!(
                        project,
                        reason = reason.as_str(),
                        "knowledge graph source omitted"
                    );
                    None
                }
            }
        }
    };
    // Eligibility can change without a new graph version, for example
    // when an imported store is flagged for re-embedding.
    revision.update((dimension.unwrap_or_default() as u64).to_le_bytes());
    // Project ACLs cover whole files. For notes, use graph_seq from
    // authorized documents so an unrelated publisher cannot force a redraw.
    Ok((
        dimension,
        (meta.store_id, project.then_some(meta.graph_version)),
    ))
}

#[cfg(test)]
mod tests;
