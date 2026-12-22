// ============ File: access.rs - Track the documents behind a private project chat answer ============

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use anyhow::{ensure, Result};
use parking_lot::Mutex;
use serde_json::Value;

use crate::compliance::governance::excerpts;
use crate::db::models::DbConversationMessage;
use crate::flow_engine::dispatchers::conversation::FROM_SOURCES;
use crate::flow_engine::node_adapter::{ExecutionContext, RunSettle};
use crate::services::org::DEFAULT_ORG_ID;

type References = BTreeSet<(String, String)>;

#[derive(Debug)]
struct Binding {
    org: String,
    user: String,
    project: String,
    session: String,
}

/// Shared by the retrieval blocks and the stream owner. Unlike numbered
/// citations, this includes documents the model read but never mentioned.
#[derive(Clone, Debug, Default)]
pub(crate) struct Documents {
    binding: Arc<OnceLock<Binding>>,
    read: Arc<Mutex<References>>,
}

impl Documents {
    /// Only the handler that looked up a chat by its owner may bind its session.
    pub(crate) fn bind(&self, org: &str, user: &str, project: &str, session: &str) -> Result<()> {
        self.binding
            .set(Binding {
                org: org.to_owned(),
                user: user.to_owned(),
                project: project.to_owned(),
                session: session.to_owned(),
            })
            .map_err(|_| super::super::knowledge::access_denied())
    }

    pub(crate) fn same_reads(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.read, &other.read)
    }

    pub(crate) fn references(&self) -> References {
        self.read.lock().clone()
    }

    pub(crate) fn record(&self, handle: &str, doc_id: &str) {
        if handle.starts_with("addon:") {
            self.read
                .lock()
                .insert((handle.to_owned(), doc_id.to_owned()));
        }
    }

    pub(crate) fn include_citations(&self, citations: Option<&Value>) -> Result<()> {
        for entry in citations.and_then(Value::as_array).into_iter().flatten() {
            let handle = entry
                .get("handle")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if handle.starts_with("addon:")
                || entry.get("source_kind").and_then(Value::as_str) == Some("addon")
            {
                let doc = entry
                    .get("doc_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                ensure!(
                    handle.starts_with("addon:") && !doc.is_empty(),
                    "invalid document citation"
                );
                if entry.get("aggregate").and_then(Value::as_bool) == Some(true) {
                    // A catalog or digest has no openable document of its
                    // own. Its actual inputs must already be tracked by
                    // the catalog reader and checked with the whole run.
                    ensure!(
                        matches!(doc, "source-overview" | "source-catalog")
                            && self.read.lock().iter().any(|(source, _)| source == handle),
                        "unbound aggregate citation"
                    );
                } else {
                    self.record(handle, doc);
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn current(&self, settle: &RunSettle) -> bool {
        let Some(binding) = self.binding.get() else {
            return false;
        };
        loop {
            // Delegated results and dynamically selected sources contribute
            // to the same answer even if they have no numbered citation.
            let mut required = settle.document_refs();
            required.extend(self.references());
            let visible = readable(&binding.org, &binding.user, &binding.project, &required).await;
            if !required.is_subset(&visible) {
                return false;
            }
            // Retrieval can add documents while the check is in flight.
            if settle.document_refs().is_subset(&required) {
                let mut read = self.read.lock();
                if read.is_subset(&required) {
                    read.extend(required);
                    return true;
                }
            }
        }
    }

    pub(crate) fn encode(&self) -> Result<String> {
        Ok(serde_json::to_string(&*self.read.lock())?)
    }

    /// The history store is shared with other flows. A session id named by a
    /// flow block grants no access to the owner's project messages.
    pub(crate) async fn replay(
        ctx: &ExecutionContext,
        session: &str,
        rows: &mut Vec<DbConversationMessage>,
    ) {
        let bound = ctx.knowledge.as_deref().and_then(|scope| {
            let docs = scope.documents();
            let binding = docs.binding.get()?;
            (binding.session == session
                && Some(binding.user.as_str()) == ctx.user_id.as_deref()
                && binding.org == ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID)
                && binding.project == scope.source_id())
            .then_some((docs, binding))
        });
        let Some((documents, binding)) = bound else {
            rows.retain(|row| row.payload_kind.as_deref() != Some("project_chat"));
            DocumentAccess::replay(ctx, rows).await;
            return;
        };
        rows.retain(|row| row.document_access.is_none());
        let evidence: Vec<_> = rows
            .iter()
            .map(|row| {
                Evidence::from_payload(row.payload_kind.as_deref(), row.payload_ref.as_deref())
            })
            .collect();
        let visible = Evidence::visible(
            &binding.org,
            &binding.user,
            &binding.project,
            evidence.iter(),
        )
        .await;
        let mut inherited = References::new();
        let mut required = evidence.into_iter();
        rows.retain(|_| {
            let Some(references) = required.next().and_then(|e| e.0) else {
                return false;
            };
            if !references.is_subset(&visible) {
                return false;
            }
            // A follow-up can repeat the previous answer without another
            // search. Its rights must include the earlier documents too.
            inherited.extend(references);
            true
        });
        if !inherited.is_empty() {
            documents.read.lock().extend(inherited);
            ctx.settle.retain_documents(documents);
            // Historical author identities are not a grant for this run.
            ctx.mark_shared_input();
        }
    }
}

/// A stored tool result or answer produced outside the project chat. Only
/// the authenticated owner can replay it, under their current grants.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct DocumentAccess {
    org: String,
    user: String,
    shared: bool,
    documents: References,
}

impl DocumentAccess {
    pub(crate) fn for_run(
        settle: &RunSettle,
        org: Option<&str>,
        user: Option<&str>,
    ) -> Result<Option<String>> {
        let documents = settle.document_refs();
        if documents.is_empty() {
            return Ok(None);
        }
        let access = Self {
            org: org.unwrap_or(DEFAULT_ORG_ID).to_owned(),
            user: user
                .filter(|s| !s.is_empty())
                .ok_or_else(super::super::knowledge::access_denied)?
                .to_owned(),
            shared: settle
                .shared_input
                .load(std::sync::atomic::Ordering::Acquire),
            documents,
        };
        Ok(Some(serde_json::to_string(&access)?))
    }

    pub(crate) fn for_context(ctx: &ExecutionContext) -> Result<Option<String>> {
        Self::for_run(&ctx.settle, ctx.org_id.as_deref(), ctx.user_id.as_deref())
    }

    /// Whether whoever this run works for may still read every document it was
    /// made from. An answer that cannot be checked does not hold.
    pub(crate) async fn holds(ctx: &ExecutionContext) -> bool {
        let Some(user) = ctx.user_id.as_deref().filter(|user| !user.is_empty()) else {
            return false;
        };
        let org = ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID);
        let project = ctx
            .knowledge
            .as_deref()
            .and_then(|scope| scope.documents().binding.get())
            .map(|binding| binding.project.as_str());
        let required = ctx.settle.document_refs();
        let visible = crate::addon::knowledge::readable_documents(org, user, project, &required)
            .await
            .unwrap_or_default();
        required.is_subset(&visible)
    }

    /// Which of these stored answers, each given as its messages, `user` may read
    /// whole now.
    pub(crate) async fn readable(
        answers: &[&[DbConversationMessage]],
        org: Option<&str>,
        user: &str,
    ) -> Vec<bool> {
        let org = org.unwrap_or(DEFAULT_ORG_ID);
        let behind = |rows: &[DbConversationMessage]| {
            let mut documents = References::new();
            for raw in rows.iter().filter_map(|row| row.document_access.as_deref()) {
                documents.extend(Self::decode(raw, org, user)?.documents);
            }
            Some(documents)
        };
        let made_from = |rows: &&[DbConversationMessage]| {
            rows.iter()
                .filter(|row| row.payload_kind.as_deref() == Some(FROM_SOURCES))
                .map(|row| row.payload_ref.clone().unwrap_or_default())
                .collect()
        };
        let open = excerpts::readable(org, user, answers.iter().map(made_from).collect()).await;
        let required: Vec<_> = answers.iter().map(|rows| behind(*rows)).collect();
        let all = required.iter().flatten().flatten().cloned().collect();
        let visible = crate::addon::knowledge::readable_documents(org, user, None, &all)
            .await
            .unwrap_or_default();
        required
            .iter()
            .zip(open)
            .map(|(documents, open)| {
                open && documents.as_ref().is_some_and(|d| d.is_subset(&visible))
            })
            .collect()
    }

    fn decode(raw: &str, org: &str, user: &str) -> Option<Self> {
        let grant = serde_json::from_str::<Self>(raw).ok()?;
        (grant.org == org && grant.user == user && !grant.documents.is_empty()).then_some(grant)
    }

    fn transfer(self, ctx: &ExecutionContext) {
        if self.shared {
            ctx.mark_shared_input();
        }
        let documents = Documents::default();
        documents.read.lock().extend(self.documents);
        ctx.settle.retain_documents(&documents);
    }

    pub(crate) async fn for_receiver(
        db: &crate::db::DbPool,
        run_id: &str,
        ctx: &ExecutionContext,
    ) -> Option<String> {
        Self::agent_result(
            db,
            run_id,
            ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID),
            ctx.user_id.as_deref()?,
            Some(ctx),
        )
        .await
    }

    pub(crate) async fn agent_result(
        db: &crate::db::DbPool,
        run_id: &str,
        org: &str,
        user: &str,
        receiver: Option<&ExecutionContext>,
    ) -> Option<String> {
        let (result, raw) =
            crate::db::repository::protected_agent_result(db, run_id, org, user).ok()??;
        let access = Self::decode(&raw, org, user)?;
        let binding = receiver
            .and_then(|ctx| ctx.knowledge.as_deref())
            .and_then(|scope| scope.documents().binding.get());
        if binding.is_some_and(|b| b.org != org || b.user != user) {
            return None;
        }
        let visible = crate::addon::knowledge::readable_documents(
            org,
            user,
            binding.map(|b| b.project.as_str()),
            &access.documents,
        )
        .await
        .ok()?;
        if !access.documents.is_subset(&visible) {
            return None;
        }
        if let Some(ctx) = receiver {
            if ctx.user_id.as_deref() != Some(user)
                || ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID) != org
            {
                return None;
            }
            access.transfer(ctx);
        }
        Some(result)
    }

    async fn replay(ctx: &ExecutionContext, rows: &mut Vec<DbConversationMessage>) {
        if !rows.iter().any(|row| row.document_access.is_some()) {
            return;
        }
        let Some(user) = ctx.user_id.as_deref() else {
            rows.retain(|row| row.document_access.is_none());
            return;
        };
        let org = ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID);
        let mut grants: std::collections::BTreeMap<_, _> = rows
            .iter()
            .filter_map(|row| {
                let raw = row.document_access.as_deref()?;
                Some((row.id, Self::decode(raw, org, user)?))
            })
            .collect();
        let requested = grants
            .values()
            .flat_map(|g| g.documents.iter().cloned())
            .collect();
        let visible = crate::addon::knowledge::readable_documents(org, user, None, &requested)
            .await
            .unwrap_or_default();
        let mut inherited = Self {
            org: org.to_owned(),
            user: user.to_owned(),
            documents: References::new(),
            shared: false,
        };
        rows.retain(|row| {
            if row.document_access.is_none() {
                return true;
            }
            let Some(access) = grants.remove(&row.id) else {
                return false;
            };
            if !access.documents.is_subset(&visible) {
                return false;
            }
            inherited.shared |= access.shared;
            inherited.documents.extend(access.documents);
            true
        });
        if !inherited.documents.is_empty() {
            inherited.transfer(ctx);
        }
    }
}

/// A missing or malformed reference on a protected row denies that answer.
/// Plain project messages predate addon sources and have no external inputs.
pub(crate) struct Evidence(Option<References>);

impl Evidence {
    pub(crate) fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let kind: Option<String> = row.get("payload_kind")?;
        let reference: Option<String> = row.get("payload_ref")?;
        Ok(Self::from_payload(kind.as_deref(), reference.as_deref()))
    }

    fn from_payload(kind: Option<&str>, reference: Option<&str>) -> Self {
        Self(match (kind, reference) {
            (Some("project_chat"), Some(raw)) => serde_json::from_str(raw).ok(),
            (None, None) | (Some(FROM_SOURCES), Some(_)) => Some(References::new()),
            _ => None,
        })
    }

    pub(crate) async fn visible<'a>(
        org: &str,
        user: &str,
        project: &str,
        messages: impl Iterator<Item = &'a Evidence>,
    ) -> References {
        let required = messages
            .filter_map(|m| m.0.as_ref())
            .flatten()
            .cloned()
            .collect();
        readable(org, user, project, &required).await
    }

    pub(crate) fn allows(&self, visible: &References) -> bool {
        self.0
            .as_ref()
            .is_some_and(|required| required.is_subset(visible))
    }

    /// Select wake-ups only. A matching source name never grants access.
    pub(crate) fn sources(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .flatten()
            .filter_map(|(handle, _)| handle.strip_prefix("addon:")?.split_once('/'))
    }
}

async fn readable(org: &str, user: &str, project: &str, required: &References) -> References {
    if required.is_empty() {
        return References::new();
    }
    crate::addon::knowledge::readable_documents(org, user, Some(project), required)
        .await
        .unwrap_or_default()
}
