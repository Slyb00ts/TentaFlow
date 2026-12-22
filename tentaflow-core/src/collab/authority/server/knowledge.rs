// ============ File: knowledge.rs - Bind a live knowledge query to its storage authority and reader ============

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::{ensure, Result};
use iroh::endpoint::{RecvStream, SendStream};
use tentaflow_sdk_spec::protocol::knowledge::KnowledgeViewInput;
use tokio::sync::mpsc;

use super::{authorize_actor, repository, send_bytes, CollabStoreDecl, Denied, Grant, RECHECK};
use crate::addon::knowledge::{
    panel::{KnowledgeReply, KnowledgeRequest},
    view,
};

struct Access {
    grant: Arc<Grant>,
    decl: Arc<CollabStoreDecl>,
    epoch: u64,
    row_rules: bool,
    projects: BTreeSet<String>,
    linked: Option<String>,
    federate: bool,
}

/// A remote query may narrow local project membership, never extend it.
/// Distinct streams are different readers even when they assert the same user.
#[derive(Clone)]
pub(crate) struct KnowledgePeer(Arc<Access>);

impl std::fmt::Debug for KnowledgePeer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.grant.fmt(f)
    }
}

impl PartialEq for KnowledgePeer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for KnowledgePeer {}

impl KnowledgePeer {
    fn open(
        grant: Arc<Grant>,
        federate: bool,
        projects: Vec<String>,
        linked: Option<String>,
    ) -> Result<Self> {
        ensure!(
            linked.as_ref().is_none_or(|id| projects.contains(id)),
            "missing linked project"
        );
        ensure!(
            projects
                .iter()
                .all(|id| !id.is_empty() && id.len() <= 256 && !id.contains('\0')),
            "invalid knowledge project"
        );
        let (decl, epoch) = grant.authorize(false)?;
        let row_rules = repository::has_sync_row_rules(
            &grant.db,
            &grant.key.org_id,
            &grant.key.addon_id,
            &decl.parent_table,
        )?;
        let peer = Self(Arc::new(Access {
            grant,
            decl,
            epoch,
            row_rules,
            projects: projects.into_iter().collect(),
            linked,
            federate,
        }));
        peer.authorize()?;
        Ok(peer)
    }

    pub(crate) fn identity(&self) -> (&str, &str, &str) {
        let grant = &self.0.grant;
        (&grant.key.org_id, &grant.key.addon_id, &grant.user)
    }

    pub(crate) fn current(&self) -> bool {
        (self.0.grant.current)()
    }

    pub(crate) fn authorize(&self) -> Result<()> {
        let grant = &self.0.grant;
        let (org, addon, user) = self.identity();
        let rights: &[&str] = if self.0.federate {
            &[
                "ui",
                "knowledge.read",
                "sql.read",
                "knowledge.federate",
                "projects.read",
            ]
        } else {
            &["ui", "knowledge.read", "sql.read"]
        };
        authorize_actor(&grant.db, &grant.peer, org, addon, user, rights)?;
        ensure!(
            grant.authorize(false)?.1 == self.0.epoch,
            "knowledge policy changed"
        );
        Ok(())
    }

    pub(crate) fn link(&self) -> Option<(&str, &str)> {
        self.0
            .linked
            .as_deref()
            .map(|id| (id, self.0.grant.peer.as_str()))
    }

    pub(crate) fn project(&self, id: &str) -> bool {
        self.0.projects.contains(id)
    }

    pub(crate) fn allows(&self, doc: &str) -> Result<bool> {
        if !self.0.row_rules {
            return Ok(true);
        }
        match self.0.grant.check_document(&self.0.decl, doc, false) {
            Ok(()) => Ok(true),
            Err(error) if error.is::<Denied>() => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn watch(&self) -> Result<()> {
        loop {
            tokio::time::sleep(RECHECK).await;
            let peer = self.clone();
            tokio::task::spawn_blocking(move || peer.authorize()).await??;
        }
    }
}

pub(super) fn source(
    grant: Arc<Grant>,
    input: crate::addon::knowledge::source::SourceRequest,
    projects: Vec<String>,
) -> Result<crate::addon::knowledge::source::SourceReply> {
    let peer = KnowledgePeer::open(
        grant,
        input.project.is_some(),
        projects,
        input.project.clone(),
    )?;
    let reply = input.on_authority(peer.clone())?;
    peer.authorize()?;
    Ok(reply)
}

pub(super) fn request(
    grant: Arc<Grant>,
    input: KnowledgeRequest,
    projects: Vec<String>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<KnowledgeReply> {
    let peer = KnowledgePeer::open(grant.clone(), false, projects, None)?;
    if matches!(input, KnowledgeRequest::SetGraph(_)) {
        let (org, addon, user) = peer.identity();
        authorize_actor(
            &grant.db,
            &grant.peer,
            org,
            addon,
            user,
            &["knowledge.write"],
        )?;
        grant.authorize(true)?;
    }
    let reply = input.on_authority(peer.clone(), cancel)?;
    peer.authorize()?;
    Ok(reply)
}

pub(super) async fn serve(
    grant: Arc<Grant>,
    input: KnowledgeViewInput,
    projects: Vec<String>,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<()> {
    let federate = input.federate;
    let peer =
        tokio::task::spawn_blocking(move || KnowledgePeer::open(grant, federate, projects, None))
            .await??;
    let (tx, mut pages) = mpsc::channel::<Vec<u8>>(4);
    let forward = async {
        while let Some(bytes) = pages.recv().await {
            ensure!(peer.current(), "knowledge connection closed");
            send_bytes(&mut send, &bytes).await?;
        }
        Ok(())
    };
    tokio::select! {
        biased;
        _ = recv.read_to_end(0) => Ok(()),
        result = peer.watch() => result,
        result = view::serve(peer.clone(), input, tx) => result,
        result = forward => result,
    }
}
