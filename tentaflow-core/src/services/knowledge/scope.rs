// ===== File: services/knowledge/scope.rs - KnowledgeScope and KnowledgeHandle =====
//
// The scope is built only by the factories below, each after the access check
// of its entry point. Its fields are private and it has no `Deserialize`, so it
// can neither be forged from `envelope.meta`, a tool argument or a block config,
// nor widened by a node once a run has it.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::project_studio::{knowledge, project_db, rag_settings, repository};

/// What kind of source a scope points at. Only projects carry a knowledge base
/// that Core runs flows over today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnowledgeKind {
    Project,
}

/// What the run may do to the source: a chat reads, an ingest writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnowledgeAccess {
    Read,
    Write,
}

/// The key a project's vectors are stored under in `addon_vector_namespaces`.
/// Existing project indexes were written under this key, so it stays; nothing
/// reads a project id back out of it.
pub fn project_vector_scope(project_id: &str) -> String {
    format!("ps-{project_id}")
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
}

impl KnowledgeScope {
    /// A project read as `user_id`. The user must be allowed to read the
    /// project's knowledge; a missing project and a refused one fail alike, so
    /// the error says nothing about which ids exist.
    pub fn for_project(org_id: &str, project_id: &str, user_id: &str) -> Result<Self> {
        let record = knowledge::require_member(org_id, project_id, user_id)?;
        Ok(Self::project(org_id, record, KnowledgeAccess::Read))
    }

    /// A project written by its ingest job. The job has no user: write access
    /// was checked when the job was queued and is re-checked by the job itself
    /// before every file, so this is called only by the job runner.
    pub fn for_project_ingest(org_id: &str, project_id: &str) -> Result<Self> {
        let record = repository::get_project(org_id, project_id)?
            .ok_or_else(knowledge::access_denied)?;
        Ok(Self::project(org_id, record, KnowledgeAccess::Write))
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
        }
    }

    /// Refuses a write through a scope minted for reading.
    pub fn require_write(&self, what: &str) -> Result<()> {
        match self.access {
            KnowledgeAccess::Write => Ok(()),
            KnowledgeAccess::Read => Err(anyhow::anyhow!(
                "{what}: the knowledge source of this run is read-only"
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

    /// The same test scope with the TentaGraf search switch set.
    #[cfg(test)]
    pub(crate) fn with_tentagraf_search(mut self, enabled: bool) -> Self {
        self.tentagraf_search = enabled;
        self
    }
}

/// How a tool names a knowledge source: `project:<id>`. It is opaque to the
/// model - never a path or a namespace - and a handle of any other shape is
/// refused exactly like a source that does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeHandle {
    Project(String),
}

impl KnowledgeHandle {
    pub fn parse(raw: &str) -> Result<Self> {
        let (kind, id) = raw.trim().split_once(':').ok_or_else(knowledge::access_denied)?;
        match kind {
            "project" => {
                project_db::validate_project_id(id).map_err(|_| knowledge::access_denied())?;
                Ok(Self::Project(id.to_string()))
            }
            _ => Err(knowledge::access_denied()),
        }
    }

    /// The project behind the handle.
    pub fn project_id(&self) -> &str {
        match self {
            Self::Project(id) => id,
        }
    }
}

impl fmt::Display for KnowledgeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Project(id) => write!(f, "project:{id}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_names_a_project_and_nothing_else() {
        let id = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let handle = KnowledgeHandle::parse(&format!("project:{id}")).expect("project handle");
        assert_eq!(handle, KnowledgeHandle::Project(id.to_string()));
        assert_eq!(handle.to_string(), format!("project:{id}"));

        // A well-formed id is only a candidate: whether it exists is decided
        // by the access check, with the same refusal as these.
        assert!(KnowledgeHandle::parse("project:no-such-project").is_ok());
        for raw in ["project:../x", "addon:foo", "", "project:", "ps-abc", id, "project:ABC"] {
            let error = KnowledgeHandle::parse(raw).unwrap_err().to_string();
            assert!(
                error.starts_with("knowledge source not found or access denied"),
                "{raw}: {error}"
            );
        }
    }

    #[test]
    fn a_read_scope_refuses_a_write() {
        let home = std::path::Path::new("/tmp/p");
        let read = KnowledgeScope::for_test("p", "org-1", home, KnowledgeAccess::Read, None);
        assert!(read.require_write("store").is_err());
        let write = KnowledgeScope::for_test("p", "org-1", home, KnowledgeAccess::Write, None);
        assert!(write.require_write("store").is_ok());
        assert_eq!(write.vectors_dir(), home.join("vectors"));
        assert_eq!(write.vector_scope(), "ps-p");
    }
}
