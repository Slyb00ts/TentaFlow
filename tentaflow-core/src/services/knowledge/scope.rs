// ===== File: services/knowledge/scope.rs - KnowledgeScope and KnowledgeHandle =====
//
// The scope is built only by the factories below, each after the access check
// of its entry point. Its fields are private and it has no `Deserialize`, so it
// can neither be forged from `envelope.meta`, a tool argument or a block config,
// nor widened by a node once a run has it.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;

use crate::addon::knowledge::ReadGrant;
use crate::compliance::governance::excerpts::Question;
use crate::project_studio::{
    citations::Documents, knowledge, project_db, rag_settings, repository, summary::Reading,
};

/// The physical store is chosen by Core before the flow starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnowledgeKind {
    Project,
    AddonSource,
}

/// What the run may do to the source: a chat reads, an ingest writes, and a build of the
/// TentaGraf of an indexed file writes the graph alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnowledgeAccess {
    Read,
    Write,
    Graph,
}

/// The key a project's vectors are stored under in `addon_vector_namespaces`.
/// Existing project indexes were written under this key, so it stays; nothing
/// reads a project id back out of it.
pub fn project_vector_scope(project_id: &str) -> String {
    format!("ps-{project_id}")
}

/// Key of a fragment's project id, carried by a fragment (search hit,
/// citation, context passage) found in a search over several sources.
/// Absent on a fragment of a single-source search.
pub const PROJECT_ID_KEY: &str = "project_id";

/// Key of the name of a fragment's project, beside `PROJECT_ID_KEY`.
pub const PROJECT_NAME_KEY: &str = "project";

/// A guest can invalidate its own content, but only the reconciler can bind
/// a document, access class and embedding space to an ingest run.
#[derive(Debug, Clone)]
pub(crate) struct AddonIngest {
    pub(crate) core: crate::db::DbPool,
    pub(crate) cache: super::owner_cache::OwnerCache,
    pub(crate) db: crate::db::DbPool,
    pub(crate) handle: String,
    pub(crate) doc_id: String,
    pub(crate) class: i64,
    pub(crate) model: String,
    pub(crate) owner: String,
    pub(crate) graph: bool,
    pub(crate) exhausted: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl AddonIngest {
    pub(crate) fn extract_graph(&self) -> bool {
        self.graph && !self.exhausted.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// What an ingest did to the stored fragments of its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileIndex {
    /// The fragments stored before are as they were.
    Untouched,
    /// The old fragments were being withdrawn and the new ones are not in place.
    Broken,
    /// This many new fragments are stored and bound to the version of the file.
    Written(u32),
}

/// Follows the index of one project file through every attempt of its ingest. A run that fails
/// or is stopped returns no answer, and only this tells whether its file can still be searched.
#[derive(Debug, Clone)]
pub(crate) struct FileIndexWrites {
    project: crate::db::DbPool,
    file_id: String,
    state: std::sync::Arc<parking_lot::Mutex<FileIndex>>,
}

impl FileIndexWrites {
    pub(crate) fn new(project: crate::db::DbPool, file_id: &str) -> Self {
        Self {
            project,
            file_id: file_id.to_owned(),
            state: std::sync::Arc::new(parking_lot::Mutex::new(FileIndex::Untouched)),
        }
    }

    /// Called before the first old fragment goes. The row of the file leaves `ready` in the
    /// same step, so a process that dies here leaves no broken index that looks whole.
    pub(crate) fn begin(&self) -> Result<()> {
        repository::mark_file_indexing(&self.project, &self.file_id)?;
        *self.state.lock() = FileIndex::Broken;
        Ok(())
    }

    pub(crate) fn finish(&self, fragments: u32) {
        *self.state.lock() = FileIndex::Written(fragments);
    }

    pub(crate) fn state(&self) -> FileIndex {
        *self.state.lock()
    }
}

/// The knowledge source of one run, minted by Core.
#[derive(Debug, Clone)]
pub struct KnowledgeScope {
    kind: KnowledgeKind,
    source_id: String,
    org_id: String,
    label: String,
    vector_scope: String,
    data_home: PathBuf,
    access: KnowledgeAccess,
    model_hint: Option<String>,
    tentagraf_search: bool,
    ingest: Option<AddonIngest>,
    index_writes: Option<FileIndexWrites>,
    graph_reading: Option<Arc<Reading>>,
    readers: Vec<ReadGrant>,
    documents: Documents,
}

impl KnowledgeScope {
    /// A project read as `user_id`. The user must be allowed to read the
    /// project's knowledge; a missing project and a refused one fail alike, so
    /// the error says nothing about which ids exist.
    pub fn for_project(org_id: &str, project_id: &str, user_id: &str) -> Result<Self> {
        let record = knowledge::require_member(org_id, project_id, user_id)?;
        Ok(Self::project(org_id, record, KnowledgeAccess::Read))
    }

    pub(crate) fn for_project_chat(org_id: &str, project_id: &str, user_id: &str) -> Result<Self> {
        let mut scope = Self::for_project(org_id, project_id, user_id)?;
        scope.readers = ReadGrant::linked(org_id, user_id, project_id, &scope.documents)?;
        Ok(scope)
    }

    pub(crate) fn for_handle(
        org_id: &str,
        handle: &KnowledgeHandle,
        user_id: &str,
    ) -> Result<Self> {
        match handle {
            KnowledgeHandle::Project(id) => Self::for_project(org_id, id, user_id),
            KnowledgeHandle::AddonSource(id) => {
                let documents = Documents::default();
                let reader = ReadGrant::new(org_id, user_id, id, &documents)?;
                Ok(Self {
                    kind: KnowledgeKind::AddonSource,
                    source_id: id.clone(),
                    org_id: org_id.to_owned(),
                    label: reader.name().to_owned(),
                    vector_scope: reader.key(),
                    data_home: reader.directory()?,
                    access: KnowledgeAccess::Read,
                    model_hint: None,
                    tentagraf_search: true,
                    ingest: None,
                    index_writes: None,
                    graph_reading: None,
                    readers: vec![reader],
                    documents,
                })
            }
        }
    }

    pub(crate) fn resolve(
        org: &str,
        user: &str,
        handle: &KnowledgeHandle,
        bound: Option<&Self>,
        set: Option<&KnowledgeSet>,
    ) -> Result<Self> {
        let scope = if let Some(set) = set {
            set.get(handle).ok_or_else(knowledge::access_denied)?
        } else if let Some(bound) = bound.filter(|s| s.handle() == *handle || !s.readers.is_empty())
        {
            if bound.handle() != *handle {
                return Err(knowledge::access_denied());
            }
            bound
        } else {
            return Self::for_handle(org, handle, user);
        };
        if scope.org_id() != org {
            return Err(knowledge::access_denied());
        }
        scope.recheck(user)?;
        Ok(scope.clone())
    }

    pub(crate) async fn search(
        &self,
        vectors: &crate::services::vector::NamespaceManager,
        user: &str,
        question: &Question<'_>,
        embedding: &[f32],
        source_ids: &[String],
        limit: usize,
    ) -> Result<Vec<knowledge::KnowledgeHit>> {
        self.recheck(user)?;
        let project = self.kind == KnowledgeKind::Project;
        if project && (self.readers.is_empty() || !source_ids.is_empty()) {
            return knowledge::search(
                vectors,
                &self.org_id,
                &self.source_id,
                embedding,
                Some(&question.here()),
                source_ids,
                limit,
            );
        }
        let mut lists = Vec::new();
        for (index, reader) in self.readers.iter().enumerate() {
            let rows = reader
                .search(
                    user,
                    question,
                    embedding,
                    limit,
                    project && index == 0,
                    source_ids,
                )
                .await?;
            lists.push(rows);
        }
        Ok(super::interleave_hits(
            lists,
            limit,
            knowledge::KnowledgeHit::key,
        ))
    }

    pub(crate) fn readers(&self) -> &[ReadGrant] {
        &self.readers
    }

    pub(crate) fn has_shared_input(&self) -> bool {
        self.readers.iter().any(ReadGrant::has_shared_input)
    }

    pub(crate) fn documents(&self) -> &Documents {
        &self.documents
    }

    pub(crate) fn recheck(&self, user: &str) -> Result<()> {
        self.require_read()?;
        if self.kind == KnowledgeKind::Project {
            knowledge::require_member(&self.org_id, &self.source_id, user)?;
        }
        for reader in &self.readers {
            reader.recheck(user)?;
        }
        Ok(())
    }

    /// A project written by its ingest job. The job has no user: write access
    /// was checked when the job was queued and is re-checked by the job itself
    /// before every file, so this is called only by the job runner.
    pub(crate) fn for_project_ingest(
        org_id: &str,
        project_id: &str,
        index_writes: FileIndexWrites,
    ) -> Result<Self> {
        let record =
            repository::get_project(org_id, project_id)?.ok_or_else(knowledge::access_denied)?;
        Ok(Self {
            index_writes: Some(index_writes),
            ..Self::project(org_id, record, KnowledgeAccess::Write)
        })
    }

    /// The project of `reading`, whose stored fragments get their TentaGraf built. As with
    /// [`Self::for_project_ingest`], only the job runner calls this, after its access check.
    pub(crate) fn for_graph_build(reading: Arc<Reading>) -> Result<Self> {
        let record = repository::get_project(&reading.org, &reading.project)?
            .ok_or_else(knowledge::access_denied)?;
        let org = reading.org.clone();
        Ok(Self {
            graph_reading: Some(reading),
            ..Self::project(&org, record, KnowledgeAccess::Graph)
        })
    }

    fn project(
        org_id: &str,
        record: crate::project_studio::models::ProjectRecord,
        access: KnowledgeAccess,
    ) -> Self {
        // The model a project names is a hint for blocks that ask for it; a
        // project whose settings cannot be read simply names none and does not
        // search its TentaGraf.
        let pool = project_db::open(&record.project_id).ok();
        let model_hint = pool.as_ref().and_then(rag_settings::project_model);
        let tentagraf_search = pool
            .as_ref()
            .is_some_and(rag_settings::tentagraf_search_enabled);
        Self {
            kind: KnowledgeKind::Project,
            ingest: None,
            index_writes: None,
            graph_reading: None,
            readers: Vec::new(),
            documents: Documents::default(),
            vector_scope: project_vector_scope(&record.project_id),
            data_home: PathBuf::from(&record.dir_path),
            source_id: record.project_id,
            org_id: org_id.to_string(),
            label: record.name,
            access,
            model_hint,
            tentagraf_search,
        }
    }

    pub(super) fn for_addon_ingest(
        org: &str,
        key: &str,
        data_home: PathBuf,
        ingest: AddonIngest,
    ) -> Self {
        Self {
            kind: KnowledgeKind::AddonSource,
            source_id: key.to_owned(),
            vector_scope: key.to_owned(),
            org_id: org.to_owned(),
            label: ingest.handle.clone(),
            data_home,
            access: KnowledgeAccess::Write,
            model_hint: None,
            tentagraf_search: false,
            ingest: Some(ingest),
            index_writes: None,
            graph_reading: None,
            readers: Vec::new(),
            documents: Documents::default(),
        }
    }

    pub(crate) fn addon_ingest(&self) -> Option<&AddonIngest> {
        self.ingest.as_ref()
    }

    /// Set only in the ingest of a project file.
    pub(crate) fn index_writes(&self) -> Option<&FileIndexWrites> {
        self.index_writes.as_ref()
    }

    /// The one reading of a file whose stored fragments this run builds the TentaGraf from.
    pub(crate) fn graph_reading(&self) -> Option<&Reading> {
        self.graph_reading.as_deref()
    }

    pub fn kind(&self) -> KnowledgeKind {
        self.kind
    }

    pub fn source_id(&self) -> &str {
        &self.source_id
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    /// Name of the source as a reader knows it.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Key of the source's vector namespaces.
    pub fn vector_scope(&self) -> &str {
        &self.vector_scope
    }

    pub fn data_home(&self) -> &Path {
        &self.data_home
    }

    /// Where a vector namespace of this source is created when it does not exist yet.
    pub fn vectors_dir(&self) -> PathBuf {
        self.data_home.join("vectors")
    }

    /// The source's own database: the one SQLite file holding its documents
    /// and its TentaGraf tables, so a document and its graph change together.
    pub fn database(&self) -> Result<crate::db::DbPool> {
        match self.kind {
            KnowledgeKind::Project => project_db::open(&self.source_id),
            KnowledgeKind::AddonSource => self
                .ingest
                .as_ref()
                .map(|i| i.db.clone())
                .ok_or_else(knowledge::access_denied),
        }
    }

    pub fn access(&self) -> KnowledgeAccess {
        self.access
    }

    /// The model the source names for its blocks, if any.
    pub fn model_hint(&self) -> Option<&str> {
        self.model_hint.as_deref()
    }

    /// Whether a search in this source adds the TentaGraf's ranking (the
    /// project's "Wyszukiwanie z TentaGrafem" switch, read when the scope was
    /// minted).
    pub fn tentagraf_search(&self) -> bool {
        self.tentagraf_search
    }

    pub fn handle(&self) -> KnowledgeHandle {
        match self.kind {
            KnowledgeKind::Project => KnowledgeHandle::Project(self.source_id.clone()),
            KnowledgeKind::AddonSource => KnowledgeHandle::AddonSource(
                self.ingest
                    .as_ref()
                    .map(|ingest| ingest.handle.clone())
                    .unwrap_or_else(|| self.source_id.clone()),
            ),
        }
    }

    /// Refuses a write of the source's index through a scope minted for reading or for its
    /// TentaGraf alone.
    pub fn require_write(&self, what: &str) -> Result<()> {
        match self.access {
            KnowledgeAccess::Write => Ok(()),
            KnowledgeAccess::Read => Err(anyhow::anyhow!(
                "{what}: the knowledge source of this run is read-only"
            )),
            KnowledgeAccess::Graph => Err(anyhow::anyhow!(
                "{what}: a TentaGraf build does not write the index of its source"
            )),
        }
    }

    /// Refuses a scope minted for an ingest where only reading is meant: a
    /// set of sources never writes, so it never holds a writer's scope.
    fn require_read(&self) -> Result<()> {
        match self.access {
            KnowledgeAccess::Read => Ok(()),
            KnowledgeAccess::Write | KnowledgeAccess::Graph => Err(anyhow::anyhow!(
                "a set of knowledge sources is read-only and cannot hold an ingest's source"
            )),
        }
    }

    /// A scope over a project that need not exist in the registry, for tests
    /// of blocks that only read the scope's fields.
    #[cfg(test)]
    pub(crate) fn for_test(
        project_id: &str,
        org_id: &str,
        data_home: &Path,
        access: KnowledgeAccess,
        model_hint: Option<&str>,
    ) -> Self {
        Self {
            kind: KnowledgeKind::Project,
            ingest: None,
            index_writes: None,
            graph_reading: None,
            readers: Vec::new(),
            documents: Documents::default(),
            source_id: project_id.to_string(),
            org_id: org_id.to_string(),
            label: format!("project {project_id}"),
            vector_scope: project_vector_scope(project_id),
            data_home: data_home.to_path_buf(),
            access,
            model_hint: model_hint.map(str::to_string),
            tentagraf_search: false,
        }
    }
}

/// Several knowledge sources asked as one: a question an agent puts to more
/// than one project runs the search flow ONCE over all of them, instead of
/// one whole pipeline (embeddings, search, reranker, answer model) per source.
///
/// Built only from scopes Core minted after their own access check, so it
/// carries the same guarantees: private fields, no `Deserialize`, nothing a
/// model or a block can widen. A set is read-only - it is never bound to an
/// ingest.
#[derive(Debug, Clone)]
pub struct KnowledgeSet {
    sources: Vec<KnowledgeScope>,
}

impl KnowledgeSet {
    /// The projects behind `handles`, read as `user_id`. Every handle goes
    /// through `KnowledgeScope::for_project`, so one missing or refused
    /// project fails the whole set with the same uniform denial.
    pub fn for_projects(org_id: &str, handles: &[KnowledgeHandle], user_id: &str) -> Result<Self> {
        let sources = handles
            .iter()
            .map(|handle| KnowledgeScope::for_project(org_id, handle.project_id()?, user_id))
            .collect::<Result<Vec<_>>>()?;
        Self::from_scopes(sources)
    }

    /// A set of scopes already minted for reading. A source named twice is
    /// asked once, in the place it was first named.
    pub fn from_scopes(scopes: Vec<KnowledgeScope>) -> Result<Self> {
        let mut sources: Vec<KnowledgeScope> = Vec::with_capacity(scopes.len());
        for scope in scopes {
            scope.require_read()?;
            if !sources.iter().any(|known| known.handle() == scope.handle()) {
                sources.push(scope);
            }
        }
        if sources.is_empty() || sources.len() > knowledge::MAX_SEARCHED_SOURCES {
            return Err(knowledge::access_denied());
        }
        Ok(Self { sources })
    }

    /// The sources in the order they were named.
    pub fn sources(&self) -> &[KnowledgeScope] {
        &self.sources
    }

    /// The source of the set behind `handle`, if it is one of them.
    pub fn get(&self, handle: &KnowledgeHandle) -> Option<&KnowledgeScope> {
        self.sources.iter().find(|scope| &scope.handle() == handle)
    }

    /// The sources' names, in the set's order.
    pub fn labels(&self) -> Vec<&str> {
        self.sources.iter().map(KnowledgeScope::label).collect()
    }

    /// The model the sources name, only when every one names the same: a
    /// set whose projects disagree has no single model, and picking one would
    /// answer a question about one project with another project's model.
    pub fn model_hint(&self) -> Option<&str> {
        let first = self.sources.first()?.model_hint()?;
        self.sources
            .iter()
            .all(|scope| scope.model_hint() == Some(first))
            .then_some(first)
    }

    /// Reads the user's access to every source again. A run over a set may
    /// take minutes; a source withdrawn meanwhile fails the whole answer,
    /// because the answer mixes fragments of every source and cannot be
    /// split back per source afterwards.
    pub fn recheck(&self, user_id: &str) -> Result<()> {
        for scope in &self.sources {
            scope.recheck(user_id)?;
        }
        Ok(())
    }
}

/// How a tool names a knowledge source: `project:<id>`. It is opaque to the
/// model - never a path or a namespace - and a handle of any other shape is
/// refused exactly like a source that does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeHandle {
    Project(String),
    AddonSource(String),
}

impl KnowledgeHandle {
    pub(crate) fn available(org: &str, user: &str) -> Result<Vec<Self>> {
        let mut handles = Vec::new();
        if crate::project_studio::db::pool().is_ok() {
            handles.extend(
                knowledge::readable_projects(org, user)?
                    .into_iter()
                    .map(|record| Self::Project(record.project_id)),
            );
        }
        handles.extend(
            ReadGrant::sources(org, user)?
                .into_iter()
                .map(|(handle, _, _)| handle),
        );
        Ok(handles)
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let (kind, id) = raw
            .trim()
            .split_once(':')
            .ok_or_else(knowledge::access_denied)?;
        match kind {
            "project" => {
                project_db::validate_project_id(id).map_err(|_| knowledge::access_denied())?;
                Ok(Self::Project(id.to_string()))
            }
            "addon" => {
                let (addon, source) = id.split_once('/').ok_or_else(knowledge::access_denied)?;
                for name in [addon, source] {
                    crate::addon::fs_sandbox::validate_addon_id(name)
                        .map_err(|_| knowledge::access_denied())?;
                }
                Ok(Self::AddonSource(id.to_string()))
            }
            _ => Err(knowledge::access_denied()),
        }
    }

    /// The project behind the handle.
    pub fn project_id(&self) -> Result<&str> {
        match self {
            Self::Project(id) => Ok(id),
            Self::AddonSource(_) => Err(knowledge::access_denied()),
        }
    }
}

impl fmt::Display for KnowledgeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Project(id) => write!(f, "project:{id}"),
            Self::AddonSource(id) => write!(f, "addon:{id}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A set is minted from projects the user may read: a project that does
    /// not exist and one the user is not a member of refuse the whole set with
    /// the same error, so the set says nothing about which ids exist.
    #[test]
    fn a_set_refuses_a_missing_and_a_foreign_project_alike() {
        use crate::project_studio::{models::MemberInput, repository};
        let root = tempfile::tempdir().expect("tempdir");
        let _ = crate::project_studio::db::init(&root.path().join("projects.db"));
        let org = "org-knowledge-set";
        let reader = format!("reader-{}", uuid::Uuid::new_v4());
        let project = |name: &str, member: bool| -> String {
            let id = format!("set-{}", uuid::Uuid::new_v4());
            let dir = root.path().join(&id);
            std::fs::create_dir_all(&dir).expect("project dir");
            let members = if member {
                vec![MemberInput {
                    user_id: reader.clone(),
                    functions: vec!["developer".into()],
                    project_admin: false,
                    expires_at: None,
                }]
            } else {
                Vec::new()
            };
            repository::create_project(
                &id,
                org,
                name,
                "",
                "custom",
                "[\"knowledge\"]",
                "owner",
                &dir.to_string_lossy(),
                "",
                None,
                false,
                false,
                false,
                &members,
            )
            .expect("project");
            id
        };
        let a = KnowledgeHandle::Project(project("Alfa", true));
        let b = KnowledgeHandle::Project(project("Beta", true));
        let foreign = KnowledgeHandle::Project(project("Obcy", false));
        let missing = KnowledgeHandle::Project(format!("set-{}", uuid::Uuid::new_v4()));

        let set = KnowledgeSet::for_projects(org, &[a.clone(), b.clone(), a.clone()], &reader)
            .expect("both projects are readable");
        assert_eq!(
            set.labels(),
            ["Alfa", "Beta"],
            "a repeated handle is asked once"
        );
        assert!(set.get(&b).is_some() && set.get(&foreign).is_none());
        assert!(set.recheck(&reader).is_ok());

        let refused = |handles: &[KnowledgeHandle]| {
            KnowledgeSet::for_projects(org, handles, &reader)
                .unwrap_err()
                .to_string()
        };
        let by_foreign = refused(&[a.clone(), foreign]);
        let by_missing = refused(&[a.clone(), missing]);
        assert_eq!(by_foreign, by_missing);
        assert!(by_foreign.starts_with("knowledge source not found or access denied"));
        assert_eq!(
            refused(&[]),
            by_missing,
            "an empty set is refused the same way"
        );
        std::mem::forget(root);
    }
}
