// ============ File: access.rs - Track the documents behind a private project chat answer ============

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use anyhow::{ensure, Result};
use parking_lot::Mutex;
use serde_json::Value;

use crate::compliance::governance::excerpts::{self, Sources};
use crate::db::models::{DbAgentRun, DbConversationMessage};
use crate::db::repository::protected_agent_result;
use crate::db::DbPool;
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

/// Why the stored task or result of a run is not given out. It stays stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Withheld {
    /// A source is closed to its person now, is gone, or cannot be checked.
    NoAccess,
    OtherPerson,
    /// It was stored before its sources were, so nobody knows what to check.
    Unrecorded,
}

impl Withheld {
    /// What a model reads in place of the result, so that it can tell the person.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NoAccess => excerpts::CLOSED,
            Self::OtherPerson => "Only the person this result was made for may read it.",
            Self::Unrecorded => {
                "It is not recorded which sources this result was made from, so nobody can check \
                 who may read it. It is kept, but it cannot be shown."
            }
        }
    }
}

/// How the first message of a continuation begins. The result of the delegated task follows.
pub(crate) const CONTINUATION: &str = "A delegated task you spawned finished with this result:";

/// Whether the task of `run` comes from another run: it was delegated, or it hands over the
/// result of a delegated one.
fn is_handed(run: &DbAgentRun) -> bool {
    run.parent_run_id.is_some() || run.prompt.starts_with(CONTINUATION)
}

/// A stored tool result or answer produced outside the project chat. Only
/// the authenticated owner can replay it, under their current grants.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct DocumentAccess {
    org: String,
    user: String,
    shared: bool,
    documents: References,
    /// All that a run was given to read, stored with its task and its result in one write each.
    /// A message keeps its own beside it (`FROM_SOURCES`). The texts of a run without this one,
    /// or with a grant that names nobody (migration 250), are from before it was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sources: Option<Sources>,
}

impl DocumentAccess {
    /// What goes with the result of a run, and with the task it was handed. `None` when no
    /// source was read for it, so that the row alone says who may read it.
    pub(crate) fn for_run(
        settle: &RunSettle,
        org: Option<&str>,
        user: Option<&str>,
    ) -> Result<Option<String>> {
        let sources = settle.lineage.lock().excerpts.sources();
        Self::encode(settle, org, user, Some(sources))
    }

    /// The same for the run that a turn of a conversation opened for itself.
    pub(crate) fn for_turn(ctx: &ExecutionContext) -> Result<Option<String>> {
        let mut sources = Sources::bound(ctx);
        sources.join(&ctx.excerpts().sources());
        let (org, user) = (ctx.org_id.as_deref(), ctx.user_id.as_deref());
        Self::encode(&ctx.settle, org, user, Some(sources))
    }

    /// What goes with a message.
    pub(crate) fn for_context(ctx: &ExecutionContext) -> Result<Option<String>> {
        let (org, user) = (ctx.org_id.as_deref(), ctx.user_id.as_deref());
        Self::encode(&ctx.settle, org, user, None)
    }

    fn encode(
        settle: &RunSettle,
        org: Option<&str>,
        user: Option<&str>,
        sources: Option<Sources>,
    ) -> Result<Option<String>> {
        let documents = settle.document_refs();
        if documents.is_empty() && sources.as_ref().is_none_or(Sources::is_empty) {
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
            sources,
        };
        Ok(Some(serde_json::to_string(&access)?))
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

    /// The result of a finished run for the run of `ctx`, which from then on depends on the
    /// same sources.
    pub(crate) async fn for_receiver(
        db: &DbPool,
        run_id: &str,
        ctx: &ExecutionContext,
    ) -> Option<Result<String, Withheld>> {
        let org = ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID);
        let user = ctx.user_id.as_deref().unwrap_or_default();
        Self::agent_result(db, run_id, org, user, Some(ctx)).await
    }

    /// The result of a finished run that was made from sources, checked against what `user` may
    /// read now. `None` when there is no such result: the row itself says what there is.
    pub(crate) async fn agent_result(
        db: &DbPool,
        run_id: &str,
        org: &str,
        user: &str,
        receiver: Option<&ExecutionContext>,
    ) -> Option<Result<String, Withheld>> {
        match protected_agent_result(db, run_id, org, user) {
            Ok(Some((result, grant))) => Some(
                Self::open(&grant, org, user, receiver)
                    .await
                    .map(|()| result),
            ),
            Ok(None) => Self::holds_back(db, run_id).then_some(Err(Withheld::OtherPerson)),
            Err(_) => Some(Err(Withheld::NoAccess)),
        }
    }

    /// Whether the row of `run_id` keeps a result that it does not show. One that cannot be read
    /// is taken for such a row.
    pub(crate) fn holds_back(db: &DbPool, run_id: &str) -> bool {
        let held = || -> Result<bool> {
            Ok(db.read()?.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_runs WHERE id = ?1 AND status = 'completed'
                   AND document_access IS NOT NULL AND result IS NOT NULL)",
                [run_id],
                |row| row.get(0),
            )?)
        };
        held().unwrap_or(true)
    }

    /// Stores the task that a run hands to another one, together with what may be read by
    /// whoever is shown it. One write, so that nobody meets the task without the grant.
    pub(crate) fn store_task(db: &DbPool, run_id: &str, task: &str, grant: &str) -> Result<()> {
        let stored = db.write()?.execute(
            "UPDATE agent_runs SET prompt = ?2, document_access = ?3 WHERE id = ?1",
            [run_id, task, grant],
        )?;
        ensure!(stored == 1, "the run of the task does not exist");
        Ok(())
    }

    /// Which of `runs` were handed a task that `user` may not read now, and why. The model that
    /// wrote such a task had read the sources of the run it worked for. What a person asked for
    /// is theirs and is never among them.
    pub(crate) async fn closed_tasks(
        db: &DbPool,
        runs: &[DbAgentRun],
        org: &str,
        user: &str,
    ) -> BTreeMap<String, Withheld> {
        let handed: Vec<_> = runs.iter().filter(|run| is_handed(run)).collect();
        if handed.is_empty() {
            return BTreeMap::new();
        }
        let grants = || -> Result<BTreeMap<String, String>> {
            let ids: Vec<_> = handed.iter().map(|run| &run.id).collect();
            let conn = db.read()?;
            let mut stored = conn.prepare(
                "SELECT id, document_access FROM agent_runs WHERE document_access IS NOT NULL
                   AND id IN (SELECT value FROM json_each(?1))",
            )?;
            let rows = stored.query_map([serde_json::to_string(&ids)?], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let Ok(grants) = grants() else {
            let closed = |run: &&DbAgentRun| (run.id.clone(), Withheld::NoAccess);
            return handed.iter().map(closed).collect();
        };
        let mut closed = BTreeMap::new();
        let (mut ids, mut asked) = (Vec::new(), Vec::new());
        for run in handed {
            let Some(grant) = grants.get(&run.id) else {
                continue;
            };
            let own = run.user_id.as_deref() == Some(user)
                && run.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID) == org;
            let sources = if own {
                Self::sources_for(grant, org, user, None)
            } else {
                Err(Withheld::OtherPerson)
            };
            match sources {
                Ok((_, sources)) => {
                    ids.push(run.id.clone());
                    asked.push(sources);
                }
                Err(reason) => {
                    closed.insert(run.id.clone(), reason);
                }
            }
        }
        if !ids.is_empty() {
            let open = excerpts::each_readable(org, user, asked).await;
            let refused = ids.into_iter().zip(open).filter(|(_, open)| !open);
            closed.extend(refused.map(|(id, _)| (id, Withheld::NoAccess)));
        }
        closed
    }

    /// The grant itself with all the sources it names, when it was given to `user`. `project` is
    /// where its documents are opened, unless they say so themselves.
    fn sources_for(
        grant: &str,
        org: &str,
        user: &str,
        project: Option<&str>,
    ) -> Result<(Self, Sources), Withheld> {
        let access: Self = serde_json::from_str(grant).map_err(|_| Withheld::Unrecorded)?;
        let sources = access.sources.clone().ok_or(Withheld::Unrecorded)?;
        if access.org != org || access.user != user {
            return Err(Withheld::OtherPerson);
        }
        let sources = sources.with_documents(project, &access.documents);
        Ok((access, sources))
    }

    async fn open(
        grant: &str,
        org: &str,
        user: &str,
        receiver: Option<&ExecutionContext>,
    ) -> Result<(), Withheld> {
        let binding = receiver
            .and_then(|ctx| ctx.knowledge.as_deref())
            .and_then(|scope| scope.documents().binding.get());
        if binding.is_some_and(|b| b.org != org || b.user != user) {
            return Err(Withheld::NoAccess);
        }
        let project = binding.map(|b| b.project.as_str());
        let (access, sources) = Self::sources_for(grant, org, user, project)?;
        if !sources.readable_by(org, user).await {
            return Err(Withheld::NoAccess);
        }
        if let Some(ctx) = receiver {
            if ctx.user_id.as_deref() != Some(user)
                || ctx.org_id.as_deref().unwrap_or(DEFAULT_ORG_ID) != org
                || !ctx.excerpts().rely_on(ctx, &sources)
            {
                return Err(Withheld::NoAccess);
            }
            access.transfer(ctx);
        }
        Ok(())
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
        let mut grants: BTreeMap<_, _> = rows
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
            sources: None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::governance::excerpts::tests::{project, restore, withdraw};
    use crate::flow_engine::node_adapter::test_support::stub_ctx;

    const ORG: &str = "org-results";
    const ANSWER: &str = "Umowa wygasa w maju.";

    /// A run of `user` that knows nothing yet, as after a restart of the node.
    fn run_of(user: &str) -> ExecutionContext {
        let mut ctx = stub_ctx();
        ctx.org_id = Some(ORG.into());
        ctx.user_id = Some(user.into());
        ctx
    }

    #[tokio::test]
    async fn a_result_made_from_a_project_goes_only_to_its_person_while_the_project_is_open() {
        let root = tempfile::tempdir().unwrap();
        let user = format!("reader-{}", uuid::Uuid::new_v4());
        let id = project(root.path(), ORG, &user);
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));

        let child = run_of(&user);
        let grant = || DocumentAccess::for_run(&child.settle, Some(ORG), Some(&user)).unwrap();
        assert!(grant().is_none(), "a result made from no source is free");
        let handles = BTreeSet::from([format!("project:{id}")]);
        child
            .excerpts()
            .quote_parts(&child, &handles, ANSWER, vec![0..5]);
        let grant = grant().unwrap();
        assert!(grant.contains(&id));
        assert!(!grant.contains("Umow"), "no text and no name of a source");
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO agent_runs
                   (id, agent_id, user_id, org_id, status, prompt, result, document_access)
                 VALUES ('child', 'helper', ?1, ?2, 'completed', '', ?3, ?4)",
                rusqlite::params![user, ORG, ANSWER, grant],
            )
            .unwrap();

        let given = Some(Ok(ANSWER.to_owned()));
        let no_access = Some(Err(Withheld::NoAccess));
        let shown = |org: &'static str, user: &str| {
            let (db, user) = (db.clone(), user.to_owned());
            async move { DocumentAccess::agent_result(&db, "child", org, &user, None).await }
        };
        assert_eq!(shown(ORG, &user).await, given);
        let not_theirs = Some(Err(Withheld::OtherPerson));
        assert_eq!(shown(ORG, "somebody else").await, not_theirs);
        assert_eq!(shown("another-org", &user).await, not_theirs);

        withdraw(&id, &user);
        assert_eq!(shown(ORG, &user).await, no_access);
        let refused = run_of(&user);
        let taken = DocumentAccess::for_receiver(&db, "child", &refused).await;
        assert_eq!(taken, no_access);
        assert!(refused.excerpts().sources().is_empty());

        restore(&id, &user);
        assert_eq!(shown(ORG, &user).await, given);
        let receiver = run_of(&user);
        let taken = DocumentAccess::for_receiver(&db, "child", &receiver).await;
        assert_eq!(taken, given);
        assert!(receiver.excerpts().open());
        withdraw(&id, &user);
        assert!(
            !receiver.excerpts().open(),
            "whoever took the result depends on the same project"
        );

        restore(&id, &user);
        {
            let projects = crate::project_studio::db::pool().unwrap();
            let projects = projects.write().unwrap();
            for table in ["project_members", "projects"] {
                let delete = format!("DELETE FROM {table} WHERE project_id=?1");
                projects.execute(&delete, [&id]).unwrap();
            }
        }
        assert_eq!(shown(ORG, &user).await, no_access);
        assert!(DocumentAccess::holds_back(&db, "child"), "and it is kept");
        std::mem::forget(root);
    }
}
