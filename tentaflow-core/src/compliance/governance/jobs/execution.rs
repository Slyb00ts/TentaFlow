// ============ File: execution.rs - Persist resolved model attempts before starting inference and reconcile cancelled work. ============

use super::super::{
    attachments::Attachments,
    commit,
    excerpts::Excerpts,
    id, json,
    material::{Pages, Texts},
    now, passages, policy, replication, required, Error, Result,
};
use super::{marks, purposes};
use crate::db::DbPool;
use crate::flow_engine::chat_turn::ChatTurn;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use crate::ml_studio::{repository, train_llm};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use tentaflow_protocol::compliance::{PurposeDefault, TaskInput, TaskPerformer, TaskPrivacy};
use uuid::Uuid;

const NAME_LIMIT: usize = 256;

/// Why an addon works under the account of a person. Either way the person must be an active
/// member of the organization the addon works in when a model is called: with the membership ends
/// what the addon may do in their name, and the call never becomes the addon's own instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Behalf {
    /// They asked for the work and are its initiator.
    Request(String),
    /// A schedule they set up came due. The work is recorded under the job.
    Schedule(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Lineage {
    pub task_id: String,
    pub parent_task_id: Option<String>,
    /// Whom the work is recorded under when the caller acts for someone: a worker for a member,
    /// an addon for the run that called it. It names a party and gives none of its privileges.
    pub initiator: Option<FlowActor>,
    /// The account behind what an addon does on its own, outside any run.
    pub behalf: Option<Behalf>,
    /// The addon whose code makes the calls. The caller Core authorizes may be another one, such
    /// as the scheduler job that started it. It is only shown beside the party.
    pub performer: Option<FlowActor>,
    pub passages: crate::compliance::governance::passages::Passages,
    /// Digests of the tool answers that show nothing but `passages`.
    pub quoted: BTreeSet<String>,
    pub pages: Pages,
    /// The files attached to the messages that the work has read.
    pub files: Attachments,
    /// The parts of the texts given to a model that quote sources its person may open.
    pub excerpts: Excerpts,
    pub texts: Texts,
    pub run_id: Option<String>,
    pub step_id: Option<String>,
    pub session: Option<String>,
    /// The question of the chat that the work belongs to, and which execution of it.
    pub turn: Option<ChatTurn>,
    pub grants: Vec<crate::compliance::privacy::inspection::Grant>,
    pub parent_operation: Option<String>,
    pub inputs: Vec<TaskInput>,
    /// What the bus reactor gave to the run. Only its dispatch sets it, and nested runs inherit it.
    pub records: Option<crate::bus::evidence::Records>,
    /// The work went through the code of an addon. Core cannot tell what that code sends on, so
    /// the sources of the run do not account for it, and the run's conversation is not the
    /// addon's to continue.
    pub guest: bool,
}

impl Lineage {
    /// Who the calls of `caller` are recorded under.
    fn party<'a>(&'a self, caller: &'a FlowActor) -> Result<&'a FlowActor> {
        match (&self.initiator, caller.user_id()) {
            (Some(party), None) => Ok(party),
            (Some(party), Some(user)) if party.user_id() != Some(user) => Err(Error::Denied),
            _ => Ok(caller),
        }
    }

    /// The same work in the hands of an addon that `caller` called. It keeps its task and its
    /// party however deep the calls go. What may be unmasked again stays with the run: the
    /// addon was given the masked text.
    pub(crate) fn hand_to_guest(mut self, caller: &FlowActor) -> Self {
        if let Ok(party) = self.party(caller).cloned() {
            self.initiator = Some(party);
        }
        self.guest = true;
        self.grants.clear();
        self.excerpts = Excerpts::default();
        self.texts = Texts::default();
        self
    }

    /// The same work on data that Core knows comes from elsewhere.
    pub(crate) fn without_sources(mut self) -> Self {
        self.inputs.clear();
        self.records = None;
        self.passages.clear();
        self.quoted.clear();
        self.pages = Pages::default();
        self.files = Attachments::default();
        self.excerpts = Excerpts::default();
        self
    }

    /// Everything the work was given so far, each as an exact version in the catalogue.
    pub(crate) fn resolve_inputs(&self, db: &DbPool, trace: &Trace) -> Result<Vec<TaskInput>> {
        let mut inputs = self.inputs.clone();
        if let Some(records) = &self.records {
            inputs.push(records.register(db, trace)?);
        }
        passages::resolve(db, &trace.org, &self.passages, inputs)
    }
}

impl Default for Lineage {
    fn default() -> Self {
        Self {
            task_id: id(),
            parent_task_id: None,
            initiator: None,
            behalf: None,
            performer: None,
            passages: Default::default(),
            quoted: Default::default(),
            pages: Pages::default(),
            files: Attachments::default(),
            excerpts: Excerpts::default(),
            texts: Texts::default(),
            run_id: None,
            step_id: None,
            session: None,
            turn: None,
            grants: Vec::new(),
            parent_operation: None,
            inputs: vec![],
            records: None,
            guest: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Trace {
    pub org: String,
    pub task_id: String,
    pub parent: Option<String>,
    pub conversation: String,
    pub run_id: Option<String>,
    pub step_id: Option<String>,
    pub origin: String,
    pub actor_kind: String,
    pub actor_id: String,
    pub actor_user_id: Option<String>,
    pub actor_name: String,
    pub node: String,
    #[serde(skip)]
    pub processor: Option<String>,
    /// Absent in a change written before performers were recorded.
    #[serde(default)]
    pub performer: Option<TaskPerformer>,
    /// The question of the chat and the run that executed it, as `(question, run)`. Work done
    /// for another run on its way to the answer names that run and not its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<(String, String)>,
}

/// The name an account, an access key or an addon has now.
fn name_of(conn: &Connection, kind: &str, id: &str) -> Result<Option<String>> {
    let sql = match kind {
        "user" => {
            "SELECT COALESCE(NULLIF(display_name,''),username) FROM user_accounts WHERE id=?1"
        }
        "api_key" => "SELECT name FROM api_keys WHERE uid=?1",
        "addon" => "SELECT COALESCE(NULLIF(display_name,''),name) FROM addons WHERE addon_id=?1",
        _ => return Ok(None),
    };
    Ok(conn
        .query_row(sql, params![id], |r| r.get::<_, String>(0))
        .optional()?
        .map(|name| name.chars().take(NAME_LIMIT).collect()))
}

/// Whose call it is, whatever party the work is recorded under.
fn performer(conn: &Connection, caller: &FlowActor, origin: FlowOrigin) -> Result<TaskPerformer> {
    let kind = caller.kind().as_str();
    let id = match caller.id() {
        Some(id) => id.to_owned(),
        None => format!("system/{}", origin.as_str()),
    };
    required(&id, 512, "performer")?;
    Ok(TaskPerformer {
        name: name_of(conn, kind, &id)?.unwrap_or_default(),
        kind: kind.to_owned(),
        id,
    })
}

pub(crate) fn resolve_org(
    conn: &Connection,
    org: Option<&str>,
    user: Option<&str>,
) -> Result<String> {
    if let Some(user) = user {
        let mut stmt = conn.prepare(
            "SELECT o.org_id FROM org_memberships m JOIN organizations o ON m.org_id=o.org_id
             JOIN user_accounts u ON u.id=m.user_id WHERE m.user_id=?1 AND u.is_active=1
             AND o.status='active' AND (?2 IS NULL OR m.org_id=?2) LIMIT 2",
        )?;
        let ids = stmt
            .query_map(params![user, org], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        return match ids.as_slice() {
            [one] => Ok(one.clone()),
            _ => Err(Error::Denied),
        };
    }
    let tenant = org.unwrap_or(crate::services::org::DEFAULT_ORG_ID);
    conn.query_row(
        "SELECT org_id FROM organizations WHERE org_id=?1 AND status='active'",
        params![tenant],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Error::Denied)
}

impl Trace {
    /// Names a party that is no user account. One Core has no name for keeps its key, which the
    /// views never show as a name.
    pub(crate) fn name_party(&mut self, conn: &Connection) -> Result<()> {
        self.actor_name = name_of(conn, &self.actor_kind, &self.actor_id)?
            .unwrap_or_else(|| self.actor_id.clone());
        Ok(())
    }

    pub(crate) fn resolve(
        db: &DbPool,
        node: &str,
        tenant: Option<&str>,
        actor: &FlowActor,
        origin: FlowOrigin,
        line: &Lineage,
    ) -> Result<Self> {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        let performer = performer(&conn, line.performer.as_ref().unwrap_or(actor), origin)?;
        let (asked, tenant) = match &line.behalf {
            // An addon that names no organization works in the default one, whatever other
            // organizations the account behind it belongs to.
            Some(Behalf::Request(user) | Behalf::Schedule(user)) => {
                let org = tenant.unwrap_or(crate::services::org::DEFAULT_ORG_ID);
                resolve_org(&conn, Some(org), Some(user))?;
                let asked = matches!(line.behalf, Some(Behalf::Request(_)));
                (asked.then(|| FlowActor::user(user)), Some(org))
            }
            None => (None, tenant),
        };
        let actor = match line.party(actor)? {
            party if party.user_id().is_none() => asked.as_ref().unwrap_or(party),
            party => party,
        };
        let org = resolve_org(&conn, tenant, actor.user_id())?;
        let actor_kind = actor.kind().as_str();
        let actor_id = match (actor_kind, actor.user_id(), actor.id()) {
            ("api_key", Some(bound), _) => bound.to_owned(),
            (_, _, Some(value)) => value.to_owned(),
            ("system", _, None) => format!("system/{}", origin.as_str()),
            _ => return Err(Error::Denied),
        };
        required(&actor_id, 512, "initiator")?;
        required(node, 512, "node")?;
        let actor_name = if let Some(user) = actor.user_id() {
            conn.query_row(
                "SELECT COALESCE(NULLIF(display_name,''),username) FROM user_accounts WHERE id=?1",
                params![user],
                |r| r.get::<_, String>(0),
            )?
        } else if actor_kind == "api_key" {
            conn.query_row(
                "SELECT name FROM api_keys WHERE uid=?1 AND is_active=1",
                params![actor_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .ok_or(Error::Denied)?
        } else {
            name_of(&conn, actor_kind, &actor_id)?.unwrap_or_else(|| actor_id.clone())
        };
        let channel = origin.as_str();
        let session = line
            .session
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&line.task_id);
        let conversation = Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            json(&[
                "TentaFlow.Conversation",
                &org,
                channel,
                actor_kind,
                &actor_id,
                session,
            ])?
            .as_bytes(),
        )
        .to_string();
        Ok(Self {
            org,
            task_id: line.task_id.clone(),
            parent: line.parent_task_id.clone(),
            conversation,
            run_id: line.run_id.clone(),
            step_id: line.step_id.clone(),
            origin: channel.to_owned(),
            actor_kind: actor_kind.into(),
            actor_user_id: actor.user_id().map(str::to_owned),
            actor_id,
            actor_name,
            node: node.into(),
            processor: None,
            performer: Some(performer),
            question: line
                .turn
                .as_ref()
                .map(|turn| (turn.question_id().to_owned(), turn.run_id().to_owned())),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Evidence {
    pub operation_id: String,
    pub parent_operation: Option<String>,
    pub kind: String,
    pub model: String,
    pub version: String,
    pub version_source: String,
    pub role: String,
    pub node: String,
    pub inputs: Vec<TaskInput>,
    pub personal: String,
}

#[derive(Serialize, Deserialize)]
pub(in crate::compliance::governance) enum Change {
    Prepare {
        trace: Trace,
        evidence: Evidence,
        purpose: Option<(i64, PurposeDefault)>,
        attempt: String,
        at: String,
        rejected: bool,
    },
    End {
        task: String,
        attempt: String,
        at: String,
        status: String,
        detected: Option<bool>,
        /// What the work turned out to have read, when that was not known at its start.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inputs: Vec<TaskInput>,
    },
}

#[derive(Serialize, Deserialize)]
pub(in crate::compliance::governance) struct PrivacyChange {
    pub task: String,
    pub node: String,
    pub at: String,
    pub actor: String,
    pub name: String,
    pub revision: i64,
    pub reason: String,
    pub before: TaskPrivacy,
    pub after: TaskPrivacy,
}

pub(crate) struct Attempt {
    db: DbPool,
    org: String,
    task: String,
    attempt: String,
    receipt_from: Option<String>,
    /// How the work ended if nobody says it any more.
    presumed: &'static str,
    closed: bool,
}

impl Attempt {
    pub(crate) fn id(&self) -> &str {
        &self.attempt
    }

    /// The sender owns the primary attempt in the replicated ledger. Only the
    /// receipt is local. Additional classifier calls use the same parent task.
    pub(crate) fn receive(db: &DbPool, trace: &Trace, attempt: &str) -> Result<Self> {
        commit(db, |tx| {
            let count = tx.execute(
                "UPDATE ml_forward_receipts SET status='running'
                 WHERE sender_node=?1 AND org_id=?2 AND task_id=?3 AND attempt_id=?4
                   AND status='received' AND expires_ms>=?5",
                params![
                    trace.node,
                    trace.org,
                    trace.task_id,
                    attempt,
                    chrono::Utc::now().timestamp_millis()
                ],
            )?;
            if count != 1 {
                return Err(Error::Denied);
            }
            Ok(())
        })?;
        Ok(Self {
            db: db.clone(),
            org: trace.org.clone(),
            task: trace.task_id.clone(),
            attempt: attempt.to_owned(),
            receipt_from: Some(trace.node.clone()),
            presumed: "cancelled",
            closed: false,
        })
    }

    pub(crate) fn begin(db: &DbPool, trace: &Trace, evidence: Evidence) -> Result<Self> {
        let attempt = id();
        // A run only leads the calls of models and is none itself, so it names no model.
        if evidence.role != "run" {
            required(&evidence.model, 1024, "model")?;
        }
        required(&evidence.version, 1024, "model version")?;
        required(&evidence.node, 512, "node")?;
        required(&evidence.operation_id, 512, "operation")?;
        required(&evidence.version_source, 128, "version source")?;
        let rejected = evidence.version_source == "unresolved";
        commit(db, |tx| {
            let item = Change::Prepare {
                trace: trace.clone(),
                purpose: policy::purpose(tx, &trace.org, &trace.origin, &evidence.kind)?,
                evidence,
                attempt: attempt.clone(),
                at: now(),
                rejected,
            };
            replication::write(
                tx,
                &trace.org,
                trace.actor_user_id.as_deref(),
                replication::Change::Job(item),
            )
        })?;
        if rejected {
            return Err(Error::Review("model_version_required"));
        }
        Ok(Self {
            db: db.clone(),
            org: trace.org.clone(),
            task: trace.task_id.clone(),
            attempt,
            receipt_from: None,
            presumed: "cancelled",
            closed: false,
        })
    }

    // The durable ML Studio run now owns the outcome, including remote polling and cancellation.
    pub(in crate::compliance::governance) fn hand_to_trainer(mut self) {
        self.closed = true;
    }

    /// Has all of the work been done, whoever took it may leave without waiting for the end.
    pub(crate) fn done(&mut self) {
        self.presumed = "completed";
    }

    pub(crate) fn finish(mut self, status: &str) -> Result<()> {
        self.close(status, None, &[])
    }

    pub(crate) fn finish_detection(mut self, status: &str, detected: Option<bool>) -> Result<()> {
        self.close(status, detected, &[])
    }

    /// Ends work whose data came in while it ran, and names that data.
    pub(crate) fn finish_with(mut self, status: &str, inputs: &[TaskInput]) -> Result<()> {
        self.close(status, None, inputs)
    }

    fn close(&mut self, status: &str, detected: Option<bool>, inputs: &[TaskInput]) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        commit(&self.db, |tx| {
            if let Some(peer) = &self.receipt_from {
                let count = tx.execute(
                    "UPDATE ml_forward_receipts SET status=?5
                     WHERE sender_node=?1 AND org_id=?2 AND task_id=?3 AND attempt_id=?4 AND status='running'",
                    params![peer,self.org,self.task,self.attempt,status]
                )?;
                if count != 1 {
                    return Err(Error::Conflict);
                }
                return Ok(());
            }
            end(
                tx,
                &self.org,
                &self.task,
                &self.attempt,
                status,
                detected,
                inputs,
            )
        })
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.closed && self.close(self.presumed, None, &[]).is_err() {
            tracing::error!("failed to account for a dropped model attempt");
        }
    }
}

fn end(
    tx: &Transaction,
    org: &str,
    task: &str,
    attempt: &str,
    status: &str,
    detected: Option<bool>,
    inputs: &[TaskInput],
) -> Result<()> {
    let item = Change::End {
        task: task.into(),
        attempt: attempt.into(),
        at: now(),
        status: status.into(),
        detected,
        inputs: inputs.to_vec(),
    };
    replication::write(tx, org, None, replication::Change::Job(item))
}

/// How a training that ML Studio closed as `status` is recorded. `None` while it is open.
fn outcome(status: &str) -> Option<&'static str> {
    match status {
        "succeeded" | "completed" => Some("completed"),
        "cancelled" => Some("cancelled"),
        "failed" => Some("failed"),
        "unknown" => Some("unknown"),
        _ => None,
    }
}

pub(in crate::compliance::governance) fn training_outcome(
    db: &DbPool,
    task: &str,
    status: &str,
) -> Result<()> {
    let Some(status) = outcome(status) else {
        return Ok(());
    };
    commit(db, |tx| {
        let mut statement = tx.prepare(
            "SELECT org_id,attempt_id FROM ml_job_attempts WHERE task_id=?1
            AND model_role IN ('training','teacher') AND status IN ('prepared','running')",
        )?;
        let rows = statement
            .query_map(params![task], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (org, attempt) in rows {
            end(tx, &org, task, &attempt, status, None, &[])?;
        }
        Ok(())
    })
}

/// What a restart makes of a fine-tuning whose evidence is open. The process may have ended right
/// after it closed the run, which then says how it went. `None` while another node trains on: the
/// run is taken up again (`train_llm::resume`), and only its end is the end of the evidence.
fn fine_tuning_left(task: &str, node: &str) -> Result<Option<&'static str>> {
    let Some(run) = repository::get_training_run(task)? else {
        return Ok(Some("unknown"));
    };
    Ok(match outcome(&run.status) {
        None if train_llm::outlives_restart(&run, node) => None,
        ended => ended.or(Some("unknown")),
    })
}

/// Ends what the process before this one left open, and returns how many attempts that were.
pub(crate) fn recover(db: &DbPool, node: &str) -> Result<usize> {
    commit(db, |tx| {
        tx.execute("UPDATE ml_forward_receipts SET status='unknown' WHERE status IN ('received','running')", [])?;
        let mut pending=tx.prepare(
            "SELECT a.org_id,a.task_id,a.attempt_id,j.operation='training.llm' FROM ml_job_attempts a JOIN ml_jobs j
             ON a.org_id=j.org_id AND a.task_id=j.task_id WHERE (CASE WHEN a.model_role='privacy' THEN a.node_id ELSE j.node_id END)=?1
             AND a.status IN ('prepared','running')")?;
        let rows = pending
            .query_map(params![node], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut ended = 0;
        for (org, task, attempt, fine_tuning) in &rows {
            let status = if *fine_tuning {
                fine_tuning_left(task, node)?
            } else {
                Some("unknown")
            };
            if let Some(status) = status {
                end(tx, org, task, attempt, status, None, &[])?;
                ended += 1;
            }
        }
        marks::compare_stored(tx)?;
        Ok(ended)
    })
}

fn classify(tx: &Transaction, org: &str, e: &Evidence) -> Result<(&'static str, &'static str)> {
    let mut positive = e.personal == "yes";
    let mut unknown = e.personal == "unknown";
    for item in &e.inputs {
        let status:Option<String>=tx.query_row(
            "SELECT d.status FROM data_versions v LEFT JOIN data_assessments d ON d.org_id=v.org_id
               AND d.asset_id=v.asset_id AND d.version_id=v.version_id AND d.assessment_id=?4
             WHERE v.org_id=?1 AND v.asset_id=?2 AND v.version_id=?3",
            params![org,item.asset_id,item.version_id,item.assessment_id],|r|r.get(0))
            .optional()?.ok_or(Error::Missing)?;
        if status.is_none() && item.assessment_id.is_some() {
            return Err(Error::Missing);
        }
        match status.as_deref() {
            Some("detected" | "confirmed") => positive = true,
            Some("not_detected" | "excluded") => {}
            _ => unknown = true,
        }
    }
    let result = if positive {
        "yes"
    } else if unknown {
        "unknown"
    } else {
        "no"
    };
    let source = if e.personal == "yes" {
        "detector"
    } else if !e.inputs.is_empty() {
        "metadata"
    } else if unknown {
        "unclassified"
    } else {
        "detector"
    };
    Ok((result, source))
}

/// `first` is how many inputs the attempt has already.
fn add_inputs(
    tx: &Transaction,
    org: &str,
    task: &str,
    attempt: &str,
    first: i64,
    inputs: &[TaskInput],
) -> Result<()> {
    let mut add_input = tx.prepare(
        "INSERT INTO ml_job_inputs
                (org_id,task_id,attempt_id,ordinal,asset_id,version_id,assessment_id,selection)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
    )?;
    for (ordinal, input) in (first..).zip(inputs) {
        add_input.execute(params![
            org,
            task,
            attempt,
            ordinal,
            input.asset_id,
            input.version_id,
            input.assessment_id,
            input.selection
        ])?;
    }
    Ok(())
}

pub(in crate::compliance::governance) fn apply(
    tx: &Transaction,
    org: &str,
    change: &Change,
) -> Result<()> {
    match change {
        Change::Prepare {
            trace: t,
            evidence: e,
            purpose,
            attempt,
            at,
            rejected,
        } => {
            if org != t.org {
                return Err(Error::Denied);
            }
            let (personal, source) = classify(tx, org, e)?;
            let status = if *rejected { "rejected" } else { "running" };
            let finished = rejected.then_some(at);
            let inserted=tx.execute(
                "INSERT INTO ml_jobs (org_id,task_id,parent_task_id,conversation_id,question_id,run_id,origin,
                 operation,actor_kind,actor_id,actor_name,node_id,started_at,status,personal,personal_source,finished_at,execution_id)
                 VALUES (?1,?2,?3,?4,coalesce(?17,?2),?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?18)
                 ON CONFLICT(org_id,task_id) DO NOTHING",
                params![org,t.task_id,t.parent,t.conversation,t.run_id,t.origin,e.kind,t.actor_kind,t.actor_id,
                        t.actor_name,t.node,at,status,personal,source,finished,
                        t.question.as_ref().map(|q| &q.0),t.question.as_ref().map(|q| &q.1)])?;
            if inserted == 0 {
                let updated=tx.execute(
                    "UPDATE ml_jobs SET status=?3,finished_at=?4,started_at=min(started_at,?11),
                      personal=CASE WHEN personal_source='manual' THEN personal
                                    WHEN personal='yes' OR ?5='yes' THEN 'yes' WHEN personal='unknown' OR ?5='unknown' THEN 'unknown' ELSE 'no' END,
                      personal_source=CASE WHEN personal_source='manual' THEN personal_source WHEN ?5='yes' AND NOT ?12 THEN ?6
                                      WHEN personal IN ('yes','unknown') THEN personal_source ELSE ?6 END
                     WHERE org_id=?1 AND task_id=?2 AND actor_kind=?7 AND actor_id=?8 AND node_id=?9
                       AND conversation_id=?10",
                    params![org,t.task_id,status,finished,personal,source,t.actor_kind,t.actor_id,t.node,t.conversation,at,
                        marked(tx, org, &t.task_id)?])?;
                if updated != 1 {
                    return Err(Error::Conflict);
                }
            }
            if let Some((_, rule)) = purpose {
                if rule.origin != t.origin || rule.operation != e.kind {
                    return Err(Error::Conflict);
                }
            }
            tx.execute(
                "INSERT INTO ml_job_operations (org_id,task_id,operation_id,parent_operation_id,kind,started_at,step_id)
                 VALUES (?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(org_id,task_id,operation_id) DO NOTHING",
                params![org,t.task_id,e.operation_id,e.parent_operation,e.kind,at,t.step_id])?;
            let by = t.performer.as_ref();
            let created=tx.execute(
                "INSERT INTO ml_job_attempts (org_id,task_id,operation_id,attempt_id,node_id,model_id,model_version,
                  version_source,model_role,personal,personal_source,status,started_at,finished_at,input_count,
                  performer_kind,performer_id,performer_name)
                 SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?19,?20,?21
                 WHERE EXISTS (SELECT 1 FROM ml_job_operations WHERE org_id=?1 AND task_id=?2 AND operation_id=?3
                        AND parent_operation_id IS ?16 AND kind=?17 AND step_id IS ?18)",
                params![org,t.task_id,e.operation_id,attempt,e.node,e.model,e.version,e.version_source,e.role,
                        personal,source,if *rejected {"rejected"} else {"prepared"},at,finished,e.inputs.len() as i64,e.parent_operation,e.kind,t.step_id,
                        by.map(|p| &p.kind),by.map(|p| &p.id),by.map(|p| &p.name)])?;
            if created != 1 {
                return Err(Error::Conflict);
            }
            add_inputs(tx, org, &t.task_id, attempt, 0, &e.inputs)?;
            marks::follow_attempt(tx, org, &t.task_id, attempt)?;
            purposes::record(tx, t, e, attempt, at, purpose.as_ref())?;
            if *rejected {
                summarize(tx, org, &t.task_id)?;
            }
        }
        Change::End {
            task,
            attempt,
            at,
            status,
            detected,
            inputs,
        } => {
            if !matches!(
                status.as_str(),
                "completed" | "failed" | "cancelled" | "unknown" | "rejected"
            ) {
                return Err(Error::Invalid("attempt outcome"));
            }
            let n=tx.execute(
                "UPDATE ml_job_attempts SET status=?4,finished_at=?5
                 WHERE org_id=?1 AND task_id=?2 AND attempt_id=?3 AND status IN ('prepared','running')",
                params![org,task,attempt,status,at])?;
            if n == 0 {
                return Err(Error::Missing);
            }
            if !inputs.is_empty() {
                let known = tx.query_row(
                    "UPDATE ml_job_attempts SET input_count=input_count+?4
                     WHERE org_id=?1 AND task_id=?2 AND attempt_id=?3 RETURNING input_count-?4",
                    params![org, task, attempt, inputs.len() as i64],
                    |r| r.get(0),
                )?;
                add_inputs(tx, org, task, attempt, known, inputs)?;
                marks::follow_attempt(tx, org, task, attempt)?;
            }
            if let Some(positive) = detected {
                let first = *positive && !marked(tx, org, task)?;
                tx.execute(
                    "UPDATE ml_job_attempts SET personal=CASE WHEN personal='yes' OR ?4 THEN 'yes' ELSE 'no' END,
                       personal_source='detector' WHERE org_id=?1 AND task_id=?2 AND attempt_id=?3",
                    params![org,task,attempt,positive])?;
                tx.execute(
                    "UPDATE ml_jobs SET personal=CASE WHEN personal='yes' THEN 'yes' ELSE
                       (SELECT CASE WHEN max(personal='yes') THEN 'yes'
                         WHEN max(personal='unknown') THEN 'unknown' ELSE 'no' END
                       FROM ml_job_attempts WHERE org_id=?1 AND task_id=?2) END,
                       personal_source=CASE WHEN personal='yes' AND NOT ?3 THEN personal_source ELSE 'detector' END
                     WHERE org_id=?1 AND task_id=?2 AND personal_source<>'manual'",
                    params![org,task,first])?;
            }
            summarize(tx, org, task)?;
        }
    }
    Ok(())
}

/// Whether a call of the task already knew of personal data. The source of such a mark is that of
/// the call; an assessment made later (`marks`) names itself only until a call finds the same.
fn marked(tx: &Transaction, org: &str, task: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM ml_job_attempts WHERE org_id=?1 AND task_id=?2 AND personal='yes')",
        params![org, task],
        |r| r.get(0),
    )?)
}

/// A model the trainer compared may fail while the training still delivers the best of the
/// others, so its failure stays with its own operation and the training itself decides.
fn summarize(tx: &Transaction, org: &str, task: &str) -> Result<()> {
    let (status,at):(String,Option<String>)=tx.query_row(
        "WITH attempts AS (
            SELECT a.status,a.finished_at,CASE WHEN a.model_role='training' AND o.parent_operation_id IS NOT NULL THEN 0
              ELSE row_number() OVER (PARTITION BY a.operation_id ORDER BY a.started_at DESC,a.attempt_id DESC) END AS position
            FROM ml_job_attempts a JOIN ml_job_operations o
              ON o.org_id=a.org_id AND o.task_id=a.task_id AND o.operation_id=a.operation_id
            WHERE a.org_id=?1 AND a.task_id=?2)
         SELECT CASE
              WHEN max(status IN ('running','prepared')) THEN 'running'
              WHEN max(status='unknown') THEN 'unknown'
              WHEN max(status='failed' AND position=1) THEN 'failed'
              WHEN max(status='rejected' AND position=1) THEN 'rejected'
              WHEN max(status='cancelled' AND position=1) THEN 'cancelled'
              ELSE 'completed' END, max(finished_at) FROM attempts",
        params![org,task],|r|Ok((r.get(0)?,r.get(1)?)))?;
    tx.execute(
        "UPDATE ml_jobs SET status=?3,finished_at=CASE WHEN ?3='running' THEN NULL ELSE ?4 END
                WHERE org_id=?1 AND task_id=?2",
        params![org, task, status, at],
    )?;
    Ok(())
}

/// Who only adds a purpose decides nothing about the data, so the mark is left to what is known of
/// it: on this node it may have been raised already.
pub(in crate::compliance::governance) fn apply_privacy(
    tx: &Transaction,
    org: &str,
    c: &PrivacyChange,
) -> Result<()> {
    let p = &c.after;
    let changed = tx.execute(
        "UPDATE ml_jobs SET personal=CASE WHEN ?9!=?3 THEN ?3 ELSE personal END,
         purpose=?4,activity_id=?5,external_ref=?6,revision=?7,
         personal_source=CASE WHEN ?9!=?3 THEN 'manual' ELSE personal_source END
         WHERE org_id=?1 AND task_id=?2 AND revision=?7-1 AND node_id=?8 AND status!='running'",
        params![
            org,
            c.task,
            p.personal,
            p.purpose,
            p.activity_id,
            p.external_ref,
            c.revision,
            c.node,
            c.before.personal
        ],
    )?;
    if changed != 1 {
        return Err(Error::Conflict);
    }
    tx.execute(
        "INSERT INTO ml_job_privacy_history (org_id,task_id,revision,actor_id,actor_name,changed_at,reason,before_json,after_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![org,c.task,c.revision,c.actor,c.name,c.at,c.reason,json(&c.before)?,json(p)?])?;
    purposes::settle(tx, org, &c.task, None)
}
