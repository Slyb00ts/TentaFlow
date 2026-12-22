// ============ File: project.rs - Project Studio pages over authorized addon documents ============

use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Weak};

use anyhow::{ensure, Result};
use parking_lot::{Mutex, RwLock};
use tentaflow_protocol::project_studio::ProjectNoteInfo;
use tokio::sync::watch;

use super::{background, reader, storage_sql, SLOTS, STORAGE};
use crate::addon::host_functions::sql::{storage_authority, StorageAuthority};
use crate::addon::AddonManager;
use crate::collab::authority::{LinkedNote, Remote};
use crate::project_studio::knowledge::{access_denied, require_member};

// A Studio tab may be the only reader. A guest panel and its index worker
// need not be open when the addon queues an edit or a replicated grant.
static WATCHERS: Mutex<Vec<Weak<Observer>>> = Mutex::new(Vec::new());

pub(crate) struct Observer {
    org: String,
    addons: RwLock<Option<HashSet<String>>>,
    changed: watch::Sender<()>,
}

impl Observer {
    /// Listen to all sources just until the first access snapshot resolves.
    /// A busy, unrelated replicated addon must never delay this page.
    pub(crate) fn restrict(&self, access: &Access) {
        self.restrict_to(
            access
                .0
                .iter()
                .map(|(viewer, _)| viewer.addon.clone())
                .collect(),
        );
    }

    pub(crate) fn restrict_to(&self, addons: HashSet<String>) {
        *self.addons.write() = Some(addons);
    }
}

pub(crate) fn subscribe(org: &str) -> (Arc<Observer>, watch::Receiver<()>) {
    let (changed, receiver) = watch::channel(());
    let observer = Arc::new(Observer {
        org: org.to_owned(),
        addons: RwLock::new(None),
        changed,
    });
    let mut listeners = WATCHERS.lock();
    listeners.retain(|observer| observer.strong_count() > 0);
    listeners.push(Arc::downgrade(&observer));
    (observer, receiver)
}

pub(super) fn changed(target: Option<(&str, &str)>) {
    WATCHERS.lock().retain(|listener| {
        let Some(observer) = listener.upgrade() else {
            return false;
        };
        if target.is_none_or(|(org, addon)| {
            org == observer.org
                && observer
                    .addons
                    .read()
                    .as_ref()
                    .is_none_or(|ids| ids.contains(addon))
        }) {
            let _ = observer.changed.send(());
        }
        true
    });
}

#[derive(PartialEq, Eq)]
pub(crate) struct Access(Vec<(reader::Viewer, reader::Grants)>);

impl Access {
    fn resolve(manager: &AddonManager, org: &str, user: &str, project: &str) -> Result<Self> {
        require_member(org, project, user)?;
        let mut sources = reader::Viewer::available(manager, org, user, false)?;
        sources.retain(|(_, grants)| grants.projects.contains_key(project));
        Ok(Self(sources))
    }

    /// A chat only depends on the sources used by its displayed answers.
    /// A remote authority can withdraw a grant without a local write.
    pub(crate) async fn chat_sources(
        org: &str,
        user: &str,
        project: &str,
        sources: &BTreeSet<(String, String)>,
    ) -> Result<(Self, bool)> {
        let (org, user, project) = (org.to_owned(), user.to_owned(), project.to_owned());
        let sources = sources.clone();
        tokio::task::spawn_blocking(move || {
            let manager = background::manager().ok_or_else(access_denied)?;
            let mut grants = Vec::new();
            for (addon, source) in sources {
                let viewer = reader::Viewer {
                    peer: None,
                    org: org.clone(),
                    user: user.clone(),
                    addon,
                    source,
                };
                let Ok(access) = viewer.permissions(&manager, true) else {
                    continue;
                };
                if !access.projects.contains_key(&project) {
                    continue;
                }
                grants.push((viewer, access));
            }
            let access = Self(grants);
            let remote = access.has_remote_storage(&manager)?;
            Ok((access, remote))
        })
        .await?
    }

    fn has_remote_storage(&self, manager: &AddonManager) -> Result<bool> {
        for (viewer, _) in &self.0 {
            if !matches!(source_location(manager, viewer)?, StorageAuthority::Local) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A remote write need not produce a local notification. Local sources
    /// only need their expiring grants checked while the tab is idle.
    pub(crate) async fn needs_refresh(&self, org: &str, user: &str, project: &str) -> Result<bool> {
        let (org, user, project) = (org.to_owned(), user.to_owned(), project.to_owned());
        let (next, remote) = tokio::task::spawn_blocking(move || {
            let manager = background::manager().ok_or_else(access_denied)?;
            let next = Self::resolve(&manager, &org, &user, &project)?;
            let remote = next.has_remote_storage(&manager)?;
            Ok::<_, anyhow::Error>((next, remote))
        })
        .await??;
        Ok(remote || &next != self)
    }
}

pub(super) fn source_location(
    manager: &AddonManager,
    viewer: &reader::Viewer,
) -> Result<StorageAuthority> {
    let router = manager.router.read().clone();
    let manifest = manager.load_addon_manifest(&viewer.addon)?;
    let table = manifest
        .collab_store
        .as_ref()
        .map_or("", |decl| decl.parent_table.as_str());
    Ok(storage_authority(
        &manager.db,
        router.as_ref(),
        &viewer.org,
        &viewer.addon,
        table,
        "",
    ))
}

fn read_local(
    manager: &AddonManager,
    viewer: &reader::Viewer,
    grants: &reader::Grants,
    project: &str,
    after: &str,
) -> Result<Vec<LinkedNote>> {
    use tentaflow_sdk_spec::protocol::knowledge::KnowledgeFilter;
    viewer.prepare(manager)?;
    let _guard = STORAGE.try_read().ok_or_else(access_denied)?;
    ensure!(!storage_sql::addon_storage_frozen(), "storage moving");
    let filter = KnowledgeFilter {
        projects: vec![project.to_owned()],
        ..Default::default()
    };
    let set = reader::ReadSet::open(manager, viewer, grants, &filter, false, None, &[])?;
    Ok(set
        .documents
        .into_iter()
        .filter(|(id, _)| id.as_str() > after)
        .map(|(id, doc)| LinkedNote {
            id,
            author: set.authors.get(&doc.owner).cloned().unwrap_or_default(),
            title: doc.title,
            updated_ms: doc.metadata.updated_ms,
        })
        .collect())
}

/// Only the node holding the documents can consult the current index and
/// withdrawal ledger. A gateway's Studio membership cannot grant access
/// to the document itself, even when that gateway issued the project link.
pub(crate) fn authority_notes(
    org: &str,
    addon: &str,
    user: &str,
    source: &str,
    project: &str,
    peer: &str,
    after: &str,
) -> Result<Vec<LinkedNote>> {
    let manager = background::manager().ok_or_else(access_denied)?;
    let viewer = reader::Viewer {
        peer: None,
        org: org.into(),
        addon: addon.into(),
        user: user.into(),
        source: source.into(),
    };
    ensure!(
        matches!(source_location(&manager, &viewer)?, StorageAuthority::Local),
        "project source moved"
    );
    let grants = viewer.permissions(&manager, false)?;
    let mut lookup = grants.clone();
    lookup.include_link(project, peer);
    let rows = read_local(&manager, &viewer, &lookup, project, after)?;
    if viewer.permissions(&manager, false)? != grants {
        return Err(access_denied());
    }
    Ok(rows)
}

pub(crate) async fn project_notes(
    org: &str,
    user: &str,
    project: &str,
) -> Result<(Vec<ProjectNoteInfo>, Access)> {
    let (org, user, project) = (org.to_owned(), user.to_owned(), project.to_owned());
    let permit = SLOTS.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let _slot = permit;
        let manager = background::manager().ok_or_else(access_denied)?;
        let access = Access::resolve(&manager, &org, &user, &project)?;
        let mut notes = Vec::new();
        for (viewer, grants) in &access.0 {
            let (rows, origin) = match source_location(&manager, viewer)? {
                StorageAuthority::Local => {
                    (read_local(&manager, viewer, grants, &project, "")?, None)
                }
                StorageAuthority::Remote(node, mesh) => {
                    let remote = Remote::new(manager.db.clone(), node, mesh)?;
                    let rows = tokio::runtime::Handle::current().block_on(remote.project_notes(
                        &org,
                        &viewer.addon,
                        &user,
                        &viewer.source,
                        &project,
                    ))?;
                    (rows, Some(remote.peer))
                }
                StorageAuthority::Unknown => return Err(access_denied()),
            };
            let current = match source_location(&manager, viewer)? {
                StorageAuthority::Local => None,
                StorageAuthority::Remote(node, _) => Some(node),
                StorageAuthority::Unknown => return Err(access_denied()),
            };
            if current != origin || viewer.permissions(&manager, false)? != *grants {
                return Err(access_denied());
            }
            notes.extend(rows.into_iter().map(|row| ProjectNoteInfo {
                addon_id: viewer.addon.clone(),
                doc_id: row.id,
                author: row.author,
                title: row.title,
                updated_ms: row.updated_ms,
            }));
        }
        require_member(&org, &project, &user)?;
        notes.sort_unstable_by(|a, b| {
            b.updated_ms
                .cmp(&a.updated_ms)
                .then_with(|| a.addon_id.cmp(&b.addon_id))
                .then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        Ok((notes, access))
    })
    .await?
}
