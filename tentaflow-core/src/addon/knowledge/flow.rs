// ============ File: flow.rs - Reader-bound knowledge for catalog tools and flow retrieval ============

use anyhow::{ensure, Result};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeFilter, KnowledgeViewInput, KnowledgeViewKind,
};

use super::{
    background, query,
    reader::Viewer,
    source::{Action, Hit, Listing, Page, SourceReply, PREVIEW},
};
use crate::compliance::governance::excerpts::Question;
use crate::project_studio::{
    citations::Documents,
    knowledge::{access_denied, KnowledgeHit, MAX_SEARCHED_SOURCES},
    summary::StoredSummary,
};
use crate::services::knowledge::{KnowledgeCatalog, KnowledgeHandle};

#[derive(Clone, Debug)]
pub(crate) struct ReadGrant {
    viewer: Viewer,
    name: String,
    project: Option<String>,
    observed: Arc<Mutex<BTreeSet<String>>>,
    shared: Arc<AtomicBool>,
    documents: Documents,
}

impl ReadGrant {
    pub(crate) fn sources(
        org: &str,
        user: &str,
    ) -> Result<Vec<(KnowledgeHandle, String, Option<String>)>> {
        let Some(manager) = background::manager() else {
            return Ok(Vec::new());
        };
        Viewer::available(&manager, org, user, false)?
            .into_iter()
            .map(|(viewer, _)| {
                let manifest = manager.load_addon_manifest(&viewer.addon)?;
                Ok((viewer.handle(), manifest.display_name, manifest.description))
            })
            .collect()
    }

    pub(crate) fn new(org: &str, user: &str, id: &str, documents: &Documents) -> Result<Self> {
        let manager = background::manager().ok_or_else(access_denied)?;
        let (addon, source) = id.split_once('/').ok_or_else(access_denied)?;
        let viewer = Viewer {
            peer: None,
            org: org.into(),
            user: user.into(),
            addon: addon.into(),
            source: source.into(),
        };
        viewer
            .permissions(&manager, false)
            .map_err(|_| access_denied())?;
        let name = manager.load_addon_manifest(addon)?.display_name;
        Ok(Self {
            viewer,
            name,
            documents: documents.clone(),
            project: None,
            observed: Default::default(),
            shared: Default::default(),
        })
    }

    pub(crate) fn linked(
        org: &str,
        user: &str,
        project: &str,
        documents: &Documents,
    ) -> Result<Vec<Self>> {
        let Some(manager) = background::manager() else {
            return Ok(Vec::new());
        };
        let mut grants = Vec::new();
        for (viewer, access) in Viewer::available(&manager, org, user, true)? {
            if access.projects.contains_key(project) {
                let name = manager.load_addon_manifest(&viewer.addon)?.display_name;
                grants.push(Self {
                    viewer,
                    name,
                    documents: documents.clone(),
                    project: Some(project.into()),
                    observed: Default::default(),
                    shared: Default::default(),
                });
                if grants.len() * 2 + 1 >= MAX_SEARCHED_SOURCES - 1 {
                    break;
                }
            }
        }
        Ok(grants)
    }

    pub(crate) fn handle(&self) -> KnowledgeHandle {
        self.viewer.handle()
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    pub(crate) fn key(&self) -> String {
        self.viewer.key()
    }
    pub(crate) fn directory(&self) -> Result<std::path::PathBuf> {
        super::source_directory(
            &self.viewer.org,
            &self.viewer.addon,
            &self.viewer.source,
            Some(&self.viewer.user),
        )
    }

    pub(crate) fn has_shared_input(&self) -> bool {
        self.shared.load(Ordering::Acquire)
    }

    fn record(&self, id: &str, shared: bool) {
        if shared {
            self.shared.store(true, Ordering::Release);
        }
        if self.observed.lock().insert(id.into()) {
            self.documents.record(&self.viewer.handle().to_string(), id);
        }
    }

    pub(crate) fn recheck(&self, user: &str) -> Result<()> {
        if user != self.viewer.user {
            return Err(access_denied());
        }
        let manager = background::manager().ok_or_else(access_denied)?;
        let grants = self.viewer.permissions(&manager, self.project.is_some())?;
        // The project search can return files even when no addon
        // document was observed. Membership must then still be live.
        grants.require_membership(self.project.as_deref())?;
        let ids = self.observed.lock().clone();
        if self
            .viewer
            .readable_ids(&manager, &grants, &ids, self.project.as_deref())?
            != ids
        {
            return Err(access_denied());
        }
        Ok(())
    }

    pub(crate) async fn search(
        &self,
        user: &str,
        question: &Question<'_>,
        vector: &[f32],
        limit: usize,
        include_project: bool,
        source_ids: &[String],
    ) -> Result<Vec<KnowledgeHit>> {
        if self.viewer.user != user {
            return Err(access_denied());
        }
        let manager = background::manager().ok_or_else(access_denied)?;
        let viewer = self.viewer.clone();
        let worker = manager.clone();
        let linked = self.project.clone();
        let federate = include_project && linked.is_some();
        let input = KnowledgeViewInput {
            source: self.viewer.source.clone(),
            kind: KnowledgeViewKind::Search,
            query: question.here(),
            center: None,
            depth: 0,
            limit: limit.try_into()?,
            federate,
            filter: KnowledgeFilter {
                projects: linked.clone().into_iter().collect(),
                ..Default::default()
            },
        };
        // Keep the gateway permit through retrieval, including after the
        // blocking preparation finishes. Inbound requests use a separate pool.
        let _permit = super::SLOTS.acquire().await?;
        let query = question.elsewhere();
        let count = input.limit;
        let mut probe = vector.to_vec();
        let selection = source_ids.to_vec();
        let (access, probe, forwarded) = tokio::task::spawn_blocking(move || {
            let access = viewer.grants(&worker, linked.is_some())?;
            access.require_membership(linked.as_deref())?;
            if access.embeddings.is_none() {
                probe.clear();
            }
            if let Some(remote) = viewer.remote(&worker)? {
                let action = Action::Search {
                    text: query,
                    vector: probe,
                    model: access.embeddings.clone(),
                    limit: count,
                };
                let SourceReply::Hits(hits) =
                    viewer.read_source(&worker, &remote, linked.as_deref(), &selection, action)?
                else {
                    return Err(access_denied());
                };
                ensure!(
                    hits.len() <= limit && hits.iter().all(|hit| hit.result.doc_id.is_some()),
                    "unexpected remote hit"
                );
                return Ok((access, Vec::new(), Some(hits)));
            }
            viewer.prepare(&worker)?;
            Ok::<_, anyhow::Error>((access, probe, None))
        })
        .await??;
        let remote_project = forwarded.is_some() && federate;
        let ranked = if let Some(rows) = forwarded {
            rows
        } else {
            let (ranked, _, _) = query::retrieve(
                &manager,
                &self.viewer,
                &access,
                &input,
                probe,
                source_ids,
                &Default::default(),
            )
            .await?;
            ranked.into_iter().map(Hit::from).collect()
        };
        let mut hits = Vec::new();
        for row in ranked {
            let item = row.result;
            let (handle, file_id, name, kind) = if let Some(doc) = item.doc_id {
                self.record(&doc, row.shared);
                (
                    self.viewer.handle().to_string(),
                    doc,
                    self.name.clone(),
                    "addon",
                )
            } else {
                let id = item.project_id.clone().ok_or_else(access_denied)?;
                ensure!(self.project.as_ref() == Some(&id), "unexpected project");
                (
                    KnowledgeHandle::Project(id).to_string(),
                    item.file_id.ok_or_else(access_denied)?,
                    item.project_name.clone().ok_or_else(access_denied)?,
                    "project",
                )
            };
            hits.push(KnowledgeHit {
                source_id: row.source_id,
                handle,
                source_name: name,
                source_kind: kind.into(),
                file_id,
                author: item.author,
                file_path: item.title,
                chunk_index: row.chunk,
                score: row.score,
                text: item.text,
                location: item.location,
                project_name: item.project_name.unwrap_or_default(),
                project_id: item.project_id.unwrap_or_default(),
            });
        }
        if remote_project {
            // The project belongs to this gateway. Its files never need to
            // travel to the node serving the linked addon.
            let project = self.project.as_deref().ok_or_else(access_denied)?;
            let files = crate::project_studio::knowledge::search(
                crate::services::vector_namespace_manager(&manager.db),
                &self.viewer.org,
                project,
                vector,
                Some(&question.here()),
                source_ids,
                limit,
            )?;
            hits = crate::services::knowledge::interleave_hits(
                vec![hits, files],
                limit,
                KnowledgeHit::key,
            );
        }
        self.recheck(user)?;
        Ok(hits)
    }

    fn catalog(&self, selection: &[String], listing: Listing) -> Result<Page> {
        let manager = background::manager().ok_or_else(access_denied)?;
        let page = if let Some(remote) = self.viewer.remote(&manager)? {
            let reply = self.viewer.read_source(
                &manager,
                &remote,
                self.project.as_deref(),
                selection,
                Action::List(listing),
            )?;
            let SourceReply::Page(page) = reply else {
                return Err(access_denied());
            };
            page
        } else {
            let grants = self.viewer.grants(&manager, self.project.is_some())?;
            grants.require_membership(self.project.as_deref())?;
            listing.read(
                &manager,
                &self.viewer,
                &grants,
                self.project.as_deref(),
                selection,
            )?
        };
        for entry in &page.rows {
            self.record(&entry.id, entry.shared);
        }
        Ok(page)
    }

    fn excerpts(
        &self,
        selection: &[String],
        offset: u32,
        limit: u32,
        random: bool,
    ) -> Result<(Vec<StoredSummary>, u32)> {
        let page = self.catalog(
            selection,
            Listing::Summaries {
                offset,
                limit,
                random,
            },
        )?;
        let mut rows = Vec::with_capacity(page.rows.len());
        for entry in page.rows {
            let (summary, size) = entry.excerpt.ok_or_else(access_denied)?;
            let updated_at = chrono::DateTime::from_timestamp_millis(entry.updated_ms)
                .ok_or_else(access_denied)?
                .to_rfc3339();
            rows.push(StoredSummary {
                file_id: entry.id.clone(),
                source_id: entry.id,
                path: entry.title,
                status: "ready".into(),
                summary_tokens: crate::metrics::token_counter::estimate_tokens(&summary) as u32,
                summary,
                coverage_pct: if size <= PREVIEW {
                    100
                } else {
                    (PREVIEW * 100 / size) as u32
                },
                error: String::new(),
                updated_at,
            });
        }
        Ok((rows, page.total))
    }
}

impl KnowledgeCatalog for ReadGrant {
    fn sources_json(&self) -> Result<serde_json::Value> {
        let page = self.catalog(&[], Listing::Sources)?;
        let items = page
            .rows
            .into_iter()
            .map(|entry| {
                json!({
                    "source_id": entry.id, "kind": "document", "name": entry.title,
                    "updated_ms": entry.updated_ms, "tags": entry.tags,
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "source": self.viewer.handle().to_string(),
            "sources": items,
            "total": page.total,
        }))
    }

    fn summaries_for(&self, file_ids: &[String]) -> Result<Vec<StoredSummary>> {
        // An explicit selection may span more than one bounded reply.
        // Partition by id so edits cannot shift a row across page offsets.
        let mut ids = file_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut rows = Vec::new();
        for page in ids.chunks(crate::project_studio::summary::MAX_DIGEST_FILES as usize) {
            rows.extend(self.excerpts(page, 0, page.len().try_into()?, false)?.0);
        }
        rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(rows)
    }

    fn list_summaries(
        &self,
        source_ids: &[String],
        offset: u32,
        limit: u32,
    ) -> Result<(Vec<StoredSummary>, u32)> {
        self.excerpts(source_ids, offset, limit, false)
    }

    fn random_summaries(&self, source_ids: &[String], count: u32) -> Result<Vec<StoredSummary>> {
        Ok(self.excerpts(source_ids, 0, count, true)?.0)
    }

    fn ready_files(&self) -> Result<Vec<(String, String)>> {
        let mut files = Vec::new();
        let mut snapshot = None;
        loop {
            let page = self.catalog(&[], Listing::Files(files.len().try_into()?))?;
            ensure!(
                snapshot.get_or_insert(page.revision.clone()) == &page.revision,
                "catalog changed between pages"
            );
            let count = page.rows.len();
            files.extend(page.rows.into_iter().map(|entry| (entry.id, entry.title)));
            if files.len() == page.total as usize {
                return Ok(files);
            }
            ensure!(
                count > 0 && files.len() < page.total as usize,
                "invalid document page"
            );
        }
    }
}
