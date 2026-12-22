// ============ File: source.rs - Resolve project references and catalog pages at the document store ============

use anyhow::{ensure, Result};
use minicbor::{Decode, Encode};
use rand::seq::SliceRandom;
use std::collections::BTreeSet;

use super::{
    background, query,
    reader::{Grants, ReadSet, Viewer},
    storage_sql, STORAGE,
};
use crate::addon::{host_functions::sql::run_async, AddonManager};
use crate::collab::authority::{KnowledgePeer, Remote};
use crate::project_studio::knowledge::access_denied;
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeFilter, KnowledgeResult, KnowledgeViewInput, KnowledgeViewKind,
};

const CHECK_PAGE: usize = 512;
pub(super) const PREVIEW: i64 = 1600;
pub(super) const FILE_PAGE: u32 = 2048;

#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct SourceRequest {
    #[n(0)]
    source: String,
    #[n(1)]
    pub project: Option<String>,
    #[n(2)]
    selection: Vec<String>,
    #[n(3)]
    action: Action,
}

#[derive(Encode, Decode)]
pub(super) enum Action {
    #[n(0)]
    Check,
    #[n(1)]
    Search {
        #[n(0)]
        text: String,
        #[n(1)]
        vector: Vec<f32>,
        #[n(2)]
        model: Option<String>,
        #[n(3)]
        limit: u32,
    },
    #[n(2)]
    List(#[n(0)] Listing),
}

#[derive(Encode, Decode)]
pub(crate) enum Listing {
    #[n(0)]
    Sources,
    #[n(1)]
    Summaries {
        #[n(0)]
        offset: u32,
        #[n(1)]
        limit: u32,
        #[n(2)]
        random: bool,
    },
    #[n(2)]
    Files(#[n(0)] u32),
}

#[derive(Encode, Decode)]
pub(crate) enum SourceReply {
    #[n(0)]
    Visible(#[n(0)] Vec<String>),
    #[n(1)]
    Hits(#[n(0)] Vec<Hit>),
    #[n(2)]
    Page(#[n(0)] Page),
}

#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct Hit {
    #[n(0)]
    pub source_id: String,
    #[n(1)]
    pub shared: bool,
    #[n(2)]
    pub result: KnowledgeResult,
    #[n(3)]
    pub chunk: u32,
    #[n(4)]
    pub score: f32,
}

impl From<query::RankedDocument> for Hit {
    fn from(row: query::RankedDocument) -> Self {
        Self {
            source_id: row.source_id,
            shared: row.shared,
            result: row.result,
            chunk: row.chunk,
            score: row.score,
        }
    }
}

#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct Page {
    #[n(0)]
    pub rows: Vec<Entry>,
    #[n(1)]
    pub total: u32,
    #[n(2)]
    pub revision: String,
}

#[derive(Encode, Decode)]
#[cbor(map)]
pub(crate) struct Entry {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub title: String,
    #[n(2)]
    pub shared: bool,
    #[n(3)]
    pub updated_ms: i64,
    #[n(4)]
    pub tags: Vec<String>,
    #[n(5)]
    pub excerpt: Option<(String, i64)>,
}

impl Viewer {
    // All callers are server tasks. A project can be linked on the session
    // node even when only the authority knows the document's current ACL.
    pub(super) fn read_source(
        &self,
        manager: &AddonManager,
        remote: &Remote,
        project: Option<&str>,
        selection: &[String],
        action: Action,
    ) -> Result<SourceReply> {
        let grants = self.permissions(manager, project.is_some())?;
        grants.require_membership(project)?;
        let request = SourceRequest {
            source: self.source.clone(),
            project: project.map(str::to_owned),
            selection: selection.to_vec(),
            action,
        };
        let reply = run_async(remote.read_source(
            &self.org,
            &self.addon,
            &self.user,
            request,
            grants.projects.keys().cloned().collect(),
        ))?;
        ensure!(
            self.remote(manager)?
                .is_some_and(|route| route.peer == remote.peer)
                && self.permissions(manager, project.is_some())? == grants,
            "document source changed"
        );
        Ok(reply)
    }

    pub(super) fn readable_ids(
        &self,
        manager: &AddonManager,
        grants: &Grants,
        ids: &BTreeSet<String>,
        project: Option<&str>,
    ) -> Result<BTreeSet<String>> {
        if ids.is_empty() {
            return Ok(BTreeSet::new());
        }
        let Some(remote) = self.remote(manager)? else {
            return Ok(self
                .visible(manager, grants, ids, project)?
                .into_keys()
                .collect());
        };
        let mut visible = BTreeSet::new();
        let selection = ids.iter().cloned().collect::<Vec<_>>();
        for page in selection.chunks(CHECK_PAGE) {
            let SourceReply::Visible(current) =
                self.read_source(manager, &remote, project, page, Action::Check)?
            else {
                return Err(access_denied());
            };
            for id in current {
                ensure!(
                    page.binary_search(&id).is_ok() && visible.insert(id),
                    "unexpected document"
                );
            }
        }
        Ok(visible)
    }
}

impl SourceRequest {
    pub(crate) fn on_authority(self, peer: KnowledgePeer) -> Result<SourceReply> {
        ensure!(
            self.selection.len() <= 4096
                && self
                    .selection
                    .iter()
                    .all(|id| !id.is_empty() && id.len() <= 256 && !id.contains('\0')),
            "invalid source selection"
        );
        let manager = background::manager().ok_or_else(access_denied)?;
        let viewer = Viewer::on_authority(peer, self.source);
        let grants = viewer.permissions(&manager, self.project.is_some())?;
        match self.action {
            Action::Check => {
                ensure!(self.selection.len() <= CHECK_PAGE, "too many references");
                let ids = self.selection.into_iter().collect();
                let visible = viewer.visible(&manager, &grants, &ids, self.project.as_deref())?;
                Ok(SourceReply::Visible(visible.into_keys().collect()))
            }
            Action::List(listing) => Ok(SourceReply::Page(listing.read(
                &manager,
                &viewer,
                &grants,
                self.project.as_deref(),
                &self.selection,
            )?)),
            Action::Search {
                text,
                mut vector,
                model,
                limit,
            } => {
                ensure!(
                    (1..=1000).contains(&limit)
                        && text.len() <= 96 * 1024
                        && !text.contains('\0')
                        && vector.len() <= 65536
                        && vector.iter().all(|v| v.is_finite()),
                    "invalid document query"
                );
                let grants = viewer.grants(&manager, false)?;
                viewer.prepare(&manager)?;
                let input = KnowledgeViewInput {
                    source: viewer.source.clone(),
                    query: text,
                    kind: KnowledgeViewKind::Search,
                    center: None,
                    depth: 0,
                    limit,
                    federate: false,
                    filter: KnowledgeFilter {
                        projects: self.project.into_iter().collect(),
                        ..Default::default()
                    },
                };
                if grants.embeddings.is_none() || grants.embeddings != model {
                    vector.clear();
                    ensure!(
                        !input.query.trim().is_empty(),
                        "document embedding model mismatch"
                    );
                }
                let (hits, _, sources) = run_async(query::retrieve(
                    &manager,
                    &viewer,
                    &grants,
                    &input,
                    vector,
                    &self.selection,
                    &Default::default(),
                ))?;
                ensure!(
                    run_async(sources.current(&manager, &viewer, &grants, false))?,
                    "knowledge source changed"
                );
                Ok(SourceReply::Hits(hits.into_iter().map(Hit::from).collect()))
            }
        }
    }
}

impl Listing {
    pub(super) fn read(
        &self,
        manager: &AddonManager,
        viewer: &Viewer,
        grants: &Grants,
        project: Option<&str>,
        selection: &[String],
    ) -> Result<Page> {
        let (offset, limit) = match *self {
            Self::Sources => (0, 128),
            Self::Summaries { offset, limit, .. } => {
                ensure!(
                    limit <= crate::project_studio::summary::MAX_DIGEST_FILES,
                    "too many document previews"
                );
                (offset, limit)
            }
            Self::Files(offset) => (offset, FILE_PAGE),
        };
        viewer.prepare(manager)?;
        let _guard = STORAGE.try_read().ok_or_else(access_denied)?;
        ensure!(!storage_sql::addon_storage_frozen(), "storage moving");
        let filter = KnowledgeFilter {
            projects: project.into_iter().map(str::to_string).collect(),
            ..Default::default()
        };
        let set = ReadSet::open(manager, viewer, grants, &filter, false, None, selection)?;
        let mut candidates: Vec<_> = set.documents.iter().collect();
        match self {
            Self::Summaries { random: true, .. } => candidates.shuffle(&mut rand::rng()),
            Self::Files(_) => {}
            _ => candidates.sort_by_key(|(_, doc)| std::cmp::Reverse(doc.metadata.updated_ms)),
        }
        let total = candidates.len().try_into()?;
        let mut rows = Vec::new();
        for (id, doc) in candidates
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
        {
            let excerpt = if matches!(self, Self::Summaries { .. }) {
                Some(
                    set.stores[doc.store]
                        .conn
                        .prepare_cached(
                            "SELECT substr(t.body,1,?2),length(t.body)
                     FROM kn_text_documents d JOIN kn_text t ON d.id=t.rowid WHERE d.doc_id=?1",
                        )?
                        .query_row(rusqlite::params![id, PREVIEW], |row| {
                            Ok((row.get(0)?, row.get(1)?))
                        })?,
                )
            } else {
                None
            };
            rows.push(Entry {
                id: id.clone(),
                title: doc.title.clone(),
                updated_ms: doc.metadata.updated_ms,
                shared: doc.shared,
                excerpt,
                tags: if matches!(self, Self::Sources) {
                    doc.metadata.tags.clone()
                } else {
                    Vec::new()
                },
            });
        }
        Ok(Page {
            rows,
            total,
            revision: set.revision,
        })
    }
}
